//! M1-T16 focused integration tests: persisted custom shortcut bindings drive
//! the real settings window, the real route and the unified ActionRegistry.
//!
//! Every session uses an isolated temporary data directory. Only the explicit
//! 保存 action may move the effective settings, the shortcut bindings or the
//! store; failed validation keeps the complete draft visible.

use eframe::App;
use egui::{pos2, vec2, Context, Event, Key, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use tempfile::TempDir;
use termpier::app::{default_application_shortcuts, TermPierApp};
use termpier::cli::{CliOptions, RunConfig};
use termpier::m1::actions::{ActionId, ActionResultKind, ActionTrigger};
use termpier::m1::settings::{ShortcutBinding, ShortcutsSettings};
use termpier::model::Settings;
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

    /// Scroll the settings modal until the editable shortcut section is in view.
    fn reveal_shortcuts(&mut self) {
        for _ in 0..40 {
            if self.visible("打开设置") || self.has("以下为已实现动作的快捷键绑定")
            {
                return;
            }
            self.tick(vec![
                Event::PointerMoved(pos2(720.0, 450.0)),
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0.0, -320.0),
                    modifiers: Mods::default(),
                },
            ]);
            self.settle();
        }
        panic!(
            "could not scroll to the shortcut editor; tail: {:?}",
            self.labels.iter().rev().take(40).collect::<Vec<_>>()
        );
    }

    /// Focus the shortcut text field showing `old`, select its content and type
    /// `new` through the real egui TextEdit event path.
    fn replace_text(&mut self, old: &str, new: &str) {
        let pos = self.find_exact(old);
        self.click(pos, Btn::Primary);
        self.key(Key::A, ctrl_command());
        self.text(new);
    }

    /// Wheel the settings scroll area further down until the exact label is
    /// painted inside the visible clip rect.
    fn scroll_until_visible(&mut self, text: &str) {
        for _ in 0..40 {
            if self.labels.iter().any(|(label, _)| label == text) {
                return;
            }
            self.tick(vec![
                Event::PointerMoved(pos2(720.0, 450.0)),
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0.0, -220.0),
                    modifiers: Mods::default(),
                },
            ]);
            self.settle();
        }
        panic!(
            "could not scroll to shortcut text {text:?}; tail: {:?}",
            self.labels.iter().rev().take(40).collect::<Vec<_>>()
        );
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

fn ctrl_command() -> Mods {
    Mods {
        ctrl: true,
        command: true,
        ..Mods::default()
    }
}

fn ctrl_shift_command() -> Mods {
    Mods {
        ctrl: true,
        shift: true,
        command: true,
        ..Mods::default()
    }
}

fn id(raw: &str) -> ActionId {
    ActionId::new(raw).unwrap()
}

fn seed_shortcuts(run: &RunConfig, settings: &Settings, shortcuts: &ShortcutsSettings) {
    let mut store = Store::open(&run.db_path, run.profile).unwrap();
    store
        .save_settings_with_shortcuts(settings, shortcuts)
        .unwrap();
}

fn persisted_shortcuts(run: &RunConfig) -> Option<ShortcutsSettings> {
    Store::open(&run.db_path, run.profile)
        .unwrap()
        .load_shortcut_settings()
        .unwrap()
}

fn replace_binding(shortcuts: &mut ShortcutsSettings, action_id: &str, keys: &str) {
    let binding = shortcuts
        .bindings
        .iter_mut()
        .find(|binding| binding.action_id == action_id)
        .unwrap_or_else(|| panic!("missing default binding for {action_id}"));
    binding.keys = keys.to_string();
}

#[test]
fn store_persists_shortcut_bindings_under_their_own_key_without_changing_legacy_settings() {
    let dir = tempfile::tempdir().unwrap();
    let run = normal_run(&dir);
    let legacy = Settings {
        terminal_font_size: 17,
        ..Settings::default()
    };
    let custom = ShortcutsSettings {
        bindings: vec![
            ShortcutBinding::enabled("settings.open", "Ctrl+Shift+K"),
            ShortcutBinding::disabled("terminal.copy", "Ctrl+Shift+C"),
        ],
    };
    let mut store = Store::open(&run.db_path, run.profile).unwrap();
    // Fresh or legacy-only profiles have no shortcut row; app falls back to defaults.
    assert_eq!(store.load_shortcut_settings().unwrap(), None);
    store.save_settings(&legacy).unwrap();
    assert_eq!(store.load_shortcut_settings().unwrap(), None);
    store
        .save_settings_with_shortcuts(&legacy, &custom)
        .unwrap();
    assert_eq!(store.load_settings().unwrap(), legacy);
    assert_eq!(
        store.load_shortcut_settings().unwrap(),
        Some(custom.clone())
    );
    // The legacy save API keeps its exact meaning and never touches shortcuts.
    store.save_shortcut_settings(&custom).unwrap();
    assert_eq!(store.load_settings().unwrap(), legacy);
    assert_eq!(
        store.load_shortcut_settings().unwrap(),
        Some(custom.clone())
    );
    drop(store);
    let store = Store::open(&run.db_path, run.profile).unwrap();
    assert_eq!(store.load_settings().unwrap(), legacy);
    assert_eq!(store.load_shortcut_settings().unwrap(), Some(custom));
}

