//! M1-05B/T04：损坏本地配置库的产品启动恢复确认入口。
//!
//! 所有夹具都在 tempfile 临时目录中构造：先用真实迁移 SQL 生成脱敏 v3 样本，
//! 由 Store 自动留下 v3→v4 的迁移前备份，再把当前 v4 库头破坏成损坏库。
//! 测试覆盖：严格损坏分类、最新可验证备份选择、无备份不提示、取消不改动、
//! 显式确认后发现损坏原库副本并恢复正常启动、高版本/锁冲突不误判为损坏。

use eframe::App;
use egui::{vec2, Context, Event, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use rusqlite::{Connection, OpenFlags};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;
use termpier::app::recovery::{
    is_corruption_error, latest_verified_backup, startup_recovery_candidate, RecoveryApp,
    RecoveryPhase,
};
use termpier::app::TermPierApp;
use termpier::cli::{CliOptions, RunConfig};
use termpier::m1::data_protection::{
    backup_sqlite_file, load_receipt, verify_backup, BackupReceipt, SchemaVersion,
};
use termpier::store::{
    Profile, Store, StoreError, DB_FILE_NAME, MIGRATIONS, MIGRATION_BACKUP_DIR_NAME, SCHEMA_VERSION,
};

fn tempdir() -> TempDir {
    tempfile::tempdir().expect("create temp directory")
}

fn run_in(dir: &TempDir) -> RunConfig {
    RunConfig::from_options(&CliOptions {
        demo: false,
        data_dir: Some(dir.path().into()),
        ..Default::default()
    })
}

fn backup_dir_for(run: &RunConfig) -> PathBuf {
    run.profile_dir.join(MIGRATION_BACKUP_DIR_NAME)
}

fn sorted_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn sha256_bytes(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest.as_slice() {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

fn receipt_files(backup_dir: &Path) -> Vec<PathBuf> {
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

fn sole_receipt(backup_dir: &Path) -> BackupReceipt {
    let paths = receipt_files(backup_dir);
    assert_eq!(
        paths.len(),
        1,
        "expected exactly one migration backup receipt, got {paths:?}"
    );
    load_receipt(&paths[0]).unwrap()
}

fn set_receipt_timestamp(
    backup_dir: &Path,
    receipt: &BackupReceipt,
    timestamp: u64,
) -> BackupReceipt {
    let mut updated = receipt.clone();
    updated.created_at_unix_ms = timestamp;
    let receipt_path = receipt.receipt_path(backup_dir).unwrap();
    fs::write(&receipt_path, serde_json::to_vec_pretty(&updated).unwrap()).unwrap();
    updated
}

/// v1-v3 迁移 SQL 的脱敏旧库，含一条虚构主机；尚未经过 v4 迁移。
fn create_sanitized_v3(path: &Path) {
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
            "INSERT INTO ssh_hosts (id, name, address, port, username, env) VALUES ('startup-recovery-host', '启动恢复主机', '192.0.2.30', 2222, 'dev', 'test')",
            [],
        )
        .unwrap();
}

fn corrupt_header(path: &Path) -> Vec<u8> {
    let mut bytes = fs::read(path).unwrap();
    bytes[..16].copy_from_slice(b"not a sqlite db!");
    fs::write(path, &bytes).unwrap();
    bytes
}

/// 真实迁移路径：v3 样本 → Store::open 自动留下 v3 备份并迁移到 v4 → 破坏 v4 库头。
fn migrated_backup_then_corrupted(run: &RunConfig) -> (BackupReceipt, Vec<u8>) {
    create_sanitized_v3(&run.db_path);
    {
        let store = Store::open(&run.db_path, Profile::Normal).unwrap();
        assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
        let config = store.load_config().unwrap();
        assert!(config
            .ssh_hosts
            .iter()
            .any(|host| host.id == "startup-recovery-host"));
    }
    let backup_dir = backup_dir_for(run);
    let receipt = sole_receipt(&backup_dir);
    assert_eq!(receipt.schema_version, 3);
    assert_eq!(receipt.source_file_name, DB_FILE_NAME);
    verify_backup(&backup_dir, &receipt).unwrap();
    let corrupt = corrupt_header(&run.db_path);
    (receipt, corrupt)
}

fn read_only_user_version(path: &Path) -> i64 {
    Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .unwrap()
    .query_row("PRAGMA user_version", [], |row| row.get(0))
    .unwrap()
}

fn boxed_store_error(error: Box<dyn std::error::Error + Send + Sync>) -> StoreError {
    match error.downcast::<StoreError>() {
        Ok(store_error) => *store_error,
        Err(other) => panic!("expected the original StoreError, got: {other}"),
    }
}

// ---------------------------------------------------------------------------
// A tiny egui frame driver for real RecoveryApp UI clicks (same shape/text
// technique as the existing UI tests; no separate test harness crate).
// ---------------------------------------------------------------------------

struct RecoveryUi {
    ctx: Context,
    app: RecoveryApp,
    frame: eframe::Frame,
    w: f32,
    h: f32,
    t: f64,
    labels: Vec<(String, Pos2)>,
    close_requests: usize,
}

impl RecoveryUi {
    fn from_run(run: RunConfig) -> Self {
        let ctx = Context::default();
        let app =
            RecoveryApp::new(&eframe::CreationContext::_new_kittest(ctx.clone()), run).unwrap();
        Self::with_app(ctx, app)
    }

    fn with_app(ctx: Context, app: RecoveryApp) -> Self {
        let mut ui = Self {
            ctx,
            app,
            frame: eframe::Frame::_new_kittest(),
            w: 1280.0,
            h: 800.0,
            t: 1.0,
            labels: vec![],
            close_requests: 0,
        };
        ui.settle();
        ui
    }

    fn step(&mut self, events: Vec<Event>, modifiers: Mods) {
        self.t += 0.025;
        let input = egui::RawInput {
            time: Some(self.t),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(self.w, self.h))),
            events,
            modifiers,
            ..Default::default()
        };
        let out = self
            .ctx
            .run(input, |ctx| self.app.update(ctx, &mut self.frame));
        if out
            .viewport_output
            .values()
            .any(|viewport| viewport.commands.contains(&egui::ViewportCommand::Close))
        {
            self.close_requests += 1;
        }
        self.labels.clear();
        for clipped in out.shapes {
            if let egui::Shape::Text(text) = clipped.shape {
                if text.visual_bounding_rect().intersects(clipped.clip_rect) {
                    self.labels.push((
                        text.galley.text().to_owned(),
                        text.visual_bounding_rect().center(),
                    ));
                }
            }
        }
    }

    fn tick(&mut self, events: Vec<Event>) {
        self.step(events, Mods::default());
    }

    fn settle(&mut self) {
        for _ in 0..12 {
            self.tick(vec![]);
        }
    }

    fn find_exact(&self, label: &str) -> Pos2 {
        self.labels
            .iter()
            .rev()
            .find(|(text, _)| text == label)
            .unwrap_or_else(|| {
                panic!(
                    "missing exact label {label:?}; visible tail: {:?}",
                    self.labels.iter().rev().take(40).collect::<Vec<_>>()
                )
            })
            .1
    }

    fn has(&self, text: &str) -> bool {
        self.labels.iter().any(|(label, _)| label.contains(text))
    }

    fn click(&mut self, pos: Pos2) {
        self.tick(vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            self.tick(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: Btn::Primary,
                    pressed,
                    modifiers: Mods::default(),
                },
            ]);
        }
        self.settle();
    }

    fn left_exact(&mut self, label: &str) {
        let pos = self.find_exact(label);
        self.click(pos);
    }
}

