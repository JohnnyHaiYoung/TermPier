//! Third-round T18: switching auth method + saving a new credential must not
//! auto-delete the old reference; independent confirmation, gate and focus.

mod b02_support;

use b02_support::{ServerConfig, TestSshServer};
use eframe::App;
use egui::{vec2, Context, Event, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use rand_core::OsRng;
use russh::keys::ssh_key::LineEnding;
use russh::keys::{Algorithm, PrivateKey};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use termpier::app::widgets::recorded_rect;
use termpier::app::TermPierApp;
use termpier::cli::{CliOptions, RunConfig};
use termpier::config::ConfigState;
use termpier::credentials::load_secret;
use termpier::m1::errors::OperationState;
use termpier::m1::task_ownership::BackgroundOperationKind;
use termpier::model::{EnvTag, GroupKind, SshHostDraft};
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
    fn with_hosts(server: &TestSshServer, names: &[String]) -> (Self, Vec<String>) {
        let dir = tempfile::tempdir().unwrap();
        let run = RunConfig::from_options(&CliOptions {
            demo: false,
            data_dir: Some(dir.path().into()),
            ..Default::default()
        });
        let host_ids = {
            let mut store = Store::open(&run.db_path, Profile::Normal).unwrap();
            let mut config = ConfigState::default();
            let mut ids = Vec::new();
            for name in names {
                let host = config
                    .add_ssh_host(SshHostDraft {
                        name: name.clone(),
                        address: "127.0.0.1".into(),
                        port: server.port,
                        username: "dev".into(),
                        env: EnvTag::Test,
                        group_id: None,
                    })
                    .unwrap();
                ids.push(host.id);
            }
            store.save_config(&config).unwrap();
            ids
        };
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
        (s, host_ids)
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

struct Switched {
    u: Ui,
    server: TestSshServer,
    old_ref: String,
    new_ref: String,
    old_secret: String,
    new_secret: String,
    _key_dir: TempDir,
}

fn setup_switched(host_name: &str) -> Switched {
    let tag = format!(
        "{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let old_secret = format!("T18-OLD-KEY-PASSPHRASE-{tag}");
    let new_secret = format!("T18-NEW-PASSWORD-{tag}");
    let server = TestSshServer::start(ServerConfig {
        password: new_secret.clone(),
        ..Default::default()
    });
    let key_dir = tempfile::tempdir().unwrap();
    let key = PrivateKey::random(&mut OsRng, Algorithm::Ed25519).unwrap();
    let encrypted = key.encrypt(&mut OsRng, &old_secret).unwrap();
    let key_path = key_dir.path().join("id_ed25519_enc");
    std::fs::write(
        &key_path,
        encrypted.to_openssh(LineEnding::LF).unwrap().as_bytes(),
    )
    .unwrap();

    let other_name = format!("{host_name}-other");
    let (mut u, host_ids) = Ui::with_hosts(&server, &[host_name.to_string(), other_name]);
    let host_id = host_ids[0].clone();
    // New H5 server-overview rows: connect is the row's recorded connect button.
    u.click_recorded(&format!("ssh.host.connect:{host_id}"));
    u.pump(8, |ui| ui.has("SSH 登录"));
    u.left("公钥文件");
    u.pump(4, |ui| ui.visible("输入私钥口令（可留空）"));
    u.left("例如 ~/.ssh/id_ed25519");
    u.text(&key_path.display().to_string());
    u.left("输入私钥口令（可留空）");
    u.text(&old_secret);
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
            .is_some_and(|r| r.ends_with(":public_key"))
    });
    let first_ref = Store::open(&u.run.db_path, Profile::Normal)
        .unwrap()
        .load_config()
        .unwrap()
        .ssh_hosts[0]
        .credential_ref
        .clone()
        .expect("old public_key ref");
    assert_eq!(
        load_secret(&first_ref)
            .unwrap()
            .as_deref()
            .map(String::as_str),
        Some(old_secret.as_str())
    );

    // Reopen the host row, switch the saved method preference to password, then
    // connect through the real auth modal. The old public_key reference no
    // longer matches the password-scoped expected reference, so no auto-load.
    u.app.shutdown_real_background_work();
    u.settle();
    u.pump(4, |ui| {
        recorded_rect(&ui.ctx, &format!("ssh.host.edit:{host_id}")).is_some()
    });
    // H5 server row: the old visible 编辑配置 text is now the recorded edit icon.
    u.click_recorded(&format!("ssh.host.edit:{host_id}"));
    u.pump(4, |ui| ui.visible("编辑 SSH 主机"));
    u.left("密码");
    u.left("保存修改");
    u.pump(4, |ui| !ui.visible("编辑 SSH 主机"));
    u.pump(4, |ui| {
        recorded_rect(&ui.ctx, &format!("ssh.host.connect:{host_id}")).is_some()
    });
    u.click_recorded(&format!("ssh.host.connect:{host_id}"));
    u.pump(8, |ui| ui.has("SSH 登录") && ui.visible("输入 SSH 口令"));
    u.left("输入 SSH 口令");
    u.text(&new_secret);
    u.left("认证成功后保存到系统凭据库（默认仅本次使用）");
    u.left("连接");
    u.pump(8, |_| server.snapshot().shell_requests > 1);
    u.pump(6, |ui| ui.has("终端 1") || ui.has("终端 2"));
    u.pump(8, |ui| {
        Store::open(&ui.run.db_path, Profile::Normal)
            .ok()
            .and_then(|store| store.load_config().ok())
            .and_then(|cfg| cfg.ssh_hosts.first().and_then(|h| h.credential_ref.clone()))
            .is_some_and(|r| r.ends_with(":password") && r != first_ref)
    });
    u.pump(8, |ui| ui.visible("旧凭据仍保存在系统凭据库"));
    let new_ref = Store::open(&u.run.db_path, Profile::Normal)
        .unwrap()
        .load_config()
        .unwrap()
        .ssh_hosts[0]
        .credential_ref
        .clone()
        .expect("new password ref");
    assert_ne!(first_ref, new_ref);
    assert_eq!(
        load_secret(&new_ref)
            .unwrap()
            .as_deref()
            .map(String::as_str),
        Some(new_secret.as_str())
    );
    Switched {
        u,
        server,
        old_ref: first_ref,
        new_ref,
        old_secret,
        new_secret,
        _key_dir: key_dir,
    }
}

fn credential_delete_ledger_count(u: &Ui) -> usize {
    u.app
        .background_operation_ledger()
        .iter()
        .filter(|op| op.kind == BackgroundOperationKind::CredentialDelete)
        .count()
}

#[test]
fn switching_method_shows_independent_modal_cancel_keeps_both_and_restores_terminal_focus() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");
    let mut s = setup_switched("t18-cancel");
    let u = &mut s.u;
    assert!(u.has("t18-cancel"));
    assert!(u.has(&s.old_ref));
    assert!(u.has(&s.new_ref));
    assert!(!u
        .labels
        .iter()
        .any(|(l, _)| l.contains(&s.old_secret) || l.contains(&s.new_secret)));
    let binding = u
        .app
        .pending_old_credential_binding()
        .expect("old credential binding");
    assert_eq!(binding.action, "credentials.delete_old");
    assert!(binding.target.ends_with(&s.old_ref));
    assert_ne!(binding.version, 0);
    assert!(binding.generation.get() >= 1);
    assert_eq!(u.app.old_credential_submission_state(&binding), None);
    assert!(u.app.active_confirmation_count() >= 1);
    assert!(u.visible("旧凭据仍保存在系统凭据库"));
    assert!(u.visible("取消"));
    assert!(u.visible("确认删除旧凭据"));
    let cancel_pos = u.find("取消");
    let confirm_pos = u.find("确认删除旧凭据");
    assert!(
        cancel_pos.x < confirm_pos.x,
        "secondary cancel must sit left of the dangerous confirm action"
    );
    assert!(
        (cancel_pos.y - confirm_pos.y).abs() < 0.5,
        "cancel and dangerous confirm must share the footer row"
    );
    assert!(!u.has("旧凭据独立删除确认"));
    assert!(!u.has("保留旧凭据"));
    assert!(!u.visible("关闭"));
    u.left("取消");
    u.pump(4, |ui| !ui.has("旧凭据仍保存在系统凭据库"));
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert_eq!(u.app.old_credential_submission_state(&binding), None);
    assert_eq!(credential_delete_ledger_count(u), 0);
    assert_eq!(
        load_secret(&s.old_ref)
            .unwrap()
            .as_deref()
            .map(String::as_str),
        Some(s.old_secret.as_str())
    );
    assert_eq!(
        load_secret(&s.new_ref)
            .unwrap()
            .as_deref()
            .map(String::as_str),
        Some(s.new_secret.as_str())
    );
    u.pump(4, |ui| ui.app.terminal_input_has_focus());
    assert!(
        u.app.terminal_input_has_focus(),
        "focus should return to terminal input"
    );
    match previous {
        Some(v) => std::env::set_var("TERMPIER_DISABLE_KEYRING", v),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

#[test]
fn escaping_old_credential_confirmation_keeps_both_credentials_and_restores_focus() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");
    let mut s = setup_switched("t18-escape");
    let u = &mut s.u;
    let binding = u.app.pending_old_credential_binding().expect("binding");
    u.key(egui::Key::Escape, Mods::default());
    u.pump(4, |ui| !ui.has("旧凭据仍保存在系统凭据库"));
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert_eq!(u.app.old_credential_submission_state(&binding), None);
    assert_eq!(credential_delete_ledger_count(u), 0);
    assert_eq!(
        load_secret(&s.old_ref)
            .unwrap()
            .as_deref()
            .map(String::as_str),
        Some(s.old_secret.as_str())
    );
    assert_eq!(
        load_secret(&s.new_ref)
            .unwrap()
            .as_deref()
            .map(String::as_str),
        Some(s.new_secret.as_str())
    );
    u.pump(4, |ui| ui.app.terminal_input_has_focus());
    assert!(u.app.terminal_input_has_focus());
}

#[test]
fn old_credential_delete_double_click_deletes_only_old_once_settles_and_keeps_new() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");
    let mut s = setup_switched("t18-confirm");
    let u = &mut s.u;
    let binding = u.app.pending_old_credential_binding().expect("binding");
    u.rapid_double_left("确认删除旧凭据");
    u.pump(10, |ui| {
        load_secret(&s.old_ref).ok().flatten().is_none() && !ui.has("旧凭据仍保存在系统凭据库")
    });
    u.settle();
    assert_eq!(load_secret(&s.old_ref).unwrap(), None);
    assert_eq!(
        load_secret(&s.new_ref)
            .unwrap()
            .as_deref()
            .map(String::as_str),
        Some(s.new_secret.as_str())
    );
    assert_eq!(
        credential_delete_ledger_count(u),
        1,
        "exactly one CredentialDelete ledger record"
    );
    assert_eq!(
        u.app.old_credential_submission_state(&binding),
        Some(OperationState::Succeeded)
    );
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert!(u.app.pending_old_credential_binding().is_none());
    assert!(u.app.pending_credential_forget_binding().is_none());
    let cfg = Store::open(&u.run.db_path, Profile::Normal)
        .unwrap()
        .load_config()
        .unwrap();
    assert_eq!(
        cfg.ssh_hosts[0].credential_ref.as_deref(),
        Some(s.new_ref.as_str())
    );
    u.pump(4, |ui| ui.app.terminal_input_has_focus());
    assert!(u.app.terminal_input_has_focus());
}

