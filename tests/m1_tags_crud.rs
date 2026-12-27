//! M1-T06 focused CRUD evidence: stable TagId definitions, host tag
//! assignments, full-field host CRUD, and the v5 tag migration.
//!
//! Only tempfile profiles and sanitized sample rows are used.

use rusqlite::{params, Connection};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::tempdir;
use termpier::config::{config_changes, ConfigError, ConfigState};
use termpier::m1::data_protection::{load_receipt, verify_backup};
use termpier::model::{
    AuthMethod, ConnectionOverrides, EnvTag, GroupKind, SshHostDetails, SshHostDraft, Tag, TagId,
    TerminalSize,
};
use termpier::store::{
    Profile, Store, StoreError, DB_FILE_NAME, MIGRATIONS, MIGRATION_BACKUP_DIR_NAME, SCHEMA_VERSION,
};

fn host_draft(name: &str, group_id: Option<String>) -> SshHostDraft {
    SshHostDraft {
        name: name.into(),
        address: "192.0.2.10".into(),
        port: 22,
        username: "dev".into(),
        env: EnvTag::Test,
        group_id,
    }
}

fn receipt_files(backup_dir: &Path) -> Vec<PathBuf> {
    if !backup_dir.exists() {
        return Vec::new();
    }
    let mut paths: Vec<PathBuf> = fs::read_dir(backup_dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().ends_with(".receipt.json"))
                .unwrap_or(false)
        })
        .collect();
    paths.sort();
    paths
}

fn table_columns(path: &Path, table: &str) -> Vec<String> {
    let connection = Connection::open(path).unwrap();
    let mut statement = connection
        .prepare(&format!("PRAGMA table_info({table})"))
        .unwrap();
    let rows = statement
        .query_map([], |row| row.get::<_, String>(1))
        .unwrap();
    rows.map(|row| row.unwrap()).collect()
}

fn table_exists(path: &Path, name: &str) -> bool {
    Connection::open(path)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
            params![name],
            |row| row.get::<_, i64>(0),
        )
        .unwrap()
        == 1
}

