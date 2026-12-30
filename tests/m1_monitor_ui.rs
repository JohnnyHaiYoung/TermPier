//! GATE-UI-H5-PRE migration of the T21 monitor UI checks: H5 7-column server
//! overview, concise empty copy, connected switcher identity, statusbar footer
//! and the H5 light/dark terminal token contrast.

mod b02_support;

use b02_support::{ServerConfig, TestSshServer};
use eframe::App;
use egui::{pos2, vec2, Context, Event, Key, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use termpier::app::{widgets, TermPierApp};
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
    clipboard: Vec<String>,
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
            clipboard: vec![],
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
        for command in &out.platform_output.commands {
            if let egui::OutputCommand::CopyText(text) = command {
                self.clipboard.push(text.clone());
            }
        }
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
    fn exact_pos(&self, name: &str) -> Pos2 {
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
    fn rect(&self, key: &str) -> Rect {
        widgets::recorded_rect(&self.ctx, key).unwrap_or_else(|| {
            panic!(
                "missing recorded rect {key}; known keys: {:?}",
                widgets::ui_rects(&self.ctx)
                    .into_iter()
                    .map(|r| r.key)
                    .collect::<Vec<_>>()
            )
        })
    }
    fn has_rect(&self, key: &str) -> bool {
        widgets::recorded_rect(&self.ctx, key).is_some()
    }
    fn click_key(&mut self, key: &str) {
        let pos = self.rect(key).center();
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
    // H5 toolbar primary action; the old "＋ 添加 SSH 主机" wording is gone.
    u.left_exact("新建 SSH 连接");
    u.text(name);
    u.left("例如：192.0.2.10 或 api.internal");
    u.text("127.0.0.1");
    let port_pos = u.labels.iter().rev().find(|(t, _)| t == "22").unwrap().1;
    u.click(port_pos, Btn::Primary);
    u.replace_text(&server.port.to_string());
    u.left("例如：dev");
    u.text("dev");
    u.left("保存主机");
    u.pump(5, |ui| ui.visible("连接"));
}

fn login_host(u: &mut Ui, server: &TestSshServer, secret: &str) {
    let shells_before = server.snapshot().shell_requests;
    u.left_exact("连接");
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

    // Empty normal mode stays a real, concise empty state: one primary add
    // entry, the three real toolbar entries, a fixed footer, security note and
    // no fake onboarding cards / demo copy.
    assert!(u.visible("还没有 SSH 主机"));
    assert!(!u.has("添加第一台 SSH 主机"));
    for label in ["新建 SSH 连接", "导入 OpenSSH", "导出"] {
        assert!(
            u.visible(label),
            "new H5 empty-state entry missing: {label}"
        );
    }
    assert!(
        u.has_rect("新建分组"),
        "the icon-only new-group action must remain accessible"
    );
    assert!(
        !u.visible("新建分组"),
        "H5 moves new-group to an icon button, not a text toolbar button"
    );
    assert!(u.visible("全部服务器") && u.visible("未分组"));
    assert!(u.visible("显示 0 / 0 台"));
    assert!(u.has("首次连接会确认主机密钥（SHA256）"));
    for gone in [
        "SSH · 主机与工作区",
        "连接你的第一台服务器",
        "TermPier 把终端、文件和系统信息按服务器组织在同一个工作区。",
        "SFTP 浏览、只读预览、上传下载与远端文件操作。",
        "真实采集概览、进程、Docker 与 systemd 服务。",
        "演示模式使用独立配置目录",
        "＋ 添加 SSH 主机",
        "导入 SSH 配置…",
        "导出安全配置…",
    ] {
        assert!(
            !u.has(gone),
            "removed onboarding copy/entry still visible: {gone}"
        );
    }

    add_local_host(&mut u, &server, "H5-主机");
    for heading in [
        "系统",
        "延迟(ms)",
        "名称",
        "地址",
        "服务器信息",
        "标签",
        "操作",
    ] {
        assert!(
            u.visible(heading),
            "H5 7-column server table heading missing: {heading}"
        );
    }
    assert!(u.visible("H5-主机"));
    assert!(u.visible("未连接"));
    assert!(u.visible("连接"));
    assert!(u.visible("待首次连接"));
    assert!(u.visible("未设置标签"));
    assert!(u.visible("127.0.0.1"));
    assert!(u.visible(&format!("dev · {}", server.port)));
    assert!(u.visible("显示 1 / 1 台"));
    assert!(u.has_rect("仅看收藏"));
    assert!(u.has_rect("搜索 SSH 主机"));
    assert!(u.has("搜索名称、地址、用户、标签或备注"));
    for gone in ["连接…", "编辑配置", "更多", "最近优先", "标签筛选"] {
        assert!(
            !u.has(gone),
            "retired overview control still visible: {gone}"
        );
    }
    let (_, rows, _) = u
        .app
        .ssh_overview_geometry()
        .expect("new H5 row geometry after adding a host");
    assert_eq!(rows.len(), 1);
    let host_id = rows[0].0.clone();
    for prefix in [
        "ssh.host.edit",
        "ssh.host.more",
        "ssh.host.copy",
        "ssh.host.connect",
    ] {
        assert!(
            u.has_rect(&format!("{prefix}:{host_id}")),
            "H5 row action must be a real recorded control: {prefix}"
        );
    }

    // H5 catalog with no active workspace has no topbar host switcher yet;
    // the footer already owns user@address:port + UTF-8 and the real state.
    // (The connected workspace switcher user@host.name is asserted in test 2.)
    let status_identity = format!("dev@127.0.0.1:{}", server.port);
    assert!(
        u.labels
            .iter()
            .any(|(text, pos)| text == &status_identity && pos.y > u.h - 40.0),
        "statusbar must own user@address:port: {status_identity}"
    );
    assert!(
        u.labels
            .iter()
            .any(|(text, pos)| text == "UTF-8" && pos.y > u.h - 40.0),
        "statusbar encoding token must remain"
    );
    assert!(u.has_rect("statusbar.disconnected"));
    assert!(
        !u.labels.iter().any(|(text, pos)| pos.y < 80.0
            && (text.contains('@')
                || text.contains("127.0.0.1")
                || text == "已连接"
                || text == "未连接")),
        "H5 catalog topbar must not show a legacy identity/state chip before a workspace exists"
    );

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
    // Old selected-row inline actions moved into the complete More menu.
    for gone in ["移至分组…", "☆ 收藏", "编辑标签…"] {
        assert!(
            !u.visible(gone),
            "expanded second-line action must not be visible without opening More: {gone}"
        );
    }
    u.click_key(&format!("ssh.host.more:{host_id}"));
    for label in [
        "查看主机配置",
        "编辑主机配置…",
        "移至分组…",
        "收藏",
        "编辑标签…",
        "删除主机配置…",
    ] {
        assert!(
            u.visible(label),
            "host More menu lost real operation: {label}"
        );
    }
    u.left_exact("移至分组…");
    u.pump(4, |ui| ui.has("移动 SSH 主机"));
    u.key(Key::Escape, Mods::default());
    u.pump(2, |ui| !ui.has("移动 SSH 主机"));

    // A second host renders its own H5 row actions; there is no legacy
    // "⋯/更多" text or selected-only expanded action strip anymore.
    add_local_host(&mut u, &server, "H5-第二");
    assert!(u.visible("H5-主机") && u.visible("H5-第二"));
    assert_eq!(
        u.labels.iter().filter(|(text, _)| text == "连接").count(),
        2,
        "each visible host row has its own real 连接 action"
    );
    let (_, rows2, _) = u
        .app
        .ssh_overview_geometry()
        .expect("both host rows must remain in geometry");
    assert_eq!(rows2.len(), 2);
    for (id, _, _, _, _) in &rows2 {
        assert!(u.has_rect(&format!("ssh.host.edit:{id}")));
        assert!(u.has_rect(&format!("ssh.host.more:{id}")));
        assert!(u.has_rect(&format!("ssh.host.copy:{id}")));
        assert!(u.has_rect(&format!("ssh.host.connect:{id}")));
    }
    assert!(!u.visible("编辑配置") && !u.visible("更多") && !u.visible("连接…"));
}

#[test]
fn connected_topbar_identity_uses_user_host_name_and_light_terminal_tokens() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let server = TestSshServer::start(ServerConfig::default());
    let mut u = Ui::new();
    add_local_host(&mut u, &server, "H5-conn");
    login_host(&mut u, &server, "test-secret");

    // H5 workspace switcher = user@host.name (display name), not address:port.
    let switcher_identity = "dev@H5-conn";
    assert_eq!(
        u.labels
            .iter()
            .filter(|(text, pos)| text == switcher_identity && pos.y < 80.0)
            .count(),
        1,
        "connected H5 switcher identity must be exactly user@host.name: {:?}",
        u.labels.iter().rev().take(40).collect::<Vec<_>>()
    );
    let status_identity = format!("dev@127.0.0.1:{}", server.port);
    assert!(
        u.labels
            .iter()
            .any(|(text, pos)| text == &status_identity && pos.y > u.h - 40.0),
        "bottom statusbar must keep user@address:port"
    );
    assert!(
        u.labels
            .iter()
            .any(|(text, pos)| text == "UTF-8" && pos.y > u.h - 40.0),
        "statusbar encoding token UTF-8 must remain"
    );
    assert!(
        !u.labels
            .iter()
            .any(|(text, pos)| pos.y < 80.0 && text.contains("127.0.0.1")),
        "address:port identity must not leak back into the topbar: {:?}",
        u.labels
            .iter()
            .filter(|(_, pos)| pos.y < 80.0)
            .collect::<Vec<_>>()
    );
    assert!(
        !u.labels
            .iter()
            .any(|(text, _)| { text.contains("dev@H5-conn") && text.contains("127.0.0.1") }),
        "host.name must not be combined with address:port"
    );
    let switcher_rect = u.rect("hostSwitcher");
    assert!(switcher_rect.center().y < 80.0);
    assert!(u.has_rect("hostSwitcher.connected"));
    assert!(u.has_rect("statusbar.connected"));
    assert!(u.visible("已连接"), "live H5 status text in the bottom bar");
    assert!(
        !u.labels.iter().any(|(text, pos)| pos.y < 80.0
            && (text == "已连接" || text == "未连接" || text.contains("· 已连接"))),
        "H5 topbar uses the state dot only; no old duplicate state chip: {:?}",
        u.labels
            .iter()
            .filter(|(_, pos)| pos.y < 80.0)
            .collect::<Vec<_>>()
    );

    // H5 light chrome wraps a light terminal. Its semantic tokens changed from
    // the old dark terminal surface; assert the exact new colors and contrast.
    let light = termpier::theme::Palette::light();
    assert!(!light.dark, "application chrome remains light");
    assert_eq!(
        light.terminal_bg,
        egui::Color32::from_rgb(0xfc, 0xfd, 0xff),
        "light terminal background token"
    );
    assert_eq!(
        light.terminal_text,
        egui::Color32::from_rgb(0x1c, 0x2b, 0x42),
        "light terminal foreground token"
    );
    assert!(
        relative_luminance(light.terminal_bg) > 0.9,
        "H5 light terminal surface must stay light"
    );
    assert!(
        contrast_ratio(light.terminal_text, light.terminal_bg) >= 7.0,
        "light terminal text contrast must remain at least 7:1 (got {:.2})",
        contrast_ratio(light.terminal_text, light.terminal_bg)
    );
    for (name, fg) in [
        ("text", light.terminal_text),
        ("muted", light.terminal_muted),
        ("prompt", light.terminal_prompt),
        ("error", light.terminal_error),
        ("system", light.terminal_system),
        ("banner", light.terminal_banner),
    ] {
        assert!(
            contrast_ratio(fg, light.terminal_bg) >= 4.5,
            "light-theme terminal {name} must stay readable (got {:.2})",
            contrast_ratio(fg, light.terminal_bg)
        );
    }
    let dark = termpier::theme::Palette::dark();
    assert!(dark.dark);
    assert_eq!(dark.terminal_bg, egui::Color32::from_rgb(0x0b, 0x10, 0x17));
    assert_eq!(
        dark.terminal_text,
        egui::Color32::from_rgb(0xe0, 0xe8, 0xf2)
    );
    assert!(
        contrast_ratio(dark.terminal_text, dark.terminal_bg) >= 7.0,
        "dark terminal tokens/contrast must remain unchanged"
    );
}

fn rendered_hosts(u: &Ui) -> Vec<String> {
    let Some((_, rows, _)) = u.app.ssh_overview_geometry() else {
        return vec![];
    };
    let mut names: Vec<String> = rows.into_iter().map(|(_, name, _, _, _)| name).collect();
    names.sort();
    names
}

/// The visible count painted in the left sidebar choice row. Pick the leftmost
/// matching label because tag names (e.g. 生产/测试) also appear as row badges;
/// then read the ascii-digit count in the same sidebar y-band.
fn rendered_filter_count(u: &Ui, label: &str) -> Option<usize> {
    let (label_text, label_pos) = u
        .labels
        .iter()
        .filter(|(text, _)| text == label)
        .min_by(|a, b| a.1.x.total_cmp(&b.1.x))?;
    let _ = label_text;
    let label_pos = *label_pos;
    u.labels
        .iter()
        .filter(|(text, pos)| {
            (pos.y - label_pos.y).abs() < 8.0
                && !text.is_empty()
                && text.chars().all(|c| c.is_ascii_digit())
                && pos.x < label_pos.x + 280.0
        })
        .find_map(|(text, _)| text.parse::<usize>().ok())
}

fn assert_columns_aligned(header: &[Rect; 7], row: &[Rect; 7], context: &str) {
    for column in 0..7 {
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

type OverviewGeometryRow = (String, String, bool, [Rect; 7], Rect);

fn row_for<'a>(rows: &'a [OverviewGeometryRow], name: &str) -> &'a OverviewGeometryRow {
    rows.iter()
        .find(|(_, row_name, _, _, _)| row_name == name)
        .unwrap_or_else(|| panic!("missing rendered row {name}; rows: {rows:?}"))
}

fn text_left_in_band(u: &Ui, text: &str, y: f32) -> Option<f32> {
    u.text_rects
        .iter()
        .filter(|(t, r)| t == text && (r.center().y - y).abs() < 24.0)
        .map(|(_, r)| r.left())
        .next()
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
    let header_labels = [
        "系统",
        "延迟(ms)",
        "名称",
        "地址",
        "服务器信息",
        "标签",
        "操作",
    ];
    for label in header_labels {
        assert!(
            u.labels.iter().any(|(text, _)| text == label),
            "H5 7-column header text missing: {label}"
        );
    }
    let (header, rows, header_rect) = u
        .app
        .ssh_overview_geometry()
        .expect("server overview must record real header/data cell rects");
    assert_eq!(rows.len(), 2);
    assert!(
        (header_rect.height() - 36.0).abs() <= 0.5,
        "shared H5 header strip must be 36px high"
    );
    let a = row_for(&rows, "geo-A");
    let b = row_for(&rows, "geo-B-longer-name");
    let a_id = a.0.clone();
    let b_id = b.0.clone();
    assert!(a.2, "the first configured host is selected at startup");
    assert!(!b.2, "the other row is unselected");
    assert!(
        (a.4.height() - 66.0).abs() <= 1.0,
        "selected H5 row height must stay ~66px: {:.2}",
        a.4.height()
    );
    assert!(
        (b.4.height() - 66.0).abs() <= 1.0,
        "unselected H5 row height must stay ~66px: {:.2}",
        b.4.height()
    );
    assert!(
        (a.4.height() - b.4.height()).abs() <= 1.0,
        "selected/unselected row height difference must be <=1px"
    );
    assert_columns_aligned(&header, &a.3, "geo-A selected");
    assert_columns_aligned(&header, &b.3, "geo-B unselected");
    for column in 0..7 {
        assert!(
            (a.3[column].left() - b.3[column].left()).abs() <= 2.0,
            "selected vs unselected x mismatch at column {column}"
        );
        assert!(
            (a.3[column].width() - b.3[column].width()).abs() <= 2.0,
            "selected vs unselected width mismatch at column {column}"
        );
    }

    // First-column content (系统 → 待首次连接) shares the exact header content
    // inset; changed row state does not shift it.
    let header_system_left = text_left_in_band(&u, "系统", header_rect.center().y)
        .expect("7-column header 系统 text shape");
    let a_system_left = text_left_in_band(&u, "待首次连接", a.4.center().y)
        .expect("selected system fallback text shape");
    let b_system_left = text_left_in_band(&u, "待首次连接", b.4.center().y)
        .expect("unselected system fallback text shape");
    assert!(
        (header_system_left - a_system_left).abs() <= 2.0,
        "first-column content start: header {header_system_left:.2} vs selected row {a_system_left:.2}"
    );
    assert!(
        (header_system_left - b_system_left).abs() <= 2.0,
        "first-column content start: header {header_system_left:.2} vs unselected row {b_system_left:.2}"
    );
    assert!(
        (header_system_left - (header[0].left() + 24.0)).abs() <= 2.0,
        "first-column left pad must be var(--pad)=24 at 1440"
    );
    // Long/short names still share the 名称 data start (no column shift).
    let a_name_left = u
        .text_rects
        .iter()
        .find(|(text, _)| text == "geo-A")
        .expect("geo-A text shape")
        .1
        .left();
    let b_name_left = u
        .text_rects
        .iter()
        .find(|(text, _)| text == "geo-B-longer-name")
        .expect("geo-B text shape")
        .1
        .left();
    assert!(
        (a_name_left - b_name_left).abs() <= 2.0,
        "different host name lengths must keep the same 名称 text start"
    );

    // Click the unselected row's surface (new H5 row selection). There is no
    // second-line expanded action anymore; only the shallow selected background
    // and selection state may change.
    let before: Vec<(String, [Rect; 7], Rect)> = rows
        .iter()
        .map(|(id, _, _, cells, row_rect)| (id.clone(), *cells, *row_rect))
        .collect();
    let header_before = header;
    let b_row_rect = b.4;
    u.click(
        pos2(b_row_rect.left() + 4.0, b_row_rect.center().y),
        Btn::Primary,
    );
    u.settle();
    let (header2, rows2, _) = u
        .app
        .ssh_overview_geometry()
        .expect("geometry after row-based selection change");
    let a2 = row_for(&rows2, "geo-A");
    let b2 = row_for(&rows2, "geo-B-longer-name");
    assert!(!a2.2, "geo-A became unselected after row click");
    assert!(b2.2, "geo-B is now selected after row click");
    assert!(
        (b2.4.height() - 66.0).abs() <= 1.0,
        "selected row height must stay ~66px after click"
    );
    assert!(
        (a2.4.height() - b2.4.height()).abs() <= 1.0,
        "selected/unselected row height difference must stay <=1px"
    );
    assert_columns_aligned(&header2, &b2.3, "geo-B selected after click");
    assert_columns_aligned(&header2, &a2.3, "geo-A unselected after click");
    for column in 0..7 {
        assert!(
            (header2[column].left() - header_before[column].left()).abs() <= 2.0
                && (header2[column].width() - header_before[column].width()).abs() <= 2.0,
            "header column {column} x/width moved after selection change"
        );
    }
    for (id, _, _, cells, row_rect) in &rows2 {
        let before_row = before
            .iter()
            .find(|(before_id, _, _)| before_id == id)
            .expect("same visible rows before/after selection");
        assert!(
            (before_row.2.height() - row_rect.height()).abs() <= 1.0,
            "{id} row height changed after selection"
        );
        for column in 0..7 {
            assert!(
                (before_row.1[column].left() - cells[column].left()).abs() <= 2.0,
                "{id} column {column} x moved after selection"
            );
            assert!(
                (before_row.1[column].width() - cells[column].width()).abs() <= 2.0,
                "{id} column {column} width moved after selection"
            );
        }
    }
    assert!(
        !u.visible("移至分组…") && !u.visible("编辑标签…"),
        "H5 selected row must not expand a second action line"
    );
    assert!(!u.visible("连接…") && !u.visible("编辑配置") && !u.visible("更多"));
    assert_eq!(
        u.labels.iter().filter(|(text, _)| text == "连接").count(),
        2,
        "both H5 rows keep their own 连接 action"
    );

    // Real H5 actions: 32px edit icon -> existing edit dialog; 24px copy icon ->
    // actual clipboard command + toast; 32px More -> complete host actions menu
    // (move/tag/delete all open their real dialogs).
    u.click_key(&format!("ssh.host.edit:{b_id}"));
    u.pump(4, |ui| ui.has("编辑 SSH 主机"));
    u.key(Key::Escape, Mods::default());
    u.pump(2, |ui| !ui.has("编辑 SSH 主机"));

    u.clipboard.clear();
    u.click_key(&format!("ssh.host.copy:{a_id}"));
    u.settle();
    assert_eq!(
        u.clipboard.last().map(String::as_str),
        Some("192.0.2.5"),
        "copy icon must put the pure address on the clipboard"
    );
    assert!(u.has("已复制地址：192.0.2.5"));

    u.click_key(&format!("ssh.host.more:{b_id}"));
    for label in [
        "查看主机配置",
        "编辑主机配置…",
        "移至分组…",
        "收藏",
        "编辑标签…",
        "删除主机配置…",
    ] {
        assert!(
            u.visible(label),
            "H5 More menu lost real host operation: {label}"
        );
    }
    u.left_exact("移至分组…");
    u.pump(4, |ui| ui.has("移动 SSH 主机"));
    u.key(Key::Escape, Mods::default());
    u.pump(2, |ui| !ui.has("移动 SSH 主机"));

    u.click_key(&format!("ssh.host.more:{b_id}"));
    u.left_exact("编辑标签…");
    u.pump(4, |ui| ui.visible("编辑标签"));
    u.key(Key::Escape, Mods::default());
    u.pump(2, |ui| !ui.visible("编辑标签"));

    u.click_key(&format!("ssh.host.more:{b_id}"));
    u.left_exact("删除主机配置…");
    u.pump(4, |ui| ui.has("删除主机配置"));
    u.key(Key::Escape, Mods::default());
    u.pump(2, |ui| !ui.has("删除主机配置"));
}

#[test]
fn server_overview_group_tag_status_filters_click_combine_and_clear() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut group_a_id = String::new();
    let mut group_b_id = String::new();
    let mut prod_id = String::new();
    let mut test_id = String::new();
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
        prod_id = prod.id.as_str().to_string();
        test_id = test.id.as_str().to_string();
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
        // Only alpha-A is a favorite. A note is searchable and has no host name
        // or address/tag match, proving the new search includes notes.
        for host in &mut config.ssh_hosts {
            if host.name == "alpha-A" {
                host.favorite = true;
            }
            if host.name == "alpha-A-two" {
                host.notes = "GPU 节点专属备注".to_string();
            }
        }
    });
    u.settle();
    let all_names = vec!["alpha-A", "alpha-A-two", "beta-B", "loose-U"];
    let group_a_names = vec!["alpha-A", "alpha-A-two"];
    let mut all_sorted = all_names.clone();
    all_sorted.sort();
    let mut prod_hosts = vec!["alpha-A", "beta-B"];
    prod_hosts.sort();
    let mut test_hosts = vec!["alpha-A-two", "loose-U"];
    test_hosts.sort();

    assert_eq!(rendered_hosts(&u), all_sorted);
    assert_eq!(u.app.ssh_group_filter_key(), "all");
    assert_eq!(u.app.ssh_status_filter_key(), "all");
    assert!(u.app.ssh_tag_filter().is_none());
    assert!(!u.app.ssh_host_filters_active());
    assert!(u.visible("全部服务器"));
    assert!(u.visible("未分组"));
    assert_eq!(rendered_filter_count(&u, "全部服务器"), Some(4));
    assert_eq!(rendered_filter_count(&u, "未分组"), Some(1));
    assert_eq!(rendered_filter_count(&u, "分组-A"), Some(2));
    assert_eq!(rendered_filter_count(&u, "分组-B"), Some(1));
    assert_eq!(rendered_filter_count(&u, "生产"), Some(2));
    assert_eq!(rendered_filter_count(&u, "测试"), Some(2));
    assert!(u.visible("显示 4 / 4 台"));
    assert!(
        !u.labels.iter().any(|(text, _)| text == "▾" || text == "▸"),
        "H5 group nav has no collapse arrows"
    );
    assert!(!u.has("标签筛选"), "old tag text input is gone");

    // Real whole-row clicks on left group choices: A -> B -> ungrouped -> all.
    u.left_exact("分组-A");
    assert_eq!(u.app.ssh_group_filter_key(), format!("group:{group_a_id}"));
    assert_eq!(rendered_hosts(&u), group_a_names);
    assert_eq!(u.app.ssh_overview_geometry().unwrap().1.len(), 2);
    assert!(u.visible("显示 2 / 4 台"));
    u.left_exact("分组-B");
    assert_eq!(u.app.ssh_group_filter_key(), format!("group:{group_b_id}"));
    assert_eq!(rendered_hosts(&u), vec!["beta-B"]);
    assert_eq!(u.app.ssh_overview_geometry().unwrap().1.len(), 1);
    assert!(u.visible("显示 1 / 4 台"));
    u.left_exact("未分组");
    assert_eq!(u.app.ssh_group_filter_key(), "ungrouped");
    assert_eq!(rendered_hosts(&u), vec!["loose-U"]);
    assert!(u.visible("显示 1 / 4 台"));
    u.left_exact("全部服务器");
    assert_eq!(u.app.ssh_group_filter_key(), "all");
    assert_eq!(rendered_hosts(&u), all_sorted);
    assert!(u.visible("显示 4 / 4 台"));

    // A row click selects group A; clicking the same row again is still the
    // whole-row filter action, not an old arrow collapse toggle.
    u.click_key(&format!("ssh.group.choice:{group_a_id}"));
    assert_eq!(u.app.ssh_group_filter_key(), format!("group:{group_a_id}"));
    assert_eq!(rendered_hosts(&u), group_a_names);
    assert!(
        !u.labels.iter().any(|(text, _)| text == "▾" || text == "▸"),
        "selected group row has no ▾/▸ collapse control"
    );
    let a_name_pos = u.exact_pos("分组-A");
    u.click(a_name_pos, Btn::Primary);
    assert_eq!(u.app.ssh_group_filter_key(), format!("group:{group_a_id}"));
    assert_eq!(rendered_hosts(&u), group_a_names);
    assert!(u.visible("显示 2 / 4 台"));

    // Group management stays through right-click and the 24px icon-only More.
    u.click(a_name_pos, Btn::Secondary);
    assert!(u.visible("删除分组…"), "right-click Group menu must remain");
    u.key(Key::Escape, Mods::default());
    u.settle();
    assert_eq!(u.app.ssh_group_filter_key(), format!("group:{group_a_id}"));
    u.click_key(&format!("ssh.group.more:{group_a_id}"));
    assert!(u.visible("删除分组…"), "icon More Group menu must remain");
    u.key(Key::Escape, Mods::default());
    u.settle();
    assert_eq!(u.app.ssh_group_filter_key(), format!("group:{group_a_id}"));

    // Group filter composes with 仅看收藏 and search through ssh_host_visible;
    // no match is a real empty result, never another group's rows.
    u.click_key("仅看收藏");
    assert_eq!(rendered_hosts(&u), vec!["alpha-A"]);
    assert!(u.visible("显示 1 / 4 台"));
    u.click_key("搜索 SSH 主机");
    u.text("two");
    assert!(u.visible("没有符合当前筛选条件的主机"));
    assert!(u.app.ssh_overview_geometry().is_none());
    assert!(!u.has("alpha-A-two"));
    assert!(u.visible("显示 0 / 4 台"));
    u.click_key("清除筛选");
    assert_eq!(u.app.ssh_group_filter_key(), "all");
    assert_eq!(u.app.ssh_status_filter_key(), "all");
    assert!(u.app.ssh_tag_filter().is_none());
    assert!(!u.app.ssh_host_filters_active());
    assert_eq!(rendered_hosts(&u), all_sorted);
    assert!(u.visible("显示 4 / 4 台"));

    // Left tag rows are real clicks: stable tag id -> tag filter, compose with
    // group id, click same tag again to clear, and clear all restores the list.
    u.click_key(&format!("ssh.tag.choice:{prod_id}"));
    assert_eq!(u.app.ssh_tag_filter(), Some("生产"));
    assert_eq!(rendered_hosts(&u), prod_hosts);
    assert!(u.visible("显示 2 / 4 台"));
    u.click_key(&format!("ssh.group.choice:{group_b_id}"));
    assert_eq!(rendered_hosts(&u), vec!["beta-B"]);
    u.click_key(&format!("ssh.group.choice:{group_a_id}"));
    assert_eq!(rendered_hosts(&u), vec!["alpha-A"]);
    u.click_key("清除筛选");
    assert_eq!(u.app.ssh_group_filter_key(), "all");
    assert!(u.app.ssh_tag_filter().is_none());
    assert_eq!(rendered_hosts(&u), all_sorted);
    u.click_key(&format!("ssh.tag.choice:{test_id}"));
    assert_eq!(u.app.ssh_tag_filter(), Some("测试"));
    assert_eq!(rendered_hosts(&u), test_hosts);
    assert!(u.visible("显示 2 / 4 台"));
    u.click_key(&format!("ssh.tag.choice:{test_id}"));
    assert!(u.app.ssh_tag_filter().is_none());
    assert_eq!(rendered_hosts(&u), all_sorted);

    // Search includes notes: "GPU" only exists in alpha-A-two's note. Group B
    // then yields an honest empty result; clear resets search/group/favorite.
    u.click_key("搜索 SSH 主机");
    u.text("GPU");
    assert_eq!(rendered_hosts(&u), vec!["alpha-A-two"]);
    assert!(u.visible("显示 1 / 4 台"));
    u.click_key(&format!("ssh.group.choice:{group_b_id}"));
    assert_eq!(rendered_hosts(&u), Vec::<String>::new());
    assert!(u.visible("没有符合当前筛选条件的主机"));
    assert!(u.visible("显示 0 / 4 台"));
    u.click_key("清除筛选");
    assert_eq!(u.app.ssh_group_filter_key(), "all");
    assert!(!u.app.ssh_host_filters_active());
    assert_eq!(rendered_hosts(&u), all_sorted);
    assert!(u.visible("显示 4 / 4 台"));

    // H5 all-states dropdown: no workspace is Connected here, so 已连接 is an
    // honest empty result and 未连接 covers all four; clear restores all.
    u.click_key("全部状态");
    u.settle();
    assert!(u.visible("已连接") && u.visible("未连接"));
    u.left_exact("已连接");
    assert_eq!(u.app.ssh_status_filter_key(), "connected");
    assert_eq!(rendered_hosts(&u), Vec::<String>::new());
    assert!(u.visible("没有符合当前筛选条件的主机"));
    assert!(u.visible("显示 0 / 4 台"));
    u.click_key("清除筛选");
    assert_eq!(u.app.ssh_status_filter_key(), "all");
    assert_eq!(rendered_hosts(&u), all_sorted);
    assert!(u.visible("显示 4 / 4 台"));

    u.click_key("全部状态");
    u.settle();
    u.left_exact("未连接");
    assert_eq!(u.app.ssh_status_filter_key(), "disconnected");
    assert_eq!(rendered_hosts(&u), all_sorted);
    assert!(u.visible("显示 4 / 4 台"));
    u.click_key("清除筛选");
    assert_eq!(u.app.ssh_status_filter_key(), "all");
    assert_eq!(u.app.ssh_group_filter_key(), "all");
    assert!(u.app.ssh_tag_filter().is_none());
    assert!(!u.app.ssh_host_filters_active());
    assert_eq!(rendered_hosts(&u), all_sorted);
    assert!(u.visible("显示 4 / 4 台"));
}
