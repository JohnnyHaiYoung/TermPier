//! M1-06 focused integration tests for the real settings window.
//!
//! Every UI session uses an isolated temporary data directory. Editing is
//! checked against both the effective `Settings` in TermPierApp and the value
//! actually durably stored by `Store`: only the explicit 保存 action may move
//! either one. Failure paths keep the complete draft open and visible.

use eframe::App;
use egui::{vec2, Context, Event, Key, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use tempfile::TempDir;
use termpier::app::{default_application_shortcuts, TermPierApp};
use termpier::cli::{CliOptions, RunConfig};
use termpier::m1::settings::{
    SettingsSaveFailure, SettingsSection, SettingsSnapshot, SettingsValidationStage,
};
use termpier::model::{LayoutPrefs, Settings, ThemeSetting};
use termpier::shortcuts::Platform;
use termpier::store::Store;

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
}

fn normal_run(dir: &TempDir) -> RunConfig {
    RunConfig::from_options(&CliOptions {
        demo: false,
        data_dir: Some(dir.path().into()),
        ..Default::default()
    })
}

fn seed(run: &RunConfig, settings: &Settings) {
    let mut store = Store::open(&run.db_path, run.profile).unwrap();
    store.save_settings(settings).unwrap();
}

fn stored(run: &RunConfig) -> Settings {
    Store::open(&run.db_path, run.profile)
        .unwrap()
        .load_settings()
        .unwrap()
}

fn baseline_settings() -> Settings {
    Settings {
        theme: ThemeSetting::Light,
        terminal_font_size: 16,
        show_hidden_files: true,
        ssh_keepalive_secs: 45,
        hosts_recent_first: true,
    }
}

fn snapshot(settings: &Settings) -> SettingsSnapshot {
    let mut snapshot = SettingsSnapshot::from_settings(settings);
    // Effective settings now include the persisted shortcut bindings; a clean
    // draft starts from the same registry defaults as a fresh profile.
    snapshot.shortcuts = default_application_shortcuts(Platform::current());
    snapshot
}

fn assert_open_draft_is_clean(app: &mut TermPierApp, effective: &Settings) {
    let effective_snapshot = snapshot(effective);
    let draft = app
        .settings_draft()
        .expect("settings window should have a draft session");
    assert_eq!(draft.baseline(), &effective_snapshot);
    assert_eq!(draft.draft(), &effective_snapshot);
    assert!(!draft.dirty(), "fresh draft must start clean");
    assert!(draft.errors().is_empty());
    assert!(draft.last_failure().is_none());
    assert_eq!(draft.draft().appearance.theme, effective.theme);
    assert_eq!(
        draft.draft().terminal.font_size,
        effective.terminal_font_size
    );
    assert_eq!(
        draft.draft().ssh.show_hidden_files,
        effective.show_hidden_files
    );
    assert_eq!(
        draft.draft().connection.keepalive_secs,
        effective.ssh_keepalive_secs
    );
    assert_eq!(
        draft.draft().ssh.hosts_recent_first,
        effective.hosts_recent_first
    );
}

