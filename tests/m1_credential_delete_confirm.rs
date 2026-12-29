//! M1-T18 saved-credential deletion confirmation UI coverage.
//! Real TestSshServer + opt-in saved credential + actual forget button/modal.

mod b02_support;

use b02_support::{ExecResponder, ExecResponseSpec, ServerConfig, TestSshServer, WriteSftpFs};
use eframe::App;
use egui::{vec2, Context, Event, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use termpier::app::TermPierApp;
use termpier::cli::{CliOptions, RunConfig};
use termpier::credentials::load_secret;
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

    /// Click the standard title-bar close (X) control of an egui Window.
    /// The close icon is painted with strokes, so locate it from the window
    /// rectangle remembered by egui and the title label's vertical center.
    fn click_window_close(&mut self, window_id: &str, title: &str) {
        let title_y = self.find(title).y;
        let area = self
            .ctx
            .memory(|memory| memory.area_rect(egui::Id::new(window_id)))
            .expect("modal window area should be remembered");
        // egui's remembered area rectangle includes the window shadow, so the
        // title-bar button sits about 24-38px inside its right edge.
        for offset in [31.0, 29.0, 33.0, 27.0, 35.0] {
            let pos = Pos2::new(area.right() - offset, title_y);
            self.click(pos, Btn::Primary);
            if !self.has(title) {
                return;
            }
        }
        panic!("could not close window {window_id} via its title-bar close control");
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

fn open_first_connection_prompt(_u: &mut Ui, _server: &TestSshServer) {}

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

#[test]
fn forget_saved_credential_requires_confirmation_and_clears_ref_only_after_real_delete() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");
    let secret = format!(
        "M1-CRED-DELETE-CONFIRM-SECRET-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let server = TestSshServer::start(ServerConfig {
        password: secret.clone(),
        ..Default::default()
    });
    let mut u = Ui::new();
    add_local_host(&mut u, &server, "p01-saved-delete-confirm");
    u.left("连接…");
    u.pump(8, |ui| {
        ui.visible("认证成功后保存到系统凭据库（默认仅本次使用）")
    });
    u.left("输入 SSH 口令");
    u.text(&secret);
    u.left("认证成功后保存到系统凭据库（默认仅本次使用）");
    u.left("连接");
    u.pump(8, |ui| ui.visible("首次连接：确认主机密钥"));
    u.left("接受并继续");
    u.pump(8, |_| server.snapshot().shell_requests > 0);
    u.pump(6, |ui| ui.visible("终端 1"));
    u.pump(8, |ui| {
        Store::open(&ui.run.db_path, Profile::Normal)
            .ok()
            .and_then(|store| store.load_config().ok())
            .and_then(|cfg| cfg.ssh_hosts.first().and_then(|h| h.credential_ref.clone()))
            .is_some()
    });
    let cfg = Store::open(&u.run.db_path, Profile::Normal)
        .unwrap()
        .load_config()
        .unwrap();
    let reference = cfg.ssh_hosts[0]
        .credential_ref
        .clone()
        .expect("saved credential reference");
    assert!(reference.starts_with("keyring:termpier:normal:"));
    assert_eq!(
        load_secret(&reference)
            .unwrap()
            .as_deref()
            .map(String::as_str),
        Some(secret.as_str())
    );

    // Close the workspace so the host config card (and its forget button) is
    // shown again; the saved credential itself must remain untouched.
    u.app.shutdown_real_background_work();
    u.settle();
    u.left("p01-saved-delete-confirm");
    u.settle();

    // Clicking the real "忘记已保存凭据" button now opens a confirmation modal
    // showing target host and non-secret reference, not the secret value.
    u.pump(8, |ui| ui.visible("忘记已保存凭据"));
    u.left("忘记已保存凭据");
    u.pump(3, |ui| {
        ui.visible("删除已保存的凭据？") && ui.visible("确认删除已保存凭据")
    });
    assert!(u.visible("取消"));
    let cancel_pos = u.find("取消");
    let confirm_pos = u.find("确认删除已保存凭据");
    assert!(
        cancel_pos.x < confirm_pos.x,
        "secondary cancel must sit left of the dangerous confirm action"
    );
    assert!(
        (cancel_pos.y - confirm_pos.y).abs() < 0.5,
        "cancel and dangerous confirm must share the footer row"
    );
    assert!(
        !u.has("系统凭据库中的已保存凭据"),
        "credential dialog must have a single title"
    );
    assert!(u.has("p01-saved-delete-confirm"));
    assert!(
        u.has(&reference),
        "dialog must show the credential reference"
    );
    assert!(u.has("凭据引用："));
    assert!(u.has("不会显示、读取或写入密码"));
    assert!(
        !u.labels.iter().any(|(label, _)| label.contains(&secret)),
        "confirmation dialog must never display the saved password"
    );

    let binding = u
        .app
        .pending_credential_forget_binding()
        .expect("credential delete confirmation must carry a ConfirmBinding");
    assert_eq!(binding.action, "credentials.delete");
    assert!(
        binding.target.starts_with("credential.delete:") && binding.target.ends_with(&reference),
        "target must bind host id and credential reference: {}",
        binding.target
    );
    assert!(binding.generation.get() >= 1, "config revision generation");
    assert_ne!(binding.version, 0);
    assert_eq!(u.app.credential_forget_submission_state(&binding), None);
    assert!(u.app.active_confirmation_count() >= 1);

    // Cancel: no write, secret remains, token revoked.
    u.left("取消");
    u.pump(3, |ui| !ui.visible("删除已保存的凭据？"));
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert_eq!(u.app.credential_forget_submission_state(&binding), None);
    assert_eq!(
        load_secret(&reference)
            .unwrap()
            .as_deref()
            .map(String::as_str),
        Some(secret.as_str())
    );
    assert_eq!(
        Store::open(&u.run.db_path, Profile::Normal)
            .unwrap()
            .load_config()
            .unwrap()
            .ssh_hosts[0]
            .credential_ref
            .as_deref(),
        Some(reference.as_str())
    );

    // Esc: same no-write guarantee and token revoked.
    u.left("忘记已保存凭据");
    u.pump(3, |ui| ui.visible("确认删除已保存凭据"));
    assert!(u.app.pending_credential_forget_binding().is_some());
    u.key(egui::Key::Escape, Mods::default());
    u.pump(3, |ui| !ui.visible("删除已保存的凭据？"));
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert_eq!(
        load_secret(&reference)
            .unwrap()
            .as_deref()
            .map(String::as_str),
        Some(secret.as_str())
    );
    assert_eq!(
        Store::open(&u.run.db_path, Profile::Normal)
            .unwrap()
            .load_config()
            .unwrap()
            .ssh_hosts[0]
            .credential_ref
            .as_deref(),
        Some(reference.as_str())
    );

    // Standard window close (X): same no-write guarantee and token revoked.
    u.left("忘记已保存凭据");
    u.pump(3, |ui| ui.visible("确认删除已保存凭据"));
    assert!(u.app.pending_credential_forget_binding().is_some());
    u.click_window_close("tp_ssh_credential_forget_modal", "删除已保存的凭据？");
    u.pump(3, |ui| !ui.visible("删除已保存的凭据？"));
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert_eq!(
        load_secret(&reference)
            .unwrap()
            .as_deref()
            .map(String::as_str),
        Some(secret.as_str())
    );
    assert_eq!(
        Store::open(&u.run.db_path, Profile::Normal)
            .unwrap()
            .load_config()
            .unwrap()
            .ssh_hosts[0]
            .credential_ref
            .as_deref(),
        Some(reference.as_str())
    );

    // Confirm: same-frame double click sends one delete (gate), only real
    // CredentialResult::Deleted success clears the persisted reference.
    u.left("忘记已保存凭据");
    u.pump(3, |ui| ui.visible("确认删除已保存凭据"));
    let binding = u
        .app
        .pending_credential_forget_binding()
        .expect("reopened binding");
    u.rapid_double_left("确认删除已保存凭据");
    u.pump(10, |ui| {
        !ui.visible("删除已保存的凭据？")
            && Store::open(&ui.run.db_path, Profile::Normal)
                .ok()
                .and_then(|store| store.load_config().ok())
                .is_some_and(|cfg| cfg.ssh_hosts[0].credential_ref.is_none())
    });
    assert_eq!(
        u.app.credential_forget_submission_state(&binding),
        Some(OperationState::Succeeded)
    );
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert!(u.app.pending_credential_forget_binding().is_none());
    assert!(
        load_secret(&reference).unwrap().is_none(),
        "real credential must be gone after successful deletion"
    );
    assert!(u.has("已从系统凭据库删除保存的凭据") || u.has("已从系统凭据库删除保存的凭据。"));

    match previous {
        Some(value) => std::env::set_var("TERMPIER_DISABLE_KEYRING", value),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}
