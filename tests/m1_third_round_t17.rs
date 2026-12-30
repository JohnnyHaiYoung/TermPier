//! Third-round T17: real display surfaces must redact synthetic secrets.

mod b02_support;

use b02_support::{ExecResponder, ExecResponseSpec, ServerConfig, TestSshServer, WriteSftpFs};
use eframe::App;
use egui::{vec2, Context, Event, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use termpier::app::widgets::{recorded_rect, recorded_rects, ui_rects};
use termpier::app::TermPierApp;
use termpier::cli::{CliOptions, RunConfig};
use termpier::m1::errors::OperationState;
use termpier::store::{Profile, Store};

struct Ui {
    ctx: Context,
    app: TermPierApp,
    frame: eframe::Frame,
    run: RunConfig,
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
        let app = TermPierApp::new(
            &eframe::CreationContext::_new_kittest(ctx.clone()),
            run.clone(),
        )
        .unwrap();
        let mut s = Self {
            ctx,
            app,
            frame: eframe::Frame::_new_kittest(),
            run,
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
        let pos = self.find(name);
        self.click(pos, Btn::Primary);
    }

    /// H5 standard/icon controls are located by their recorded hit rect.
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

    fn click_recorded(&mut self, key: &str) {
        let pos = self.rect(key).center();
        self.click(pos, Btn::Primary);
    }

    /// Foreground dialog footer buttons are recorded after the background row.
    fn click_recorded_last(&mut self, key: &str) {
        let pos = recorded_rects(&self.ctx, key)
            .last()
            .unwrap_or_else(|| panic!("missing recorded rect {key}"))
            .center();
        self.click(pos, Btn::Primary);
    }

    fn rapid_double_left(&mut self, name: &str) {
        let pos = self.find(name);
        self.tick(vec![Event::PointerMoved(pos)]);
        let mut events = Vec::new();
        for _ in 0..2 {
            events.push(Event::PointerButton {
                pos,
                button: Btn::Primary,
                pressed: true,
                modifiers: Mods::default(),
            });
            events.push(Event::PointerButton {
                pos,
                button: Btn::Primary,
                pressed: false,
                modifiers: Mods::default(),
            });
        }
        self.tick(events);
        self.settle();
    }

    fn text(&mut self, text: &str) {
        self.tick(vec![Event::Text(text.into())]);
        self.settle();
    }

    fn key(&mut self, key: egui::Key, modifiers: Mods) {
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
            egui::Key::A,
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
                    self.labels.iter().rev().take(25).collect::<Vec<_>>()
                );
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }
}

static UI_LOCK: Mutex<()> = Mutex::new(());

fn add_local_host(u: &mut Ui, server: &TestSshServer, name: &str) {
    u.click_recorded("新建 SSH 连接");
    u.text(name);
    u.left("例如：192.0.2.10 或 api.internal");
    u.text("127.0.0.1");
    let port_pos = u.find("22");
    u.click(port_pos, Btn::Primary);
    u.replace_text(&server.port.to_string());
    u.left("例如：dev");
    u.text("dev");
    u.click_recorded("保存主机");
    u.pump(5, |ui| ui.visible("连接"));
}

fn left_contains(u: &mut Ui, needle: &str) {
    let pos = u
        .labels
        .iter()
        .rev()
        .find(|(text, _)| text.contains(needle))
        .unwrap_or_else(|| {
            panic!(
                "missing label containing {needle}; visible tail: {:?}",
                u.labels.iter().rev().take(25).collect::<Vec<_>>()
            )
        })
        .1;
    u.click(pos, Btn::Primary);
}

#[test]
fn shared_redaction_covers_password_uri_and_private_key_shapes() {
    let password = "T17-PASSWORD-ASSIGNMENT-4f2a";
    let dsn = "T17-DSN-PASSWORD-4f2a";
    let body = "T17-SYNTHETIC-PRIVATE-KEY-BODY-4f2a";
    let sample = format!(
        "password={password} postgres://alice:{dsn}@db.example:5432/prod\n-----BEGIN OPENSSH PRIVATE KEY-----\n{body}\n-----END OPENSSH PRIVATE KEY-----"
    );
    let clean = termpier::m1::errors::sanitize_text(&sample);
    for raw in [password, dsn, body, "-----BEGIN OPENSSH PRIVATE KEY-----"] {
        assert!(
            !clean.contains(raw),
            "shared sanitizer leaked {raw}: {clean}"
        );
    }
    assert!(clean.contains("[REDACTED]"), "{clean}");
    assert!(!termpier::m1::errors::contains_secret_material(&clean));
}