// ---------------------------------------------------------------------------
// 1. Strict corruption classification + startup candidate gating
// ---------------------------------------------------------------------------

#[test]
fn corruption_classification_is_strict_and_does_not_include_other_store_errors() {
    let dir = tempdir();
    let run = run_in(&dir);
    fs::create_dir_all(run.db_path.parent().unwrap()).unwrap();
    fs::write(&run.db_path, b"this is not a SQLite database at all").unwrap();
    let real_error = Store::open(&run.db_path, Profile::Normal)
        .err()
        .expect("garbage bytes must not open as a Store");
    assert!(
        is_corruption_error(&real_error),
        "garbage local DB must be classified as corruption: {real_error}"
    );
    assert!(matches!(real_error, StoreError::Sqlite(_)));
    assert!(startup_recovery_candidate(&run, &real_error).is_none());

    assert!(!is_corruption_error(&StoreError::SchemaTooNew(99)));
    assert!(!is_corruption_error(&StoreError::Conflict {
        expected: 1,
        actual: 2,
    }));
    assert!(!is_corruption_error(&StoreError::Data("bad data".into())));
    assert!(!is_corruption_error(&StoreError::Io(std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        "denied",
    ))));

    fn sqlite_error(code: i32) -> StoreError {
        StoreError::Sqlite(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(code),
            Some("test sqlite failure".to_string()),
        ))
    }
    assert!(!is_corruption_error(&sqlite_error(
        rusqlite::ffi::SQLITE_BUSY,
    )));
    assert!(!is_corruption_error(&sqlite_error(
        rusqlite::ffi::SQLITE_LOCKED,
    )));
    assert!(!is_corruption_error(&sqlite_error(
        rusqlite::ffi::SQLITE_IOERR,
    )));
    assert!(is_corruption_error(&sqlite_error(
        rusqlite::ffi::SQLITE_CORRUPT,
    )));
    assert!(is_corruption_error(&sqlite_error(
        rusqlite::ffi::SQLITE_NOTADB,
    )));

    // `startup_recovery_candidate` must never offer recovery for these errors.
    for error in [
        StoreError::SchemaTooNew(99),
        StoreError::Conflict {
            expected: 1,
            actual: 2,
        },
        sqlite_error(rusqlite::ffi::SQLITE_BUSY),
        sqlite_error(rusqlite::ffi::SQLITE_LOCKED),
        sqlite_error(rusqlite::ffi::SQLITE_IOERR),
    ] {
        assert!(startup_recovery_candidate(&run, &error).is_none());
    }
}

