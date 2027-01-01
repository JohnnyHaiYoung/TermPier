//! GATE-UI-H5-PRE real terminal tab bar gate (§6.3). Runs the real
//! TermPierApp against a real in-process SSH test server: real tabs, real
//! close/new actions, real size and the real host menu with 关闭工作区.

mod b02_support;

use b02_support::{ServerConfig, TestSshServer};
use eframe::App;
use egui::{vec2, Context, Event, Key, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use termpier::app::widgets::{recorded_rect, ui_rects};
use termpier::app::TermPierApp;
use termpier::cli::{CliOptions, RunConfig};
use termpier::config::ConfigState;
use termpier::model::{EnvTag, SshHostDraft};
use termpier::store::{Profile, Store};

static UI_LOCK: Mutex<()> = Mutex::new(());

struct Ui {
    ctx: Context,
    app: TermPierApp,
    frame: eframe::Frame,
    w: f32,
    h: f32,
    t: f64,
    labels: Vec<(String, Pos2)>,
    glyphs: std::collections::HashMap<String, (egui::Color32, Pos2)>,
    fills: Vec<(Rect, egui::Color32)>,
    _dir: TempDir,
}

impl Ui {
    fn with_host(server: &TestSshServer, name: &str) -> (Self, String) {
        let dir = tempfile::tempdir().unwrap();
        let run = RunConfig::from_options(&CliOptions {
            demo: false,
            data_dir: Some(dir.path().into()),
            ..Default::default()
        });
        let host_id = {
            let mut store = Store::open(&run.db_path, Profile::Normal).unwrap();
            let mut config = ConfigState::default();
            let host = config
                .add_ssh_host(SshHostDraft {
                    name: name.to_string(),
                    address: "127.0.0.1".into(),
                    port: server.port,
                    username: "dev".into(),
                    env: EnvTag::Test,
                    group_id: None,
                })
                .unwrap();
            store.save_config(&config).unwrap();
            host.id
        };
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
            glyphs: Default::default(),
            fills: vec![],
            _dir: dir,
        };
        ui.settle();
        (ui, host_id)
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
        self.glyphs.clear();
        self.fills.clear();
        for cs in out.shapes {
            if let egui::Shape::Rect(r) = &cs.shape {
                self.fills.push((r.rect, r.fill));
            }
            if let egui::Shape::Text(t) = cs.shape {
                if t.visual_bounding_rect().intersects(cs.clip_rect) {
                    if t.galley.text().len() == 1 {
                        self.glyphs.insert(
                            t.galley.text().to_owned(),
                            (
                                t.override_text_color.unwrap_or(t.fallback_color),
                                t.visual_bounding_rect().center(),
                            ),
                        );
                    }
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

    fn left(&mut self, pos: Pos2) {
        self.click(pos, Btn::Primary);
    }

    fn right(&mut self, pos: Pos2) {
        self.click(pos, Btn::Secondary);
    }

    fn keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = ui_rects(&self.ctx).into_iter().map(|r| r.key).collect();
        keys.sort();
        keys.dedup();
        keys
    }

    fn rect(&self, key: &str) -> Rect {
        recorded_rect(&self.ctx, key).unwrap_or_else(|| {
            panic!(
                "missing recorded rect {key}; known keys: {:?}; labels tail: {:?}",
                self.keys(),
                self.labels.iter().rev().take(25).collect::<Vec<_>>()
            )
        })
    }

    fn click_rect(&mut self, key: &str) {
        let pos = self.rect(key).center();
        self.left(pos);
    }

    fn find(&self, text: &str) -> Pos2 {
        self.labels
            .iter()
            .rev()
            .find(|(label, _)| label == text)
            .unwrap_or_else(|| {
                panic!(
                    "missing text {text}; labels tail: {:?}",
                    self.labels.iter().rev().take(30).collect::<Vec<_>>()
                )
            })
            .1
    }

    fn click_text(&mut self, text: &str) {
        let pos = self.find(text);
        self.left(pos);
    }

    fn visible(&self, text: &str) -> bool {
        self.labels.iter().any(|(label, _)| label == text)
    }

    fn has(&self, text: &str) -> bool {
        self.labels.iter().any(|(label, _)| label.contains(text))
    }

    fn texts_in(&self, area: Rect) -> Vec<String> {
        self.labels
            .iter()
            .filter(|(_, pos)| area.contains(*pos))
            .map(|(text, _)| text.clone())
            .collect()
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

    fn pump(&mut self, seconds: u64, mut predicate: impl FnMut(&Ui) -> bool) {
        let started = Instant::now();
        loop {
            self.tick(vec![]);
            if predicate(self) {
                return;
            }
            if started.elapsed() > Duration::from_secs(seconds) {
                panic!(
                    "UI did not reach expected state in {seconds}s; labels tail: {:?}",
                    self.labels.iter().rev().take(30).collect::<Vec<_>>()
                );
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    fn login(&mut self, host_id: &str, server: &TestSshServer) {
        let shells_before = server.snapshot().shell_requests;
        self.click_rect(&format!("ssh.host.connect:{host_id}"));
        self.pump(8, |ui| ui.visible("输入 SSH 口令"));
        self.click_text("输入 SSH 口令");
        self.text("test-secret");
        self.click_text("连接");
        self.pump(8, |ui| {
            ui.visible("首次连接：确认主机密钥") || server.snapshot().shell_requests > shells_before
        });
        if self.visible("首次连接：确认主机密钥") {
            self.click_text("接受并继续");
        }
        self.pump(10, |_| server.snapshot().shell_requests > shells_before);
        self.pump(8, |ui| {
            ui.visible("终端 1") && recorded_rect(&ui.ctx, "terminal.tabbar").is_some()
        });
    }

    fn tab_ids(&self) -> Vec<(String, Rect)> {
        let mut tabs: Vec<(String, Rect)> = Vec::new();
        for record in ui_rects(&self.ctx) {
            if let Some(id) = record.key.strip_prefix("terminal.tab:") {
                if !tabs.iter().any(|(existing, _)| existing == id) {
                    tabs.push((id.to_string(), record.rect));
                }
            }
        }
        tabs.sort_by(|a, b| a.1.left().total_cmp(&b.1.left()));
        tabs
    }

    fn underline_rects(&self) -> Vec<(String, Rect)> {
        let mut out = Vec::new();
        for record in ui_rects(&self.ctx) {
            if let Some(id) = record.key.strip_prefix("terminal.tab.underline:") {
                out.push((id.to_string(), record.rect));
            }
        }
        out
    }

    fn tab_id_containing(&self, pos: Pos2) -> String {
        self.tab_ids()
            .into_iter()
            .find(|(_, rect)| rect.contains(pos))
            .unwrap_or_else(|| panic!("no terminal tab contains {pos:?}"))
            .0
    }
}

fn assert_square(rect: Rect, side: f32, what: &str) {
    assert!(
        (rect.width() - side).abs() <= 0.51 && (rect.height() - side).abs() <= 0.51,
        "{what} must be {side}x{side}: {rect:?}"
    );
}

fn spaced_terminal_size(text: &str) -> Option<(usize, usize)> {
    let (cols, rows) = text.split_once(" × ")?;
    if cols.is_empty() || rows.is_empty() {
        return None;
    }
    if !cols.chars().all(|c| c.is_ascii_digit()) || !rows.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some((cols.parse().ok()?, rows.parse().ok()?))
}

#[test]
fn terminal_tabbar_h5_tabs_size_switch_close_new_and_menu_close_workspace() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");
    let server = TestSshServer::start(ServerConfig::default());
    let (mut u, host_id) = Ui::with_host(&server, "gate-terminal-tabs");
    u.login(&host_id, &server);

    // Header is the H5 44px tab bar; the old status generation block,
    // xterm name and boxed 关闭工作区 button no longer render anywhere in it.
    let header = u.rect("terminal.tabbar");
    assert!((header.height() - 44.0).abs() <= 0.51, "tabbar {header:?}");
    let header_texts = u.texts_in(header);
    assert!(header_texts.iter().any(|t| t == "终端 1"));
    for old in ["已连接", "代际", "xterm-256color", "真实 SSH", "关闭工作区"] {
        assert!(
            !header_texts.iter().any(|t| t.contains(old)),
            "old header text {old} must be gone: {header_texts:?}"
        );
    }
    assert!(!u.has("真实 SSH · xterm-256color"));
    assert!(!u.has("xterm-256color"));
    assert!(!u.visible("关闭工作区"));
    assert!(!u.visible("×") && !u.visible("＋") && !u.visible("+"));
    assert!(u.visible("终端 1"));

    // One real tab: active background/underline geometry and the H5 close slot.
    let tabs = u.tab_ids();
    assert_eq!(tabs.len(), 1, "one real terminal tab after login: {tabs:?}");
    let first = tabs[0].clone();
    assert!((first.1.height() - 44.0).abs() <= 0.51);
    assert!((first.1.left() - header.left()).abs() <= 0.51);
    let active = u.rect("terminal.tab.active");
    assert_eq!(active, first.1);
    let underline = u.underline_rects();
    assert_eq!(
        underline.len(),
        1,
        "exactly the active tab has the 2px accent line"
    );
    assert_eq!(underline[0].0, first.0);
    assert_eq!(
        (underline[0].1.width(), underline[0].1.height()),
        (active.width(), 2.0)
    );
    assert!((underline[0].1.top() - active.top()).abs() <= 0.51);
    let close = u.rect(&format!("terminal.tab.close:{}", first.0));
    assert_square(close, 25.0, "tab x ic");
    assert!(first.1.contains_rect(close));
    assert!((close.right() - (first.1.right() - 6.0)).abs() <= 0.75);

    // Plus ic follows the tab, opens a second real terminal, and the new tab
    // becomes active; the right side shows the real grid size + menu + More.
    let new_button = u.rect("terminal.tab.new");
    assert_square(new_button, 28.0, "tab plus ic");
    assert_eq!(new_button, u.rect("复制终端"));
    assert!((new_button.left() - (first.1.right() + 3.0)).abs() <= 1.0);
    let menu = u.rect("terminal.tabs.menu");
    assert_square(menu, 32.0, "terminal tabs menu");
    assert_eq!(menu, u.rect("终端标签菜单"));
    assert!(menu.right() <= header.right() - 7.0);
    let size_rect = u.rect("terminal.tabs.size");
    assert!(size_rect.right() < menu.left());
    assert!((size_rect.center().y - menu.center().y).abs() <= 0.75);
    let (cols, rows) = u
        .labels
        .iter()
        .find_map(|(text, _)| spaced_terminal_size(text))
        .unwrap_or_else(|| panic!("real terminal size label missing: {:?}", u.labels));
    assert!(
        cols >= 20 && rows >= 3,
        "implausible real grid {cols} x {rows}"
    );

    u.click_rect("terminal.tab.new");
    u.pump(10, |ui| ui.visible("终端 2"));
    let two = u.tab_ids();
    assert_eq!(
        two.len(),
        2,
        "plus ic must create a real second terminal: {two:?}"
    );
    let active_after_new = u.rect("terminal.tab.active");
    assert!(
        active_after_new.contains(u.find("终端 2")),
        "new terminal must become the active tab"
    );
    assert_eq!(u.underline_rects().len(), 1);
    assert_eq!(u.underline_rects()[0].0, two[1].0);

    // Switch by clicking the first tab title through the existing runtime path.
    u.click_text("终端 1");
    u.pump(5, |ui| {
        ui.rect("terminal.tab.active").contains(ui.find("终端 1"))
    });
    assert!(u.rect("terminal.tab.active").contains(u.find("终端 1")));
    assert_eq!(u.underline_rects()[0].0, two[0].0);

    // Close only the second terminal from its 25x25 X ic (real close dispatch).
    let second_pos = u.find("终端 2");
    let second_id = u.tab_id_containing(second_pos);
    assert_eq!(second_id, two[1].0);
    let second_close = u.rect(&format!("terminal.tab.close:{second_id}"));
    assert_square(second_close, 25.0, "second tab x ic");
    u.left(second_close.center());
    u.pump(10, |ui| !ui.visible("终端 2") && ui.tab_ids().len() == 1);
    assert!(u.visible("终端 1"));
    assert_eq!(u.app.active_real_host_id(), Some(host_id.as_str()));

    // Right-click a tab opens the same real host menu with 关闭工作区.
    u.right(u.find("终端 1"));
    u.pump(3, |ui| ui.visible("关闭工作区"));
    assert!(u.visible("关闭工作区"));
    u.key(Key::Escape, Mods::default());
    u.settle();
    assert!(!u.visible("关闭工作区"));

    // The visible 终端标签菜单 record_rect opens that same real menu, and
    // its 关闭工作区 item closes the workspace through the existing menu
    // action (generation retire + ledger cleanup), not a bypass.
    let old_generation = u
        .app
        .background_sftp_generation(&host_id)
        .expect("real SFTP projection state after connect");
    u.click_rect("terminal.tabs.menu");
    u.pump(3, |ui| ui.visible("关闭工作区"));
    assert!(u.has("编辑主机配置…") || u.has("查看主机配置"));
    u.click_text("关闭工作区");
    u.pump(10, |ui| ui.app.active_real_host_id().is_none());
    assert!(u.app.active_real_host_id().is_none());
    assert_eq!(u.app.background_sftp_generation(&host_id), None);
    assert!(
        u.visible("新建 SSH 连接"),
        "closing workspace returns to the real catalog"
    );

    // Reopening the same host must use a newer generation; old closed state is
    // never reused and the fresh real tab is usable for a new authenticated shell.
    u.login(&host_id, &server);
    assert!(u.visible("终端 1"));
    let new_generation = u
        .app
        .background_sftp_generation(&host_id)
        .expect("new real workspace generation after reopen");
    assert!(
        new_generation > old_generation,
        "reopened workspace generation must advance: old {old_generation}, new {new_generation}"
    );

    match previous {
        Some(v) => std::env::set_var("TERMPIER_DISABLE_KEYRING", v),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

#[test]
fn ansi_cells_repaint_on_theme_change_including_bold_and_inverse() {
    use egui::Color32;
    use termpier::theme::{contrast_ratio, Palette};
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let server = TestSshServer::start(ServerConfig::default());
    let (mut u, host_id) = Ui::with_host(&server, "ansi");
    u.login(&host_id, &server);
    // A single PTY write: toggling theme must repaint the same buffered cells.
    server.send_output(
        0,
        "[2J[H[0mD[97mW[37mN[1mB[0;7;97mI[0;38;2;12;34;56mR[38;5;202mX[0m",
    );
    u.pump(8, |ui| ui.visible("X") && ui.visible("I"));
    let mut colors = Vec::new();
    for _ in 0..2 {
        u.settle();
        let glyph = |s: &str| {
            *u.glyphs
                .get(s)
                .unwrap_or_else(|| panic!("missing glyph {s}"))
        };
        let white = glyph("W").0;
        let p = if glyph("D").0 == Palette::light().terminal_text {
            Palette::light()
        } else {
            Palette::dark()
        };
        assert_eq!(glyph("D").0, p.terminal_text);
        assert!(contrast_ratio(white, p.terminal_bg) >= 4.5, "{white:?}");
        assert_ne!(glyph("N").0, white);
        assert_eq!(glyph("B").0, white);
        let (fg, pos) = glyph("I");
        assert_eq!(fg, p.terminal_bg);
        assert!(u
            .fills
            .iter()
            .any(|(rect, color)| rect.contains(pos) && *color == white));
        assert_eq!(glyph("R").0, Color32::from_rgb(12, 34, 56));
        assert_eq!(glyph("X").0, Color32::from_rgb(255, 95, 0));
        colors.push((p.dark, white));
        u.click_rect("主题切换");
    }
    assert_ne!(colors[0].0, colors[1].0);
    assert_ne!(colors[0].1, colors[1].1);
}
