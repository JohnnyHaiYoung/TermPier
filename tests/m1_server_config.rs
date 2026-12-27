//! M1-03 server configuration model: new non-sensitive fields, serde
//! compatibility,Store round-trip and the v3 -> v4 schema migration.
//!
//! These tests only use tempfile directories and sanitized/legacy sample rows.
//! They never contact a network, read real user data, or claim that ProxyJump
//! routes connections in M1 (it is a stored configuration string for M2).

use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::tempdir;
use termpier::config::ConfigState;
use termpier::m1::data_protection::{load_receipt, verify_backup, SchemaVersion};
use termpier::model::{
    AuthMethod, ConnectionOverrides, EnvTag, GroupKind, SshHostConfig, SshHostDraft, TagId,
    TerminalSize, PROXY_JUMP_ROUTING_SUPPORTED,
};
use termpier::store::{
    Profile, Store, DB_FILE_NAME, MIGRATIONS, MIGRATION_BACKUP_DIR_NAME, SCHEMA_VERSION,
};

fn host_draft(name: &str, group_id: Option<String>) -> SshHostDraft {
    SshHostDraft {
        name: name.into(),
        address: "192.0.2.10".into(),
        port: 2222,
        username: "dev".into(),
        env: EnvTag::Test,
        group_id,
    }
}

fn json_keys(value: &Value) -> BTreeSet<String> {
    value
        .as_object()
        .expect("expected a JSON object")
        .keys()
        .cloned()
        .collect()
}

fn key_set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).to_string()).collect()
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