// ---------------------------------------------------------------------------
// 2. Latest verifiable backup selection
// ---------------------------------------------------------------------------

#[test]
fn latest_verified_backup_skips_newer_invalid_entries_and_picks_newest_verified() {
    let dir = tempdir();
    let run = run_in(&dir);
    {
        let mut store = Store::open(&run.db_path, Profile::Normal).unwrap();
        store
            .save_settings(&termpier::model::Settings::default())
            .unwrap();
    }
    let backup_dir = backup_dir_for(&run);
    let older = backup_sqlite_file(&run.db_path, &backup_dir).unwrap();
    let newer = backup_sqlite_file(&run.db_path, &backup_dir).unwrap();
    assert_ne!(older.backup_file_name, newer.backup_file_name);
    let older = set_receipt_timestamp(&backup_dir, &older, 1_000);
    let newer = set_receipt_timestamp(&backup_dir, &newer, 2_000);

    // A newer receipt whose backup bytes were tampered must be skipped.
    let mut broken = newer.clone();
    broken.created_at_unix_ms = 3_000;
    broken.backup_file_name = "tampered-newer.bak".to_string();
    let mut tampered_bytes = fs::read(newer.backup_path(&backup_dir).unwrap()).unwrap();
    let midpoint = tampered_bytes.len() / 2;
    tampered_bytes[midpoint] ^= 0x40;
    fs::write(backup_dir.join(&broken.backup_file_name), &tampered_bytes).unwrap();
    fs::write(
        broken.receipt_path(&backup_dir).unwrap(),
        serde_json::to_vec_pretty(&broken).unwrap(),
    )
    .unwrap();
    // Also add a newer receipt file that is not even valid JSON.
    fs::write(backup_dir.join("garbage-newest.receipt.json"), b"{ nope").unwrap();

    let candidate = latest_verified_backup(&backup_dir, Some(DB_FILE_NAME))
        .expect("the newest verified backup must be selected");
    assert_eq!(candidate.receipt.backup_file_name, newer.backup_file_name);
    assert_eq!(candidate.created_at_unix_ms(), 2_000);
    assert_eq!(candidate.backup_dir, backup_dir);
    assert_eq!(candidate.verified.sha256, newer.backup_sha256);
    assert_eq!(candidate.schema_version(), SchemaVersion::V5);
    assert_eq!(candidate.backup_file_name(), newer.backup_file_name);
    assert_eq!(candidate.sha256(), newer.backup_sha256);
    verify_backup(&backup_dir, &candidate.receipt).unwrap();

    // A backup recorded for another source filename is never proposed.
    assert!(latest_verified_backup(&backup_dir, Some("another.sqlite3")).is_none());
    // A missing backup directory yields no candidate (no panic).
    assert!(latest_verified_backup(&run.profile_dir.join("absent-backups"), None).is_none());

    // If the newest valid backup is later tampered, the older verified one is chosen.
    let newest_path = newer.backup_path(&backup_dir).unwrap();
    let mut newest_bytes = fs::read(&newest_path).unwrap();
    newest_bytes[midpoint] ^= 0x11;
    fs::write(&newest_path, &newest_bytes).unwrap();
    let fallback = latest_verified_backup(&backup_dir, Some(DB_FILE_NAME))
        .expect("older verified backup must be the fallback");
    assert_eq!(fallback.receipt.backup_file_name, older.backup_file_name);
    assert_eq!(fallback.created_at_unix_ms(), 1_000);
    assert_eq!(fallback.verified.sha256, older.backup_sha256);
}

