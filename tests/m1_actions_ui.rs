//! M1-07 focused integration tests: real application entries dispatch through
//! the application-level `ActionRegistry`.
//!
//! Every UI session uses an isolated temporary data directory. The tests feed
//! real egui key/pointer events through `TermPierApp::update`, then assert both
//! the real visible result and the registry dispatch observability
//! (`action_dispatch_log` / `action_executor_runs`).

mod b02_support;

use b02_support::{ServerConfig, TestSshServer};
use eframe::App;
use egui::{pos2, vec2, Context, Event, Key, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use termpier::app::widgets::{recorded_rect, recorded_rects, ui_rects};
use termpier::app::{default_application_action_registry, TermPierApp};
use termpier::cli::{CliOptions, RunConfig};
use termpier::config::ConfigState;
use termpier::demo::DEMO_HOST_A_ID;
use termpier::m1::actions::{
    ActionCondition, ActionConditionId, ActionContext, ActionDefinition, ActionGate, ActionId,
    ActionInvocation, ActionOutput, ActionRegistrationError, ActionRegistry, ActionResult,
    ActionResultKind, ActionTrigger, ActionTriggers, PermissionId, ShortcutChord,
    ShortcutDraftError, ShortcutKey, ShortcutViolation, MAX_SHORTCUTS_PER_ACTION,
};
use termpier::menu::{
    build_menu, menu_condition_ids, MenuAction, MenuContext, MenuEntry, MenuSection, MenuTarget,
};
use termpier::model::{EnvTag, GroupKind, Mode, Settings, SshHostDraft};
use termpier::shortcuts::{
    action_ids, route_key, FocusRegion, Key as RoutedKey, KeyInput, Platform, ShortcutAction,
};
use termpier::ssh::SftpEntryKind;
use termpier::workspace::Runtime;

struct Ui {
    ctx: Context,
    app: TermPierApp,
    frame: eframe::Frame,
    w: f32,
    h: f32,
    t: f64,
    labels: Vec<(String, Pos2)>,
    _dir: TempDir,
}

impl Ui {
    fn new(demo: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let run = RunConfig::from_options(&CliOptions {
            demo,
            data_dir: Some(dir.path().into()),
            ..Default::default()
        });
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
            _dir: dir,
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
        for _ in 0..12 {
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
                    self.labels.iter().rev().take(30).collect::<Vec<_>>()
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

    /// Locate a real H5 control through the shared `record_rect` log. The
    /// migrated gear/settings entry and vector controls have no painted text.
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

    /// Dialog buttons are recorded after the still-rendered background row.
    /// Use the last record to preserve the foreground modal click target.
    fn click_recorded_last(&mut self, key: &str) {
        let pos = recorded_rects(&self.ctx, key)
            .last()
            .unwrap_or_else(|| panic!("missing recorded rect {key}"))
            .center();
        self.click(pos, Btn::Primary);
    }

    fn text(&mut self, text: &str) {
        self.tick(vec![Event::Text(text.into())]);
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
                    self.labels.iter().rev().take(20).collect::<Vec<_>>()
                );
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    fn pump_server(&mut self, seconds: u64, mut predicate: impl FnMut() -> bool) {
        let started = Instant::now();
        loop {
            self.tick(vec![]);
            if predicate() {
                return;
            }
            if started.elapsed() > Duration::from_secs(seconds) {
                panic!("server did not reach expected state in {seconds}s");
            }
            std::thread::sleep(Duration::from_millis(15));
        }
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

fn id(raw: &str) -> ActionId {
    ActionId::new(raw).unwrap()
}

fn chord(raw: &str) -> ShortcutChord {
    ShortcutChord::parse(raw).unwrap()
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

fn input_for_chord(platform: Platform, chord: ShortcutChord, focus: FocusRegion) -> KeyInput {
    let key = match chord.key {
        ShortcutKey::Character(c) => RoutedKey::Char(c),
        ShortcutKey::Function(10) => RoutedKey::F10,
        other => panic!("unexpected test shortcut key: {other:?}"),
    };
    KeyInput {
        platform,
        key,
        ctrl: chord.ctrl,
        shift: chord.shift,
        alt: chord.alt,
        meta: chord.meta,
        focus,
        ime_composing: false,
    }
}

#[test]
fn registry_lists_only_implemented_actions_with_real_executors_and_platform_defaults() {
    let ui = Ui::new(true);
    let registry = ui.app.action_registry();
    let ids: Vec<&str> = registry.ids().map(ActionId::as_str).collect();
    assert_eq!(
        ids.len(),
        42,
        "7 shortcut/button actions + 1 workspace.close button action + 34 real menu-only actions"
    );
    assert_eq!(
        &ids[..7],
        [
            action_ids::SETTINGS_OPEN,
            action_ids::TERMINAL_NEW,
            action_ids::TERMINAL_CLOSE,
            action_ids::TERMINAL_COPY,
            action_ids::TERMINAL_PASTE,
            action_ids::TERMINAL_INTERRUPT,
            action_ids::CONTEXT_MENU_OPEN,
        ]
    );
    for action in registry.ids() {
        let definition = registry.get(action).unwrap();
        assert!(definition.has_executor(), "{action} needs a real executor");
        assert!(
            definition.supports(ActionTrigger::Shortcut)
                || definition.supports(ActionTrigger::Menu)
                || definition.supports(ActionTrigger::Button),
            "{action} must be reachable from a real entry"
        );
    }
    let menu_only: Vec<&ActionId> = registry
        .ids()
        .filter(|action| {
            let definition = registry.get(action).unwrap();
            !definition.supports(ActionTrigger::Shortcut)
                && !definition.supports(ActionTrigger::Button)
        })
        .collect();
    assert_eq!(menu_only.len(), 34);
    for action in menu_only {
        let definition = registry.get(action).unwrap();
        assert!(definition.supports(ActionTrigger::Menu));
        assert!(!definition.supports(ActionTrigger::Button));
    }
    let close_workspace = id(action_ids::WORKSPACE_CLOSE);
    let close_definition = registry.get(&close_workspace).unwrap();
    assert!(close_definition.has_executor());
    assert!(close_definition.supports(ActionTrigger::Button));
    assert!(!close_definition.supports(ActionTrigger::Shortcut));
    assert!(close_definition.supports(ActionTrigger::Menu));
    // The unimplemented find gesture cannot be registered, cannot be saved and
    // cannot be reached from any entry.
    assert_eq!(ShortcutAction::Find.action_id(), None);
    assert!(!registry.contains(&id("terminal.find")));
    for action in ShortcutAction::ALL {
        let registered = action.action_id().is_some_and(|id| registry.contains(&id));
        assert_eq!(
            registered,
            action != ShortcutAction::Find,
            "{action:?} registration mismatch"
        );
    }
    let new = id(action_ids::TERMINAL_NEW);
    let close = id(action_ids::TERMINAL_CLOSE);
    let settings = id(action_ids::SETTINGS_OPEN);
    assert!(registry.get(&new).unwrap().supports(ActionTrigger::Menu));
    assert!(registry.get(&close).unwrap().supports(ActionTrigger::Menu));
    assert!(registry
        .get(&settings)
        .unwrap()
        .supports(ActionTrigger::Button));
    assert!(!registry
        .get(&settings)
        .unwrap()
        .supports(ActionTrigger::Menu));
    assert!(registry.get(&new).unwrap().supports(ActionTrigger::Button));
    assert!(registry
        .get(&close)
        .unwrap()
        .supports(ActionTrigger::Button));
    for action in [
        action_ids::TERMINAL_COPY,
        action_ids::TERMINAL_PASTE,
        action_ids::TERMINAL_INTERRUPT,
    ] {
        let definition = registry.get(&id(action)).unwrap();
        assert!(
            !definition.supports(ActionTrigger::Button),
            "{action} has no migrated button entry and must not claim one"
        );
        assert!(!definition.supports(ActionTrigger::Menu));
    }
    let context_menu = registry.get(&id(action_ids::CONTEXT_MENU_OPEN)).unwrap();
    assert!(
        context_menu.supports(ActionTrigger::Button),
        "right-click / ⋯ context-menu openers now dispatch the registered action"
    );
    assert!(context_menu.supports(ActionTrigger::Shortcut));
    assert!(!context_menu.supports(ActionTrigger::Menu));
    // Defaults are real current chords on both platforms.
    let win_default = |action: ActionId| -> Vec<ShortcutChord> {
        registry
            .default_shortcuts_for(&action, Platform::WindowsLinux)
            .unwrap()
            .to_vec()
    };
    let mac_default = |action: ActionId| -> Vec<ShortcutChord> {
        registry
            .default_shortcuts_for(&action, Platform::MacOs)
            .unwrap()
            .to_vec()
    };
    assert_eq!(
        win_default(id(action_ids::SETTINGS_OPEN)),
        vec![chord("Ctrl+,")]
    );
    assert_eq!(
        win_default(id(action_ids::TERMINAL_NEW)),
        vec![chord("Ctrl+Shift+T")]
    );
    assert_eq!(
        win_default(id(action_ids::TERMINAL_CLOSE)),
        vec![chord("Ctrl+Shift+W"), chord("Ctrl+W")]
    );
    assert_eq!(
        win_default(id(action_ids::TERMINAL_COPY)),
        vec![chord("Ctrl+Shift+C")]
    );
    assert_eq!(
        win_default(id(action_ids::TERMINAL_PASTE)),
        vec![chord("Ctrl+Shift+V")]
    );
    assert_eq!(
        win_default(id(action_ids::TERMINAL_INTERRUPT)),
        vec![chord("Ctrl+C")]
    );
    assert_eq!(
        win_default(id(action_ids::CONTEXT_MENU_OPEN)),
        vec![chord("Shift+F10")]
    );
    assert_eq!(
        mac_default(id(action_ids::SETTINGS_OPEN)),
        vec![chord("Meta+,")]
    );
    assert_eq!(
        mac_default(id(action_ids::TERMINAL_NEW)),
        vec![chord("Meta+T")]
    );
    assert_eq!(
        mac_default(id(action_ids::TERMINAL_CLOSE)),
        vec![chord("Meta+W")]
    );
    assert_eq!(
        mac_default(id(action_ids::TERMINAL_COPY)),
        vec![chord("Meta+C")]
    );
    assert_eq!(
        mac_default(id(action_ids::TERMINAL_PASTE)),
        vec![chord("Meta+V")]
    );
    assert_eq!(
        mac_default(id(action_ids::TERMINAL_INTERRUPT)),
        vec![chord("Ctrl+C")]
    );
    assert_eq!(
        mac_default(id(action_ids::CONTEXT_MENU_OPEN)),
        vec![chord("Shift+F10")]
    );

    // Unimplemented actions are unknown/unavailable and cannot be registered
    // without a real executor.
    let unknown = registry.evaluate(
        &id("terminal.find"),
        ActionTrigger::Shortcut,
        &ActionContext::new(),
    );
    assert_eq!(unknown.gate, ActionGate::UnknownAction);
    assert!(!unknown.is_enabled());
    let outcome = registry.dispatch(
        &ActionInvocation::new(id("terminal.find"), ActionTrigger::Shortcut),
        &ActionContext::new(),
    );
    assert_eq!(outcome.result, ActionResult::UnknownAction);
    let mut standalone = ActionRegistry::new();
    let error = standalone
        .register(ActionDefinition::builder(id("terminal.find"), "终端查找").build())
        .unwrap_err();
    assert!(matches!(
        error,
        ActionRegistrationError::MissingExecutor(ref action) if action == &id("terminal.find")
    ));
}

#[test]
fn registered_defaults_match_the_real_routed_key_gestures_on_both_platforms() {
    let ui = Ui::new(true);
    let registry = ui.app.action_registry();
    let win_cases = [
        (
            action_ids::SETTINGS_OPEN,
            "Ctrl+,",
            FocusRegion::Other,
            ShortcutAction::OpenSettings,
        ),
        (
            action_ids::TERMINAL_NEW,
            "Ctrl+Shift+T",
            FocusRegion::Terminal,
            ShortcutAction::NewTerminal,
        ),
        (
            action_ids::TERMINAL_CLOSE,
            "Ctrl+Shift+W",
            FocusRegion::Terminal,
            ShortcutAction::CloseTab,
        ),
        (
            action_ids::TERMINAL_CLOSE,
            "Ctrl+W",
            FocusRegion::TextInput,
            ShortcutAction::CloseTab,
        ),
        (
            action_ids::TERMINAL_COPY,
            "Ctrl+Shift+C",
            FocusRegion::Terminal,
            ShortcutAction::CopyTerminalText,
        ),
        (
            action_ids::TERMINAL_PASTE,
            "Ctrl+Shift+V",
            FocusRegion::Terminal,
            ShortcutAction::PasteTerminalText,
        ),
        (
            action_ids::TERMINAL_INTERRUPT,
            "Ctrl+C",
            FocusRegion::Terminal,
            ShortcutAction::Interrupt,
        ),
        (
            action_ids::CONTEXT_MENU_OPEN,
            "Shift+F10",
            FocusRegion::Other,
            ShortcutAction::ContextMenu,
        ),
    ];
    for (action, raw, focus, routed) in win_cases {
        assert_eq!(
            route_key(input_for_chord(Platform::WindowsLinux, chord(raw), focus)),
            Some(routed),
            "{raw} must still route to {routed:?}"
        );
        assert_eq!(
            routed.action_id(),
            Some(id(action)),
            "{raw} action id mismatch"
        );
        assert!(
            registry
                .default_shortcuts_for(&id(action), Platform::WindowsLinux)
                .unwrap()
                .contains(&chord(raw)),
            "{raw} is routed but missing from the registry defaults"
        );
    }
    let mac_cases = [
        (
            action_ids::SETTINGS_OPEN,
            "Meta+,",
            FocusRegion::TextInput,
            ShortcutAction::OpenSettings,
        ),
        (
            action_ids::TERMINAL_NEW,
            "Meta+T",
            FocusRegion::Terminal,
            ShortcutAction::NewTerminal,
        ),
        (
            action_ids::TERMINAL_CLOSE,
            "Meta+W",
            FocusRegion::Terminal,
            ShortcutAction::CloseTab,
        ),
        (
            action_ids::TERMINAL_COPY,
            "Meta+C",
            FocusRegion::Terminal,
            ShortcutAction::CopyTerminalText,
        ),
        (
            action_ids::TERMINAL_PASTE,
            "Meta+V",
            FocusRegion::Terminal,
            ShortcutAction::PasteTerminalText,
        ),
        (
            action_ids::TERMINAL_INTERRUPT,
            "Ctrl+C",
            FocusRegion::Terminal,
            ShortcutAction::Interrupt,
        ),
        (
            action_ids::CONTEXT_MENU_OPEN,
            "Shift+F10",
            FocusRegion::Other,
            ShortcutAction::ContextMenu,
        ),
    ];
    for (action, raw, focus, routed) in mac_cases {
        assert_eq!(
            route_key(input_for_chord(Platform::MacOs, chord(raw), focus)),
            Some(routed),
            "{raw} must still route to {routed:?} on macOS"
        );
        assert_eq!(
            routed.action_id(),
            Some(id(action)),
            "{raw} action id mismatch"
        );
        assert!(
            registry
                .default_shortcuts_for(&id(action), Platform::MacOs)
                .unwrap()
                .contains(&chord(raw)),
            "{raw} is routed on macOS but missing from the registry defaults"
        );
    }
}

#[test]
fn real_keyboard_shortcut_dispatches_through_the_registered_executor_with_real_effect() {
    let mut ui = Ui::new(true);
    let settings = id(action_ids::SETTINGS_OPEN);
    assert_eq!(ui.app.action_executor_runs(&settings), 0);

    // Ctrl+, really opens the settings draft through the registered executor.
    ui.key(Key::Comma, ctrl_command());
    assert!(
        ui.visible("恢复默认设置…"),
        "settings did not open from the real shortcut; tail: {:?}",
        ui.labels.iter().rev().take(20).collect::<Vec<_>>()
    );
    {
        let last = ui.app.action_dispatch_log().last().unwrap();
        assert_eq!(last.action, settings);
        assert_eq!(last.trigger, ActionTrigger::Shortcut);
        assert_eq!(last.result, ActionResultKind::Executed);
    }
    assert_eq!(ui.app.action_executor_runs(&settings), 1);

    // Esc dismisses settings; the same shortcut dispatches a second time.
    ui.key(Key::Escape, Mods::default());
    assert!(!ui.visible("恢复默认设置…"));
    ui.key(Key::Comma, ctrl_command());
    assert!(ui.visible("恢复默认设置…"));
    assert_eq!(ui.app.action_executor_runs(&settings), 2);
    assert_eq!(
        ui.app
            .action_dispatch_log()
            .iter()
            .filter(|record| record.action == settings
                && record.trigger == ActionTrigger::Shortcut
                && record.result == ActionResultKind::Executed)
            .count(),
        2
    );

    // A second registered action (Ctrl+Shift+T) really duplicates the active
    // demo terminal, and its count/log prove it went through the registry.
    ui.key(Key::Escape, Mods::default());
    let new_terminal = id(action_ids::TERMINAL_NEW);
    assert_eq!(ui.app.action_executor_runs(&new_terminal), 0);
    ui.key(Key::T, ctrl_shift_command());
    assert!(
        ui.has("已复制终端"),
        "Ctrl+Shift+T did not duplicate the terminal; tail: {:?}",
        ui.labels.iter().rev().take(20).collect::<Vec<_>>()
    );
    {
        let last = ui.app.action_dispatch_log().last().unwrap();
        assert_eq!(last.action, new_terminal);
        assert_eq!(last.trigger, ActionTrigger::Shortcut);
        assert_eq!(last.result, ActionResultKind::Executed);
    }
    assert_eq!(ui.app.action_executor_runs(&new_terminal), 1);
}

#[test]
fn ime_composition_blocks_the_real_shortcut_and_the_registry_gate_agrees() {
    let mut ui = Ui::new(true);
    let settings = id(action_ids::SETTINGS_OPEN);
    ui.tick(vec![
        Event::Ime(egui::ImeEvent::Enabled),
        Event::Ime(egui::ImeEvent::Preedit("ni".into())),
    ]);
    ui.settle();

    // Candidate confirmation may deliver Ctrl+, (or any chord); while composing
    // the real shortcut must neither open settings nor reach the executor.
    ui.key(Key::Comma, ctrl_command());
    assert!(
        !ui.visible("恢复默认设置…"),
        "IME composition must suppress the real Ctrl+, shortcut"
    );
    assert!(
        ui.app.action_dispatch_log().is_empty(),
        "a suppressed shortcut must not be dispatched at all: {:?}",
        ui.app.action_dispatch_log()
    );
    assert_eq!(ui.app.action_executor_runs(&settings), 0);

    // The same gate exists inside the registry for both evaluation and dispatch.
    let composing = ActionContext::new().composing();
    let evaluation =
        ui.app
            .action_registry()
            .evaluate(&settings, ActionTrigger::Shortcut, &composing);
    assert_eq!(evaluation.gate, ActionGate::ImeComposing);
    assert!(!evaluation.is_enabled());
    let outcome = ui.app.action_registry().dispatch(
        &ActionInvocation::new(settings.clone(), ActionTrigger::Shortcut),
        &composing,
    );
    assert_eq!(outcome.result, ActionResult::SuppressedByIme);
    assert_eq!(
        ui.app.action_executor_runs(&settings),
        0,
        "a registry-suppressed dispatch must not run the executor"
    );

    // Leaving composition restores the normal gated shortcut path.
    ui.tick(vec![Event::Ime(egui::ImeEvent::Disabled)]);
    ui.settle();
    ui.key(Key::Comma, ctrl_command());
    assert!(ui.visible("恢复默认设置…"));
    assert_eq!(ui.app.action_executor_runs(&settings), 1);
    let last = ui.app.action_dispatch_log().last().unwrap();
    assert_eq!(last.action, settings);
    assert_eq!(last.result, ActionResultKind::Executed);
}

#[test]
fn menu_and_shortcut_use_the_same_registered_action_and_executor() {
    let mut ui = Ui::new(true);
    let new_terminal = id(action_ids::TERMINAL_NEW);
    let close_terminal = id(action_ids::TERMINAL_CLOSE);

    // Shared shortcut ids keep their MenuAction mapping; all real menu-only
    // actions now map to their own registered ids. Withdrawn DB menus stay None.
    assert_eq!(
        MenuAction::CopyTerminal {
            host_id: "host-a".into()
        }
        .action_id(),
        Some(new_terminal.clone())
    );
    assert_eq!(
        MenuAction::CloseTerminal {
            host_id: "host-a".into(),
            terminal_id: "term-1".into(),
        }
        .action_id(),
        Some(close_terminal.clone())
    );
    assert_eq!(
        MenuAction::ClearTerminal {
            host_id: "host-a".into(),
            terminal_id: "term-1".into(),
        }
        .action_id(),
        Some(id(action_ids::TERMINAL_CLEAR))
    );
    assert_eq!(MenuAction::AddDbConfig { group_id: None }.action_id(), None);

    // Both triggers evaluate the same definition to the same gate.
    let plain = ActionContext::new();
    let registry = ui.app.action_registry();
    for action in [&new_terminal, &close_terminal] {
        let shortcut = registry.evaluate(action, ActionTrigger::Shortcut, &plain);
        let menu = registry.evaluate(action, ActionTrigger::Menu, &plain);
        assert_eq!(shortcut.gate, ActionGate::Ready);
        assert_eq!(shortcut.gate, menu.gate);
        assert_eq!(shortcut.is_enabled(), menu.is_enabled());
    }

    // Open the active terminal menu through the real 页签 button and click 复制终端.
    let tab_button = find_tab_menu_button(&ui);
    ui.click(tab_button, Btn::Primary);
    assert!(
        ui.visible("复制终端"),
        "terminal tab menu did not open; tail: {:?}",
        ui.labels.iter().rev().take(30).collect::<Vec<_>>()
    );
    ui.left_exact("复制终端");
    {
        let last = ui.app.action_dispatch_log().last().unwrap();
        assert_eq!(last.action, new_terminal);
        assert_eq!(last.trigger, ActionTrigger::Menu);
        assert_eq!(last.result, ActionResultKind::Executed);
    }
    assert_eq!(ui.app.action_executor_runs(&new_terminal), 1);
    assert!(
        ui.has("已复制终端：在同一主机内新建独立页签"),
        "menu copy terminal did not perform its real effect; tail: {:?}",
        ui.labels.iter().rev().take(20).collect::<Vec<_>>()
    );

    // The keyboard shortcut increments the same executor counter of the same
    // action; only the recorded trigger differs.
    ui.key(Key::T, ctrl_shift_command());
    assert_eq!(ui.app.action_executor_runs(&new_terminal), 2);
    {
        let last = ui.app.action_dispatch_log().last().unwrap();
        assert_eq!(last.action, new_terminal);
        assert_eq!(last.trigger, ActionTrigger::Shortcut);
        assert_eq!(last.result, ActionResultKind::Executed);
    }

    // Close two tabs: first through the 页签 menu, then through Ctrl+Shift+W
    // with real terminal focus. Both reach the same terminal.close executor.
    let tab_button = find_tab_menu_button(&ui);
    ui.click(tab_button, Btn::Primary);
    assert!(
        ui.visible("关闭当前页"),
        "tab close entry must stay reachable"
    );
    ui.left_exact("关闭当前页");
    {
        let last = ui.app.action_dispatch_log().last().unwrap();
        assert_eq!(last.action, close_terminal);
        assert_eq!(last.trigger, ActionTrigger::Menu);
        assert_eq!(last.result, ActionResultKind::Executed);
    }
    assert_eq!(ui.app.action_executor_runs(&close_terminal), 1);
    assert!(ui.has("已关闭页签"));

    ui.click(pos2(660.0, 500.0), Btn::Primary);
    ui.key(Key::W, ctrl_shift_command());
    assert_eq!(ui.app.action_executor_runs(&close_terminal), 2);
    {
        let last = ui.app.action_dispatch_log().last().unwrap();
        assert_eq!(last.action, close_terminal);
        assert_eq!(last.trigger, ActionTrigger::Shortcut);
        assert_eq!(last.result, ActionResultKind::Executed);
    }
    assert!(ui.has("已关闭当前页签"));
}

#[test]
fn shortcut_draft_from_the_app_registry_detects_global_conflicts_and_enforces_binding_rules() {
    let ui = Ui::new(true);
    let registry = ui.app.action_registry();
    for platform in [Platform::WindowsLinux, Platform::MacOs] {
        let draft = registry.shortcut_draft(platform);
        assert!(
            draft.conflict_free(),
            "registered defaults conflict on {}: {:?}",
            platform.label(),
            draft.conflicts()
        );
        let shortcut_capable = registry
            .ids()
            .filter(|action| {
                registry
                    .get(action)
                    .unwrap()
                    .supports(ActionTrigger::Shortcut)
            })
            .count();
        assert_eq!(shortcut_capable, 7);
        assert_eq!(draft.action_ids().count(), shortcut_capable);
        assert!(draft
            .action_ids()
            .all(|action| action.as_str() != "terminal.find"));
        let (conflict_chord, other_action) = match platform {
            Platform::WindowsLinux => (chord("Ctrl+,"), id(action_ids::TERMINAL_COPY)),
            Platform::MacOs => (chord("Meta+C"), id(action_ids::TERMINAL_PASTE)),
        };
        let mut conflicting = draft.clone();
        conflicting
            .add_binding(&other_action, conflict_chord)
            .unwrap();
        let conflicts = conflicting.conflicts();
        assert_eq!(conflicts.len(), 1, "{conflicts:?}");
        assert_eq!(conflicts[0].chord, conflict_chord);
        assert_eq!(conflicts[0].platform, platform);
        assert!(conflicts[0].actions.contains(&other_action));
        assert!(!conflicting.conflict_free());
        // Removing the newly added binding restores the conflict-free draft.
        conflicting
            .remove_binding(&other_action, &conflict_chord)
            .unwrap();
        assert!(conflicting.conflict_free());
        // Defaults in the registry were never mutated by draft edits.
        assert!(registry
            .default_shortcuts_for(&other_action, platform)
            .unwrap()
            .iter()
            .all(|bound| *bound != conflict_chord));
    }

    let mut draft = registry.shortcut_draft(Platform::WindowsLinux);
    let copy = id(action_ids::TERMINAL_COPY);
    assert_eq!(draft.binding_count(&copy), 1);
    for raw in ["Ctrl+Shift+X", "Ctrl+Shift+Y", "Ctrl+Shift+Z"] {
        draft.add_binding(&copy, chord(raw)).unwrap();
    }
    assert_eq!(draft.binding_count(&copy), MAX_SHORTCUTS_PER_ACTION);
    let limit = draft.add_binding(&copy, chord("Ctrl+Shift+Q")).unwrap_err();
    assert!(
        matches!(limit, ShortcutDraftError::BindingLimitReached { limit, .. } if limit == MAX_SHORTCUTS_PER_ACTION),
        "unexpected binding-limit error: {limit:?}"
    );
    let plain = draft
        .add_binding(&copy, ShortcutChord::new(ShortcutKey::Character('q')))
        .unwrap_err();
    assert!(
        matches!(
            plain,
            ShortcutDraftError::InvalidChord {
                violation: ShortcutViolation::ModifierRequired,
                ..
            }
        ),
        "unexpected plain-key error: {plain:?}"
    );
}

#[test]
fn unimplemented_find_is_not_registered_or_savable_and_keeps_its_honest_notice() {
    let mut ui = Ui::new(true);
    // Make the terminal body focused so Ctrl+Shift+F is classified on Windows/Linux.
    ui.click(pos2(660.0, 500.0), Btn::Primary);
    ui.key(Key::F, ctrl_shift_command());
    assert!(
        ui.has("终端查找尚未实现"),
        "the honest not-implemented notice must be preserved; tail: {:?}",
        ui.labels.iter().rev().take(20).collect::<Vec<_>>()
    );
    assert!(
        ui.app.action_dispatch_log().is_empty(),
        "an unimplemented gesture must not go through an executor: {:?}",
        ui.app.action_dispatch_log()
    );
    assert!(!ui.app.action_registry().contains(&id("terminal.find")));
    let draft = ui
        .app
        .action_registry()
        .shortcut_draft(Platform::WindowsLinux);
    assert!(draft
        .action_ids()
        .all(|action| action.as_str() != "terminal.find"));
    // Dispatching the missing action directly is rejected and runs nothing.
    let outcome = ui.app.action_registry().dispatch(
        &ActionInvocation::new(id("terminal.find"), ActionTrigger::Shortcut),
        &ActionContext::new(),
    );
    assert_eq!(outcome.result, ActionResult::UnknownAction);
    assert_eq!(outcome.kind(), ActionResultKind::UnknownAction);
}

fn find_menu_entry<'a>(sections: &'a [MenuSection], label: &str) -> &'a MenuEntry {
    sections
        .iter()
        .flatten()
        .find(|entry| entry.label == label)
        .unwrap_or_else(|| panic!("missing menu entry {label}"))
}

fn find_tab_menu_button(ui: &Ui) -> Pos2 {
    // H5 real SSH tab bar records this control. The demo terminal still uses
    // its legacy painted text button; keep the text fallback only for it.
    if let Some(rect) = recorded_rect(&ui.ctx, "terminal.tabs.menu") {
        return rect.center();
    }
    ui.labels
        .iter()
        .find(|(text, pos)| text == "页签" && pos.x > 256.0 && pos.x < 1160.0)
        .unwrap_or_else(|| {
            panic!(
                "missing terminal tab menu button; visible tail: {:?}",
                ui.labels.iter().rev().take(30).collect::<Vec<_>>()
            )
        })
        .1
}

/// The terminal body ⋯ is now the shared frameless more_button (vector).
/// Files/System also draw that control, so keep the old geometry restriction
/// to the center terminal pane and select its recorded 更多操作 hit rect.
fn find_terminal_more_button(ui: &Ui) -> Pos2 {
    if let Some(entry) = ui_rects(&ui.ctx)
        .into_iter()
        .filter(|entry| entry.key == "更多操作")
        .find(|entry| entry.rect.center().x > 300.0 && entry.rect.center().x < 1100.0)
    {
        return entry.rect.center();
    }
    ui.labels
        .iter()
        .find(|(text, pos)| text == "⋯" && pos.x > 300.0 && pos.x < 1100.0)
        .unwrap_or_else(|| {
            panic!(
                "missing terminal ⋯ button; visible tail: {:?}",
                ui.labels.iter().rev().take(30).collect::<Vec<_>>()
            )
        })
        .1
}

/// Real SSH tabs record terminal.tab.new; the demo tab bar still paints ＋.
fn find_terminal_tab_new_button(ui: &Ui) -> Pos2 {
    if let Some(rect) = recorded_rect(&ui.ctx, "terminal.tab.new") {
        return rect.center();
    }
    ui.find_exact("＋")
}

/// Real SSH tabs record terminal.tab.close:{id}; the demo tab bar still paints
/// ×. Pick the last tab (the same captured-tab semantics as the old helper).
fn find_last_terminal_tab_close(ui: &Ui) -> Pos2 {
    if let Some(rect) = ui_rects(&ui.ctx)
        .into_iter()
        .rev()
        .find(|entry| entry.key.starts_with("terminal.tab.close:"))
        .map(|entry| entry.rect)
    {
        return rect.center();
    }
    ui.labels
        .iter()
        .rev()
        .find(|(text, _)| text == "×")
        .unwrap_or_else(|| {
            panic!(
                "missing terminal tab close button; visible tail: {:?}",
                ui.labels.iter().rev().take(30).collect::<Vec<_>>()
            )
        })
        .1
}

/// Pure menu-model fixture: a demo workspace with one terminal and a
/// `MenuContext` whose shared-action gate can be supplied by the test.
struct MenuFixture {
    config: ConfigState,
    runtime: Runtime,
    settings: Settings,
    terminal_id: String,
}

impl MenuFixture {
    fn demo() -> Self {
        let config = ConfigState::default();
        let mut runtime = Runtime::new();
        runtime.ensure_demo_workspace(DEMO_HOST_A_ID);
        let terminal_id = runtime
            .workspace(DEMO_HOST_A_ID)
            .and_then(|ws| ws.active_terminal.clone())
            .expect("demo workspace must have an active terminal");
        Self {
            config,
            runtime,
            settings: Settings::default(),
            terminal_id,
        }
    }

    fn context<'a>(
        &'a self,
        registry: Option<&'a ActionRegistry>,
        action_context: ActionContext,
    ) -> MenuContext<'a> {
        MenuContext {
            active_mode: Mode::Ssh,
            active_host: Some(DEMO_HOST_A_ID),
            demo: true,
            config: &self.config,
            runtime: &self.runtime,
            settings: &self.settings,
            platform: Platform::WindowsLinux,
            has_remote_clipboard: false,
            action_registry: registry,
            action_context,
        }
    }

    fn terminal_tab_target(&self) -> MenuTarget {
        MenuTarget::TerminalTab {
            host_id: DEMO_HOST_A_ID.into(),
            terminal_id: self.terminal_id.clone(),
        }
    }

    /// Non-demo (real) menu context sharing the same runtime workspace, for
    /// RealFileRow/RealFileBlank target-condition tests.
    fn real_file_context<'a>(
        &'a self,
        registry: Option<&'a ActionRegistry>,
        has_remote_clipboard: bool,
    ) -> MenuContext<'a> {
        MenuContext {
            active_mode: Mode::Ssh,
            active_host: Some(DEMO_HOST_A_ID),
            demo: false,
            config: &self.config,
            runtime: &self.runtime,
            settings: &self.settings,
            platform: Platform::WindowsLinux,
            has_remote_clipboard,
            action_registry: registry,
            action_context: ActionContext::new(),
        }
    }
}