fn user_version(path: &Path) -> i64 {
    Connection::open(path)
        .unwrap()
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap()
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

/// Builds a sanitized pre-M1 v3 database using the frozen production migration
/// SQL. It deliberately uses only public sample addresses and fictional keys.
fn create_v3_database(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let connection = Connection::open(path).unwrap();
    for sql in &MIGRATIONS[..3] {
        connection.execute_batch(sql).unwrap();
    }
    connection
        .pragma_update(None, "user_version", 3_i64)
        .unwrap();
    connection
        .execute(
            "INSERT INTO groups (id, kind, parent_id, name) VALUES ('grp-legacy', 'ssh', NULL, '旧分组')",
            [],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO groups (id, kind, parent_id, name) VALUES ('grp-legacy-child', 'ssh', 'grp-legacy', '旧子组')",
            [],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO ssh_hosts (id, name, address, port, username, env, group_id, auth_method, identity_file, credential_ref, favorite, last_used_at, tags) VALUES ('host-legacy', '旧主机', '192.0.2.10', 2222, 'legacy', 'production', 'grp-legacy', 'public_key', 'C:/keys/legacy.pub', 'normal:host-legacy:password', 1, 1700000000, ?1)",
            params![r#"["旧标签","legacy"]"#],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO db_configs (id, name, engine, host, port, username, database, group_id) VALUES ('db-legacy', '旧库配置', 'postgresql', 'db.internal', 5432, 'app', 'orders', NULL)",
            [],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO known_hosts (host, port, algorithm, fingerprint, updated_at) VALUES ('192.0.2.10', 2222, 'ssh-ed25519', 'SHA256:legacy-v3', 1700000000)",
            [],
        )
        .unwrap();
}

#[test]
fn old_json_without_new_fields_deserializes_with_defaults_and_roundtrips() {
    // This is the exact shape a pre-M1 (v3) SshHostConfig serialized to.
    let old_json = r#"{
        "id": "host-legacy-json",
        "name": "api-legacy",
        "address": "192.0.2.20",
        "port": 2222,
        "username": "dev",
        "env": "test",
        "group_id": "grp-legacy",
        "auth_method": "public_key",
        "identity_file": "C:/keys/id_ed25519.pub",
        "credential_ref": "normal:host-legacy-json:password",
        "favorite": true,
        "last_used_at": 1700000000,
        "tags": ["prod", "订单"]
    }"#;
    let host: SshHostConfig = serde_json::from_str(old_json).expect("old JSON must still load");
    assert_eq!(host.id, "host-legacy-json");
    assert_eq!(host.name, "api-legacy");
    assert_eq!(host.address, "192.0.2.20");
    assert_eq!(host.port, 2222);
    assert_eq!(host.username, "dev");
    assert_eq!(host.env, EnvTag::Test);
    assert_eq!(host.group_id.as_deref(), Some("grp-legacy"));
    assert_eq!(host.auth_method, AuthMethod::PublicKey);
    assert_eq!(
        host.identity_file.as_deref(),
        Some("C:/keys/id_ed25519.pub")
    );
    assert_eq!(
        host.credential_ref.as_deref(),
        Some("normal:host-legacy-json:password")
    );
    assert!(host.favorite);
    assert_eq!(host.last_used_at, Some(1_700_000_000));
    // Tag references are opaque validated tokens. Raw host JSON from before the
    // tag-ID schema still decodes; persisted legacy rows get real migrated tag
    // definitions via the v5 database migration (not via this JSON path).
    assert_eq!(
        host.tags,
        vec![TagId::new("prod").unwrap(), TagId::new("订单").unwrap()]
    );

    // New fields are absent from that JSON, so serde(default) supplies only
    // inert empty/default values and nothing is invented.
    assert_eq!(host.notes, "");
    assert_eq!(host.proxy_jump, None);
    assert_eq!(host.initial_directory, None);
    assert_eq!(host.connection_overrides, ConnectionOverrides::default());
    assert!(host.connection_overrides.keepalive_secs.is_none());
    assert!(host.connection_overrides.terminal_size.is_none());

    let encoded = serde_json::to_value(&host).unwrap();
    assert_eq!(encoded["notes"], json!(""));
    assert!(encoded["proxy_jump"].is_null());
    assert!(encoded["initial_directory"].is_null());
    assert_eq!(
        serde_json::from_value::<SshHostConfig>(encoded).unwrap(),
        host
    );

    // Partial nested override JSON also defaults missing members.
    let overrides: ConnectionOverrides = serde_json::from_str(r#"{"keepalive_secs": 12}"#).unwrap();
    assert_eq!(overrides.keepalive_secs, Some(12));
    assert_eq!(overrides.terminal_size, None);
    let overrides: ConnectionOverrides =
        serde_json::from_str(r#"{"terminal_size": {"cols": 120}}"#).unwrap();
    assert_eq!(overrides.keepalive_secs, None);
    assert_eq!(
        overrides.terminal_size,
        Some(TerminalSize {
            cols: 120,
            rows: 24
        })
    );
    assert_eq!(
        serde_json::from_str::<ConnectionOverrides>("{}").unwrap(),
        ConnectionOverrides::default()
    );
}

#[test]
fn new_fields_save_and_reload_roundtrip_preserving_id_tags_group_and_env() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("normal").join(DB_FILE_NAME);
    let mut store = Store::open(&path, Profile::Normal).unwrap();

    let mut config = ConfigState::default();
    let source_group = config.add_group(GroupKind::Ssh, "生产", None).unwrap();
    let target_group = config.add_group(GroupKind::Ssh, "预发布", None).unwrap();
    let created = config
        .add_ssh_host(host_draft("api-01", Some(source_group.id.clone())))
        .unwrap();
    assert_eq!(created.notes, "");
    assert_eq!(created.proxy_jump, None);
    assert_eq!(created.initial_directory, None);
    assert_eq!(created.connection_overrides, ConnectionOverrides::default());

    let mut extended = created.clone();
    let core_tag = config.add_tag("核心").unwrap();
    let orders_tag = config.add_tag("orders").unwrap();
    extended.tags = vec![core_tag.id.clone(), orders_tag.id.clone()];
    extended.favorite = true;
    extended.last_used_at = Some(1_700_000_000);
    extended.auth_method = AuthMethod::PublicKey;
    extended.identity_file = Some("C:/keys/api-01.pub".into());
    extended.credential_ref = Some("normal:api-01:password".into());
    extended.notes = "备注：仅工作日维护窗口操作。".into();
    extended.proxy_jump = Some("ops@bastion.example:2222".into());
    extended.initial_directory = Some("/srv/orders".into());
    extended.connection_overrides = ConnectionOverrides {
        keepalive_secs: Some(45),
        terminal_size: Some(TerminalSize {
            cols: 132,
            rows: 43,
        }),
    };
    config.ssh_hosts[0] = extended.clone();

    let saved = store.save_config(&config).unwrap();
    assert_eq!(saved.revision(), 1);
    let loaded = store.load_config().unwrap();
    assert_eq!(loaded.revision(), 1);
    assert_eq!(loaded, config);
    let loaded_host = loaded.host(&created.id).unwrap();
    assert_eq!(loaded_host, &extended);
    assert_eq!(loaded_host.id, created.id);
    assert_eq!(loaded_host.connection_overrides.keepalive_secs, Some(45));
    assert_eq!(
        loaded_host.connection_overrides.terminal_size,
        Some(TerminalSize {
            cols: 132,
            rows: 43
        })
    );
    assert_eq!(loaded_host.notes, "备注：仅工作日维护窗口操作。");
    assert_eq!(
        loaded_host.proxy_jump.as_deref(),
        Some("ops@bastion.example:2222")
    );
    assert_eq!(
        loaded_host.initial_directory.as_deref(),
        Some("/srv/orders")
    );
    assert_eq!(
        loaded_host.tags,
        vec![core_tag.id.clone(), orders_tag.id.clone()]
    );
    assert_eq!(
        loaded.host_tag_names(loaded_host),
        vec!["核心".to_string(), "orders".to_string()]
    );
    assert_eq!(loaded.tags.len(), 2);
    assert_eq!(loaded.tag(core_tag.id.as_str()).unwrap().name, "核心");
    assert_eq!(
        loaded_host.group_id.as_deref(),
        Some(source_group.id.as_str())
    );
    assert_eq!(loaded_host.env, EnvTag::Test);
    assert_eq!(loaded_host.auth_method, AuthMethod::PublicKey);
    assert!(loaded_host.favorite);
    drop(store);

    // Raw SQLite rows carry the new non-sensitive columns; no reconnect needed
    // for the JSON override to be persisted in its structured form.
    let columns = table_columns(&path, "ssh_hosts");
    for expected in [
        "notes",
        "proxy_jump",
        "initial_directory",
        "connection_overrides",
    ] {
        assert!(
            columns.iter().any(|column| column == expected),
            "missing column {expected}: {columns:?}"
        );
    }
    {
        let connection = Connection::open(&path).unwrap();
        let (notes, proxy_jump, initial_directory, overrides): (
            String,
            Option<String>,
            Option<String>,
            String,
        ) = connection
            .query_row(
                "SELECT notes, proxy_jump, initial_directory, connection_overrides FROM ssh_hosts WHERE id = ?1",
                params![created.id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(notes, "备注：仅工作日维护窗口操作。");
        assert_eq!(proxy_jump.as_deref(), Some("ops@bastion.example:2222"));
        assert_eq!(initial_directory.as_deref(), Some("/srv/orders"));
        let overrides: Value = serde_json::from_str(&overrides).unwrap();
        assert_eq!(
            overrides,
            json!({"keepalive_secs": 45, "terminal_size": {"cols": 132, "rows": 43}})
        );
    }

    // Reopen (as a fresh process would) and then exercise existing CRUD: editing
    // core fields or moving groups keeps identity, tags, env and the new fields.
    let mut store = Store::open(&path, Profile::Normal).unwrap();
    let mut edited = store.load_config().unwrap();
    assert_eq!(edited, config);
    edited
        .update_ssh_host(
            &created.id,
            SshHostDraft {
                name: "api-01-renamed".into(),
                address: "192.0.2.99".into(),
                port: 2200,
                username: "ops".into(),
                env: EnvTag::Staging,
                group_id: Some(target_group.id.clone()),
            },
        )
        .unwrap();
    let after_edit = edited.host(&created.id).unwrap();
    assert_eq!(after_edit.id, created.id);
    assert_eq!(after_edit.name, "api-01-renamed");
    assert_eq!(
        after_edit.group_id.as_deref(),
        Some(target_group.id.as_str())
    );
    assert_eq!(after_edit.env, EnvTag::Staging);
    assert_eq!(after_edit.tags, extended.tags);
    assert_eq!(after_edit.notes, extended.notes);
    assert_eq!(after_edit.proxy_jump, extended.proxy_jump);
    assert_eq!(after_edit.initial_directory, extended.initial_directory);
    assert_eq!(
        after_edit.connection_overrides,
        extended.connection_overrides
    );
    assert_eq!(after_edit.credential_ref, extended.credential_ref);
    assert_eq!(after_edit.identity_file, extended.identity_file);
    edited
        .rename_group(GroupKind::Ssh, &target_group.id, "预发布-改名")
        .unwrap();
    let saved = store.save_config(&edited).unwrap();
    assert_eq!(saved.revision(), 2);
    let reloaded = store.load_config().unwrap();
    assert_eq!(reloaded, edited);
    assert_eq!(
        reloaded.host(&created.id).unwrap().group_id.as_deref(),
        Some(target_group.id.as_str())
    );
    assert_eq!(
        reloaded.group(&target_group.id).unwrap().name,
        "预发布-改名"
    );

    // Clearing the optional fields round-trips as explicit defaults, not stale data.
    let mut cleared = reloaded;
    let host = cleared
        .ssh_hosts
        .iter_mut()
        .find(|h| h.id == created.id)
        .unwrap();
    host.notes.clear();
    host.proxy_jump = None;
    host.initial_directory = None;
    host.connection_overrides = ConnectionOverrides::default();
    let saved = store.save_config(&cleared).unwrap();
    assert_eq!(saved.revision(), 3);
    drop(store);
    let store = Store::open(&path, Profile::Normal).unwrap();
    let reloaded = store.load_config().unwrap();
    assert_eq!(reloaded, cleared);
    let host = reloaded.host(&created.id).unwrap();
    assert_eq!(host.notes, "");
    assert_eq!(host.proxy_jump, None);
    assert_eq!(host.initial_directory, None);
    assert_eq!(host.connection_overrides, ConnectionOverrides::default());
    assert_eq!(host.tags, extended.tags);
    assert_eq!(host.id, created.id);
    assert_eq!(host.env, EnvTag::Staging);
}

#[test]
fn v3_database_is_backed_up_then_migrated_to_v5_keeping_every_old_row() {
    assert_eq!(MIGRATIONS.len() as i64, SCHEMA_VERSION);
    assert_eq!(SCHEMA_VERSION, 5);
    let dir = tempdir().unwrap();
    let path = dir.path().join("normal").join(DB_FILE_NAME);
    create_v3_database(&path);
    assert_eq!(user_version(&path), 3);
    let v3_columns = table_columns(&path, "ssh_hosts");
    for absent in [
        "notes",
        "proxy_jump",
        "initial_directory",
        "connection_overrides",
    ] {
        assert!(
            !v3_columns.iter().any(|column| column == absent),
            "v3 must not already have {absent}: {v3_columns:?}"
        );
    }
    let legacy_bytes = fs::read(&path).unwrap();
    let backup_dir = path.parent().unwrap().join(MIGRATION_BACKUP_DIR_NAME);
    assert!(receipt_files(&backup_dir).is_empty());

    let mut store = Store::open(&path, Profile::Normal).unwrap();
    assert_eq!(SCHEMA_VERSION, 5);
    assert_eq!(store.schema_version().unwrap(), 5);
    assert_eq!(user_version(&path), 5);

    // M1-05A gate: a verified closed-file backup of the v3 bytes is made first
    // by Store::open; this matches data_protection's supported-version constants.
    let receipts = receipt_files(&backup_dir);
    assert_eq!(receipts.len(), 1, "expected one pre-migration receipt");
    let receipt = load_receipt(&receipts[0]).unwrap();
    assert_eq!(receipt.source_file_name, DB_FILE_NAME);
    assert_eq!(receipt.schema_version, 3);
    let verified = verify_backup(&backup_dir, &receipt).unwrap();
    assert_eq!(verified.schema_version, SchemaVersion::V3);
    assert_eq!(
        fs::read(receipt.backup_path(&backup_dir).unwrap()).unwrap(),
        legacy_bytes,
        "the pre-migration backup must be the exact v3 bytes"
    );

    // Existing groups, hosts, database config and host trust records survive.
    let config = store.load_config().unwrap();
    assert_eq!(config.groups.len(), 2);
    let root_group = config.group("grp-legacy").unwrap();
    assert_eq!(root_group.kind, GroupKind::Ssh);
    assert_eq!(root_group.name, "旧分组");
    assert_eq!(root_group.parent_id, None);
    let child_group = config.group("grp-legacy-child").unwrap();
    assert_eq!(child_group.parent_id.as_deref(), Some("grp-legacy"));
    assert_eq!(child_group.name, "旧子组");

    assert_eq!(config.ssh_hosts.len(), 1);
    let host = config.host("host-legacy").unwrap();
    assert_eq!(host.name, "旧主机");
    assert_eq!(host.address, "192.0.2.10");
    assert_eq!(host.port, 2222);
    assert_eq!(host.username, "legacy");
    assert_eq!(host.env, EnvTag::Production);
    assert_eq!(host.group_id.as_deref(), Some("grp-legacy"));
    assert_eq!(host.auth_method, AuthMethod::PublicKey);
    assert_eq!(host.identity_file.as_deref(), Some("C:/keys/legacy.pub"));
    assert_eq!(
        host.credential_ref.as_deref(),
        Some("normal:host-legacy:password")
    );
    assert!(host.favorite);
    assert_eq!(host.last_used_at, Some(1_700_000_000));
    let legacy_tag_ids = host.tags.clone();
    assert_eq!(legacy_tag_ids.len(), 2);
    assert_eq!(
        config.host_tag_names(host),
        vec!["旧标签".to_string(), "legacy".to_string()]
    );
    assert_eq!(config.tags.len(), 2);
    assert!(config
        .tags
        .iter()
        .all(|tag| legacy_tag_ids.contains(&tag.id)));
    // v4 defaults for rows that predate the new columns.
    assert_eq!(host.notes, "");
    assert_eq!(host.proxy_jump, None);
    assert_eq!(host.initial_directory, None);
    assert_eq!(host.connection_overrides, ConnectionOverrides::default());

    assert_eq!(config.db_configs.len(), 1);
    let db = &config.db_configs[0];
    assert_eq!(db.id, "db-legacy");
    assert_eq!(db.name, "旧库配置");
    assert_eq!(db.host, "db.internal");
    assert_eq!(db.port, Some(5432));
    assert_eq!(db.username, "app");
    assert_eq!(db.database, "orders");
    let keys = store.known_host_keys("192.0.2.10", 2222).unwrap();
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0].fingerprint, "SHA256:legacy-v3");

    let v5_columns = table_columns(&path, "ssh_hosts");
    for expected in [
        "notes",
        "proxy_jump",
        "initial_directory",
        "connection_overrides",
    ] {
        assert!(
            v5_columns.iter().any(|column| column == expected),
            "v4 column missing after v5 migration: {expected}"
        );
    }
    assert!(
        !v5_columns.iter().any(|column| column == "tags"),
        "legacy string tags column must be dropped by v5"
    );
    {
        let connection = Connection::open(&path).unwrap();
        let tag_tables: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name IN ('tags', 'ssh_host_tags')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(tag_tables, 2, "v5 tag tables must be created");
    }

    // The migrated old row can now persist the new fields, and reopening an
    // already-v5 database is idempotent: no new backup, no further migration.
    let mut extended = config.clone();
    let migrated_host = extended
        .ssh_hosts
        .iter_mut()
        .find(|h| h.id == "host-legacy")
        .unwrap();
    migrated_host.notes = "迁移后添加的备注".into();
    migrated_host.proxy_jump = Some("ops@bastion.example".into());
    migrated_host.initial_directory = Some("/srv/legacy".into());
    migrated_host.connection_overrides = ConnectionOverrides {
        keepalive_secs: Some(30),
        terminal_size: Some(TerminalSize {
            cols: 100,
            rows: 30,
        }),
    };
    let saved = store.save_config(&extended).unwrap();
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
    assert_eq!(reloaded, extended);
    let host = reloaded.host("host-legacy").unwrap();
    assert_eq!(host.name, "旧主机");
    assert_eq!(host.tags, legacy_tag_ids);
    assert_eq!(
        reloaded.host_tag_names(host),
        vec!["旧标签".to_string(), "legacy".to_string()]
    );
    assert_eq!(host.notes, "迁移后添加的备注");
    assert_eq!(host.proxy_jump.as_deref(), Some("ops@bastion.example"));
    assert_eq!(host.initial_directory.as_deref(), Some("/srv/legacy"));
    assert_eq!(
        host.connection_overrides,
        ConnectionOverrides {
            keepalive_secs: Some(30),
            terminal_size: Some(TerminalSize {
                cols: 100,
                rows: 30
            }),
        }
    );
}

#[test]
fn v1_to_v4_databases_also_migrate_to_v5_with_default_new_fields() {
    for source_version in [1_usize, 2_usize, 3_usize, 4_usize] {
        let dir = tempdir().unwrap();
        let path = dir.path().join(DB_FILE_NAME);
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
                    "INSERT INTO ssh_hosts (id, name, address, port, username, env, group_id) VALUES ('host-old', '旧主机', '192.0.2.30', 22, 'old', 'test', 'grp-old')",
                    [],
                )
                .unwrap();
        }
        let backup_dir = path.parent().unwrap().join(MIGRATION_BACKUP_DIR_NAME);
        let store = Store::open(&path, Profile::Normal).unwrap();
        assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
        assert_eq!(SCHEMA_VERSION, 5);
        assert_eq!(
            receipt_files(&backup_dir).len(),
            1,
            "v{source_version}: expected the M1-05A pre-migration backup"
        );
        let receipt = load_receipt(&receipt_files(&backup_dir)[0]).unwrap();
        assert_eq!(receipt.schema_version, source_version as i64);
        verify_backup(&backup_dir, &receipt).unwrap();
        let config = store.load_config().unwrap();
        let host = config
            .host("host-old")
            .unwrap_or_else(|| panic!("v{source_version}: legacy host lost during migration"));
        assert_eq!(host.address, "192.0.2.30");
        assert_eq!(host.group_id.as_deref(), Some("grp-old"));
        assert_eq!(host.notes, "");
        assert_eq!(host.proxy_jump, None);
        assert_eq!(host.initial_directory, None);
        assert_eq!(host.connection_overrides, ConnectionOverrides::default());
        assert!(host.tags.is_empty());
        assert!(table_columns(&path, "ssh_hosts")
            .iter()
            .any(|column| column == "connection_overrides"));
        let tag_tables: i64 = Connection::open(&path)
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name IN ('tags', 'ssh_host_tags')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(tag_tables, 2);
    }
}