#[test]
fn settings_window_edits_draft_then_only_save_persists_and_applies() {
    let dir = tempfile::tempdir().unwrap();
    let run = normal_run(&dir);
    let base = baseline_settings();
    seed(&run, &base);
    let base_snapshot = snapshot(&base);
    let mut u = Ui::new(run.clone());

    assert_eq!(u.app.effective_settings(), &base);
    assert!(u.app.settings_draft().is_none());
    assert!(u.app.last_settings_saved().is_none());

    u.left_exact("设置");
    assert!(u.visible("恢复默认设置…"));
    assert!(!u.has("更改即时生效"));
    for category in ["外观", "终端", "布局与窗口", "SSH 与文件", "快捷键"] {
        assert!(u.visible(category), "missing H5 category {category}");
    }
    for unavailable in ["配色与高亮", "连接", "本地终端", "安全", "数据", "关于"] {
        assert!(
            !u.visible(unavailable),
            "unimplemented settings category must not be shown: {unavailable}"
        );
    }
    assert!(u.visible("保存"));
    assert!(u.visible("取消"));
    assert!(u.visible("关闭"));
    assert_eq!(
        u.labels
            .iter()
            .filter(|(label, _)| label == "更改将在保存后生效")
            .count(),
        1,
        "footer keeps only one short save hint"
    );
    assert!(!u.has("跟随系统会响应"));
    assert!(!u.has("保存至当前配置目录"));
    assert!(!u.has("界面字体"));
    // Only the active category is on screen: other category controls must not
    // leak into the Appearance page.
    assert!(u.visible("深色"));
    assert!(u.visible("浅色"));
    assert!(u.visible("跟随系统"));
    assert!(!u.visible("16 pt"));
    assert!(!u.visible("显示隐藏文件（点文件）"));
    assert!(!u.visible("恢复默认布局"));
    assert_open_draft_is_clean(&mut u.app, &base);

    // Every edit below must remain draft-only: neither effective settings nor
    // the persisted row may move before the explicit 保存 click.
    u.left_exact("深色");
    assert_eq!(u.app.effective_settings(), &base);
    assert_eq!(stored(&run), base);
    assert_eq!(
        u.app.settings_draft().unwrap().draft().appearance.theme,
        ThemeSetting::Dark
    );

    // Category switches keep editing the same shared draft.
    u.left_exact("终端");
    assert!(u.visible("16 pt"));
    assert!(!u.visible("深色"));
    assert!(!u.has("上方预览跟随"));
    u.left_exact("＋");
    assert_eq!(u.app.effective_settings(), &base);
    assert_eq!(stored(&run), base);
    assert_eq!(
        u.app.settings_draft().unwrap().draft().terminal.font_size,
        17
    );

    u.left_exact("SSH 与文件");
    assert!(u.has("45 秒"));
    u.left_exact("显示隐藏文件（点文件）");
    assert_eq!(u.app.effective_settings(), &base);
    assert_eq!(stored(&run), base);
    assert!(
        !u.app
            .settings_draft()
            .unwrap()
            .draft()
            .ssh
            .show_hidden_files
    );

    // DragValue is a real edit control: click it to enter the numeric field,
    // replace the selected value, and commit with Enter.
    u.left_exact("45 秒");
    u.text("90");
    u.key(Key::Enter, Mods::default());
    assert!(u.has("90 秒"));
    {
        let draft = u.app.settings_draft().unwrap();
        assert_eq!(draft.draft().appearance.theme, ThemeSetting::Dark);
        assert_eq!(draft.draft().terminal.font_size, 17);
        assert!(!draft.draft().ssh.show_hidden_files);
        assert_eq!(draft.draft().connection.keepalive_secs, 90);
        assert!(draft.dirty());
        assert_eq!(draft.baseline(), &base_snapshot);
    }
    assert_eq!(u.app.effective_settings(), &base);
    assert_eq!(stored(&run), base);
    assert!(u.app.last_settings_saved().is_none());

    u.left_exact("保存");
    let expected = Settings {
        theme: ThemeSetting::Dark,
        terminal_font_size: 17,
        show_hidden_files: false,
        ssh_keepalive_secs: 90,
        hosts_recent_first: true,
    };
    assert!(
        u.app.settings_draft().is_none(),
        "success closes the draft session"
    );
    assert!(!u.visible("恢复默认设置…"));
    assert_eq!(u.app.effective_settings(), &expected);
    assert_eq!(stored(&run), expected);
    let event = u
        .app
        .last_settings_saved()
        .expect("a fully successful save emits the saved event");
    assert_eq!(event.revision, 1);
    assert_eq!(event.snapshot, snapshot(&expected));
    assert!(u.has("设置已保存并应用"));

    // Reopening is seeded from the new effective configuration, not from any
    // stale local control value.
    u.left_exact("设置");
    assert_open_draft_is_clean(&mut u.app, &expected);
    let reopened = u.app.settings_draft().unwrap();
    assert_eq!(reopened.save_revision(), 0);
    assert_eq!(reopened.draft().appearance.theme, ThemeSetting::Dark);
    assert_eq!(reopened.draft().terminal.font_size, 17);
    assert_eq!(reopened.draft().connection.keepalive_secs, 90);
}

