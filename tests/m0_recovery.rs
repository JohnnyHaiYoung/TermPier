//! M0-06 only: controlled temp profiles, a quiescent damaged original and a
//! possibly live backup. No Store::open (creation/migration) on either input.

use rusqlite::{Connection, ErrorCode, OpenFlags};
use std::{fs, io, path::Path, time::Duration};
use tempfile::{tempdir, tempdir_in, TempDir};
use termpier::store::{Profile, Store, StoreResult, DB_FILE_NAME, SCHEMA_VERSION};

const BACKUP: &str = "backup.sqlite3";

#[derive(Debug, PartialEq, Eq)]
enum Fault {
    Missing,
    Empty,
    Busy,
    Unavailable,
    Incompatible,
    Corrupt,
}

impl From<rusqlite::Error> for Fault {
    fn from(err: rusqlite::Error) -> Self {
        match err.sqlite_error_code() {
            Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => Self::Busy,
            Some(ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt) => Self::Corrupt,
            _ => Self::Unavailable,
        }
    }
}

fn checked(path: &Path) -> Result<Connection, Fault> {
    match fs::metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(Fault::Missing),
        Ok(m) if m.is_file() => (),
        _ => return Err(Fault::Unavailable),
    }
    let mut db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(Duration::ZERO)?;
    let tx = db.transaction()?;
    let version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version == 0 && !tx.prepare("SELECT 1 FROM sqlite_schema")?.exists([])? {
        return Err(Fault::Empty);
    }
    if version != SCHEMA_VERSION {
        return Err(Fault::Incompatible);
    }
    let integrity: String = tx.query_row("PRAGMA integrity_check(1)", [], |r| r.get(0))?;
    if integrity != "ok" {
        return Err(Fault::Corrupt);
    }
    // This probe accepts current Store backups only, not arbitrary SQLite files
    // that happen to have the right user_version. Migration is tested separately.
    let tables: usize = tx.query_row(
        "SELECT count(*) FROM sqlite_schema WHERE type='table' AND name IN
        ('groups','ssh_hosts','db_configs','settings','layouts','known_hosts','saved_queries')",
        [],
        |r| r.get(0),
    )?;
    if tables != 7 {
        return Err(Fault::Incompatible);
    }
    if tx.prepare("PRAGMA foreign_key_check")?.exists([])? {
        return Err(Fault::Corrupt);
    }
    tx.commit()?;
    Ok(db)
}

enum Decision {
    Decline,
    RestoreAsNew,
}

#[derive(Debug, PartialEq, Eq)]
enum Stop {
    Healthy,
    Original(Fault),
    Backup(Fault),
    Declined,
    Staging,
    UnreadableData,
}

fn verify_store(path: &Path) -> StoreResult<()> {
    let store = Store::open(path, Profile::Normal)?;
    store.load_config()?;
    store.load_settings()?;
    store.load_layouts()?;
    store.load_saved_queries()?;
    store.known_host_keys("probe.invalid", 22)?;
    Ok(())
}

fn recover(dir: &Path, choice: Decision) -> Result<TempDir, Stop> {
    match checked(&dir.join(DB_FILE_NAME)) {
        Ok(_) => return Err(Stop::Healthy),
        Err(Fault::Corrupt) => (),
        Err(other) => return Err(Stop::Original(other)),
    }
    let backup = checked(&dir.join(BACKUP)).map_err(Stop::Backup)?;
    if matches!(choice, Decision::Decline) {
        return Err(Stop::Declined);
    }

    // A fresh directory excludes existing destinations and stale sidecars.
    // Only hand it back after verification; errors drop the entire staging area.
    let stage = tempdir_in(dir).map_err(|_| Stop::Staging)?;
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let source = dir.join(format!("{DB_FILE_NAME}{suffix}"));
        if !suffix.is_empty() && !source.try_exists().map_err(|_| Stop::Staging)? {
            continue;
        }
        let evidence = stage.path().join(format!("original.sqlite3{suffix}"));
        fs::copy(source, evidence).map_err(|_| Stop::Staging)?;
    }
    // A file copy of the backup could omit committed WAL frames. SQLite takes
    // its own read snapshot; check that exact result again before opening it.
    let restored = stage.path().join(DB_FILE_NAME);
    backup
        .execute("VACUUM INTO ?1", [restored.to_str().ok_or(Stop::Staging)?])
        .map_err(|_| Stop::Staging)?;
    checked(&restored).map_err(Stop::Backup)?;
    verify_store(&restored).map_err(|_| Stop::UnreadableData)?;
    Ok(stage)
}

fn assert_blocked(dir: &Path, choice: Decision, expected: Stop) {
    // Compare names and contents, including journals. A leaked staging directory
    // would also fail the read below.
    let files = || {
        fs::read_dir(dir)
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                let bytes = fs::read(&path).unwrap();
                (path, bytes)
            })
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let before = files();
    assert_eq!(recover(dir, choice).unwrap_err(), expected);
    assert_eq!(files(), before);
}

