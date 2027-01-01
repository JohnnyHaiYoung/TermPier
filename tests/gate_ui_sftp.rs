//! GATE-UI-H5-PRE SFTP panel gate: real egui rendering of the left remote
//! files panel against a real in-process test SSH/SFTP server.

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
use termpier::theme::Palette;

static UI_LOCK: Mutex<()> = Mutex::new(());

struct Ui {
    ctx: Context,
    app: TermPierApp,
    frame: eframe::Frame,
    w: f32,
    h: f32,
    t: f64,
    labels: Vec<(String, Pos2)>,
    clipboard: Vec<String>,
    rect_fills: Vec<(Rect, egui::Color32)>,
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
            clipboard: vec![],
            rect_fills: vec![],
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
        for command in &out.platform_output.commands {
            if let egui::OutputCommand::CopyText(text) = command {
                self.clipboard.push(text.clone());
            }
        }
        self.labels.clear();
        self.rect_fills.clear();
        for cs in out.shapes {
            match cs.shape {
                egui::Shape::Rect(rect) => {
                    self.rect_fills.push((rect.rect, rect.fill));
                }
                egui::Shape::Text(t) => {
                    if t.visual_bounding_rect().intersects(cs.clip_rect) {
                        self.labels.push((
                            t.galley.text().to_owned(),
                            t.visual_bounding_rect().center(),
                        ));
                    }
                }
                _ => {}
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
        self.pump(8, |ui| ui.visible("终端 1") || ui.visible("终端 2"));
        self.pump(8, |ui| ui.visible("尚未打开远程目录"));
    }

    fn scrim_layers(&self) -> usize {
        let light = Palette::light().scrim;
        let dark = Palette::dark().scrim;
        self.rect_fills
            .iter()
            .filter(|(rect, fill)| {
                rect.width() >= self.w - 1.0
                    && rect.height() >= self.h - 1.0
                    && (*fill == light || *fill == dark)
            })
            .count()
    }

    fn open_sftp(&mut self) {
        let open = self.rect("打开 SFTP 浏览");
        assert!(
            (open.height() - 32.0).abs() <= 0.51,
            "open button must be the 32px box style: {open:?}"
        );
        self.left(open.center());
        self.pump(10, |ui| {
            ui.has("/home/dev") && ui.has("readme.txt") && ui.has("空格 文件.txt")
        });
    }
}

fn assert_square(rect: Rect, side: f32, what: &str) {
    assert!(
        (rect.width() - side).abs() <= 0.51 && (rect.height() - side).abs() <= 0.51,
        "{what} must be {side}x{side}: {rect:?}"
    );
}

#[test]
fn sftp_empty_state_is_compact_with_h5_toolbar_geometry_and_real_open_button() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");
    let server = TestSshServer::start(ServerConfig::default());
    let (mut u, host_id) = Ui::with_host(&server, "gate-sftp-empty");
    u.login(&host_id, &server);

    // Header: 44px with folder + 远程文件 + a 32px more ic; old subtitle and
    // the old boxed 更多 text button are gone.
    assert!(u.visible("远程文件"));
    assert!(!u.has("SFTP · 只读"));
    assert!(
        !u.visible("更多"),
        "the old boxed 更多 text button must be replaced by an ic"
    );
    let head = u.rect("sftp.panehead");
    assert!((head.height() - 44.0).abs() <= 0.51, "pane head {head:?}");
    let more = u.rect("更多");
    assert_square(more, 32.0, "SFTP more button");
    assert!(head.contains_rect(more));
    assert!(
        (more.right() - (head.right() - 12.0)).abs() <= 0.75,
        "more button keeps the 12px right padding: {more:?} {head:?}"
    );
    let title = u.find("远程文件");
    assert!(
        (title.y - more.center().y).abs() <= 0.75,
        "folder + title must share the pane-head center"
    );