#[test]
fn cancel_escape_and_close_discard_draft_and_reopen_clean_from_effective() {
    let dir = tempfile::tempdir().unwrap();
    let run = normal_run(&dir);
    let base = baseline_settings();
    seed(&run, &base);
    let mut u = Ui::new(run.clone());

    // Cancel after editing all existing draft fields.
    u.left_exact("设置");
    u.left_exact("深色");
    u.left_exact("终端");
    u.left_exact("＋");
    u.left_exact("SSH 与文件");
    u.left_exact("显示隐藏文件（点文件）");
    u.app
        .settings_draft_mut()
        .unwrap()
        .draft_mut()
        .connection
        .keepalive_secs = 90;
    assert!(u.app.settings_draft().unwrap().dirty());
    u.left_exact("取消");
    assert!(u.app.settings_draft().is_none());
    assert!(!u.visible("恢复默认设置…"));
    assert_eq!(u.app.effective_settings(), &base);
    assert_eq!(stored(&run), base);
    assert!(u.app.last_settings_saved().is_none());
    u.left_exact("设置");
    assert_open_draft_is_clean(&mut u.app, &base);

    // Escape after a failed save must discard the retained invalid draft,
    // visible error, located errors and failure state as one unit.
    u.left_exact("深色");
    u.left_exact("终端");
    u.left_exact("＋");
    u.app
        .settings_draft_mut()
        .unwrap()
        .draft_mut()
        .terminal
        .font_size = 99;
    u.settle();
    u.left_exact("保存");
    assert!(u.app.settings_draft().is_some());
    assert!(u.app.settings_draft().unwrap().last_failure().is_some());
    assert!(u.has("保存未生效"));
    u.key(Key::Escape, Mods::default());
    assert!(u.app.settings_draft().is_none());
    assert!(!u.visible("恢复默认设置…"));
    assert!(!u.has("保存未生效"));
    assert_eq!(u.app.effective_settings(), &base);
    assert_eq!(stored(&run), base);
    assert!(u.app.last_settings_saved().is_none());

    // The Ctrl+, shortcut still opens a fresh draft from effective settings.
    u.key(
        Key::Comma,
        Mods {
            ctrl: true,
            command: true,
            ..Mods::default()
        },
    );
    assert_open_draft_is_clean(&mut u.app, &base);

    // Header close button is a dismissal, not a save.
    u.left_exact("深色");
    u.left_exact("终端");
    u.left_exact("−");
    u.left_exact("SSH 与文件");
    u.left_exact("显示隐藏文件（点文件）");
    u.left_exact("关闭");
    assert!(u.app.settings_draft().is_none());
    assert!(!u.visible("恢复默认设置…"));
    assert_eq!(u.app.effective_settings(), &base);
    assert_eq!(stored(&run), base);
    assert!(u.app.last_settings_saved().is_none());
    u.left_exact("设置");
    assert_open_draft_is_clean(&mut u.app, &base);
}

#[test]
fn validation_failure_keeps_complete_draft_visible_without_persisting_then_retry_succeeds() {
    let dir = tempfile::tempdir().unwrap();
    let run = normal_run(&dir);
    let base = baseline_settings();
    seed(&run, &base);
    let base_snapshot = snapshot(&base);
    let mut u = Ui::new(run.clone());

    u.left_exact("设置");
    u.left_exact("深色");
    u.left_exact("终端");
    u.left_exact("＋");
    u.left_exact("SSH 与文件");
    u.left_exact("显示隐藏文件（点文件）");
    u.app
        .settings_draft_mut()
        .unwrap()
        .draft_mut()
        .terminal
        .font_size = 99;
    u.settle();
    u.left_exact("保存");

    assert!(
        u.app.settings_draft().is_some(),
        "failure keeps the window open"
    );
    assert!(u.visible("恢复默认设置…"));
    assert!(u.visible("保存"));
    assert_eq!(u.app.effective_settings(), &base);
    assert_eq!(stored(&run), base);
    assert!(u.app.last_settings_saved().is_none());
    assert!(u.has("保存未生效"), "validation error must stay visible");
    assert!(u.has("terminal.font_size"), "error must locate its field");
    assert!(u.has("终端字号必须在"), "error must explain the fix");
    assert!(!u.has("设置已保存并应用"));
    {
        let draft = u.app.settings_draft().unwrap();
        assert_eq!(draft.baseline(), &base_snapshot);
        assert_eq!(draft.draft().appearance.theme, ThemeSetting::Dark);
        assert_eq!(draft.draft().terminal.font_size, 99);
        assert!(!draft.draft().ssh.show_hidden_files);
        assert!(
            draft.dirty(),
            "the complete draft, including valid edits, stays"
        );
        assert!(draft.errors().iter().any(|issue| {
            issue.stage == SettingsValidationStage::Structure
                && issue.section == SettingsSection::Terminal
                && issue.field == "terminal.font_size"
        }));
        match draft.last_failure() {
            Some(SettingsSaveFailure::Validation { stage, issues }) => {
                assert_eq!(*stage, SettingsValidationStage::Structure);
                assert!(issues
                    .iter()
                    .any(|issue| issue.field == "terminal.font_size"));
            }
            other => panic!("expected located validation failure, got {other:?}"),
        }
    }

    // Correct only the invalid field; the other unsaved edits survive the
    // failed attempt and are committed by the retry in one piece.
    u.app
        .settings_draft_mut()
        .unwrap()
        .draft_mut()
        .terminal
        .font_size = 18;
    u.settle();
    u.left_exact("保存");
    let expected = Settings {
        theme: ThemeSetting::Dark,
        terminal_font_size: 18,
        show_hidden_files: false,
        ssh_keepalive_secs: 45,
        hosts_recent_first: true,
    };
    assert!(u.app.settings_draft().is_none());
    assert_eq!(u.app.effective_settings(), &expected);
    assert_eq!(stored(&run), expected);
    let event = u
        .app
        .last_settings_saved()
        .expect("retry must emit saved event");
    assert_eq!(event.revision, 1);
    assert_eq!(event.snapshot, snapshot(&expected));
    assert!(!u.has("保存未生效"));
}

