mod b02_support;

use b02_support::{ServerConfig, TestSshServer};
use eframe::App;
use egui::{vec2, Context, Event, Key, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use termpier::app::{widgets, TermPierApp};
use termpier::cli::{CliOptions, RunConfig};
use termpier::credentials::{delete_secret, load_secret};
use termpier::host_tools::export_safe_config;
use termpier::store::{Profile, Store};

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
    fn rect(&self, key: &str) -> Rect {
        widgets::recorded_rect(&self.ctx, key).unwrap_or_else(|| {
            panic!(
                "missing recorded rect {key}; visible tail: {:?}",
                self.labels.iter().rev().take(20).collect::<Vec<_>>()
            )
        })
    }
    fn click_key(&mut self, key: &str) {
        let pos = self.rect(key).center();
        self.click(pos, Btn::Primary);
    }
    fn click_first_host_connect(&mut self) {
        let (_, rows, _) = self
            .app
            .ssh_overview_geometry()
            .expect("H5 server overview geometry after saving host");
        let id = rows.first().expect("saved host row").0.clone();
        self.click_key(&format!("ssh.host.connect:{id}"));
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
    #[allow(dead_code)]
    fn parse_grid_label(&self) -> Option<(u32, u32)> {
        self.labels.iter().find_map(|(label, _)| {
            if label.contains('×') && label.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                let mut parts = label.split('×');
                let c = parts.next()?.trim().parse::<u32>().ok()?;
                let r = parts.next()?.trim().parse::<u32>().ok()?;
                Some((c, r))
            } else {
                None
            }
        })
    }
}

static UI_LOCK: Mutex<()> = Mutex::new(());

fn find_db(root: &std::path::Path) -> std::path::PathBuf {
    fn walk(dir: &std::path::Path) -> Option<std::path::PathBuf> {
        for entry in std::fs::read_dir(dir).ok()?.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if let Some(found) = walk(&path) {
                    return Some(found);
                }
            } else if path
                .file_name()
                .is_some_and(|name| name == "termpier.sqlite3")
            {
                return Some(path);
            }
        }
        None
    }
    walk(root).expect("termpier.sqlite3 under test data dir")
}

fn scan_files_for_secret(root: &std::path::Path, secret: &str) -> Vec<std::path::PathBuf> {
    fn walk(dir: &std::path::Path, needle: &[u8], hits: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, needle, hits);
            } else if let Ok(bytes) = std::fs::read(&path) {
                if bytes.windows(needle.len()).any(|w| w == needle) {
                    hits.push(path);
                }
            }
        }
    }
    let mut hits = Vec::new();
    walk(root, secret.as_bytes(), &mut hits);
    hits
}

fn add_local_host(u: &mut Ui, server: &TestSshServer, name: &str) {
    u.click_key("新建 SSH 连接");
    u.text(name);
    u.left("例如：192.0.2.10 或 api.internal");
    u.text("127.0.0.1");
    let port_pos = u.find("22");
    u.click(port_pos, Btn::Primary);
    u.replace_text(&server.port.to_string());
    u.left("例如：dev");
    u.text("dev");
    u.left("保存主机");
    u.pump(5, |ui| ui.visible("连接"));
}

fn server_with_password(secret: &str) -> TestSshServer {
    TestSshServer::start(ServerConfig {
        password: secret.to_string(),
        ..Default::default()
    })
}