    // Crumb: 32px row with a small up glyph, real short start hint and a 24px
    // copy ic. No parenthesised technical placeholder.
    let crumb = u.rect("sftp.crumb");
    assert!((crumb.height() - 32.0).abs() <= 0.51, "crumb {crumb:?}");
    assert!(
        u.visible("/"),
        "unopened crumb must show the short real root hint"
    );
    assert!(!u.has("（尚未打开 SFTP 浏览）"));
    assert!(!u.visible("路径"));
    let copy = u.rect("复制路径");
    assert_square(copy, 24.0, "crumb copy button");
    assert!(crumb.contains_rect(copy));

    // File tools: up / refresh / hidden toggle are 32px ic buttons with 4px
    // gaps; no old large grey text buttons remain.
    let up = u.rect("上一级");
    let refresh = u.rect("刷新");
    let hidden = u.rect("显示隐藏文件");
    for (name, rect) in [("up", up), ("refresh", refresh), ("hidden", hidden)] {
        assert_square(rect, 32.0, name);
        assert!(
            (rect.center().y - hidden.center().y).abs() <= 0.75,
            "filetools must share one row: {name} {rect:?} vs hidden {hidden:?}"
        );
    }
    assert!((refresh.left() - up.right() - 4.0).abs() <= 0.75);
    assert!((hidden.left() - refresh.right() - 4.0).abs() <= 0.75);
    assert!(recorded_rect(&u.ctx, "sftp.hidden.inactive").is_some());
    assert!(recorded_rect(&u.ctx, "sftp.hidden.active").is_none());
    for old in ["↥ 上级", "复制路径", "显示隐藏文件", "隐藏点文件"] {
        assert!(
            !u.visible(old),
            "old big text button {old} must not be painted as text"
        );
    }
    let keys = u.keys();
    for key in ["上一级", "刷新", "显示隐藏文件", "复制路径", "更多"] {
        assert!(
            keys.iter().any(|k| k == key),
            "missing recorded ic key {key}: {keys:?}"
        );
    }

    // Compact empty state: 28px folder + one sentence + the 32px box button.
    // The old multi-line teaching card is gone; no fake upload/transfer entries.
    assert!(u.visible("尚未打开远程目录"));
    assert!(u.visible("打开 SFTP 浏览"));
    assert!(!u.visible("打开 SFTP 浏览（只读）"));
    assert!(!u.has("按需在同一已认证 SSH 连接上打开 SFTP 子系统"));
    assert!(!u.has("也不在终端 Shell 中执行 ls/find"));
    assert!(!u.has("不会重新登录"));
    let open = u.rect("打开 SFTP 浏览");
    assert!((open.height() - 32.0).abs() <= 0.51);
    assert!(
        u.labels
            .iter()
            .filter(|(t, _)| t == "打开 SFTP 浏览")
            .count()
            == 1
    );

    // Clicking the real box button opens the actual SFTP subsystem and loads
    // the directory supplied by TestSshServer (no mocked UI state).
    u.left(open.center());
    u.pump(10, |ui| {
        ui.has("/home/dev") && ui.has("readme.txt") && ui.has("空格 文件.txt")
    });
    assert!(u.visible("名称 ↑"));
    assert!(u.visible("大小"));
    let filehead = u.rect("sftp.filehead");
    assert!(
        (filehead.height() - 31.0).abs() <= 0.51,
        "file head {filehead:?}"
    );
    let src = u.rect("sftp.row:src");
    let readme = u.rect("sftp.row:readme.txt");
    let link = u.rect("sftp.row:link-to-src");
    for (name, rect) in [("src", src), ("readme", readme), ("link", link)] {
        assert!(
            (rect.height() - 33.0).abs() <= 0.51,
            "{name} row height {rect:?}"
        );
    }
    assert!(src.center().y < readme.center().y);
    assert!(readme.center().y < link.center().y);
    assert!(u.visible("src"));
    assert!(u.visible("readme.txt"));
    assert!(u.visible("link-to-src"));
    assert!(u.visible("4.0 KiB"));
    assert!(u.visible("42 B"));
    assert!(u.visible("7 B"));
    assert!(!u.has("目录 · drwxr-xr-x 0755"));
    assert!(!u.has("修改于 2023-11-16 08:30 UTC"));