#[test]
fn runtime_apply_failure_rolls_back_persistence_and_runtime_keeps_draft_and_emits_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let run = normal_run(&dir);
    let base = baseline_settings();
    seed(&run, &base);
    let base_snapshot = snapshot(&base);
    let mut u = Ui::new(run.clone());

    u.left_exact("设置");
    u.left_exact("深色");
    u.left_exact("终端");
    u.left_exact("＋");
    // A valid snapshot value that the M1 legacy runtime cannot represent:
    // validation and persistence must pass first, then runtime application
    // must fail through the real adapter and trigger both compensations.
    u.app
        .settings_draft_mut()
        .unwrap()
        .draft_mut()
        .appearance
        .ui_scale_percent = 110;
    u.settle();
    u.left_exact("保存");

    assert!(u.app.settings_draft().is_some());
    assert!(u.visible("恢复默认设置…"));
    assert!(u.visible("保存"));
    assert_eq!(
        u.app.effective_settings(),
        &base,
        "runtime must be restored"
    );
    assert_eq!(stored(&run), base, "persisted value must be rolled back");
    assert!(
        u.app.last_settings_saved().is_none(),
        "no premature saved event"
    );
    assert!(u.has("保存未完整生效"));
    assert!(u.has("已回滚持久化并恢复运行时旧配置"));
    assert!(u.has("当前运行时只接入"));
    assert!(!u.has("设置已保存并应用"));
    {
        let draft = u.app.settings_draft().unwrap();
        assert_eq!(draft.baseline(), &base_snapshot);
        assert_eq!(draft.draft().appearance.theme, ThemeSetting::Dark);
        assert_eq!(draft.draft().terminal.font_size, 17);
        assert_eq!(draft.draft().appearance.ui_scale_percent, 110);
        assert!(draft.dirty());
        assert!(draft.errors().is_empty(), "this failure is past validation");
        match draft.last_failure() {
            Some(SettingsSaveFailure::RuntimeApply {
                message,
                compensation,
            }) => {
                assert!(message.contains("当前运行时只接入"));
                assert!(compensation.fully_succeeded());
                assert!(compensation.persistence_rollback.is_ok());
                assert!(compensation.runtime_restore.is_ok());
            }
            other => panic!("expected runtime apply failure, got {other:?}"),
        }
    }

    // Remove the unsupported draft field, keep the valid UI edits, retry the
    // same session, and only then allow success/event/close.
    u.app
        .settings_draft_mut()
        .unwrap()
        .draft_mut()
        .appearance
        .ui_scale_percent = 100;
    u.settle();
    u.left_exact("保存");
    let expected = Settings {
        theme: ThemeSetting::Dark,
        terminal_font_size: 17,
        show_hidden_files: true,
        ssh_keepalive_secs: 45,
        hosts_recent_first: true,
    };
    assert!(u.app.settings_draft().is_none());
    assert_eq!(u.app.effective_settings(), &expected);
    assert_eq!(stored(&run), expected);
    let event = u
        .app
        .last_settings_saved()
        .expect("retry succeeds after compensation");
    assert_eq!(event.revision, 1);
    assert_eq!(event.snapshot, snapshot(&expected));
    assert!(!u.has("保存未完整生效"));
}