#[test]
fn tag_crud_rename_keeps_stable_id_and_every_host_reference() {
    let mut config = ConfigState::default();
    let h1 = config.add_ssh_host(host_draft("h1", None)).unwrap();
    let h2 = config.add_ssh_host(host_draft("h2", None)).unwrap();
    let prod = config.add_tag(" 生产 ").unwrap();
    let east = config.add_tag("华东").unwrap();
    let api = config.add_tag("API").unwrap();
    assert_eq!(prod.name, "生产");
    assert_ne!(prod.id, east.id);
    assert_ne!(east.id, api.id);
    assert!(!prod.id.as_str().is_empty());
    assert_eq!(
        config.add_tag("生产").unwrap_err(),
        ConfigError::DuplicateTagName("生产".into())
    );
    assert_eq!(
        config.add_tag(" api ").unwrap_err(),
        ConfigError::DuplicateTagName("api".into())
    );
    assert_eq!(
        config.add_tag("   "),
        Err(ConfigError::EmptyField("标签名称"))
    );

    config
        .set_ssh_host_tags(&h1.id, &[prod.id.clone(), east.id.clone(), api.id.clone()])
        .unwrap();
    config.set_ssh_host_tags(&h2.id, &[api.id.clone()]).unwrap();
    let h1_before = config.host(&h1.id).unwrap().clone();
    let h2_before = config.host(&h2.id).unwrap().clone();

    // Rename: the ID and every host reference stay identical; only the
    // display name resolved through the tag definition changes.
    config.rename_tag(prod.id.as_str(), "生产环境").unwrap();
    assert_eq!(config.tag(prod.id.as_str()).unwrap().id, prod.id);
    assert_eq!(config.tag(prod.id.as_str()).unwrap().name, "生产环境");
    assert_eq!(config.host(&h1.id).unwrap().tags, h1_before.tags);
    assert_eq!(config.host(&h2.id).unwrap().tags, h2_before.tags);
    assert_eq!(config.host(&h1.id).unwrap().id, h1_before.id);
    assert_eq!(
        config.host_tag_names(config.host(&h1.id).unwrap()),
        vec![
            "生产环境".to_string(),
            "华东".to_string(),
            "API".to_string()
        ]
    );
    assert_eq!(config.tag_by_name("生产"), None);
    assert_eq!(
        config.rename_tag("missing-tag", "x"),
        Err(ConfigError::TagNotFound("missing-tag".into()))
    );
    assert_eq!(
        config.rename_tag(east.id.as_str(), "生产环境"),
        Err(ConfigError::DuplicateTagName("生产环境".into()))
    );
    // A case-only rename of the same tag is allowed and still keeps its ID.
    config.rename_tag(api.id.as_str(), "api").unwrap();
    assert_eq!(config.tag(api.id.as_str()).unwrap().name, "api");
    assert_eq!(
        config.host_tag_names(config.host(&h2.id).unwrap()),
        vec!["api".to_string()]
    );

    // Deleting a definition strips references from hosts, keeps every host
    // and reports exactly how many references were removed.
    let report = config.delete_tag(east.id.as_str()).unwrap();
    assert_eq!(report.tag_id, east.id);
    assert_eq!(report.tag_name, "华东");
    assert_eq!(report.removed_host_refs, 1);
    assert!(config.tag(east.id.as_str()).is_none());
    assert_eq!(config.ssh_hosts.len(), 2);
    assert_eq!(config.host(&h1.id).unwrap().id, h1.id);
    assert_eq!(
        config.host(&h1.id).unwrap().tags,
        vec![prod.id.clone(), api.id.clone()]
    );
    assert_eq!(config.host(&h2.id).unwrap().tags, vec![api.id.clone()]);
    assert_eq!(
        config.delete_tag(east.id.as_str()).unwrap_err(),
        ConfigError::TagNotFound(east.id.to_string())
    );
    assert_eq!(config.validate_tags(), Ok(()));

    // Tag definition changes participate in the config conflict overlap set.
    let before = config.clone();
    config.rename_tag(prod.id.as_str(), "生产2").unwrap();
    let changes = config_changes(&before, &config);
    assert!(changes.tags.contains(prod.id.as_str()));
    assert!(changes.overlaps(&changes));
    assert!(config_changes(&config, &config).is_empty());

    // TagId is a validated, transparent JSON token, never the mutable name.
    let json = serde_json::to_string(&prod.id).unwrap();
    assert_eq!(json, format!("\"{}\"", prod.id.as_str()));
    assert_eq!(serde_json::from_str::<TagId>(&json).unwrap(), prod.id);
    for bad in ["", " ", "a b", " a", "a\n"] {
        let encoded = serde_json::to_string(bad).unwrap();
        assert!(
            serde_json::from_str::<TagId>(&encoded).is_err(),
            "invalid tag id must not deserialize: {bad:?}"
        );
        assert!(TagId::new(bad).is_err());
    }
}