#[test]
fn settings_button_dispatches_the_same_registered_action_and_respects_the_shared_gate() {
    let mut ui = Ui::new(true);
    let settings = id(action_ids::SETTINGS_OPEN);

    // The real toolbar 设置 button goes through ActionTrigger::Button and the
    // same registered executor as Ctrl+,.
    ui.click_recorded("设置");
    assert!(
        ui.visible("恢复默认设置…"),
        "settings button did not open the window; tail: {:?}",
        ui.labels.iter().rev().take(24).collect::<Vec<_>>()
    );
    {
        let last = ui.app.action_dispatch_log().last().unwrap();
        assert_eq!(last.action, settings);
        assert_eq!(last.trigger, ActionTrigger::Button);
        assert_eq!(last.result, ActionResultKind::Executed);
    }
    assert_eq!(ui.app.action_executor_runs(&settings), 1);

    // Esc dismisses the window (no action); the keyboard shortcut increments the
    // same executor counter of the same registered action.
    ui.key(Key::Escape, Mods::default());
    assert!(!ui.visible("恢复默认设置…"));
    ui.key(Key::Comma, ctrl_command());
    assert!(ui.visible("恢复默认设置…"));
    assert_eq!(ui.app.action_executor_runs(&settings), 2);
    {
        let last = ui.app.action_dispatch_log().last().unwrap();
        assert_eq!(last.action, settings);
        assert_eq!(last.trigger, ActionTrigger::Shortcut);
        assert_eq!(last.result, ActionResultKind::Executed);
    }
    ui.key(Key::Escape, Mods::default());

    // While an IME is composing, clicking the real button is suppressed by the
    // registry gate: no settings window and no executor run.
    ui.tick(vec![
        Event::Ime(egui::ImeEvent::Enabled),
        Event::Ime(egui::ImeEvent::Preedit("ni".into())),
    ]);
    ui.settle();
    ui.click_recorded("设置");
    assert!(
        !ui.visible("恢复默认设置…"),
        "IME composition must suppress the settings button"
    );
    assert_eq!(ui.app.action_executor_runs(&settings), 2);
    {
        let last = ui.app.action_dispatch_log().last().unwrap();
        assert_eq!(last.action, settings);
        assert_eq!(last.trigger, ActionTrigger::Button);
        assert_eq!(last.result, ActionResultKind::SuppressedByIme);
    }
    ui.tick(vec![Event::Ime(egui::ImeEvent::Disabled)]);
    ui.settle();
    ui.click_recorded("设置");
    assert!(ui.visible("恢复默认设置…"));
    assert_eq!(ui.app.action_executor_runs(&settings), 3);
    assert_eq!(
        ui.app.action_dispatch_log().last().unwrap().result,
        ActionResultKind::Executed
    );
}