#[test]
fn saved_bindings_drive_the_real_route_across_restart_and_unbound_or_disabled_actions_never_fire() {
    let dir = tempfile::tempdir().unwrap();
    let run = demo_run(&dir);
    let mut shortcuts = default_application_shortcuts(Platform::current());
    replace_binding(&mut shortcuts, "settings.open", "Ctrl+Shift+K");
    shortcuts
        .bindings
        .iter_mut()
        .find(|binding| binding.action_id == "terminal.copy")
        .unwrap()
        .enabled = false;
    shortcuts
        .bindings
        .retain(|binding| binding.action_id != "terminal.new");
    seed_shortcuts(&run, &Settings::default(), &shortcuts);

    let mut ui = Ui::new(run.clone());
    let settings_id = id("settings.open");
    let copy_id = id("terminal.copy");
    let new_id = id("terminal.new");
    let interrupt_id = id("terminal.interrupt");
    let close_id = id("terminal.close");

    // The rebound old default no longer fires; the saved chord does, through the registry.
    ui.key(Key::Comma, ctrl_command());
    assert!(!ui.visible("设置草稿 · 保存后生效"));
    assert_eq!(ui.app.action_executor_runs(&settings_id), 0);
    assert!(ui.app.action_dispatch_log().is_empty());
    ui.key(Key::K, ctrl_shift_command());
    assert!(ui.visible("设置草稿 · 保存后生效"));
    assert_eq!(ui.app.action_executor_runs(&settings_id), 1);
    {
        let last = ui.app.action_dispatch_log().last().unwrap();
        assert_eq!(last.action, settings_id);
        assert_eq!(last.trigger, ActionTrigger::Shortcut);
        assert_eq!(last.result, ActionResultKind::Executed);
    }
    ui.key(Key::Escape, Mods::default());

    // Give the terminal real focus for the terminal-scoped bindings.
    ui.click(pos2(660.0, 500.0), Btn::Primary);

    // terminal.new was removed from the saved bindings -> never fires.
    let log_before = ui.app.action_dispatch_log().len();
    ui.key(Key::T, ctrl_shift_command());
    assert_eq!(ui.app.action_executor_runs(&new_id), 0);
    assert_eq!(ui.app.action_dispatch_log().len(), log_before);
    assert!(!ui.has("已复制终端"));

    // terminal.copy is present but disabled -> never fires.
    ui.key(Key::C, ctrl_shift_command());
    assert_eq!(ui.app.action_executor_runs(&copy_id), 0);
    assert_eq!(ui.app.action_dispatch_log().len(), log_before);

    // Untouched default bindings still fire: Ctrl+C interrupts, Ctrl+W stays
    // with the terminal while Ctrl+Shift+W closes the tab (focus rules kept).
    ui.key(Key::C, ctrl_command());
    assert_eq!(ui.app.action_executor_runs(&interrupt_id), 1);
    assert!(ui.has("已向演示终端发送中断"));
    let before_close = ui.app.action_executor_runs(&close_id);
    ui.key(Key::W, ctrl_command());
    assert_eq!(
        ui.app.action_executor_runs(&close_id),
        before_close,
        "Ctrl+W in terminal focus must not close the tab"
    );
    ui.key(Key::W, ctrl_shift_command());
    assert_eq!(ui.app.action_executor_runs(&close_id), before_close + 1);

    // Restart: the persisted bindings still drive the route.
    let mut restarted = Ui::new(run.clone());
    restarted.key(Key::Comma, ctrl_command());
    assert!(!restarted.visible("设置草稿 · 保存后生效"));
    restarted.key(Key::K, ctrl_shift_command());
    assert!(restarted.visible("设置草稿 · 保存后生效"));
    assert_eq!(restarted.app.action_executor_runs(&settings_id), 1);
}

