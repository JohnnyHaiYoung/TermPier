//! M1-05A 数据保护：备份收据、受保护恢复、schema 支持与迁移前备份前置。
//!
//! 所有测试只在 tempfile 临时目录里创建/修改 SQLite 文件，不读取真实用户数据。
//! v1/v2/v3/v4 旧库样本在当前进程内用 `store::MIGRATIONS` 的对应前缀 SQL 构造，
//! 只放入文档保留地址、虚构指纹和脱敏中文名称；当前 v5 库通过真实 Store 创建。

use rusqlite::{Connection, OpenFlags};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;
use termpier::m1::data_protection::{
    backup_sqlite_file, check_schema_support, inspect_database, load_receipt,
    prepare_migration_backup, restore_backup, schema_support, verify_backup,
    verify_migration_precondition, DataProtectionError, MigrationPreparation, OverwritePermission,
    SchemaSupport, SchemaVersion, BACKUP_RECEIPT_VERSION, MAX_SUPPORTED_SCHEMA_VERSION,
    MIN_SUPPORTED_SCHEMA_VERSION,
};
use termpier::model::{LayoutPrefs, Settings, ThemeSetting};
use termpier::store::{Profile, Store, StoreError, DB_FILE_NAME, MIGRATIONS, SCHEMA_VERSION};

fn tempdir() -> TempDir {
    tempfile::tempdir().expect("create temp directory")
}

