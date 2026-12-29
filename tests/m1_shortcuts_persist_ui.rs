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

    /// Click a control (e.g. the row's `+`) on the same visual line as the
    /// Chinese action-name label. H5 rows no longer expose action ids or
    /// per-row TextEdits.
    fn click_row_control(&mut self, row_label: &str, control: &str) {
        let row = self.find_exact(row_label);
        let pos = self
            .labels
            .iter()
            .rev()
            .find(|(text, pos)| text == control && (pos.y - row.y).abs() < 18.0 && pos.x > row.x)
            .unwrap_or_else(|| {
                panic!(
                    "missing row control {control} for {row_label}; visible: {:?}",
                    self.labels.iter().rev().take(30).collect::<Vec<_>>()
                )
            })
            .1;
        self.click(pos, Btn::Primary);
    }

    /// Click the inline × immediately to the right of a binding pill.
    fn click_delete_for_binding(&mut self, binding: &str) {
        let key = self.find_exact(binding);
        let pos = self
            .labels
            .iter()
            .filter(|(text, pos)| text == "×" && (pos.y - key.y).abs() < 16.0 && pos.x > key.x)
            .min_by(|(_, a), (_, b)| {
                (a.x - key.x)
                    .abs()
                    .partial_cmp(&(b.x - key.x).abs())
                    .unwrap()
            })
            .unwrap_or_else(|| {
                panic!(
                    "missing inline × for binding {binding}; visible: {:?}",
                    self.labels.iter().rev().take(30).collect::<Vec<_>>()
                )
            })
            .1;
        self.click(pos, Btn::Primary);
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
        if self.visible("打开设置") {
            return;
        }
        self.left_exact("快捷键");
        assert!(
            self.visible("打开设置"),
            "H5 shortcut page did not open; tail: {:?}",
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
    assert!(!ui.visible("恢复默认设置…"));
    assert_eq!(ui.app.action_executor_runs(&settings_id), 0);
    assert!(ui.app.action_dispatch_log().is_empty());
    ui.key(Key::K, ctrl_shift_command());
    assert!(ui.visible("保存"));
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
    assert!(!restarted.visible("恢复默认设置…"));
    restarted.key(Key::K, ctrl_shift_command());
    assert!(restarted.visible("恢复默认设置…"));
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
    assert!(ui.visible("保存"));
    ui.reveal_shortcuts();
    assert!(
        ui.visible("打开设置"),
        "H5 shortcut row should show the Chinese action label"
    );
    assert!(
        ui.visible("Ctrl+,"),
        "current binding should be a compact clickable capsule"
    );
    // H5 compact rows never expose raw registry action ids.
    for binding in &defaults.bindings {
        assert!(
            !ui.has(&binding.action_id),
            "internal action id {} leaked into visible shortcut UI",
            binding.action_id
        );
    }
    assert!(!ui.has("settings.open"));
    assert!(!ui.has("添加绑定"));

    // Inline × removes the default binding from the shared draft only.
    ui.click_delete_for_binding("Ctrl+,");
    assert!(!ui.visible("Ctrl+,"), "inline × must remove the capsule");
    assert!(ui.visible("未设置"));
    {
        let draft = ui.app.settings_draft().unwrap();
        assert!(draft
            .draft()
            .shortcuts
            .bindings
            .iter()
            .all(|binding| binding.action_id != "settings.open"));
        assert!(draft.dirty(), "inline delete must dirty the shared draft");
    }
    assert_eq!(ui.app.effective_shortcut_settings(), &defaults);
    assert_eq!(
        persisted_shortcuts(&run),
        None,
        "inline delete must not persist before save"
    );

    // The trailing + starts capture; the displayed text tells the user how
    // to cancel with Esc. Pressing the actual chord adds an enabled capsule
    // to the same draft and clears capture.
    ui.click_row_control("打开设置", "+");
    assert!(ui.visible("按下新快捷键… Esc 取消"));
    ui.key(Key::K, ctrl_shift_command());
    assert!(ui.visible("Ctrl+Shift+K"));
    assert!(!ui.visible("按下新快捷键… Esc 取消"));
    {
        let draft = ui.app.settings_draft().unwrap();
        let bindings: Vec<_> = draft
            .draft()
            .shortcuts
            .bindings
            .iter()
            .filter(|binding| binding.action_id == "settings.open")
            .collect();
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0].keys, "Ctrl+Shift+K");
        assert!(bindings[0].enabled);
    }
    assert_eq!(ui.app.effective_shortcut_settings(), &defaults);
    assert_eq!(persisted_shortcuts(&run), None);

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

    // The deleted Ctrl+, no longer fires; the captured key does through the
    // real registry route.
    let runs_before_route = ui.app.action_executor_runs(&settings_id);
    let log_len_before_route = ui.app.action_dispatch_log().len();
    ui.key(Key::Comma, ctrl_command());
    assert!(!ui.visible("保存"));
    assert_eq!(ui.app.action_executor_runs(&settings_id), runs_before_route);
    assert_eq!(ui.app.action_dispatch_log().len(), log_len_before_route);
    ui.key(Key::K, ctrl_shift_command());
    assert!(ui.visible("保存"));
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

    // Restart: the saved binding is loaded and still drives the route; an
    // untouched default binding keeps working.
    let mut restarted = Ui::new(run.clone());
    restarted.key(Key::Comma, ctrl_command());
    assert!(!restarted.visible("保存"));
    assert_eq!(restarted.app.action_executor_runs(&settings_id), 0);
    restarted.key(Key::K, ctrl_shift_command());
    assert!(restarted.visible("保存"));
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

    ui.left_exact("设置");
    ui.reveal_shortcuts();

    // ---- H5 capture rejects a chord already owned by another action before
    // it can enter the shared draft. Only Chinese action names are shown.
    ui.click_row_control("复制终端所选文本", "+");
    assert!(ui.visible("按下新快捷键… Esc 取消"));
    ui.key(Key::T, ctrl_shift_command());
    assert!(
        ui.has("已分配给“同主机新终端（复制终端）”"),
        "conflict error should name the owning action in Chinese; tail: {:?}",
        ui.labels.iter().rev().take(30).collect::<Vec<_>>()
    );
    assert!(!ui.visible("按下新快捷键… Esc 取消"));
    assert_eq!(
        ui.labels
            .iter()
            .filter(|(label, _)| label == "Ctrl+Shift+T")
            .count(),
        1,
        "conflicting capture must not add a duplicate capsule"
    );
    assert!(!ui.has("terminal.copy"));
    assert!(!ui.has("terminal.new"));
    {
        let draft = ui.app.settings_draft().unwrap();
        assert_eq!(draft.draft().shortcuts, defaults);
        assert!(
            !draft.dirty(),
            "rejected capture must not change the shared draft"
        );
        assert!(draft.errors().is_empty());
    }
    assert_eq!(ui.app.effective_shortcut_settings(), &defaults);
    assert_eq!(persisted_shortcuts(&run), None);
    assert!(ui.app.last_settings_saved().is_none());

    // ---- H5 capture rejects a platform-illegal plain letter immediately,
    // keeping the existing Ctrl+, binding and draft intact.
    ui.click_row_control("打开设置", "+");
    assert!(ui.visible("按下新快捷键… Esc 取消"));
    ui.key(Key::K, Mods::default());
    assert!(
        ui.has("不符合当前平台规则"),
        "platform legality error must be visible; tail: {:?}",
        ui.labels.iter().rev().take(30).collect::<Vec<_>>()
    );
    assert!(ui.has("Ctrl+/Alt") || ui.has("Ctrl／Alt"));
    assert!(!ui.visible("按下新快捷键… Esc 取消"));
    assert_eq!(
        ui.labels
            .iter()
            .filter(|(label, _)| label == "Ctrl+,")
            .count(),
        1,
        "illegal capture must keep the original capsule unchanged"
    );
    {
        let draft = ui.app.settings_draft().unwrap();
        assert_eq!(draft.draft().shortcuts, defaults);
        assert!(!draft.dirty());
    }
    assert_eq!(ui.app.effective_shortcut_settings(), &defaults);
    assert_eq!(persisted_shortcuts(&run), None);

    // ---- A subsequent valid capture clears the old error and adds only to
    // the draft; cancelling the window discards it and restores saved bindings.
    ui.click_row_control("打开设置", "+");
    ui.key(Key::K, ctrl_shift_command());
    assert!(ui.visible("Ctrl+Shift+K"));
    assert!(!ui.has("不符合当前平台规则"));
    assert_eq!(persisted_shortcuts(&run), None);
    assert_eq!(ui.app.effective_shortcut_settings(), &defaults);
    ui.key(Key::Escape, Mods::default());
    assert!(ui.app.settings_draft().is_none());
    ui.key(Key::Comma, ctrl_command());
    assert!(ui.visible("保存"));
    ui.reveal_shortcuts();
    assert!(ui.visible("Ctrl+,"));
    assert!(!ui.visible("Ctrl+Shift+K"));

    // ---- Save-time validation remains the defense in depth: a conflicting
    // snapshot injected into the real draft must fail before persistence, keep
    // the full draft open, and show located sanitized detail without raw IDs.
    ui.app
        .settings_draft_mut()
        .unwrap()
        .draft_mut()
        .shortcuts
        .bindings
        .iter_mut()
        .find(|binding| binding.action_id == "terminal.copy")
        .unwrap()
        .keys = "Ctrl+Shift+T".to_string();
    ui.settle();
    ui.left_exact("保存");
    assert!(
        ui.app.settings_draft().is_some(),
        "a conflict must keep the modal and complete draft open"
    );
    assert!(ui.has("保存未生效"));
    assert!(ui.has("冲突"));
    assert!(
        ui.has("shortcuts.bindings["),
        "the located field path must be visible; tail: {:?}",
        ui.labels.iter().rev().take(30).collect::<Vec<_>>()
    );
    assert!(ui.has("技术详情（已脱敏）"));
    assert!(!ui.has("terminal.copy"));
    assert!(!ui.has("terminal.new"));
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

    ui.key(Key::Escape, Mods::default());
    assert!(ui.app.settings_draft().is_none());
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
    assert!(ui.visible("保存"));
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
    assert!(!ui.visible("恢复默认设置…"));
    assert_eq!(ui.app.action_executor_runs(&settings_id), 1);
    ui.key(Key::Comma, ctrl_command());
    assert!(ui.visible("保存"));
    assert_eq!(ui.app.action_executor_runs(&settings_id), 2);
}
