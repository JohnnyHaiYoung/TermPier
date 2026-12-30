//! M1退回整改5 / M0-R05 product-path evidence: with the OS credential store
//! forcibly unavailable, the real login UI explains the only-this-time path,
//! removes the save-to-store option, never writes plaintext credential files,
//! and keeps the in-memory login controls usable. Synthetic data only.

use eframe::App;
use egui::{vec2, Context, Event, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use tempfile::TempDir;
use termpier::app::TermPierApp;
use termpier::cli::{CliOptions, RunConfig};
use termpier::credentials::{
    availability, forced_unavailable_reason, load_secret, save_secret, unavailable_fallback_notice,
    unavailable_notice,
};
use termpier::store::{Profile, Store};

struct Ui {
    ctx: Context,
    app: TermPierApp,
    frame: eframe::Frame,
    w: f32,
    h: f32,
    t: f64,
    labels: Vec<(String, Pos2)>,
    dir: TempDir,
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
            dir,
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

    fn text(&mut self, text: &str) {
        self.tick(vec![Event::Text(text.into())]);
        self.settle();
    }

    fn pump(&mut self, seconds: u64, mut predicate: impl FnMut(&Ui) -> bool) {
        let started = std::time::Instant::now();
        loop {
            self.tick(vec![]);
            if predicate(self) {
                return;
            }
            if started.elapsed() > std::time::Duration::from_secs(seconds) {
                panic!(
                    "UI did not reach expected state in {seconds}s; visible tail: {:?}",
                    self.labels.iter().rev().take(20).collect::<Vec<_>>()
                );
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
    }
}

static UI_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn scan_files_for_secret(root: &std::path::Path, secret: &str) -> Vec<std::path::PathBuf> {
    fn walk(dir: &std::path::Path, needle: &[u8], hits: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, needle, hits);
            } else if let Ok(bytes) = std::fs::read(&path) {
                if bytes.windows(needle.len()).any(|window| window == needle) {
                    hits.push(path);
                }
            }
        }
    }
    let mut hits = Vec::new();
    walk(root, secret.as_bytes(), &mut hits);
    hits
}

fn with_keyring_disabled<T>(body: impl FnOnce() -> T) -> T {
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::set_var("TERMPIER_DISABLE_KEYRING", "1");
    let result = body();
    match previous {
        Some(value) => std::env::set_var("TERMPIER_DISABLE_KEYRING", value),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
    result
}

fn add_host_without_connecting(u: &mut Ui, name: &str) {
    u.left("新建 SSH 连接");
    u.text(name);
    u.left("例如：192.0.2.10 或 api.internal");
    u.text("127.0.0.1");
    u.left("例如：dev");
    u.text("dev");
    u.left("保存主机");
    // H5 host row action is now `连接`; the add dialog is closed once it renders.
    u.pump(5, |ui| ui.visible("连接") && !ui.has("保存主机"));
}

#[test]
fn disabled_credential_store_apis_fail_closed_without_a_plaintext_fallback() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    with_keyring_disabled(|| {
        let reason = forced_unavailable_reason().expect("disable switch must force unavailable");
        assert!(reason.contains("TERMPIER_DISABLE_KEYRING"));
        assert!(
            availability().is_err(),
            "availability probe must fail closed"
        );
        let reference = "keyring:termpier:normal:offline-test:password";
        let secret = "M1-OFFLINE-KEYRING-SECRET-4c34";
        assert!(
            save_secret(reference, secret).is_err(),
            "save_secret must not succeed when the store is forcibly disabled"
        );
        assert!(
            load_secret(reference).is_err(),
            "load_secret must report an unavailable store, never a plaintext fallback"
        );

        let notice = unavailable_notice(&reason);
        assert!(notice.contains("系统凭据库不可用"));
        assert!(notice.contains("仅本次"));
        assert!(notice.contains("不会写入任何明文凭据文件"));
        let fallback = unavailable_fallback_notice(&reason);
        assert!(fallback.contains("系统凭据库不可用"));
        assert!(fallback.contains("仅本次使用"));
        assert!(fallback.contains("请输入凭据后登录"));
    });
}

#[test]
fn unavailable_credential_store_shows_recovery_notice_without_save_option_or_plaintext_files() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    with_keyring_disabled(|| {
        let secret = "M1-UI-ONLY-THIS-TIME-SECRET-9a7b";
        let mut u = Ui::new();
        add_host_without_connecting(&mut u, "m1-offline-creds");
        // Host row action is `连接`; inside the modal the submit has the same
        // label, so the reverse label lookup picks the foreground modal button.
        u.left("连接");
        // The real login modal opens and its background keyring probe reports
        // the unavailable store with an explicit only-this-time recovery path.
        u.pump(8, |ui| {
            ui.has("SSH 登录")
                && ui.has("系统凭据库不可用")
                && ui.has("仅本次")
                && ui.visible("输入 SSH 口令")
                && ui.visible("连接")
        });
        let explanation = u
            .labels
            .iter()
            .map(|(label, _)| label.clone())
            .find(|label| label.contains("系统凭据库不可用"))
            .unwrap_or_default();
        assert!(explanation.contains("不可用"), "{explanation}");
        assert!(explanation.contains("仅本次"), "{explanation}");
        assert!(
            explanation.contains("不会写入任何明文凭据文件"),
            "{explanation}"
        );
        assert!(
            !u.visible("认证成功后保存到系统凭据库（默认仅本次使用）"),
            "the save-to-store option must be absent while the store is unavailable"
        );

        // The only-this-time path is a real usable input path: type into the
        // masked field and cancel without connecting. The secret must stay in
        // memory and not appear in UI labels or any file under the data dir.
        u.left("输入 SSH 口令");
        u.text(secret);
        u.settle();
        assert!(
            !u.labels.iter().any(|(label, _)| label.contains(secret)),
            "masked password must never appear as a visible label"
        );
        assert!(
            u.visible("连接"),
            "in-memory login action remains available"
        );
        u.left("取消");
        u.pump(3, |ui| !ui.has("SSH 登录"));

        let db = u.app_db_path();
        let config = Store::open(&db, Profile::Normal)
            .unwrap()
            .load_config()
            .unwrap();
        assert_eq!(config.ssh_hosts.len(), 1);
        assert!(
            config.ssh_hosts[0].credential_ref.is_none(),
            "unavailable store must not persist a credential reference"
        );
        let hits = scan_files_for_secret(u.dir.path(), secret);
        assert!(
            hits.is_empty(),
            "only-this-time secret leaked into local files: {hits:?}"
        );
    });
}

impl Ui {
    fn app_db_path(&self) -> std::path::PathBuf {
        let root = self.dir.path();
        for profile in ["normal", "demo"] {
            let candidate = root.join(profile).join("termpier.sqlite3");
            if candidate.exists() {
                return candidate;
            }
        }
        panic!("termpier.sqlite3 not found under {}", root.display());
    }
}
