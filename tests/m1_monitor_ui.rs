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
use termpier::config::ConfigState;
use termpier::model::{EnvTag, GroupKind, SshHostDraft};
use termpier::store::{Profile, Store};

struct Ui {
    ctx: Context,
    app: TermPierApp,
    frame: eframe::Frame,
    w: f32,
    h: f32,
    t: f64,
    labels: Vec<(String, Pos2)>,
    text_rects: Vec<(String, Rect)>,
    _dir: TempDir,
}

impl Ui {
    fn new() -> Self {
        Self::with_config(|_| {})
    }

    fn with_config(seed: impl FnOnce(&mut ConfigState)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let run = RunConfig::from_options(&CliOptions {
            demo: false,
            data_dir: Some(dir.path().into()),
            ..Default::default()
        });
        {
            let mut store = Store::open(&run.db_path, Profile::Normal).unwrap();
            let mut config = ConfigState::default();
            seed(&mut config);
            store.save_config(&config).unwrap();
        }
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
            text_rects: vec![],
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
        self.text_rects.clear();
        for cs in out.shapes {
            if let egui::Shape::Text(t) = cs.shape {
                if t.visual_bounding_rect().intersects(cs.clip_rect) {
                    let rect = t.visual_bounding_rect();
                    self.labels
                        .push((t.galley.text().to_owned(), rect.center()));
                    self.text_rects.push((t.galley.text().to_owned(), rect));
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

fn rendered_hosts(u: &Ui) -> Vec<String> {
    let mut names: Vec<String> = u
        .app
        .ssh_overview_geometry()
        .map(|(_, rows)| rows.into_iter().map(|(name, _, _)| name).collect())
        .unwrap_or_default();
    names.sort();
    names
}

/// The visible count painted at the right edge of a group-filter row
/// (same label y-band, ascii digits only).
fn rendered_filter_count(u: &Ui, label: &str) -> Option<usize> {
    let y = u.labels.iter().rev().find(|(text, _)| text == label)?.1.y;
    u.labels
        .iter()
        .filter(|(text, pos)| {
            (pos.y - y).abs() < 8.0 && !text.is_empty() && text.chars().all(|c| c.is_ascii_digit())
        })
        .filter_map(|(text, _)| text.parse::<usize>().ok())
        .next()
}

fn assert_columns_aligned(header: &[Rect; 6], row: &[Rect; 6], context: &str) {
    for column in 0..6 {
        let delta = (header[column].left() - row[column].left()).abs();
        assert!(
            delta <= 2.0,
            "{context}: column {column} header left {:.2} vs data left {:.2} (delta {delta:.2})",
            header[column].left(),
            row[column].left()
        );
        let width_delta = (header[column].width() - row[column].width()).abs();
        assert!(
            width_delta <= 2.0,
            "{context}: column {column} width delta {width_delta:.2}"
        );
    }
}

fn row_for<'a>(rows: &'a [(String, bool, [Rect; 6])], name: &str) -> &'a (String, bool, [Rect; 6]) {
    rows.iter()
        .find(|(row_name, _, _)| row_name == name)
        .unwrap_or_else(|| panic!("missing rendered row {name}; rows: {rows:?}"))
}

#[test]
fn server_overview_shared_geometry_aligns_header_and_selected_or_unselected_rows() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut u = Ui::with_config(|config| {
        let ga = config
            .add_group(GroupKind::Ssh, "几何分组-A", None)
            .unwrap();
        let gb = config
            .add_group(GroupKind::Ssh, "几何分组-B", None)
            .unwrap();
        let h1 = config
            .add_ssh_host(SshHostDraft {
                name: "geo-A".into(),
                address: "192.0.2.5".into(),
                port: 22,
                username: "dev".into(),
                env: EnvTag::Test,
                group_id: Some(ga.id.clone()),
            })
            .unwrap();
        let h2 = config
            .add_ssh_host(SshHostDraft {
                name: "geo-B-longer-name".into(),
                address: "10.20.30.40".into(),
                port: 2222,
                username: "ops".into(),
                env: EnvTag::Production,
                group_id: Some(gb.id.clone()),
            })
            .unwrap();
        let short = config.add_tag("短").unwrap();
        let long = config.add_tag("长标签-数据库-华东").unwrap();
        config
            .set_ssh_host_tags(&h1.id, &[short.id.clone()])
            .unwrap();
        config
            .set_ssh_host_tags(&h2.id, &[long.id.clone()])
            .unwrap();
    });
    u.settle();
    assert_eq!(
        u.w, 1440.0,
        "geometry contract is measured at 1440 logical width"
    );
    assert_eq!(u.h, 900.0);
    assert_eq!(u.labels.iter().filter(|(t, _)| t == "名称").count(), 1);
    let (header, rows) = u
        .app
        .ssh_overview_geometry()
        .expect("server overview must record real header/data cell rects");
    assert_eq!(rows.len(), 2);
    let a = row_for(&rows, "geo-A");
    let b = row_for(&rows, "geo-B-longer-name");
    assert!(a.1, "the first configured host is selected at startup");
    assert!(!b.1, "the other row is unselected");
    assert_columns_aligned(&header, &a.2, "geo-A selected");
    assert_columns_aligned(&header, &b.2, "geo-B unselected");
    for column in 0..6 {
        assert!(
            (a.2[column].left() - b.2[column].left()).abs() <= 2.0,
            "selected vs unselected x mismatch at column {column}"
        );
    }
    // Different name/address/tag lengths must not move the first text start:
    // compare actual egui text bounding rect lefts, not just that labels exist.
    let header_left = u
        .text_rects
        .iter()
        .find(|(text, _)| text == "名称")
        .expect("header text shape")
        .1
        .left();
    let a_left = u
        .text_rects
        .iter()
        .find(|(text, _)| text == "geo-A")
        .expect("geo-A text shape")
        .1
        .left();
    let b_left = u
        .text_rects
        .iter()
        .find(|(text, _)| text == "geo-B-longer-name")
        .expect("geo-B text shape")
        .1
        .left();
    assert!(
        (header_left - a_left).abs() <= 2.0,
        "first-column content start: header left {header_left:.2} vs geo-A left {a_left:.2}"
    );
    assert!(
        (header_left - b_left).abs() <= 2.0,
        "first-column content start: header left {header_left:.2} vs geo-B left {b_left:.2}"
    );

    // Select the other host: the expanded action line must not shift any
    // first-line column x; selected -> unselected also keeps its cell rects.
    let a_before = a.2;
    let b_before = b.2;
    let header_before = header;
    u.left_exact("geo-B-longer-name");
    u.settle();
    let (header2, rows2) = u
        .app
        .ssh_overview_geometry()
        .expect("geometry after selection change");
    let a2 = row_for(&rows2, "geo-A");
    let b2 = row_for(&rows2, "geo-B-longer-name");
    assert!(!a2.1, "geo-A became unselected");
    assert!(b2.1, "geo-B is now selected");
    assert_columns_aligned(&header2, &b2.2, "geo-B selected after click");
    assert_columns_aligned(&header2, &a2.2, "geo-A unselected after click");
    for column in 0..6 {
        assert!(
            (b2.2[column].left() - b_before[column].left()).abs() <= 2.0,
            "selected second line moved geo-B column {column}"
        );
        assert!(
            (a2.2[column].left() - a_before[column].left()).abs() <= 2.0,
            "unselected geo-A column {column} moved after selection change"
        );
        assert!(
            (header2[column].left() - header_before[column].left()).abs() <= 2.0,
            "header column {column} moved after selection change"
        );
    }
    assert!(
        u.visible("移至分组…"),
        "selected row has the expanded action line"
    );
    assert!(u.visible("连接…") && u.visible("编辑配置"));
    let header_left2 = u
        .text_rects
        .iter()
        .find(|(text, _)| text == "名称")
        .expect("header text shape after click")
        .1
        .left();
    let b_left2 = u
        .text_rects
        .iter()
        .find(|(text, _)| text == "geo-B-longer-name")
        .expect("geo-B text shape after click")
        .1
        .left();
    assert!(
        (header_left2 - b_left2).abs() <= 2.0,
        "selected-row first-column content start: header {header_left2:.2} vs geo-B {b_left2:.2}"
    );
}

#[test]
fn server_overview_group_filter_clicks_combine_and_keep_collapse_separate() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut group_a_id = String::new();
    let mut group_b_id = String::new();
    let mut u = Ui::with_config(|config| {
        let ga = config.add_group(GroupKind::Ssh, "分组-A", None).unwrap();
        let gb = config.add_group(GroupKind::Ssh, "分组-B", None).unwrap();
        group_a_id = ga.id.clone();
        group_b_id = gb.id.clone();
        let a1 = config
            .add_ssh_host(SshHostDraft {
                name: "alpha-A".into(),
                address: "192.0.2.10".into(),
                port: 22,
                username: "dev".into(),
                env: EnvTag::Test,
                group_id: Some(ga.id.clone()),
            })
            .unwrap();
        let a2 = config
            .add_ssh_host(SshHostDraft {
                name: "alpha-A-two".into(),
                address: "10.0.0.5".into(),
                port: 2222,
                username: "dev".into(),
                env: EnvTag::Test,
                group_id: Some(ga.id.clone()),
            })
            .unwrap();
        let b1 = config
            .add_ssh_host(SshHostDraft {
                name: "beta-B".into(),
                address: "172.16.1.20".into(),
                port: 2200,
                username: "deploy".into(),
                env: EnvTag::Production,
                group_id: Some(gb.id.clone()),
            })
            .unwrap();
        let u1 = config
            .add_ssh_host(SshHostDraft {
                name: "loose-U".into(),
                address: "203.0.113.9".into(),
                port: 22,
                username: "ops".into(),
                env: EnvTag::Test,
                group_id: None,
            })
            .unwrap();
        let prod = config.add_tag("生产").unwrap();
        let test = config.add_tag("测试").unwrap();
        config
            .set_ssh_host_tags(&a1.id, &[prod.id.clone()])
            .unwrap();
        config
            .set_ssh_host_tags(&a2.id, &[test.id.clone()])
            .unwrap();
        config
            .set_ssh_host_tags(&b1.id, &[prod.id.clone()])
            .unwrap();
        config
            .set_ssh_host_tags(&u1.id, &[test.id.clone()])
            .unwrap();
        // Only alpha-A is a favorite.
        config
            .ssh_hosts
            .iter_mut()
            .find(|host| host.name == "alpha-A")
            .unwrap()
            .favorite = true;
    });
    u.settle();
    let all_names = vec!["alpha-A", "alpha-A-two", "beta-B", "loose-U"];
    let group_a_names = vec!["alpha-A", "alpha-A-two"];
    assert_eq!(rendered_hosts(&u), {
        let mut names = all_names.clone();
        names.sort();
        names
    });
    assert_eq!(u.app.ssh_group_filter_key(), "all");
    // Fixed entries always exist and show real counts even without custom groups.
    assert!(u.visible("全部服务器"));
    assert!(u.visible("未分组"));
    assert_eq!(rendered_filter_count(&u, "全部服务器"), Some(4));
    assert_eq!(rendered_filter_count(&u, "未分组"), Some(1));
    assert_eq!(rendered_filter_count(&u, "分组-A"), Some(2));
    assert_eq!(rendered_filter_count(&u, "分组-B"), Some(1));

    // Real egui clicks on the names: A -> B -> ungrouped -> all.
    u.left_exact("分组-A");
    assert_eq!(u.app.ssh_group_filter_key(), format!("group:{group_a_id}"));
    assert_eq!(rendered_hosts(&u), group_a_names);
    assert_eq!(u.app.ssh_overview_geometry().unwrap().1.len(), 2);
    u.left_exact("分组-B");
    assert_eq!(u.app.ssh_group_filter_key(), format!("group:{group_b_id}"));
    assert_eq!(rendered_hosts(&u), vec!["beta-B"]);
    assert_eq!(u.app.ssh_overview_geometry().unwrap().1.len(), 1);
    u.left_exact("未分组");
    assert_eq!(u.app.ssh_group_filter_key(), "ungrouped");
    assert_eq!(rendered_hosts(&u), vec!["loose-U"]);
    assert_eq!(u.app.ssh_overview_geometry().unwrap().1.len(), 1);
    u.left_exact("全部服务器");
    assert_eq!(u.app.ssh_group_filter_key(), "all");
    assert_eq!(rendered_hosts(&u), {
        let mut names = all_names.clone();
        names.sort();
        names
    });
    assert_eq!(u.app.ssh_overview_geometry().unwrap().1.len(), 4);

    // Filter by group A; clicking the collapse arrow is a separate hit target:
    // it only toggles collapsed_groups, never the filter or rendered host set.
    u.left_exact("分组-A");
    assert_eq!(u.app.ssh_group_filter_key(), format!("group:{group_a_id}"));
    let a_name_pos = u
        .labels
        .iter()
        .rev()
        .find(|(text, _)| text == "分组-A")
        .unwrap()
        .1;
    let arrow_pos = u
        .labels
        .iter()
        .filter(|(text, pos)| {
            text == "▾" && (pos.y - a_name_pos.y).abs() < 8.0 && pos.x < a_name_pos.x
        })
        .min_by(|(_, a), (_, b)| {
            (a.x - a_name_pos.x)
                .abs()
                .total_cmp(&(b.x - a_name_pos.x).abs())
        })
        .expect("group-A expand arrow")
        .1;
    u.click(arrow_pos, Btn::Primary);
    assert_eq!(u.app.ssh_group_filter_key(), format!("group:{group_a_id}"));
    assert_eq!(rendered_hosts(&u), group_a_names);
    assert!(
        u.labels
            .iter()
            .any(|(text, pos)| text == "▸" && (pos.y - a_name_pos.y).abs() < 8.0),
        "arrow click must collapse the group (▾ -> ▸)"
    );
    let collapsed_arrow = u
        .labels
        .iter()
        .find(|(text, pos)| text == "▸" && (pos.y - a_name_pos.y).abs() < 8.0)
        .unwrap()
        .1;
    u.click(collapsed_arrow, Btn::Primary);
    assert_eq!(u.app.ssh_group_filter_key(), format!("group:{group_a_id}"));
    assert_eq!(rendered_hosts(&u), group_a_names);
    assert!(
        u.labels
            .iter()
            .any(|(text, pos)| text == "▾" && (pos.y - a_name_pos.y).abs() < 8.0),
        "second arrow click expands again"
    );

    // Group management stays available through right-click and ⋯ (more).
    let name_pos = u
        .labels
        .iter()
        .rev()
        .find(|(text, _)| text == "分组-A")
        .unwrap()
        .1;
    u.click(name_pos, Btn::Secondary);
    assert!(u.visible("删除分组…"), "right-click Group menu must remain");
    u.key(Key::Escape, Mods::default());
    u.left_exact("⋯");
    assert!(u.visible("删除分组…"), "⋯ Group menu must remain");
    u.key(Key::Escape, Mods::default());
    assert_eq!(u.app.ssh_group_filter_key(), format!("group:{group_a_id}"));

    // Group filter composes with 仅收藏 and search through ssh_host_visible;
    // no match is a real empty result, never another group's rows.
    u.left_exact("仅收藏");
    assert_eq!(rendered_hosts(&u), vec!["alpha-A"]);
    u.left_exact("搜索主机名/地址/用户/标签");
    u.text("two");
    assert!(u.visible("没有符合当前筛选条件的主机"));
    assert!(u.app.ssh_overview_geometry().is_none());
    assert!(!u.has("alpha-A-two"));
    u.left_exact("清除筛选");
    assert_eq!(u.app.ssh_group_filter_key(), "all");
    assert_eq!(rendered_hosts(&u), {
        let mut names = all_names.clone();
        names.sort();
        names
    });

    // Tag filter composes with the stable group-id filter, and clear restores
    // the full server list (search/favorite/tag/group all reset).
    u.left_exact("标签筛选");
    u.text("生产");
    assert_eq!(rendered_hosts(&u), {
        let mut names = vec!["alpha-A", "beta-B"];
        names.sort();
        names
    });
    u.left_exact("分组-B");
    assert_eq!(rendered_hosts(&u), vec!["beta-B"]);
    u.left_exact("分组-A");
    assert_eq!(rendered_hosts(&u), vec!["alpha-A"]);
    u.left_exact("清除筛选");
    assert_eq!(u.app.ssh_group_filter_key(), "all");
    assert_eq!(rendered_hosts(&u), {
        let mut names = all_names.clone();
        names.sort();
        names
    });
}