#[test]
fn terminal_tab_buttons_dispatch_the_registered_new_and_close_executors() {
    let mut ui = Ui::new(true);
    let new_terminal = id(action_ids::TERMINAL_NEW);
    let close_terminal = id(action_ids::TERMINAL_CLOSE);

    // Tab-bar "+" button → terminal.new (Button trigger).
    ui.click(find_terminal_tab_new_button(&ui), Btn::Primary);
    assert!(
        ui.has("已复制终端：新建独立页签"),
        "the tab + button did not duplicate a terminal; tail: {:?}",
        ui.labels.iter().rev().take(24).collect::<Vec<_>>()
    );
    {
        let last = ui.app.action_dispatch_log().last().unwrap();
        assert_eq!(last.action, new_terminal);
        assert_eq!(last.trigger, ActionTrigger::Button);
        assert_eq!(last.result, ActionResultKind::Executed);
    }
    assert_eq!(ui.app.action_executor_runs(&new_terminal), 1);

    // Tab "×" button closes the captured tab through terminal.close.
    ui.click(find_last_terminal_tab_close(&ui), Btn::Primary);
    assert_eq!(ui.app.action_executor_runs(&close_terminal), 1);
    {
        let last = ui.app.action_dispatch_log().last().unwrap();
        assert_eq!(last.action, close_terminal);
        assert_eq!(last.trigger, ActionTrigger::Button);
        assert_eq!(last.result, ActionResultKind::Executed);
    }
    assert!(ui.has("已关闭页签"));

    // Closing the last tab empties the workspace and exposes the empty-state
    // "＋ 新建终端" button; it dispatches the same terminal.new action.
    ui.click(find_last_terminal_tab_close(&ui), Btn::Primary);
    assert_eq!(ui.app.action_executor_runs(&close_terminal), 2);
    assert!(
        ui.visible("＋ 新建终端"),
        "empty terminal state missing; tail: {:?}",
        ui.labels.iter().rev().take(30).collect::<Vec<_>>()
    );
    ui.left_exact("＋ 新建终端");
    assert_eq!(ui.app.action_executor_runs(&new_terminal), 2);
    {
        let last = ui.app.action_dispatch_log().last().unwrap();
        assert_eq!(last.action, new_terminal);
        assert_eq!(last.trigger, ActionTrigger::Button);
        assert_eq!(last.result, ActionResultKind::Executed);
    }
    assert!(ui.has("已新建终端页签"));

    // The keyboard shortcut shares the same executor counter.
    ui.key(Key::T, ctrl_shift_command());
    assert_eq!(ui.app.action_executor_runs(&new_terminal), 3);
    let last = ui.app.action_dispatch_log().last().unwrap();
    assert_eq!(last.action, new_terminal);
    assert_eq!(last.trigger, ActionTrigger::Shortcut);
    assert_eq!(last.result, ActionResultKind::Executed);
}