// ---------------------------------------------------------------------------
// 3. Healthy startup + original public constructor behavior
// ---------------------------------------------------------------------------

#[test]
fn healthy_database_starts_directly_in_the_existing_app_without_prompt() {
    let dir = tempdir();
    let run = run_in(&dir);
    let ctx = Context::default();
    let app = RecoveryApp::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
        run.clone(),
    )
    .unwrap();
    assert_eq!(app.phase(), RecoveryPhase::Running);
    assert!(app.pending_candidate().is_none());
    assert!(app.startup_error().is_none());
    let ui = RecoveryUi::with_app(ctx, app);
    assert!(ui.has("SSH 服务器"), "normal TermPier UI should be visible");
    assert!(!ui.has("本地配置数据库损坏"));
    assert_eq!(ui.app.phase(), RecoveryPhase::Running);

    // The pre-existing public constructor keeps working for healthy stores.
    let ctx2 = Context::default();
    let legacy = TermPierApp::new(&eframe::CreationContext::_new_kittest(ctx2), run.clone());
    assert!(legacy.is_ok());
    assert!(run.db_path.exists());
}

// ---------------------------------------------------------------------------
// 4. No valid backup keeps the original startup error; nothing is modified
// ---------------------------------------------------------------------------

#[test]
fn corrupt_database_without_a_verified_backup_keeps_the_original_startup_error() {
    // Case A: no backup directory at all.
    let dir = tempdir();
    let run = run_in(&dir);
    fs::create_dir_all(run.db_path.parent().unwrap()).unwrap();
    let garbage = b"local database garbage bytes".to_vec();
    fs::write(&run.db_path, &garbage).unwrap();
    let ctx = Context::default();
    let cc = eframe::CreationContext::_new_kittest(ctx);
    let old_style = TermPierApp::new(&cc, run.clone());
    assert!(
        old_style.is_err(),
        "old constructor must still fail on corrupt DBs"
    );
    let error = RecoveryApp::new(&cc, run.clone())
        .err()
        .expect("no verified backup means no recovery prompt, only the original error");
    let store_error = boxed_store_error(error);
    assert!(
        is_corruption_error(&store_error),
        "unexpected: {store_error}"
    );
    assert_eq!(fs::read(&run.db_path).unwrap(), garbage);
    assert!(!backup_dir_for(&run).exists());

    // Case B: a backup directory exists, but its only backup was tampered.
    let dir2 = tempdir();
    let run2 = run_in(&dir2);
    {
        let store = Store::open(&run2.db_path, Profile::Normal).unwrap();
        assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
    }
    let backup_dir = backup_dir_for(&run2);
    let receipt = backup_sqlite_file(&run2.db_path, &backup_dir).unwrap();
    let original_db = fs::read(&run2.db_path).unwrap();
    let mut backup_bytes = fs::read(receipt.backup_path(&backup_dir).unwrap()).unwrap();
    let midpoint = backup_bytes.len() / 2;
    backup_bytes[midpoint] ^= 0x55;
    fs::write(receipt.backup_path(&backup_dir).unwrap(), &backup_bytes).unwrap();
    let corrupt = corrupt_header(&run2.db_path);
    let names_before = sorted_names(&backup_dir);
    let ctx2 = Context::default();
    let cc2 = eframe::CreationContext::_new_kittest(ctx2);
    let error = RecoveryApp::new(&cc2, run2.clone())
        .err()
        .expect("a tampered backup must not produce a recovery prompt");
    let store_error = boxed_store_error(error);
    assert!(is_corruption_error(&store_error));
    assert_eq!(fs::read(&run2.db_path).unwrap(), corrupt);
    assert_ne!(corrupt, original_db);
    assert_eq!(sorted_names(&backup_dir), names_before);
    assert!(latest_verified_backup(&backup_dir, Some(DB_FILE_NAME)).is_none());
}