#[test]
fn settings_window_edits_a_shortcut_saves_it_and_the_saved_binding_drives_the_real_route() {
    let dir = tempfile::tempdir().unwrap();
    let run = demo_run(&dir);
    let defaults = default_application_shortcuts(Platform::current());
    let mut ui = Ui::new(run.clone());
    let settings_id = id("settings.open");

    ui.left_exact("设置");
    assert!(ui.visible("设置草稿 · 保存后生效"));
    ui.reveal_shortcuts();
    assert!(
        ui.visible("打开设置"),
        "shortcut editor row should be visible"
    );
    assert!(
        ui.visible("Ctrl+,"),
        "current binding must be shown in its editor"
    );
    ui.replace_text("Ctrl+,", "Ctrl+Shift+K");
    assert!(ui.visible("Ctrl+Shift+K"));
    {
        let draft = ui.app.settings_draft().unwrap();
        let binding = draft
            .draft()
            .shortcuts
            .bindings
            .iter()
            .find(|binding| binding.action_id == "settings.open")
            .unwrap();
        assert_eq!(binding.keys, "Ctrl+Shift+K");
        assert!(draft.dirty(), "the edited binding must dirty the draft");
    }
    assert_eq!(ui.app.effective_shortcut_settings(), &defaults);
    assert_eq!(
        persisted_shortcuts(&run),
        None,
        "draft edit must not persist"
    );

    ui.left_exact("保存");
    assert!(ui.app.settings_draft().is_none());
    assert!(ui.has("设置已保存并应用"));
    let saved = ui.app.effective_shortcut_settings().clone();
    assert_ne!(saved, defaults);
    assert_eq!(persisted_shortcuts(&run), Some(saved.clone()));
    assert_eq!(
        ui.app.last_settings_saved().unwrap().snapshot.shortcuts,
        saved
    );

    // The old default chord no longer fires; the saved chord does, through the registry.
    let runs_before_route = ui.app.action_executor_runs(&settings_id);
    let log_len_before_route = ui.app.action_dispatch_log().len();
    ui.key(Key::Comma, ctrl_command());
    assert!(!ui.visible("设置草稿 · 保存后生效"));
    assert_eq!(ui.app.action_executor_runs(&settings_id), runs_before_route);
    assert_eq!(ui.app.action_dispatch_log().len(), log_len_before_route);
    ui.key(Key::K, ctrl_shift_command());
    assert!(ui.visible("设置草稿 · 保存后生效"));
    assert_eq!(
        ui.app.action_executor_runs(&settings_id),
        runs_before_route + 1
    );
    {
        let last = ui.app.action_dispatch_log().last().unwrap();
        assert_eq!(last.action, settings_id);
        assert_eq!(last.trigger, ActionTrigger::Shortcut);
        assert_eq!(last.result, ActionResultKind::Executed);
    }
    ui.key(Key::Escape, Mods::default());

    // Restart: the saved binding is loaded and still drives the route; other
    // default bindings keep working.
    let mut restarted = Ui::new(run.clone());
    restarted.key(Key::Comma, ctrl_command());
    assert!(!restarted.visible("设置草稿 · 保存后生效"));
    assert_eq!(restarted.app.action_executor_runs(&settings_id), 0);
    restarted.key(Key::K, ctrl_shift_command());
    assert!(restarted.visible("设置草稿 · 保存后生效"));
    assert_eq!(restarted.app.action_executor_runs(&settings_id), 1);
    restarted.key(Key::Escape, Mods::default());
    restarted.key(Key::T, ctrl_shift_command());
    assert!(restarted.has("已复制终端"));
}