#[test]
fn menu_shared_entries_follow_the_registry_ime_gate_and_disabled_click_is_inert() {
    let mut ui = Ui::new(true);
    let new_terminal = id(action_ids::TERMINAL_NEW);
    let context_menu = id(action_ids::CONTEXT_MENU_OPEN);

    // Open the real terminal tab menu first. Pointer openers are dispatched
    // through the registered context_menu.open action with the Button trigger.
    let tab_button = find_tab_menu_button(&ui);
    ui.click(tab_button, Btn::Primary);
    assert!(
        ui.visible("复制终端"),
        "terminal tab menu did not open; tail: {:?}",
        ui.labels.iter().rev().take(30).collect::<Vec<_>>()
    );
    assert_eq!(ui.app.action_executor_runs(&context_menu), 1);
    {
        let last = ui.app.action_dispatch_log().last().unwrap();
        assert_eq!(last.action, context_menu);
        assert_eq!(last.trigger, ActionTrigger::Button);
        assert_eq!(last.result, ActionResultKind::Executed);
    }
    let log_before_compose = ui.app.action_dispatch_log().len();

    // Start composing while the menu is open: build_menu re-evaluates the
    // shared entries through the registry and disables them with a reason.
    ui.tick(vec![
        Event::Ime(egui::ImeEvent::Enabled),
        Event::Ime(egui::ImeEvent::Preedit("ni".into())),
    ]);
    ui.settle();
    assert!(ui.visible("复制终端"));
    assert!(
        ui.has("输入法组词中"),
        "registry IME gate must disable the shared menu entry; tail: {:?}",
        ui.labels.iter().rev().take(30).collect::<Vec<_>>()
    );
    // The disabled entry is inert: clicking it never dispatches or runs an executor.
    let copy_pos = ui
        .labels
        .iter()
        .rev()
        .find(|(text, _)| text == "复制终端")
        .unwrap()
        .1;
    ui.click(copy_pos, Btn::Primary);
    assert_eq!(ui.app.action_executor_runs(&new_terminal), 0);
    assert_eq!(
        ui.app.action_dispatch_log().len(),
        log_before_compose,
        "a disabled menu entry must not dispatch: {:?}",
        ui.app.action_dispatch_log()
    );

    // Leaving composition re-evaluates the still-open menu through the registry.
    ui.tick(vec![Event::Ime(egui::ImeEvent::Disabled)]);
    ui.settle();
    ui.left_exact("复制终端");
    assert_eq!(ui.app.action_executor_runs(&new_terminal), 1);
    {
        let last = ui.app.action_dispatch_log().last().unwrap();
        assert_eq!(last.action, new_terminal);
        assert_eq!(last.trigger, ActionTrigger::Menu);
        assert_eq!(last.result, ActionResultKind::Executed);
    }
    assert!(ui.has("已复制终端：在同一主机内新建独立页签"));
}

