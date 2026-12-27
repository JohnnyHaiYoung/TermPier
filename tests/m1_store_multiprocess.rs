//! M1-05B: two independent test processes compete using the same Store.
use std::fs;
use std::process::Command;
use std::time::{Duration, Instant};
use tempfile::tempdir;
use termpier::config::ConfigState;
use termpier::model::GroupKind;
use termpier::store::{Profile, Store, StoreError};

fn env_path(name: &str) -> std::path::PathBuf {
    std::env::var_os(name).expect(name).into()
}

#[test]
fn child_process_stale_writer() {
    let Ok(db) = std::env::var("M1_MULTI_DB") else {
        return;
    };
    let ready = env_path("M1_MULTI_READY");
    let go = env_path("M1_MULTI_GO");
    let result = env_path("M1_MULTI_RESULT");
    let mut store = Store::open(&db, Profile::Normal).unwrap();
    let mut stale = store.load_config().unwrap();
    fs::write(&ready, b"ready").unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while !go.exists() {
        assert!(Instant::now() < deadline, "parent never released child");
        std::thread::sleep(Duration::from_millis(10));
    }
    stale
        .add_group(GroupKind::Ssh, "child-stale-write", None)
        .unwrap();
    let outcome = match store.save_config(&stale) {
        Err(StoreError::Conflict { expected, actual }) => {
            assert!(
                actual > expected,
                "conflict must report a newer committed revision"
            );
            "Conflict"
        }
        Ok(_) => "UnexpectedSuccess",
        Err(other) => panic!("unexpected child save error: {other}"),
    };
    fs::write(&result, outcome).unwrap();
    assert_eq!(outcome, "Conflict");
}

#[test]
fn independent_process_stale_snapshot_conflicts_without_lost_update() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("normal/termpier.sqlite3");
    let ready = dir.path().join("child.ready");
    let go = dir.path().join("child.go");
    let result = dir.path().join("child.result");
    {
        let mut store = Store::open(&db, Profile::Normal).unwrap();
        let mut config = ConfigState::default();
        config.add_group(GroupKind::Ssh, "initial", None).unwrap();
        store.save_config(&config).unwrap();
    }
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "child_process_stale_writer",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("M1_MULTI_DB", &db)
        .env("M1_MULTI_READY", &ready)
        .env("M1_MULTI_GO", &go)
        .env("M1_MULTI_RESULT", &result)
        .spawn()
        .expect("spawn independent child test process");
    let deadline = Instant::now() + Duration::from_secs(15);
    while !ready.exists() {
        assert!(
            Instant::now() < deadline,
            "child did not load its stale snapshot"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut store = Store::open(&db, Profile::Normal).unwrap();
    let mut parent_config = store.load_config().unwrap();
    parent_config
        .add_group(GroupKind::Ssh, "parent-committed", None)
        .unwrap();
    store.save_config(&parent_config).unwrap();
    fs::write(&go, b"go").unwrap();
    let status = child.wait().unwrap();
    assert!(status.success(), "child process failed: {status}");
    assert_eq!(fs::read_to_string(&result).unwrap().trim(), "Conflict");
    let final_config = store.load_config().unwrap();
    assert!(final_config
        .groups
        .iter()
        .any(|g| g.name == "parent-committed"));
    assert!(!final_config
        .groups
        .iter()
        .any(|g| g.name == "child-stale-write"));
    eprintln!("M1_REAL_PROCESS_CONFLICT_OK child_exit=0 stale_snapshot_rejected=true parent_update_preserved=true");
}

#[test]
fn child_process_busy_writer() {
    let Ok(db) = std::env::var("M1_BUSY_DB") else {
        return;
    };
    let ready = env_path("M1_BUSY_READY");
    let go = env_path("M1_BUSY_GO");
    let result = env_path("M1_BUSY_RESULT");
    let mut store = Store::open(&db, Profile::Normal).unwrap();
    let mut config = store.load_config().unwrap();
    fs::write(&ready, b"ready").unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while !go.exists() {
        assert!(
            Instant::now() < deadline,
            "parent never acquired the write lock"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    config
        .add_group(GroupKind::Ssh, "child-busy-write", None)
        .unwrap();
    let outcome = match store.save_config(&config) {
        Err(StoreError::Sqlite(_)) => "Busy",
        Ok(_) => "UnexpectedSuccess",
        Err(other) => panic!("unexpected locked-save error: {other}"),
    };
    fs::write(&result, outcome).unwrap();
    assert_eq!(
        outcome, "Busy",
        "write must fail while an independent process holds the lock"
    );
}

#[test]
fn independent_process_held_write_lock_rejects_child_save_without_partial_change() {
    use rusqlite::Connection;
    let dir = tempdir().unwrap();
    let db = dir.path().join("normal/termpier.sqlite3");
    let ready = dir.path().join("busy.ready");
    let go = dir.path().join("busy.go");
    let result = dir.path().join("busy.result");
    {
        let mut store = Store::open(&db, Profile::Normal).unwrap();
        let mut config = ConfigState::default();
        config.add_group(GroupKind::Ssh, "initial", None).unwrap();
        store.save_config(&config).unwrap();
    }
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "child_process_busy_writer",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("M1_BUSY_DB", &db)
        .env("M1_BUSY_READY", &ready)
        .env("M1_BUSY_GO", &go)
        .env("M1_BUSY_RESULT", &result)
        .spawn()
        .expect("spawn independent busy-lock child");
    let deadline = Instant::now() + Duration::from_secs(15);
    while !ready.exists() {
        assert!(Instant::now() < deadline, "child never loaded its snapshot");
        std::thread::sleep(Duration::from_millis(10));
    }
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch("BEGIN IMMEDIATE")
        .expect("parent acquires independent SQLite write lock");
    fs::write(&go, b"go").unwrap();
    let status = child.wait().unwrap();
    conn.execute_batch("ROLLBACK").unwrap();
    assert!(status.success(), "busy child failed: {status}");
    assert_eq!(fs::read_to_string(&result).unwrap().trim(), "Busy");
    let store = Store::open(&db, Profile::Normal).unwrap();
    let config = store.load_config().unwrap();
    assert!(config.groups.iter().any(|g| g.name == "initial"));
    assert!(!config.groups.iter().any(|g| g.name == "child-busy-write"));
    eprintln!(
        "M1_REAL_PROCESS_LOCK_CONFLICT_OK child_exit=0 busy_rejected=true no_partial_write=true"
    );
}