#[test]
fn separate_open_sessions_and_apps_keep_independent_drafts() {
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let run_a = normal_run(&dir_a);
    let run_b = normal_run(&dir_b);
    let base = baseline_settings();
    seed(&run_a, &base);
    seed(&run_b, &base);
    let mut a = Ui::new(run_a.clone());
    let mut b = Ui::new(run_b.clone());

    a.left_exact("设置");
    b.left_exact("设置");
    a.left_exact("深色");
    a.left_exact("终端");
    b.left_exact("终端");
    a.left_exact("＋");
    b.left_exact("＋");
    b.left_exact("＋");
    a.left_exact("SSH 与文件");
    a.left_exact("显示隐藏文件（点文件）");
    b.app
        .settings_draft_mut()
        .unwrap()
        .draft_mut()
        .connection
        .keepalive_secs = 120;
    b.settle();

    {
        let da = a.app.settings_draft().unwrap();
        let db = b.app.settings_draft().unwrap();
        assert_eq!(da.draft().appearance.theme, ThemeSetting::Dark);
        assert_eq!(da.draft().terminal.font_size, 17);
        assert!(!da.draft().ssh.show_hidden_files);
        assert_eq!(da.draft().connection.keepalive_secs, 45);
        assert_eq!(db.draft().appearance.theme, ThemeSetting::Light);
        assert_eq!(db.draft().terminal.font_size, 18);
        assert!(db.draft().ssh.show_hidden_files);
        assert_eq!(db.draft().connection.keepalive_secs, 120);
        assert!(da.dirty() && db.dirty());
        assert_eq!(a.app.effective_settings(), &base);
        assert_eq!(b.app.effective_settings(), &base);
    }

    // Dismissing A does not clear or persist B's independent draft.
    a.left_exact("取消");
    assert!(a.app.settings_draft().is_none());
    assert_eq!(stored(&run_a), base);
    assert_eq!(stored(&run_b), base);
    {
        let db = b.app.settings_draft().unwrap();
        assert_eq!(db.draft().terminal.font_size, 18);
        assert_eq!(db.draft().connection.keepalive_secs, 120);
        assert!(db.dirty());
    }

    // Saving B affects only B. A's next session starts clean from A's
    // unchanged effective configuration.
    b.left_exact("保存");
    let expected_b = Settings {
        theme: ThemeSetting::Light,
        terminal_font_size: 18,
        show_hidden_files: true,
        ssh_keepalive_secs: 120,
        hosts_recent_first: true,
    };
    assert!(b.app.settings_draft().is_none());
    assert_eq!(b.app.effective_settings(), &expected_b);
    assert_eq!(stored(&run_b), expected_b);
    assert_eq!(a.app.effective_settings(), &base);
    assert_eq!(stored(&run_a), base);
    assert!(a.app.last_settings_saved().is_none());
    assert!(a.app.settings_draft().is_none());
    a.left_exact("设置");
    assert_open_draft_is_clean(&mut a.app, &base);
    assert!(b.app.settings_draft().is_none());
}

// ---------------------------------------------------------------------------
// M1-T14: real restore-default-settings confirmation in the settings modal
// ---------------------------------------------------------------------------