#[test]
fn host_tag_assignment_rejects_unknown_or_duplicate_references_without_mutation() {
    let mut config = ConfigState::default();
    let host = config.add_ssh_host(host_draft("api", None)).unwrap();
    let a = config.add_tag("a").unwrap();
    let b = config.add_tag("b").unwrap();
    let before = config.clone();

    assert_eq!(
        config.set_ssh_host_tags("missing-host", &[a.id.clone()]),
        Err(ConfigError::HostNotFound)
    );
    assert_eq!(
        config.set_ssh_host_tags(&host.id, &[a.id.clone(), a.id.clone()]),
        Err(ConfigError::DuplicateHostTag(a.id.clone()))
    );
    let ghost = TagId::new("tag-not-in-registry").unwrap();
    assert_eq!(
        config.set_ssh_host_tags(&host.id, &[ghost.clone()]),
        Err(ConfigError::TagNotFound(ghost.to_string()))
    );
    assert_eq!(
        config, before,
        "failed assignment must not change any state"
    );

    // Valid references keep their exact order and resolve by stable ID.
    config
        .set_ssh_host_tags(&host.id, &[b.id.clone(), a.id.clone()])
        .unwrap();
    assert_eq!(
        config.host(&host.id).unwrap().tags,
        vec![b.id.clone(), a.id.clone()]
    );
    assert_eq!(
        config.host_tag_names(config.host(&host.id).unwrap()),
        vec!["b".to_string(), "a".to_string()]
    );

    // The legacy comma-separated name path reuses existing IDs and never
    // duplicates a definition for a case-insensitive match.
    let ids = config
        .set_ssh_host_tag_names(
            &host.id,
            &["a".into(), "新标签".into(), "A".into(), "新标签".into()],
        )
        .unwrap();
    assert_eq!(ids.len(), 2);
    assert_eq!(ids[0], a.id);
    assert_eq!(config.tags.len(), 3);
    assert_eq!(
        config.host_tag_names(config.host(&host.id).unwrap()),
        vec!["a".to_string(), "新标签".to_string()]
    );
    assert_eq!(
        config.set_ssh_host_tag_names("missing-host", &["x".into()]),
        Err(ConfigError::HostNotFound)
    );

    // Hand-mutated public fields are caught by the whole-graph validation.
    let mut dangling = config.clone();
    dangling.ssh_hosts[0].tags.push(ghost.clone());
    assert_eq!(
        dangling.validate_tags(),
        Err(ConfigError::TagNotFound(ghost.to_string()))
    );
    let mut duplicate = config.clone();
    duplicate.ssh_hosts[0].tags.push(a.id.clone());
    assert_eq!(
        duplicate.validate_tags(),
        Err(ConfigError::DuplicateHostTag(a.id.clone()))
    );
    let mut duplicate_name = config.clone();
    duplicate_name.tags.push(Tag {
        id: TagId::generate(),
        name: "A".into(),
    });
    assert!(matches!(
        duplicate_name.validate_tags(),
        Err(ConfigError::DuplicateTagName(_))
    ));
}

#[test]
fn store_rejects_dangling_or_duplicate_tag_graph_without_writing() {
    let dir = tempdir().unwrap();
    let path = dir.path().join(DB_FILE_NAME);
    let mut store = Store::open(&path, Profile::Normal).unwrap();
    let mut config = ConfigState::default();
    let host = config.add_ssh_host(host_draft("api", None)).unwrap();
    let tag = config.add_tag("prod").unwrap();
    config
        .set_ssh_host_tags(&host.id, &[tag.id.clone()])
        .unwrap();
    let saved = store.save_config(&config).unwrap();

    let mut dangling = saved.clone();
    dangling.ssh_hosts[0]
        .tags
        .push(TagId::new("tag-ghost").unwrap());
    let error = store.save_config(&dangling).unwrap_err();
    assert!(
        matches!(error, StoreError::Data(_)),
        "unexpected error: {error}"
    );
    assert_eq!(store.load_config().unwrap(), saved);

    let mut duplicate = saved.clone();
    duplicate.ssh_hosts[0].tags.push(tag.id.clone());
    let error = store.save_config(&duplicate).unwrap_err();
    assert!(matches!(error, StoreError::Data(_)));
    assert_eq!(store.load_config().unwrap(), saved);

    let mut duplicate_name = saved.clone();
    duplicate_name.tags.push(Tag {
        id: TagId::generate(),
        name: "PROD".into(),
    });
    let error = store.save_config(&duplicate_name).unwrap_err();
    assert!(matches!(error, StoreError::Data(_)));
    assert_eq!(store.load_config().unwrap(), saved);
}

