mod b02_support;

use b02_support::{ExecResponder, ExecResponseSpec, ServerConfig, TestSshServer};
use eframe::App;
use egui::{vec2, Context, Event, Key, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use termpier::app::widgets::recorded_rect;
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
    fn recorded(&self, key: &str) -> Option<Rect> {
        recorded_rect(&self.ctx, key)
    }
    fn click_recorded(&mut self, key: &str) {
        let rect = self.recorded(key).unwrap_or_else(|| {
            panic!(
                "missing recorded widget {key}; visible tail: {:?}",
                self.labels.iter().rev().take(30).collect::<Vec<_>>()
            )
        });
        self.click(rect.center(), Btn::Primary);
    }
    fn count_contains(&self, needle: &str) -> usize {
        self.labels
            .iter()
            .filter(|(text, _)| text.contains(needle))
            .count()
    }
    fn count_exact(&self, exact: &str) -> usize {
        self.labels.iter().filter(|(text, _)| text == exact).count()
    }
    fn update_labels(&self) -> Vec<&str> {
        self.labels
            .iter()
            .filter_map(|(text, _)| text.strip_prefix("更新于 ").map(|_| text.as_str()))
            .collect()
    }
}

fn is_local_hms(text: &str) -> bool {
    if !text.starts_with("更新于 ") || text.contains("UTC") {
        return false;
    }
    let Some(rest) = text.strip_prefix("更新于 ") else {
        return false;
    };
    if rest.len() != 8 {
        return false;
    }
    let parts: Vec<&str> = rest.split(':').collect();
    if parts.len() != 3
        || parts
            .iter()
            .any(|part| part.len() != 2 || !part.chars().all(|c| c.is_ascii_digit()))
    {
        return false;
    }
    let hour: u32 = parts[0].parse().unwrap_or(99);
    let minute: u32 = parts[1].parse().unwrap_or(99);
    let second: u32 = parts[2].parse().unwrap_or(99);
    hour < 24 && minute < 60 && second < 60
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
    // H5 host rows expose "连接" (no longer the old "连接…" row button).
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

    // Overview: the H5 panel shows real OS/CPU/memory blocks plus one local
    // update time. The old teaching copy, badge and 整机 wording are gone.
    let mut saw_waiting = false;
    u.pump(12, |ui| {
        saw_waiting |= ui.has("等待首次采样…");
        ui.has("Alpine Linux 3.20") && ui.has("CPU") && ui.has("50.0%") && ui.has("更新于 ")
    });
    assert!(
        saw_waiting,
        "initial monitor state shows the concise 等待首次采样… line"
    );
    assert!(
        u.has("b05-monitor-ui"),
        "pane header shows the current host name instead of the old 系统信息 title"
    );
    let updates = u.update_labels();
    assert_eq!(
        updates.len(),
        1,
        "exactly one local update time: {updates:?}"
    );
    assert!(
        is_local_hms(updates[0]),
        "update time is local HH:MM:SS: {updates:?}"
    );
    assert!(
        u.recorded("刷新采样").is_some(),
        "healthy overview exposes the small refresh icon"
    );
    assert!(!u.has("采样失败") && !u.has("部分失败") && !u.has("退避"));
    for removed in [
        "实时 Linux 监控",
        "独立 SSH exec",
        "独立只读 exec",
        "只读采样",
        "系统信息",
        "采样失效",
        "上次成功采样",
        "本次采样时间",
        "整机",
    ] {
        assert!(
            !u.has(removed),
            "removed monitor copy must stay absent: {removed}"
        );
    }
    assert!(
        u.has("edge-test"),
        "OS summary shows the real sampled hostname"
    );
    assert!(
        u.has("Alpine Linux 3.20"),
        "real OS release from /etc/os-release"
    );
    assert!(
        u.has("Linux 6.1.0-test x86_64"),
        "real kernel from uname -srm"
    );
    assert!(u.has("运行 1 分"), "real uptime from the fast sample");
    assert!(u.has("负载 0.10 / 0.20 / 0.30"), "real load averages");
    assert!(
        u.has("585.9 MiB / 976.6 MiB (60.0%)"),
        "real memory used/total/percent from /proc/meminfo"
    );
    assert!(
        u.has("50.0%"),
        "real CPU percent from the diff of two /proc/stat samples"
    );
    assert!(
        !u.has("交换分区") && !u.has("swap"),
        "no fabricated swap row"
    );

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
    // yet: the single compact H5 status row reports failure + one retry action.
    // It must never claim "waiting", never show the old badge/body duplicates,
    // and must not present any cached value as a live sample.
    u.pump(12, |ui| ui.has("采样失败 · 约 ") && ui.has("秒后重试"));
    let failure = u
        .labels
        .iter()
        .find(|(text, _)| text.starts_with("采样失败"))
        .map(|(text, _)| text.clone())
        .expect("failure summary");
    assert!(
        failure.contains(" · 约 ") && failure.ends_with(" 秒后重试"),
        "failure summary carries the compact retry/backoff context: {failure}"
    );
    assert_eq!(u.count_contains("采样失败"), 1, "only one failure summary");
    assert_eq!(u.count_exact("重试"), 1, "only one retry button text");
    assert!(
        u.recorded("重试").is_some(),
        "the mini retry action must be recorded as a clickable widget"
    );
    assert!(
        !u.labels
            .iter()
            .any(|(text, _)| text == "等待采样" || text == "等待首次采样…"),
        "failure without a success must never say waiting: {:?}",
        u.labels.iter().rev().take(30).collect::<Vec<_>>()
    );
    for removed in [
        "只读采样",
        "部分失败",
        "退避",
        "采样失效",
        "本次采样时间",
        "实时 Linux 监控",
        "独立 SSH exec",
        "UTC",
    ] {
        assert!(
            !u.has(removed),
            "old/duplicate monitor text must be absent: {removed}"
        );
    }
    assert!(
        u.update_labels().is_empty(),
        "no successful sample yet => no update time"
    );
    assert!(!u.has("50.0%") && !u.has("Alpine Linux 3.20"));
    assert!(u.recorded("monitor.block.cpu").is_none());
    assert!(u.recorded("monitor.block.os").is_none());

    // Fast succeeds while the system section keeps failing: first a real
    // in-flight refresh (采样中…), then the one mixed failure summary (部分失败).
    mode.store(1, Ordering::SeqCst);
    u.click_recorded("重试");
    assert!(
        u.visible("采样中…"),
        "an in-flight MonitorRefresh should show the sampling state: {:?}",
        u.labels.iter().rev().take(30).collect::<Vec<_>>()
    );
    assert_eq!(
        u.count_contains("采样失败"),
        0,
        "in-flight retry is not still failure"
    );
    assert!(!u.has("等待首次采样…") && !u.has("等待采样"));
    u.pump(10, |ui| ui.has("部分失败"));
    assert_eq!(
        u.count_contains("部分失败"),
        1,
        "only one partial-failure summary"
    );
    assert_eq!(u.count_contains("采样失败"), 0);
    assert!(
        !u.labels
            .iter()
            .any(|(text, _)| text == "等待采样" || text == "等待首次采样…"),
        "partial failure can never claim waiting"
    );
    assert!(!u.visible("只读采样"));
    assert!(!u.has("采样失效") && !u.has("退避"));
    assert!(
        u.has("CPU"),
        "the successful fast section still renders its real CPU block during partial failure"
    );
    assert!(
        !u.has("Alpine Linux 3.20"),
        "the failed system section must not show an OS summary"
    );
    assert!(
        u.visible("重试"),
        "partial failure keeps the single retry action"
    );

    // Both overview sections succeed: only then may the healthy state show.
    mode.store(2, Ordering::SeqCst);
    u.click_recorded("重试");
    u.pump(12, |ui| {
        ui.has("Alpine Linux 3.20") && ui.has("更新于 ") && !ui.has("部分失败")
    });
    assert!(!u.has("采样失败") && !u.has("部分失败") && !u.has("采样中…"));
    assert!(!u.visible("只读采样"));
    assert!(!u.has("退避") && !u.has("采样失效"));
    assert!(!u
        .labels
        .iter()
        .any(|(text, _)| text == "等待采样" || text == "等待首次采样…"));
    let updates = u.update_labels();
    assert_eq!(updates.len(), 1, "one local update time: {updates:?}");
    assert!(
        is_local_hms(updates[0]),
        "healthy state shows local HH:MM:SS: {updates:?}"
    );
    assert!(u.has("CPU") && u.has("Alpine Linux 3.20"));
    assert!(
        u.recorded("刷新采样").is_some(),
        "healthy state exposes the small refresh icon"
    );
    assert!(
        u.recorded("重试").is_none(),
        "healthy state no longer shows the retry mini button"
    );
}