#[test]
fn menu_shared_entries_take_permission_confirmation_unavailable_and_missing_registry_from_the_gate()
{
    let fixture = MenuFixture::demo();
    let target = fixture.terminal_tab_target();
    let new_terminal = id(action_ids::TERMINAL_NEW);

    // 1) PermissionDenied comes from registry.evaluate; granting the capability
    // in the ActionContext makes the same registry entry ready again.
    {
        let permission = PermissionId::new("terminal.create").unwrap();
        let mut registry = ActionRegistry::new();
        registry
            .register(
                ActionDefinition::builder(new_terminal.clone(), "同主机新终端")
                    .executor(|_| Ok(ActionOutput::new("ok")))
                    .require_permission(permission.clone())
                    .build(),
            )
            .unwrap();
        let denied = fixture.context(Some(&registry), ActionContext::new());
        let sections = build_menu(&target, &denied);
        let entry = find_menu_entry(&sections, "复制终端");
        assert!(
            !entry.enabled,
            "permission-denied shared entry must be disabled"
        );
        assert!(entry.action.is_none(), "a disabled entry must be inert");
        let reason = entry.reason.as_deref().unwrap_or("");
        assert!(reason.contains("权限不足"), "{reason}");
        assert!(reason.contains("terminal.create"), "{reason}");
        // terminal.close is not registered in this partial registry: the gate
        // reports it as unavailable instead of using a private fallback path.
        let close_entry = find_menu_entry(&sections, "关闭当前页");
        assert!(!close_entry.enabled && close_entry.action.is_none());
        assert!(close_entry
            .reason
            .as_deref()
            .unwrap_or("")
            .contains("未注册"));

        let granted = fixture.context(Some(&registry), ActionContext::new().grant(permission));
        let sections = build_menu(&target, &granted);
        let entry = find_menu_entry(&sections, "复制终端");
        assert!(entry.enabled);
        assert_eq!(
            entry.action,
            Some(MenuAction::CopyTerminal {
                host_id: DEMO_HOST_A_ID.into()
            })
        );
    }

    // 2) ConfirmationRequired without a confirmation dialog adapter: the menu
    // entry is disabled with an explicit reason, and a bare registry dispatch
    // never runs the executor or pretends the action was confirmed.
    {
        let runs = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&runs);
        let mut registry = ActionRegistry::new();
        registry
            .register(
                ActionDefinition::builder(new_terminal.clone(), "同主机新终端")
                    .executor(move |_| {
                        counter.fetch_add(1, Ordering::SeqCst);
                        Ok(ActionOutput::new("ok"))
                    })
                    .requires_confirmation()
                    .build(),
            )
            .unwrap();
        let pending = fixture.context(Some(&registry), ActionContext::new());
        let sections = build_menu(&target, &pending);
        let entry = find_menu_entry(&sections, "复制终端");
        assert!(
            !entry.enabled,
            "a confirmation-required entry needs a confirmation adapter first"
        );
        assert!(entry.action.is_none());
        let reason = entry.reason.clone().unwrap_or_default();
        assert!(
            reason.contains("需要确认") && reason.contains("尚未接入"),
            "{reason}"
        );
        let outcome = registry.dispatch(
            &ActionInvocation::new(new_terminal.clone(), ActionTrigger::Menu),
            &ActionContext::new(),
        );
        assert!(matches!(
            outcome.result,
            ActionResult::ConfirmationRequired { .. }
        ));
        assert_eq!(
            runs.load(Ordering::SeqCst),
            0,
            "unconfirmed dispatch must not run the executor"
        );
    }

    // 3) Dynamic Unavailable reason and IME composition come from evaluate.
    {
        let mut registry = ActionRegistry::new();
        registry
            .register(
                ActionDefinition::builder(new_terminal.clone(), "同主机新终端")
                    .executor(|_| Ok(ActionOutput::new("ok")))
                    .available_when(|_| Err("演示模式下禁用".to_string()))
                    .build(),
            )
            .unwrap();
        let unavailable = fixture.context(Some(&registry), ActionContext::new());
        let sections = build_menu(&target, &unavailable);
        let entry = find_menu_entry(&sections, "复制终端");
        assert!(!entry.enabled && entry.action.is_none());
        assert_eq!(entry.reason.as_deref(), Some("演示模式下禁用"));

        let composing = fixture.context(Some(&registry), ActionContext::new().composing());
        let sections = build_menu(&target, &composing);
        let entry = find_menu_entry(&sections, "复制终端");
        assert!(!entry.enabled && entry.action.is_none());
        assert!(
            entry.reason.as_deref().unwrap_or("").contains("输入法组词"),
            "{:?}",
            entry.reason
        );
    }

    // 4) No wired registry is conservative for every registered menu entry,
    // including the menu-only actions registered in the application registry.
    let no_registry = fixture.context(None, ActionContext::new());
    let sections = build_menu(&target, &no_registry);
    let entry = find_menu_entry(&sections, "复制终端");
    assert!(!entry.enabled && entry.action.is_none());
    assert!(entry
        .reason
        .as_deref()
        .unwrap_or("")
        .contains("动作注册表未接入"));
    let rename = find_menu_entry(&sections, "重命名页签…");
    assert!(!rename.enabled && rename.action.is_none());
    assert!(rename
        .reason
        .as_deref()
        .unwrap_or("")
        .contains("动作注册表未接入"));
}

#[test]
fn shared_menu_action_triggers_are_declared_for_every_migrated_entry() {
    let ui = Ui::new(true);
    let registry = ui.app.action_registry();
    let new_terminal = id(action_ids::TERMINAL_NEW);
    let close_terminal = id(action_ids::TERMINAL_CLOSE);
    for action in [&new_terminal, &close_terminal] {
        let definition = registry.get(action).unwrap();
        for trigger in [
            ActionTrigger::Shortcut,
            ActionTrigger::Menu,
            ActionTrigger::Button,
        ] {
            assert!(
                definition.supports(trigger),
                "{action} must support the migrated {trigger} entry"
            );
        }
    }
    let settings = registry.get(&id(action_ids::SETTINGS_OPEN)).unwrap();
    assert!(settings.supports(ActionTrigger::Shortcut));
    assert!(settings.supports(ActionTrigger::Button));
    assert!(!settings.supports(ActionTrigger::Menu));
    let context_menu = registry.get(&id(action_ids::CONTEXT_MENU_OPEN)).unwrap();
    assert!(context_menu.supports(ActionTrigger::Shortcut));
    assert!(context_menu.supports(ActionTrigger::Button));
    assert!(!context_menu.supports(ActionTrigger::Menu));
    let _ = ActionTriggers::ALL;
}

#[test]
fn pointer_context_menu_openers_dispatch_the_registered_action_and_follow_the_ime_gate() {
    let mut ui = Ui::new(true);
    let context_menu = id(action_ids::CONTEXT_MENU_OPEN);
    assert_eq!(ui.app.action_executor_runs(&context_menu), 0);

    // The terminal ⋯ button (terminal.rs) used to call open_menu directly; it
    // now dispatches context_menu.open with the captured TerminalBody target.
    let more = find_terminal_more_button(&ui);
    ui.click(more, Btn::Primary);
    assert!(
        ui.visible("清屏"),
        "terminal ⋯ menu did not open; tail: {:?}",
        ui.labels.iter().rev().take(30).collect::<Vec<_>>()
    );
    assert_eq!(ui.app.action_executor_runs(&context_menu), 1);
    {
        let last = ui.app.action_dispatch_log().last().unwrap();
        assert_eq!(last.action, context_menu);
        assert_eq!(last.trigger, ActionTrigger::Button);
        assert_eq!(last.result, ActionResultKind::Executed);
    }
    ui.key(Key::Escape, Mods::default());
    assert!(!ui.visible("清屏"));

    // Right-click on a demo file row (files.rs, a module that was not edited)
    // goes through the same central open_menu dispatch.
    let row = ui.find_exact("README.md");
    ui.click(row, Btn::Secondary);
    assert!(
        ui.visible("只读预览（演示）"),
        "file row context menu did not open; tail: {:?}",
        ui.labels.iter().rev().take(30).collect::<Vec<_>>()
    );
    assert_eq!(ui.app.action_executor_runs(&context_menu), 2);
    {
        let last = ui.app.action_dispatch_log().last().unwrap();
        assert_eq!(last.action, context_menu);
        assert_eq!(last.trigger, ActionTrigger::Button);
        assert_eq!(last.result, ActionResultKind::Executed);
    }
    ui.key(Key::Escape, Mods::default());
    assert!(!ui.visible("只读预览（演示）"));

    // Shift+F10 still dispatches the same action as a Shortcut trigger.
    ui.key(
        Key::F10,
        Mods {
            shift: true,
            ..Mods::default()
        },
    );
    assert!(
        ui.visible("复制终端") || ui.visible("关闭当前页"),
        "Shift+F10 did not open the active object menu; tail: {:?}",
        ui.labels.iter().rev().take(30).collect::<Vec<_>>()
    );
    assert_eq!(ui.app.action_executor_runs(&context_menu), 3);
    {
        let last = ui.app.action_dispatch_log().last().unwrap();
        assert_eq!(last.action, context_menu);
        assert_eq!(last.trigger, ActionTrigger::Shortcut);
        assert_eq!(last.result, ActionResultKind::Executed);
    }
    ui.key(Key::Escape, Mods::default());

    // While an IME is composing, every pointer opener shares the same registry
    // gate: no menu is captured and the dispatch is recorded as SuppressedByIme.
    ui.tick(vec![
        Event::Ime(egui::ImeEvent::Enabled),
        Event::Ime(egui::ImeEvent::Preedit("ni".into())),
    ]);
    ui.settle();
    let log_before = ui.app.action_dispatch_log().len();
    let more = find_terminal_more_button(&ui);
    ui.click(more, Btn::Primary);
    assert!(
        !ui.visible("清屏"),
        "IME composition must suppress the ⋯ pointer menu opener"
    );
    assert_eq!(ui.app.action_executor_runs(&context_menu), 3);
    assert_eq!(ui.app.action_dispatch_log().len(), log_before + 1);
    {
        let last = ui.app.action_dispatch_log().last().unwrap();
        assert_eq!(last.action, context_menu);
        assert_eq!(last.trigger, ActionTrigger::Button);
        assert_eq!(last.result, ActionResultKind::SuppressedByIme);
    }
    let tab_button = find_tab_menu_button(&ui);
    ui.click(tab_button, Btn::Primary);
    assert!(
        !ui.visible("复制终端"),
        "IME composition must suppress the 页签 pointer menu opener"
    );
    assert_eq!(ui.app.action_dispatch_log().len(), log_before + 2);
    assert_eq!(
        ui.app.action_dispatch_log().last().unwrap().result,
        ActionResultKind::SuppressedByIme
    );

    // Ending composition makes the same pointer entry work again.
    ui.tick(vec![Event::Ime(egui::ImeEvent::Disabled)]);
    ui.settle();
    ui.click(find_tab_menu_button(&ui), Btn::Primary);
    assert!(ui.visible("复制终端"));
    assert_eq!(ui.app.action_executor_runs(&context_menu), 4);
    let last = ui.app.action_dispatch_log().last().unwrap();
    assert_eq!(last.action, context_menu);
    assert_eq!(last.trigger, ActionTrigger::Button);
    assert_eq!(last.result, ActionResultKind::Executed);
}