fn sha256_bytes(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest.as_slice() {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

fn sha256_file(path: &Path) -> String {
    sha256_bytes(&fs::read(path).unwrap())
}

fn sidecar_path(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

fn partial_files(directory: &Path) -> Vec<String> {
    match fs::read_dir(directory) {
        Ok(entries) => entries
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains(".partial"))
            .collect(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => panic!("cannot list {}: {error}", directory.display()),
    }
}

fn open_read_only(path: &Path) -> Connection {
    Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .unwrap()
}

fn sqlite_user_version(path: &Path) -> i64 {
    open_read_only(path)
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap()
}

fn sqlite_integrity(path: &Path) -> String {
    open_read_only(path)
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .unwrap()
}

fn table_columns(path: &Path, table: &str) -> Vec<String> {
    let connection = open_read_only(path);
    let mut statement = connection
        .prepare(&format!("PRAGMA table_info({table})"))
        .unwrap();
    let rows = statement
        .query_map([], |row| row.get::<_, String>(1))
        .unwrap();
    rows.map(|row| row.unwrap()).collect()
}

fn expect_err<T: std::fmt::Debug>(result: Result<T, DataProtectionError>) -> DataProtectionError {
    match result {
        Ok(value) => panic!("expected a data protection error, got {value:?}"),
        Err(error) => error,
    }
}

fn sample_settings(theme: ThemeSetting, font_size: u16) -> Settings {
    Settings {
        theme,
        terminal_font_size: font_size,
        show_hidden_files: true,
        ssh_keepalive_secs: 45,
        hosts_recent_first: true,
    }
}

fn sample_layout() -> LayoutPrefs {
    LayoutPrefs {
        left_visible: false,
        right_visible: true,
        left_width: 300.0,
        right_width: 240.0,
    }
}

fn create_current_db(path: &Path, settings: &Settings, layout: &LayoutPrefs) {
    let mut store = Store::open(path, Profile::Normal).unwrap();
    assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
    store.save_settings(settings).unwrap();
    store.save_layout("host-alpha", layout).unwrap();
}

/// Builds a sanitized v1/v2/v3/v4 sample using the frozen production migration SQL.
fn create_legacy_db(path: &Path, version: usize) {
    assert!(
        (1..=4).contains(&version),
        "legacy sample is v1, v2, v3 or v4"
    );
    let connection = Connection::open(path).unwrap();
    for sql in &MIGRATIONS[..version] {
        connection.execute_batch(sql).unwrap();
    }
    connection
        .pragma_update(None, "user_version", version as i64)
        .unwrap();
    connection
        .execute(
            "INSERT INTO groups (id, kind, parent_id, name) VALUES ('legacy-group', 'ssh', NULL, '脱敏旧分组')",
            [],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO ssh_hosts (id, name, address, port, username, env, group_id) VALUES ('legacy-host', '脱敏旧主机', '192.0.2.10', 2222, 'dev', 'test', 'legacy-group')",
            [],
        )
        .unwrap();
    if version >= 2 {
        connection
            .execute(
                "INSERT INTO known_hosts (host, port, algorithm, fingerprint) VALUES ('192.0.2.10', 2222, 'ssh-ed25519', 'SHA256:legacy')",
                [],
            )
            .unwrap();
    }
}

#[test]
fn schema_support_matrix_matches_the_store_and_inspects_real_sqlite_files() {
    assert_eq!(MIN_SUPPORTED_SCHEMA_VERSION, 1);
    assert_eq!(MAX_SUPPORTED_SCHEMA_VERSION, 5);
    assert_eq!(SCHEMA_VERSION, MAX_SUPPORTED_SCHEMA_VERSION);
    assert_eq!(SchemaVersion::CURRENT, SchemaVersion::V5);
    assert_eq!(
        SchemaVersion::ALL.map(SchemaVersion::number),
        [1, 2, 3, 4, 5]
    );

    assert_eq!(
        schema_support(1),
        SchemaSupport::Supported(SchemaVersion::V1)
    );
    assert_eq!(
        schema_support(2),
        SchemaSupport::Supported(SchemaVersion::V2)
    );
    assert_eq!(
        schema_support(3),
        SchemaSupport::Supported(SchemaVersion::V3)
    );
    assert_eq!(
        schema_support(4),
        SchemaSupport::Supported(SchemaVersion::V4)
    );
    assert_eq!(
        schema_support(5),
        SchemaSupport::Supported(SchemaVersion::V5)
    );
    assert_eq!(
        schema_support(0),
        SchemaSupport::UnsupportedOld {
            found: 0,
            min_supported: 1
        }
    );
    assert_eq!(
        schema_support(-7),
        SchemaSupport::UnsupportedOld {
            found: -7,
            min_supported: 1
        }
    );
    assert_eq!(
        schema_support(6),
        SchemaSupport::TooNew {
            found: 6,
            max_supported: 5
        }
    );
    assert_eq!(
        schema_support(99),
        SchemaSupport::TooNew {
            found: 99,
            max_supported: 5
        }
    );
    assert!(schema_support(2).is_supported());
    assert!(schema_support(4).is_supported());
    assert!(schema_support(5).is_supported());
    assert!(!schema_support(6).is_supported());
    assert_eq!(schema_support(1).supported(), Some(SchemaVersion::V1));
    assert_eq!(schema_support(6).supported(), None);
    assert_eq!(SchemaVersion::from_number(3), Some(SchemaVersion::V3));
    assert_eq!(SchemaVersion::from_number(4), Some(SchemaVersion::V4));
    assert_eq!(SchemaVersion::from_number(5), Some(SchemaVersion::V5));
    assert_eq!(SchemaVersion::from_number(0), None);
    assert_eq!(SchemaVersion::from_number(6), None);

    let dir = tempdir();
    let v1 = dir.path().join("v1.sqlite3");
    create_legacy_db(&v1, 1);
    let v2 = dir.path().join("v2.sqlite3");
    create_legacy_db(&v2, 2);
    let v3 = dir.path().join("v3.sqlite3");
    create_legacy_db(&v3, 3);
    let v4 = dir.path().join("v4.sqlite3");
    create_legacy_db(&v4, 4);
    let v5 = dir.path().join(DB_FILE_NAME);
    create_current_db(
        &v5,
        &sample_settings(ThemeSetting::Dark, 18),
        &sample_layout(),
    );
    assert_eq!(check_schema_support(&v1).unwrap(), SchemaVersion::V1);
    assert_eq!(check_schema_support(&v2).unwrap(), SchemaVersion::V2);
    assert_eq!(check_schema_support(&v3).unwrap(), SchemaVersion::V3);
    assert_eq!(check_schema_support(&v4).unwrap(), SchemaVersion::V4);
    assert_eq!(check_schema_support(&v5).unwrap(), SchemaVersion::V5);
    assert_eq!(inspect_database(&v1).unwrap().schema_version, 1);
    assert_eq!(inspect_database(&v2).unwrap().schema_version, 2);
    assert_eq!(inspect_database(&v3).unwrap().schema_version, 3);
    assert_eq!(inspect_database(&v4).unwrap().schema_version, 4);
    assert_eq!(inspect_database(&v5).unwrap().schema_version, 5);
    assert_eq!(
        inspect_database(&v5).unwrap().supported_version(),
        Some(SchemaVersion::V5)
    );

    let future = dir.path().join("future.sqlite3");
    {
        let connection = Connection::open(&future).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE marker (value TEXT NOT NULL); INSERT INTO marker VALUES ('newer');",
            )
            .unwrap();
        connection
            .pragma_update(None, "user_version", 42_i64)
            .unwrap();
    }
    let future_inspection = inspect_database(&future).unwrap();
    assert_eq!(future_inspection.schema_version, 42);
    assert_eq!(
        future_inspection.support,
        SchemaSupport::TooNew {
            found: 42,
            max_supported: 5
        }
    );
    match check_schema_support(&future).unwrap_err() {
        DataProtectionError::SchemaTooNew { path, found } => {
            assert_eq!(path, future);
            assert_eq!(found, 42);
        }
        other => panic!("unexpected error: {other}"),
    }

    let zero = dir.path().join("unversioned.sqlite3");
    {
        let connection = Connection::open(&zero).unwrap();
        connection
            .execute_batch("CREATE TABLE marker (value TEXT);")
            .unwrap();
    }
    assert_eq!(
        inspect_database(&zero).unwrap().support,
        SchemaSupport::UnsupportedOld {
            found: 0,
            min_supported: 1
        }
    );
    assert!(matches!(
        check_schema_support(&zero).unwrap_err(),
        DataProtectionError::SchemaUnsupported { found: 0, .. }
    ));

    let garbage = dir.path().join("garbage.sqlite3");
    fs::write(&garbage, b"definitely not sqlite").unwrap();
    assert!(matches!(
        inspect_database(&garbage).unwrap_err(),
        DataProtectionError::NotSqlite { .. }
    ));
    let missing = dir.path().join("missing.sqlite3");
    assert!(matches!(
        inspect_database(&missing).unwrap_err(),
        DataProtectionError::Io { .. }
    ));
}

#[test]
fn backup_is_byte_identical_with_a_receipt_and_restores_to_a_new_path() {
    let dir = tempdir();
    let db = dir.path().join(DB_FILE_NAME);
    let backup_dir = dir.path().join("backups");
    let settings = sample_settings(ThemeSetting::Dark, 19);
    let layout = sample_layout();
    create_current_db(&db, &settings, &layout);
    let original_bytes = fs::read(&db).unwrap();
    let original_hash = sha256_bytes(&original_bytes);

    let receipt = backup_sqlite_file(&db, &backup_dir).unwrap();
    assert_eq!(receipt.receipt_version, BACKUP_RECEIPT_VERSION);
    assert_eq!(receipt.source_file_name, DB_FILE_NAME);
    assert!(!receipt.backup_file_name.contains('/'));
    assert!(!receipt.backup_file_name.contains('\\'));
    assert_ne!(receipt.backup_file_name, receipt.source_file_name);
    assert_eq!(receipt.source_sha256, original_hash);
    assert_eq!(receipt.backup_sha256, original_hash);
    assert_eq!(receipt.byte_len, original_bytes.len() as u64);
    assert_eq!(receipt.schema_version, SCHEMA_VERSION);
    assert!(receipt.created_at_unix_ms > 0);
    assert_eq!(receipt.validate().unwrap(), SchemaVersion::V5);

    let backup_path = receipt.backup_path(&backup_dir).unwrap();
    let receipt_path = receipt.receipt_path(&backup_dir).unwrap();
    assert_eq!(backup_path, backup_dir.join(&receipt.backup_file_name));
    assert_eq!(fs::read(&backup_path).unwrap(), original_bytes);
    assert_eq!(sha256_file(&backup_path), original_hash);
    assert_eq!(
        fs::read(&db).unwrap(),
        original_bytes,
        "backup must not change its source"
    );
    assert_eq!(sqlite_integrity(&backup_path), "ok");

    let raw_receipt = fs::read_to_string(&receipt_path).unwrap();
    assert!(raw_receipt.contains(DB_FILE_NAME));
    assert!(raw_receipt.contains(&original_hash));
    assert!(raw_receipt.contains("\"schema_version\": 5"));
    assert!(
        !raw_receipt.contains(&dir.path().to_string_lossy().replace('\\', "\\\\")),
        "receipt must contain file names only, not the absolute directory"
    );
    let loaded = load_receipt(&receipt_path).unwrap();
    assert_eq!(loaded, receipt);

    let verified = verify_backup(&backup_dir, &loaded).unwrap();
    assert_eq!(verified.backup_path, backup_path);
    assert_eq!(verified.sha256, original_hash);
    assert_eq!(verified.byte_len, original_bytes.len() as u64);
    assert_eq!(verified.schema_version, SchemaVersion::V5);

    // A second backup gets a distinct name; both stay independently verifiable.
    let second = backup_sqlite_file(&db, &backup_dir).unwrap();
    assert_ne!(second.backup_file_name, receipt.backup_file_name);
    assert!(second.backup_path(&backup_dir).unwrap().exists());
    verify_backup(&backup_dir, &receipt).unwrap();
    verify_backup(&backup_dir, &second).unwrap();

    // Restoring into a missing path needs no overwrite permission.
    let restored_path = dir.path().join("recovered").join(DB_FILE_NAME);
    let report = restore_backup(
        &backup_dir,
        &receipt,
        &restored_path,
        OverwritePermission::Protected,
    )
    .unwrap();
    assert_eq!(report.target, restored_path);
    assert_eq!(report.sha256, original_hash);
    assert_eq!(report.byte_len, original_bytes.len() as u64);
    assert_eq!(report.schema_version, SchemaVersion::V5);
    assert!(!report.replaced_valid_database);
    assert_eq!(fs::read(&restored_path).unwrap(), original_bytes);
    assert!(partial_files(restored_path.parent().unwrap()).is_empty());
    assert_eq!(sqlite_integrity(&restored_path), "ok");
    let reopened = Store::open(&restored_path, Profile::Normal).unwrap();
    assert_eq!(reopened.load_settings().unwrap(), settings);
    assert_eq!(
        reopened.load_layouts().unwrap().get("host-alpha"),
        Some(&layout)
    );

    eprintln!(
        "M1_DATA_PROTECTION_BACKUP_OK source={} sha256={} bytes={} sqlite_integrity=ok restored_new_path=true",
        receipt.source_file_name, receipt.backup_sha256, receipt.byte_len
    );
}

#[test]
fn restore_refuses_a_valid_target_until_overwrite_is_explicitly_allowed() {
    let dir = tempdir();
    let db = dir.path().join(DB_FILE_NAME);
    let backup_dir = dir.path().join("backups");
    let before = sample_settings(ThemeSetting::Dark, 19);
    let layout = sample_layout();
    create_current_db(&db, &before, &layout);
    let backup_bytes = fs::read(&db).unwrap();
    let receipt = backup_sqlite_file(&db, &backup_dir).unwrap();

    // Mutate the original into a different valid v5 database after the backup.
    let after = sample_settings(ThemeSetting::Light, 22);
    {
        let mut store = Store::open(&db, Profile::Normal).unwrap();
        store.save_settings(&after).unwrap();
    }
    let changed_bytes = fs::read(&db).unwrap();
    assert_ne!(changed_bytes, backup_bytes);

    let error = expect_err(restore_backup(
        &backup_dir,
        &receipt,
        &db,
        OverwritePermission::Protected,
    ));
    match error {
        DataProtectionError::TargetIsValidDatabase {
            path,
            schema_version,
        } => {
            assert_eq!(path, db);
            assert_eq!(schema_version, SCHEMA_VERSION);
        }
        other => panic!("unexpected error: {other}"),
    }
    assert_eq!(
        fs::read(&db).unwrap(),
        changed_bytes,
        "a refused restore must leave the valid target untouched"
    );
    verify_backup(&backup_dir, &receipt).unwrap();

    // Explicit permission replaces the valid target with the verified backup.
    let report = restore_backup(
        &backup_dir,
        &receipt,
        &db,
        OverwritePermission::ExplicitlyAllowed,
    )
    .unwrap();
    assert!(report.replaced_valid_database);
    assert_eq!(report.schema_version, SchemaVersion::V5);
    assert_eq!(report.sha256, receipt.backup_sha256);
    assert_eq!(fs::read(&db).unwrap(), backup_bytes);
    {
        let reopened = Store::open(&db, Profile::Normal).unwrap();
        assert_eq!(
            reopened.load_settings().unwrap(),
            before,
            "post-backup settings must roll back to the backup state"
        );
    }

    // A corrupted database is not a valid original: restore proceeds with the default policy.
    {
        let mut store = Store::open(&db, Profile::Normal).unwrap();
        store.save_settings(&after).unwrap();
    }
    let mut damaged = fs::read(&db).unwrap();
    damaged[..16].copy_from_slice(b"not a sqlite db!");
    fs::write(&db, &damaged).unwrap();
    assert!(matches!(
        inspect_database(&db).unwrap_err(),
        DataProtectionError::NotSqlite { .. }
    ));
    let report =
        restore_backup(&backup_dir, &receipt, &db, OverwritePermission::Protected).unwrap();
    assert!(!report.replaced_valid_database);
    assert_eq!(fs::read(&db).unwrap(), backup_bytes);
    {
        let reopened = Store::open(&db, Profile::Normal).unwrap();
        assert_eq!(reopened.load_settings().unwrap(), before);
    }

    // A missing target also restores under the protected default.
    let missing = dir.path().join("missing.sqlite3");
    let report = restore_backup(
        &backup_dir,
        &receipt,
        &missing,
        OverwritePermission::Protected,
    )
    .unwrap();
    assert!(!report.replaced_valid_database);
    assert_eq!(fs::read(&missing).unwrap(), backup_bytes);
    assert!(partial_files(dir.path()).is_empty());

    eprintln!(
        "M1_DATA_PROTECTION_PROTECT_TARGET_OK protected_refusal=true unchanged_on_refusal=true explicit_replace=true corrupt_target_replaced=true"
    );
}

#[test]
fn pre_migration_backup_rolls_back_v1_to_v4_and_migration_can_run_again() {
    for source_version in [1_usize, 2_usize, 3_usize, 4_usize] {
        let dir = tempdir();
        let db = dir.path().join(DB_FILE_NAME);
        let backup_dir = dir.path().join("backups");
        create_legacy_db(&db, source_version);
        let expected_version = SchemaVersion::from_number(source_version as i64).unwrap();
        assert_eq!(check_schema_support(&db).unwrap(), expected_version);
        let legacy_bytes = fs::read(&db).unwrap();
        let legacy_hash = sha256_bytes(&legacy_bytes);

        let preparation = prepare_migration_backup(&db, &backup_dir).unwrap();
        let receipt = match preparation {
            MigrationPreparation::BackupCreated { from, to, receipt } => {
                assert_eq!(from, expected_version);
                assert_eq!(to, SchemaVersion::V5);
                assert_eq!(receipt.schema_version, source_version as i64);
                assert_eq!(receipt.source_sha256, legacy_hash);
                assert_eq!(receipt.backup_sha256, legacy_hash);
                assert_eq!(receipt.source_file_name, DB_FILE_NAME);
                assert_eq!(
                    sha256_file(&receipt.backup_path(&backup_dir).unwrap()),
                    legacy_hash
                );
                receipt
            }
            other => panic!("v{source_version}: expected a backup, got {other:?}"),
        };
        assert_eq!(
            fs::read(&db).unwrap(),
            legacy_bytes,
            "preparing the pre-migration backup must not change the source database"
        );
        let receipt_path = receipt.receipt_path(&backup_dir).unwrap();
        assert_eq!(load_receipt(&receipt_path).unwrap(), receipt);

        let precondition = verify_migration_precondition(&backup_dir, &receipt, &db).unwrap();
        assert_eq!(precondition.schema_version, expected_version);
        assert!(precondition.migration_pending);
        assert_eq!(precondition.backup.sha256, legacy_hash);

        // Changing bytes after the backup invalidates the precondition, even before migrating.
        let altered = dir.path().join("altered.sqlite3");
        fs::copy(&db, &altered).unwrap();
        {
            let connection = Connection::open(&altered).unwrap();
            connection
                .execute(
                    "INSERT INTO settings (key, value) VALUES ('after-backup', '1')",
                    [],
                )
                .unwrap();
        }
        let error = expect_err(verify_migration_precondition(
            &backup_dir,
            &receipt,
            &altered,
        ));
        assert!(
            matches!(
                error,
                DataProtectionError::MigrationPreconditionFailed { .. }
            ),
            "unexpected: {error}"
        );

        // Real migration through the existing Store (v1/v2/v3/v4 -> v5).
        let migrated_settings = sample_settings(ThemeSetting::Dark, 21);
        {
            let mut store = Store::open(&db, Profile::Normal).unwrap();
            assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
            let config = store.load_config().unwrap();
            assert!(
                config.groups.iter().any(|group| group.name == "脱敏旧分组"),
                "v{source_version}: legacy group lost during migration"
            );
            let host = config
                .ssh_hosts
                .iter()
                .find(|host| host.id == "legacy-host")
                .expect("legacy host must survive migration");
            assert_eq!(host.address, "192.0.2.10");
            assert_eq!(host.port, 2222);
            if source_version >= 2 {
                assert_eq!(store.known_host_keys("192.0.2.10", 2222).unwrap().len(), 1);
            }
            store.save_settings(&migrated_settings).unwrap();
            store
                .save_layout("migrated-layout", &sample_layout())
                .unwrap();
        }
        let migrated_bytes = fs::read(&db).unwrap();
        assert_ne!(migrated_bytes, legacy_bytes);
        assert_eq!(
            inspect_database(&db).unwrap().supported_version(),
            Some(SchemaVersion::V5)
        );
        assert!(table_columns(&db, "ssh_hosts")
            .iter()
            .any(|column| column == "auth_method"));
        assert!(table_columns(&db, "ssh_hosts")
            .iter()
            .any(|column| column == "notes"));
        let migrated_columns = table_columns(&db, "ssh_hosts");
        assert!(
            !migrated_columns.iter().any(|column| column == "tags"),
            "the legacy JSON tags column must be replaced by stable tag tables"
        );
        {
            let connection = open_read_only(&db);
            let tag_tables: i64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name IN ('tags', 'ssh_host_tags')",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(tag_tables, 2, "v5 tag tables must exist after migration");
        }

        let error = expect_err(verify_migration_precondition(&backup_dir, &receipt, &db));
        assert!(
            matches!(
                error,
                DataProtectionError::MigrationPreconditionFailed { .. }
            ),
            "migrated DB must no longer satisfy the pre-migration precondition: {error}"
        );

        // Rollback must be explicit because the migrated DB is currently valid.
        let error = expect_err(restore_backup(
            &backup_dir,
            &receipt,
            &db,
            OverwritePermission::Protected,
        ));
        assert!(
            matches!(
                error,
                DataProtectionError::TargetIsValidDatabase {
                    schema_version: SCHEMA_VERSION,
                    ..
                }
            ),
            "unexpected: {error}"
        );
        assert_eq!(
            fs::read(&db).unwrap(),
            migrated_bytes,
            "a refused rollback must not touch the migrated DB"
        );

        let report = restore_backup(
            &backup_dir,
            &receipt,
            &db,
            OverwritePermission::ExplicitlyAllowed,
        )
        .unwrap();
        assert!(report.replaced_valid_database);
        assert_eq!(report.sha256, legacy_hash);
        assert_eq!(report.schema_version, expected_version);
        assert_eq!(
            fs::read(&db).unwrap(),
            legacy_bytes,
            "rollback must restore the exact pre-migration bytes"
        );
        assert_eq!(sqlite_user_version(&db), source_version as i64);
        assert_eq!(
            inspect_database(&db).unwrap().supported_version(),
            Some(expected_version)
        );
        let columns = table_columns(&db, "ssh_hosts");
        // Older rollbacks keep exactly the columns their source version had.
        // v5 tag tables must be gone in every case because no old source had them.
        if source_version < 3 {
            assert!(
                !columns.iter().any(|column| column == "auth_method"),
                "migration column leaked after rollback: {columns:?}"
            );
            assert!(
                !columns.iter().any(|column| column == "favorite"),
                "migration column leaked after rollback: {columns:?}"
            );
        } else {
            assert!(columns.iter().any(|column| column == "auth_method"));
            assert!(columns.iter().any(|column| column == "favorite"));
        }
        if source_version < 4 {
            assert!(
                !columns
                    .iter()
                    .any(|column| column == "notes" || column == "connection_overrides"),
                "v4 column leaked after rollback: {columns:?}"
            );
        } else {
            assert!(columns.iter().any(|column| column == "notes"));
            assert!(columns
                .iter()
                .any(|column| column == "connection_overrides"));
        }
        {
            let connection = open_read_only(&db);
            let stale_tag_tables: i64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name IN ('tags', 'ssh_host_tags')",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(
                stale_tag_tables, 0,
                "v5 tag tables leaked after rollback to v{source_version}"
            );
            let groups: i64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM groups WHERE name = '脱敏旧分组'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(groups, 1);
            let host_name: String = connection
                .query_row(
                    "SELECT name FROM ssh_hosts WHERE id = 'legacy-host'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(host_name, "脱敏旧主机");
            let settings_rows: i64 = connection
                .query_row("SELECT COUNT(*) FROM settings", [], |row| row.get(0))
                .unwrap();
            assert_eq!(
                settings_rows, 0,
                "post-migration settings must be rolled back"
            );
            if source_version >= 2 {
                let fingerprint: String = connection
                    .query_row(
                        "SELECT fingerprint FROM known_hosts WHERE host = '192.0.2.10' AND port = 2222 AND algorithm = 'ssh-ed25519'",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(fingerprint, "SHA256:legacy");
            } else {
                let known_hosts: i64 = connection
                    .query_row(
                        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'known_hosts'",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert_eq!(known_hosts, 0);
            }
        }

        // The rolled-back legacy sample can be migrated again, preserving its data.
        let reopened = Store::open(&db, Profile::Normal).unwrap();
        assert_eq!(reopened.schema_version().unwrap(), SCHEMA_VERSION);
        let config = reopened.load_config().unwrap();
        assert!(config.groups.iter().any(|group| group.name == "脱敏旧分组"));
        assert!(config.ssh_hosts.iter().any(|host| host.id == "legacy-host"));
        if source_version >= 2 {
            assert_eq!(
                reopened.known_host_keys("192.0.2.10", 2222).unwrap().len(),
                1
            );
        }

        eprintln!(
            "M1_DATA_PROTECTION_ROLLBACK_OK from=v{source_version} backup_hash={} restored_exact_bytes=true migration_columns_gone=true remigrated=true",
            receipt.backup_sha256
        );
    }
}

#[test]
fn failed_v3_migration_can_be_rolled_back_to_the_pre_migration_backup() {
    let dir = tempdir();
    let db = dir.path().join(DB_FILE_NAME);
    let backup_dir = dir.path().join("backups");
    create_legacy_db(&db, 2);
    let receipt = match prepare_migration_backup(&db, &backup_dir).unwrap() {
        MigrationPreparation::BackupCreated { from, receipt, .. } => {
            assert_eq!(from, SchemaVersion::V2);
            receipt
        }
        other => panic!("expected a pre-migration backup, got {other:?}"),
    };
    verify_migration_precondition(&backup_dir, &receipt, &db).unwrap();

    // Fault injection mirrors m0_local_data_validation: add a column the V3
    // migration will try to add again, so SQLite fails mid-migration.
    {
        let connection = Connection::open(&db).unwrap();
        connection
            .execute("ALTER TABLE ssh_hosts ADD COLUMN favorite INTEGER", [])
            .unwrap();
    }
    let failure = Store::open(&db, Profile::Normal)
        .err()
        .expect("the fault-injected v3 migration must fail");
    assert!(
        matches!(failure, StoreError::Sqlite(_)),
        "unexpected migration error: {failure}"
    );
    assert_eq!(
        sqlite_user_version(&db),
        2,
        "a failed migration must not commit user_version"
    );
    let columns = table_columns(&db, "ssh_hosts");
    assert!(
        columns.iter().any(|column| column == "favorite"),
        "injected column should remain: {columns:?}"
    );
    assert!(
        !columns.iter().any(|column| column == "auth_method"),
        "failed migration must roll back partial V3 columns: {columns:?}"
    );
    let failed_bytes = fs::read(&db).unwrap();
    assert_ne!(
        failed_bytes,
        fs::read(receipt.backup_path(&backup_dir).unwrap()).unwrap()
    );

    // The database is still valid SQLite, so restoring it requires explicit permission.
    let error = expect_err(restore_backup(
        &backup_dir,
        &receipt,
        &db,
        OverwritePermission::Protected,
    ));
    assert!(
        matches!(
            error,
            DataProtectionError::TargetIsValidDatabase {
                schema_version: 2,
                ..
            }
        ),
        "unexpected: {error}"
    );
    assert_eq!(fs::read(&db).unwrap(), failed_bytes);
    let report = restore_backup(
        &backup_dir,
        &receipt,
        &db,
        OverwritePermission::ExplicitlyAllowed,
    )
    .unwrap();
    assert_eq!(report.schema_version, SchemaVersion::V2);
    assert_eq!(sqlite_user_version(&db), 2);
    assert_eq!(sha256_file(&db), receipt.backup_sha256);
    assert!(
        !table_columns(&db, "ssh_hosts")
            .iter()
            .any(|column| column == "favorite"),
        "failed-migration debris must be gone after rollback"
    );
    assert!(!table_columns(&db, "ssh_hosts")
        .iter()
        .any(|column| column == "auth_method"));

    // After rollback the normal migration succeeds with all legacy rows intact.
    let store = Store::open(&db, Profile::Normal).unwrap();
    assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
    let config = store.load_config().unwrap();
    assert!(config.ssh_hosts.iter().any(|host| host.id == "legacy-host"));
    assert_eq!(store.known_host_keys("192.0.2.10", 2222).unwrap().len(), 1);

    eprintln!(
        "M1_DATA_PROTECTION_FAILED_MIGRATION_ROLLBACK_OK injected_failure=StoreError::Sqlite version_before_restore=2 restored_exact_backup=true remigrated=true"
    );
}

#[test]
fn tampered_truncated_and_forged_backups_are_rejected_without_touching_the_target() {
    let dir = tempdir();
    let db = dir.path().join(DB_FILE_NAME);
    let backup_dir = dir.path().join("backups");
    create_current_db(
        &db,
        &sample_settings(ThemeSetting::Dark, 19),
        &sample_layout(),
    );
    let original_db = fs::read(&db).unwrap();
    let receipt = backup_sqlite_file(&db, &backup_dir).unwrap();
    let backup_path = receipt.backup_path(&backup_dir).unwrap();
    let backup_bytes = fs::read(&backup_path).unwrap();

    // 1) Same-length tampering: the hash check must reject it.
    let mut tampered = backup_bytes.clone();
    let midpoint = tampered.len() / 2;
    tampered[midpoint] ^= 0x40;
    fs::write(&backup_path, &tampered).unwrap();
    let error = expect_err(verify_backup(&backup_dir, &receipt));
    match error {
        DataProtectionError::BackupHashMismatch {
            path,
            expected,
            actual,
        } => {
            assert_eq!(path, backup_path);
            assert_eq!(expected, receipt.backup_sha256);
            assert_eq!(actual, sha256_bytes(&tampered));
            assert_ne!(actual, receipt.backup_sha256);
        }
        other => panic!("unexpected verification error: {other}"),
    }
    // Even with explicit overwrite permission, a tampered backup is never installed.
    let error = expect_err(restore_backup(
        &backup_dir,
        &receipt,
        &db,
        OverwritePermission::ExplicitlyAllowed,
    ));
    assert!(
        matches!(error, DataProtectionError::BackupHashMismatch { .. }),
        "unexpected: {error}"
    );
    assert_eq!(
        fs::read(&db).unwrap(),
        original_db,
        "a tampered backup must not touch the target"
    );
    assert!(
        partial_files(dir.path()).is_empty(),
        "a rejected restore must clean up its temporary file"
    );

    // 2) Truncation is rejected as a size mismatch before hashing.
    fs::write(&backup_path, &backup_bytes[..backup_bytes.len() - 1]).unwrap();
    let error = expect_err(verify_backup(&backup_dir, &receipt));
    match error {
        DataProtectionError::BackupSizeMismatch {
            path,
            expected,
            actual,
        } => {
            assert_eq!(path, backup_path);
            assert_eq!(expected, receipt.byte_len);
            assert_eq!(actual, receipt.byte_len - 1);
        }
        other => panic!("unexpected verification error: {other}"),
    }
    let error = expect_err(restore_backup(
        &backup_dir,
        &receipt,
        &db,
        OverwritePermission::ExplicitlyAllowed,
    ));
    assert!(
        matches!(error, DataProtectionError::BackupSizeMismatch { .. }),
        "unexpected: {error}"
    );
    assert_eq!(fs::read(&db).unwrap(), original_db);
    assert!(partial_files(dir.path()).is_empty());
    fs::write(&backup_path, &backup_bytes).unwrap();
    verify_backup(&backup_dir, &receipt).unwrap();

    // 3) A non-SQLite file that matches a forged receipt hash/length is rejected by SQLite validation.
    let junk = b"not a SQLite database, but its hash matches".to_vec();
    fs::write(&backup_path, &junk).unwrap();
    let mut forged = receipt.clone();
    forged.backup_sha256 = sha256_bytes(&junk);
    forged.source_sha256 = forged.backup_sha256.clone();
    forged.byte_len = junk.len() as u64;
    forged.validate().unwrap();
    let error = expect_err(verify_backup(&backup_dir, &forged));
    assert!(
        matches!(error, DataProtectionError::NotSqlite { .. }),
        "unexpected: {error}"
    );
    let error = expect_err(restore_backup(
        &backup_dir,
        &forged,
        &db,
        OverwritePermission::ExplicitlyAllowed,
    ));
    assert!(
        matches!(error, DataProtectionError::NotSqlite { .. }),
        "unexpected: {error}"
    );
    assert_eq!(fs::read(&db).unwrap(), original_db);
    assert!(partial_files(dir.path()).is_empty());

    // 4) A different valid SQLite database whose hash matches the receipt but whose schema does not.
    let other = dir.path().join("other-v1.sqlite3");
    create_legacy_db(&other, 1);
    let other_bytes = fs::read(&other).unwrap();
    fs::write(&backup_path, &other_bytes).unwrap();
    let mut wrong_schema = receipt.clone();
    wrong_schema.backup_sha256 = sha256_bytes(&other_bytes);
    wrong_schema.source_sha256 = wrong_schema.backup_sha256.clone();
    wrong_schema.byte_len = other_bytes.len() as u64;
    wrong_schema.validate().unwrap();
    let error = expect_err(verify_backup(&backup_dir, &wrong_schema));
    match error {
        DataProtectionError::BackupSchemaMismatch {
            path,
            expected,
            actual,
        } => {
            assert_eq!(path, backup_path);
            assert_eq!(expected, SCHEMA_VERSION);
            assert_eq!(actual, 1);
        }
        other => panic!("unexpected verification error: {other}"),
    }
    let error = expect_err(restore_backup(
        &backup_dir,
        &wrong_schema,
        &db,
        OverwritePermission::ExplicitlyAllowed,
    ));
    assert!(
        matches!(error, DataProtectionError::BackupSchemaMismatch { .. }),
        "unexpected: {error}"
    );
    assert_eq!(fs::read(&db).unwrap(), original_db);
    assert!(partial_files(dir.path()).is_empty());

    eprintln!(
        "M1_DATA_PROTECTION_TAMPER_REJECTED hash_mismatch=true size_mismatch=true forged_non_sqlite=true schema_mismatch=true target_untouched=true"
    );
}

#[test]
fn newer_schema_databases_are_rejected_and_never_downgraded_or_overwritten() {
    let dir = tempdir();
    let future = dir.path().join("future.sqlite3");
    {
        let connection = Connection::open(&future).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE sentinel (value TEXT NOT NULL); INSERT INTO sentinel VALUES ('future-data');",
            )
            .unwrap();
        connection
            .pragma_update(None, "user_version", 99_i64)
            .unwrap();
    }
    let future_bytes = fs::read(&future).unwrap();
    let inspection = inspect_database(&future).unwrap();
    assert_eq!(inspection.schema_version, 99);
    assert_eq!(
        inspection.support,
        SchemaSupport::TooNew {
            found: 99,
            max_supported: 5
        }
    );
    assert_eq!(inspection.supported_version(), None);
    match check_schema_support(&future).unwrap_err() {
        DataProtectionError::SchemaTooNew { path, found } => {
            assert_eq!(path, future);
            assert_eq!(found, 99);
        }
        other => panic!("unexpected error: {other}"),
    }

    let backup_dir = dir.path().join("backups");
    let error = expect_err(backup_sqlite_file(&future, &backup_dir));
    assert!(
        matches!(error, DataProtectionError::SchemaTooNew { found: 99, .. }),
        "unexpected: {error}"
    );
    let error = expect_err(prepare_migration_backup(&future, &backup_dir));
    assert!(
        matches!(error, DataProtectionError::SchemaTooNew { found: 99, .. }),
        "unexpected: {error}"
    );
    assert!(
        !backup_dir.exists(),
        "a refused backup must not create backup artifacts"
    );

    // A genuine older backup used against the newer database is always refused.
    let source = dir.path().join("source.sqlite3");
    create_current_db(
        &source,
        &sample_settings(ThemeSetting::System, 14),
        &sample_layout(),
    );
    let receipt = backup_sqlite_file(&source, &backup_dir).unwrap();
    let error = expect_err(restore_backup(
        &backup_dir,
        &receipt,
        &future,
        OverwritePermission::Protected,
    ));
    match error {
        DataProtectionError::TargetSchemaTooNew { path, found } => {
            assert_eq!(path, future);
            assert_eq!(found, 99);
        }
        other => panic!("unexpected error: {other}"),
    }
    assert_eq!(
        fs::read(&future).unwrap(),
        future_bytes,
        "a newer-schema target must not be overwritten"
    );
    let error = expect_err(restore_backup(
        &backup_dir,
        &receipt,
        &future,
        OverwritePermission::ExplicitlyAllowed,
    ));
    assert!(
        matches!(
            error,
            DataProtectionError::TargetSchemaTooNew { found: 99, .. }
        ),
        "explicit permission must not override the newer-schema refusal: {error}"
    );
    assert_eq!(fs::read(&future).unwrap(), future_bytes);
    assert!(partial_files(dir.path()).is_empty());

    let connection = open_read_only(&future);
    let sentinel: String = connection
        .query_row("SELECT value FROM sentinel", [], |row| row.get(0))
        .unwrap();
    assert_eq!(sentinel, "future-data");
    let version: i64 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, 99);
    assert_eq!(sqlite_integrity(&future), "ok");

    eprintln!(
        "M1_DATA_PROTECTION_NEWER_SCHEMA_REFUSED target_version=99 overwritten=false backup_source_refused=true explicit_permission_still_refused=true"
    );
}

#[test]
fn backup_and_restore_refuse_uncheckpointed_sidecars_and_never_overwrite_the_backup_itself() {
    let dir = tempdir();
    let db = dir.path().join(DB_FILE_NAME);
    let backup_dir = dir.path().join("backups");
    create_current_db(
        &db,
        &sample_settings(ThemeSetting::Dark, 18),
        &sample_layout(),
    );
    let source_bytes = fs::read(&db).unwrap();

    for suffix in ["-wal", "-journal", "-shm"] {
        let sidecar = sidecar_path(&db, suffix);
        fs::write(&sidecar, b"uncheckpointed sqlite log").unwrap();
        let error = expect_err(backup_sqlite_file(&db, &backup_dir));
        match error {
            DataProtectionError::DatabaseInUse {
                path,
                sidecar: reported,
            } => {
                assert_eq!(path, db);
                assert_eq!(reported, sidecar);
            }
            other => panic!("unexpected error for {suffix}: {other}"),
        }
        assert!(
            !backup_dir.exists(),
            "a refused backup must not create backup artifacts"
        );
        assert_eq!(fs::read(&db).unwrap(), source_bytes);
        fs::remove_file(&sidecar).unwrap();
    }

    let receipt = backup_sqlite_file(&db, &backup_dir).unwrap();
    let backup_path = receipt.backup_path(&backup_dir).unwrap();

    // A zero-length leftover WAL on the source carries no frames, so the backup is still allowed.
    let empty_wal = sidecar_path(&db, "-wal");
    fs::write(&empty_wal, b"").unwrap();
    let second = backup_sqlite_file(&db, &backup_dir).unwrap();
    assert_ne!(second.backup_file_name, receipt.backup_file_name);
    fs::remove_file(&empty_wal).unwrap();

    // Restoring over a target with any sidecar (even an empty one) is refused.
    let target = dir.path().join("target.sqlite3");
    fs::write(&target, &source_bytes).unwrap();
    let target_wal = sidecar_path(&target, "-wal");
    fs::write(&target_wal, b"").unwrap();
    let error = expect_err(restore_backup(
        &backup_dir,
        &receipt,
        &target,
        OverwritePermission::ExplicitlyAllowed,
    ));
    match error {
        DataProtectionError::TargetInUse { path, sidecar } => {
            assert_eq!(path, target);
            assert_eq!(sidecar, target_wal);
        }
        other => panic!("unexpected error: {other}"),
    }
    assert_eq!(fs::read(&target).unwrap(), source_bytes);
    assert!(partial_files(dir.path()).is_empty());
    fs::remove_file(&target_wal).unwrap();

    // Target == backup copy or receipt is never allowed, even with explicit permission.
    let error = expect_err(restore_backup(
        &backup_dir,
        &receipt,
        &backup_path,
        OverwritePermission::ExplicitlyAllowed,
    ));
    assert!(
        matches!(error, DataProtectionError::BackupOverlapsTarget { .. }),
        "unexpected: {error}"
    );
    assert_eq!(sha256_file(&backup_path), receipt.backup_sha256);
    let receipt_path = receipt.receipt_path(&backup_dir).unwrap();
    let receipt_bytes = fs::read(&receipt_path).unwrap();
    let error = expect_err(restore_backup(
        &backup_dir,
        &receipt,
        &receipt_path,
        OverwritePermission::ExplicitlyAllowed,
    ));
    assert!(
        matches!(error, DataProtectionError::BackupOverlapsTarget { .. }),
        "unexpected: {error}"
    );
    assert_eq!(fs::read(&receipt_path).unwrap(), receipt_bytes);
    verify_backup(&backup_dir, &receipt).unwrap();

    eprintln!(
        "M1_DATA_PROTECTION_SIDECARS_OK nonempty_wal_journal_shm_refused=true empty_target_sidecar_refused=true backup_overlap_refused=true"
    );
}

#[test]
fn receipts_with_unsafe_paths_or_invalid_fields_are_rejected_on_load_and_use() {
    let dir = tempdir();
    let db = dir.path().join(DB_FILE_NAME);
    let backup_dir = dir.path().join("backups");
    create_current_db(
        &db,
        &sample_settings(ThemeSetting::Dark, 19),
        &sample_layout(),
    );
    let receipt = backup_sqlite_file(&db, &backup_dir).unwrap();
    let receipt_path = receipt.receipt_path(&backup_dir).unwrap();

    for bad_name in [
        "../escaped.sqlite3",
        "..\\escaped.sqlite3",
        "sub/escaped.sqlite3",
        "",
        ".",
        "..",
        "/absolute.sqlite3",
    ] {
        let mut bad = receipt.clone();
        bad.backup_file_name = bad_name.to_string();
        let error = expect_err(bad.validate());
        assert!(
            matches!(error, DataProtectionError::InvalidReceipt { .. }),
            "backup_file_name {bad_name:?} must be rejected, got {error}"
        );
        let error = expect_err(verify_backup(&backup_dir, &bad));
        assert!(matches!(error, DataProtectionError::InvalidReceipt { .. }));
        let error = expect_err(restore_backup(
            &backup_dir,
            &bad,
            &db,
            OverwritePermission::ExplicitlyAllowed,
        ));
        assert!(matches!(error, DataProtectionError::InvalidReceipt { .. }));
    }
    let mut bad_source = receipt.clone();
    bad_source.source_file_name = "../termpier.sqlite3".into();
    assert!(matches!(
        bad_source.validate().unwrap_err(),
        DataProtectionError::InvalidReceipt { .. }
    ));

    let mut bad_hash = receipt.clone();
    bad_hash.backup_sha256 = "z".repeat(64);
    assert!(matches!(
        bad_hash.validate().unwrap_err(),
        DataProtectionError::InvalidReceipt { .. }
    ));
    let mut mismatched_hashes = receipt.clone();
    mismatched_hashes.source_sha256 = "0".repeat(64);
    assert!(matches!(
        mismatched_hashes.validate().unwrap_err(),
        DataProtectionError::InvalidReceipt { .. }
    ));
    let mut bad_len = receipt.clone();
    bad_len.byte_len = 0;
    assert!(matches!(
        bad_len.validate().unwrap_err(),
        DataProtectionError::InvalidReceipt { .. }
    ));
    let mut bad_schema = receipt.clone();
    bad_schema.schema_version = MAX_SUPPORTED_SCHEMA_VERSION + 1;
    assert!(matches!(
        bad_schema.validate().unwrap_err(),
        DataProtectionError::InvalidReceipt { .. }
    ));
    let mut bad_version = receipt.clone();
    bad_version.receipt_version = 99;
    assert!(matches!(
        bad_version.validate().unwrap_err(),
        DataProtectionError::InvalidReceipt { .. }
    ));

    let mut changed_hash = receipt.clone();
    changed_hash.backup_sha256 = "0".repeat(64);
    changed_hash.source_sha256 = changed_hash.backup_sha256.clone();
    let error = expect_err(verify_backup(&backup_dir, &changed_hash));
    assert!(
        matches!(error, DataProtectionError::BackupHashMismatch { .. }),
        "unexpected: {error}"
    );

    // Corrupting the on-disk receipt JSON is rejected by load_receipt; no traversal is followed.
    let original_json = fs::read_to_string(&receipt_path).unwrap();
    let mut json: serde_json::Value = serde_json::from_str(&original_json).unwrap();
    json["backup_file_name"] = serde_json::Value::String("../escaped.sqlite3".into());
    let escaped_receipt = backup_dir.join("escaped-receipt.json");
    fs::write(&escaped_receipt, serde_json::to_vec_pretty(&json).unwrap()).unwrap();
    let error = expect_err(load_receipt(&escaped_receipt));
    assert!(
        matches!(error, DataProtectionError::InvalidReceipt { .. }),
        "unexpected: {error}"
    );
    assert!(!dir.path().join("escaped.sqlite3").exists());

    let malformed = backup_dir.join("malformed-receipt.json");
    fs::write(&malformed, "{ definitely not json").unwrap();
    assert!(matches!(
        load_receipt(&malformed).unwrap_err(),
        DataProtectionError::InvalidReceipt { .. }
    ));

    // The untouched original receipt still loads and verifies.
    assert_eq!(load_receipt(&receipt_path).unwrap(), receipt);
    verify_backup(&backup_dir, &receipt).unwrap();
    assert_eq!(sha256_file(&db), receipt.source_sha256);

    eprintln!(
        "M1_DATA_PROTECTION_RECEIPT_VALIDATION_OK traversal_rejected=true malformed_rejected=true unmodified_receipt_valid=true"
    );
}

#[test]
fn current_v5_database_needs_no_migration_backup_but_can_still_be_backed_up() {
    let dir = tempdir();
    let db = dir.path().join(DB_FILE_NAME);
    let backup_dir = dir.path().join("backups");
    create_current_db(
        &db,
        &sample_settings(ThemeSetting::Dark, 19),
        &sample_layout(),
    );
    let preparation = prepare_migration_backup(&db, &backup_dir).unwrap();
    assert_eq!(
        preparation,
        MigrationPreparation::AlreadyCurrent {
            schema_version: SchemaVersion::V5
        }
    );
    assert!(
        !backup_dir.exists(),
        "no backup is needed when no schema migration is pending"
    );

    let receipt = backup_sqlite_file(&db, &backup_dir).unwrap();
    let precondition = verify_migration_precondition(&backup_dir, &receipt, &db).unwrap();
    assert_eq!(precondition.schema_version, SchemaVersion::V5);
    assert!(!precondition.migration_pending);
    assert_eq!(precondition.backup.schema_version, SchemaVersion::V5);
}