#[test]
fn config_revision_change_invalidates_old_credential_confirmation_without_delete() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");
    let mut s = setup_switched("t18-stale");
    let u = &mut s.u;
    let binding = u.app.pending_old_credential_binding().expect("binding");
    let in_memory_revision = u.app.config_revision();
    {
        let mut peer = Store::open(&u.run.db_path, Profile::Normal).unwrap();
        let mut cfg = peer.load_config().unwrap();
        cfg.add_group(GroupKind::Ssh, "t18-peer-revision-change", None)
            .unwrap();
        peer.save_config(&cfg).unwrap();
    }
    // Deliberately do NOT call sync_config_from_store: the confirmation must
    // re-read the latest persisted revision at confirm time and fail closed.
    assert_eq!(u.app.config_revision(), in_memory_revision);
    u.left("确认删除旧凭据");
    u.pump(4, |ui| {
        ui.has("旧凭据删除确认已失效") || ui.has("旧凭据引用或当前配置已变化")
    });
    assert_eq!(u.app.old_credential_submission_state(&binding), None);
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert_eq!(credential_delete_ledger_count(u), 0);
    assert_eq!(
        load_secret(&s.old_ref)
            .unwrap()
            .as_deref()
            .map(String::as_str),
        Some(s.old_secret.as_str())
    );
    assert_eq!(
        load_secret(&s.new_ref)
            .unwrap()
            .as_deref()
            .map(String::as_str),
        Some(s.new_secret.as_str())
    );
    u.left("取消");
    u.pump(4, |ui| !ui.has("旧凭据仍保存在系统凭据库"));
    u.pump(4, |ui| ui.app.terminal_input_has_focus());
    assert!(u.app.terminal_input_has_focus());
}