// ---------------------------------------------------------------------------
// 5. Prompt → cancel leaves every byte untouched
// ---------------------------------------------------------------------------

#[test]
fn recovery_prompt_cancel_and_close_leave_database_and_backups_untouched() {
    let dir = tempdir();
    let run = run_in(&dir);
    let (receipt, corrupt) = migrated_backup_then_corrupted(&run);
    let backup_dir = backup_dir_for(&run);
    let names_before = sorted_names(&backup_dir);
    assert_eq!(names_before.len(), 2, "one migration backup + its receipt");

    let mut ui = RecoveryUi::from_run(run.clone());
    assert_eq!(ui.app.phase(), RecoveryPhase::Prompt);
    let candidate = ui
        .app
        .pending_candidate()
        .expect("corrupt DB + verified backup must show the recovery prompt");
    assert_eq!(candidate.receipt, receipt);
    assert_eq!(candidate.backup_dir, backup_dir);
    assert_eq!(candidate.sha256(), receipt.backup_sha256);
    let startup_error = ui.app.startup_error().expect("prompt keeps original error");
    assert!(is_corruption_error(startup_error));

    // Rendering the prompt for many frames must not modify anything by itself.
    ui.settle();
    assert_eq!(fs::read(&run.db_path).unwrap(), corrupt);
    assert_eq!(sorted_names(&backup_dir), names_before);
    assert!(ui.has("本地配置数据库损坏"));
    assert!(ui.has("使用此备份恢复并启动"));
    assert!(ui.has("取消并退出"));
    assert!(ui.has(&receipt.backup_file_name));
    assert!(ui.has(&receipt.backup_sha256));
    assert!(ui.has("取消或关闭窗口不会修改任何文件"));
    assert_eq!(ui.app.phase(), RecoveryPhase::Prompt);

    // Explicit UI cancel: request viewport close, keep all files byte-identical.
    ui.left_exact("取消并退出");
    assert_eq!(ui.app.phase(), RecoveryPhase::Cancelled);
    assert!(
        ui.close_requests >= 1,
        "cancel must request closing the window"
    );
    assert_eq!(fs::read(&run.db_path).unwrap(), corrupt);
    assert_eq!(sorted_names(&backup_dir), names_before);
    assert!(latest_verified_backup(&backup_dir, Some(DB_FILE_NAME)).is_some());
    // More frames after cancellation are inert (and still change nothing).
    ui.settle();
    assert_eq!(ui.app.phase(), RecoveryPhase::Cancelled);
    assert_eq!(fs::read(&run.db_path).unwrap(), corrupt);
    assert_eq!(sorted_names(&backup_dir), names_before);

    // Dropping the prompt (window close) is also inert.
    let run_drop = {
        let dir2 = tempdir();
        let run2 = run_in(&dir2);
        migrated_backup_then_corrupted(&run2);
        (dir2, run2)
    };
    let (_dir2, run2) = run_drop;
    let corrupt2 = fs::read(&run2.db_path).unwrap();
    let names2 = sorted_names(&backup_dir_for(&run2));
    {
        let ctx = Context::default();
        let app = RecoveryApp::new(
            &eframe::CreationContext::_new_kittest(ctx.clone()),
            run2.clone(),
        )
        .unwrap();
        assert_eq!(app.phase(), RecoveryPhase::Prompt);
        // No confirmation occurred: dropping must leave the corrupt DB and backups alone.
    }
    assert_eq!(fs::read(&run2.db_path).unwrap(), corrupt2);
    assert_eq!(sorted_names(&backup_dir_for(&run2)), names2);
}