#[test]
fn missing_empty_healthy_exclusive_lock_and_future_version_are_not_corruption() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    let path = dir.join(DB_FILE_NAME);
    let check = |state| assert_blocked(dir, Decision::RestoreAsNew, state);
    assert_eq!(checked(dir).unwrap_err(), Fault::Unavailable);
    check(Stop::Original(Fault::Missing));
    fs::write(&path, []).unwrap();
    check(Stop::Original(Fault::Empty));
    Connection::open(&path)
        .unwrap()
        .execute_batch("VACUUM")
        .unwrap();
    assert!(path.metadata().unwrap().len() > 0);
    check(Stop::Original(Fault::Empty));
    Store::open(&path, Profile::Normal).unwrap();
    check(Stop::Healthy);
    let lock = Connection::open(&path).unwrap();
    lock.execute_batch("PRAGMA journal_mode=DELETE; BEGIN EXCLUSIVE")
        .unwrap();
    check(Stop::Original(Fault::Busy));
    lock.execute_batch("ROLLBACK").unwrap();
    check(Stop::Healthy);
    lock.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
        .unwrap();
    check(Stop::Original(Fault::Incompatible));
}

#[test]
fn confirmed_recovery_rejects_bad_backups_without_changing_inputs_or_leaving_output() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::write(dir.join(DB_FILE_NAME), [0xa5; 512]).unwrap();
    let path = dir.join(BACKUP);
    let reject = |fault| assert_blocked(dir, Decision::RestoreAsNew, Stop::Backup(fault));
    reject(Fault::Missing);
    fs::write(&path, []).unwrap();
    reject(Fault::Empty);
    Store::open(&path, Profile::Normal).unwrap();
    {
        let db = Connection::open(&path).unwrap();
        db.execute_batch("BEGIN EXCLUSIVE").unwrap();
        reject(Fault::Busy);
        db.execute_batch("ROLLBACK").unwrap();
        db.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
            .unwrap();
        reject(Fault::Incompatible);
        db.pragma_update(None, "user_version", SCHEMA_VERSION)
            .unwrap();
        // integrity_check returns a diagnostic row here, not an SQLite error.
        db.execute_batch(
            "PRAGMA ignore_check_constraints=ON;
            INSERT INTO groups VALUES ('x','invalid',NULL,'bad kind')",
        )
        .unwrap();
        // SQLite integrity_check does not reject every CHECK violation. The
        // Store semantic read fails; this must still publish nothing.
        assert_blocked(dir, Decision::RestoreAsNew, Stop::UnreadableData);
        db.execute_batch("DELETE FROM groups").unwrap();
        // Valid SQLite pages, but a dangling reference not caught by integrity_check.
        db.execute_batch(
            "PRAGMA foreign_keys=OFF;
            INSERT INTO groups VALUES ('p','ssh',NULL,'parent'), ('c','ssh','p','child');
            DELETE FROM groups WHERE id='p'",
        )
        .unwrap();
        reject(Fault::Corrupt);
        db.execute_batch("DELETE FROM groups; DROP TABLE known_hosts")
            .unwrap();
        reject(Fault::Incompatible);
    }
    fs::write(&path, [0xff; 512]).unwrap();
    reject(Fault::Corrupt);
}

#[test]
fn structurally_valid_backup_with_unreadable_settings_is_not_published() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    fs::write(dir.join(DB_FILE_NAME), [0xa5; 512]).unwrap();
    let path = dir.join(BACKUP);
    Store::open(&path, Profile::Normal).unwrap();
    Connection::open(&path)
        .unwrap()
        .execute("INSERT INTO settings VALUES ('app_settings','{')", [])
        .unwrap();
    checked(&path).unwrap();
    assert_blocked(dir, Decision::RestoreAsNew, Stop::UnreadableData);
}

#[test]
fn only_confirmed_recovery_preserves_original_and_restores_committed_wal_data_as_new() {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    let original = dir.join(DB_FILE_NAME);
    Store::open(&original, Profile::Normal).unwrap();
    // Leave a SQLite header intact but remove pages the database still references.
    let mut damaged = fs::read(&original).unwrap();
    damaged.truncate(damaged.len() / 2);
    fs::write(&original, &damaged).unwrap();
    assert_eq!(checked(&original).unwrap_err(), Fault::Corrupt);

    let backup = dir.join(BACKUP);
    Store::open(&backup, Profile::Normal)
        .unwrap()
        .trust_host_key("probe.invalid", 22, "ssh-ed25519", "baseline")
        .unwrap();
    assert_blocked(dir, Decision::Decline, Stop::Declined);

    let writer = Connection::open(&backup).unwrap();
    writer
        .execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0")
        .unwrap();
    let baseline = fs::read(&backup).unwrap();
    writer
        .execute_batch(
            "UPDATE known_hosts SET fingerprint='committed';
            BEGIN IMMEDIATE; UPDATE known_hosts SET fingerprint='uncommitted'",
        )
        .unwrap();
    let wal = dir.join(format!("{BACKUP}-wal"));
    let frames = fs::read(&wal).unwrap();
    assert!(frames.len() > 32);
    assert_eq!(fs::read(&backup).unwrap(), baseline);

    let result = recover(dir, Decision::RestoreAsNew).unwrap();
    let restored = Store::open_in_dir(result.path(), Profile::Normal).unwrap();
    assert_ne!(restored.path(), original);
    assert_ne!(restored.path(), backup);
    assert_eq!(restored.schema_version().unwrap(), SCHEMA_VERSION);
    let keys = restored.known_host_keys("probe.invalid", 22).unwrap();
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0].fingerprint, "committed");
    assert_eq!(
        fs::read(result.path().join("original.sqlite3")).unwrap(),
        damaged
    );
    assert_eq!(fs::read(&original).unwrap(), damaged);
    assert_eq!(fs::read(&backup).unwrap(), baseline);
    assert_eq!(fs::read(&wal).unwrap(), frames);
    writer.execute_batch("ROLLBACK").unwrap();
    eprintln!("M0_RECOVERY_OK confirmed=true new_path=true original_and_copy_intact=true committed_wal_only=true");
}