#[test]
fn closing_old_credential_confirmation_keeps_both_clears_token_and_restores_focus() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");
    let mut s = setup_switched("t18-close");
    let u = &mut s.u;
    let binding = u.app.pending_old_credential_binding().expect("binding");
    assert!(u.app.active_confirmation_count() >= 1);
    // The dialog no longer has a body Close button; the standard window
    // title-bar close (X) must take the same cancel path and restore focus.
    u.click_recorded("关闭");
    u.pump(4, |ui| !ui.has("旧凭据仍保存在系统凭据库"));
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert_eq!(u.app.old_credential_submission_state(&binding), None);
    assert_eq!(credential_delete_ledger_count(u), 0);
    assert_eq!(
        load_secret(&s.old_ref)
            .unwrap()
            .as_deref()
            .map(String::as_str),
        Some(s.old_secret.as_str())
    );
    assert_eq!(
        load_secret(&s.new_ref)
            .unwrap()
            .as_deref()
            .map(String::as_str),
        Some(s.new_secret.as_str())
    );
    u.pump(4, |ui| ui.app.terminal_input_has_focus());
    assert!(
        u.app.terminal_input_has_focus(),
        "close must restore terminal input focus"
    );
}

#[test]
fn attempted_host_switch_while_old_credential_modal_open_is_blocked_and_target_unchanged() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");
    let mut s = setup_switched("t18-switch-block");
    let u = &mut s.u;
    let binding = u.app.pending_old_credential_binding().expect("binding");
    let active_before = u
        .app
        .active_real_host_id()
        .expect("active host")
        .to_string();
    // H5 top bar: the switcher is the recorded hostSwitcher control (status dot +
    // user@hostName + vector chevron), not the old text label containing ▾.
    let switch_rect = recorded_rect(&u.ctx, "hostSwitcher")
        .expect("hostSwitcher record should be visible in the top bar");
    // The real top-bar host switcher must be disabled behind the modal, just
    // like the central area; clicking it cannot redirect the confirmation to
    // the second configured host.
    u.click(switch_rect.center(), Btn::Primary);
    u.settle();
    assert_eq!(u.app.active_real_host_id(), Some(active_before.as_str()));
    assert!(
        u.has("旧凭据仍保存在系统凭据库"),
        "modal must remain for the original host"
    );
    assert_eq!(u.app.active_confirmation_count(), 1);
    assert_eq!(u.app.old_credential_submission_state(&binding), None);
    assert_eq!(credential_delete_ledger_count(u), 0);
    assert_eq!(
        load_secret(&s.old_ref)
            .unwrap()
            .as_deref()
            .map(String::as_str),
        Some(s.old_secret.as_str())
    );
    assert_eq!(
        load_secret(&s.new_ref)
            .unwrap()
            .as_deref()
            .map(String::as_str),
        Some(s.new_secret.as_str())
    );

    // Closing via the standard title-bar X only cancels; target stays the
    // original host and focus returns to its terminal input.
    u.click_recorded("关闭");
    u.pump(4, |ui| !ui.has("旧凭据仍保存在系统凭据库"));
    assert_eq!(u.app.active_real_host_id(), Some(active_before.as_str()));
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert_eq!(credential_delete_ledger_count(u), 0);
    assert_eq!(
        load_secret(&s.old_ref)
            .unwrap()
            .as_deref()
            .map(String::as_str),
        Some(s.old_secret.as_str())
    );
    // Directly after closing (without clicking the terminal first) the real
    // terminal input must regain keyboard focus and actually deliver input.
    u.pump(4, |ui| ui.app.terminal_input_has_focus());
    assert!(
        u.app.terminal_input_has_focus(),
        "closing after a blocked background click must restore real terminal focus"
    );
    u.text("T18-FOCUS-INPUT");
    u.key(egui::Key::Enter, Mods::default());
    u.pump(6, |_| {
        s.server
            .snapshot()
            .raw_inputs
            .values()
            .any(|bytes| String::from_utf8_lossy(bytes).contains("T18-FOCUS-INPUT"))
    });
    assert!(
        s.server
            .snapshot()
            .raw_inputs
            .values()
            .any(|bytes| String::from_utf8_lossy(bytes).contains("T18-FOCUS-INPUT")),
        "restored terminal input must deliver keys to the SSH worker"
    );
}
