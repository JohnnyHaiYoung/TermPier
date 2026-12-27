//! M1-T18 extra dangerous-confirm coverage: host-key acceptance is now bound
//! to target/generation/prompt-version and gated by SubmissionGate. Rejecting
//! or dismissing a prompt revokes the token without writing trust. Existing
//! prompt copy, fingerprint display and worker prompt_id checks are unchanged.

mod b02_support;

use b02_support::{ServerConfig, TestSshServer, WriteSftpFs};
use eframe::App;
use egui::{vec2, Context, Event, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;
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
    u.left("＋ 添加 SSH 主机");
    u.text(name);
    u.left("例如：192.0.2.10 或 api.internal");
    u.text("127.0.0.1");
    let port_pos = u.find("22");
    u.click(port_pos, Btn::Primary);
    u.replace_text(&server.port.to_string());
    u.left("例如：dev");
    u.text("dev");
    u.left("保存主机");
    u.pump(5, |ui| ui.visible("连接…"));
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
    u.pump(6, |ui| ui.visible("打开 SFTP 浏览（只读）"));
    u.left("打开 SFTP 浏览（只读）");
}

fn open_first_connection_prompt(u: &mut Ui, server: &TestSshServer) {
    u.left("连接…");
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
    u.left("更多");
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