#[test]
fn settings_window_rejects_conflicting_and_platform_illegal_shortcuts_without_persisting_or_dropping_draft(
) {
    let dir = tempfile::tempdir().unwrap();
    let run = normal_run(&dir);
    let defaults = default_application_shortcuts(Platform::current());
    let mut ui = Ui::new(run.clone());

    // ---- Global conflict: terminal.copy -> Ctrl+Shift+T (terminal.new default).
    ui.left_exact("设置");
    ui.reveal_shortcuts();
    ui.scroll_until_visible("Ctrl+Shift+C");
    ui.replace_text("Ctrl+Shift+C", "Ctrl+Shift+T");
    ui.left_exact("保存");
    assert!(
        ui.app.settings_draft().is_some(),
        "a conflict must keep the modal and the draft open"
    );
    assert!(ui.has("保存未生效"));
    assert!(ui.has("冲突"));
    assert!(
        ui.has("shortcuts.bindings["),
        "the located field path must be visible; tail: {:?}",
        ui.labels.iter().rev().take(30).collect::<Vec<_>>()
    );
    {
        let draft = ui.app.settings_draft().unwrap();
        assert!(draft.last_failure().is_some());
        assert!(draft
            .errors()
            .iter()
            .any(|issue| issue.field.starts_with("shortcuts.bindings[")
                && issue.code == "shortcuts.conflict"));
        assert!(draft.dirty());
        let binding = draft
            .draft()
            .shortcuts
            .bindings
            .iter()
            .find(|binding| binding.action_id == "terminal.copy")
            .unwrap();
        assert_eq!(binding.keys, "Ctrl+Shift+T");
    }
    assert_eq!(ui.app.effective_shortcut_settings(), &defaults);
    assert_eq!(persisted_shortcuts(&run), None);
    assert!(ui.app.last_settings_saved().is_none());

    // Esc discards the conflicted draft; defaults still drive the route.
    ui.key(Key::Escape, Mods::default());
    assert!(ui.app.settings_draft().is_none());
    ui.key(Key::Comma, ctrl_command());
    assert!(ui.visible("设置草稿 · 保存后生效"));

    // ---- Platform legality: "Q" has no primary modifier on Windows/Linux.
    ui.reveal_shortcuts();
    ui.scroll_until_visible("Ctrl+,");
    ui.replace_text("Ctrl+,", "Q");
    ui.left_exact("保存");
    assert!(ui.app.settings_draft().is_some());
    assert!(ui.has("保存未生效"));
    assert!(ui.has("不符合当前平台规则"));
    assert!(ui.has("shortcuts.bindings["));
    assert!(ui.app.settings_draft().unwrap().dirty());
    assert_eq!(ui.app.effective_shortcut_settings(), &defaults);
    assert_eq!(persisted_shortcuts(&run), None);
    assert!(ui.app.last_settings_saved().is_none());

    // ---- Unparseable tail: SettingsDraft structural validation owns this and
    // reports the same located field.
    ui.replace_text("Q", "Ctrl+");
    ui.left_exact("保存");
    assert!(ui.app.settings_draft().is_some());
    assert!(ui.has("保存未生效"));
    assert!(ui.has("shortcuts.bindings["));
    {
        let draft = ui.app.settings_draft().unwrap();
        assert!(draft
            .errors()
            .iter()
            .any(|issue| issue.field.starts_with("shortcuts.bindings[")));
    }
    assert_eq!(ui.app.effective_shortcut_settings(), &defaults);
    assert_eq!(persisted_shortcuts(&run), None);

    // Discard the invalid draft; defaults are still active for the real route.
    ui.key(Key::Escape, Mods::default());
    ui.key(Key::Comma, ctrl_command());
    assert!(ui.visible("设置草稿 · 保存后生效"));
}

#[test]
fn restore_default_settings_resets_shortcuts_in_draft_and_requires_explicit_save() {
    let dir = tempfile::tempdir().unwrap();
    let run = normal_run(&dir);
    let defaults = default_application_shortcuts(Platform::current());
    let mut custom = defaults.clone();
    replace_binding(&mut custom, "settings.open", "Ctrl+Shift+K");
    seed_shortcuts(&run, &Settings::default(), &custom);
    let mut ui = Ui::new(run.clone());
    let settings_id = id("settings.open");

    // Before any UI edit the persisted custom binding drives the real route.
    ui.key(Key::K, ctrl_shift_command());
    assert!(ui.visible("设置草稿 · 保存后生效"));
    assert_eq!(ui.app.action_executor_runs(&settings_id), 1);

    ui.left_exact("恢复默认设置…");
    ui.left_exact("确认恢复默认");
    assert!(
        ui.has("仍需点击“保存”"),
        "restoring defaults still requires an explicit save"
    );
    {
        let draft = ui.app.settings_draft().unwrap();
        assert_eq!(draft.draft().shortcuts, defaults);
        assert_eq!(draft.baseline().shortcuts, custom);
        assert!(draft.dirty());
    }
    // Nothing becomes effective or persisted before the explicit save.
    assert_eq!(ui.app.effective_shortcut_settings(), &custom);
    assert_eq!(persisted_shortcuts(&run), Some(custom.clone()));
    assert!(ui.app.last_settings_saved().is_none());

    ui.left_exact("保存");
    assert!(ui.app.settings_draft().is_none());
    assert!(ui.has("设置已保存并应用"));
    assert_eq!(ui.app.effective_shortcut_settings(), &defaults);
    assert_eq!(persisted_shortcuts(&run), Some(defaults.clone()));
    assert_eq!(
        ui.app.last_settings_saved().unwrap().snapshot.shortcuts,
        defaults
    );

    // The default route is back: Ctrl+, fires again; the old custom chord is gone.
    ui.key(Key::K, ctrl_shift_command());
    assert!(!ui.visible("设置草稿 · 保存后生效"));
    assert_eq!(ui.app.action_executor_runs(&settings_id), 1);
    ui.key(Key::Comma, ctrl_command());
    assert!(ui.visible("设置草稿 · 保存后生效"));
    assert_eq!(ui.app.action_executor_runs(&settings_id), 2);
}
