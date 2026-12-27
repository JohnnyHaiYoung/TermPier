//! M1-05B: corrupt original is preserved before a verified recovery.
use rusqlite::Connection;
use std::fs;
use std::path::Path;
use tempfile::tempdir;
use termpier::m1::data_protection::{load_receipt, restore_corrupt_database};
use termpier::store::{Profile, Store, MIGRATIONS, MIGRATION_BACKUP_DIR_NAME};

fn v2_database(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let conn = Connection::open(path).unwrap();
    for sql in &MIGRATIONS[..2] {
        conn.execute_batch(sql).unwrap();
    }
    conn.pragma_update(None, "user_version", 2).unwrap();
    conn.execute("INSERT INTO ssh_hosts (id,name,address,port,username,env) VALUES ('recovery-host','恢复主机','192.0.2.20',22,'dev','test')", []).unwrap();
}

fn sole_receipt(dir: &Path) -> std::path::PathBuf {
    fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.to_string_lossy().ends_with(".receipt.json"))
        .unwrap()
}

#[test]
fn corrupt_target_is_copied_and_digest_verified_before_restore() {
    let root = tempdir().unwrap();
    let path = root.path().join("normal/termpier.sqlite3");
    v2_database(&path);
    {
        let _s = Store::open(&path, Profile::Normal).unwrap();
    }
    let backup_dir = path.parent().unwrap().join(MIGRATION_BACKUP_DIR_NAME);
    let receipt = load_receipt(&sole_receipt(&backup_dir)).unwrap();
    let corrupt = b"this is the corrupt pre-recovery original; keep it".to_vec();
    fs::write(&path, &corrupt).unwrap();
    let report = restore_corrupt_database(&backup_dir, &receipt, &path).unwrap();
    let copy = report
        .corrupt_copy
        .expect("corrupt target must be preserved");
    assert_eq!(
        fs::read(&copy).unwrap(),
        corrupt,
        "corrupt original byte-for-byte preserved"
    );
    assert_eq!(report.corrupt_copy_byte_len, Some(corrupt.len() as u64));
    assert!(report
        .corrupt_copy_sha256
        .as_deref()
        .is_some_and(|h| h.len() == 64));
    assert_eq!(report.restore.schema_version.number(), 2);
    let reopened = Store::open(&path, Profile::Normal).unwrap();
    assert_eq!(
        reopened.load_config().unwrap().ssh_hosts[0].id,
        "recovery-host"
    );
}

#[test]
fn valid_database_is_never_overwritten_by_corrupt_recovery_helper() {
    let root = tempdir().unwrap();
    let path = root.path().join("normal/termpier.sqlite3");
    v2_database(&path);
    {
        let _s = Store::open(&path, Profile::Normal).unwrap();
    }
    let backup_dir = path.parent().unwrap().join(MIGRATION_BACKUP_DIR_NAME);
    let receipt = load_receipt(&sole_receipt(&backup_dir)).unwrap();
    let before = fs::read(&path).unwrap();
    assert!(restore_corrupt_database(&backup_dir, &receipt, &path).is_err());
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(
        fs::read_dir(&backup_dir).unwrap().count(),
        2,
        "no new copy on refusal"
    );
}