#[test]
fn real_ssh_terminal_buttons_dispatch_registered_actions_and_close_captured_tab() {
    let server = TestSshServer::start(ServerConfig::default());
    let mut ui = Ui::new(false);
    let new_action = id(action_ids::TERMINAL_NEW);
    let close_action = id(action_ids::TERMINAL_CLOSE);

    // Connect a real (in-process test-double) SSH workspace through the real dialogs.
    ui.click_recorded("新建 SSH 连接");
    ui.text("qa-real");
    ui.left_exact("例如：192.0.2.10 或 api.internal");
    ui.text("127.0.0.1");
    let port_pos = ui.find_exact("22");
    ui.click(port_pos, Btn::Primary);
    ui.replace_text(&server.port.to_string());
    ui.left_exact("例如：dev");
    ui.text("dev");
    ui.click_recorded("保存主机");
    ui.pump(5, |ui| ui.visible("连接"));
    ui.click_recorded("连接");
    assert!(ui.has("SSH 登录"), "password prompt should open");
    ui.left_exact("输入 SSH 口令");
    ui.text("test-secret");
    ui.click_recorded_last("连接");
    ui.pump(5, |ui| ui.visible("首次连接：确认主机密钥"));
    ui.left_exact("接受并继续");
    ui.pump_server(6, || server.snapshot().shell_requests == 1);
    ui.pump(5, |ui| ui.visible("终端 1"));
    ui.settle();
    assert_eq!(
        ui.app.action_executor_runs(&new_action),
        0,
        "the automatic initial terminal is not a terminal.new button entry"
    );
    assert_eq!(ui.app.action_executor_runs(&close_action), 0);

    // The real SSH tab-bar "＋" button dispatches the registered terminal.new
    // action (Button trigger) and opens exactly one new channel/PTY/shell.
    ui.click(find_terminal_tab_new_button(&ui), Btn::Primary);
    ui.pump_server(6, || server.snapshot().channel_opens == 2);
    ui.pump(5, |ui| ui.visible("终端 2"));
    ui.settle();
    assert_eq!(ui.app.action_executor_runs(&new_action), 1);
    {
        let last = ui.app.action_dispatch_log().last().unwrap();
        assert_eq!(last.action, new_action);
        assert_eq!(last.trigger, ActionTrigger::Button);
        assert_eq!(last.result, ActionResultKind::Executed);
    }
    assert_eq!(
        server.snapshot().auth_successes,
        1,
        "duplicating a real SSH terminal reuses the same authenticated connection"
    );

    // The real SSH tab "×" button dispatches terminal.close and closes only the
    // captured terminal (the last rendered tab is 终端 2).
    let close_pos = find_last_terminal_tab_close(&ui);
    ui.click(close_pos, Btn::Primary);
    ui.pump(5, |ui| !ui.visible("终端 2") && ui.visible("终端 1"));
    ui.settle();
    assert_eq!(ui.app.action_executor_runs(&close_action), 1);
    {
        let last = ui.app.action_dispatch_log().last().unwrap();
        assert_eq!(last.action, close_action);
        assert_eq!(last.trigger, ActionTrigger::Button);
        assert_eq!(last.result, ActionResultKind::Executed);
    }
}

#[test]
fn real_menu_actions_map_to_one_registered_definition_and_withdrawn_db_stays_unregistered() {
    let registry = default_application_action_registry();
    assert_eq!(registry.len(), 42);
    let samples: Vec<(&str, MenuAction)> = vec![
        (
            action_ids::GROUP_NEW,
            MenuAction::NewGroup {
                kind: GroupKind::Ssh,
                parent_id: None,
            },
        ),
        (
            action_ids::GROUP_RENAME,
            MenuAction::RenameGroup {
                kind: GroupKind::Ssh,
                id: "group-1".into(),
            },
        ),
        (
            action_ids::GROUP_MOVE,
            MenuAction::MoveGroup {
                kind: GroupKind::Ssh,
                id: "group-1".into(),
            },
        ),
        (
            action_ids::GROUP_DELETE,
            MenuAction::DeleteGroup {
                kind: GroupKind::Ssh,
                id: "group-1".into(),
            },
        ),
        (
            action_ids::HOST_ADD,
            MenuAction::AddSshHost { group_id: None },
        ),
        (
            action_ids::HOST_EDIT,
            MenuAction::EditSshHost {
                id: "host-1".into(),
            },
        ),
        (
            action_ids::HOST_MOVE,
            MenuAction::MoveSshHost {
                id: "host-1".into(),
            },
        ),
        (
            action_ids::HOST_OPEN,
            MenuAction::OpenSshHost {
                id: "host-1".into(),
            },
        ),
        (
            action_ids::HOST_DELETE,
            MenuAction::DeleteSshHost {
                id: "host-1".into(),
            },
        ),
        (
            action_ids::TERMINAL_NEW,
            MenuAction::CopyTerminal {
                host_id: "host-1".into(),
            },
        ),
        (
            action_ids::TERMINAL_CLOSE,
            MenuAction::CloseTerminal {
                host_id: "host-1".into(),
                terminal_id: "term-1".into(),
            },
        ),
        (
            action_ids::TERMINAL_CLOSE_OTHERS,
            MenuAction::CloseOtherTerminals {
                host_id: "host-1".into(),
                keep_id: "term-1".into(),
            },
        ),
        (
            action_ids::TERMINAL_RENAME,
            MenuAction::RenameTerminal {
                host_id: "host-1".into(),
                terminal_id: "term-1".into(),
            },
        ),
        (
            action_ids::TERMINAL_SIMULATE_RECONNECT,
            MenuAction::SimulateReconnect {
                host_id: "host-1".into(),
            },
        ),
        (
            action_ids::TERMINAL_NEW_AT_DIR,
            MenuAction::NewTerminalAtDir {
                host_id: "host-1".into(),
                dir: "/srv".into(),
            },
        ),
        (
            action_ids::TERMINAL_CLEAR,
            MenuAction::ClearTerminal {
                host_id: "host-1".into(),
                terminal_id: "term-1".into(),
            },
        ),
        (
            action_ids::LAYOUT_RESET_HOST,
            MenuAction::ResetLayoutForHost {
                host_id: "host-1".into(),
            },
        ),
        (
            action_ids::FILE_OPEN_DIRECTORY,
            MenuAction::OpenDirectory {
                host_id: "host-1".into(),
                path: "/srv".into(),
            },
        ),
        (
            action_ids::FILE_PREVIEW,
            MenuAction::OpenFilePreview {
                host_id: "host-1".into(),
                path: "/srv/a".into(),
            },
        ),
        (
            action_ids::FILE_COPY_PATH,
            MenuAction::CopyFilePath {
                host_id: "host-1".into(),
                path: "/srv/a".into(),
            },
        ),
        (
            action_ids::FILE_REFRESH,
            MenuAction::RefreshFiles {
                host_id: "host-1".into(),
            },
        ),
        (
            action_ids::SETTINGS_TOGGLE_HIDDEN_FILES,
            MenuAction::ToggleHiddenFiles,
        ),
        (
            action_ids::SFTP_OPEN_DIRECTORY,
            MenuAction::RealOpenDirectory {
                host_id: "host-1".into(),
                path: "/srv".into(),
            },
        ),
        (
            action_ids::SFTP_COPY_PATH,
            MenuAction::RealCopyPath {
                host_id: "host-1".into(),
                path: "/srv/a".into(),
            },
        ),
        (
            action_ids::SFTP_REFRESH_FILES,
            MenuAction::RealRefreshFiles {
                host_id: "host-1".into(),
            },
        ),
        (
            action_ids::SFTP_DOWNLOAD,
            MenuAction::RealDownload {
                host_id: "host-1".into(),
                remote_path: "/srv/a".into(),
            },
        ),
        (
            action_ids::SFTP_UPLOAD_HERE,
            MenuAction::RealUploadHere {
                host_id: "host-1".into(),
            },
        ),
        (
            action_ids::SFTP_COPY,
            MenuAction::RealCopy {
                host_id: "host-1".into(),
                paths: vec!["/srv/a".into()],
            },
        ),
        (
            action_ids::SFTP_CUT,
            MenuAction::RealCut {
                host_id: "host-1".into(),
                paths: vec!["/srv/a".into()],
            },
        ),
        (
            action_ids::SFTP_PASTE,
            MenuAction::RealPaste {
                host_id: "host-1".into(),
            },
        ),
        (
            action_ids::SFTP_EDIT_OPEN,
            MenuAction::RealEditOpen {
                host_id: "host-1".into(),
                path: "/srv/a".into(),
            },
        ),
        (
            action_ids::SFTP_RENAME_OPEN,
            MenuAction::RealRenameOpen {
                host_id: "host-1".into(),
                path: "/srv/a".into(),
            },
        ),
        (
            action_ids::SFTP_PERMISSIONS_OPEN,
            MenuAction::RealPermissionsOpen {
                host_id: "host-1".into(),
                path: "/srv/a".into(),
            },
        ),
        (
            action_ids::SFTP_DELETE_OPEN,
            MenuAction::RealDeleteOpen {
                host_id: "host-1".into(),
                path: "/srv/a".into(),
                is_dir: false,
            },
        ),
        (
            action_ids::SFTP_MKDIR_OPEN,
            MenuAction::RealMkdirOpen {
                host_id: "host-1".into(),
            },
        ),
        (
            action_ids::SFTP_CREATE_FILE_OPEN,
            MenuAction::RealCreateFileOpen {
                host_id: "host-1".into(),
            },
        ),
        (
            action_ids::WORKSPACE_CLOSE,
            MenuAction::CloseWorkspace {
                host_id: "host-1".into(),
            },
        ),
    ];
    let mut unique = std::collections::BTreeSet::new();
    for (expected, action) in &samples {
        let mapped = action
            .action_id()
            .unwrap_or_else(|| panic!("real menu action {expected} must map to an action id"));
        assert_eq!(mapped.as_str(), *expected, "MenuAction mapping mismatch");
        let definition = registry
            .get(&mapped)
            .unwrap_or_else(|| panic!("menu action {expected} is not registered"));
        assert!(
            definition.has_executor(),
            "{expected} needs a real executor"
        );
        assert!(definition.supports(ActionTrigger::Menu));
        unique.insert(mapped);
    }
    assert_eq!(
        unique.len(),
        37,
        "37 real menu actions (34 menu-only + terminal.new + terminal.close + workspace.close) map to distinct ids"
    );
    let draft = registry.shortcut_draft(Platform::WindowsLinux);
    let shortcut_ids: Vec<&str> = draft.action_ids().map(ActionId::as_str).collect();
    assert_eq!(shortcut_ids.len(), 7);
    for action_id in &unique {
        let definition = registry.get(action_id).unwrap();
        if definition.supports(ActionTrigger::Shortcut) {
            assert!(shortcut_ids.contains(&action_id.as_str()));
        } else {
            assert!(
                definition
                    .default_shortcuts(Platform::WindowsLinux)
                    .is_empty()
                    && definition.default_shortcuts(Platform::MacOs).is_empty(),
                "menu-only action {action_id} must not gain default shortcuts"
            );
            assert!(
                !shortcut_ids.contains(&action_id.as_str()),
                "menu-only action {action_id} must not appear in the savable shortcut list"
            );
        }
    }
    // Withdrawn database menu variants have no action id: they stay inert and
    // cannot be dispatched through the registry.
    for action in [
        MenuAction::AddDbConfig { group_id: None },
        MenuAction::EditDbConfig { id: "db-1".into() },
        MenuAction::MoveDbConfig { id: "db-1".into() },
        MenuAction::NewGroup {
            kind: GroupKind::Database,
            parent_id: None,
        },
        MenuAction::RenameGroup {
            kind: GroupKind::Database,
            id: "g".into(),
        },
        MenuAction::MoveGroup {
            kind: GroupKind::Database,
            id: "g".into(),
        },
        MenuAction::DeleteGroup {
            kind: GroupKind::Database,
            id: "g".into(),
        },
    ] {
        assert!(
            action.action_id().is_none(),
            "withdrawn database menu {action:?} must not have a registered action"
        );
    }
}