#[test]
fn restore_defaults_requires_confirmation_then_confirmed_draft_still_needs_explicit_save() {
    let dir = tempfile::tempdir().unwrap();
    let run = normal_run(&dir);
    let base = baseline_settings();
    seed(&run, &base);
    let base_snapshot = snapshot(&base);
    let default_snapshot = snapshot(&Settings::default());
    let saved_layouts = {
        let mut store = Store::open(&run.db_path, run.profile).unwrap();
        let prefs = LayoutPrefs {
            left_visible: false,
            right_visible: true,
            left_width: 310.0,
            right_width: 260.0,
        };
        store.save_layout("layout-host", &prefs).unwrap();
        store.load_layouts().unwrap()
    };
    assert_eq!(saved_layouts.len(), 1);
    let mut u = Ui::new(run.clone());

    u.left_exact("设置");
    assert!(u.visible("恢复默认设置…"));
    assert!(!u.visible("恢复默认布局"));
    assert!(!u.app.restore_defaults_confirmation_pending());
    assert!(!u.app.has_restore_defaults_feedback());

    // Create a non-default draft, including a valid field outside the four
    // legacy settings controls. Confirming Scope::All must reset all of it.
    u.left_exact("深色");
    u.left_exact("终端");
    u.left_exact("＋");
    u.app
        .settings_draft_mut()
        .unwrap()
        .draft_mut()
        .appearance
        .ui_scale_percent = 110;
    u.settle();
    let edited_snapshot = u.app.settings_draft().unwrap().draft().clone();
    let prompt_revision = u.app.settings_draft().unwrap().edit_revision();
    assert_eq!(edited_snapshot.appearance.theme, ThemeSetting::Dark);
    assert_eq!(edited_snapshot.terminal.font_size, 17);
    assert_eq!(edited_snapshot.appearance.ui_scale_percent, 110);
    assert!(u.app.settings_draft().unwrap().dirty());

    // Clicking the entry only requests confirmation: the edited draft, the
    // effective settings and the store are all untouched.
    u.left_exact("恢复默认设置…");
    assert!(u.app.restore_defaults_confirmation_pending());
    assert!(!u.app.has_restore_defaults_feedback());
    assert!(u.visible("确认恢复默认"));
    assert!(u.visible("取消恢复默认"));
    assert!(u.has("恢复默认设置？"));
    assert!(u.has("仍需点击“保存”"));
    {
        let draft = u.app.settings_draft().unwrap();
        assert_eq!(draft.draft(), &edited_snapshot, "request must not reset");
        assert_eq!(draft.baseline(), &base_snapshot);
        assert_eq!(draft.edit_revision(), prompt_revision);
    }
    assert_eq!(u.app.effective_settings(), &base);
    assert_eq!(stored(&run), base);
    assert!(u.app.last_settings_saved().is_none());

    // Explicit confirmation delegates to confirm_restore_defaults(All). It only
    // writes the draft, reports that saving is still required, and never saves.
    u.left_exact("确认恢复默认");
    assert!(!u.app.restore_defaults_confirmation_pending());
    assert!(u.app.has_restore_defaults_feedback());
    assert!(!u.visible("确认恢复默认"));
    assert!(u.visible("保存"));
    assert!(u.visible("取消"));
    assert!(u.has("草稿已恢复为默认值"));
    assert!(u.has("仍需点击“保存”"));
    assert!(u.visible("14 pt"));
    {
        let draft = u.app.settings_draft().unwrap();
        assert_eq!(
            draft.draft(),
            &default_snapshot,
            "Scope::All resets every section"
        );
        assert_eq!(draft.baseline(), &base_snapshot);
        assert!(
            draft.dirty(),
            "defaults differ from the non-default effective baseline"
        );
        assert!(draft.errors().is_empty());
        assert!(draft.last_failure().is_none());
    }
    assert_eq!(u.app.effective_settings(), &base);
    assert_eq!(stored(&run), base);
    assert_eq!(
        Store::open(&run.db_path, run.profile)
            .unwrap()
            .load_layouts()
            .unwrap(),
        saved_layouts,
        "restore-default-settings must not clear per-host layout preferences"
    );
    assert!(u.app.last_settings_saved().is_none());
    assert!(u.app.last_settings_error().is_none());
    assert!(!u.has("设置已保存并应用"));

    // Only the explicit save button commits the restored draft.
    u.left_exact("保存");
    assert!(u.app.settings_draft().is_none());
    assert!(!u.app.restore_defaults_confirmation_pending());
    assert!(!u.app.has_restore_defaults_feedback());
    assert!(!u.visible("恢复默认设置…"));
    assert_eq!(u.app.effective_settings(), &Settings::default());
    assert_eq!(stored(&run), Settings::default());
    let event = u
        .app
        .last_settings_saved()
        .expect("saving the restored draft emits a real saved event");
    assert_eq!(event.revision, 1);
    assert_eq!(event.snapshot, default_snapshot);
    assert!(!u.has("仍需点击“保存”"));

    // Reopening is clean from the now-default effective settings.
    u.left_exact("设置");
    assert_open_draft_is_clean(&mut u.app, &Settings::default());
    assert!(!u.app.restore_defaults_confirmation_pending());
    assert!(!u.app.has_restore_defaults_feedback());
    assert!(!u.visible("确认恢复默认"));

    // “恢复默认布局” stays an independent immediate action: no second
    // confirmation is required, layouts are cleared now, and settings are
    // neither reset nor saved by it.
    u.left_exact("布局与窗口");
    assert!(u.visible("恢复默认布局"));
    u.left_exact("恢复默认布局");
    assert!(u.has("已恢复所有主机的默认布局"));
    assert!(
        Store::open(&run.db_path, run.profile)
            .unwrap()
            .load_layouts()
            .unwrap()
            .is_empty(),
        "the separate layout button still clears layouts immediately"
    );
    assert!(u.app.settings_draft().is_some());
    assert_eq!(u.app.effective_settings(), &Settings::default());
    assert!(!u.app.restore_defaults_confirmation_pending());
    assert!(!u.app.has_restore_defaults_feedback());
    assert!(!u.visible("确认恢复默认"));
}

