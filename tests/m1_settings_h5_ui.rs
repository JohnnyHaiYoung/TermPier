//! M1-T21 fifth-round H5 settings coverage: category navigation, one shared
//! SettingsDraft, compact shortcut rows, keyboard capture and binding editor.

use eframe::App;
use egui::{vec2, Context, Event, Key, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use tempfile::TempDir;
use termpier::app::{default_application_shortcuts, TermPierApp};
use termpier::cli::{CliOptions, RunConfig};
use termpier::m1::actions::{ActionId, ActionResultKind, ActionTrigger};
use termpier::m1::settings::ShortcutBinding;
use termpier::model::{Settings, ThemeSetting};
use termpier::shortcuts::Platform;
use termpier::store::Store;

struct Ui {
    ctx: Context,
    app: TermPierApp,
    frame: eframe::Frame,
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
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1440.0, 900.0))),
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

    fn count_exact(&self, text: &str) -> usize {
        self.labels
            .iter()
            .filter(|(label, _)| label == text)
            .count()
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

    fn left_exact(&mut self, name: &str) {
        let pos = self.find_exact(name);
        self.click(pos);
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

    /// Click the control on the same H5 shortcut row as its Chinese action name.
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
                    self.labels.iter().rev().take(40).collect::<Vec<_>>()
                )
            })
            .1;
        self.click(pos);
    }

    /// Click the inline × immediately to the right of a binding capsule.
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
                    self.labels.iter().rev().take(40).collect::<Vec<_>>()
                )
            })
            .1;
        self.click(pos);
    }
}

