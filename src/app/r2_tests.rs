//! R01-C regressions for snapshot revision handling (failed refresh, retry exhaustion).

use super::*;
use crate::cli::{CliOptions, RunConfig};
use crate::model::GroupKind;
use crate::store::Store;

fn test_app() -> (tempfile::TempDir, RunConfig, TermPierApp) {
    let dir = tempfile::tempdir().unwrap();
    let run = RunConfig::from_options(&CliOptions {
        demo: false,
        data_dir: Some(dir.path().into()),
        ..Default::default()
    });
    let ctx = egui::Context::default();
    let app = TermPierApp::new(&eframe::CreationContext::_new_kittest(ctx), run.clone()).unwrap();
    (dir, run, app)
}

#[test]
fn apply_config_retry_exhaustion_syncs_committed_snapshot_and_revision() {
    let (_dir, run, mut app) = test_app();
    assert_eq!(app.config.revision(), 0);
    let mut attempts = 0usize;
    let result = app.apply_config_checked(None, |cfg| {
        attempts += 1;
        // Each mutate call commits an unrelated peer change right before the
        // app's save, forcing a revision conflict on every retry.
        let mut peer = Store::open(&run.db_path, run.profile).unwrap();
        let mut snapshot = peer.load_config().unwrap();
        snapshot
            .add_group(GroupKind::Ssh, &format!("peer-{attempts}"), None)
            .unwrap();
        peer.save_config(&snapshot).unwrap();
        cfg.add_group(GroupKind::Database, &format!("mine-{attempts}"), None)?;
        Ok(())
    });
    assert!(result.is_err(), "retry exhaustion must reject the write");
    assert_eq!(attempts, 6, "all retry attempts should be consumed");
    let latest = Store::open(&run.db_path, run.profile)
        .unwrap()
        .load_config()
        .unwrap();
    assert_eq!(latest.revision(), 6);
    assert_eq!(latest.groups.len(), 6);
    assert!(latest.groups.iter().all(|g| g.name.starts_with("peer-")));
    // The rejected app snapshot must equal the latest committed snapshot, data
    // and revision together, so the next write cannot revert peer groups.
    assert_eq!(app.config.groups, latest.groups);
    assert_eq!(app.config.revision(), latest.revision());
    assert!(!app.config_requires_refresh);

    app.apply_config_checked(None, |cfg| {
        cfg.add_group(GroupKind::Database, "after-exhaustion", None)?;
        Ok(())
    })
    .expect("a subsequent operation must work from the synced snapshot");
    let after = Store::open(&run.db_path, run.profile)
        .unwrap()
        .load_config()
        .unwrap();
    assert_eq!(after.revision(), 7);
    assert_eq!(after.groups.len(), 7);
    assert!(after.groups.iter().any(|g| g.name == "after-exhaustion"));
    assert!(
        after
            .groups
            .iter()
            .filter(|g| g.name.starts_with("peer-"))
            .count()
            == 6
    );
    assert_eq!(app.config.revision(), after.revision());
    assert_eq!(app.config.groups, after.groups);
}

#[test]
fn failed_conflict_refresh_blocks_writes_until_successful_refresh() {
    let (_dir, run, mut app) = test_app();
    // A peer commits a newer revision.
    let mut peer = Store::open(&run.db_path, run.profile).unwrap();
    let mut peer_snapshot = peer.load_config().unwrap();
    peer_snapshot
        .add_group(GroupKind::Ssh, "peer", None)
        .unwrap();
    peer.save_config(&peer_snapshot).unwrap();
    drop(peer);
    // Simulate the state right after a conflict was detected but the reload
    // failed: old committed snapshot + pending-refresh gate.
    app.config_requires_refresh = true;
    assert_eq!(app.config.revision(), 0);
    let before = app.config.clone();
    // Hold an EXCLUSIVE lock so the refresh read fails after the busy timeout.
    let blocker = rusqlite::Connection::open(&run.db_path).unwrap();
    blocker.execute_batch("BEGIN EXCLUSIVE;").unwrap();
    let blocked = app.apply_config_checked(None, |cfg| {
        cfg.add_group(GroupKind::Database, "blocked", None)?;
        Ok(())
    });
    assert!(blocked.is_err());
    assert!(
        app.config_requires_refresh,
        "a failed refresh must leave writes blocked"
    );
    assert_eq!(app.config.revision(), 0);
    assert_eq!(app.config.groups, before.groups);
    blocker.execute_batch("ROLLBACK").unwrap();
    drop(blocker);
    let still = Store::open(&run.db_path, run.profile)
        .unwrap()
        .load_config()
        .unwrap();
    assert_eq!(still.revision(), 1);
    assert!(still.groups.iter().any(|g| g.name == "peer"));
    assert!(!still.groups.iter().any(|g| g.name == "blocked"));

    // With the lock released, the next operation refreshes successfully, then writes.
    app.apply_config_checked(None, |cfg| {
        cfg.add_group(GroupKind::Database, "after-refresh", None)?;
        Ok(())
    })
    .expect("after a successful refresh the write can proceed");
    assert!(!app.config_requires_refresh);
    let latest = Store::open(&run.db_path, run.profile)
        .unwrap()
        .load_config()
        .unwrap();
    assert_eq!(latest.revision(), 2);
    assert_eq!(app.config.revision(), latest.revision());
    assert_eq!(app.config.groups, latest.groups);
    assert!(latest.groups.iter().any(|g| g.name == "peer"));
    assert!(latest.groups.iter().any(|g| g.name == "after-refresh"));
    assert!(!latest.groups.iter().any(|g| g.name == "blocked"));
}