#[test]
fn restore_defaults_confirmation_cancel_and_window_dismissals_clear_state_without_changes() {
    let dir = tempfile::tempdir().unwrap();
    let run = normal_run(&dir);
    let base = baseline_settings();
    seed(&run, &base);
    let mut u = Ui::new(run.clone());

    u.left_exact("设置");
    u.left_exact("深色");
    u.left_exact("终端");
    u.left_exact("＋");
    let edited_snapshot = u.app.settings_draft().unwrap().draft().clone();
    let edited_revision = u.app.settings_draft().unwrap().edit_revision();

    // Cancel the confirmation: only the confirmation token disappears.
    u.left_exact("恢复默认设置…");
    assert!(u.app.restore_defaults_confirmation_pending());
    assert!(u.visible("确认恢复默认"));
    u.left_exact("取消恢复默认");
    assert!(!u.app.restore_defaults_confirmation_pending());
    assert!(!u.app.has_restore_defaults_feedback());
    assert!(!u.visible("确认恢复默认"));
    assert!(u.visible("恢复默认设置…"));
    {
        let draft = u.app.settings_draft().unwrap();
        assert_eq!(
            draft.draft(),
            &edited_snapshot,
            "cancel confirmation keeps the draft"
        );
        assert_eq!(draft.edit_revision(), edited_revision);
        assert!(draft.dirty());
    }
    assert_eq!(u.app.effective_settings(), &base);
    assert_eq!(stored(&run), base);
    assert!(u.app.last_settings_saved().is_none());

    // Esc while a confirmation is open still closes the settings modal and
    // clears both the pending token and transient feedback.
    u.left_exact("恢复默认设置…");
    assert!(u.app.restore_defaults_confirmation_pending());
    u.key(Key::Escape, Mods::default());
    assert!(u.app.settings_draft().is_none());
    assert!(!u.app.restore_defaults_confirmation_pending());
    assert!(!u.app.has_restore_defaults_feedback());
    assert!(!u.visible("恢复默认设置…"));
    assert!(!u.has("确认恢复默认"));
    assert_eq!(u.app.effective_settings(), &base);
    assert_eq!(stored(&run), base);
    u.left_exact("设置");
    assert_open_draft_is_clean(&mut u.app, &base);
    assert!(!u.app.restore_defaults_confirmation_pending());
    assert!(!u.app.has_restore_defaults_feedback());
    assert!(!u.visible("确认恢复默认"));

    // Header close with a pending confirmation discards the draft and state.
    u.left_exact("恢复默认设置…");
    assert!(u.app.restore_defaults_confirmation_pending());
    u.left_exact("关闭");
    assert!(u.app.settings_draft().is_none());
    assert!(!u.app.restore_defaults_confirmation_pending());
    assert!(!u.app.has_restore_defaults_feedback());
    assert_eq!(u.app.effective_settings(), &base);
    assert_eq!(stored(&run), base);

    // Footer cancel (distinct from 取消恢复默认) discards the draft and state.
    u.left_exact("设置");
    u.left_exact("深色");
    u.left_exact("恢复默认设置…");
    assert!(u.app.restore_defaults_confirmation_pending());
    u.left_exact("取消");
    assert!(u.app.settings_draft().is_none());
    assert!(!u.app.restore_defaults_confirmation_pending());
    assert!(!u.app.has_restore_defaults_feedback());
    assert!(!u.visible("恢复默认设置…"));
    assert_eq!(u.app.effective_settings(), &base);
    assert_eq!(stored(&run), base);
    assert!(u.app.last_settings_saved().is_none());

    // A confirmed result hint is also transient: Esc clears it with the draft.
    u.left_exact("设置");
    u.left_exact("恢复默认设置…");
    u.left_exact("确认恢复默认");
    assert!(!u.app.restore_defaults_confirmation_pending());
    assert!(u.app.has_restore_defaults_feedback());
    assert!(u.has("仍需点击“保存”"));
    u.key(Key::Escape, Mods::default());
    assert!(u.app.settings_draft().is_none());
    assert!(!u.app.restore_defaults_confirmation_pending());
    assert!(!u.app.has_restore_defaults_feedback());
    assert!(!u.has("仍需点击“保存”"));
    assert_eq!(u.app.effective_settings(), &base);
    assert_eq!(stored(&run), base);
}

