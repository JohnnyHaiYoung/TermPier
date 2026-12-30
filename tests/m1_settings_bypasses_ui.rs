//! M1 T12/T15/T16 return-remediation: real settings switches outside the
//! settings modal must go through the same SettingsDraft save pipeline.
//! They create a single-change draft, commit it immediately, and only succeed
//! when validation, persistence, runtime apply and the saved event complete.

mod b02_support;

use b02_support::{ServerConfig, TestSshServer};
use eframe::App;
use egui::{pos2, vec2, Context, Event, Key, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use rusqlite::Connection;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use termpier::app::widgets::{recorded_rect, recorded_rects, ui_rects};
use termpier::app::{default_application_shortcuts, TermPierApp};
use termpier::cli::{CliOptions, RunConfig};
use termpier::m1::errors::ErrorCategory;
use termpier::m1::settings::ShortcutsSettings;
use termpier::model::Settings;
use termpier::shortcuts::Platform;
use termpier::store::Store;

const CORRUPT_SHORTCUT_JSON: &str = "{ this is not valid shortcuts json";

struct Ui {
    ctx: Context,
    app: TermPierApp,
    frame: eframe::Frame,
    w: f32,
    h: f32,
    t: f64,
    labels: Vec<(String, Pos2)>,
}

impl Ui {
    fn new(run: RunConfig) -> Self {
        let ctx = Context::default();
        let app =
            TermPierApp::new(&eframe::CreationContext::_new_kittest(ctx.clone()), run).unwrap();
        let mut ui = Self {
            ctx,
            app,
            frame: eframe::Frame::_new_kittest(),
            w: 1440.0,
            h: 900.0,
            t: 1.0,
            labels: vec![],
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
        self.labels.clear();
        for cs in out.shapes {
            if let egui::Shape::Text(t) = cs.shape {
                if t.visual_bounding_rect().intersects(cs.clip_rect) {
                    self.labels.push((
                        t.galley.text().to_owned(),
                        t.visual_bounding_rect().center(),
                    ));
                }
            }
        }
    }

    fn tick(&mut self, events: Vec<Event>) {
        self.step(events, Mods::default());
    }

    fn settle(&mut self) {
        for _ in 0..10 {
            self.tick(vec![]);
        }
    }

    fn find_exact(&self, name: &str) -> Pos2 {
        self.labels
            .iter()
            .rev()
            .find(|(text, _)| text == name)
            .unwrap_or_else(|| {
                panic!(
                    "missing exact label {name}; visible tail: {:?}",
                    self.labels.iter().rev().take(40).collect::<Vec<_>>()
                )
            })
            .1
    }

    fn has(&self, text: &str) -> bool {
        self.labels.iter().any(|(label, _)| label.contains(text))
    }

    fn visible(&self, text: &str) -> bool {
        self.labels.iter().any(|(label, _)| label == text)
    }

    fn click(&mut self, pos: Pos2, button: Btn) {
        self.tick(vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            self.tick(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers: Mods::default(),
                },
            ]);
        }
        self.settle();
    }

    fn left_exact(&mut self, name: &str) {
        let pos = self.find_exact(name);
        self.click(pos, Btn::Primary);
    }

    /// H5 icon/setting controls are located by their real recorded widget rect.
    fn rect(&self, key: &str) -> Rect {
        recorded_rect(&self.ctx, key).unwrap_or_else(|| {
            let mut keys: Vec<String> = ui_rects(&self.ctx)
                .into_iter()
                .map(|entry| entry.key)
                .collect();
            keys.sort();
            keys.dedup();
            panic!("missing recorded rect {key}; recorded keys: {keys:?}")
        })
    }

    fn click_recorded(&mut self, key: &str) {
        let pos = self.rect(key).center();
        self.click(pos, Btn::Primary);
    }

    /// Modal footers render after the background; the last record preserves
    /// the old reverse text-find foreground click semantics.
    fn click_recorded_last(&mut self, key: &str) {
        let pos = recorded_rects(&self.ctx, key)
            .last()
            .unwrap_or_else(|| panic!("missing recorded rect {key}"))
            .center();
        self.click(pos, Btn::Primary);
    }

    fn open_settings(&mut self) {
        self.click_recorded("设置");
        assert!(
            self.app.settings_draft().is_some(),
            "top-bar settings gear must open the settings modal"
        );
    }

    fn right(&mut self, pos: Pos2) {
        self.click(pos, Btn::Secondary);
    }

    fn text(&mut self, text: &str) {
        self.tick(vec![Event::Text(text.into())]);
        self.settle();
    }

    fn key(&mut self, key: Key, modifiers: Mods) {
        for pressed in [true, false] {
            self.step(
                vec![Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed,
                    repeat: false,
                    modifiers,
                }],
                modifiers,
            );
        }
        self.settle();
    }

    fn replace_text(&mut self, text: &str) {
        self.key(Key::A, ctrl_command());
        self.text(text);
    }

    fn pump(&mut self, seconds: u64, mut predicate: impl FnMut(&Ui) -> bool) {
        let started = Instant::now();
        loop {
            self.tick(vec![]);
            if predicate(self) {
                return;
            }
            if started.elapsed() > Duration::from_secs(seconds) {
                panic!(
                    "UI did not reach expected state in {seconds}s; visible tail: {:?}",
                    self.labels.iter().rev().take(30).collect::<Vec<_>>()
                );
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }
}

fn ctrl_command() -> Mods {
    Mods {
        ctrl: true,
        command: true,
        ..Mods::default()
    }
}

fn normal_run(dir: &TempDir) -> RunConfig {
    RunConfig::from_options(&CliOptions {
        demo: false,
        data_dir: Some(dir.path().into()),
        ..Default::default()
    })
}

fn demo_run(dir: &TempDir) -> RunConfig {
    RunConfig::from_options(&CliOptions {
        demo: true,
        data_dir: Some(dir.path().into()),
        ..Default::default()
    })
}

fn stored_settings(run: &RunConfig) -> Settings {
    Store::open(&run.db_path, run.profile)
        .unwrap()
        .load_settings()
        .unwrap()
}

fn stored_shortcuts(run: &RunConfig) -> Option<ShortcutsSettings> {
    Store::open(&run.db_path, run.profile)
        .unwrap()
        .load_shortcut_settings()
        .unwrap()
}

fn replace_shortcut(shortcuts: &mut ShortcutsSettings, action_id: &str, keys: &str) {
    let binding = shortcuts
        .bindings
        .iter_mut()
        .find(|binding| binding.action_id == action_id)
        .unwrap_or_else(|| panic!("missing default shortcut binding {action_id}"));
    binding.keys = keys.to_string();
}

fn add_local_host(u: &mut Ui, server: &TestSshServer, name: &str) {
    u.click_recorded("新建 SSH 连接");
    u.text(name);
    u.left_exact("例如：192.0.2.10 或 api.internal");
    u.text("127.0.0.1");
    let port_pos = u.find_exact("22");
    u.click(port_pos, Btn::Primary);
    u.replace_text(&server.port.to_string());
    u.left_exact("例如：dev");
    u.text("dev");
    u.click_recorded("保存主机");
    u.pump(5, |ui| ui.visible("连接"));
}

fn open_sftp_browser(u: &mut Ui) {
    u.pump(6, |ui| ui.visible("打开 SFTP 浏览"));
    u.click_recorded("打开 SFTP 浏览");
}

fn login_host(u: &mut Ui, server: &TestSshServer, secret: &str) {
    let shells_before = server.snapshot().shell_requests;
    u.click_recorded("连接");
    u.pump(6, |ui| ui.has("SSH 登录"));
    u.pump(6, |ui| ui.visible("输入 SSH 口令"));
    u.left_exact("输入 SSH 口令");
    u.text(secret);
    u.click_recorded_last("连接");
    u.pump(8, |ui| {
        ui.visible("首次连接：确认主机密钥") || server.snapshot().shell_requests > shells_before
    });
    if u.visible("首次连接：确认主机密钥") {
        u.left_exact("接受并继续");
    }
    u.pump(8, |_ui| server.snapshot().shell_requests > shells_before);
    u.pump(10, |ui| ui.visible("终端 1") || ui.visible("终端 2"));
}

#[test]
fn demo_file_hidden_toggle_uses_unified_draft_save_and_persists() {
    let dir = tempfile::tempdir().unwrap();
    let run = demo_run(&dir);
    let mut u = Ui::new(run.clone());
    assert_eq!(u.app.effective_settings(), &Settings::default());
    assert!(u.app.settings_draft().is_none());
    assert!(u.app.last_settings_saved().is_none());
    assert!(!u.has(".gitignore"));

    u.left_exact("显示隐藏文件");
    assert!(u.app.effective_settings().show_hidden_files);
    assert_eq!(stored_settings(&run), *u.app.effective_settings());
    let event = u
        .app
        .last_settings_saved()
        .expect("outside switch must emit the pipeline saved event")
        .clone();
    assert_eq!(event.revision, 1);
    assert_eq!(event.snapshot, u.app.effective_settings_snapshot());
    assert!(event.snapshot.ssh.show_hidden_files);
    assert_eq!(
        stored_shortcuts(&run),
        Some(event.snapshot.shortcuts.clone())
    );
    assert!(u.app.settings_draft().is_none());
    assert!(u.app.last_settings_error().is_none());
    assert!(u.has("已显示隐藏文件（点文件）"));
    assert!(u.has(".gitignore"));

    u.left_exact("隐藏点文件");
    assert!(!u.app.effective_settings().show_hidden_files);
    assert_eq!(stored_settings(&run), Settings::default());
    let event = u
        .app
        .last_settings_saved()
        .expect("second single-change draft also saves")
        .clone();
    assert_eq!(event.snapshot, u.app.effective_settings_snapshot());
    assert!(!event.snapshot.ssh.show_hidden_files);
    assert_eq!(
        stored_shortcuts(&run),
        Some(event.snapshot.shortcuts.clone())
    );
    assert!(u.has("已隐藏点文件"));
    assert!(!u.has(".gitignore"));
}

#[test]
fn recent_first_checkbox_uses_unified_draft_save_and_persists() {
    let dir = tempfile::tempdir().unwrap();
    let run = normal_run(&dir);
    let mut u = Ui::new(run.clone());
    assert!(!u.app.effective_settings().hosts_recent_first);
    assert!(u.app.last_settings_saved().is_none());

    // H5 removed the old toolbar checkbox; hosts_recent_first is now a real
    // setting-row switch under SSH 与文件. Its edit stays draft-only until Save.
    u.open_settings();
    u.click_recorded("gate.settings.nav.ssh_files");
    assert!(u.visible("最近优先"));
    u.click_recorded("最近优先");
    assert!(
        u.app
            .settings_draft()
            .unwrap()
            .draft()
            .ssh
            .hosts_recent_first
    );
    assert!(u.app.settings_draft().unwrap().dirty());
    assert!(!u.app.effective_settings().hosts_recent_first);
    assert!(!stored_settings(&run).hosts_recent_first);
    assert!(u.app.last_settings_saved().is_none());
    assert!(u.visible("有未保存更改"));

    u.click_recorded("保存");
    assert!(u.app.effective_settings().hosts_recent_first);
    assert!(stored_settings(&run).hosts_recent_first);
    let event = u
        .app
        .last_settings_saved()
        .expect("recent-first settings save must emit saved event")
        .clone();
    assert_eq!(event.revision, 1);
    assert_eq!(event.snapshot, u.app.effective_settings_snapshot());
    assert!(event.snapshot.ssh.hosts_recent_first);
    assert_eq!(
        stored_shortcuts(&run),
        Some(event.snapshot.shortcuts.clone())
    );
    assert!(u.app.settings_draft().is_none());
    assert!(u.app.last_settings_error().is_none());
    assert!(u.has("设置已保存并应用"));

    u.open_settings();
    u.click_recorded("gate.settings.nav.ssh_files");
    u.click_recorded("最近优先");
    assert!(
        !u.app
            .settings_draft()
            .unwrap()
            .draft()
            .ssh
            .hosts_recent_first
    );
    assert!(u.app.settings_draft().unwrap().dirty());
    assert!(u.app.effective_settings().hosts_recent_first);
    assert!(stored_settings(&run).hosts_recent_first);

    u.click_recorded("保存");
    assert!(!u.app.effective_settings().hosts_recent_first);
    assert!(!stored_settings(&run).hosts_recent_first);
    let event = u
        .app
        .last_settings_saved()
        .expect("second recent-first settings save must emit saved event")
        .clone();
    assert_eq!(event.snapshot, u.app.effective_settings_snapshot());
    assert!(!event.snapshot.ssh.hosts_recent_first);
    assert!(u.has("设置已保存并应用"));
}

#[test]
fn file_menu_hidden_toggle_uses_unified_draft_save_and_persists() {
    let dir = tempfile::tempdir().unwrap();
    let run = demo_run(&dir);
    let seeded = Settings {
        show_hidden_files: true,
        ..Settings::default()
    };
    let mut store = Store::open(&run.db_path, run.profile).unwrap();
    store.save_settings(&seeded).unwrap();
    drop(store);
    let mut u = Ui::new(run.clone());
    assert!(u.app.effective_settings().show_hidden_files);
    assert!(u.has(".gitignore"));

    // The FileBlank menu uses a distinct label when hidden files are visible;
    // selecting it goes through perform_action(MenuAction::ToggleHiddenFiles).
    u.right(pos2(80.0, 750.0));
    assert!(u.has("不显示隐藏文件"), "file blank menu must be open");
    u.left_exact("不显示隐藏文件");

    assert!(!u.app.effective_settings().show_hidden_files);
    assert!(!stored_settings(&run).show_hidden_files);
    let event = u
        .app
        .last_settings_saved()
        .expect("menu toggle must emit the unified saved event")
        .clone();
    assert_eq!(event.revision, 1);
    assert_eq!(event.snapshot, u.app.effective_settings_snapshot());
    assert!(!event.snapshot.ssh.show_hidden_files);
    assert_eq!(
        stored_shortcuts(&run),
        Some(event.snapshot.shortcuts.clone())
    );
    assert!(u.app.settings_draft().is_none());
    assert!(u.app.last_settings_error().is_none());
    assert!(u.has("已隐藏点文件"));
    u.settle();
    assert!(!u.has(".gitignore"));
}

#[test]
fn outside_toggle_persistence_failure_rolls_back_and_shows_error_then_retry_succeeds() {
    let dir = tempfile::tempdir().unwrap();
    let run = demo_run(&dir);
    let mut u = Ui::new(run.clone());
    let baseline = u.app.effective_settings().clone();
    assert!(!baseline.show_hidden_files);
    assert!(!u.has(".gitignore"));

    // Hold a real SQLite write lock: the unified persist transaction fails
    // after its busy timeout, before runtime application.
    let lock = Connection::open(&run.db_path).unwrap();
    lock.execute_batch("BEGIN EXCLUSIVE;").unwrap();
    u.left_exact("显示隐藏文件");
    assert_eq!(
        u.app.effective_settings(),
        &baseline,
        "failed toggle must not apply"
    );
    assert!(u.app.settings_draft().is_none());
    assert!(
        u.app.last_settings_saved().is_none(),
        "no false success event"
    );
    assert!(u.visible("显示隐藏文件"));
    assert!(!u.visible("隐藏点文件"));
    assert!(!u.has(".gitignore"));
    let error = u
        .app
        .last_settings_error()
        .expect("failed toggle must classify and retain the error");
    assert_eq!(error.category(), ErrorCategory::TargetConflict);
    assert_eq!(
        u.app.last_notice_error().map(|error| error.category()),
        Some(ErrorCategory::TargetConflict),
        "visible warning toast must carry the same classified error"
    );
    assert!(
        u.has("本次操作未写入"),
        "persistence error toast must be visible"
    );
    assert!(!u.has("设置已保存并应用"));
    assert!(!u.has("已显示隐藏文件"));
    lock.execute_batch("ROLLBACK;").unwrap();
    drop(lock);
    assert_eq!(stored_settings(&run), baseline);
    assert_eq!(
        stored_shortcuts(&run),
        None,
        "failed transaction persists neither key"
    );

    // Releasing the lock lets the same control retry through a fresh draft.
    u.left_exact("显示隐藏文件");
    assert!(u.app.effective_settings().show_hidden_files);
    assert!(stored_settings(&run).show_hidden_files);
    let event = u
        .app
        .last_settings_saved()
        .expect("retry after persistence failure must save")
        .clone();
    assert_eq!(event.snapshot, u.app.effective_settings_snapshot());
    assert!(event.snapshot.ssh.show_hidden_files);
    assert_eq!(
        stored_shortcuts(&run),
        Some(event.snapshot.shortcuts.clone())
    );
    assert!(u.app.last_settings_error().is_none());
    assert!(u.app.last_notice_error().is_none());
    assert!(u.has("已显示隐藏文件（点文件）"));
    assert!(u.has(".gitignore"));
}

#[test]
fn outside_toggle_validates_effective_shortcut_snapshot_before_persisting_anything() {
    let dir = tempfile::tempdir().unwrap();
    let run = demo_run(&dir);
    let base = Settings::default();
    let mut invalid_shortcuts = default_application_shortcuts(Platform::current());
    // Structurally parseable binding that violates the real action registry's
    // platform shortcut rule; startup loads it as effective state.
    replace_shortcut(&mut invalid_shortcuts, "settings.open", "Q");
    let mut store = Store::open(&run.db_path, run.profile).unwrap();
    store
        .save_settings_with_shortcuts(&base, &invalid_shortcuts)
        .unwrap();
    drop(store);
    let mut u = Ui::new(run.clone());
    assert_eq!(u.app.effective_shortcut_settings(), &invalid_shortcuts);
    assert!(!u.app.effective_settings().show_hidden_files);
    assert!(!u.has(".gitignore"));

    u.left_exact("显示隐藏文件");
    assert!(!u.app.effective_settings().show_hidden_files);
    assert!(u.app.settings_draft().is_none());
    assert!(u.app.last_settings_saved().is_none());
    assert!(u.visible("显示隐藏文件"));
    assert!(!u.has(".gitignore"));
    let error = u
        .app
        .last_settings_error()
        .expect("registry validation failure must be classified");
    assert_eq!(error.category(), ErrorCategory::ConfigError);
    let detail = error.technical_detail().to_string();
    assert!(
        detail.contains("不符合当前平台规则"),
        "expected real registry validation detail, got {detail}"
    );
    assert_eq!(
        u.app.last_notice_error().map(|error| error.category()),
        Some(ErrorCategory::ConfigError)
    );
    assert!(u.has("配置无效或不完整"));
    assert!(!u.has("设置已保存并应用"));
    assert_eq!(
        stored_settings(&run),
        base,
        "validation must precede persistence"
    );
    assert_eq!(
        stored_shortcuts(&run),
        Some(invalid_shortcuts),
        "invalid saved shortcuts must not be overwritten by the rejected toggle"
    );
}

#[test]
fn single_setting_change_runtime_failure_compensates_and_never_emits_saved_event() {
    let dir = tempfile::tempdir().unwrap();
    let run = normal_run(&dir);
    let mut u = Ui::new(run.clone());
    let baseline = u.app.effective_settings().clone();
    let baseline_shortcuts = u.app.effective_shortcut_settings().clone();
    let baseline_snapshot = u.app.effective_settings_snapshot();
    assert!(u.app.last_settings_saved().is_none());
    let ctx = u.ctx.clone();

    // Use the exactly shared single-change entry point with a valid snapshot
    // value the current runtime cannot represent. This forces persistence to
    // succeed first and runtime application to fail, exercising both hooks.
    let succeeded = u.app.apply_single_setting_change(&ctx, |draft| {
        draft.appearance.ui_scale_percent = 110;
    });
    assert!(!succeeded, "runtime rejection must not report success");
    assert_eq!(u.app.effective_settings(), &baseline);
    assert_eq!(u.app.effective_shortcut_settings(), &baseline_shortcuts);
    assert_eq!(u.app.effective_settings_snapshot(), baseline_snapshot);
    assert_eq!(stored_settings(&run), baseline);
    assert_eq!(
        stored_shortcuts(&run),
        Some(baseline_shortcuts),
        "rollback restores the previous effective shortcut snapshot"
    );
    assert!(
        u.app.last_settings_saved().is_none(),
        "no saved event before compensation"
    );
    assert!(u.app.settings_draft().is_none());
    let error = u
        .app
        .last_settings_error()
        .expect("runtime failure must be classified");
    assert_eq!(error.category(), ErrorCategory::UnsupportedCapability);
    let detail = error.technical_detail().to_string();
    assert!(detail.contains("当前运行时只接入"), "detail: {detail}");
    assert!(
        detail.contains("已回滚持久化并恢复运行时旧配置"),
        "detail: {detail}"
    );
    assert_eq!(
        u.app.last_notice_error().map(|error| error.category()),
        Some(ErrorCategory::UnsupportedCapability)
    );
    let summary = u.app.last_settings_error().unwrap().summary().to_string();
    u.settle();
    assert!(u.has(&summary), "classified runtime error must be visible");
    assert!(!u.has("设置已保存并应用"));
}

#[test]
fn corrupt_shortcut_json_falls_back_to_defaults_with_visible_warning_and_no_false_success() {
    let dir = tempfile::tempdir().unwrap();
    let run = normal_run(&dir);
    {
        let _store = Store::open(&run.db_path, run.profile).unwrap();
    }
    let raw = Connection::open(&run.db_path).unwrap();
    raw.execute(
        "INSERT INTO settings (key, value) VALUES ('app_shortcuts', ?1) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        rusqlite::params![CORRUPT_SHORTCUT_JSON],
    )
    .unwrap();
    drop(raw);

    let mut u = Ui::new(run.clone());
    let defaults = default_application_shortcuts(Platform::current());
    assert_eq!(u.app.effective_shortcut_settings(), &defaults);
    assert!(
        u.app.last_settings_saved().is_none(),
        "fallback is not a saved event"
    );
    assert_eq!(
        u.app.last_notice_error().map(|error| error.category()),
        Some(ErrorCategory::ConfigError),
        "fallback warning must be tied to the real store read error"
    );
    assert!(u.has("无法读取已保存的快捷键设置"));
    assert!(u.has("回退为默认快捷键"));
    assert!(u.has("原记录未覆盖"));
    assert!(!u.has("设置已保存并应用"));
    assert!(!u.has("没有需要保存的更改"));

    // The corrupt persisted row is not silently overwritten by startup.
    let raw = Connection::open(&run.db_path).unwrap();
    let still_raw: String = raw
        .query_row(
            "SELECT value FROM settings WHERE key = 'app_shortcuts'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(still_raw, CORRUPT_SHORTCUT_JSON);
    assert!(Store::open(&run.db_path, run.profile)
        .unwrap()
        .load_shortcut_settings()
        .is_err());

    // The safe defaults still drive the real route: Ctrl+, opens settings.
    u.key(Key::Comma, ctrl_command());
    assert!(u.visible("恢复默认设置…"));
}

#[test]
fn real_sftp_hidden_toggle_uses_unified_draft_save_and_persists() {
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");
    let dir = tempfile::tempdir().unwrap();
    let run = normal_run(&dir);
    let server = TestSshServer::start(ServerConfig::default());
    let mut u = Ui::new(run.clone());
    add_local_host(&mut u, &server, "m1-bypass-sftp");
    login_host(&mut u, &server, "test-secret");
    open_sftp_browser(&mut u);
    u.pump(8, |ui| ui.has("/home/dev") && ui.has("readme.txt"));
    assert!(!u.app.effective_settings().show_hidden_files);
    assert!(u.app.last_settings_saved().is_none());
    assert!(!u.has(".hidden"));

    u.click_recorded("显示隐藏文件");
    u.pump(3, |ui| ui.has(".hidden"));
    assert!(u.app.effective_settings().show_hidden_files);
    assert!(stored_settings(&run).show_hidden_files);
    let event = u
        .app
        .last_settings_saved()
        .expect("real SFTP switch must emit unified saved event")
        .clone();
    assert_eq!(event.revision, 1);
    assert_eq!(event.snapshot, u.app.effective_settings_snapshot());
    assert!(event.snapshot.ssh.show_hidden_files);
    assert_eq!(
        stored_shortcuts(&run),
        Some(event.snapshot.shortcuts.clone())
    );
    assert!(u.app.settings_draft().is_none());
    assert!(u.app.last_settings_error().is_none());
    assert!(u.has("已显示隐藏文件（点文件）"));
    assert!(u.has(".hidden"));

    u.click_recorded("隐藏点文件");
    u.pump(3, |ui| !ui.has(".hidden"));
    assert!(!u.app.effective_settings().show_hidden_files);
    assert!(!stored_settings(&run).show_hidden_files);
    let event = u
        .app
        .last_settings_saved()
        .expect("real SFTP hide toggle must emit saved event")
        .clone();
    assert_eq!(event.snapshot, u.app.effective_settings_snapshot());
    assert!(!event.snapshot.ssh.show_hidden_files);
    assert!(u.has("已隐藏点文件"));

    match previous {
        Some(value) => std::env::set_var("TERMPIER_DISABLE_KEYRING", value),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}
