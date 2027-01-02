//! GATE-UI-H5-PRE real SSH modal gate: real TestSshServer / real egui rendering
//! for the login, keyboard-interactive, host-key, credential, tag, import and
//! export modals in src/app/real_ssh.rs.

mod b02_support;

use b02_support::{ServerConfig, TestSshServer};
use eframe::App;
use egui::{vec2, Context, Event, Key, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use termpier::app::widgets::{recorded_rect, recorded_rects, ui_rects};
use termpier::app::TermPierApp;
use termpier::cli::{CliOptions, RunConfig};
use termpier::config::ConfigState;
use termpier::model::{EnvTag, SshHostDraft};
use termpier::ssh::SshEvent;
use termpier::store::{Profile, Store};

static UI_LOCK: Mutex<()> = Mutex::new(());

struct Ui {
    ctx: Context,
    app: TermPierApp,
    frame: eframe::Frame,
    w: f32,
    h: f32,
    t: f64,
    labels: Vec<(String, Pos2)>,
    _dir: TempDir,
    db_path: PathBuf,
    profile: Profile,
}

impl Ui {
    fn with_host(server: &TestSshServer, name: &str, credential: Option<&str>) -> (Self, String) {
        Self::with_route(server, name, credential, None)
    }

    fn with_route(
        server: &TestSshServer,
        name: &str,
        credential: Option<&str>,
        jump: Option<&TestSshServer>,
    ) -> (Self, String) {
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
            let id = host.id.clone();
            if let Some(jump) = jump {
                let gateway = config
                    .add_ssh_host(SshHostDraft {
                        name: "edge".into(),
                        address: "127.0.0.1".into(),
                        port: jump.port,
                        username: "dev".into(),
                        env: EnvTag::Test,
                        group_id: None,
                    })
                    .unwrap();
                config
                    .ssh_hosts
                    .iter_mut()
                    .find(|h| h.id == id)
                    .unwrap()
                    .proxy_jump = Some(format!("id:{}", gateway.id));
            }
            if let Some(credential) = credential {
                if let Some(saved) = config.ssh_hosts.iter_mut().find(|host| host.id == id) {
                    saved.credential_ref = Some(credential.to_string());
                }
            }
            store.save_config(&config).unwrap();
            id
        };
        let db_path = run.db_path.clone();
        let profile = run.profile;
        let ctx = Context::default();
        let app =
            TermPierApp::new(&eframe::CreationContext::_new_kittest(ctx.clone()), run).unwrap();
        let mut ui = Self {
            ctx,
            app,
            frame: eframe::Frame::_new_kittest(),
            w: 1440.0,
            h: 900.0,
            t: 1.0,
            labels: vec![],
            _dir: dir,
            db_path,
            profile,
        };
        ui.settle();
        (ui, host_id)
    }

    fn login(&mut self, host_id: &str, server: &TestSshServer) {
        let shells_before = server.snapshot().shell_requests;
        self.begin_auth(host_id);
        self.submit_password();
        self.pump(8, |ui| {
            ui.visible("首次连接：确认主机密钥") || server.snapshot().shell_requests > shells_before
        });
        if self.visible("首次连接：确认主机密钥") {
            self.click_text("接受并继续");
        }
        self.pump(10, |_| server.snapshot().shell_requests > shells_before);
        self.pump(8, |ui| ui.visible("终端 1"));
    }

    fn begin_auth(&mut self, host_id: &str) {
        self.click_rect(&format!("ssh.host.connect:{host_id}"));
        self.pump(8, |ui| ui.visible("SSH 登录"));
    }

    fn submit_password(&mut self) {
        self.pump(8, |ui| ui.visible("输入 SSH 口令"));
        self.click_text("输入 SSH 口令");
        self.text("test-secret");
        self.click_text("连接");
    }

    fn db(&self) -> Store {
        Store::open(&self.db_path, self.profile).unwrap()
    }

    fn set_store_credential(&mut self, host_id: &str, credential: &str) {
        let mut store = self.db();
        let mut config = store.load_config().unwrap();
        if let Some(host) = config.ssh_hosts.iter_mut().find(|host| host.id == host_id) {
            host.credential_ref = Some(credential.to_string());
        }
        store.save_config(&config).unwrap();
        self.app.sync_config_from_store().unwrap();
        self.settle();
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

    fn left(&mut self, pos: Pos2) {
        self.click(pos, Btn::Primary);
    }

    fn keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = ui_rects(&self.ctx).into_iter().map(|r| r.key).collect();
        keys.sort();
        keys.dedup();
        keys
    }

    fn rect(&self, key: &str) -> Rect {
        recorded_rect(&self.ctx, key).unwrap_or_else(|| {
            panic!(
                "missing recorded rect {key}; known keys: {:?}; labels tail: {:?}",
                self.keys(),
                self.labels.iter().rev().take(25).collect::<Vec<_>>()
            )
        })
    }

    fn rects(&self, key: &str) -> Vec<Rect> {
        recorded_rects(&self.ctx, key)
    }

    fn rect_for_text(&self, key: &str, text: &str) -> Rect {
        let pos = self.find(text);
        self.rects(key)
            .into_iter()
            .find(|rect| rect.contains(pos))
            .unwrap_or_else(|| {
                panic!(
                    "no recorded rect {key} contains text {text} at {pos:?}; rects={:?}",
                    self.rects(key)
                )
            })
    }

    fn click_rect(&mut self, key: &str) {
        let pos = self.rect(key).center();
        self.left(pos);
    }

    fn click_text(&mut self, text: &str) {
        let pos = self.find(text);
        self.left(pos);
    }

    fn find(&self, text: &str) -> Pos2 {
        self.labels
            .iter()
            .rev()
            .find(|(label, _)| label == text)
            .unwrap_or_else(|| {
                panic!(
                    "missing text {text}; labels tail: {:?}",
                    self.labels.iter().rev().take(30).collect::<Vec<_>>()
                )
            })
            .1
    }

    fn visible(&self, text: &str) -> bool {
        self.labels.iter().any(|(label, _)| label == text)
    }

    fn has(&self, text: &str) -> bool {
        self.labels.iter().any(|(label, _)| label.contains(text))
    }

    fn exact_count(&self, text: &str) -> usize {
        self.labels
            .iter()
            .filter(|(label, _)| label == text)
            .count()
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

    fn pump(&mut self, seconds: u64, mut predicate: impl FnMut(&Ui) -> bool) {
        let started = Instant::now();
        loop {
            self.tick(vec![]);
            if predicate(self) {
                return;
            }
            if started.elapsed() > Duration::from_secs(seconds) {
                panic!(
                    "UI did not reach expected state in {seconds}s; labels tail: {:?}",
                    self.labels.iter().rev().take(30).collect::<Vec<_>>()
                );
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }
}

fn assert_square(rect: Rect, side: f32, what: &str) {
    assert!(
        (rect.width() - side).abs() <= 0.51 && (rect.height() - side).abs() <= 0.51,
        "{what} must be {side}x{side}: {rect:?}"
    );
}

fn assert_footer_order(u: &Ui, cancel_label: &str, confirm_label: &str) {
    let cancel = u.rect(cancel_label);
    let confirm = u.rect(confirm_label);
    assert!(
        (cancel.height() - 32.0).abs() <= 0.51,
        "cancel box height {cancel:?}"
    );
    assert!(
        (confirm.height() - 32.0).abs() <= 0.51,
        "confirm height {confirm:?}"
    );
    assert!(
        cancel.right() < confirm.left(),
        "box cancel must sit left of primary/danger confirm: {cancel:?} {confirm:?}"
    );
    assert!(
        (cancel.center().y - confirm.center().y).abs() <= 0.75,
        "footer buttons must share one row"
    );
}

fn reach_hostkey(u: &mut Ui, host_id: &str) {
    u.begin_auth(host_id);
    u.submit_password();
    u.pump(8, |ui| ui.visible("首次连接：确认主机密钥"));
}

#[test]
fn proxy_jump_dialogs_present_the_correct_endpoint_before_each_authentication() {
    let target = TestSshServer::start(ServerConfig::default());
    let jump = TestSshServer::start_with_forward(
        ServerConfig {
            password: "jump-only".into(),
            ..Default::default()
        },
        Some(target.port),
    );
    let (mut u, id) = Ui::with_route(&target, "app", None, Some(&jump));
    u.begin_auth(&id);
    assert!(u.has("本机 → edge → app"));
    u.submit_password();
    u.pump(8, |ui| {
        ui.visible("首次连接：确认主机密钥") && ui.has("第 1/2 跳 · 跳板机 edge")
    });
    assert!(u.visible(&format!("127.0.0.1:{}", jump.port)));
    assert_eq!(jump.snapshot().auth_attempts, 0);
    let first = u.app.pending_host_key_binding().unwrap();
    u.click_text("接受并继续");
    u.pump(8, |ui| ui.visible("跳板机认证"));
    assert!(u.has("第 1/2 跳 · 跳板机 edge"));
    assert_eq!(target.state.lock().unwrap().connections_started, 0);
    u.text("jump-only");
    u.click_text("连接");
    u.pump(8, |ui| {
        ui.visible("首次连接：确认主机密钥") && ui.has("第 2/2 跳 · 目标服务器 app")
    });
    assert!(u.visible(&format!("127.0.0.1:{}", target.port)));
    assert_ne!(u.app.pending_host_key_binding().unwrap(), first);
    assert_eq!(target.snapshot().auth_attempts, 0);
    u.click_text("接受并继续");
    u.pump(10, |ui| {
        ui.visible("终端 1") && target.snapshot().shell_requests == 1
    });
    assert_eq!(jump.snapshot().shell_requests, 0);
    assert_eq!(u.app.active_confirmation_count(), 0);
}

#[test]
fn auth_modal_h5_title_x_cancel_and_keyboard_interactive_reachable() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");
    let server = TestSshServer::start(ServerConfig {
        keyboard_interactive: true,
        ki_code1: "otp-round-one".into(),
        ki_code2: "otp-round-two".into(),
        ..Default::default()
    });
    let (mut u, host_id) = Ui::with_host(&server, "gate-auth", None);

    u.begin_auth(&host_id);
    assert_eq!(u.exact_count("SSH 登录"), 1, "single H5 auth title");
    let close = u.rect("关闭");
    assert_square(close, 32.0, "auth header X");
    assert!((u.find("SSH 登录").y - close.center().y).abs() <= 0.75);
    let cancel = u.rect("取消");
    let connect = u.rect_for_text("连接", "连接");
    assert!((cancel.height() - 32.0).abs() <= 0.51);
    assert!((connect.height() - 32.0).abs() <= 0.51);
    assert!(cancel.right() < connect.left());
    assert!((cancel.center().y - connect.center().y).abs() <= 0.75);
    assert!(u.visible("连接"));
    assert!(u.visible("取消"));
    assert!(!u.has("认证方式（非敏感偏好，可随本次登录更改）"));
    assert!(!u.has("仅本次默认；凭据不写配置/日志/历史。"));

    // X is the shared cancel path (abandons pending credential load, closes modal).
    u.click_rect("关闭");
    u.pump(8, |ui| !ui.visible("SSH 登录"));
    assert!(u.app.active_real_host_id().is_none());
    assert!(recorded_rect(&u.ctx, "关闭").is_none());

    // The box 取消 in the shared footer cancels too.
    u.begin_auth(&host_id);
    u.click_text("取消");
    u.pump(8, |ui| !ui.visible("SSH 登录"));
    assert!(u.app.active_real_host_id().is_none());

    // Select the real keyboard-interactive method and submit: the multi-round
    // prompt remains reachable after the H5 skeleton change.
    u.begin_auth(&host_id);
    u.click_text("键盘交互（多轮）");
    u.click_text("连接");
    u.pump(8, |ui| {
        ui.visible("首次连接：确认主机密钥") || ui.visible("键盘交互认证")
    });
    if u.visible("首次连接：确认主机密钥") {
        u.click_text("接受并继续");
    }
    u.pump(10, |ui| ui.visible("键盘交互认证"));
    assert!(
        server.snapshot().keyboard_rounds_served > 0,
        "real keyboard-interactive round should be served"
    );
    assert_eq!(u.exact_count("键盘交互认证"), 1, "single KI title");
    let close = u.rect("关闭");
    assert_square(close, 32.0, "KI header X");
    let cancel = u.rect("取消登录");
    let send = u.rect("发送本轮回复");
    assert_footer_order(&u, "取消登录", "发送本轮回复");
    assert!((cancel.height() - 32.0).abs() <= 0.51);
    assert!((send.height() - 32.0).abs() <= 0.51);
    assert!(!u.has("本轮回复只保存在内存并立即清零"));
    assert!(u.visible("动态验证码: "));

    u.click_rect("关闭");
    u.pump(8, |ui| !ui.visible("键盘交互认证"));
    assert!(u.has("已取消键盘交互认证。"));
    assert_eq!(server.snapshot().keyboard_successes, 0);

    match previous {
        Some(v) => std::env::set_var("TERMPIER_DISABLE_KEYRING", v),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

#[test]
fn hostkey_modal_h5_title_x_reject_button_and_accept_real_flow() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");

    // Attempt 1: X means reject; token cleared, no trust record, no shell.
    let server = TestSshServer::start(ServerConfig::default());
    let (mut u, host_id) = Ui::with_host(&server, "gate-hostkey-x", None);
    reach_hostkey(&mut u, &host_id);
    assert_eq!(u.exact_count("首次连接：确认主机密钥"), 1);
    let close = u.rect("关闭");
    assert_square(close, 32.0, "hostkey header X");
    assert_footer_order(&u, "拒绝并取消连接", "接受并继续");
    let binding = u
        .app
        .pending_host_key_binding()
        .expect("host-key binding while modal is open");
    assert!(u.app.active_confirmation_count() >= 1);
    u.click_rect("关闭");
    u.pump(8, |ui| !ui.visible("首次连接：确认主机密钥"));
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert!(u.app.pending_host_key_binding().is_none());
    assert_eq!(u.app.host_key_submission_state(&binding), None);
    assert_eq!(server.snapshot().shell_requests, 0);
    assert!(u
        .db()
        .known_host_keys("127.0.0.1", server.port)
        .unwrap()
        .is_empty());

    // Attempt 2: the explicit reject button remains and follows the same path.
    let server = TestSshServer::start(ServerConfig::default());
    let (mut u, host_id) = Ui::with_host(&server, "gate-hostkey-reject", None);
    reach_hostkey(&mut u, &host_id);
    u.click_text("拒绝并取消连接");
    u.pump(8, |ui| !ui.visible("首次连接：确认主机密钥"));
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert!(u.app.pending_host_key_binding().is_none());
    assert_eq!(server.snapshot().shell_requests, 0);
    assert!(u
        .db()
        .known_host_keys("127.0.0.1", server.port)
        .unwrap()
        .is_empty());

    // Attempt 3: accept and continue really logs in and opens the real terminal.
    let server = TestSshServer::start(ServerConfig::default());
    let (mut u, host_id) = Ui::with_host(&server, "gate-hostkey-accept", None);
    reach_hostkey(&mut u, &host_id);
    u.click_text("接受并继续");
    u.pump(10, |ui| {
        ui.visible("终端 1") && !ui.visible("首次连接：确认主机密钥")
    });
    assert!(u.visible("终端 1"));
    assert!(server.snapshot().shell_requests > 0);
    assert!(server.snapshot().auth_successes > 0);
    assert!(u.app.active_real_host_id().is_some());

    match previous {
        Some(v) => std::env::set_var("TERMPIER_DISABLE_KEYRING", v),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

#[test]
fn old_credential_dialog_h5_title_x_esc_cancel_and_token_focus_semantics() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");
    let server = TestSshServer::start(ServerConfig::default());
    let (mut u, host_id) = Ui::with_host(&server, "gate-oldcred", None);
    u.login(&host_id, &server);
    let generation = u
        .app
        .background_sftp_generation(&host_id)
        .expect("real generation after login");
    let old_ref = format!("keyring:termpier:normal:{host_id}:public_key");
    let new_ref = format!("keyring:termpier:normal:{host_id}:password");

    let open_old = |u: &mut Ui| {
        u.set_store_credential(&host_id, &old_ref);
        let ctx = u.ctx.clone();
        u.app.apply_ssh_event(
            &ctx,
            SshEvent::CredentialSaved {
                host_id: host_id.clone(),
                generation,
                credential_ref: new_ref.clone(),
            },
        );
        u.pump(6, |ui| ui.visible("旧凭据仍保存在系统凭据库"));
    };

    open_old(&mut u);
    assert_eq!(u.exact_count("旧凭据仍保存在系统凭据库"), 1);
    assert!(!u.has("旧凭据独立删除确认"));
    assert!(!u.has("保存新凭据不等于同意删除旧凭据"));
    let close = u.rect("关闭");
    assert_square(close, 32.0, "old credential header X");
    assert_footer_order(&u, "取消", "确认删除旧凭据");
    let binding = u
        .app
        .pending_old_credential_binding()
        .expect("old credential binding");
    assert_eq!(u.app.active_confirmation_count(), 1);

    // X: same cancel path as Esc: token revoked, no delete, focus restored.
    u.click_rect("关闭");
    u.pump(6, |ui| !ui.visible("旧凭据仍保存在系统凭据库"));
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert!(u.app.pending_old_credential_binding().is_none());
    assert!(u.app.old_credential_submission_state(&binding).is_none());
    assert_eq!(
        u.db().load_config().unwrap().ssh_hosts[0]
            .credential_ref
            .as_deref(),
        Some(new_ref.as_str())
    );
    u.pump(4, |ui| ui.app.terminal_input_has_focus());
    assert!(u.app.terminal_input_has_focus());

    // Esc remains the standard cancel path.
    open_old(&mut u);
    assert_eq!(u.app.active_confirmation_count(), 1);
    u.key(Key::Escape, Mods::default());
    u.pump(6, |ui| !ui.visible("旧凭据仍保存在系统凭据库"));
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert!(u.app.pending_old_credential_binding().is_none());
    u.pump(4, |ui| ui.app.terminal_input_has_focus());
    assert!(u.app.terminal_input_has_focus());

    // Box 取消 is the same cancel path again.
    open_old(&mut u);
    u.click_rect("取消");
    u.pump(6, |ui| !ui.visible("旧凭据仍保存在系统凭据库"));
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert!(u.app.pending_old_credential_binding().is_none());
    u.pump(4, |ui| ui.app.terminal_input_has_focus());
    assert!(u.app.terminal_input_has_focus());

    match previous {
        Some(v) => std::env::set_var("TERMPIER_DISABLE_KEYRING", v),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

#[test]
fn saved_credential_forget_dialog_h5_title_x_esc_cancel_and_token_semantics() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let server = TestSshServer::start(ServerConfig::default());
    let credential = "keyring:termpier:normal:gate-saved:password".to_string();
    let (mut u, host_id) = Ui::with_host(&server, "gate-forget", Some(&credential));

    let open_forget = |u: &mut Ui| {
        u.click_rect(&format!("ssh.host.more:{host_id}"));
        u.pump(4, |ui| ui.visible("忘记已保存凭据"));
        u.click_text("忘记已保存凭据");
        u.pump(6, |ui| ui.visible("删除已保存的凭据？"));
    };

    open_forget(&mut u);
    assert_eq!(u.exact_count("删除已保存的凭据？"), 1);
    assert!(!u.has("系统凭据库中的已保存凭据"));
    let close = u.rect("关闭");
    assert_square(close, 32.0, "forget credential header X");
    assert_footer_order(&u, "取消", "确认删除已保存凭据");
    let binding = u
        .app
        .pending_credential_forget_binding()
        .expect("forget credential binding");
    assert_eq!(u.app.active_confirmation_count(), 1);

    u.click_rect("关闭");
    u.pump(6, |ui| !ui.visible("删除已保存的凭据？"));
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert!(u.app.pending_credential_forget_binding().is_none());
    assert!(u.app.credential_forget_submission_state(&binding).is_none());
    assert_eq!(
        u.db().load_config().unwrap().ssh_hosts[0]
            .credential_ref
            .as_deref(),
        Some(credential.as_str())
    );

    // Esc cancels the same token.
    open_forget(&mut u);
    assert_eq!(u.app.active_confirmation_count(), 1);
    u.key(Key::Escape, Mods::default());
    u.pump(6, |ui| !ui.visible("删除已保存的凭据？"));
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert!(u.app.pending_credential_forget_binding().is_none());

    // Box 取消 cancels too.
    open_forget(&mut u);
    u.click_rect("取消");
    u.pump(6, |ui| !ui.visible("删除已保存的凭据？"));
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert!(u.app.pending_credential_forget_binding().is_none());
    assert_eq!(
        u.db().load_config().unwrap().ssh_hosts[0]
            .credential_ref
            .as_deref(),
        Some(credential.as_str())
    );
}

#[test]
fn tag_import_export_dialogs_render_h5_title_x_shared_footer_and_real_actions() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let server = TestSshServer::start(ServerConfig::default());
    let (mut u, host_id) = Ui::with_host(&server, "gate-io", None);

    // Import: single title, X, shared Cancel/confirm footer, real parse/import.
    u.click_rect("导入 OpenSSH");
    u.pump(6, |ui| ui.visible("导入 SSH 配置（先预览，再确认）"));
    assert_eq!(u.exact_count("导入 SSH 配置（先预览，再确认）"), 1);
    let close = u.rect("关闭");
    assert_square(close, 32.0, "import header X");
    assert_footer_order(&u, "取消", "解析预览");
    assert!(u.visible("把 ssh_config 文本粘贴到这里（不会自动读文件或执行命令）"));
    assert!(!u.visible("关闭"));
    assert!(!u.has("只识别明确的 Host / HostName / Port / User / IdentityFile"));
    u.click_text("把 ssh_config 文本粘贴到这里（不会自动读文件或执行命令）");
    u.text("Host gate-imported\n  HostName 192.0.2.50\n  User dev\n  Port 2222\n");
    u.click_rect("解析预览");
    u.pump(6, |ui| ui.has("解析结果：将导入 1 项，跳过 0 项"));
    assert!(u.visible("确认导入 1 项"));
    assert!(u.visible("解析预览"));
    u.click_rect("确认导入 1 项");
    u.pump(8, |ui| !ui.visible("导入 SSH 配置（先预览，再确认）"));
    assert!(u
        .db()
        .load_config()
        .unwrap()
        .ssh_hosts
        .iter()
        .any(|host| host.name == "gate-imported"));

    // Export: single title, X, shared footer, ack checkbox retained.
    u.click_rect("导出");
    u.pump(6, |ui| ui.visible("导出安全配置"));
    assert_eq!(u.exact_count("导出安全配置"), 1);
    let close = u.rect("关闭");
    assert_square(close, 32.0, "export header X");
    assert_footer_order(&u, "取消", "确认导出到文件");
    assert!(u.visible("我已了解地址等元数据也可能敏感，确认导出到该文件"));
    assert!(!u.has("格式：termpier-safe-export JSON（version 1）"));
    u.click_rect("关闭");
    u.pump(6, |ui| !ui.visible("导出安全配置"));

    // Tag editor: single title, X, shared Cancel/Save footer, input retained.
    u.click_rect(&format!("ssh.host.more:{host_id}"));
    u.pump(4, |ui| ui.visible("编辑标签…"));
    u.click_text("编辑标签…");
    u.pump(4, |ui| ui.visible("编辑标签"));
    assert_eq!(u.exact_count("编辑标签"), 1);
    let close = u.rect("关闭");
    assert_square(close, 32.0, "tag header X");
    assert_footer_order(&u, "取消", "保存标签");
    assert!(u.visible("例如：生产, 华东"));
    assert!(!u.has("标签仅作为本地非敏感元数据，用逗号分隔；用于搜索/标签筛选。"));
    u.click_rect("关闭");
    u.pump(4, |ui| !ui.visible("编辑标签"));
}