#[test]
fn full_field_host_details_create_update_validate_and_roundtrip() {
    let mut config = ConfigState::default();
    let group = config.add_group(GroupKind::Ssh, "orders", None).unwrap();
    let tag_a = config.add_tag("核心").unwrap();
    let tag_b = config.add_tag("orders").unwrap();
    let details = SshHostDetails {
        name: " api-01 ".into(),
        address: " 192.0.2.41 ".into(),
        port: 2222,
        username: " dev ".into(),
        env: EnvTag::Staging,
        group_id: Some(group.id.clone()),
        auth_method: AuthMethod::PublicKey,
        identity_file: Some(" C:/keys/api-01.pub ".into()),
        credential_ref: Some(" normal:api-01:password ".into()),
        favorite: true,
        notes: "  初始备注  ".into(),
        proxy_jump: Some(" ops@bastion.example:2222 ".into()),
        initial_directory: Some(" /srv/orders ".into()),
        connection_overrides: ConnectionOverrides {
            keepalive_secs: Some(45),
            terminal_size: Some(TerminalSize {
                cols: 132,
                rows: 43,
            }),
        },
        tags: vec![tag_a.id.clone(), tag_b.id.clone()],
    };
    let created = config.add_ssh_host_with_details(details).unwrap();
    assert!(!created.id.is_empty());
    assert_eq!(created.last_used_at, None);
    assert_eq!(created.name, "api-01");
    assert_eq!(created.address, "192.0.2.41");
    assert_eq!(created.username, "dev");
    assert_eq!(created.env, EnvTag::Staging);
    assert_eq!(created.group_id.as_deref(), Some(group.id.as_str()));
    assert_eq!(created.auth_method, AuthMethod::PublicKey);
    assert_eq!(created.identity_file.as_deref(), Some("C:/keys/api-01.pub"));
    assert_eq!(
        created.credential_ref.as_deref(),
        Some("normal:api-01:password")
    );
    assert!(created.favorite);
    assert_eq!(created.notes, "初始备注");
    assert_eq!(
        created.proxy_jump.as_deref(),
        Some("ops@bastion.example:2222")
    );
    assert_eq!(created.tags, vec![tag_a.id.clone(), tag_b.id.clone()]);
    assert_eq!(config.ssh_hosts.len(), 1);

    // Update every editable field, including tags and overrides; id and
    // runtime-managed last_used_at stay intact.
    config.ssh_hosts[0].last_used_at = Some(1_700_000_123);
    let mut changed = SshHostDetails::from_host(&created);
    assert_eq!(changed.name, "api-01");
    changed.name = " api-01-renamed ".into();
    changed.address = "192.0.2.42".into();
    changed.port = 2200;
    changed.username = "ops".into();
    changed.env = EnvTag::Production;
    changed.group_id = None;
    changed.auth_method = AuthMethod::Agent;
    changed.identity_file = None;
    changed.credential_ref = None;
    changed.favorite = false;
    changed.notes = "更新后的备注".into();
    changed.proxy_jump = None;
    changed.initial_directory = Some("/srv/next".into());
    changed.connection_overrides = ConnectionOverrides {
        keepalive_secs: Some(0),
        terminal_size: None,
    };
    changed.tags = vec![tag_b.id.clone()];
    config
        .update_ssh_host_details(&created.id, changed.clone())
        .unwrap();
    let after = config.host(&created.id).unwrap();
    assert_eq!(after.id, created.id);
    assert_eq!(after.last_used_at, Some(1_700_000_123));
    assert_eq!(after.name, "api-01-renamed");
    assert_eq!(after.address, "192.0.2.42");
    assert_eq!(after.port, 2200);
    assert_eq!(after.username, "ops");
    assert_eq!(after.env, EnvTag::Production);
    assert_eq!(after.group_id, None);
    assert_eq!(after.auth_method, AuthMethod::Agent);
    assert_eq!(after.identity_file, None);
    assert_eq!(after.credential_ref, None);
    assert!(!after.favorite);
    assert_eq!(after.notes, "更新后的备注");
    assert_eq!(after.proxy_jump, None);
    assert_eq!(after.initial_directory.as_deref(), Some("/srv/next"));
    assert_eq!(after.connection_overrides.keepalive_secs, Some(0));
    assert_eq!(after.connection_overrides.terminal_size, None);
    assert_eq!(after.tags, vec![tag_b.id.clone()]);

    // Invalid full-field updates fail before mutating anything.
    let snapshot = config.clone();
    let mut bad = changed.clone();
    bad.address = "ssh://user:password@host.invalid".into();
    assert_eq!(
        config.update_ssh_host_details(&created.id, bad),
        Err(ConfigError::InvalidHost)
    );
    assert_eq!(config, snapshot);
    let mut bad = changed.clone();
    bad.port = 0;
    assert_eq!(
        config.update_ssh_host_details(&created.id, bad),
        Err(ConfigError::InvalidPort)
    );
    assert_eq!(config, snapshot);
    let mut bad = changed.clone();
    bad.tags = vec![TagId::new("tag-ghost").unwrap()];
    assert_eq!(
        config.update_ssh_host_details(&created.id, bad),
        Err(ConfigError::TagNotFound("tag-ghost".into()))
    );
    assert_eq!(config, snapshot);
    let mut bad = changed.clone();
    bad.tags = vec![tag_b.id.clone(), tag_b.id.clone()];
    assert_eq!(
        config.update_ssh_host_details(&created.id, bad),
        Err(ConfigError::DuplicateHostTag(tag_b.id.clone()))
    );
    assert_eq!(config, snapshot);
    let mut bad = changed;
    bad.name = "   ".into();
    assert_eq!(
        config.update_ssh_host_details(&created.id, bad),
        Err(ConfigError::EmptyField("主机名称"))
    );
    assert_eq!(config, snapshot);
    assert_eq!(
        config.update_ssh_host_details("missing-host", SshHostDetails::from_host(&created)),
        Err(ConfigError::HostNotFound)
    );

    // The whole full-field host and its tag definitions round-trip via Store.
    let dir = tempdir().unwrap();
    let path = dir.path().join(DB_FILE_NAME);
    let mut store = Store::open(&path, Profile::Normal).unwrap();
    let saved = store.save_config(&config).unwrap();
    drop(store);
    let store = Store::open(&path, Profile::Normal).unwrap();
    let loaded = store.load_config().unwrap();
    assert_eq!(loaded, saved);
    assert_eq!(loaded, config);
    let host = loaded.host(&created.id).unwrap();
    assert_eq!(host.notes, "更新后的备注");
    assert_eq!(host.auth_method, AuthMethod::Agent);
    assert_eq!(host.initial_directory.as_deref(), Some("/srv/next"));
    assert_eq!(host.tags, vec![tag_b.id.clone()]);
    assert_eq!(loaded.host_tag_names(host), vec!["orders".to_string()]);
}

