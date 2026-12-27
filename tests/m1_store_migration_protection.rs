//! M1-05A integration: Store::open must back up an existing v1/v2 DB before migration.
use rusqlite::Connection;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::tempdir;
use termpier::m1::data_protection::{load_receipt, verify_backup};
use termpier::store::{Profile, Store, MIGRATIONS, MIGRATION_BACKUP_DIR_NAME, SCHEMA_VERSION};

fn old_db(path: &Path, version: usize) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let conn = Connection::open(path).unwrap();
    for sql in &MIGRATIONS[..version] {
        conn.execute_batch(sql).unwrap();
    }
    conn.pragma_update(None, "user_version", version as i64)
        .unwrap();
    conn.execute("INSERT INTO groups (id, kind, parent_id, name) VALUES ('m1-old-group','ssh',NULL,'旧分组')", []).unwrap();
    conn.execute("INSERT INTO ssh_hosts (id,name,address,port,username,env,group_id) VALUES ('m1-old-host','旧主机','192.0.2.61',2222,'dev','test','m1-old-group')", []).unwrap();
}

fn backup_dir(path: &Path) -> PathBuf {
    path.parent().unwrap().join(MIGRATION_BACKUP_DIR_NAME)
}

fn receipt_paths(path: &Path) -> Vec<PathBuf> {
    let dir = backup_dir(path);
    if !dir.exists() {
        return Vec::new();
    }
    fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .ends_with(".receipt.json")
        })
        .collect()
}

#[test]
fn store_open_v2_creates_verified_backup_before_migrating() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("normal/termpier.sqlite3");
    old_db(&path, 2);
    let bytes_before = fs::read(&path).unwrap();
    let store = Store::open(&path, Profile::Normal).unwrap();
    assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
    assert_eq!(
        store.load_config().unwrap().ssh_hosts.len(),
        1,
        "legacy row must survive migration"
    );
    let receipts = receipt_paths(&path);
    assert_eq!(receipts.len(), 1, "one receipt expected");
    let receipt = load_receipt(&receipts[0]).unwrap();
    assert_eq!(receipt.schema_version, 2);
    assert!(receipt.source_sha256 == receipt.backup_sha256);
    assert_eq!(receipt.byte_len, bytes_before.len() as u64);
    let verified = verify_backup(&backup_dir(&path), &receipt).unwrap();
    assert_eq!(verified.byte_len, bytes_before.len() as u64);
    assert_eq!(
        fs::read(&backup_dir(&path).join(&receipt.backup_file_name)).unwrap(),
        bytes_before
    );
}

#[test]
fn store_open_current_schema_does_not_create_backup() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("normal/termpier.sqlite3");
    {
        let _ = Store::open(&path, Profile::Normal).unwrap();
    }
    assert!(!backup_dir(&path).exists());
    drop(Store::open(&path, Profile::Normal).unwrap());
    assert!(
        !backup_dir(&path).exists(),
        "opening v3 must not keep re-backing up"
    );
}

#[test]
fn store_open_future_schema_is_rejected_without_backup() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("future.sqlite3");
    {
        let conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "user_version", 99).unwrap();
    }
    let err = Store::open(&path, Profile::Normal)
        .err()
        .expect("future schema must be rejected");
    assert!(
        matches!(err, termpier::store::StoreError::SchemaTooNew(99)),
        "unexpected {err}"
    );
    assert!(
        !backup_dir(&path).exists(),
        "future schema must not be backed up by a downgrading caller"
    );
}

#[test]
fn store_open_corrupt_db_still_returns_sqlite_error_not_a_silent_reset() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("normal/termpier.sqlite3");
    old_db(&path, 2);
    let mut b = fs::read(&path).unwrap();
    b[..16].copy_from_slice(b"not a sqlite db!");
    fs::write(&path, &b).unwrap();
    let err = Store::open(&path, Profile::Normal)
        .err()
        .expect("corrupt db rejected");
    assert!(
        matches!(err, termpier::store::StoreError::Sqlite(_)),
        "unexpected {err}"
    );
    assert!(path.exists(), "corrupt file must remain for diagnosis");
}
