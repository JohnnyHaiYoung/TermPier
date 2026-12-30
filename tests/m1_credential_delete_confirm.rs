//! M1-T18 saved-credential deletion confirmation UI coverage.
//! Real TestSshServer + opt-in saved credential + actual forget button/modal.

mod b02_support;

use b02_support::{ServerConfig, TestSshServer};
use eframe::App;
use egui::{vec2, Context, Event, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use termpier::app::widgets::recorded_rect;
use termpier::app::TermPierApp;
use termpier::cli::{CliOptions, RunConfig};
use termpier::config::ConfigState;
use termpier::credentials::load_secret;
use termpier::m1::errors::OperationState;
use termpier::model::{EnvTag, SshHostDraft};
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
        let app = TermPierApp::new(
            &eframe::CreationContext::_new_kittest(ctx.clone()),
            run.clone(),
        )
        .unwrap();
        let mut ui = Self {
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

    fn click_recorded(&mut self, key: &str) {
        let rect = recorded_rect(&self.ctx, key).unwrap_or_else(|| {
            panic!(
                "missing recorded rect {key}; visible tail: {:?}",
                self.labels.iter().rev().take(25).collect::<Vec<_>>()
            )
        });
        self.click(rect.center(), Btn::Primary);
    }

    fn click_rect(&mut self, key: &str) {
        self.click_recorded(key);
    }

    fn click_dialog_close(&mut self) {
        // New H5 dialog title-bar X: the title bar records this key; only one
        // modal is open at this point, so 关闭 is unique.
        self.click_recorded("关闭");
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

fn open_forget_dialog(u: &mut Ui, host_id: &str) {
    // New H5 host row: 忘记已保存凭据 lives in the row's More menu, not as a
    // directly visible button. Open that real menu before choosing the action.
    u.click_recorded(&format!("ssh.host.more:{host_id}"));
    u.pump(4, |ui| ui.visible("忘记已保存凭据"));
    u.left("忘记已保存凭据");
    u.pump(3, |ui| ui.visible("确认删除已保存凭据"));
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
    let (mut u, host_id) = Ui::with_host(&server, "p01-saved-delete-confirm");
    u.click_rect(&format!("ssh.host.connect:{host_id}"));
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

    // Close the workspace so the host row (and its More actions menu) is shown
    // again; the saved credential itself must remain untouched.
    u.app.shutdown_real_background_work();
    u.settle();
    u.pump(8, |ui| {
        recorded_rect(&ui.ctx, &format!("ssh.host.more:{host_id}")).is_some()
    });

    // Choosing the real host-row More -> 忘记已保存凭据 opens the confirmation
    // showing the target host and non-secret reference, not the secret value.
    open_forget_dialog(&mut u, &host_id);
    assert!(u.visible("删除已保存的凭据？") && u.visible("确认删除已保存凭据"));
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
    open_forget_dialog(&mut u, &host_id);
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
    open_forget_dialog(&mut u, &host_id);
    assert!(u.app.pending_credential_forget_binding().is_some());
    u.click_dialog_close();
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
    open_forget_dialog(&mut u, &host_id);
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