fn login_for_monitor(u: &mut Ui, server: &TestSshServer) {
    u.click_recorded("连接");
    u.pump(6, |ui| ui.has("SSH 登录"));
    u.pump(8, |ui| ui.visible("输入 SSH 口令"));
    u.left("输入 SSH 口令");
    u.text("test-secret");
    u.click_recorded_last("连接");
    u.pump(8, |ui| ui.visible("首次连接：确认主机密钥"));
    u.left("接受并继续");
    u.pump(8, |_| server.snapshot().shell_requests > 0);
    u.pump(6, |ui| ui.visible("终端 1"));
}

#[test]
fn monitor_inline_and_toast_error_surfaces_redact_synthetic_secrets() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::set_var("TERMPIER_DISABLE_KEYRING", "1");
    let password = "T17-MONITOR-PASSWORD-8c71";
    let dsn = "T17-MONITOR-DSN-8c71";
    let key_body = "T17-MONITOR-PRIVATE-KEY-BODY-8c71";
    let error_text = format!(
        "remote exec failed password={password} connect postgres://alice:{dsn}@db.example:5432/prod\n-----BEGIN OPENSSH PRIVATE KEY-----\n{key_body}\n-----END OPENSSH PRIVATE KEY-----\nnext-step: retry"
    );
    let server = TestSshServer::start(ServerConfig {
        exec_responder: Some(ExecResponder::new(move |_| ExecResponseSpec {
            exit_status: Some(1),
            stderr: error_text.clone(),
            ..Default::default()
        })),
        ..Default::default()
    });
    let mut u = Ui::new();
    add_local_host(&mut u, &server, "t17-monitor-redaction");
    login_for_monitor(&mut u, &server);
    u.pump(10, |ui| {
        recorded_rect(&ui.ctx, "monitor.tab.概览").is_some()
    });
    u.pump(12, |ui| ui.has("采样失败"));
    // Let retries render a few frames and hover the compact H5 status row: the
    // sanitized section-error detail is shown from its on_hover_text tooltip.
    for _ in 0..25 {
        u.tick(vec![]);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let status_pos = u
        .labels
        .iter()
        .rev()
        .find(|(label, _)| label.contains("采样失败"))
        .expect("monitor failure status must be visible before hovering")
        .1;
    u.tick(vec![Event::PointerMoved(status_pos)]);
    u.pump(3, |ui| ui.has("[REDACTED]"));
    let joined = u
        .labels
        .iter()
        .map(|(label, _)| label.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    for raw in [
        password,
        dsn,
        key_body,
        "-----BEGIN OPENSSH PRIVATE KEY-----",
    ] {
        assert!(
            !joined.contains(raw),
            "visible monitor UI leaked synthetic secret {raw}: {joined}"
        );
    }
    assert!(
        !termpier::m1::errors::contains_secret_material(&joined),
        "visible monitor labels still contain secret shapes: {joined}"
    );
    assert!(
        joined.contains("采样失败"),
        "direct-drawn monitor section error missing: {joined}"
    );
    assert!(
        joined.contains("[REDACTED]"),
        "redaction marker should be visible in monitor UI: {joined}"
    );

    match previous {
        Some(value) => std::env::set_var("TERMPIER_DISABLE_KEYRING", value),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

#[test]
fn ssh_config_import_preview_redacts_invalid_port_assignment_warning() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::set_var("TERMPIER_DISABLE_KEYRING", "1");
    let mut u = Ui::new();
    // Empty host view exposes the real import button.
    u.click_recorded("导入 OpenSSH");
    u.pump(4, |ui| ui.visible("导入 SSH 配置（先预览，再确认）"));
    u.left("把 ssh_config 文本粘贴到这里（不会自动读文件或执行命令）");
    u.text("Host synth-import\n  HostName 192.0.2.10\n  User dev\n  Port password=T17-SYNTH\n");
    u.click_recorded("解析预览");
    u.pump(4, |ui| ui.has("解析结果：将导入 0 项，跳过 1 项"));
    // The multiline editor itself necessarily shows the operator's pasted
    // input; assert the preview's generated warning line specifically.
    let warning = u
        .labels
        .iter()
        .map(|(label, _)| label.as_str())
        .find(|label| label.contains("端口无效"))
        .unwrap_or_else(|| panic!("port warning missing; labels: {:?}", u.labels));
    assert!(
        !warning.contains("T17-SYNTH"),
        "invalid-port raw input leaked into warning: {warning}"
    );
    assert!(
        !warning.contains("password="),
        "password assignment shape leaked into warning: {warning}"
    );
    assert!(
        !termpier::m1::errors::contains_secret_material(warning),
        "port warning still contains secret shapes: {warning}"
    );
    match previous {
        Some(v) => std::env::set_var("TERMPIER_DISABLE_KEYRING", v),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

const T17_BOOT: &str = "11111111-2222-3333-4444-555555555555";

fn t17_fast_stdout() -> String {
    format!(
        "#TP_STAT\ncpu  200 0 0 400 0 0 0 0 0 0\n#TP_MEM\nMemTotal: 1000000 kB\nMemAvailable: 400000 kB\n#TP_NET\nInter-|Receive\n face|bytes\n  eth0: 4000 10 0 0 0 0 0 0 5000 10 0 0 0 0 0 0\n#TP_UPTIME\n103.0 0.0\n#TP_BOOT\n{T17_BOOT}\n#TP_LOAD\n0.10 0.20 0.30 1/100 123\n#TP_CLK\n100\n#TP_END\n"
    )
}

fn t17_processes_stdout() -> String {
    let mut stat = vec!["0".to_string(); 24];
    stat[0] = "S".into();
    stat[1] = "1".into();
    stat[11] = "10".into();
    stat[12] = "5".into();
    stat[19] = "777".into();
    stat[21] = "100".into();
    format!(
        "#TP_PS_BEGIN\nS\t4242\t(sleep) {}\nU\t4242\t1000\nC\t4242\tsleep 30\n#TP_PS_END\n",
        stat.join(" ")
    )
}

#[test]
fn monitor_docker_and_services_error_messages_are_redacted_in_real_ui() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::set_var("TERMPIER_DISABLE_KEYRING", "1");
    let docker_secret = "T17-DOCKER-MESSAGE-SECRET";
    let services_secret = "T17-SERVICES-MESSAGE-SECRET";
    let responder = ExecResponder::new(move |cmd| {
        if cmd.contains("#TP_STAT") {
            return ExecResponseSpec::stdout(t17_fast_stdout());
        }
        if cmd.contains("#TP_PS_BEGIN") {
            return ExecResponseSpec::stdout(t17_processes_stdout());
        }
        if cmd.contains("#TP_UNAME") {
            return ExecResponseSpec::stdout(format!(
                "#TP_UNAME\nLinux 6.1.0-test x86_64\n#TP_HOST\nedge-test\n#TP_OS\nPRETTY_NAME=\"Alpine Linux 3.20\"\n#TP_BOOT\n{T17_BOOT}\n#TP_UPTIME\n1234.0 1.0\n#TP_DF\nFilesystem 1024-blocks Used Available Capacity Mounted on\n/dev/vda1 1000000 400000 600000 40% /\n#TP_SYSTEMD\nTP_SYSTEMD=yes\nFailed to connect to bus: password={services_secret}\n#TP_SYSTEMD_RC=1\n#TP_END\n"
            ));
        }
        if cmd.contains("docker container ls") {
            return ExecResponseSpec::stdout(format!(
                "#TP_DOCKER_BEGIN\nTP_CONTEXT_HOST=unix:///var/run/docker.sock\nFailed to connect to Docker: password={docker_secret}\n#TP_DOCKER_LS_RC=1\n#TP_END\n"
            ));
        }
        ExecResponseSpec::exit(127, "unexpected exec")
    });
    let server = TestSshServer::start(ServerConfig {
        exec_responder: Some(responder),
        ..Default::default()
    });
    let mut u = Ui::new();
    add_local_host(&mut u, &server, "t17-docker-services-redaction");
    login_for_monitor(&mut u, &server);
    u.pump(10, |ui| {
        recorded_rect(&ui.ctx, "monitor.tab.概览").is_some()
    });
    u.click_recorded("monitor.tab.Docker");
    u.pump(10, |ui| {
        ui.has("Docker 采集错误") && ui.has("Failed to connect to Docker")
    });
    let docker_labels = u
        .labels
        .iter()
        .map(|(l, _)| l.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !docker_labels.contains(docker_secret),
        "Docker message leaked: {docker_labels}"
    );
    assert!(
        !termpier::m1::errors::contains_secret_material(&docker_labels),
        "Docker labels still secret-shaped: {docker_labels}"
    );
    assert!(docker_labels.contains("[REDACTED]"), "{docker_labels}");
    u.click_recorded("monitor.tab.服务");
    u.pump(10, |ui| {
        ui.has("systemd 采集错误") && ui.has("Failed to connect to bus")
    });
    let services_labels = u
        .labels
        .iter()
        .map(|(l, _)| l.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !services_labels.contains(services_secret),
        "services message leaked: {services_labels}"
    );
    assert!(
        !termpier::m1::errors::contains_secret_material(&services_labels),
        "services labels still secret-shaped: {services_labels}"
    );
    assert!(services_labels.contains("[REDACTED]"), "{services_labels}");
    match previous {
        Some(v) => std::env::set_var("TERMPIER_DISABLE_KEYRING", v),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

#[test]
fn monitor_log_stderr_body_is_redacted_in_real_ui() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::set_var("TERMPIER_DISABLE_KEYRING", "1");
    let log_secret = "T17-LOG-STDERR-SECRET";
    let responder = ExecResponder::new(move |cmd| {
        if cmd.contains("#TP_STAT") {
            return ExecResponseSpec::stdout(t17_fast_stdout());
        }
        if cmd.contains("#TP_PS_BEGIN") {
            return ExecResponseSpec::stdout(t17_processes_stdout());
        }
        if cmd.contains("#TP_UNAME") {
            return ExecResponseSpec::stdout(format!(
                "#TP_UNAME\nLinux 6.1.0-test x86_64\n#TP_HOST\nedge-test\n#TP_OS\nPRETTY_NAME=\"Alpine Linux 3.20\"\n#TP_BOOT\n{T17_BOOT}\n#TP_UPTIME\n1234.0 1.0\n#TP_DF\nFilesystem 1024-blocks Used Available Capacity Mounted on\n/dev/vda1 1000000 400000 600000 40% /\n#TP_SYSTEMD\nTP_SYSTEMD=yes\nssh.service loaded active running OpenSSH server\n#TP_SYSTEMD_RC=0\n#TP_END\n"
            ));
        }
        if cmd.contains("journalctl --follow") {
            return ExecResponseSpec {
                stderr: format!("journalctl: failed to read journal password={log_secret}\n"),
                exit_status: Some(0),
                ..Default::default()
            };
        }
        ExecResponseSpec::exit(127, "unexpected exec")
    });
    let server = TestSshServer::start(ServerConfig {
        exec_responder: Some(responder),
        ..Default::default()
    });
    let mut u = Ui::new();
    add_local_host(&mut u, &server, "t17-log-stderr-redaction");
    login_for_monitor(&mut u, &server);
    u.pump(10, |ui| {
        recorded_rect(&ui.ctx, "monitor.tab.概览").is_some()
    });
    u.click_recorded("monitor.tab.服务");
    u.pump(10, |ui| {
        ui.has("ssh.service") && ui.visible("日志：ssh.service")
    });
    u.left("日志：ssh.service");
    u.pump(10, |ui| ui.has("[stderr]") && ui.has("journalctl"));
    let joined = u
        .labels
        .iter()
        .map(|(l, _)| l.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !joined.contains(log_secret),
        "stderr log body leaked: {joined}"
    );
    assert!(
        !termpier::m1::errors::contains_secret_material(&joined),
        "log labels still secret-shaped: {joined}"
    );
    assert!(joined.contains("[stderr]"), "stderr body missing: {joined}");
    assert!(
        joined.contains("[REDACTED]"),
        "shared redaction marker missing: {joined}"
    );
    match previous {
        Some(v) => std::env::set_var("TERMPIER_DISABLE_KEYRING", v),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}