// ---------------------------------------------------------------------------
// 6. Prompt → explicit confirm: preserve corrupt original, restore, start
// ---------------------------------------------------------------------------

#[test]
fn confirmed_startup_recovery_preserves_the_corrupt_original_restores_and_starts_the_app() {
    let dir = tempdir();
    let run = run_in(&dir);
    let (receipt, corrupt) = migrated_backup_then_corrupted(&run);
    let backup_dir = backup_dir_for(&run);
    let backup_bytes = fs::read(receipt.backup_path(&backup_dir).unwrap()).unwrap();
    assert_ne!(corrupt, backup_bytes);
    let corrupt_sha = sha256_bytes(&corrupt);

    let mut ui = RecoveryUi::from_run(run.clone());
    assert_eq!(ui.app.phase(), RecoveryPhase::Prompt);
    assert_eq!(
        ui.app.pending_candidate().unwrap().receipt,
        receipt,
        "prompt must offer the verified migration backup"
    );
    // Still corrupt just before the click.
    assert_eq!(fs::read(&run.db_path).unwrap(), corrupt);

    ui.left_exact("使用此备份恢复并启动");
    assert_eq!(
        ui.app.phase(),
        RecoveryPhase::Running,
        "after explicit confirmation the real TermPierApp must be running (failure: {:?})",
        ui.app.last_failure()
    );
    assert!(ui.app.pending_candidate().is_none());
    assert!(
        ui.has("SSH 服务器"),
        "normal TermPier UI should be rendered after recovery"
    );
    assert!(
        !ui.has("使用此备份恢复并启动"),
        "recovery buttons must be gone"
    );
    assert!(
        ui.has("已从备份恢复本地配置"),
        "a real success notice should be shown after recovery"
    );

    // 1) The corrupt original was preserved byte-for-byte before replacement.
    let corrupt_copies: Vec<PathBuf> = sorted_names(&backup_dir)
        .into_iter()
        .filter(|name| name.starts_with("corrupt-target-") && name.ends_with(".sqlite3"))
        .map(|name| backup_dir.join(name))
        .collect();
    assert_eq!(
        corrupt_copies.len(),
        1,
        "exactly one preserved corrupt-original copy expected, got {corrupt_copies:?}"
    );
    let preserved = &corrupt_copies[0];
    assert_eq!(fs::read(preserved).unwrap(), corrupt);
    assert_eq!(sha256_bytes(&fs::read(preserved).unwrap()), corrupt_sha);

    // 2) The database now opens, is fully migrated to the current schema, and kept old data.
    let reopened = Store::open(&run.db_path, Profile::Normal).unwrap();
    assert_eq!(reopened.schema_version().unwrap(), SCHEMA_VERSION);
    assert_eq!(read_only_user_version(&run.db_path), SCHEMA_VERSION);
    let config = reopened.load_config().unwrap();
    assert!(
        config
            .ssh_hosts
            .iter()
            .any(|host| host.id == "startup-recovery-host"),
        "the restored migration backup must keep the pre-migration server data"
    );
    drop(reopened);

    // 3) The original verified backup is still intact; re-opening a v3 backup
    //    legitimately created another migration backup before moving to v4.
    verify_backup(&backup_dir, &receipt).unwrap();
    assert!(receipt_files(&backup_dir).len() >= 2);

    // 4) A subsequent startup is healthy and no longer shows any recovery prompt.
    let ctx = Context::default();
    let restarted = RecoveryApp::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
        run.clone(),
    )
    .unwrap();
    assert_eq!(restarted.phase(), RecoveryPhase::Running);
    assert!(restarted.pending_candidate().is_none());

    eprintln!(
        "M1_STARTUP_RECOVERY_CONFIRM_OK preserved_corrupt_sha={} restored_from={} schema_after=v{} normal_ui=true",
        corrupt_sha,
        receipt.backup_file_name,
        SCHEMA_VERSION
    );
}

