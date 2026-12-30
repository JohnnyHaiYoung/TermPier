mod b02_support;

use b02_support::{ServerConfig, TestSshServer};
use eframe::App;
use egui::{pos2, vec2, Context, Event, Key, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use termpier::app::{widgets, TermPierApp};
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
    fn find(&self, label: &str) -> Pos2 {
        self.labels
            .iter()
            .rev()
            .find(|(text, _)| text == label)
            .unwrap_or_else(|| {
                panic!(
                    "missing label {label}; visible tail: {:?}",
                    self.labels.iter().rev().take(20).collect::<Vec<_>>()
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
    fn rect(&self, key: &str) -> Rect {
        widgets::recorded_rect(&self.ctx, key).unwrap_or_else(|| {
            panic!(
                "missing recorded rect {key}; visible tail: {:?}",
                self.labels.iter().rev().take(20).collect::<Vec<_>>()
            )
        })
    }
    fn click_key(&mut self, key: &str) {
        let pos = self.rect(key).center();
        self.click(pos, Btn::Primary);
    }
    fn click_first_host_connect(&mut self) {
        let (_, rows, _) = self
            .app
            .ssh_overview_geometry()
            .expect("H5 server overview geometry after saving host");
        let id = rows.first().expect("saved host row").0.clone();
        self.click_key(&format!("ssh.host.connect:{id}"));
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
        let pos = self.find(name);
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
    fn parse_grid_label(&self) -> Option<(u32, u32)> {
        self.labels.iter().find_map(|(label, _)| {
            if label.contains('×') && label.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                let mut parts = label.split('×');
                let c = parts.next()?.trim().parse::<u32>().ok()?;
                let r = parts.next()?.trim().parse::<u32>().ok()?;
                Some((c, r))
            } else {
                None
            }
        })
    }
}

#[test]
fn real_ssh_ui_connects_once_opens_two_terminals_resizes_and_interrupts_only_active() {
    let server = TestSshServer::start(ServerConfig::default());
    let mut u = Ui::new();

    // Create a normal host config through the existing dialog.
    u.click_key("新建 SSH 连接");
    assert!(u.has("添加 SSH 主机"));
    u.text("qa-real");
    u.left("例如：192.0.2.10 或 api.internal");
    u.text("127.0.0.1");
    // Replace the prefilled port 22 with the local test server port.
    let port_pos = u.find("22");
    u.click(port_pos, Btn::Primary);
    u.replace_text(&server.port.to_string());
    u.left("例如：dev");
    u.text("dev");
    u.left("保存主机");
    u.pump(5, |ui| ui.visible("连接"));
    u.click_first_host_connect();
    assert!(u.has("SSH 登录"), "password prompt should open");
    u.left("输入 SSH 口令");
    u.text("test-secret");
    u.left("连接");
    u.pump(5, |ui| ui.visible("首次连接：确认主机密钥"));
    assert!(
        u.labels.iter().any(|(s, _)| s.starts_with("SHA256:")),
        "fingerprint must be shown: {:?}",
        u.labels
            .iter()
            .filter(|(s, _)| s.contains("SHA"))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        server.snapshot().auth_successes,
        0,
        "auth only after host key accepted"
    );
    u.left("接受并继续");
    u.pump_server(6, || server.snapshot().shell_requests == 1);
    u.pump(5, |ui| ui.visible("终端 1"));
    u.settle();
    // Give the worker a moment to apply the window-change sent by the first frame.
    std::thread::sleep(Duration::from_millis(80));
    u.settle();

    let snap = server.snapshot();
    assert_eq!(snap.auth_attempts, 1);
    assert_eq!(
        snap.auth_successes, 1,
        "one password authentication for the workspace"
    );
    assert_eq!(snap.channel_opens, 1);
    assert_eq!(snap.shell_requests, 1);
    let (status_cols, status_rows) = u
        .parse_grid_label()
        .expect("status bar should show cols×rows");
    assert_eq!(
        snap.sizes.get(&0),
        Some(&(status_cols, status_rows)),
        "server PTY size must match the measured terminal grid"
    );

    // Clicking the terminal body gives keyboard focus; typing is encoded to bytes.
    u.click(pos2(700.0, 450.0), Btn::Primary);
    u.text("tty");
    u.key(Key::Enter, Mods::default());
    u.pump_server(5, || {
        server
            .snapshot()
            .raw_inputs
            .get(&0)
            .is_some_and(|b| b.windows(4).any(|w| w == b"tty\r"))
    });

    // "+" opens a new channel/PTY/shell on the same authenticated connection.
    u.click_key("terminal.tab.new");
    u.pump_server(6, || server.snapshot().channel_opens == 2);
    u.pump(5, |ui| ui.visible("终端 2"));
    let snap = server.snapshot();
    assert_eq!(
        snap.auth_successes, 1,
        "copy terminal must not authenticate again"
    );
    assert_eq!(snap.pty_requests, 2);
    assert_eq!(snap.tty_count, 2);

    // The new terminal is active/focused: input goes only to tty #2.
    u.click(pos2(700.0, 450.0), Btn::Primary);
    u.text("echo second");
    u.key(Key::Enter, Mods::default());
    u.pump_server(5, || {
        server
            .snapshot()
            .raw_inputs
            .get(&1)
            .is_some_and(|b| b.windows(12).any(|w| w == b"echo second\r"))
    });
    assert!(
        !server
            .snapshot()
            .raw_inputs
            .get(&0)
            .is_some_and(|b| b.windows(12).any(|w| w == b"echo second\r")),
        "input must not leak into the first terminal"
    );

    // Resize: changing the window dimensions must send window-change to both PTYs
    // and match the newly measured grid.
    let before = server.snapshot().sizes.clone();
    u.w = 1180.0;
    u.h = 740.0;
    u.settle();
    std::thread::sleep(Duration::from_millis(80));
    u.settle();
    u.pump_server(6, || server.snapshot().sizes.get(&1) != before.get(&1));
    // Only the active terminal was shown during resize; the hidden tab keeps its own size.
    let snap = server.snapshot();
    assert_eq!(
        snap.sizes.get(&0),
        before.get(&0),
        "hidden terminal keeps its own PTY size"
    );
    let dims = u.parse_grid_label().expect("status dimensions");
    assert_eq!(
        snap.sizes.get(&1),
        Some(&dims),
        "active PTY matches the new measured grid"
    );

    // Selecting the hidden tab does not shrink to zero; it catches up to its new layout.
    u.left("终端 1");
    u.pump_server(6, || {
        let s = server.snapshot().sizes;
        s.get(&0) != before.get(&0) && s.get(&0) == s.get(&1)
    });
    u.left("终端 2");
    u.settle();
    std::thread::sleep(Duration::from_millis(60));
    u.settle();

    // Ctrl+C (native egui-winit Event::Copy with ctrl) goes as 0x03 only to active tty #2.
    u.step(
        vec![Event::Copy],
        Mods {
            ctrl: true,
            command: true,
            ..Mods::default()
        },
    );
    u.settle();
    u.pump_server(5, || {
        server
            .snapshot()
            .raw_inputs
            .get(&1)
            .is_some_and(|b| b.last() == Some(&0x03))
    });
    assert!(
        !server
            .snapshot()
            .raw_inputs
            .get(&0)
            .is_some_and(|b| b.contains(&0x03)),
        "interrupt must not reach the other terminal"
    );
    assert_eq!(server.snapshot().auth_successes, 1);
}

#[test]
fn real_ssh_ui_manual_reconnect_after_disconnect_is_new_generation_and_history_is_readonly() {
    let server = TestSshServer::start(ServerConfig::default());
    let mut u = Ui::new();
    // Add host + login + accept host key (same flow as the main UI test).
    u.click_key("新建 SSH 连接");
    u.text("qa-reconnect");
    u.left("例如：192.0.2.10 或 api.internal");
    u.text("127.0.0.1");
    let port_pos = u.find("22");
    u.click(port_pos, Btn::Primary);
    u.replace_text(&server.port.to_string());
    u.left("例如：dev");
    u.text("dev");
    u.left("保存主机");
    u.pump(5, |ui| ui.visible("连接"));
    u.click_first_host_connect();
    u.left("输入 SSH 口令");
    u.text("test-secret");
    u.left("连接");
    u.pump(5, |ui| ui.visible("首次连接：确认主机密钥"));
    u.left("接受并继续");
    u.pump_server(6, || server.snapshot().shell_requests == 1);
    u.pump(5, |ui| ui.visible("终端 1"));
    u.settle();
    std::thread::sleep(Duration::from_millis(60));
    u.settle();
    let old_raw = server
        .snapshot()
        .raw_inputs
        .get(&0)
        .cloned()
        .unwrap_or_default();

    // Server drops the connection. Old terminal becomes read-only history.
    server.disconnect_all();
    // H5 removed the header 已中断 status line; the read-only banner is the
    // truthful disconnected state in the terminal body.
    u.pump(6, |ui| ui.has("此终端已断开，为只读历史"));
    assert!(
        u.has("只读历史"),
        "old terminal must show read-only history hint"
    );
    // Typing in the read-only old terminal must not reach the old PTY.
    u.click(pos2(700.0, 450.0), Btn::Primary);
    u.text("echo should-not-send");
    u.key(Key::Enter, Mods::default());
    assert_eq!(
        server
            .snapshot()
            .raw_inputs
            .get(&0)
            .cloned()
            .unwrap_or_default(),
        old_raw,
        "read-only history must not send old input"
    );

    // Explicit manual reconnect: login prompt appears again; already-trusted key
    // for this endpoint is accepted without another prompt.
    u.left("重连 / 重新登录");
    assert!(u.has("SSH 登录"));
    u.left("输入 SSH 口令");
    u.text("test-secret");
    u.left("连接");
    u.pump_server(6, || {
        server.snapshot().auth_successes == 2 && server.snapshot().channel_opens == 2
    });
    u.pump(5, |ui| ui.visible("终端 2"));
    assert!(u.visible("终端 1"), "old tab remains as read-only history");
    u.settle();
    std::thread::sleep(Duration::from_millis(60));
    u.settle();

    // New terminal works on the new generation; old input is not replayed.
    u.click(pos2(700.0, 450.0), Btn::Primary);
    u.text("echo fresh-generation");
    u.key(Key::Enter, Mods::default());
    u.pump_server(6, || {
        server
            .snapshot()
            .raw_inputs
            .get(&1)
            .is_some_and(|b| String::from_utf8_lossy(b).contains("echo fresh-generation"))
    });
    assert_eq!(
        server
            .snapshot()
            .raw_inputs
            .get(&0)
            .cloned()
            .unwrap_or_default(),
        old_raw,
        "old PTY gets no input after reconnect"
    );
    assert!(!server
        .snapshot()
        .raw_inputs
        .get(&1)
        .unwrap()
        .windows(10)
        .any(|w| w == b"should-not"));
    let snap = server.snapshot();
    assert_eq!(snap.auth_successes, 2);
    assert_eq!(snap.channel_opens, 2);
    assert_eq!(snap.tty_count, 2);
}

#[test]
fn real_ssh_ui_session_limit_shows_reason_keeps_old_terminal_and_opens_independent_only_after_click(
) {
    let server = TestSshServer::start(ServerConfig {
        max_sessions: 1,
        ..Default::default()
    });
    let mut u = Ui::new();
    u.click_key("新建 SSH 连接");
    u.text("qa-limit");
    u.left("例如：192.0.2.10 或 api.internal");
    u.text("127.0.0.1");
    let port_pos = u.find("22");
    u.click(port_pos, Btn::Primary);
    u.replace_text(&server.port.to_string());
    u.left("例如：dev");
    u.text("dev");
    u.left("保存主机");
    u.pump(5, |ui| ui.visible("连接"));
    u.click_first_host_connect();
    u.left("输入 SSH 口令");
    u.text("test-secret");
    u.left("连接");
    u.pump(5, |ui| ui.visible("首次连接：确认主机密钥"));
    u.left("接受并继续");
    u.pump_server(6, || server.snapshot().shell_requests == 1);
    u.pump(5, |ui| ui.visible("终端 1"));
    u.settle();
    std::thread::sleep(Duration::from_millis(60));
    u.settle();
    let old_auth = server.snapshot().auth_successes;

    // Ask for a copied terminal; the server rejects a second session channel.
    u.click_key("terminal.tab.new");
    u.pump_server(5, || server.snapshot().channel_rejections == 1);
    u.pump(5, |ui| ui.has("无法打开终端："));
    let failure_text = u
        .labels
        .iter()
        .find(|(label, _)| label.contains("无法打开终端："))
        .map(|(label, _)| label.clone())
        .unwrap_or_default();
    assert!(
        failure_text.contains("administratively prohibited")
            && failure_text.contains("MaxSessions"),
        "real reason must be visible: {failure_text}"
    );
    assert!(
        u.visible("另开独立连接…"),
        "explicit independent-connection entry must exist"
    );
    assert!(
        !u.visible("终端 2"),
        "failed copy must not commit a new tab"
    );
    assert!(u.visible("终端 1"));
    assert_eq!(
        server.snapshot().auth_successes,
        old_auth,
        "rejection alone must not re-authenticate"
    );
    assert_eq!(server.snapshot().tty_count, 1);

    // Existing terminal remains fully usable after the rejection.
    u.click(pos2(700.0, 500.0), Btn::Primary);
    u.text("echo old-still-alive");
    u.key(Key::Enter, Mods::default());
    u.pump_server(5, || {
        server
            .snapshot()
            .raw_inputs
            .get(&0)
            .is_some_and(|b| String::from_utf8_lossy(b).contains("echo old-still-alive"))
    });

    let old_raw = server
        .snapshot()
        .raw_inputs
        .get(&0)
        .cloned()
        .unwrap_or_default();
    // Explicit click: the user asks for a separate, freshly authenticated connection.
    u.left("另开独立连接…");
    assert!(u.has("SSH 登录"));
    assert!(
        u.has("独立连接 1"),
        "dialog should name the new independent connection"
    );
    u.left("输入 SSH 口令");
    u.text("test-secret");
    u.left("连接");
    // Host key is already trusted for this endpoint, so no second fingerprint prompt
    // should appear; the new TCP connection authenticates as a distinct transport.
    u.pump_server(6, || server.snapshot().auth_successes == old_auth + 1);
    u.pump(5, |ui| ui.visible("终端 1"));
    u.settle();
    std::thread::sleep(Duration::from_millis(60));
    u.settle();
    let snap = server.snapshot();
    assert_eq!(
        snap.auth_successes,
        old_auth + 1,
        "independent connection authenticates again"
    );
    assert_eq!(snap.channel_opens, 2);
    assert_eq!(snap.tty_count, 2);
    // Old PTY untouched; the new PTY receives new input.
    u.click(pos2(700.0, 500.0), Btn::Primary);
    u.text("echo independent-ok");
    u.key(Key::Enter, Mods::default());
    u.pump_server(5, || {
        server
            .snapshot()
            .raw_inputs
            .get(&1)
            .is_some_and(|b| String::from_utf8_lossy(b).contains("echo independent-ok"))
    });
    let final_snap = server.snapshot();
    assert_eq!(
        final_snap.raw_inputs.get(&0).cloned().unwrap_or_default(),
        old_raw,
        "original PTY unchanged by independent connection"
    );
    assert!(!final_snap
        .raw_inputs
        .get(&0)
        .unwrap()
        .windows(9)
        .any(|w| w == b"independent"));
}