fn normal_run(dir: &TempDir) -> RunConfig {
    RunConfig::from_options(&CliOptions {
        demo: false,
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

fn persisted_shortcuts(run: &RunConfig) -> Option<termpier::m1::settings::ShortcutsSettings> {
    Store::open(&run.db_path, run.profile)
        .unwrap()
        .load_shortcut_settings()
        .unwrap()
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

fn ctrl_alt_command() -> Mods {
    Mods {
        ctrl: true,
        alt: true,
        command: true,
        ..Mods::default()
    }
}

fn action_id(raw: &str) -> ActionId {
    ActionId::new(raw).unwrap()
}

#[test]
fn h5_categories_show_only_real_controls_and_preserve_one_draft_across_switches() {
    let dir = tempfile::tempdir().unwrap();
    let run = normal_run(&dir);
    let defaults = default_application_shortcuts(Platform::current());
    let mut u = Ui::new(run.clone());
    u.left_exact("设置");

    // H5 shell: exactly the five categories that have real controls.
    for category in ["外观", "终端", "布局与窗口", "SSH 与文件", "快捷键"] {
        assert!(
            u.visible(category),
            "missing real settings category {category}"
        );
    }
    for absent in ["配色与高亮", "连接", "本地终端", "安全", "数据", "关于"] {
        assert!(
            !u.visible(absent),
            "unimplemented category leaked: {absent}"
        );
    }
    assert_eq!(u.count_exact("更改将在保存后生效"), 1);
    assert!(!u.has("跟随系统会响应"));
    assert!(!u.has("上方预览跟随"));
    assert!(!u.has("保存至当前配置目录"));
    assert!(!u.has("界面字体"));
    assert!(!u.has("草稿模式"));

    // Only Appearance is rendered in the right panel; other categories stay out.
    assert!(u.visible("深色"));
    assert!(u.visible("浅色"));
    assert!(u.visible("跟随系统"));
    assert!(!u.visible("14 pt"));
    assert!(!u.visible("显示隐藏文件（点文件）"));
    assert!(!u.visible("恢复默认布局"));
    assert!(!u.visible("打开设置"));

    // Edit Appearance.
    u.left_exact("深色");
    u.left_exact("终端");
    assert!(u.visible("14 pt"));
    assert!(!u.visible("深色"));
    assert!(!u.has("上方预览跟随"));
    u.left_exact("＋");
    assert!(u.visible("15 pt"));

    // Edit SSH/files.
    u.left_exact("SSH 与文件");
    assert!(u.visible("显示隐藏文件（点文件）"));
    assert!(u.visible("SSH 保活间隔"));
    u.left_exact("显示隐藏文件（点文件）");
    u.left_exact("30 秒");
    u.tick(vec![Event::Text("45".into())]);
    u.key(Key::Enter, Mods::default());
    assert!(u.visible("45 秒"));

    // Layout page owns only the independent immediate layout reset; the
    // restore-default-settings entry stays fixed in the sidebar.
    u.left_exact("布局与窗口");
    assert!(u.visible("恢复默认布局"));
    assert!(u.visible("恢复默认设置…"));
    assert!(!u.visible("深色"));
    assert!(!u.visible("显示隐藏文件（点文件）"));

    // Edit Shortcuts via a real capture, then verify every previous category
    // still retains its input in the one shared SettingsDraft.
    u.left_exact("快捷键");
    assert!(u.visible("打开设置"));
    for binding in &defaults.bindings {
        assert!(!u.has(&binding.action_id));
    }
    u.click_row_control("打开设置", "+");
    assert!(u.visible("按下新快捷键… Esc 取消"));
    u.key(Key::K, ctrl_shift_command());
    assert!(u.visible("Ctrl+Shift+K"));

    u.left_exact("外观");
    assert!(u.visible("深色"));
    assert!(!u.visible("打开设置"));
    u.left_exact("终端");
    assert!(
        u.visible("15 pt"),
        "Terminal font survived category switches"
    );
    u.left_exact("SSH 与文件");
    assert!(
        u.visible("45 秒"),
        "keepalive draft value survived switches"
    );
    u.left_exact("快捷键");
    assert!(u.visible("Ctrl+Shift+K"));
    {
        let draft = u.app.settings_draft().unwrap();
        assert_eq!(draft.draft().appearance.theme, ThemeSetting::Dark);
        assert_eq!(draft.draft().terminal.font_size, 15);
        assert!(draft.draft().ssh.show_hidden_files);
        assert_eq!(draft.draft().connection.keepalive_secs, 45);
        assert!(draft
            .draft()
            .shortcuts
            .bindings
            .iter()
            .any(|binding| binding.action_id == "settings.open" && binding.keys == "Ctrl+Shift+K"));
        assert!(draft.dirty());
    }
    assert_eq!(u.app.effective_settings(), &Settings::default());
    assert_eq!(stored_settings(&run), Settings::default());
    assert_eq!(u.app.effective_shortcut_settings(), &defaults);
    assert_eq!(persisted_shortcuts(&run), None);
    assert!(u.app.last_settings_saved().is_none());

    u.left_exact("保存");
    let expected = Settings {
        theme: ThemeSetting::Dark,
        terminal_font_size: 15,
        show_hidden_files: true,
        ssh_keepalive_secs: 45,
        hosts_recent_first: false,
    };
    assert_eq!(u.app.effective_settings(), &expected);
    assert_eq!(stored_settings(&run), expected);
    let saved = u.app.effective_shortcut_settings().clone();
    assert!(saved
        .bindings
        .iter()
        .any(|binding| binding.action_id == "settings.open" && binding.keys == "Ctrl+Shift+K"));
    assert_eq!(persisted_shortcuts(&run), Some(saved.clone()));
    assert!(u.app.last_settings_saved().is_some());
    assert!(u.app.settings_draft().is_none());
}

#[test]
fn h5_shortcut_capture_escape_only_cancels_capture_without_changing_binding_or_closing_settings() {
    let dir = tempfile::tempdir().unwrap();
    let run = normal_run(&dir);
    let defaults = default_application_shortcuts(Platform::current());
    let mut u = Ui::new(run.clone());
    u.left_exact("设置");
    u.left_exact("快捷键");
    let revision_before = u.app.settings_draft().unwrap().edit_revision();

    u.click_row_control("打开设置", "+");
    assert!(u.visible("按下新快捷键… Esc 取消"));
    u.key(Key::Escape, Mods::default());

    // Esc is consumed by the capture layer: the real settings modal remains
    // open, the draft is untouched, and the saved Ctrl+, capsule still exists.
    assert!(u.visible("保存"), "capture Esc must not close settings");
    assert!(u.visible("快捷键"));
    assert!(!u.visible("按下新快捷键… Esc 取消"));
    assert!(u.visible("Ctrl+,"));
    assert_eq!(
        u.app.settings_draft().unwrap().edit_revision(),
        revision_before
    );
    {
        let draft = u.app.settings_draft().unwrap();
        assert_eq!(draft.draft().shortcuts, defaults);
        assert!(!draft.dirty());
    }
    assert_eq!(u.app.effective_shortcut_settings(), &defaults);
    assert_eq!(persisted_shortcuts(&run), None);
    assert!(u.app.last_settings_saved().is_none());

    // With capture over, the next Esc keeps the original close-and-discard path.
    u.key(Key::Escape, Mods::default());
    assert!(u.app.settings_draft().is_none());
    assert!(!u.visible("保存"));
    assert_eq!(persisted_shortcuts(&run), None);
}

#[test]
fn h5_shortcut_capture_inline_delete_cancel_reopen_and_new_key_save_route() {
    let dir = tempfile::tempdir().unwrap();
    let run = normal_run(&dir);
    let defaults = default_application_shortcuts(Platform::current());
    let mut u = Ui::new(run.clone());
    let settings_id = action_id("settings.open");

    u.left_exact("设置");
    u.left_exact("快捷键");

    // Inline × edits only the draft. Cross-category theme input remains in the
    // same draft while the shortcut capsule is added via real capture.
    u.click_delete_for_binding("Ctrl+,");
    assert!(!u.visible("Ctrl+,"));
    assert!(u.visible("未设置"));
    u.left_exact("外观");
    u.left_exact("浅色");
    u.left_exact("快捷键");
    assert!(
        !u.visible("Ctrl+,"),
        "deleted capsule must survive category switches"
    );
    u.click_row_control("打开设置", "+");
    assert!(u.visible("按下新快捷键… Esc 取消"));
    u.key(Key::K, ctrl_shift_command());
    assert!(u.visible("Ctrl+Shift+K"));
    {
        let draft = u.app.settings_draft().unwrap();
        assert_eq!(draft.draft().appearance.theme, ThemeSetting::Light);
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
    assert_eq!(u.app.effective_settings(), &Settings::default());
    assert_eq!(u.app.effective_shortcut_settings(), &defaults);
    assert_eq!(persisted_shortcuts(&run), None);
    assert!(u.app.last_settings_saved().is_none());

    // Cancel discards the whole shared draft. Ctrl+, (the still-saved binding)
    // reopens the modal and restores the saved default capsule, not the
    // cancelled Ctrl+Shift+K or the Light theme.
    u.left_exact("取消");
    assert!(u.app.settings_draft().is_none());
    assert_eq!(u.app.effective_settings(), &Settings::default());
    assert_eq!(u.app.effective_shortcut_settings(), &defaults);
    assert_eq!(persisted_shortcuts(&run), None);
    assert_eq!(stored_settings(&run), Settings::default());
    u.key(Key::Comma, ctrl_command());
    assert!(u.visible("保存"));
    assert_eq!(
        u.app.settings_draft().unwrap().draft().appearance.theme,
        ThemeSetting::System
    );
    u.left_exact("快捷键");
    assert!(u.visible("Ctrl+,"));
    assert!(!u.visible("Ctrl+Shift+K"));

    // Make the same edit again and save it. The new key becomes the real route;
    // the removed Ctrl+, no longer opens settings.
    u.click_delete_for_binding("Ctrl+,");
    u.click_row_control("打开设置", "+");
    u.key(Key::K, ctrl_shift_command());
    assert!(u.visible("Ctrl+Shift+K"));
    assert!(!u.visible("Ctrl+,"));
    u.left_exact("保存");
    assert!(u.app.settings_draft().is_none());
    let saved = u.app.effective_shortcut_settings().clone();
    assert_eq!(persisted_shortcuts(&run), Some(saved.clone()));
    assert_eq!(
        u.app.last_settings_saved().unwrap().snapshot.shortcuts,
        saved
    );

    let runs_before = u.app.action_executor_runs(&settings_id);
    let dispatch_before = u.app.action_dispatch_log().len();
    u.key(Key::Comma, ctrl_command());
    assert!(!u.visible("保存"));
    assert_eq!(u.app.action_executor_runs(&settings_id), runs_before);
    assert_eq!(u.app.action_dispatch_log().len(), dispatch_before);
    u.key(Key::K, ctrl_shift_command());
    assert!(u.visible("保存"));
    assert_eq!(u.app.action_executor_runs(&settings_id), runs_before + 1);
    let last = u.app.action_dispatch_log().last().unwrap();
    assert_eq!(last.action, settings_id);
    assert_eq!(last.trigger, ActionTrigger::Shortcut);
    assert_eq!(last.result, ActionResultKind::Executed);
}

#[test]
fn h5_shortcut_capture_rejects_conflicts_platform_illegal_keys_and_a_fifth_binding() {
    let dir = tempfile::tempdir().unwrap();
    let run = normal_run(&dir);
    let defaults = default_application_shortcuts(Platform::current());
    let mut u = Ui::new(run.clone());
    u.left_exact("设置");
    u.left_exact("快捷键");

    // Conflict with another enabled action is rejected at capture time and
    // names only the Chinese action label.
    u.click_row_control("复制终端所选文本", "+");
    u.key(Key::T, ctrl_shift_command());
    assert!(u.has("已分配给“同主机新终端（复制终端）”"));
    assert_eq!(u.count_exact("Ctrl+Shift+T"), 1);
    assert!(!u.has("terminal.new"));
    assert!(!u.has("terminal.copy"));
    assert!(!u.has("按下新快捷键… Esc 取消"));
    {
        let draft = u.app.settings_draft().unwrap();
        assert_eq!(draft.draft().shortcuts, defaults);
        assert!(!draft.dirty());
    }

    // Plain Q fails the same platform rule the registry enforces on save.
    u.click_row_control("打开设置", "+");
    u.key(Key::K, Mods::default());
    assert!(u.has("不符合当前平台规则"));
    assert!(u.has("Ctrl／Alt"));
    assert!(u.visible("Ctrl+,"));
    assert_eq!(u.count_exact("Ctrl+,"), 1);
    assert!(!u.has("按下新快捷键… Esc 取消"));
    {
        let draft = u.app.settings_draft().unwrap();
        assert_eq!(draft.draft().shortcuts, defaults);
        assert!(!draft.dirty());
    }

    // Four bindings are allowed; a captured fifth chord is rejected without
    // adding a capsule. (Direct draft setup keeps this focused on the capture
    // limit; core max-4 validation remains covered by m1_settings tests.)
    {
        let draft = u.app.settings_draft_mut().unwrap().draft_mut();
        draft
            .shortcuts
            .bindings
            .push(ShortcutBinding::enabled("settings.open", "Ctrl+Alt+1"));
        draft
            .shortcuts
            .bindings
            .push(ShortcutBinding::enabled("settings.open", "Ctrl+Alt+2"));
        draft
            .shortcuts
            .bindings
            .push(ShortcutBinding::enabled("settings.open", "Ctrl+Alt+3"));
    }
    u.settle();
    assert!(u.visible("Ctrl+Alt+3"));
    u.click_row_control("打开设置", "+");
    u.key(Key::Num4, ctrl_alt_command());
    assert!(u.has("每个动作最多设置 4 个快捷键"));
    assert!(!u.visible("Ctrl+Alt+4"));
    assert!(!u.visible("按下新快捷键… Esc 取消"));
    assert_eq!(
        u.app
            .settings_draft()
            .unwrap()
            .draft()
            .shortcuts
            .bindings
            .iter()
            .filter(|binding| binding.action_id == "settings.open")
            .count(),
        4
    );
    assert_eq!(u.app.effective_shortcut_settings(), &defaults);
    assert_eq!(persisted_shortcuts(&run), None);
    assert!(u.app.last_settings_saved().is_none());
}

#[test]
fn h5_binding_capsule_popup_disables_and_deletes_in_draft_then_save_applies() {
    let dir = tempfile::tempdir().unwrap();
    let run = normal_run(&dir);
    let defaults = default_application_shortcuts(Platform::current());
    let mut u = Ui::new(run.clone());
    let terminal_new_key = defaults
        .bindings
        .iter()
        .find(|binding| binding.action_id == "terminal.new")
        .unwrap()
        .keys
        .clone();
    u.left_exact("设置");
    u.left_exact("快捷键");

    // Clicking a capsule opens its compact editor popup (not inline TextEdit).
    u.left_exact(&terminal_new_key);
    assert!(u.visible("编辑快捷键绑定"));
    assert!(u.visible("当前：已启用"));
    assert!(u.visible("停用绑定"));
    assert!(u.visible("删除绑定"));
    assert!(u.visible("完成"));
    assert!(!u.has("terminal.new"));
    assert!(!u.has("添加绑定"));

    u.left_exact("停用绑定");
    assert!(u.visible("当前：已停用"));
    assert!(u.visible("启用绑定"));
    {
        let draft = u.app.settings_draft().unwrap();
        let binding = draft
            .draft()
            .shortcuts
            .bindings
            .iter()
            .find(|binding| binding.action_id == "terminal.new")
            .unwrap();
        assert!(!binding.enabled);
        assert!(draft.dirty());
    }
    assert_eq!(u.app.effective_shortcut_settings(), &defaults);
    assert_eq!(persisted_shortcuts(&run), None);

    u.left_exact("完成");
    assert!(!u.visible("编辑快捷键绑定"));
    assert!(u.visible(&terminal_new_key));
    u.left_exact("保存");
    let saved_disabled = u.app.effective_shortcut_settings().clone();
    assert!(
        !saved_disabled
            .bindings
            .iter()
            .find(|binding| binding.action_id == "terminal.new")
            .unwrap()
            .enabled
    );
    assert_eq!(persisted_shortcuts(&run), Some(saved_disabled.clone()));
    assert_eq!(
        u.app.last_settings_saved().unwrap().snapshot.shortcuts,
        saved_disabled
    );

    // Reopen: the persisted disabled state is visible in the popup. Deleting
    // the binding is still draft-only until the explicit save.
    u.key(Key::Comma, ctrl_command());
    assert!(u.visible("保存"));
    u.left_exact("快捷键");
    u.left_exact(&terminal_new_key);
    assert!(u.visible("当前：已停用"));
    u.left_exact("删除绑定");
    assert!(!u.visible("编辑快捷键绑定"));
    assert!(!u.visible(&terminal_new_key));
    assert!(u
        .app
        .effective_shortcut_settings()
        .bindings
        .iter()
        .any(|binding| binding.action_id == "terminal.new"));
    assert!(u
        .app
        .settings_draft()
        .unwrap()
        .draft()
        .shortcuts
        .bindings
        .iter()
        .all(|binding| binding.action_id != "terminal.new"));
    u.left_exact("保存");
    let saved_deleted = u.app.effective_shortcut_settings().clone();
    assert!(saved_deleted
        .bindings
        .iter()
        .all(|binding| binding.action_id != "terminal.new"));
    assert_eq!(persisted_shortcuts(&run), Some(saved_deleted.clone()));
}

/// H5 compact shortcut rows: the capsule background hugs the key text plus
/// its inline ×. The trailing + follows the last capsule instead of being
/// pinned to the far edge across a stretched full-width frame.
#[test]
fn h5_shortcut_capsules_are_content_sized_compact_and_plus_immediately_follows() {
    let dir = tempfile::tempdir().unwrap();
    let run = normal_run(&dir);
    let mut u = Ui::new(run);
    u.left_exact("设置");
    u.left_exact("快捷键");

    let same_row_xs = |u: &Ui, row_label: &str, text: &str| -> Vec<f32> {
        let y = u.find_exact(row_label).y;
        let mut xs: Vec<f32> = u
            .labels
            .iter()
            .filter(|(label, pos)| label == text && (pos.y - y).abs() < 16.0)
            .map(|(_, pos)| pos.x)
            .collect();
        xs.sort_by(|a, b| a.partial_cmp(b).unwrap());
        xs
    };

    // One binding: key text -> inline × -> + are tight neighbours. The old
    // stretched Frame put + hundreds of pixels away from the key and ×.
    let key = u.find_exact("Ctrl+,");
    let crosses = same_row_xs(&u, "打开设置", "×");
    let pluses = same_row_xs(&u, "打开设置", "+");
    assert_eq!(crosses.len(), 1);
    assert_eq!(pluses.len(), 1);
    let cross = crosses[0];
    let plus = pluses[0];
    assert!(cross > key.x, "inline × must sit after the key text");
    assert!(
        cross - key.x < 60.0,
        "capsule should hug key + × only (key={}, cross={})",
        key.x,
        cross
    );
    assert!(
        plus > cross && plus - cross < 60.0,
        "plus must immediately follow the compact capsule (cross={cross}, plus={plus})"
    );
    assert!(
        plus - key.x < 110.0,
        "capsule must not stretch across the row (key={}, plus={})",
        key.x,
        plus
    );

    // Multiple bindings stay adjacent to each other, followed by +.
    let crosses = same_row_xs(&u, "关闭当前页签", "×");
    let pluses = same_row_xs(&u, "关闭当前页签", "+");
    assert_eq!(crosses.len(), 2, "close-tab row has two default capsules");
    assert_eq!(pluses.len(), 1);
    assert!(
        crosses[1] - crosses[0] < 115.0,
        "two capsules should be tightly adjacent: {crosses:?}"
    );
    assert!(
        pluses[0] > crosses[1] && pluses[0] - crosses[1] < 60.0,
        "plus should follow the last capsule: crosses={crosses:?}, plus={}",
        pluses[0]
    );
}
