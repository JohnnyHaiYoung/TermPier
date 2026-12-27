//! M0-06 SQLite migration/corruption-recovery probes.
//! These tests exercise the real store and a real SQLite file on the host;
//! they do not substitute for macOS/Linux keyring evidence.

use rusqlite::Connection;
use std::fs;
use termpier::model::{AuthMethod, LayoutPrefs, Settings, ThemeSetting};
use termpier::store::{Profile, Store, StoreError, DB_FILE_NAME, MIGRATIONS, SCHEMA_VERSION};

fn source_version_db(path: &std::path::Path, version: usize) {
    let conn = Connection::open(path).unwrap();
    for sql in &MIGRATIONS[..version] {
        conn.execute_batch(sql).unwrap();
    }
    conn.pragma_update(None, "user_version", version as i64)
        .unwrap();
    conn.execute(
        "INSERT INTO groups (id, kind, parent_id, name) VALUES ('legacy-group', 'ssh', NULL, '旧分组')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO ssh_hosts (id, name, address, port, username, env, group_id) VALUES ('legacy-host', '旧主机', '192.0.2.10', 2222, 'dev', 'test', 'legacy-group')",
        [],
    )
    .unwrap();
    if version >= 2 {
        conn.execute(
            "INSERT INTO known_hosts (host, port, algorithm, fingerprint) VALUES ('192.0.2.10', 2222, 'ssh-ed25519', 'SHA256:legacy')",
            [],
        )
        .unwrap();
    }
}

#[test]
fn migration_from_v1_and_v2_adds_v3_columns_without_losing_legacy_rows() {
    for source in [1_usize, 2] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DB_FILE_NAME);
        source_version_db(&path, source);

        let store = Store::open(&path, Profile::Normal).unwrap();
        assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
        let config = store.load_config().unwrap();
        assert_eq!(config.groups.len(), 1, "v{source}: group lost");
        assert_eq!(config.groups[0].name, "旧分组");
        let host = config
            .ssh_hosts
            .iter()
            .find(|h| h.id == "legacy-host")
            .unwrap();
        assert_eq!(host.address, "192.0.2.10");
        assert_eq!(host.port, 2222);
        assert_eq!(host.auth_method, AuthMethod::Password);
        assert_eq!(host.identity_file, None);
        assert_eq!(host.favorite, false);
        assert!(host.tags.is_empty());
        assert_eq!(host.credential_ref, None);
        if source >= 2 {
            let keys = store.known_host_keys("192.0.2.10", 2222).unwrap();
            assert_eq!(keys.len(), 1);
            assert_eq!(keys[0].fingerprint, "SHA256:legacy");
        }

        // Reopening an already upgraded database is idempotent and must not
        // attempt the ALTER TABLE sequence a second time.
        drop(store);
        let reopened = Store::open(&path, Profile::Normal).unwrap();
        assert_eq!(reopened.schema_version().unwrap(), SCHEMA_VERSION);
        assert_eq!(reopened.load_config().unwrap().ssh_hosts.len(), 1);
        eprintln!("M0_MIGRATION_OK from_version={source} to_version={SCHEMA_VERSION} legacy_rows_preserved=true");
    }
}

#[test]
fn failed_v3_migration_rolls_back_partial_schema_changes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DB_FILE_NAME);
    source_version_db(&path, 2);
    {
        let conn = Connection::open(&path).unwrap();
        // Pretend an interrupted/manual attempt already added a later column.
        // The next ALTER in V3 (favorite) must fail; earlier ALTERs in the same
        // transaction must be rolled back, keeping schema v2 intact.
        conn.execute("ALTER TABLE ssh_hosts ADD COLUMN favorite INTEGER", [])
            .unwrap();
    }
    let error = match Store::open(&path, Profile::Normal) {
        Ok(_) => panic!("migration should fail in this fault-injection test"),
        Err(error) => error,
    };
    assert!(
        matches!(error, StoreError::Sqlite(_)),
        "unexpected error: {error}"
    );
    let conn = Connection::open(&path).unwrap();
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        version, 2,
        "a failed migration must not commit user_version"
    );
    let mut stmt = conn.prepare("PRAGMA table_info(ssh_hosts)").unwrap();
    let columns: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert!(
        !columns.iter().any(|c| c == "auth_method"),
        "partial V3 columns leaked: {columns:?}"
    );
    assert!(columns.iter().any(|c| c == "favorite"));
    let groups: i64 = conn
        .query_row("SELECT COUNT(*) FROM groups", [], |r| r.get(0))
        .unwrap();
    assert_eq!(groups, 1);
    eprintln!("M0_MIGRATION_ROLLBACK_OK version_after_failure=2 partial_v3_columns_leaked=false");
}

#[test]
fn corrupted_sqlite_is_rejected_and_a_closed_file_backup_restores_reference_data() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DB_FILE_NAME);
    let backup = dir.path().join("termpier-before-risk.sqlite3");
    let expected_settings = Settings {
        theme: ThemeSetting::Dark,
        terminal_font_size: 19,
        show_hidden_files: true,
        ssh_keepalive_secs: 30,
        hosts_recent_first: false,
    };
    let expected_layout = LayoutPrefs {
        left_visible: false,
        right_visible: true,
        left_width: 311.0,
        right_width: 241.0,
    };
    {
        let mut store = Store::open(&path, Profile::Normal).unwrap();
        store.save_settings(&expected_settings).unwrap();
        store
            .save_layout("host-before-risk", &expected_layout)
            .unwrap();
    }
    // Stop writers first (Store is dropped), then make a plain closed-file backup.
    fs::copy(&path, &backup).unwrap();
    let integrity: String = Connection::open(&backup)
        .unwrap()
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .unwrap();
    assert_eq!(integrity, "ok");

    // Corrupt the live database header. Opening must fail, not silently reset it.
    let mut bytes = fs::read(&path).unwrap();
    bytes[..16].copy_from_slice(b"not a sqlite db!");
    fs::write(&path, &bytes).unwrap();
    let err = match Store::open(&path, Profile::Normal) {
        Ok(_) => panic!("corrupt database should be rejected"),
        Err(err) => err,
    };
    assert!(
        matches!(err, StoreError::Sqlite(_)),
        "unexpected error: {err}"
    );
    assert!(
        path.exists(),
        "corrupt database must remain on disk for diagnosis"
    );

    // Restore the known-good backup and verify the original configuration is
    // readable again. This is an explicit closed-file copy, not a claim that
    // TermPier already has an automatic corruption-recovery UI.
    fs::copy(&backup, &path).unwrap();
    let restored = Store::open(&path, Profile::Normal).unwrap();
    assert_eq!(restored.schema_version().unwrap(), SCHEMA_VERSION);
    let settings = restored.load_settings().unwrap();
    assert_eq!(settings.theme, expected_settings.theme);
    assert_eq!(
        settings.terminal_font_size,
        expected_settings.terminal_font_size
    );
    assert_eq!(
        settings.show_hidden_files,
        expected_settings.show_hidden_files
    );
    assert_eq!(
        restored.load_layouts().unwrap().get("host-before-risk"),
        Some(&expected_layout)
    );
    eprintln!("M0_CORRUPTION_RECOVERY_OK corrupt_open_rejected=true backup_integrity_ok=true restored_settings_and_layout=true");
}