#[test]
fn p01_only_this_time_secret_not_in_sqlite_export_logs_history_or_ui() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");
    let secret = format!(
        "P01-ONLY-THIS-TIME-SECRET-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let server = server_with_password(&secret);
    let mut u = Ui::new();
    add_local_host(&mut u, &server, "p01-only");
    u.click_first_host_connect();
    u.pump(6, |ui| ui.has("SSH 登录"));
    // Default login is explicitly in-memory and the save checkbox is OFF.
    assert!(u.visible("认证成功后保存到系统凭据库（默认仅本次使用）"));
    u.left("输入 SSH 口令");
    u.text(&secret);
    u.left("连接");
    u.pump(5, |ui| ui.visible("首次连接：确认主机密钥"));
    u.left("接受并继续");
    u.pump_server(8, || server.snapshot().shell_requests == 1);
    u.pump(6, |ui| ui.visible("终端 1"));
    u.settle();
    std::thread::sleep(Duration::from_millis(80));
    u.settle();
    assert_eq!(server.snapshot().auth_successes, 1);

    // Raw SQLite bytes and every file under this isolated data dir.
    let db = find_db(u._dir.path());
    let raw_db = std::fs::read(&db).unwrap();
    assert!(
        !raw_db.windows(secret.len()).any(|w| w == secret.as_bytes()),
        "only-this-time secret found in raw SQLite bytes"
    );
    let hits = scan_files_for_secret(u._dir.path(), &secret);
    assert!(hits.is_empty(), "secret leaked into local files: {hits:?}");

    // Stored configuration has no secret and no credential reference.
    let cfg = Store::open(&db, Profile::Normal)
        .unwrap()
        .load_config()
        .unwrap();
    assert_eq!(cfg.ssh_hosts.len(), 1);
    assert!(cfg.ssh_hosts[0].credential_ref.is_none());
    assert!(!format!("{:?}", cfg.ssh_hosts).contains(&secret));
    // Configuration export never includes the secret.
    let exported = export_safe_config(&cfg).unwrap();
    assert!(!exported.contains(&secret));
    assert!(!exported.contains("credential_ref"));
    assert!(!exported.contains("keyring:termpier:"));
    // No UI shape/label/notice shows the password; only masked dots may appear.
    assert!(!u.labels.iter().any(|(label, _)| label.contains(&secret)));
    // No keyring entry was created for this host.
    assert!(cfg.ssh_hosts[0].credential_ref.is_none());

    match previous {
        Some(value) => std::env::set_var("TERMPIER_DISABLE_KEYRING", value),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

#[test]
fn p01_disabled_system_key_service_still_allows_only_this_time_login_with_explicit_reason() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::set_var("TERMPIER_DISABLE_KEYRING", "1");
    let secret = format!(
        "P01-DISABLED-KEYRING-SECRET-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let server = server_with_password(&secret);
    let mut u = Ui::new();
    add_local_host(&mut u, &server, "p01-disabled");
    u.click_first_host_connect();
    // The login dialog checks the key service off the UI thread and explains
    // exactly why only-this-time remains available.
    u.pump(8, |ui| ui.has("系统凭据库不可用") && ui.has("仅本次"));
    let explanation = u
        .labels
        .iter()
        .map(|(label, _)| label.clone())
        .find(|label| label.contains("系统凭据库不可用"))
        .unwrap_or_default();
    assert!(explanation.contains("仅本次"), "{explanation}");
    assert!(explanation.contains("不可用"), "{explanation}");
    assert!(!u.visible("认证成功后保存到系统凭据库（默认仅本次使用）"));
    u.left("输入 SSH 口令");
    u.text(&secret);
    u.left("连接");
    u.pump(5, |ui| ui.visible("首次连接：确认主机密钥"));
    u.left("接受并继续");
    u.pump_server(8, || server.snapshot().shell_requests == 1);
    u.pump(6, |ui| ui.visible("终端 1"));
    u.settle();
    assert_eq!(
        server.snapshot().auth_successes,
        1,
        "temp login still succeeds"
    );
    // Explicit fallback state persisted no credential reference; no plaintext
    // secret was put in any file/database.
    let db = find_db(u._dir.path());
    let cfg = Store::open(&db, Profile::Normal)
        .unwrap()
        .load_config()
        .unwrap();
    assert!(cfg.ssh_hosts[0].credential_ref.is_none());
    assert!(!std::fs::read(&db)
        .unwrap()
        .windows(secret.len())
        .any(|w| w == secret.as_bytes()));
    let hits = scan_files_for_secret(u._dir.path(), &secret);
    assert!(hits.is_empty(), "fallback leaked secret: {hits:?}");

    match previous {
        Some(value) => std::env::set_var("TERMPIER_DISABLE_KEYRING", value),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

#[test]
fn explicit_opt_in_save_writes_only_keyring_reference_after_success_and_can_be_deleted() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");
    let secret = format!(
        "P01-OPT-IN-SAVED-SECRET-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let server = server_with_password(&secret);
    let mut u = Ui::new();
    add_local_host(&mut u, &server, "p01-saved");
    u.click_first_host_connect();
    u.pump(8, |ui| {
        ui.visible("认证成功后保存到系统凭据库（默认仅本次使用）")
    });
    u.left("输入 SSH 口令");
    u.text(&secret);
    u.left("认证成功后保存到系统凭据库（默认仅本次使用）");
    u.left("连接");
    u.pump(5, |ui| ui.visible("首次连接：确认主机密钥"));
    u.left("接受并继续");
    u.pump_server(8, || server.snapshot().shell_requests == 1);
    u.pump(8, |ui| {
        let db = find_db(ui._dir.path());
        Store::open(&db, Profile::Normal)
            .ok()
            .and_then(|store| store.load_config().ok())
            .and_then(|cfg| cfg.ssh_hosts.first().and_then(|h| h.credential_ref.clone()))
            .is_some()
    });
    let db = find_db(u._dir.path());
    let cfg = Store::open(&db, Profile::Normal)
        .unwrap()
        .load_config()
        .unwrap();
    let reference = cfg.ssh_hosts[0]
        .credential_ref
        .clone()
        .expect("credential reference stored");
    assert!(reference.starts_with("keyring:termpier:normal:"));
    // Config contains only the reference; the secret is in Windows Credential Manager.
    assert!(!format!("{:?}", cfg.ssh_hosts).contains(&secret));
    let loaded = load_secret(&reference).unwrap();
    assert_eq!(loaded.as_deref().map(String::as_str), Some(secret.as_str()));
    // The SQLite bytes and safe export still contain neither the secret nor the reference's secret.
    let raw = std::fs::read(&db).unwrap();
    assert!(!raw.windows(secret.len()).any(|w| w == secret.as_bytes()));
    let exported = export_safe_config(&cfg).unwrap();
    assert!(!exported.contains(&secret));
    assert!(!exported.contains("credential_ref"));
    assert!(!exported.contains("keyring:termpier:"));
    // Cleanup the test-only credential from the real OS keyring.
    delete_secret(&reference).unwrap();
    assert!(load_secret(&reference).unwrap().is_none());
    match previous {
        Some(value) => std::env::set_var("TERMPIER_DISABLE_KEYRING", value),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}