/// Sanitized pre-M1 v4 database: old JSON string tags (including duplicates,
/// a case variant, invalid JSON and non-string entries) plus groups/hosts.
fn create_v4_database(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let connection = Connection::open(path).unwrap();
    for sql in &MIGRATIONS[..4] {
        connection.execute_batch(sql).unwrap();
    }
    connection
        .pragma_update(None, "user_version", 4_i64)
        .unwrap();
    connection
        .execute(
            "INSERT INTO groups (id, kind, parent_id, name) VALUES ('grp-old', 'ssh', NULL, '旧分组')",
            [],
        )
        .unwrap();
    let insert = |id: &str, name: &str, tags: &str, notes: &str, favorite: i64| {
        connection
            .execute(
                "INSERT INTO ssh_hosts (id, name, address, port, username, env, group_id, favorite, tags, notes) VALUES (?1, ?2, '192.0.2.50', 22, 'dev', 'test', 'grp-old', ?3, ?4, ?5)",
                params![id, name, favorite, tags, notes],
            )
            .unwrap();
    };
    insert(
        "legacy-a",
        "A",
        r#"["生产","华东","api","生产"]"#,
        "旧备注A",
        1,
    );
    insert("legacy-b", "B", r#"["测试","API"]"#, "旧备注B", 0);
    insert("legacy-c", "C", "not-json", "", 0);
    insert("legacy-d", "D", r#"{"not":"an array"}"#, "", 0);
    insert("legacy-e", "E", r#"[1, "生产", null, {"x": 1}]"#, "", 0);
}

#[test]
fn v4_to_v5_migration_converts_legacy_json_tags_into_stable_ids_and_preserves_every_host() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("normal").join(DB_FILE_NAME);
    create_v4_database(&path);
    let legacy_bytes = fs::read(&path).unwrap();
    let legacy_columns = table_columns(&path, "ssh_hosts");
    assert!(legacy_columns.iter().any(|column| column == "tags"));
    assert!(!table_exists(&path, "tags"));
    let backup_dir = path.parent().unwrap().join(MIGRATION_BACKUP_DIR_NAME);
    assert!(receipt_files(&backup_dir).is_empty());

    let mut store = Store::open(&path, Profile::Normal).unwrap();
    assert_eq!(SCHEMA_VERSION, 5);
    assert_eq!(store.schema_version().unwrap(), 5);
    let receipts = receipt_files(&backup_dir);
    assert_eq!(receipts.len(), 1, "v4 -> v5 must pass the M1-05A gate");
    let receipt = load_receipt(&receipts[0]).unwrap();
    assert_eq!(receipt.schema_version, 4);
    let verified = verify_backup(&backup_dir, &receipt).unwrap();
    assert_eq!(
        verified.schema_version,
        termpier::m1::data_protection::SchemaVersion::V4
    );
    assert_eq!(
        fs::read(receipt.backup_path(&backup_dir).unwrap()).unwrap(),
        legacy_bytes,
        "the pre-migration backup must be the exact v4 bytes"
    );

    let config = store.load_config().unwrap();
    assert_eq!(config.ssh_hosts.len(), 5, "no host may be dropped");
    assert_eq!(config.groups.len(), 1);
    assert_eq!(config.groups[0].name, "旧分组");

    let a = config.host("legacy-a").unwrap();
    let a_names = config.host_tag_names(a);
    assert_eq!(a.tags.len(), 3, "duplicate JSON entries collapse to one ID");
    assert_eq!(&a_names[..2], &["生产".to_string(), "华东".to_string()]);
    assert!(a_names[2].eq_ignore_ascii_case("api"));
    assert_eq!(a.notes, "旧备注A");
    assert!(a.favorite);
    assert_eq!(config.tags.len(), 4, "生产/华东/api/测试 are unique");

    let b = config.host("legacy-b").unwrap();
    assert_eq!(b.tags.len(), 2);
    assert_eq!(config.host_tag_names(b)[0], "测试");
    assert_eq!(
        b.tags[1], a.tags[2],
        "api and API must resolve to one case-insensitive stable ID"
    );
    assert_eq!(config.host_tag_names(b)[1], a_names[2]);

    // Invalid JSON, non-array JSON and non-string array entries never create
    // tag rows; the hosts themselves are retained with empty/valid refs.
    assert!(config.host("legacy-c").unwrap().tags.is_empty());
    assert!(config.host("legacy-d").unwrap().tags.is_empty());
    let e = config.host("legacy-e").unwrap();
    assert_eq!(e.tags, vec![a.tags[0].clone()]);
    assert_eq!(config.host_tag_names(e), vec!["生产".to_string()]);
    assert_eq!(config.validate_tags(), Ok(()));
    assert!(!table_columns(&path, "ssh_hosts")
        .iter()
        .any(|column| column == "tags"));
    assert!(table_exists(&path, "tags"));
    assert!(table_exists(&path, "ssh_host_tags"));

    // Renaming a migrated tag updates only its display name; host IDs stay,
    // and the stable refs survive a save/reload round-trip.
    let prod_id = a.tags[0].clone();
    let api_id = a.tags[2].clone();
    let legacy_a_ids = a.tags.clone();
    let mut edited = config.clone();
    edited.rename_tag(prod_id.as_str(), "生产环境").unwrap();
    assert_eq!(edited.host("legacy-a").unwrap().tags, legacy_a_ids);
    let saved = store.save_config(&edited).unwrap();
    assert_eq!(saved.revision(), 1);
    drop(store);

    let store = Store::open(&path, Profile::Normal).unwrap();
    assert_eq!(store.schema_version().unwrap(), 5);
    assert_eq!(
        receipt_files(&backup_dir).len(),
        1,
        "an already-v5 database must not be backed up again"
    );
    let reloaded = store.load_config().unwrap();
    assert_eq!(reloaded, edited);
    let a = reloaded.host("legacy-a").unwrap();
    assert_eq!(a.tags, legacy_a_ids);
    assert_eq!(reloaded.host_tag_names(a)[0], "生产环境");
    assert_eq!(reloaded.tag(prod_id.as_str()).unwrap().id, prod_id);
    assert_eq!(reloaded.host("legacy-b").unwrap().tags[1], api_id);
}

#[test]
fn every_supported_legacy_schema_migrates_to_v5_after_a_verified_pre_migration_backup() {
    for source_version in 1_usize..=4 {
        let dir = tempdir().unwrap();
        let path = dir.path().join("normal").join(DB_FILE_NAME);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        {
            let connection = Connection::open(&path).unwrap();
            for sql in &MIGRATIONS[..source_version] {
                connection.execute_batch(sql).unwrap();
            }
            connection
                .pragma_update(None, "user_version", source_version as i64)
                .unwrap();
            connection
                .execute(
                    "INSERT INTO groups (id, kind, parent_id, name) VALUES ('grp-old', 'ssh', NULL, '旧分组')",
                    [],
                )
                .unwrap();
            connection
                .execute(
                    "INSERT INTO ssh_hosts (id, name, address, port, username, env, group_id) VALUES ('host-old', '旧主机', '192.0.2.60', 22, 'old', 'test', 'grp-old')",
                    [],
                )
                .unwrap();
            if source_version >= 3 {
                connection
                    .execute(
                        "UPDATE ssh_hosts SET tags = ?1 WHERE id = 'host-old'",
                        params![r#"["旧标签","legacy"]"#],
                    )
                    .unwrap();
            }
        }
        let backup_dir = path.parent().unwrap().join(MIGRATION_BACKUP_DIR_NAME);
        let store = Store::open(&path, Profile::Normal).unwrap();
        assert_eq!(store.schema_version().unwrap(), 5);
        assert_eq!(SCHEMA_VERSION, 5);
        let receipts = receipt_files(&backup_dir);
        assert_eq!(
            receipts.len(),
            1,
            "v{source_version}: expected exactly one pre-migration backup"
        );
        let receipt = load_receipt(&receipts[0]).unwrap();
        assert_eq!(receipt.schema_version, source_version as i64);
        verify_backup(&backup_dir, &receipt).unwrap();
        let config = store.load_config().unwrap();
        let host = config.host("host-old").unwrap();
        assert_eq!(host.address, "192.0.2.60");
        assert_eq!(host.group_id.as_deref(), Some("grp-old"));
        if source_version >= 3 {
            assert_eq!(host.tags.len(), 2);
            assert_eq!(
                config.host_tag_names(host),
                vec!["旧标签".to_string(), "legacy".to_string()]
            );
            assert_eq!(config.tags.len(), 2);
        } else {
            assert!(host.tags.is_empty());
            assert!(config.tags.is_empty());
        }
        assert_eq!(config.validate_tags(), Ok(()));
        assert!(table_exists(&path, "tags"));
        assert!(table_exists(&path, "ssh_host_tags"));
    }
}
