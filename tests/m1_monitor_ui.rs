//! Fifth-round T21 UI checks: compact H5 server overview, concise empty copy,
//! single-source topbar identity and the light-theme dark terminal palette.

mod b02_support;

use b02_support::{ServerConfig, TestSshServer};
use eframe::App;
use egui::{vec2, Context, Event, Key, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use termpier::app::TermPierApp;
use termpier::cli::{CliOptions, RunConfig};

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
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let run = RunConfig::from_options(&CliOptions {
            demo: false,
            data_dir: Some(dir.path().into()),
            ..Default::default()
        });
        let ctx = Context::default();
        let app =
            TermPierApp::new(&eframe::CreationContext::_new_kittest(ctx.clone()), run).unwrap();
        let mut s = Self {
            ctx,
            app,
            frame: eframe::Frame::_new_kittest(),
            w: 1440.0,
            h: 900.0,
            t: 1.0,
            labels: vec![],
            _dir: dir,
        };
        s.settle();
        s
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
    fn find_contains(&self, needle: &str) -> Pos2 {
        self.labels
            .iter()
            .rev()
            .find(|(text, _)| text.contains(needle))
            .unwrap_or_else(|| {
                panic!(
                    "missing label containing {needle}; visible tail: {:?}",
                    self.labels.iter().rev().take(25).collect::<Vec<_>>()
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
    fn left(&mut self, name: &str) {
        let pos = self.find_contains(name);
        self.click(pos, Btn::Primary);
    }
    fn left_exact(&mut self, name: &str) {
        let pos = self
            .labels
            .iter()
            .rev()
            .find(|(text, _)| text == name)
            .unwrap_or_else(|| panic!("missing exact label {name}"))
            .1;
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
    fn replace_text(&mut self, text: &str) {
        self.key(
            Key::A,
            Mods {
                ctrl: true,
                command: true,
                ..Mods::default()
            },
        );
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
}

static UI_LOCK: Mutex<()> = Mutex::new(());

fn add_local_host(u: &mut Ui, server: &TestSshServer, name: &str) {
    u.left("＋ 添加 SSH 主机");
    u.text(name);
    u.left("例如：192.0.2.10 或 api.internal");
    u.text("127.0.0.1");
    let port_pos = u.labels.iter().rev().find(|(t, _)| t == "22").unwrap().1;
    u.click(port_pos, Btn::Primary);
    u.replace_text(&server.port.to_string());
    u.left("例如：dev");
    u.text("dev");
    u.left("保存主机");
    u.pump(5, |ui| ui.visible("连接…"));
}

fn login_host(u: &mut Ui, server: &TestSshServer, secret: &str) {
    let shells_before = server.snapshot().shell_requests;
    u.left("连接…");
    u.pump(6, |ui| ui.has("SSH 登录"));
    u.pump(6, |ui| ui.visible("输入 SSH 口令"));
    u.left("输入 SSH 口令");
    u.text(secret);
    u.left_exact("连接");
    u.pump(8, |ui| {
        ui.visible("首次连接：确认主机密钥") || server.snapshot().shell_requests > shells_before
    });
    if u.visible("首次连接：确认主机密钥") {
        u.left("接受并继续");
    }
    u.pump_server(8, || server.snapshot().shell_requests > shells_before);
    u.pump(6, |ui| ui.has("终端 1"));
}

fn relative_luminance(c: egui::Color32) -> f32 {
    fn channel(v: u8) -> f32 {
        let s = v as f32 / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b())
}

fn contrast_ratio(a: egui::Color32, b: egui::Color32) -> f32 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

#[test]
fn empty_config_copy_is_concise_and_server_overview_keeps_real_actions() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let server = TestSshServer::start(ServerConfig::default());
    let mut u = Ui::new();

    // Empty normal mode stays a real empty state, with a single clear add entry
    // and the security note; no eyebrow, long feature pitch, demo copy or three
    // future-capability cards.
    assert!(u.visible("还没有 SSH 主机"));
    assert!(u.visible("添加第一台 SSH 主机"));
    for label in [
        "＋ 添加 SSH 主机",
        "新建分组",
        "导入 SSH 配置…",
        "导出安全配置…",
    ] {
        assert!(u.visible(label), "real empty-state entry missing: {label}");
    }
    assert!(u.has("首次连接会确认主机密钥（SHA256）"));
    for gone in [
        "SSH · 主机与工作区",
        "连接你的第一台服务器",
        "TermPier 把终端、文件和系统信息按服务器组织在同一个工作区。",
        "SFTP 浏览、只读预览、上传下载与远端文件操作。",
        "真实采集概览、进程、Docker 与 systemd 服务。",
        "演示模式使用独立配置目录",
    ] {
        assert!(
            !u.has(gone),
            "removed onboarding copy still visible: {gone}"
        );
    }

    add_local_host(&mut u, &server, "H5-主机");
    for heading in ["名称", "地址", "用户", "标签", "状态", "操作"] {
        assert!(
            u.visible(heading),
            "compact server table heading missing: {heading}"
        );
    }
    for value in ["H5-主机", "dev", "未连接", "连接…", "编辑配置", "更多"] {
        assert!(
            u.visible(value) || u.has(value),
            "overview value missing: {value}"
        );
    }
    assert!(u.visible(&format!("127.0.0.1:{}", server.port)));
    assert!(u.visible("仅收藏"));
    assert!(u.visible("最近优先"));
    assert!(u.has("标签筛选"));
    let identity = format!("dev@127.0.0.1:{}", server.port);
    assert!(
        u.labels
            .iter()
            .any(|(text, pos)| text == &identity && pos.y < 80.0),
        "topbar identity must be user@address:port, not user@hostname: {:?}",
        u.labels.iter().rev().take(30).collect::<Vec<_>>()
    );
    assert!(
        !u.labels
            .iter()
            .any(|(text, _)| text.contains("dev@H5-主机")),
        "config display name must not be inserted inside user@address:port"
    );
    let switcher = u
        .labels
        .iter()
        .find(|(text, _)| text.contains("H5-主机") && text.contains('▾'))
        .expect("host switcher label");
    assert!(
        !switcher.0.contains("未连接"),
        "switcher must not repeat connection state; chip is the single source: {}",
        switcher.0
    );
    assert!(u.visible("未连接"), "state chip should show 未连接 once");
    for gone in [
        "点击「连接…」会建立到该主机的真实 SSH 连接",
        "连接与分组 · 本机配置，不自动连接",
        "环境标记",
        "连接状态",
    ] {
        assert!(
            !u.has(gone),
            "old large detail-card copy still visible: {gone}"
        );
    }
    for label in ["移至分组…", "☆ 收藏", "编辑标签…"] {
        assert!(
            u.visible(label),
            "selected-row real action missing: {label}"
        );
    }
    // More keeps the existing real host menu reachable (edit/move/delete…).
    u.left_exact("更多");
    for label in ["编辑主机配置…", "移至分组…", "删除主机配置…"] {
        assert!(u.visible(label), "host menu lost real operation: {label}");
    }
    u.key(Key::Escape, Mods::default());

    // A second host renders its own compact row actions; only the selected row
    // uses the legacy ellipsis/full wording so existing UI flows remain exact.
    add_local_host(&mut u, &server, "H5-第二");
    assert!(u.visible("H5-主机") && u.visible("H5-第二"));
    assert!(u.visible("连接…") && u.visible("编辑配置"));
    assert!(u.visible("连接") && u.visible("编辑"));
}

#[test]
fn connected_topbar_identity_is_user_address_port_and_light_theme_uses_dark_terminal() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let server = TestSshServer::start(ServerConfig::default());
    let mut u = Ui::new();
    add_local_host(&mut u, &server, "H5-conn");
    login_host(&mut u, &server, "test-secret");

    let identity = format!("dev@127.0.0.1:{}", server.port);
    assert!(
        u.labels
            .iter()
            .any(|(text, pos)| text == &identity && pos.y < 80.0),
        "connected topbar identity must be user@address:port: {:?}",
        u.labels.iter().rev().take(30).collect::<Vec<_>>()
    );
    assert!(
        !u.labels.iter().any(|(text, _)| {
            text.contains("dev@H5-conn  127") || text.contains("dev@H5-conn 127")
        }),
        "host.name must not be inserted inside the user@address:port identity"
    );
    assert!(u.visible("已连接"), "live workspace state chip");
    assert!(u.has("· 已连接"), "status bar follows the live real status");
    assert!(
        u.labels.iter().any(|(text, _)| text.contains("H5-conn")
            && text.contains('▾')
            && !text.contains("未连接")),
        "switcher keeps only group/host navigation, never a duplicate 未连接"
    );

    // Light application chrome now wraps the H5 dark high-contrast terminal
    // surface. Keep these thresholds aligned with theme::tests.
    let p = termpier::theme::Palette::light();
    assert!(!p.dark, "application chrome remains light");
    assert!(relative_luminance(p.terminal_bg) < 0.02);
    assert!(relative_luminance(p.terminal_bar) < 0.03);
    assert!(contrast_ratio(p.terminal_text, p.terminal_bg) >= 12.0);
    for (name, fg) in [
        ("text", p.terminal_text),
        ("muted", p.terminal_muted),
        ("prompt", p.terminal_prompt),
        ("error", p.terminal_error),
        ("system", p.terminal_system),
        ("banner", p.terminal_banner),
    ] {
        assert!(
            contrast_ratio(fg, p.terminal_bg) >= 7.0,
            "light-theme terminal {name} must stay high contrast"
        );
    }
}
