//! M1-T18 extra dangerous-confirm coverage: host-key acceptance is now bound
//! to target/generation/prompt-version and gated by SubmissionGate. Rejecting
//! or dismissing a prompt revokes the token without writing trust. Existing
//! prompt copy, fingerprint display and worker prompt_id checks are unchanged.

mod b02_support;

use b02_support::{ExecResponder, ExecResponseSpec, ServerConfig, TestSshServer, WriteSftpFs};
use eframe::App;
use egui::{vec2, Context, Event, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use termpier::app::widgets::{recorded_rect, ui_rects};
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
    /// GATE-UI icon buttons are vector shapes (no text label), so locate them
    /// through the rectangle recorded by the shared widget layer.
    fn left_key(&mut self, key: &str) {
        let pos = recorded_rect(&self.ctx, key)
            .unwrap_or_else(|| {
                let mut keys: Vec<String> =
                    ui_rects(&self.ctx).into_iter().map(|r| r.key).collect();
                keys.sort();
                keys.dedup();
                panic!("missing recorded rect {key}; recorded keys: {keys:?}")
            })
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
    u.left("新建 SSH 连接");
    u.text(name);
    u.left("例如：192.0.2.10 或 api.internal");
    u.text("127.0.0.1");
    let port_pos = u.find("22");
    u.click(port_pos, Btn::Primary);
    u.replace_text(&server.port.to_string());
    u.left("例如：dev");
    u.text("dev");
    u.left("保存主机");
    // H5 host row action is now `连接` (or `进入` when connected); the add dialog
    // must be closed before that label is the row control.
    u.pump(5, |ui| ui.visible("连接") && !ui.has("保存主机"));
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

fn login_host_and_accept_host_key(u: &mut Ui, server: &TestSshServer) {
    open_first_connection_prompt(u, server);
    u.left("接受并继续");
    u.pump(8, |_| server.snapshot().shell_requests > 0);
    u.pump(6, |ui| ui.visible("终端 1"));
}

fn open_sftp_browser(u: &mut Ui) {
    u.pump(6, |ui| ui.visible("打开 SFTP 浏览"));
    u.left("打开 SFTP 浏览");
}

fn open_first_connection_prompt(u: &mut Ui, server: &TestSshServer) {
    // Host row action is `连接`; the modal submit below uses the same label and
    // reverse lookup picks the foreground modal (painted last) when both exist.
    u.left("连接");
    u.pump(6, |ui| ui.has("SSH 登录"));
    u.pump(8, |ui| ui.visible("输入 SSH 口令"));
    u.left("输入 SSH 口令");
    u.text("test-secret");
    u.left("连接");
    u.pump(8, |ui| {
        ui.visible("首次连接：确认主机密钥") || server.snapshot().shell_requests > 0
    });
    assert!(
        u.visible("首次连接：确认主机密钥"),
        "first connection should show the host-key prompt"
    );
}

#[test]
fn host_key_acceptance_is_bound_and_double_click_accepts_once() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::set_var("TERMPIER_DISABLE_KEYRING", "1");
    let server = TestSshServer::start(ServerConfig::default());
    let mut u = Ui::new();
    add_local_host(&mut u, &server, "m1-hostkey-accept");
    open_first_connection_prompt(&mut u, &server);

    let binding = u
        .app
        .pending_host_key_binding()
        .expect("host-key prompt must carry a ConfirmBinding");
    assert_eq!(binding.action, "ssh.host_key.accept");
    assert!(
        binding.target.starts_with("hostkey:") && binding.target.contains("127.0.0.1"),
        "target must bind host/fingerprint context: {}",
        binding.target
    );
    assert!(binding.generation.get() >= 1);
    assert_ne!(binding.version, 0, "prompt_id is the prompt version");
    assert_eq!(u.app.host_key_submission_state(&binding), None);
    assert!(u.app.active_confirmation_count() >= 1);

    // Two click pairs in one pass must still deliver exactly one acceptance
    // decision through the SubmissionGate.
    u.rapid_double_left("接受并继续");
    u.pump(8, |_| server.snapshot().shell_requests > 0);
    u.pump(6, |ui| ui.visible("终端 1"));

    assert_eq!(
        u.app.host_key_submission_state(&binding),
        Some(OperationState::Succeeded),
        "one real host-key acceptance should settle the gate operation"
    );
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert!(u.app.pending_host_key_binding().is_none());
    let store = Store::open(&u.run.db_path, Profile::Normal).unwrap();
    let trusted = store.known_host_keys("127.0.0.1", server.port).unwrap();
    assert!(
        !trusted.is_empty(),
        "accepting through the real prompt must still store the trusted key"
    );

    match previous {
        Some(value) => std::env::set_var("TERMPIER_DISABLE_KEYRING", value),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

#[test]
fn host_key_reject_cancels_only_its_token_and_never_writes_trust() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::set_var("TERMPIER_DISABLE_KEYRING", "1");
    let server = TestSshServer::start(ServerConfig::default());
    let mut u = Ui::new();
    add_local_host(&mut u, &server, "m1-hostkey-reject");
    open_first_connection_prompt(&mut u, &server);

    let binding = u
        .app
        .pending_host_key_binding()
        .expect("host-key prompt binding");
    assert!(u.app.active_confirmation_count() >= 1);
    u.left("拒绝并取消连接");
    u.pump(6, |ui| !ui.visible("首次连接：确认主机密钥"));
    u.settle();

    assert_eq!(u.app.active_confirmation_count(), 0);
    assert_eq!(u.app.host_key_submission_state(&binding), None);
    assert!(u.app.pending_host_key_binding().is_none());
    assert_eq!(server.snapshot().shell_requests, 0);
    let store = Store::open(&u.run.db_path, Profile::Normal).unwrap();
    assert!(
        store
            .known_host_keys("127.0.0.1", server.port)
            .unwrap()
            .is_empty(),
        "rejecting the prompt must not write a trust record"
    );

    match previous {
        Some(value) => std::env::set_var("TERMPIER_DISABLE_KEYRING", value),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

#[test]
fn sftp_overwrite_save_is_bound_to_target_snapshot_and_gated_once() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::set_var("TERMPIER_DISABLE_KEYRING", "1");
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    fs.lock()
        .unwrap()
        .add_file("/home/dev/source.txt", b"SOURCE-OLD", 0o640);
    fs.lock()
        .unwrap()
        .add_file("/home/dev/target.txt", b"TARGET-OLD", 0o640);
    let server = TestSshServer::start(ServerConfig {
        write_fs: Some(Arc::clone(&fs)),
        ..Default::default()
    });
    let mut u = Ui::new();
    add_local_host(&mut u, &server, "m1-overwrite-gate");
    login_host_and_accept_host_key(&mut u, &server);
    open_sftp_browser(&mut u);
    u.pump(8, |ui| ui.has("/home/dev") && ui.visible("source.txt"));
    u.left("source.txt");
    u.settle();
    // SFTP pane-head more is now a 32px `more` icon recorded under key `更多`.
    u.left_key("更多");
    u.pump(3, |ui| ui.visible("打开 / 预览文件"));
    u.left("打开 / 预览文件");
    u.pump(8, |ui| {
        ui.visible("文本编辑（UTF-8）")
            && ui.has("远端路径：/home/dev/source.txt")
            && ui.visible("保存")
    });
    left_contains(&mut u, "SOURCE-OLD");
    u.replace_text("OVERWRITE-NEW\n");
    u.settle();
    u.left("另存为…");
    u.pump(3, |ui| ui.visible("另存为（远端）"));
    u.left("新的远端完整路径，例如 /home/dev/另存.txt");
    u.text("/home/dev/target.txt");
    u.left("确认另存为");
    u.pump(8, |ui| {
        ui.visible("保存冲突 / 服务端受限") && ui.visible("覆盖另存目标")
    });

    let binding = u
        .app
        .pending_sftp_overwrite_binding()
        .expect("overwrite confirmation must carry a ConfirmBinding");
    assert_eq!(binding.action, "sftp.overwrite_save");
    assert!(
        binding.target.ends_with(":/home/dev/target.txt"),
        "target must bind the exact overwrite path: {}",
        binding.target
    );
    assert!(binding.generation.get() >= 1);
    assert_ne!(
        binding.version, 0,
        "current target snapshot must yield a version"
    );
    assert_eq!(u.app.sftp_overwrite_submission_state(&binding), None);
    assert!(u.app.active_confirmation_count() >= 1);
    assert_eq!(
        fs.lock()
            .unwrap()
            .file_data("/home/dev/target.txt")
            .as_deref(),
        Some(b"TARGET-OLD".as_slice())
    );

    // Same-frame double click must still send only one overwrite save; the
    // backend's full snapshot check remains the final authority.
    u.rapid_double_left("覆盖另存目标");
    u.pump(8, |ui| {
        fs.lock()
            .unwrap()
            .file_data("/home/dev/target.txt")
            .as_deref()
            == Some(b"OVERWRITE-NEW\n".as_slice())
            && ui.has("已原子替换并复读校验")
    });
    assert_eq!(
        u.app.sftp_overwrite_submission_state(&binding),
        Some(OperationState::Succeeded),
        "TextSaved for the overwritten target must settle the gate operation"
    );
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert!(u.app.pending_sftp_overwrite_binding().is_none());
    assert_eq!(
        fs.lock()
            .unwrap()
            .file_data("/home/dev/source.txt")
            .as_deref(),
        Some(b"SOURCE-OLD".as_slice()),
        "overwrite must affect only the confirmed target"
    );

    match previous {
        Some(value) => std::env::set_var("TERMPIER_DISABLE_KEYRING", value),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

#[test]
fn transfer_conflict_overwrite_is_bound_and_gated_once() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::set_var("TERMPIER_DISABLE_KEYRING", "1");
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    fs.lock()
        .unwrap()
        .add_file("/home/dev/remote 文件.txt", b"REMOTE-DATA", 0o644);
    let server = TestSshServer::start(ServerConfig {
        write_fs: Some(Arc::clone(&fs)),
        ..Default::default()
    });
    let local = tempfile::tempdir().unwrap();
    let upload = local.path().join("remote 文件.txt");
    std::fs::write(&upload, b"UPLOAD-NEW\n").unwrap();
    let mut u = Ui::new();
    add_local_host(&mut u, &server, "m1-transfer-conflict-gate");
    login_host_and_accept_host_key(&mut u, &server);
    open_sftp_browser(&mut u);
    u.pump(8, |ui| ui.has("/home/dev") && ui.visible("remote 文件.txt"));
    // SFTP pane-head more is now a 32px `more` icon recorded under key `更多`.
    u.left_key("更多");
    u.pump(3, |ui| ui.visible("上传文件…"));
    u.left("上传文件…");
    u.pump(3, |ui| {
        ui.visible("确认上传") && ui.has("远端目标目录：/home/dev")
    });
    u.left("本地文件或目录路径");
    u.text(&upload.display().to_string());
    u.left("确认上传");
    u.pump(8, |ui| {
        ui.has("同名冲突") && ui.visible("覆盖") && ui.visible("改名保存") && ui.visible("跳过")
    });

    let binding = u
        .app
        .pending_transfer_conflict_binding()
        .expect("transfer conflict overwrite must carry a ConfirmBinding");
    assert_eq!(binding.action, "sftp.transfer.overwrite");
    assert!(
        binding.target.ends_with(":/home/dev/remote 文件.txt"),
        "target must bind the exact conflicting target: {}",
        binding.target
    );
    assert!(binding.generation.get() >= 1);
    assert_ne!(binding.version, 0, "conflict snapshot must yield a version");
    assert_eq!(u.app.transfer_conflict_submission_state(&binding), None);
    assert!(u.app.active_confirmation_count() >= 1);

    // Same-frame double click on "覆盖" must submit one overwrite decision;
    // the existing worker conflict protocol remains unchanged.
    u.rapid_double_left("覆盖");
    u.pump(10, |ui| {
        fs.lock()
            .unwrap()
            .file_data("/home/dev/remote 文件.txt")
            .as_deref()
            == Some(b"UPLOAD-NEW\n".as_slice())
            && ui.has("上传 · 已完成")
    });
    assert_eq!(
        u.app.transfer_conflict_submission_state(&binding),
        Some(OperationState::Succeeded)
    );
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert!(u.app.pending_transfer_conflict_binding().is_none());
    assert!(!u.has("同名冲突"));

    match previous {
        Some(value) => std::env::set_var("TERMPIER_DISABLE_KEYRING", value),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

const BOOT: &str = "11111111-2222-3333-4444-555555555555";

fn monitor_fixture_responder(fast_n: Arc<AtomicUsize>) -> ExecResponder {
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
        if cmd.contains("pidfd_send_signal") {
            return ExecResponseSpec::stdout("TP_SIGNAL_SENT pidfd\n");
        }
        ExecResponseSpec::exit(127, "unexpected exec")
    })
}

#[test]
fn monitor_signal_confirmation_is_bound_and_gated_once() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::set_var("TERMPIER_DISABLE_KEYRING", "1");
    let server = TestSshServer::start(ServerConfig {
        exec_responder: Some(monitor_fixture_responder(Arc::new(AtomicUsize::new(0)))),
        ..Default::default()
    });
    let mut u = Ui::new();
    add_local_host(&mut u, &server, "m1-monitor-signal-gate");
    login_host_and_accept_host_key(&mut u, &server);
    // H5 monitor: wait for the real second fast sample rendered by the CPU card
    // (fixture work/idle → CPU 50.0%) and its real load line.
    u.pump(12, |ui| {
        ui.visible("50.0%") && ui.has("负载 0.10 / 0.20 / 0.30")
    });
    u.left("进程");
    u.pump(9, |ui| ui.has("进程 CPU 口径") && ui.has("sleep"));
    left_contains(&mut u, "sleep");
    u.pump(4, |ui| ui.visible("结束进程…"));
    u.left("结束进程…");
    u.pump(3, |ui| {
        ui.visible("确认发送 TERM") && ui.visible("结束进程确认（TERM）")
    });
    assert!(u.has("boot_id"));
    assert!(u.has("pidfd_send_signal"));

    let binding = u
        .app
        .pending_monitor_signal_binding()
        .expect("signal confirmation must carry a ConfirmBinding");
    assert_eq!(binding.action, "monitor.signal");
    assert!(
        binding.target.contains("TERM")
            && binding.target.contains("4242")
            && binding.target.contains(BOOT),
        "signal target must bind action/host/generation/process identity: {}",
        binding.target
    );
    assert!(binding.generation.get() >= 1);
    assert_ne!(
        binding.version, 0,
        "process identity snapshot must yield a version"
    );
    assert_eq!(u.app.monitor_signal_submission_state(&binding), None);
    assert!(u.app.active_confirmation_count() >= 1);

    let signals_before = server
        .snapshot()
        .exec_commands
        .iter()
        .filter(|c| c.contains("pidfd_send_signal"))
        .count();
    u.rapid_double_left("确认发送 TERM");
    u.pump(6, |ui| ui.has("已发送 TERM"));
    assert_eq!(
        server
            .snapshot()
            .exec_commands
            .iter()
            .filter(|c| c.contains("pidfd_send_signal"))
            .count(),
        signals_before + 1,
        "same-frame double click must send exactly one TERM"
    );
    assert_eq!(
        u.app.monitor_signal_submission_state(&binding),
        Some(OperationState::Succeeded),
        "real MonitorSignalResult Accepted must settle the gate operation"
    );
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert!(u.app.pending_monitor_signal_binding().is_none());
    assert!(!u.visible("确认发送 TERM"));

    match previous {
        Some(value) => std::env::set_var("TERMPIER_DISABLE_KEYRING", value),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

#[test]
fn transfer_conflict_escape_skip_revokes_confirmation_token() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::set_var("TERMPIER_DISABLE_KEYRING", "1");
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    fs.lock()
        .unwrap()
        .add_file("/home/dev/remote 文件.txt", b"REMOTE-DATA", 0o644);
    let server = TestSshServer::start(ServerConfig {
        write_fs: Some(Arc::clone(&fs)),
        ..Default::default()
    });
    let local = tempfile::tempdir().unwrap();
    let upload = local.path().join("remote 文件.txt");
    std::fs::write(&upload, b"UPLOAD-NEW\n").unwrap();
    let mut u = Ui::new();
    add_local_host(&mut u, &server, "m1-transfer-conflict-esc");
    login_host_and_accept_host_key(&mut u, &server);
    open_sftp_browser(&mut u);
    u.pump(8, |ui| ui.has("/home/dev") && ui.visible("remote 文件.txt"));
    // SFTP pane-head more is now a 32px `more` icon recorded under key `更多`.
    u.left_key("更多");
    u.pump(3, |ui| ui.visible("上传文件…"));
    u.left("上传文件…");
    u.pump(3, |ui| {
        ui.visible("确认上传") && ui.has("远端目标目录：/home/dev")
    });
    u.left("本地文件或目录路径");
    u.text(&upload.display().to_string());
    u.left("确认上传");
    u.pump(8, |ui| ui.has("同名冲突") && ui.visible("覆盖"));
    let binding = u
        .app
        .pending_transfer_conflict_binding()
        .expect("transfer conflict binding");
    assert!(u.app.active_confirmation_count() >= 1);

    // real_ssh.rs external dismissal path: remove conflict + Skip must also
    // cancel the token, leaving no stale gate token.
    u.key(egui::Key::Escape, Mods::default());
    u.pump(10, |ui| {
        !ui.has("同名冲突") && ui.has("上传 · 已完成") && ui.has("跳过")
    });
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert_eq!(u.app.transfer_conflict_submission_state(&binding), None);
    assert!(u.app.pending_transfer_conflict_binding().is_none());
    assert_eq!(
        fs.lock()
            .unwrap()
            .file_data("/home/dev/remote 文件.txt")
            .as_deref(),
        Some(b"REMOTE-DATA".as_slice()),
        "Esc/Skip must never overwrite the target"
    );

    match previous {
        Some(value) => std::env::set_var("TERMPIER_DISABLE_KEYRING", value),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

#[test]
fn monitor_signal_workspace_close_cleanup_revokes_confirmation_token() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::set_var("TERMPIER_DISABLE_KEYRING", "1");
    let server = TestSshServer::start(ServerConfig {
        exec_responder: Some(monitor_fixture_responder(Arc::new(AtomicUsize::new(0)))),
        ..Default::default()
    });
    let mut u = Ui::new();
    add_local_host(&mut u, &server, "m1-monitor-signal-close");
    login_host_and_accept_host_key(&mut u, &server);
    // H5 monitor: wait for the real second fast sample rendered by the CPU card
    // (fixture work/idle → CPU 50.0%) and its real load line.
    u.pump(12, |ui| {
        ui.visible("50.0%") && ui.has("负载 0.10 / 0.20 / 0.30")
    });
    u.left("进程");
    u.pump(9, |ui| ui.has("进程 CPU 口径") && ui.has("sleep"));
    left_contains(&mut u, "sleep");
    u.pump(4, |ui| ui.visible("结束进程…"));
    u.left("结束进程…");
    u.pump(3, |ui| {
        ui.visible("确认发送 TERM") && ui.visible("结束进程确认（TERM）")
    });
    let binding = u
        .app
        .pending_monitor_signal_binding()
        .expect("signal binding");
    assert!(u.app.active_confirmation_count() >= 1);
    let signals_before = server
        .snapshot()
        .exec_commands
        .iter()
        .filter(|c| c.contains("pidfd_send_signal"))
        .count();

    // The real workspace-close cleanup path in real_ssh.rs must cancel the
    // signal token while removing the dialog.
    u.app.shutdown_real_background_work();
    u.settle();
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert_eq!(u.app.monitor_signal_submission_state(&binding), None);
    assert!(u.app.pending_monitor_signal_binding().is_none());
    assert_eq!(
        server
            .snapshot()
            .exec_commands
            .iter()
            .filter(|c| c.contains("pidfd_send_signal"))
            .count(),
        signals_before,
        "closing the workspace must not send a signal"
    );

    match previous {
        Some(value) => std::env::set_var("TERMPIER_DISABLE_KEYRING", value),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}