#[test]
fn proxy_jump_is_stored_configuration_only_and_never_claims_a_connection() {
    // The single public capability flag for M1 is false, and the serialized
    // model has no connection-status field that could imply a successful jump.
    assert!(!PROXY_JUMP_ROUTING_SUPPORTED);
    let dir = tempdir().unwrap();
    let path = dir.path().join(DB_FILE_NAME);
    let mut store = Store::open(&path, Profile::Normal).unwrap();
    let mut config = ConfigState::default();
    let mut host = config.add_ssh_host(host_draft("jump-demo", None)).unwrap();
    host.proxy_jump = Some("ops@bastion.example:2222".into());
    config.ssh_hosts[0] = host.clone();

    // Setting the string changes exactly one persisted field: there is no
    // derived connection state, status, or side effect anywhere else in config.
    let without = SshHostConfig {
        proxy_jump: None,
        ..host.clone()
    };
    let with_json = serde_json::to_value(&host).unwrap();
    let without_json = serde_json::to_value(&without).unwrap();
    assert_eq!(with_json["proxy_jump"], json!("ops@bastion.example:2222"));
    let differing: BTreeSet<String> = with_json
        .as_object()
        .unwrap()
        .iter()
        .filter(|(key, value)| without_json.get(key.as_str()) != Some(*value))
        .map(|(key, _)| key.clone())
        .collect();
    assert_eq!(differing, key_set(&["proxy_jump"]));
    let shape = json_keys(&with_json);
    for forbidden in [
        "connected",
        "connection_status",
        "connection_result",
        "connection_test",
        "proxy_connected",
        "route_ready",
        "reachable",
    ] {
        assert!(
            !shape.contains(forbidden),
            "Unexpected connection capability field: {forbidden}"
        );
    }
    assert!(shape.contains("proxy_jump"));
    assert_eq!(config.ssh_hosts.len(), 1);
    assert_eq!(config.groups.len(), 0);

    // Saving and reloading keeps the string as data only; the reloaded model
    // still has no status field and no other host field was invented.
    store.save_config(&config).unwrap();
    let loaded = store.load_config().unwrap();
    let reloaded = loaded.host(&host.id).unwrap();
    assert_eq!(
        reloaded.proxy_jump.as_deref(),
        Some("ops@bastion.example:2222")
    );
    let reloaded_json = serde_json::to_value(reloaded).unwrap();
    assert_eq!(json_keys(&reloaded_json), shape);
    assert_eq!(
        serde_json::from_value::<SshHostConfig>(reloaded_json).unwrap(),
        *reloaded
    );
    assert_eq!(loaded.ssh_hosts.len(), 1);
    assert_eq!(loaded.ssh_hosts[0].name, "jump-demo");
}