// ---------------------------------------------------------------------------
// 7. Higher schema / lock conflicts are not corruption, even with a valid backup
// ---------------------------------------------------------------------------

#[test]
fn higher_schema_and_locked_databases_keep_the_original_startup_error() {
    // Higher schema: a valid backup exists, but SchemaTooNew must never prompt.
    let dir = tempdir();
    let run = run_in(&dir);
    {
        let store = Store::open(&run.db_path, Profile::Normal).unwrap();
        assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
    }
    let backup_dir = backup_dir_for(&run);
    let receipt = backup_sqlite_file(&run.db_path, &backup_dir).unwrap();
    verify_backup(&backup_dir, &receipt).unwrap();
    {
        let connection = Connection::open(&run.db_path).unwrap();
        connection
            .pragma_update(None, "user_version", 99_i64)
            .unwrap();
    }
    let future_bytes = fs::read(&run.db_path).unwrap();
    let backup_names = sorted_names(&backup_dir);
    let ctx = Context::default();
    let cc = eframe::CreationContext::_new_kittest(ctx);
    let error = RecoveryApp::new(&cc, run.clone())
        .err()
        .expect("SchemaTooNew must fail startup, never show write-creating recovery");
    let store_error = boxed_store_error(error);
    assert!(
        matches!(store_error, StoreError::SchemaTooNew(99)),
        "unexpected: {store_error}"
    );
    assert!(!is_corruption_error(&store_error));
    assert_eq!(fs::read(&run.db_path).unwrap(), future_bytes);
    assert_eq!(sorted_names(&backup_dir), backup_names);
    verify_backup(&backup_dir, &receipt).unwrap();

    // Lock conflict: a real exclusive SQLite lock must not be treated as corruption.
    let dir2 = tempdir();
    let run2 = run_in(&dir2);
    {
        let store = Store::open(&run2.db_path, Profile::Normal).unwrap();
        assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
    }
    let backup_dir2 = backup_dir_for(&run2);
    let receipt2 = backup_sqlite_file(&run2.db_path, &backup_dir2).unwrap();
    let db_before = fs::read(&run2.db_path).unwrap();
    let names_before = sorted_names(&backup_dir2);
    let holder = Connection::open(&run2.db_path).unwrap();
    holder.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let ctx2 = Context::default();
    let cc2 = eframe::CreationContext::_new_kittest(ctx2);
    let error = RecoveryApp::new(&cc2, run2.clone())
        .err()
        .expect("a locked database must fail startup, not prompt for restore");
    holder.execute_batch("ROLLBACK").unwrap();
    drop(holder);
    let store_error = boxed_store_error(error);
    assert!(
        matches!(store_error, StoreError::Sqlite(_)),
        "unexpected: {store_error}"
    );
    assert!(
        !is_corruption_error(&store_error),
        "lock conflicts must never be classified as corruption: {store_error}"
    );
    assert_eq!(fs::read(&run2.db_path).unwrap(), db_before);
    assert_eq!(sorted_names(&backup_dir2), names_before);
    verify_backup(&backup_dir2, &receipt2).unwrap();
    // After releasing the lock the database is still valid and unchanged.
    let reopened = Store::open(&run2.db_path, Profile::Normal).unwrap();
    assert_eq!(reopened.schema_version().unwrap(), SCHEMA_VERSION);
}