#[test]
fn stale_restore_defaults_confirmation_is_rejected_until_reissued() {
    let dir = tempfile::tempdir().unwrap();
    let run = normal_run(&dir);
    let base = baseline_settings();
    seed(&run, &base);
    let base_snapshot = snapshot(&base);
    let default_snapshot = snapshot(&Settings::default());
    let mut u = Ui::new(run.clone());

    u.left_exact("设置");
    u.left_exact("深色");
    u.left_exact("恢复默认设置…");
    assert!(u.app.restore_defaults_confirmation_pending());
    let prompt_revision = u.app.settings_draft().unwrap().edit_revision();

    // The user edits the draft before confirming. This bumps the edit revision
    // of the real SettingsDraft, so the outstanding prompt is stale even
    // though returning the theme makes the draft equal to the baseline again.
    u.left_exact("浅色");
    assert!(u.app.restore_defaults_confirmation_pending());
    {
        let draft = u.app.settings_draft().unwrap();
        assert!(draft.edit_revision() > prompt_revision);
        assert_eq!(draft.draft(), &base_snapshot);
        assert!(!draft.dirty());
    }

    // Confirming the stale prompt must be rejected by SettingsDraft; no
    // default value may be written to the draft, effective state or store.
    u.left_exact("确认恢复默认");
    assert!(!u.app.restore_defaults_confirmation_pending());
    assert!(u.app.has_restore_defaults_feedback());
    assert!(u.has("恢复默认确认已失效"));
    assert!(u.has("未应用默认值"));
    assert!(u.visible("恢复默认设置…"));
    assert!(!u.visible("确认恢复默认"));
    {
        let draft = u.app.settings_draft().unwrap();
        assert_eq!(
            draft.draft(),
            &base_snapshot,
            "stale confirm leaves draft exactly as edited"
        );
        assert_eq!(draft.baseline(), &base_snapshot);
        assert!(draft.errors().is_empty());
        assert!(draft.last_failure().is_none());
    }
    assert_eq!(u.app.effective_settings(), &base);
    assert_eq!(stored(&run), base);
    assert!(u.app.last_settings_saved().is_none());

    // Reissuing takes a fresh prompt at the current revision. Only this fresh
    // confirmation applies Scope::All defaults to the draft.
    u.left_exact("恢复默认设置…");
    assert!(u.app.restore_defaults_confirmation_pending());
    assert!(!u.app.has_restore_defaults_feedback());
    u.left_exact("确认恢复默认");
    assert!(!u.app.restore_defaults_confirmation_pending());
    assert!(u.app.has_restore_defaults_feedback());
    assert!(u.has("草稿已恢复为默认值"));
    assert!(u.has("仍需点击“保存”"));
    assert_eq!(u.app.settings_draft().unwrap().draft(), &default_snapshot);
    assert_eq!(u.app.effective_settings(), &base);
    assert_eq!(stored(&run), base);
    assert!(u.app.last_settings_saved().is_none());

    u.left_exact("保存");
    assert!(u.app.settings_draft().is_none());
    assert!(!u.app.restore_defaults_confirmation_pending());
    assert!(!u.app.has_restore_defaults_feedback());
    assert_eq!(u.app.effective_settings(), &Settings::default());
    assert_eq!(stored(&run), Settings::default());
    let event = u
        .app
        .last_settings_saved()
        .expect("fresh confirmation + save succeeds");
    assert_eq!(event.revision, 1);
    assert_eq!(event.snapshot, default_snapshot);
}

#[test]
fn save_success_discards_unconfirmed_restore_defaults_confirmation() {
    let dir = tempfile::tempdir().unwrap();
    let run = normal_run(&dir);
    let base = baseline_settings();
    seed(&run, &base);
    let mut u = Ui::new(run.clone());

    u.left_exact("设置");
    u.left_exact("终端");
    u.left_exact("＋");
    u.left_exact("恢复默认设置…");
    assert!(u.app.restore_defaults_confirmation_pending());
    assert!(u.visible("确认恢复默认"));

    // Save acts on the current edited draft, not on the unconfirmed defaults.
    // The successful save must also clear the pending confirmation state.
    u.left_exact("保存");
    let expected = Settings {
        theme: ThemeSetting::Light,
        terminal_font_size: 17,
        show_hidden_files: true,
        ssh_keepalive_secs: 45,
        hosts_recent_first: true,
    };
    assert!(u.app.settings_draft().is_none());
    assert!(!u.app.restore_defaults_confirmation_pending());
    assert!(!u.app.has_restore_defaults_feedback());
    assert!(!u.visible("恢复默认设置…"));
    assert_eq!(u.app.effective_settings(), &expected);
    assert_eq!(stored(&run), expected);
    let event = u
        .app
        .last_settings_saved()
        .expect("unconfirmed draft saved explicitly");
    assert_eq!(event.revision, 1);
    assert_eq!(event.snapshot, snapshot(&expected));

    u.left_exact("设置");
    assert_open_draft_is_clean(&mut u.app, &expected);
    assert!(!u.app.restore_defaults_confirmation_pending());
    assert!(!u.app.has_restore_defaults_feedback());
    assert!(!u.visible("确认恢复默认"));
    assert!(!u.has("草稿已恢复为默认值"));
}