    match previous {
        Some(v) => std::env::set_var("TERMPIER_DISABLE_KEYRING", v),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

#[test]
fn sftp_browsed_directory_keeps_real_navigation_hidden_copy_refresh_and_more_menu() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");
    let server = TestSshServer::start(ServerConfig::default());
    let (mut u, host_id) = Ui::with_host(&server, "gate-sftp-browse");
    u.login(&host_id, &server);
    u.open_sftp();

    // Hidden-files toggle is a real active/selected ic switch and still uses
    // the existing settings path/toast, without adding a text button.
    assert!(!u.has(".hidden"));
    u.click_rect("显示隐藏文件");
    u.pump(3, |ui| ui.has(".hidden"));
    assert!(u.has(".hidden"));
    assert!(recorded_rect(&u.ctx, "隐藏点文件").is_some());
    assert!(recorded_rect(&u.ctx, "sftp.hidden.active").is_some());
    assert!(recorded_rect(&u.ctx, "sftp.hidden.inactive").is_none());
    assert_square(u.rect("隐藏点文件"), 32.0, "active hidden toggle");
    u.click_rect("隐藏点文件");
    u.pump(3, |ui| !ui.has(".hidden"));
    assert!(!u.has(".hidden"));
    assert!(recorded_rect(&u.ctx, "显示隐藏文件").is_some());
    assert!(recorded_rect(&u.ctx, "sftp.hidden.inactive").is_some());

    // Crumb copy icon copies the real remote path and emits the existing
    // short toast; no need for a text 复制路径 toolbar button.
    u.click_rect("复制路径");
    u.pump(3, |ui| ui.has("已复制远程路径：/home/dev"));
    assert!(u.has("已复制远程路径：/home/dev"));
    assert!(u.clipboard.iter().any(|text| text == "/home/dev"));

    // Selecting a file only selects it; the symlink is never followed.
    u.click_text("link-to-src");
    u.settle();
    assert!(u.visible("/home/dev"));
    assert!(!u.has("main.rs"));

    // Enter a directory through the 33px file row, then use the real up ic.
    u.click_text("src");
    u.pump(8, |ui| {
        ui.has("/home/dev/src") && ui.has("main.rs") && ui.has("nested")
    });
    assert!(!u.visible("readme.txt"));
    u.click_rect("上一级");
    u.pump(8, |ui| ui.has("/home/dev") && ui.has("readme.txt"));

    // Refresh is the real SFTP readdir request (no reconnect/re-auth).
    let before = server.snapshot().sftp_readdirs;
    u.click_rect("刷新");
    u.pump(8, |ui| {
        ui.has("readme.txt") && server.snapshot().sftp_readdirs > before
    });
    assert_eq!(server.snapshot().auth_successes, 1);

    // The header more ic opens the same existing SFTP/remote-file menu as
    // right-click (blank space target here); Escape still closes it.
    u.click_rect("更多");
    u.pump(3, |ui| ui.visible("刷新文件列表"));
    assert!(u.has("刷新文件列表"));
    u.key(Key::Escape, Mods::default());
    u.settle();
    assert!(!u.visible("刷新文件列表"));

    match previous {
        Some(v) => std::env::set_var("TERMPIER_DISABLE_KEYRING", v),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

#[test]
fn sftp_confirmations_restore_terminal_and_cancel_without_submission() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");
    let mut fs = b02_support::WriteSftpFs::default();
    for path in ["/home/dev/readme.txt", "/home/dev/空格 文件.txt"] {
        fs.add_file(path, b"file", 0o644);
    }
    let server = TestSshServer::start(ServerConfig {
        write_fs: Some(std::sync::Arc::new(Mutex::new(fs))),
        ..Default::default()
    });
    let (mut u, host_id) = Ui::with_host(&server, "gate-sftp-browse");
    u.login(&host_id, &server);
    u.open_sftp();
    for (menu, title, submit) in [
        ("上传文件…", "上传确认", "确认上传"),
        ("下载…", "下载确认", "确认下载"),
        ("删除…", "删除确认", "确认删除"),
    ] {
        if menu == "上传文件…" {
            u.click_rect("更多");
        } else {
            u.click(u.find("readme.txt"), Btn::Secondary);
        }
        u.click_text(menu);
        u.pump(8, |ui| ui.visible(title));
        u.settle();
        assert_eq!(
            u.scrim_layers(),
            1,
            "{title} must paint exactly one H5 scrim"
        );
        assert_eq!(
            u.labels.iter().filter(|(label, _)| label == title).count(),
            1
        );
        let close = u.rect("关闭");
        assert_square(close, 32.0, title);
        let cancel = u.rect("取消");
        let confirm = u.rect(submit);
        assert!((confirm.right() - close.right()).abs() < 1.0 && cancel.right() < confirm.left());
        assert!((cancel.center().y - confirm.center().y).abs() < 1.0);
        match menu {
            "上传文件…" => {
                u.click_rect(submit);
                assert!(u.has("请输入本地文件或目录路径"));
                u.key(Key::Escape, Mods::default());
            }
            "下载…" => u.click_rect("关闭"),
            _ => {
                let binding = u.app.pending_sftp_delete_binding().unwrap();
                u.click_rect("取消");
                assert!(u.app.pending_sftp_delete_binding().is_none());
                assert!(u.app.sftp_delete_submission_state(&binding).is_none());
            }
        }
        u.settle();
        assert!(!u.visible(title));
        assert!(u.app.terminal_input_has_focus(), "{title}");
    }
    match previous {
        Some(v) => std::env::set_var("TERMPIER_DISABLE_KEYRING", v),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

fn input_deltas(
    server: &TestSshServer,
    before: &std::collections::HashMap<usize, Vec<u8>>,
) -> Vec<(usize, Vec<u8>)> {
    let after = server.snapshot().raw_inputs;
    after
        .into_iter()
        .map(|(tty, bytes)| {
            let start = before.get(&tty).map_or(0, Vec::len);
            assert!(bytes.len() >= start, "tty stream must not shrink");
            (tty, bytes[start..].to_vec())
        })
        .filter(|(_, delta)| !delta.is_empty())
        .collect()
}

fn assert_sftp_modal_close_does_not_leak(menu: &str, title: &str, close: &str) {
    let mut fs = b02_support::WriteSftpFs::default();
    for path in ["/home/dev/readme.txt", "/home/dev/空格 文件.txt"] {
        fs.add_file(path, b"file", 0o644);
    }
    let fs = std::sync::Arc::new(Mutex::new(fs));
    let server = TestSshServer::start(ServerConfig {
        write_fs: Some(fs.clone()),
        ..Default::default()
    });
    let (mut u, host_id) = Ui::with_host(&server, "gate-sftp-escape");
    u.login(&host_id, &server);
    u.open_sftp();
    if menu == "上传文件…" {
        u.click_rect("更多");
        u.pump(3, |ui| ui.visible(menu));
    } else {
        u.click(u.find("readme.txt"), Btn::Secondary);
        u.pump(3, |ui| ui.visible(menu));
    }
    u.click_text(menu);
    u.pump(8, |ui| ui.visible(title));
    u.settle();
    assert_eq!(u.scrim_layers(), 1, "{title} single scrim");
    let before = server.snapshot().raw_inputs;
    match close {
        "esc" => u.key(Key::Escape, Mods::default()),
        "x" => u.click_rect("关闭"),
        "cancel" => u.click_rect("取消"),
        other => panic!("unknown close mode {other}"),
    }
    u.settle();
    assert!(!u.visible(title), "{title} must close via {close}");
    assert!(
        u.app.terminal_input_has_focus(),
        "{title}/{close} restores terminal focus"
    );
    // Let the SSH worker deliver anything emitted by the closing frame. Closing
    // itself must not send bytes (especially ESC 0x1b) to the remote TTY.
    for _ in 0..12 {
        u.tick(vec![]);
        std::thread::sleep(Duration::from_millis(20));
    }
    let close_deltas = input_deltas(&server, &before);
    println!(
        "escape-guard title={title} close={close} focus={} after_close_delta={close_deltas:?}",
        u.app.terminal_input_has_focus()
    );
    assert_eq!(
        close_deltas,
        Vec::new(),
        "{title} via {close} leaked bytes while closing"
    );
    if title == "删除确认" {
        assert_eq!(
            fs.lock()
                .unwrap()
                .file_data("/home/dev/readme.txt")
                .as_deref(),
            Some(b"file".as_slice()),
            "closing Delete must not delete the file"
        );
        assert!(u.app.pending_sftp_delete_binding().is_none());
    }
    // The next ordinary key must arrive exactly once at the original terminal.
    u.text("Q");
    u.pump(5, |_| {
        server
            .snapshot()
            .raw_inputs
            .values()
            .any(|bytes| bytes.ends_with(b"Q"))
    });
    let deltas = input_deltas(&server, &before);
    println!("escape-guard title={title} close={close} next_key_delta={deltas:?} (expected [81])");
    assert_eq!(
        deltas.len(),
        1,
        "{title} via {close}: next key targets one TTY"
    );
    assert_eq!(
        deltas[0].1, b"Q",
        "{title} via {close}: expected only [81], got {:?}",
        deltas[0].1
    );
}

#[test]
fn sftp_upload_escape_x_and_cancel_never_leak_terminal_bytes() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");
    for close in ["esc", "x", "cancel"] {
        assert_sftp_modal_close_does_not_leak("上传文件…", "上传确认", close);
    }
    match previous {
        Some(v) => std::env::set_var("TERMPIER_DISABLE_KEYRING", v),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

#[test]
fn sftp_delete_escape_x_and_cancel_never_leak_bytes_or_submit() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");
    for close in ["esc", "x", "cancel"] {
        assert_sftp_modal_close_does_not_leak("删除…", "删除确认", close);
    }
    match previous {
        Some(v) => std::env::set_var("TERMPIER_DISABLE_KEYRING", v),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

#[test]
fn terminal_escape_without_modal_reaches_pty_once_and_preserves_next_key() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");
    let server = TestSshServer::start(ServerConfig::default());
    let (mut u, host_id) = Ui::with_host(&server, "gate-terminal-escape");
    u.login(&host_id, &server);
    assert!(u.app.terminal_input_has_focus());
    let before = server.snapshot().raw_inputs;
    u.key(Key::Escape, Mods::default());
    u.pump(5, |_| !input_deltas(&server, &before).is_empty());
    let deltas = input_deltas(&server, &before);
    println!("no-modal Escape raw delta={deltas:?} (expected [27])");
    assert_eq!(deltas.len(), 1);
    assert_eq!(
        deltas[0].1, b"\x1b",
        "normal terminal Escape must be preserved"
    );
    let before = server.snapshot().raw_inputs;
    u.text("Q");
    u.pump(5, |_| {
        server
            .snapshot()
            .raw_inputs
            .values()
            .any(|bytes| bytes.ends_with(b"Q"))
    });
    let deltas = input_deltas(&server, &before);
    assert_eq!(deltas.len(), 1);
    assert_eq!(deltas[0].1, b"Q");
    match previous {
        Some(v) => std::env::set_var("TERMPIER_DISABLE_KEYRING", v),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}