#[test]
fn registered_menu_only_actions_follow_the_registry_ime_gate_and_real_clicks_execute_them() {
    let mut ui = Ui::new(true);
    let rename = id(action_ids::TERMINAL_RENAME);
    let clear = id(action_ids::TERMINAL_CLEAR);

    // Open the real 页签 menu and freeze it with IME composition active: the
    // menu-only rename entry is disabled by registry.evaluate, and clicking it
    // must not dispatch or open the dialog.
    ui.click(find_tab_menu_button(&ui), Btn::Primary);
    assert!(ui.visible("重命名页签…"));
    let log_before = ui.app.action_dispatch_log().len();
    ui.tick(vec![
        Event::Ime(egui::ImeEvent::Enabled),
        Event::Ime(egui::ImeEvent::Preedit("ni".into())),
    ]);
    ui.settle();
    assert!(
        ui.has("输入法组词中"),
        "registry IME gate must disable menu-only entries; tail: {:?}",
        ui.labels.iter().rev().take(30).collect::<Vec<_>>()
    );
    let rename_pos = ui
        .labels
        .iter()
        .rev()
        .find(|(text, _)| text == "重命名页签…")
        .unwrap()
        .1;
    ui.click(rename_pos, Btn::Primary);
    assert_eq!(ui.app.action_executor_runs(&rename), 0);
    assert_eq!(ui.app.action_dispatch_log().len(), log_before);

    // Ending composition re-evaluates the menu through the registry and the
    // real click now executes the registered terminal.rename handler.
    ui.tick(vec![Event::Ime(egui::ImeEvent::Disabled)]);
    ui.settle();
    ui.left_exact("重命名页签…");
    assert_eq!(ui.app.action_executor_runs(&rename), 1);
    {
        let last = ui.app.action_dispatch_log().last().unwrap();
        assert_eq!(last.action, rename);
        assert_eq!(last.trigger, ActionTrigger::Menu);
        assert_eq!(last.result, ActionResultKind::Executed);
    }
    assert!(
        ui.visible("重命名页签"),
        "the legacy rename dialog must still open; tail: {:?}",
        ui.labels.iter().rev().take(30).collect::<Vec<_>>()
    );
    ui.key(Key::Escape, Mods::default());

    // Another real menu-only action (terminal.clear from the terminal body ⋯
    // menu) executes through the same registry path.
    let more = find_terminal_more_button(&ui);
    ui.click(more, Btn::Primary);
    assert!(ui.visible("清屏"));
    ui.left_exact("清屏");
    assert_eq!(ui.app.action_executor_runs(&clear), 1);
    {
        let last = ui.app.action_dispatch_log().last().unwrap();
        assert_eq!(last.action, clear);
        assert_eq!(last.trigger, ActionTrigger::Menu);
        assert_eq!(last.result, ActionResultKind::Executed);
    }
}

#[test]
fn menu_only_action_availability_permission_and_ime_gate_come_from_registry_evaluate() {
    let fixture = MenuFixture::demo();
    let target = fixture.terminal_tab_target();
    let rename = id(action_ids::TERMINAL_RENAME);

    // With the real application registry the real terminal.rename entry is
    // enabled and keeps its captured MenuAction payload.
    let registry = default_application_action_registry();
    let ready = fixture.context(Some(&registry), ActionContext::new());
    let sections = build_menu(&target, &ready);
    let entry = find_menu_entry(&sections, "重命名页签…");
    assert!(entry.enabled);
    assert_eq!(
        entry.action.as_ref().and_then(MenuAction::action_id),
        Some(rename.clone())
    );
    assert_eq!(
        registry
            .evaluate(&rename, ActionTrigger::Menu, &ActionContext::new())
            .gate,
        ActionGate::Ready
    );

    // IME composition disables the menu-only entry through evaluate.
    let composing = fixture.context(Some(&registry), ActionContext::new().composing());
    let sections = build_menu(&target, &composing);
    let entry = find_menu_entry(&sections, "重命名页签…");
    assert!(!entry.enabled && entry.action.is_none());
    assert!(entry.reason.as_deref().unwrap_or("").contains("输入法组词"));

    // A permission requirement on the registered action disables the menu-only
    // entry; granting the same permission in ActionContext makes it ready.
    let permission = PermissionId::new("terminal.rename").unwrap();
    let mut custom = ActionRegistry::new();
    custom
        .register(
            ActionDefinition::builder(rename.clone(), "重命名页签")
                .executor(|_| Ok(ActionOutput::new("ok")))
                .require_permission(permission.clone())
                .build(),
        )
        .unwrap();
    let denied = fixture.context(Some(&custom), ActionContext::new());
    let sections = build_menu(&target, &denied);
    let entry = find_menu_entry(&sections, "重命名页签…");
    assert!(!entry.enabled && entry.action.is_none());
    let reason = entry.reason.as_deref().unwrap_or("");
    assert!(
        reason.contains("权限不足") && reason.contains("terminal.rename"),
        "{reason}"
    );
    let granted = fixture.context(Some(&custom), ActionContext::new().grant(permission));
    let sections = build_menu(&target, &granted);
    let entry = find_menu_entry(&sections, "重命名页签…");
    assert!(entry.enabled);
    assert_eq!(
        entry.action.as_ref().and_then(MenuAction::action_id),
        Some(rename.clone())
    );
}

#[test]
fn registry_required_target_conditions_gate_evaluate_and_dispatch_without_affecting_shortcut_actions(
) {
    let target_action = id("test.target_condition");
    let condition = ActionConditionId::new("test.target.available").unwrap();
    let runs = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&runs);
    let mut registry = ActionRegistry::new();
    registry
        .register(
            ActionDefinition::builder(target_action.clone(), "目标动作")
                .triggers(ActionTriggers::MENU)
                .require_condition(condition.clone())
                .executor(move |_| {
                    counter.fetch_add(1, Ordering::SeqCst);
                    Ok(ActionOutput::new("ok"))
                })
                .build(),
        )
        .unwrap();

    // Required target condition missing: unavailable with an explicit reason,
    // and dispatch never runs the executor.
    let missing = registry.evaluate(&target_action, ActionTrigger::Menu, &ActionContext::new());
    match &missing.gate {
        ActionGate::Unavailable { reason } => {
            assert!(reason.contains("目标条件上下文"), "{reason}");
            assert!(reason.contains("test.target.available"), "{reason}");
        }
        other => panic!("expected Unavailable for missing target condition, got {other:?}"),
    }
    let blocked = registry.dispatch(
        &ActionInvocation::new(target_action.clone(), ActionTrigger::Menu),
        &ActionContext::new(),
    );
    assert!(matches!(blocked.result, ActionResult::Unavailable { .. }));
    assert_eq!(runs.load(Ordering::SeqCst), 0);

    // The entry attaches the condition fact: unmet gives its supplied reason,
    // met makes the same evaluate/dispatch path ready and executes exactly once.
    let unmet = ActionContext::new()
        .with_condition(ActionCondition::unmet(condition.clone(), "目标现在不可用"));
    assert_eq!(
        registry
            .evaluate(&target_action, ActionTrigger::Menu, &unmet)
            .gate,
        ActionGate::Unavailable {
            reason: "目标现在不可用".to_string()
        }
    );
    let met = ActionContext::new()
        .with_condition(ActionCondition::met(condition.clone()))
        .with_condition(ActionCondition::unmet(
            condition.clone(),
            "later fact replaces earlier",
        ));
    assert!(matches!(
        registry
            .evaluate(&target_action, ActionTrigger::Menu, &met)
            .gate,
        ActionGate::Unavailable { .. }
    ));
    let met = ActionContext::new().with_condition(ActionCondition::met(condition.clone()));
    assert_eq!(
        registry
            .evaluate(&target_action, ActionTrigger::Menu, &met)
            .gate,
        ActionGate::Ready
    );
    let ran = registry.dispatch(
        &ActionInvocation::new(target_action.clone(), ActionTrigger::Menu),
        &met,
    );
    assert!(matches!(ran.result, ActionResult::Executed { .. }));
    assert_eq!(runs.load(Ordering::SeqCst), 1);

    // Target-independent keyboard/button actions declare no conditions and
    // remain Ready with a plain ActionContext (no target facts attached).
    let default_registry = default_application_action_registry();
    assert_eq!(
        default_registry
            .evaluate(
                &id(action_ids::SETTINGS_OPEN),
                ActionTrigger::Shortcut,
                &ActionContext::new(),
            )
            .gate,
        ActionGate::Ready
    );
    assert_eq!(
        default_registry
            .evaluate(
                &id(action_ids::TERMINAL_NEW),
                ActionTrigger::Shortcut,
                &ActionContext::new(),
            )
            .gate,
        ActionGate::Ready
    );
    assert!(default_registry
        .get(&id(action_ids::SETTINGS_OPEN))
        .unwrap()
        .required_conditions()
        .is_empty());
}

