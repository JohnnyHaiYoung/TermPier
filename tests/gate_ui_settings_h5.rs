//! GATE-UI-H5-PRE settings coverage: H5 dialog shell, icon navigation,
//! theme preview cards, compact shortcut controls and fixed footer states.

use eframe::App;
use egui::{vec2, Context, Event, Key, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use tempfile::TempDir;
use termpier::app::widgets::{recorded_rect, ui_rects};
use termpier::app::{default_application_shortcuts, TermPierApp};
use termpier::cli::{CliOptions, RunConfig};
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

    fn has(&self, text: &str) -> bool {
        self.labels.iter().any(|(label, _)| label.contains(text))
    }

    fn visible(&self, text: &str) -> bool {
        self.labels.iter().any(|(label, _)| label == text)
    }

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

    fn click_recorded(&mut self, key: &str) {
        let pos = self.rect(key).center();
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

    fn open_settings(&mut self) {
        self.key(Key::Comma, ctrl_command());
        assert!(
            self.app.settings_draft().is_some(),
            "Ctrl+, must open settings"
        );
        assert!(recorded_rect(&self.ctx, "gate.settings.window").is_some());
    }

    fn footer_texts(&self) -> Vec<String> {
        let footer = self.rect("gate.settings.footer");
        self.labels
            .iter()
            .filter(|(_, pos)| pos.y >= footer.top() - 1.0 && pos.y <= footer.bottom() + 1.0)
            .map(|(text, _)| text.clone())
            .collect()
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

fn has_shortcut(u: &Ui, action_id: &str, keys: &str) -> bool {
    u.app
        .settings_draft()
        .unwrap()
        .draft()
        .shortcuts
        .bindings
        .iter()
        .any(|binding| binding.action_id == action_id && binding.keys == keys)
}

#[test]
fn gate_ui_settings_shell_nav_cards_and_x_match_h5_geometry() {
    let dir = tempfile::tempdir().unwrap();
    let run = normal_run(&dir);
    let mut u = Ui::new(run);
    u.open_settings();

    // H5 dialog outer width min(920, 92vw) and 600px content max body.
    let window = u.rect("gate.settings.window");
    assert!((window.width() - 920.0).abs() <= 0.5, "window={window:?}");
    let shell = u.rect("gate.settings.shell");
    assert!((shell.height() - 600.0).abs() <= 0.5, "shell={shell:?}");
    let nav = u.rect("gate.settings.nav");
    let main = u.rect("gate.settings.main");
    let footer = u.rect("gate.settings.footer");
    assert!((nav.width() - 184.0).abs() <= 0.5, "nav={nav:?}");
    assert!((nav.height() - 600.0).abs() <= 0.5, "nav={nav:?}");
    assert!(
        (main.left() - nav.right()).abs() <= 0.5,
        "nav/main boundary"
    );
    let inner = window.shrink(1.0); // dialog_frame stroke
    assert!((main.right() - nav.left() - 918.0).abs() <= 0.5);
    assert!((nav.left() - inner.left()).abs() <= 0.5);
    assert!(
        (nav.top() - inner.top() - 59.0).abs() <= 0.5,
        "window={window:?} nav={nav:?} footer={footer:?}"
    );
    assert!((main.right() - inner.right()).abs() <= 0.5);
    assert!((nav.bottom() - footer.top()).abs() <= 0.5);
    assert!((main.height() - 600.0).abs() <= 0.5, "main={main:?}");
    assert!(
        (footer.top() - shell.bottom()).abs() <= 0.5,
        "footer must be fixed below scrolling body"
    );
    assert!((footer.height() - 56.0).abs() <= 0.5, "footer={footer:?}");
    assert!((footer.width() - 918.0).abs() <= 0.5);
    assert!((footer.left() - inner.left()).abs() <= 0.5);
    assert!((footer.right() - inner.right()).abs() <= 0.5);
    assert!((inner.bottom() - footer.bottom()).abs() <= 0.5);

    // Header has a single 32x32 X icon and the nav eyebrow replaces the old label.
    let close = u.rect("关闭");
    assert!((close.width() - 32.0).abs() <= 0.5 && (close.height() - 32.0).abs() <= 0.5);
    assert!(
        (close.right() - (main.right() - 20.0)).abs() <= 0.5,
        "close={close:?}"
    );
    assert!(u.visible("设置"));
    assert!(u.visible("TERMPIER 1.0"));
    assert!(!u.visible("设置分类"));

    // Five real H5 categories, 160x42 rows with aligned 17px icons, 10px gaps.
    let nav_ids = ["appearance", "terminal", "layout", "ssh_files", "shortcuts"];
    let nav_labels = ["外观", "终端", "布局与窗口", "SSH 与文件", "快捷键"];
    let eyebrow = u.rect("gate.settings.nav.eyebrow");
    assert!(u.visible("TERMPIER 1.0"));
    let mut previous_bottom = eyebrow.bottom();
    for (id, label) in nav_ids.iter().zip(nav_labels) {
        assert!(u.visible(label), "missing nav label {label}");
        let row = u.rect(&format!("gate.settings.nav.{id}"));
        let icon = u.rect(&format!("gate.settings.nav.icon.{id}"));
        assert!((row.width() - 160.0).abs() <= 0.5, "{id} row={row:?}");
        assert!((row.height() - 42.0).abs() <= 0.5, "{id} row={row:?}");
        assert!((row.left() - (nav.left() + 12.0)).abs() <= 0.5);
        assert!(
            (icon.left() - (row.left() + 11.0)).abs() <= 0.5,
            "{id} icon={icon:?}"
        );
        assert!((icon.width() - 17.0).abs() <= 0.5 && (icon.height() - 17.0).abs() <= 0.5);
        assert!((icon.center().y - row.center().y).abs() <= 0.5);
        let gap = row.top() - previous_bottom;
        assert!((gap - 10.0).abs() <= 0.5, "{id} gap={gap}");
        previous_bottom = row.bottom();
    }
    let restore = u.rect("恢复默认设置…");
    assert!(restore.width() <= 160.0, "restore={restore:?}");
    assert!(
        (restore.bottom() - (nav.bottom() - 18.0)).abs() <= 1.0,
        "restore must stay fixed at the nav bottom: restore={restore:?}, nav={nav:?}"
    );

    // Theme cards are equal two-column cards with 14px gap, 74px previews,
    // and the fixed footer owns the primary/cancel buttons at H5 padding.
    let dark = u.rect("gate.settings.theme.dark");
    let light = u.rect("gate.settings.theme.light");
    assert!((dark.width() - light.width()).abs() <= 0.5);
    assert!((dark.top() - light.top()).abs() <= 0.5);
    assert!(
        (light.left() - dark.right() - 14.0).abs() <= 0.5,
        "card gap"
    );
    assert!(
        dark.width() * 2.0 + 14.0 <= 660.5,
        "theme choices stay <=660px"
    );
    assert!((dark.bottom() - dark.top() - 118.0).abs() <= 0.5);
    let dark_preview = u.rect("gate.settings.theme.preview.dark");
    let light_preview = u.rect("gate.settings.theme.preview.light");
    assert!((dark_preview.height() - 74.0).abs() <= 0.5);
    assert!((light_preview.height() - 74.0).abs() <= 0.5);
    assert!((dark_preview.left() - dark.left() - 9.0).abs() <= 0.5);
    assert!((dark_preview.top() - dark.top() - 9.0).abs() <= 0.5);
    assert!(u.visible("深色") && u.visible("浅色"));
    let follow_switch = u.rect("跟随系统外观");
    assert!((follow_switch.width() - 34.0).abs() <= 0.5);
    assert!((follow_switch.height() - 18.0).abs() <= 0.5);
    let follow_row = u.rect("gate.settings.row.跟随系统外观");
    assert!((follow_row.left() - (main.left() + 32.0)).abs() <= 0.5);
    assert!(
        (follow_switch.right() - (follow_row.right() - 8.0)).abs() <= 0.5,
        "follow_switch={follow_switch:?}, follow_row={follow_row:?}"
    );

    let cancel = u.rect("取消");
    let save = u.rect("保存");
    assert!((cancel.height() - 32.0).abs() <= 0.5);
    assert!((save.height() - 32.0).abs() <= 0.5);
    assert!((save.right() - (footer.right() - 20.0)).abs() <= 0.5);
    assert!((save.left() - cancel.right() - 8.0).abs() <= 0.5);
}

#[test]
fn gate_ui_settings_theme_cards_follow_switch_and_cancel_discard_draft_only() {
    let dir = tempfile::tempdir().unwrap();
    let run = normal_run(&dir);
    let before = stored_settings(&run);
    let mut u = Ui::new(run.clone());
    u.open_settings();
    assert_eq!(
        u.app.settings_draft().unwrap().draft().appearance.theme,
        ThemeSetting::System
    );
    assert!(!u.app.settings_draft().unwrap().dirty());
    assert!(u.visible("更改将在保存后生效"));
    assert!(!u.has("有未保存更改"));

    // Real click on the dark preview card edits the open draft only.
    u.click_recorded("gate.settings.theme.dark");
    assert_eq!(
        u.app.settings_draft().unwrap().draft().appearance.theme,
        ThemeSetting::Dark
    );
    assert!(u.app.settings_draft().unwrap().dirty());
    assert_eq!(u.app.effective_settings().theme, ThemeSetting::System);
    assert_eq!(stored_settings(&run), before);
    assert!(u.app.last_settings_saved().is_none());
    assert!(u.visible("有未保存更改"));
    assert!(!u.has("更改将在保存后生效"));

    // The second preview card is equally real and still stays in the draft.
    u.click_recorded("gate.settings.theme.light");
    assert_eq!(
        u.app.settings_draft().unwrap().draft().appearance.theme,
        ThemeSetting::Light
    );
    assert_eq!(u.app.effective_settings().theme, ThemeSetting::System);
    assert_eq!(stored_settings(&run), before);
    assert!(u.app.last_settings_saved().is_none());
    assert!(u.visible("有未保存更改"));

    // Follow-system on maps back to ThemeSetting::System, equals the baseline
    // and must not be misclassified as an unsaved change.
    u.click_recorded("跟随系统外观");
    assert_eq!(
        u.app.settings_draft().unwrap().draft().appearance.theme,
        ThemeSetting::System
    );
    assert!(!u.app.settings_draft().unwrap().dirty());
    assert!(u.visible("更改将在保存后生效"));
    assert!(!u.has("有未保存更改"));
    // Turning follow off materialises the current system choice as explicit theme.
    u.click_recorded("跟随系统外观");
    let explicit = u.app.settings_draft().unwrap().draft().appearance.theme;
    assert!(matches!(explicit, ThemeSetting::Light | ThemeSetting::Dark));
    assert!(u.app.settings_draft().unwrap().dirty());
    assert!(u.visible("有未保存更改"));

    // Cancel discards the whole appearance draft and emits no saved event.
    u.click_recorded("取消");
    assert!(u.app.settings_draft().is_none());
    assert_eq!(u.app.effective_settings().theme, ThemeSetting::System);
    assert_eq!(stored_settings(&run), before);
    assert!(u.app.last_settings_saved().is_none());
    u.open_settings();
    assert_eq!(
        u.app.settings_draft().unwrap().draft().appearance.theme,
        ThemeSetting::System
    );
    assert!(!u.app.settings_draft().unwrap().dirty());
    assert!(u.visible("更改将在保存后生效"));

    // The fixed nav-bottom restore entry opens the same existing confirmation;
    // cancelling it leaves the clean draft untouched.
    u.click_recorded("恢复默认设置…");
    assert!(u.has("恢复默认设置？"));
    u.click_recorded("取消恢复默认");
    assert!(!u.has("恢复默认设置？"));
    assert!(!u.app.settings_draft().unwrap().dirty());

    // Right-top X follows the same discard path as Cancel.
    u.click_recorded("gate.settings.theme.dark");
    assert!(u.app.settings_draft().unwrap().dirty());
    u.click_recorded("关闭");
    assert!(u.app.settings_draft().is_none());
    assert_eq!(u.app.effective_settings().theme, ThemeSetting::System);
    assert_eq!(stored_settings(&run), before);
}

#[test]
fn gate_ui_settings_ssh_recent_switch_is_real_and_rows_align_right() {
    let dir = tempfile::tempdir().unwrap();
    let run = normal_run(&dir);
    let before = stored_settings(&run);
    assert!(!before.hosts_recent_first);
    let mut u = Ui::new(run.clone());
    u.open_settings();
    u.click_recorded("gate.settings.nav.ssh_files");
    assert!(u.visible("显示隐藏文件（点文件）"));
    assert!(u.visible("最近优先"));
    assert!(u.visible("SSH 保活间隔"));
    let hidden_switch = u.rect("显示隐藏文件（点文件）");
    let recent_switch = u.rect("最近优先");
    let keepalive = u.rect("gate.settings.ssh.keepalive");
    assert!(
        (hidden_switch.width() - 34.0).abs() <= 0.5 && (hidden_switch.height() - 18.0).abs() <= 0.5
    );
    assert!(
        (recent_switch.right() - hidden_switch.right()).abs() <= 0.5,
        "switch right edges must align"
    );
    assert!(
        (keepalive.right() - hidden_switch.right()).abs() <= 0.5,
        "number control right edge must align"
    );
    let row = u.rect("gate.settings.row.最近优先");
    assert!(
        row.height() >= 43.5,
        "setting rows are at least 44px: {row:?}"
    );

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
    assert_eq!(stored_settings(&run), before);
    assert!(u.app.last_settings_saved().is_none());
    assert!(u.visible("有未保存更改"));

    u.click_recorded("保存");
    assert!(u.app.settings_draft().is_none());
    assert!(u.app.effective_settings().hosts_recent_first);
    assert!(stored_settings(&run).hosts_recent_first);
    assert_eq!(
        u.app.last_settings_saved().unwrap().snapshot.to_settings(),
        stored_settings(&run)
    );
}

fn cancel_popup(u: &mut Ui) {
    let done = u.rect("完成");
    let cancel = ui_rects(&u.ctx)
        .into_iter()
        .find(|r| r.key == "取消" && (r.rect.center().y - done.center().y).abs() < 1.0)
        .unwrap();
    u.click(cancel.rect.center());
    assert!(!u.visible("编辑快捷键绑定"));
    assert!(u.app.settings_draft().is_some());
}

#[test]
fn popup_cancel_must_restore_initial_binding() {
    let dir = tempfile::tempdir().unwrap();
    let run = normal_run(&dir);
    let mut u = Ui::new(run.clone());
    let defaults = default_application_shortcuts(Platform::current());
    let mut disabled = defaults.clone();
    let binding = disabled
        .bindings
        .iter_mut()
        .find(|b| b.action_id == "terminal.new")
        .unwrap();
    assert!(binding.enabled);
    binding.enabled = false;
    let pill = format!(
        "gate.settings.shortcut.pill.同主机新终端（复制终端）.{}",
        binding.keys
    );
    u.open_settings();
    u.click_recorded("gate.settings.nav.shortcuts");
    u.click_recorded(&pill);
    u.click_recorded("停用绑定");
    assert!(u.visible("当前：已停用"));
    cancel_popup(&mut u);
    let draft = u.app.settings_draft().unwrap();
    assert_eq!(draft.draft().shortcuts, defaults);
    assert!(!draft.dirty());
    assert_eq!(persisted_shortcuts(&run), None);
    assert_eq!(u.app.effective_shortcut_settings(), &defaults);
    u.click_recorded("保存");
    assert!(u.app.settings_draft().is_none());
    assert_eq!(persisted_shortcuts(&run), None);
    assert!(u.app.last_settings_saved().is_none());
    drop(u);
    let mut u = Ui::new(run.clone());
    assert_eq!(u.app.effective_shortcut_settings(), &defaults);
    u.open_settings();
    u.click_recorded("gate.settings.theme.dark");
    u.click_recorded("gate.settings.nav.shortcuts");
    u.click_recorded(&pill);
    u.click_recorded("停用绑定");
    u.click_recorded("完成");
    u.click_recorded(&pill);
    u.click_recorded("启用绑定");
    cancel_popup(&mut u);
    let draft = u.app.settings_draft().unwrap();
    assert!(draft.dirty());
    assert_eq!(draft.draft().appearance.theme, ThemeSetting::Dark);
    assert_eq!(draft.draft().shortcuts, disabled);
    u.click_recorded("取消");
    assert_eq!(persisted_shortcuts(&run), None);
    assert!(u.app.last_settings_saved().is_none());
    assert_eq!(stored_settings(&run).theme, ThemeSetting::System);
    u.open_settings();
    u.click_recorded("gate.settings.nav.shortcuts");
    u.click_recorded(&pill);
    u.click_recorded("停用绑定");
    u.key(Key::Escape, Mods::default());
    assert!(!u.app.settings_draft().unwrap().dirty());
    u.click_recorded(&pill);
    u.click_recorded("停用绑定");
    u.click_recorded("完成");
    assert_eq!(u.app.effective_shortcut_settings(), &defaults);
    u.click_recorded("保存");
    assert_eq!(persisted_shortcuts(&run), Some(disabled.clone()));
    drop(u);
    assert_eq!(Ui::new(run).app.effective_shortcut_settings(), &disabled);
}

#[test]
fn gate_ui_settings_shortcuts_search_icons_capture_conflict_delete_and_save_route() {
    let dir = tempfile::tempdir().unwrap();
    let run = normal_run(&dir);
    let defaults = default_application_shortcuts(Platform::current());
    let mut u = Ui::new(run.clone());
    u.open_settings();
    u.click_recorded("gate.settings.nav.shortcuts");
    assert!(u.visible("打开设置"));
    assert!(u.visible("关闭当前页签"));

    // Top search field is 32px high with a vector search icon and real filter.
    let search = u.rect("gate.settings.shortcut.search");
    assert!((search.height() - 32.0).abs() <= 1.0, "search={search:?}");
    let search_icon = u.rect("gate.settings.shortcut.search_icon");
    assert!(
        (search_icon.width() - 16.0).abs() <= 0.5 && (search_icon.height() - 16.0).abs() <= 0.5
    );
    assert!(u.has("按名称或按键搜索"));
    assert!(u.rect("恢复默认").height() > 0.0);

    u.click_recorded("gate.settings.shortcut.search_input");
    u.tick(vec![Event::Text("打开设置".into())]);
    u.settle();
    assert!(u.visible("打开设置"));
    assert!(
        !u.visible("关闭当前页签"),
        "name filter should hide unrelated rows"
    );
    for _ in 0.."打开设置".chars().count() {
        u.key(Key::Backspace, Mods::default());
    }
    assert!(u.visible("关闭当前页签"), "clearing filter restores rows");

    // The top box reset entry is wired to the existing confirmation flow.
    u.click_recorded("恢复默认");
    assert!(u.has("恢复默认设置？"));
    u.click_recorded("取消恢复默认");
    assert!(!u.has("恢复默认设置？"));

    // The + control is a frameless 32x32 ic button, not a text glyph.
    let plus = u.rect("gate.settings.shortcut.add.打开设置");
    assert!((plus.width() - 32.0).abs() <= 0.5, "plus={plus:?}");
    assert!((plus.height() - 32.0).abs() <= 0.5, "plus={plus:?}");
    assert!(
        !u.visible("+"),
        "shortcut row plus must be a vector icon, not text"
    );
    let original_pill = u.rect("gate.settings.shortcut.pill.打开设置.Ctrl+,");
    let shortcut_row = u.rect("gate.settings.shortcut.row.打开设置");
    assert!(
        (shortcut_row.height() - 44.0).abs() <= 0.5,
        "shortcut row must be 44px high: {shortcut_row:?}"
    );
    assert!(
        original_pill.height() >= 26.0 && original_pill.height() <= 28.0,
        "pill={original_pill:?}"
    );
    assert!(
        original_pill.width() >= 45.0 && original_pill.width() <= 120.0,
        "pill={original_pill:?}"
    );
    let remove_rect = u.rect("删除绑定 Ctrl+,");
    assert!(
        remove_rect.width() <= 24.0 && remove_rect.height() <= 24.0,
        "14px x hit box: {remove_rect:?}"
    );
    assert!(
        !u.visible("×"),
        "shortcut row remove must be a vector icon, not text"
    );

    // Capturing: Esc cancels capture without closing settings or changing the binding.
    u.click_recorded("gate.settings.shortcut.add.打开设置");
    assert!(u.visible("按下新快捷键… Esc 取消"));
    u.key(Key::Escape, Mods::default());
    assert!(u.app.settings_draft().is_some());
    assert!(u.app.settings_draft().is_some_and(|draft| !draft.dirty()));
    assert!(!u.visible("按下新快捷键… Esc 取消"));
    assert!(u.visible("Ctrl+,"));

    // Capture a new chord into the shared draft, then discard it with Cancel.
    u.click_recorded("gate.settings.shortcut.add.打开设置");
    u.key(Key::K, ctrl_shift_command());
    assert!(u.visible("Ctrl+Shift+K"));
    assert!(has_shortcut(&u, "settings.open", "Ctrl+Shift+K"));
    let new_pill = u.rect("gate.settings.shortcut.pill.打开设置.Ctrl+Shift+K");
    assert!(
        new_pill.height() >= 26.0 && new_pill.height() <= 28.0,
        "pill={new_pill:?}"
    );
    assert!(
        new_pill.width() <= 150.0,
        "pill must hug its key text: {new_pill:?}"
    );
    assert!(u.app.last_settings_saved().is_none());
    u.click_recorded("取消");
    assert!(u.app.settings_draft().is_none());
    assert_eq!(u.app.effective_shortcut_settings(), &defaults);
    assert_eq!(persisted_shortcuts(&run), None);
    assert!(u.app.last_settings_saved().is_none());

    // Reopen: the cancelled binding never existed outside the draft.
    u.open_settings();
    u.click_recorded("gate.settings.nav.shortcuts");
    assert!(u.visible("Ctrl+,"));
    assert!(!u.has("Ctrl+Shift+K"));

    // Remove the old capsule via its vector ×, capture a fresh chord.
    u.click_recorded("删除绑定 Ctrl+,");
    assert!(!has_shortcut(&u, "settings.open", "Ctrl+,"));
    u.click_recorded("gate.settings.shortcut.add.打开设置");
    u.key(Key::K, ctrl_shift_command());
    assert!(has_shortcut(&u, "settings.open", "Ctrl+Shift+K"));

    // Capturing a globally used chord on another action must be rejected, not overwrite.
    u.click_recorded("gate.settings.shortcut.add.关闭当前页签");
    u.key(Key::K, ctrl_shift_command());
    assert!(
        u.has("已分配给“打开设置”"),
        "a conflicting chord must surface the real validator message"
    );
    assert!(!has_shortcut(&u, "terminal.close", "Ctrl+Shift+K"));
    assert!(has_shortcut(&u, "settings.open", "Ctrl+Shift+K"));
    assert!(u.app.settings_draft().is_some());

    // Save routes the newly captured chord and drops the removed old chord.
    u.click_recorded("保存");
    assert!(u.app.settings_draft().is_none());
    assert_eq!(
        u.app.effective_shortcut_settings(),
        &persisted_shortcuts(&run).unwrap()
    );
    assert!(u.app.last_settings_saved().is_some());
    assert!(u
        .app
        .effective_shortcut_settings()
        .bindings
        .iter()
        .any(|binding| { binding.action_id == "settings.open" && binding.keys == "Ctrl+Shift+K" }));
    assert!(!u
        .app
        .effective_shortcut_settings()
        .bindings
        .iter()
        .any(|binding| { binding.action_id == "settings.open" && binding.keys == "Ctrl+," }));
    u.key(Key::Comma, ctrl_command());
    assert!(
        u.app.settings_draft().is_none(),
        "removed Ctrl+, must no longer open settings"
    );
    u.key(Key::K, ctrl_shift_command());
    assert!(
        u.app.settings_draft().is_some(),
        "saved Ctrl+Shift+K must open settings"
    );
}

#[test]
fn gate_ui_settings_footer_surfaces_default_dirty_and_sanitized_failure() {
    let dir = tempfile::tempdir().unwrap();
    let run = normal_run(&dir);
    let before = stored_settings(&run);
    let mut u = Ui::new(run.clone());
    u.open_settings();
    assert!(u
        .footer_texts()
        .iter()
        .any(|text| text == "更改将在保存后生效"));
    assert!(!u.has("有未保存更改"));

    // A real draft diff turns the fixed footer hint amber; reverting to the
    // baseline via follow-system clears it again.
    u.click_recorded("gate.settings.theme.dark");
    assert!(u.footer_texts().iter().any(|text| text == "有未保存更改"));
    u.click_recorded("跟随系统外观");
    assert!(u
        .footer_texts()
        .iter()
        .any(|text| text == "更改将在保存后生效"));
    assert!(u.app.effective_settings().theme == ThemeSetting::System);

    // A real validation failure keeps the draft open and shows a sanitized
    // summary in the fixed footer (details remain in the main error panel).
    u.app
        .settings_draft_mut()
        .unwrap()
        .draft_mut()
        .terminal
        .font_size = 99;
    u.settle();
    u.click_recorded("保存");
    assert!(u.app.settings_draft().is_some());
    assert_eq!(u.app.effective_settings(), &before);
    assert_eq!(stored_settings(&run), before);
    assert!(u.app.last_settings_saved().is_none());
    let footer = u.footer_texts();
    assert!(
        footer.iter().any(|text| text.starts_with("保存失败：")),
        "footer must show a failed-save status: {footer:?}"
    );
    assert!(
        footer
            .iter()
            .all(|text| !text.contains("terminal.font_size") && !text.contains("terminal_font")),
        "footer failure status must be sanitized: {footer:?}"
    );
    assert!(
        u.has("保存未生效"),
        "main error panel keeps the located detail"
    );
}