#[test]
fn host_configuration_has_no_secret_fields_and_never_retains_secret_json() {
    let dir = tempdir().unwrap();
    let path = dir.path().join(DB_FILE_NAME);
    let mut config = ConfigState::default();
    let host = config
        .add_ssh_host(host_draft("secret-shape", None))
        .unwrap();
    let value = serde_json::to_value(&host).unwrap();

    // Only non-sensitive configuration keys exist on the serialized model.
    assert_eq!(
        json_keys(&value),
        key_set(&[
            "id",
            "name",
            "address",
            "port",
            "username",
            "env",
            "group_id",
            "auth_method",
            "identity_file",
            "credential_ref",
            "favorite",
            "last_used_at",
            "tags",
            "notes",
            "proxy_jump",
            "initial_directory",
            "connection_overrides",
        ])
    );
    for forbidden in [
        "password",
        "passphrase",
        "private_key",
        "key_body",
        "secret",
        "token",
        "credential_value",
    ] {
        assert!(!json_keys(&value).contains(forbidden));
    }

    // Even a hand-edited/legacy JSON payload with extra secret fields cannot
    // smuggle them into the model: serde ignores unknown keys and re-encoding
    // contains only the permitted configuration fields.
    let mut with_secrets = value.clone();
    let object = with_secrets.as_object_mut().unwrap();
    object.insert("password".into(), json!("M1-SECRET-PASSWORD-7f3a"));
    object.insert(
        "private_key".into(),
        json!("-----BEGIN OPENSSH PRIVATE KEY-----\nM1-SECRET-KEY-BODY\n-----END OPENSSH PRIVATE KEY-----"),
    );
    object.insert("passphrase".into(), json!("M1-SECRET-PASSPHRASE-91cd"));
    let parsed: SshHostConfig =
        serde_json::from_value(with_secrets).expect("unknown JSON fields are ignored");
    let reparsed = serde_json::to_string(&parsed).unwrap();
    assert!(!reparsed.contains("M1-SECRET-"));
    assert!(!reparsed.contains("BEGIN OPENSSH PRIVATE KEY"));
    // (Do not search for the bare word "password": the non-secret
    // auth_method enum value is legitimately spelled "password".)
    let reparsed_value: Value = serde_json::from_str(&reparsed).unwrap();
    let reparsed_keys = json_keys(&reparsed_value);
    for forbidden in ["password", "passphrase", "private_key", "secret", "token"] {
        assert!(!reparsed_keys.contains(forbidden));
    }
    assert_eq!(reparsed_keys, json_keys(&value));

    // Persisting that parsed host never writes the supplied secret markers to
    // the SQLite file, and the ssh_hosts schema has no secret-bearing columns.
    config.ssh_hosts[0] = parsed;
    let mut store = Store::open(&path, Profile::Normal).unwrap();
    store.save_config(&config).unwrap();
    drop(store);
    let raw = fs::read(&path).unwrap();
    let raw_text = String::from_utf8_lossy(&raw);
    assert!(!raw_text.contains("M1-SECRET-"));
    assert!(!raw_text.contains("BEGIN OPENSSH PRIVATE KEY"));
    let columns = table_columns(&path, "ssh_hosts");
    for column in &columns {
        let lowered = column.to_ascii_lowercase();
        for forbidden in [
            "password",
            "passwd",
            "passphrase",
            "private_key",
            "secret",
            "token",
        ] {
            assert!(
                !lowered.contains(forbidden),
                "secret-bearing column {column} in ssh_hosts"
            );
        }
    }
    for expected in [
        "notes",
        "proxy_jump",
        "initial_directory",
        "connection_overrides",
    ] {
        assert!(columns.iter().any(|column| column == expected));
    }

    // ConnectionOverrides is a closed numeric shape; extra secret keys are
    // dropped during deserialization and never appear when re-serialized.
    let overrides = ConnectionOverrides {
        keepalive_secs: Some(30),
        terminal_size: Some(TerminalSize {
            cols: 100,
            rows: 30,
        }),
    };
    let serialized = serde_json::to_value(overrides).unwrap();
    assert_eq!(
        json_keys(&serialized),
        key_set(&["keepalive_secs", "terminal_size"])
    );
    assert_eq!(
        json_keys(&serialized["terminal_size"]),
        key_set(&["cols", "rows"])
    );
    let tampered: ConnectionOverrides = serde_json::from_value(json!({
        "keepalive_secs": 30,
        "terminal_size": {"cols": 100, "rows": 30},
        "password": "M1-SECRET-PASSWORD-7f3a",
        "private_key": "M1-SECRET-KEY-BODY"
    }))
    .unwrap();
    assert_eq!(tampered, overrides);
    let encoded = serde_json::to_string(&tampered).unwrap();
    assert!(!encoded.contains("M1-SECRET-"));
    assert!(!encoded.contains("password"));
    assert!(!encoded.contains("private_key"));
}
