mod b02_support;

use b02_support::{ExecResponder, ExecResponseSpec, ServerConfig, TestSshServer};
use eframe::App;
use egui::{vec2, Context, Event, Key, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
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

const BOOT: &str = "11111111-2222-3333-4444-555555555555";

fn fixture_responder(fast_n: Arc<AtomicUsize>) -> ExecResponder {
    ExecResponder::new(move |cmd| {
        if cmd.contains("#TP_STAT") {
            let n = fast_n.fetch_add(1, Ordering::SeqCst);
            let (work, idle, rx, tx, up) = if n == 0 {
                (100, 300, 1000, 2000, "100.0")
            } else {
                (200, 400, 4000, 5000, "103.0")
            };
            return ExecResponseSpec::stdout(format!(
                "#TP_STAT\ncpu  {work} 0 0 {idle} 0 0 0 0 0 0\n#TP_MEM\nMemTotal: 1000000 kB\nMemAvailable: 400000 kB\n#TP_NET\nInter-|Receive\n face|bytes\n  eth0: {rx} 10 0 0 0 0 0 0 {tx} 10 0 0 0 0 0 0\n#TP_UPTIME\n{up} 0.0\n#TP_BOOT\n{BOOT}\n#TP_LOAD\n0.10 0.20 0.30 1/100 123\n#TP_CLK\n100\n#TP_END\n"
            ));
        }
        if cmd.contains("#TP_PS_BEGIN") {
            let mut stat = vec!["0".to_string(); 24];
            stat[0] = "S".into();
            stat[1] = "1".into();
            stat[11] = "10".into();
            stat[12] = "5".into();
            stat[19] = "777".into();
            stat[21] = "100".into();
            return ExecResponseSpec::stdout(format!(
                "#TP_PS_BEGIN\nS\t4242\t(sleep) {}\nU\t4242\t1000\nC\t4242\tsleep 30\n#TP_PS_END\n",
                stat.join(" ")
            ));
        }
        if cmd.contains("#TP_UNAME") {
            return ExecResponseSpec::stdout(format!(
                "#TP_UNAME\nLinux 6.1.0-test x86_64\n#TP_HOST\nedge-test\n#TP_OS\nPRETTY_NAME=\"Alpine Linux 3.20\"\n#TP_BOOT\n{BOOT}\n#TP_UPTIME\n1234.0 1.0\n#TP_DF\nFilesystem 1024-blocks Used Available Capacity Mounted on\n/dev/vda1 1000000 400000 600000 40% /\n#TP_SYSTEMD\nTP_SYSTEMD=yes\nssh.service loaded active running OpenSSH server\nTP_SYSTEMD_RC=0\n#TP_END\n"
            ));
        }
        if cmd.contains("docker container ls") {
            return ExecResponseSpec::stdout("#TP_DOCKER_BEGIN\nTP_CONTEXT_HOST=unix:///var/run/docker.sock\nabc123def456\tweb\tnginx:latest\trunning\tUp 2 minutes\t0.0.0.0:8080->80/tcp\n#TP_DOCKER_LS_RC=0\n#TP_END\n");
        }
        if cmd.contains("docker stats") {
            return ExecResponseSpec::stdout(
                "abc123def456\tweb\t1.25%\t12MiB / 1GiB\t1.17%\t1kB / 2kB\t0B / 0B\nTP_DOCKER_STATS_RC=0\n",
            );
        }
        if cmd.contains("pidfd_send_signal") {
            return ExecResponseSpec::stdout("TP_SIGNAL_SENT pidfd\n");
        }
        if cmd.contains("docker logs") {
            return ExecResponseSpec {
                chunks: (0..60)
                    .map(|i| format!("2026-01-01T00:00:{:02}Z UI-log-{i}\n", i % 60))
                    .collect(),
                exit_status: None,
                chunk_delay_ms: 20,
                linger_ms: 1500,
                ..ExecResponseSpec::default()
            };
        }
        if cmd.contains("journalctl") {
            return ExecResponseSpec::stdout("2026-01-01T00:00:00Z ssh.service started from UI\n");
        }
        ExecResponseSpec::exit(127, "unexpected exec")
    })
}

#[test]
fn ui_monitor_overview_processes_docker_services_and_log_stop_are_operable() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");
    let server = TestSshServer::start(ServerConfig {
        exec_responder: Some(fixture_responder(Arc::new(AtomicUsize::new(0)))),
        ..Default::default()
    });
    let mut u = Ui::new();
    add_local_host(&mut u, &server, "b05-monitor-ui");
    login_host(&mut u, &server, "test-secret");

    // Overview: real sampling arrives, shows sample time and whole-machine CPU.
    u.pump(10, |ui| ui.has("实时 Linux 监控"));
    u.pump(12, |ui| ui.has("CPU：50.0% 整机") && ui.has("上次成功采样"));
    u.pump(6, |ui| ui.visible("只读采样"));
    assert!(
        u.visible("只读采样"),
        "healthy monitor badge must stay 只读采样"
    );
    assert!(!u.has("采样失败") && !u.has("部分失败"));
    assert!(u.visible("系统信息"));
    assert!(u.has("采样时间"));
    assert!(u.has("edge-test"));
    assert!(u.has("Alpine Linux 3.20"));
    assert!(u.has("整机"));
    assert!(u.has("独立 SSH exec"));
    let snap = server.snapshot();
    assert!(snap.exec_commands.iter().any(|c| c.contains("#TP_STAT")));
    assert!(snap.exec_commands.iter().all(|c| !c.contains("sudo")));
    assert!(snap.raw_inputs.values().all(|v| v.is_empty()));

    // Processes tab: single-core basis, expand sends the 5s query, row choice shows details.
    u.left_exact("进程");
    u.pump(9, |ui| ui.has("进程 CPU 口径") && ui.has("sleep"));
    assert!(u.has("单核 %"));
    assert!(u.has("100% = 1 核"));
    let row = u.find_contains("sleep");
    u.click(row, Btn::Primary);
    u.pump(4, |ui| ui.visible("结束进程…"));
    u.left_exact("结束进程…");
    u.pump(3, |ui| {
        ui.visible("确认发送 TERM") && ui.visible("结束进程确认（TERM）")
    });
    assert!(u.has("boot_id"));
    assert!(u.has("pidfd_send_signal"));
    assert!(u.has("不会自动"));
    u.left_exact("确认发送 TERM");
    u.pump(4, |ui| ui.has("已发送 TERM"));
    // TERM is accepted but the process list still contains it; after the timeout
    // only a separate confirmation button appears. No automatic KILL request.
    let signals_before = server
        .snapshot()
        .exec_commands
        .iter()
        .filter(|c| c.contains("pidfd_send_signal"))
        .count();
    u.pump(6, |ui| ui.visible("强制结束（KILL）…"));
    assert_eq!(
        server
            .snapshot()
            .exec_commands
            .iter()
            .filter(|c| c.contains("pidfd_send_signal"))
            .count(),
        signals_before,
        "TERM timeout must not auto-send KILL"
    );
    u.left_exact("强制结束（KILL）…");
    u.pump(3, |ui| {
        ui.visible("确认发送 KILL") && ui.visible("强制结束确认（KILL）")
    });
    u.left_exact("确认发送 KILL");
    u.pump(4, |ui| ui.has("已发送 KILL"));
    assert_eq!(
        server
            .snapshot()
            .exec_commands
            .iter()
            .filter(|c| c.contains("pidfd_send_signal"))
            .count(),
        signals_before + 1
    );

    // Docker tab: separate from processes; on-demand stats; bounded follow log; stop button.
    u.left_exact("Docker");
    u.pump(9, |ui| {
        ui.has("容器（1）") && ui.has("web") && ui.has("Docker 上下文端点")
    });
    assert!(u.has("unix:///var/run/docker.sock"));
    assert!(u.has("日志：web"));
    u.left_exact("刷新容器统计（按需）");
    u.pump(7, |ui| ui.has("CPU 1.25%") && ui.has("统计采样时间"));
    u.left_exact("日志：web");
    u.pump(7, |ui| {
        ui.has("日志 · 容器 abc123def456") && ui.has("UI-log-")
    });
    u.pump(3, |ui| ui.visible("停止日志"));
    u.left_exact("停止日志");
    u.pump(5, |ui| ui.has("已停止"));
    let snap = server.snapshot();
    assert!(snap
        .exec_commands
        .iter()
        .any(|c| c.contains("--follow --tail 100 --timestamps -- abc123def456")));
    assert!(snap
        .exec_commands
        .iter()
        .any(|c| c.contains("docker stats --no-stream")));
    assert!(snap.exec_commands.iter().all(|c| !c.contains("sudo")));
    assert!(snap.raw_inputs.values().all(|v| v.is_empty()));

    // Services tab: separate systemd list and service log, also stoppable/finishable.
    u.left_exact("服务");
    u.pump(9, |ui| ui.has("ssh.service") && ui.has("日志：ssh.service"));
    assert!(u.has("systemd 服务（1）"));
    u.left_exact("日志：ssh.service");
    u.pump(7, |ui| ui.has("ssh.service started from UI"));
    let snap = server.snapshot();
    assert!(snap
        .exec_commands
        .iter()
        .any(|c| c.contains("journalctl --follow --no-pager -n 100 --unit=ssh.service")));
    assert!(snap.exec_commands.iter().all(|c| !c.contains("sudo")));
    assert_eq!(snap.auth_successes, 1, "monitor must not re-authenticate");
    assert!(snap.raw_inputs.values().all(|v| v.is_empty()));
    match previous {
        Some(v) => std::env::set_var("TERMPIER_DISABLE_KEYRING", v),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

const BADGE_BOOT: &str = "11111111-2222-3333-4444-555555555555";

fn badge_responder(mode: Arc<AtomicUsize>) -> ExecResponder {
    ExecResponder::new(move |cmd| {
        let mode = mode.load(Ordering::SeqCst);
        const DELAY_MS: u64 = 350;
        if cmd.contains("#TP_STAT") {
            let mut spec = if mode == 0 {
                ExecResponseSpec::exit(127, "monitor denied by policy")
            } else {
                ExecResponseSpec::stdout(format!(
                    "#TP_STAT\ncpu  100 0 0 300 0 0 0 0 0 0\n#TP_MEM\nMemTotal: 1000000 kB\nMemAvailable: 400000 kB\n#TP_NET\nInter-|Receive\n face|bytes\n  eth0: 1000 10 0 0 0 0 0 0 2000 10 0 0 0 0 0 0\n#TP_UPTIME\n100.0 0.0\n#TP_BOOT\n{BADGE_BOOT}\n#TP_LOAD\n0.10 0.20 0.30 1/100 123\n#TP_CLK\n100\n#TP_END\n"
                ))
            };
            spec.initial_delay_ms = DELAY_MS;
            return spec;
        }
        if cmd.contains("#TP_UNAME") {
            let mut spec = if mode >= 2 {
                ExecResponseSpec::stdout(format!(
                    "#TP_UNAME\nLinux 6.1.0-test x86_64\n#TP_HOST\nbadge-test\n#TP_OS\nPRETTY_NAME=\"Alpine Linux 3.20\"\n#TP_BOOT\n{BADGE_BOOT}\n#TP_UPTIME\n1234.0 1.0\n#TP_DF\nFilesystem 1024-blocks Used Available Capacity Mounted on\n/dev/vda1 1000000 400000 600000 40% /\n#TP_SYSTEMD\nTP_SYSTEMD=yes\nssh.service loaded active running OpenSSH server\nTP_SYSTEMD_RC=0\n#TP_END\n"
                ))
            } else {
                ExecResponseSpec::exit(127, "monitor denied by policy")
            };
            spec.initial_delay_ms = DELAY_MS;
            return spec;
        }
        ExecResponseSpec::exit(127, "unexpected exec")
    })
}

#[test]
fn ui_monitor_badge_matches_failure_sampling_partial_and_healthy_body_states() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mode = Arc::new(AtomicUsize::new(0));
    let server = TestSshServer::start(ServerConfig {
        exec_responder: Some(badge_responder(Arc::clone(&mode))),
        ..Default::default()
    });
    let mut u = Ui::new();
    add_local_host(&mut u, &server, "b05-badge-ui");
    login_host(&mut u, &server, "test-secret");

    // Real failure responses from both overview sections, no successful sample
    // yet: the badge must report the failure (07/10 regression), never 等待采样.
    u.pump(12, |ui| ui.has("采样失效") && ui.has("采样失败"));
    assert!(
        !u.labels.iter().any(|(text, _)| text == "等待采样"),
        "failure without a success must never say 等待采样: {:?}",
        u.labels.iter().rev().take(30).collect::<Vec<_>>()
    );
    assert!(!u.has("只读采样"));
    let badge = u
        .labels
        .iter()
        .find(|(text, _)| text.starts_with("采样失败"))
        .map(|(text, _)| text.clone())
        .expect("failure badge");
    assert!(
        badge.contains("退避") && badge.contains("后重试"),
        "failure badge should carry the retry/backoff context: {badge}"
    );
    let badge_seconds = badge
        .split("退避 ")
        .nth(1)
        .and_then(|tail| tail.split('s').next())
        .expect("backoff seconds in badge")
        .to_string();
    assert!(
        u.has(&format!("退避约 {badge_seconds}s 后重试")),
        "badge backoff {badge_seconds}s must match the sampling-invalid body: {:?}",
        u.labels.iter().rev().take(30).collect::<Vec<_>>()
    );
    assert!(u.has("本次采样时间"));
    assert!(u.has("实时 Linux 监控"));

    // Fast succeeds while the system section keeps failing: first a real
    // in-flight refresh (采样中…), then a mixed failure state (部分失败).
    mode.store(1, Ordering::SeqCst);
    u.left("刷新采样");
    assert!(
        u.visible("采样中…"),
        "an in-flight MonitorRefresh should show the sampling state: {:?}",
        u.labels.iter().rev().take(30).collect::<Vec<_>>()
    );
    u.pump(10, |ui| ui.has("部分失败"));
    assert!(u.has("部分失败"));
    assert!(
        !u.labels.iter().any(|(text, _)| text == "等待采样"),
        "partial failure can never claim waiting"
    );
    assert!(!u.visible("只读采样"));
    assert!(u.has("采样失效"));

    // Both overview sections succeed: only then may the healthy state show.
    mode.store(2, Ordering::SeqCst);
    u.left("刷新采样");
    u.pump(12, |ui| ui.visible("只读采样"));
    assert!(u.visible("只读采样"));
    assert!(!u.has("采样失败") && !u.has("部分失败"));
    assert!(!u.labels.iter().any(|(text, _)| text == "等待采样"));
}
