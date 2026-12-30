//! M1-T18 extra dangerous-confirm coverage: the real SFTP delete confirmation
//! now carries a ConfirmToken bound to host/generation/path/fingerprint and
//! starts at most one SubmissionGate operation. Existing GroupDeleteScope /
//! server-side fingerprint checks remain untouched; this file only covers the
//! SFTP delete path integrated in this change.

mod b02_support;

use b02_support::{ServerConfig, TestSshServer, WriteSftpFs};
use eframe::App;
use egui::{vec2, Context, Event, Key, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use termpier::app::widgets::{recorded_rect, ui_rects};
use termpier::app::TermPierApp;
use termpier::cli::{CliOptions, RunConfig};
use termpier::m1::errors::OperationState;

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

fn open_sftp_browser(u: &mut Ui) {
    u.pump(6, |ui| ui.visible("打开 SFTP 浏览"));
    u.left("打开 SFTP 浏览");
}

fn login_host(u: &mut Ui, server: &TestSshServer, secret: &str) {
    // Host row action is `连接`; inside the modal the submit button has the same
    // label, so the reverse label lookup below relies on the foreground modal
    // being painted after the catalog (last match == modal button).
    u.left("连接");
    u.pump(6, |ui| ui.has("SSH 登录"));
    u.pump(8, |ui| ui.visible("输入 SSH 口令"));
    u.left("输入 SSH 口令");
    u.text(secret);
    u.left("连接");
    u.pump(8, |ui| {
        ui.visible("首次连接：确认主机密钥") || server.snapshot().shell_requests > 0
    });
    if u.visible("首次连接：确认主机密钥") {
        u.left("接受并继续");
    }
    u.pump(8, |_| server.snapshot().shell_requests > 0);
    u.pump(6, |ui| ui.visible("终端 1"));
}

fn open_delete_confirm_for(u: &mut Ui, fs: &Arc<Mutex<WriteSftpFs>>, path: &str, row_label: &str) {
    fs.lock().unwrap().add_file(path, b"delete me", 0o644);
    open_sftp_browser(u);
    u.pump(8, |ui| ui.has("/home/dev") && ui.visible(row_label));
    u.left(row_label);
    u.settle();
    // SFTP pane-head more is now a 32px `more` icon recorded under key `更多`.
    u.left_key("更多");
    u.pump(3, |ui| ui.visible("删除…"));
    u.left("删除…");
    u.pump(5, |ui| {
        ui.visible("删除确认") && ui.has(&format!("待删除：{path}"))
    });
}

#[test]
fn sftp_delete_confirmation_is_bound_and_gated_once_until_real_completion() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    // No real OS keyring interaction is needed for this SFTP confirmation test.
    std::env::set_var("TERMPIER_DISABLE_KEYRING", "1");

    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    let server = TestSshServer::start(ServerConfig {
        write_fs: Some(Arc::clone(&fs)),
        ..Default::default()
    });
    let mut u = Ui::new();
    add_local_host(&mut u, &server, "m1-danger-sftp");
    login_host(&mut u, &server, "test-secret");
    open_delete_confirm_for(&mut u, &fs, "/home/dev/victim.txt", "victim.txt");

    let binding = u
        .app
        .pending_sftp_delete_binding()
        .expect("SFTP delete confirmation must carry a ConfirmBinding");
    assert_eq!(binding.action, "sftp.delete");
    assert!(
        binding.target.ends_with(":/home/dev/victim.txt"),
        "target must include the exact prepared path: {}",
        binding.target
    );
    assert!(binding.generation.get() >= 1);
    assert_ne!(
        binding.version, 0,
        "prepared fingerprint must yield a version"
    );
    assert_eq!(u.app.sftp_delete_submission_state(&binding), None);
    assert!(
        u.app.active_confirmation_count() >= 1,
        "the SFTP delete dialog should own an open confirmation token"
    );

    // Two click pairs in one egui pass: Response::clicked is a boolean, so the
    // gated flow must start/settle exactly one delete operation and remove the
    // target once. SubmissionGate also blocks a replay if another begin occurs.
    u.rapid_double_left("确认删除");
    u.pump(8, |ui| {
        !fs.lock().unwrap().exists("/home/dev/victim.txt") && ui.has("删除 · 已完成")
    });

    assert!(!fs.lock().unwrap().exists("/home/dev/victim.txt"));
    assert_eq!(
        u.app.sftp_delete_submission_state(&binding),
        Some(OperationState::Succeeded),
        "real SftpDeleteFinished must settle the started operation as succeeded"
    );
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert!(u.app.pending_sftp_delete_binding().is_none());
    assert!(!u.visible("删除确认"));

    match previous {
        Some(value) => std::env::set_var("TERMPIER_DISABLE_KEYRING", value),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

#[test]
fn sftp_delete_cancel_keeps_target_and_revokes_confirmation_token() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::set_var("TERMPIER_DISABLE_KEYRING", "1");

    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    let server = TestSshServer::start(ServerConfig {
        write_fs: Some(Arc::clone(&fs)),
        ..Default::default()
    });
    let mut u = Ui::new();
    add_local_host(&mut u, &server, "m1-danger-sftp-cancel");
    login_host(&mut u, &server, "test-secret");
    open_delete_confirm_for(&mut u, &fs, "/home/dev/keep.txt", "keep.txt");

    let binding = u
        .app
        .pending_sftp_delete_binding()
        .expect("SFTP delete binding");
    assert!(u.app.active_confirmation_count() >= 1);
    u.left("取消");
    u.pump(4, |ui| !ui.visible("删除确认"));

    assert!(
        fs.lock().unwrap().exists("/home/dev/keep.txt"),
        "cancel must not delete the target"
    );
    assert!(u.app.pending_sftp_delete_binding().is_none());
    assert_eq!(
        u.app.sftp_delete_submission_state(&binding),
        None,
        "cancel before confirm must not start a delete OperationId"
    );
    assert_eq!(u.app.active_confirmation_count(), 0);

    match previous {
        Some(value) => std::env::set_var("TERMPIER_DISABLE_KEYRING", value),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}