#[test]
fn target_dependent_menu_entries_are_disabled_or_enabled_through_registry_required_conditions() {
    let registry = default_application_action_registry();
    let mut fixture = MenuFixture::demo();
    let host = DEMO_HOST_A_ID;

    // -- no other tabs: CloseOtherTerminals is gated by the registry condition.
    let tab_target = fixture.terminal_tab_target();
    let one_tab = fixture.context(Some(&registry), ActionContext::new());
    let sections = build_menu(&tab_target, &one_tab);
    let close_others = find_menu_entry(&sections, "关闭其他页签");
    assert!(!close_others.enabled && close_others.action.is_none());
    assert_eq!(close_others.reason.as_deref(), Some("没有其他页签"));
    let close_others_id = id(action_ids::TERMINAL_CLOSE_OTHERS);
    let close_others_condition =
        ActionConditionId::new(menu_condition_ids::CLOSE_OTHER_TABS_AVAILABLE).unwrap();
    assert!(matches!(
        registry
            .evaluate(&close_others_id, ActionTrigger::Menu, &ActionContext::new())
            .gate,
        ActionGate::Unavailable { .. }
    ));
    let close_others_met =
        ActionContext::new().with_condition(ActionCondition::met(close_others_condition.clone()));
    assert_eq!(
        registry
            .evaluate(&close_others_id, ActionTrigger::Menu, &close_others_met)
            .gate,
        ActionGate::Ready
    );
    // Add the second terminal: the same entry becomes enabled with its target
    // payload and the same registry id.
    assert!(fixture.runtime.copy_terminal(host).is_some());
    let two_tabs = fixture.context(Some(&registry), ActionContext::new());
    let sections = build_menu(&tab_target, &two_tabs);
    let close_others = find_menu_entry(&sections, "关闭其他页签");
    assert!(close_others.enabled && close_others.reason.is_none());
    assert_eq!(
        close_others.action,
        Some(MenuAction::CloseOtherTerminals {
            host_id: host.into(),
            keep_id: fixture.terminal_id.clone(),
        })
    );
    assert_eq!(
        close_others.action.as_ref().and_then(MenuAction::action_id),
        Some(close_others_id)
    );

    // -- empty remote clipboard: RealPaste is disabled through evaluate, not a
    // local disabled placeholder; clipboard content makes the same entry ready.
    let blank_target = MenuTarget::RealFileBlank {
        host_id: host.into(),
    };
    let no_clipboard = fixture.real_file_context(Some(&registry), false);
    let sections = build_menu(&blank_target, &no_clipboard);
    let paste = find_menu_entry(&sections, "粘贴到此处");
    assert!(!paste.enabled && paste.action.is_none());
    assert!(paste
        .reason
        .as_deref()
        .unwrap_or("")
        .contains("远端剪贴板为空"));
    // Uploads in the same blank context must stay enabled (met condition).
    for label in ["上传文件…", "上传目录…"] {
        let entry = find_menu_entry(&sections, label);
        assert!(
            entry.enabled,
            "{label} must stay enabled for a real directory"
        );
    }
    let paste_id = id(action_ids::SFTP_PASTE);
    let paste_condition =
        ActionConditionId::new(menu_condition_ids::REMOTE_CLIPBOARD_PRESENT).unwrap();
    assert!(matches!(
        registry
            .evaluate(&paste_id, ActionTrigger::Menu, &ActionContext::new())
            .gate,
        ActionGate::Unavailable { .. }
    ));
    let clipboard_met =
        ActionContext::new().with_condition(ActionCondition::met(paste_condition.clone()));
    assert_eq!(
        registry
            .evaluate(&paste_id, ActionTrigger::Menu, &clipboard_met)
            .gate,
        ActionGate::Ready
    );
    let clipboard = fixture.real_file_context(Some(&registry), true);
    let sections = build_menu(&blank_target, &clipboard);
    let paste = find_menu_entry(&sections, "粘贴到此处");
    assert!(paste.enabled && paste.reason.is_none());
    assert_eq!(
        paste.action,
        Some(MenuAction::RealPaste {
            host_id: host.into(),
        })
    );

    // -- symlink target: SFTP write/follow operations are disabled by their
    // registry conditions (same action ids); a real file target keeps them ready.
    let symlink_target = MenuTarget::RealFileRow {
        host_id: host.into(),
        name: "link-to-src".into(),
        path: "/home/dev/link-to-src".into(),
        kind: SftpEntryKind::Symlink,
    };
    let symlink_ctx = fixture.real_file_context(Some(&registry), false);
    let sections = build_menu(&symlink_target, &symlink_ctx);
    for label in [
        "下载…",
        "上传 / 覆盖…",
        "复制（远端）",
        "剪切（远端）",
        "重命名 / 移动…",
        "权限 / 删除…",
    ] {
        let entry = find_menu_entry(&sections, label);
        assert!(
            !entry.enabled && entry.action.is_none(),
            "{label} must be disabled for a symlink through evaluate"
        );
        assert!(
            entry
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("符号链接不跟随"),
            "{label}: {:?}",
            entry.reason
        );
    }
    let file_target = MenuTarget::RealFileRow {
        host_id: host.into(),
        name: "readme.txt".into(),
        path: "/home/dev/readme.txt".into(),
        kind: SftpEntryKind::File,
    };
    let file_ctx = fixture.real_file_context(Some(&registry), false);
    let sections = build_menu(&file_target, &file_ctx);
    let download = find_menu_entry(&sections, "下载…");
    assert!(download.enabled && download.reason.is_none());
    assert_eq!(
        download.action,
        Some(MenuAction::RealDownload {
            host_id: host.into(),
            remote_path: "/home/dev/readme.txt".into(),
        })
    );
    let download_id = id(action_ids::SFTP_DOWNLOAD);
    let download_condition =
        ActionConditionId::new(menu_condition_ids::SFTP_DOWNLOAD_SAFE).unwrap();
    assert!(matches!(
        registry
            .evaluate(&download_id, ActionTrigger::Menu, &ActionContext::new())
            .gate,
        ActionGate::Unavailable { .. }
    ));
    let download_met =
        ActionContext::new().with_condition(ActionCondition::met(download_condition.clone()));
    assert_eq!(
        registry
            .evaluate(&download_id, ActionTrigger::Menu, &download_met)
            .gate,
        ActionGate::Ready
    );
    for label in [
        "上传 / 覆盖…",
        "复制（远端）",
        "剪切（远端）",
        "重命名 / 移动…",
        "权限 / 删除…",
    ] {
        let entry = find_menu_entry(&sections, label);
        assert!(entry.enabled, "{label} must stay enabled for a real file");
    }

    // -- demo host: delete entry stays visible but is disabled through the
    // registry condition; a real host keeps the same entry enabled.
    let mut host_draft = SshHostDraft {
        name: "演示 A".into(),
        address: "demo.example".into(),
        port: 22,
        username: "dev".into(),
        env: EnvTag::Test,
        group_id: None,
    };
    let _ = &mut host_draft;
    let mut configured = fixture.config.add_ssh_host(host_draft).unwrap();
    configured.id = host.to_string();
    fixture.config.ssh_hosts.clear();
    fixture.config.ssh_hosts.push(configured);
    let host_target = MenuTarget::SshHostRow { id: host.into() };
    let demo_ctx = fixture.context(Some(&registry), ActionContext::new());
    let sections = build_menu(&host_target, &demo_ctx);
    let delete = find_menu_entry(&sections, "删除主机配置…");
    assert!(!delete.enabled && delete.action.is_none());
    assert_eq!(delete.reason.as_deref(), Some("演示主机配置不可删除"));
    let host_delete_id = id(action_ids::HOST_DELETE);
    let host_delete_condition =
        ActionConditionId::new(menu_condition_ids::HOST_DELETE_AVAILABLE).unwrap();
    assert!(matches!(
        registry
            .evaluate(&host_delete_id, ActionTrigger::Menu, &ActionContext::new())
            .gate,
        ActionGate::Unavailable { .. }
    ));
    let host_delete_met =
        ActionContext::new().with_condition(ActionCondition::met(host_delete_condition.clone()));
    assert_eq!(
        registry
            .evaluate(&host_delete_id, ActionTrigger::Menu, &host_delete_met)
            .gate,
        ActionGate::Ready
    );
    let real_ctx = MenuContext {
        demo: false,
        ..fixture.context(Some(&registry), ActionContext::new())
    };
    let sections = build_menu(&host_target, &real_ctx);
    let delete = find_menu_entry(&sections, "删除主机配置…");
    assert!(delete.enabled && delete.reason.is_none());
    assert_eq!(
        delete.action,
        Some(MenuAction::DeleteSshHost { id: host.into() })
    );
}

#[test]
fn real_menu_click_executes_conditioned_close_other_terminals_with_the_evaluated_target_facts() {
    let mut ui = Ui::new(true);
    let close_others = id(action_ids::TERMINAL_CLOSE_OTHERS);

    // One tab: the same menu entry is disabled with the registry-provided reason.
    let tab_button = find_tab_menu_button(&ui);
    ui.click(tab_button, Btn::Primary);
    assert!(ui.visible("关闭其他页签"));
    assert!(
        ui.has("没有其他页签"),
        "the disabled reason must come from the unmet target condition; tail: {:?}",
        ui.labels.iter().rev().take(30).collect::<Vec<_>>()
    );
    assert_eq!(ui.app.action_executor_runs(&close_others), 0);
    ui.key(Key::Escape, Mods::default());
    assert!(!ui.visible("关闭其他页签"));

    // A second tab makes the target condition hold; clicking the real menu item
    // must carry the same facts into dispatch, otherwise the registry would
    // reject the click for a missing target context.
    ui.click(find_terminal_tab_new_button(&ui), Btn::Primary);
    ui.settle();
    let tab_button = find_tab_menu_button(&ui);
    ui.click(tab_button, Btn::Primary);
    assert!(
        ui.visible("关闭其他页签"),
        "two-tab menu missing close-others; tail: {:?}",
        ui.labels.iter().rev().take(30).collect::<Vec<_>>()
    );
    assert!(!ui.has("没有其他页签"));
    ui.left_exact("关闭其他页签");
    assert_eq!(
        ui.app.action_executor_runs(&close_others),
        1,
        "the conditioned menu click must reach the registered executor; tail: {:?}",
        ui.labels.iter().rev().take(30).collect::<Vec<_>>()
    );
    {
        let last = ui.app.action_dispatch_log().last().unwrap();
        assert_eq!(last.action, close_others);
        assert_eq!(last.trigger, ActionTrigger::Menu);
        assert_eq!(last.result, ActionResultKind::Executed);
    }
    assert!(
        ui.has("已关闭其他 1 个页签"),
        "the legacy close-others notice must still appear; tail: {:?}",
        ui.labels.iter().rev().take(30).collect::<Vec<_>>()
    );
    // After closing the other tab the entry is disabled again via evaluate.
    let tab_button = find_tab_menu_button(&ui);
    ui.click(tab_button, Btn::Primary);
    assert!(ui.visible("关闭其他页签"));
    assert!(ui.has("没有其他页签"));
}
