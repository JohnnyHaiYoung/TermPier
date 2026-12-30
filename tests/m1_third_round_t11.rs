//! M1 third-round T11: MonitorRefresh + credential ownership and the real
//! user-facing close-workspace entry.
//!
//! The UI test drives the real egui `TermPierApp::update` loop against two
//! in-process SSH test servers. It opens A and B, starts an in-flight monitor
//! refresh on A, switches to B, and closes A from A's host-row menu (or the
//! active workspace terminal-tabs menu). It then reopens/reconnects A and proves that a
//! stale generation can never update B or a reopened A.

mod b02_support;

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::App;
use egui::{pos2, vec2, Context, Event, Key, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use tempfile::TempDir;
use termpier::app::{widgets, TermPierApp};
use termpier::cli::{CliOptions, RunConfig};
use termpier::config::ConfigState;
use termpier::credentials::{
    credential_ref, delete_secret, save_secret, CredentialCommand, CredentialResult,
    CredentialWorker,
};
use termpier::m1::actions::{ActionResultKind, ActionTrigger};
use termpier::m1::errors::OperationState;
use termpier::m1::ids::{ConnectionGeneration, OperationId, RequestId, WorkspaceId};
use termpier::m1::lifecycle::TaskState;
use termpier::m1::task_ownership::{
    BackgroundOperationKind, OperationCancelOutcome, OperationKey, OperationLedger,
    CREDENTIAL_PROBE_SCOPE,
};
use termpier::model::{EnvTag, SshHostDraft};
use termpier::monitor::{MonitorFastData, MonitorUpdateState};
use termpier::shortcuts::action_ids;
use termpier::ssh::{SshEvent, SshStatus};
use termpier::store::{Profile, Store};
use zeroize::Zeroizing;

static TEST_LOCK: Mutex<()> = Mutex::new(());

fn wid(value: &str) -> WorkspaceId {
    WorkspaceId::new(value).unwrap()
}

fn gen(value: u64) -> ConnectionGeneration {
    ConnectionGeneration::new(value).unwrap()
}

fn state(ledger: &OperationLedger, id: &OperationId) -> TaskState {
    ledger.get(id).expect("operation record").state
}

fn host_id(u: &Ui, name: &str) -> String {
    Store::open(&u.run.db_path, Profile::Normal)
        .unwrap()
        .load_config()
        .unwrap()
        .ssh_hosts
        .iter()
        .find(|host| host.name == name)
        .unwrap_or_else(|| panic!("missing host {name}"))
        .id
        .clone()
}

#[test]
fn monitor_refresh_is_owned_by_request_id_and_generation() {
    let mut ledger = OperationLedger::new();
    let key = OperationKey::request("A", 1, 5).unwrap();
    let op = ledger.begin(key.clone(), BackgroundOperationKind::MonitorRefresh, None);
    let record = ledger.get(&op).unwrap();
    assert_eq!(record.kind, BackgroundOperationKind::MonitorRefresh);
    assert_eq!(record.workspace_id, wid("A"));
    assert_eq!(record.generation, gen(1));
    assert_eq!(record.request_id, Some(RequestId::new(5).unwrap()));
    assert_eq!(record.state, TaskState::Running);
    assert_eq!(
        ledger
            .operation_for_request(
                BackgroundOperationKind::MonitorRefresh,
                RequestId::new(5).unwrap()
            )
            .map(|record| record.operation_id.clone()),
        Some(op.clone())
    );
    // Results from another request, workspace or generation cannot settle it.
    assert_eq!(
        ledger.finish_request(
            &OperationKey::request("A", 1, 6).unwrap(),
            BackgroundOperationKind::MonitorRefresh,
            true
        ),
        None
    );
    assert_eq!(
        ledger.finish_request(
            &OperationKey::request("B", 1, 5).unwrap(),
            BackgroundOperationKind::MonitorRefresh,
            true
        ),
        None
    );
    assert_eq!(
        ledger.finish_request(
            &OperationKey::request("A", 2, 5).unwrap(),
            BackgroundOperationKind::MonitorRefresh,
            true
        ),
        None
    );
    assert_eq!(state(&ledger, &op), TaskState::Running);
    assert_eq!(
        ledger.finish_request(&key, BackgroundOperationKind::MonitorRefresh, true),
        Some(op.clone())
    );
    assert_eq!(state(&ledger, &op), TaskState::Succeeded);
    assert_eq!(
        ledger.finish_request(&key, BackgroundOperationKind::MonitorRefresh, false),
        None
    );

    // A reconnect or connection loss invalidates only old-generation work.
    let old = ledger.begin(key.clone(), BackgroundOperationKind::MonitorRefresh, None);
    let newer = ledger.begin(
        OperationKey::request("A", 3, 9).unwrap(),
        BackgroundOperationKind::MonitorRefresh,
        None,
    );
    assert_eq!(ledger.fail_generation(&wid("A"), gen(1)), 1);
    assert_eq!(state(&ledger, &old), TaskState::Failed);
    assert_eq!(state(&ledger, &newer), TaskState::Running);
}

#[test]
fn credential_operations_are_owned_locally_cancellable_and_looked_up_by_request() {
    let mut ledger = OperationLedger::new();
    let probe_key = OperationKey::credential_probe(41).unwrap();
    let probe = ledger.begin(
        probe_key.clone(),
        BackgroundOperationKind::CredentialProbe,
        None,
    );
    let record = ledger.get(&probe).unwrap();
    assert_eq!(record.workspace_id.as_str(), CREDENTIAL_PROBE_SCOPE);
    assert_eq!(record.generation, ConnectionGeneration::FIRST);
    assert_eq!(record.request_id, Some(RequestId::new(41).unwrap()));
    assert_eq!(record.kind.label(), "credential probe");
    assert!(!record.kind.has_worker_cancel());
    assert!(record.kind.is_local_cancellable());
    assert_eq!(
        ledger
            .operation_for_request(
                BackgroundOperationKind::CredentialProbe,
                RequestId::new(41).unwrap()
            )
            .map(|record| record.operation_id.clone()),
        Some(probe.clone())
    );
    assert_eq!(ledger.cancel(&probe), OperationCancelOutcome::Cancelled);
    assert_eq!(state(&ledger, &probe), TaskState::Cancelled);
    assert_eq!(
        ledger.finish_request(&probe_key, BackgroundOperationKind::CredentialProbe, true),
        None,
        "a late probe result cannot overwrite a locally cancelled record"
    );

    let load_key = OperationKey::request("host-a", 1, 8).unwrap();
    let load = ledger.begin(
        load_key.clone(),
        BackgroundOperationKind::CredentialLoad,
        None,
    );
    assert_eq!(
        ledger
            .operation_for_request(
                BackgroundOperationKind::CredentialLoad,
                RequestId::new(8).unwrap()
            )
            .map(|record| record.operation_id.clone()),
        Some(load.clone())
    );
    assert_eq!(
        ledger.operation_for_request(
            BackgroundOperationKind::CredentialDelete,
            RequestId::new(8).unwrap()
        ),
        None,
        "the credential pending lookup is kind-bound, not request-only"
    );
    assert_eq!(ledger.cancel(&load), OperationCancelOutcome::Cancelled);
    assert_eq!(state(&ledger, &load), TaskState::Cancelled);

    let delete_key = OperationKey::request("host-a", 1, 9).unwrap();
    let delete = ledger.begin(
        delete_key.clone(),
        BackgroundOperationKind::CredentialDelete,
        None,
    );
    assert_eq!(
        ledger.finish_request(&delete_key, BackgroundOperationKind::CredentialDelete, true),
        Some(delete.clone())
    );
    assert_eq!(state(&ledger, &delete), TaskState::Succeeded);
    assert_eq!(
        ledger.cancel(&delete),
        OperationCancelOutcome::AlreadyTerminal(TaskState::Succeeded)
    );
}

fn wait_credential(
    worker: &CredentialWorker,
    mut predicate: impl FnMut(&CredentialResult) -> bool,
) -> CredentialResult {
    let started = Instant::now();
    loop {
        while let Some(result) = worker.try_recv() {
            if predicate(&result) {
                return result;
            }
        }
        if started.elapsed() > Duration::from_secs(10) {
            panic!("timed out waiting for credential worker");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn credential_worker_echoes_request_identity_for_probe_and_load_results() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::set_var("TERMPIER_DISABLE_KEYRING", "1");
    let worker = CredentialWorker::spawn();
    assert!(worker.send(CredentialCommand::Probe { request_id: 501 }));
    let probe = wait_credential(&worker, |result| {
        matches!(
            result,
            CredentialResult::Probe {
                request_id: 501,
                ..
            }
        )
    });
    match probe {
        CredentialResult::Probe { request_id, result } => {
            assert_eq!(request_id, 501);
            assert!(result.is_err());
        }
        _ => panic!("expected Probe result"),
    }
    assert!(worker.send(CredentialCommand::Load {
        request_id: 502,
        host_id: "host-a".into(),
        reference: "keyring:termpier:test:host-a:password".into(),
    }));
    let loaded = wait_credential(&worker, |result| {
        matches!(
            result,
            CredentialResult::Loaded {
                request_id: 502,
                ..
            }
        )
    });
    match loaded {
        CredentialResult::Loaded {
            request_id,
            host_id,
            reference,
            result,
        } => {
            assert_eq!(request_id, 502);
            assert_eq!(host_id, "host-a");
            assert_eq!(reference, "keyring:termpier:test:host-a:password");
            assert!(result.is_err());
        }
        _ => panic!("expected Loaded result"),
    }
    drop(worker);
    match previous {
        Some(value) => std::env::set_var("TERMPIER_DISABLE_KEYRING", value),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

use b02_support::{ExecResponder, ExecResponseSpec, ServerConfig, TestSshServer};

struct Ui {
    ctx: Context,
    app: TermPierApp,
    frame: eframe::Frame,
    w: f32,
    h: f32,
    t: f64,
    labels: Vec<(String, Pos2)>,
    run: RunConfig,
    _dir: Option<TempDir>,
}

impl Ui {
    /// Build a temporary-dir Ui with the given test hosts already in its store.
    fn new_with_hosts(hosts: &[(&str, u16)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut ui = Self::new_with_hosts_at(dir.path(), hosts);
        ui._dir = Some(dir);
        ui
    }

    /// Build a Ui over an existing data directory. The caller keeps the temp
    /// dir alive, so dropping the app/Ui and reconstructing another one against
    /// the same store is a real same-config restart.
    fn new_with_hosts_at(dir: &Path, hosts: &[(&str, u16)]) -> Self {
        let run = RunConfig::from_options(&CliOptions {
            demo: false,
            data_dir: Some(dir.to_path_buf()),
            ..Default::default()
        });
        if !hosts.is_empty() {
            let mut store = Store::open(&run.db_path, run.profile).unwrap();
            let mut config = ConfigState::default();
            for (name, port) in hosts {
                config
                    .add_ssh_host(SshHostDraft {
                        name: (*name).to_string(),
                        address: "127.0.0.1".into(),
                        port: *port,
                        username: "dev".into(),
                        env: EnvTag::Test,
                        group_id: None,
                    })
                    .unwrap();
            }
            store.save_config(&config).unwrap();
        }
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
            w: 1440.0,
            h: 900.0,
            t: 1.0,
            labels: vec![],
            run,
            _dir: None,
        };
        ui.settle();
        ui
    }

    /// Reconstruct the app over the same data directory (not a fresh store).
    fn new_at(dir: &Path) -> Self {
        Self::new_with_hosts_at(dir, &[])
    }

    fn new_with_saved_host(name: &str, port: u16, secret: &str) -> (Self, String, String) {
        let dir = tempfile::tempdir().unwrap();
        let run = RunConfig::from_options(&CliOptions {
            demo: false,
            data_dir: Some(dir.path().into()),
            ..Default::default()
        });
        let mut store = Store::open(&run.db_path, run.profile).unwrap();
        let mut config = ConfigState::default();
        let host = config
            .add_ssh_host(SshHostDraft {
                name: name.to_string(),
                address: "127.0.0.1".into(),
                port,
                username: "dev".into(),
                env: EnvTag::Test,
                group_id: None,
            })
            .unwrap();
        let host_id = host.id.clone();
        let reference = credential_ref("normal", &host_id, "password");
        save_secret(&reference, secret).expect("save synthetic test credential to OS store");
        if let Some(saved_host) = config.ssh_hosts.iter_mut().find(|host| host.id == host_id) {
            saved_host.credential_ref = Some(reference.clone());
        }
        store.save_config(&config).unwrap();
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
            w: 1440.0,
            h: 900.0,
            t: 1.0,
            labels: vec![],
            run,
            _dir: Some(dir),
        };
        ui.settle();
        (ui, host_id, reference)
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
}

impl Ui {
    fn has(&self, text: &str) -> bool {
        self.labels.iter().any(|(label, _)| label.contains(text))
    }

    fn rect(&self, key: &str) -> Rect {
        widgets::recorded_rect(&self.ctx, key).unwrap_or_else(|| {
            panic!(
                "missing recorded rect {key}; visible tail: {:?}",
                self.labels.iter().rev().take(25).collect::<Vec<_>>()
            )
        })
    }

    fn has_rect(&self, key: &str) -> bool {
        widgets::recorded_rect(&self.ctx, key).is_some()
    }

    fn click_key(&mut self, key: &str) {
        let pos = self.rect(key).center();
        self.click(pos, Btn::Primary);
    }

    /// Click once without the extra settle frames, so tests can inspect the
    /// state created in that same UI update before polling a fast worker result.
    fn click_no_settle(&mut self, pos: Pos2, button: Btn) {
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
    }

    /// H5 catalog => click the named host's real 连接 button (the old host
    /// card's "连接…" button is gone); connected workspace => use the topbar
    /// hostSwitcher Area. When the switcher selects an unconnected config host,
    /// H5 lands on the server overview, so this also clicks that row's 连接
    /// to preserve the old "select host, then start its real login" flow.
    fn click_tree_host(&mut self, name: &str) {
        if widgets::recorded_rect(&self.ctx, "hostSwitcher").is_some() {
            // A no-op host-menu action can leave the H5 switcher overlay open.
            // Do not toggle it closed; its header identifies the open overlay.
            let switcher_open = self.visible("SSH 主机与分组");
            if !switcher_open {
                let switcher = self.rect("hostSwitcher");
                self.click(switcher.center(), Btn::Primary);
                self.tick(vec![]);
            }
            let pos = self.find(name);
            self.click(pos, Btn::Primary);
            self.settle();
            if widgets::recorded_rect(&self.ctx, "hostSwitcher").is_none() {
                self.connect_host_button(name);
            }
        } else {
            self.connect_host_button(name);
        }
    }

    fn connect_host_button(&mut self, name: &str) {
        let id = host_id(self, name);
        let key = format!("ssh.host.connect:{id}");
        let pos = self.rect(&key).center();
        self.click(pos, Btn::Primary);
        self.settle();
    }

    /// While a workspace is active there is no persistent left host tree in
    /// H5; open the topbar hostSwitcher and right-click the tree row there. It
    /// opens the same SshHostRow menu (including 关闭工作区) as before.
    fn right_click_tree_host(&mut self, name: &str) {
        let switcher = self.rect("hostSwitcher");
        self.click(switcher.center(), Btn::Primary);
        self.tick(vec![]);
        let pos = self.find(name);
        self.click(pos, Btn::Secondary);
        self.tick(vec![]);
    }

    fn menu_item(&mut self, label: &str) {
        let pos = self.find(label);
        self.click(pos, Btn::Primary);
    }

    /// Connected-workspace H5 chrome: topbar switcher is exactly
    /// user@host.name (host.name), footer owns 已连接 + user@address:port +
    /// UTF-8, and the topbar has no legacy state/address chip.
    fn assert_connected_chrome(&self, host_name: &str, port: u16) {
        assert!(
            self.visible("已连接"),
            "connected footer state text missing: {:?}",
            self.labels.iter().rev().take(30).collect::<Vec<_>>()
        );
        assert!(self.has_rect("hostSwitcher.connected"));
        assert!(self.has_rect("statusbar.connected"));
        assert!(self.has_rect("statusbar.state"));
        assert!(self.has_rect("topbar.seg.ssh"));
        assert!(self.has_rect("hostSwitcher"));
        let identity = format!("dev@{host_name}");
        assert_eq!(
            self.labels
                .iter()
                .filter(|(text, pos)| text == &identity && pos.y < 80.0)
                .count(),
            1,
            "H5 topbar switcher must be exactly {identity}: {:?}",
            self.labels
                .iter()
                .filter(|(_, pos)| pos.y < 80.0)
                .collect::<Vec<_>>()
        );
        let status = format!("dev@127.0.0.1:{port}");
        assert!(
            self.labels
                .iter()
                .any(|(text, pos)| text == &status && pos.y > self.h - 40.0),
            "footer statusbar must own address:port identity {status}"
        );
        assert!(self
            .labels
            .iter()
            .any(|(text, pos)| text == "UTF-8" && pos.y > self.h - 40.0));
        assert!(
            !self.labels.iter().any(|(text, pos)| pos.y < 80.0
                && (text == "已连接"
                    || text == "未连接"
                    || text.contains("· 已连接")
                    || text.contains("127.0.0.1"))),
            "H5 topbar uses the switcher dot, not legacy state/address chips"
        );
    }

    /// Closing the last workspace now returns to the real H5 server overview
    /// (not onboarding). H5 catalog topbar intentionally has no hostSwitcher.
    fn assert_server_overview_after_close(&self, total: usize) {
        assert!(
            self.visible("SSH 服务器"),
            "closing the last workspace must return to the server overview"
        );
        assert!(
            self.visible(&format!("显示 {total} / {total} 台")),
            "overview footer must show all {total} configured hosts"
        );
        assert!(self.visible("新建 SSH 连接"));
        assert!(self.has_rect("搜索 SSH 主机"));
        assert!(self.visible("全部服务器"));
        assert!(!self.visible("还没有 SSH 主机"));
        assert!(!self.has("连接你的第一台服务器"));
        assert!(!self.has("尚未添加主机"));
        assert!(
            !self.has("连接…"),
            "old host-card connect entry must be gone"
        );
        assert!(
            !self.has_rect("hostSwitcher"),
            "H5 catalog topbar intentionally has no hostSwitcher"
        );
        assert!(self.has_rect("statusbar.disconnected"));
        assert!(self.has_rect("statusbar.state"));
        assert!(self.has_rect("topbar.seg.ssh"));
        assert!(self.visible("未连接"));
        assert!(self
            .labels
            .iter()
            .any(|(text, pos)| { text.starts_with("dev@127.0.0.1:") && pos.y > self.h - 40.0 }));
        assert!(self
            .labels
            .iter()
            .any(|(text, pos)| text == "UTF-8" && pos.y > self.h - 40.0));
    }
}

#[derive(Default)]
struct MonitorFixture {
    slow_stat: AtomicBool,
    fast_calls: AtomicUsize,
}

const BOOT: &str = "11111111-2222-3333-4444-555555555555";

fn monitor_fixture_responder(fixture: Arc<MonitorFixture>) -> ExecResponder {
    ExecResponder::new(move |cmd| {
        if cmd.contains("#TP_STAT") {
            let n = fixture.fast_calls.fetch_add(1, Ordering::SeqCst);
            let (work, idle, rx, tx, up) = if n == 0 {
                (100, 300, 1000, 2000, "100.0")
            } else {
                (200, 400, 4000, 5000, "103.0")
            };
            let mut spec = ExecResponseSpec::stdout(format!(
                "#TP_STAT\ncpu  {work} 0 0 {idle} 0 0 0 0 0 0\n#TP_MEM\nMemTotal: 1000000 kB\nMemAvailable: 400000 kB\n#TP_NET\nInter-|Receive\n face|bytes\n  eth0: {rx} 10 0 0 0 0 0 0 {tx} 10 0 0 0 0 0 0\n#TP_UPTIME\n{up} 0.0\n#TP_BOOT\n{BOOT}\n#TP_LOAD\n0.10 0.20 0.30 1/100 123\n#TP_CLK\n100\n#TP_END\n"
            ));
            if fixture.slow_stat.load(Ordering::SeqCst) {
                spec.initial_delay_ms = 1500;
            }
            return spec;
        }
        ExecResponseSpec::exit(127, "unexpected exec")
    })
}

fn login_host(u: &mut Ui, server: &TestSshServer, secret: &str) {
    let shells_before = server.snapshot().shell_requests;
    u.pump(6, |ui| ui.has("SSH 登录"));
    u.pump(6, |ui| ui.visible("输入 SSH 口令"));
    u.left("输入 SSH 口令");
    u.text(secret);
    u.left("连接");
    u.pump(8, |ui| {
        ui.visible("首次连接：确认主机密钥") || server.snapshot().shell_requests > shells_before
    });
    if u.visible("首次连接：确认主机密钥") {
        u.left("接受并继续");
    }
    u.pump_server(8, || server.snapshot().shell_requests > shells_before);
    u.pump(6, |ui| ui.has("终端 1"));
}

fn submit_terminal_line(u: &mut Ui, text: &str) {
    u.click(pos2(700.0, 450.0), Btn::Primary);
    u.text(text);
    u.key(Key::Enter, Mods::default());
}

fn server_received(server: &TestSshServer, needle: &str) -> bool {
    server
        .snapshot()
        .raw_inputs
        .values()
        .any(|bytes| String::from_utf8_lossy(bytes).contains(needle))
}

#[test]
fn ui_close_a_while_b_active_then_reopen_and_reconnect_never_crosses_generations() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let fixture_a = Arc::new(MonitorFixture::default());
    let fixture_b = Arc::new(MonitorFixture::default());
    let server_a = TestSshServer::start(ServerConfig {
        exec_responder: Some(monitor_fixture_responder(Arc::clone(&fixture_a))),
        ..Default::default()
    });
    let server_b = TestSshServer::start(ServerConfig {
        exec_responder: Some(monitor_fixture_responder(Arc::clone(&fixture_b))),
        ..Default::default()
    });
    let secret = "test-secret";
    let data_dir = tempfile::tempdir().unwrap();
    let mut u = Ui::new_with_hosts_at(
        data_dir.path(),
        &[("t11-a", server_a.port), ("t11-b", server_b.port)],
    );

    // Open A through the real dialogs; its workspace owns Connect, the initial
    // terminal, the long-lived TerminalStream and the app-global credential probe.
    u.click_tree_host("t11-a");
    login_host(&mut u, &server_a, secret);
    let a_id = host_id(&u, "t11-a");
    let a = wid(&a_id);
    u.pump(5, |ui| {
        ui.app.background_operation_ledger().iter().any(|op| {
            op.kind == BackgroundOperationKind::TerminalStream && op.state == TaskState::Running
        })
    });
    assert!(u
        .app
        .background_operation_ledger()
        .iter()
        .any(|op| op.kind == BackgroundOperationKind::CredentialProbe));
    u.settle();
    u.assert_connected_chrome("t11-a", server_a.port);

    // Open B on its own server, then return to A to start a delayed refresh.
    u.click_tree_host("t11-b");
    login_host(&mut u, &server_b, secret);
    let b_id = host_id(&u, "t11-b");
    let b = wid(&b_id);
    assert_eq!(server_a.snapshot().shell_requests, 1);
    assert_eq!(server_b.snapshot().shell_requests, 1);
    u.pump(6, |ui| {
        ui.app
            .background_operation_ledger()
            .iter()
            .filter(|op| {
                op.kind == BackgroundOperationKind::TerminalStream && op.state == TaskState::Running
            })
            .count()
            == 2
    });
    u.settle();
    u.assert_connected_chrome("t11-b", server_b.port);
    let b_stream = u
        .app
        .background_operation_ledger()
        .iter()
        .find(|op| {
            &op.workspace_id == &b
                && op.kind == BackgroundOperationKind::TerminalStream
                && op.state == TaskState::Running
        })
        .cloned()
        .expect("B terminal stream record");

    u.click_tree_host("t11-a");
    u.pump(8, |ui| ui.has_rect("刷新采样") && ui.visible("概览"));
    fixture_a.slow_stat.store(true, Ordering::SeqCst);
    u.click_key("刷新采样");
    u.pump(5, |ui| {
        ui.app.background_operation_ledger().iter().any(|op| {
            &op.workspace_id == &a
                && op.kind == BackgroundOperationKind::MonitorRefresh
                && op.state == TaskState::Running
        })
    });
    let old_refresh = u
        .app
        .background_operation_ledger()
        .iter()
        .find(|op| {
            &op.workspace_id == &a
                && op.kind == BackgroundOperationKind::MonitorRefresh
                && op.state == TaskState::Running
        })
        .cloned()
        .expect("MonitorRefresh ownership record for A");
    let old_request_id = old_refresh.request_id.expect("refresh request id").get();
    assert_eq!(old_refresh.generation.get(), 1);

    // Switch to B while A's monitor refresh is still in flight. Typing proves
    // that input now targets B (B has its own SSH test server).
    u.click_tree_host("t11-b");
    u.settle();
    submit_terminal_line(&mut u, "echo B-BEFORE-CLOSE");
    u.pump_server(6, || server_received(&server_b, "B-BEFORE-CLOSE"));

    // Close A from A's host-row menu while B is the active workspace. This is a
    // real user click through context_menu.open -> workspace.close -> close lifecycle.
    u.right_click_tree_host("t11-a");
    u.pump(4, |ui| ui.visible("关闭工作区"));
    u.menu_item("关闭工作区");
    u.pump(6, |ui| {
        ui.app
            .background_operation_ledger()
            .operations_for_workspace(&a)
            .is_empty()
    });
    {
        let last = u.app.action_dispatch_log().last().expect("dispatch log");
        assert_eq!(last.action.as_str(), action_ids::WORKSPACE_CLOSE);
        assert_eq!(last.trigger, ActionTrigger::Menu);
        assert_eq!(last.result, ActionResultKind::Executed);
    }
    {
        let ledger = u.app.background_operation_ledger();
        assert!(ledger.get(&old_refresh.operation_id).is_none());
        assert_eq!(state(ledger, &b_stream.operation_id), TaskState::Running);
    }

    // B must still be usable after A was closed.
    submit_terminal_line(&mut u, "echo B-AFTER-A-CLOSE");
    u.pump_server(6, || server_received(&server_b, "B-AFTER-A-CLOSE"));
    assert_eq!(server_b.snapshot().shell_requests, 1);

    // Repeating close from the same host-row menu is a harmless no-op with an
    // explicit notice: it never touches B or resurrects A records.
    u.right_click_tree_host("t11-a");
    u.pump(4, |ui| ui.visible("关闭工作区"));
    u.menu_item("关闭工作区");
    u.pump(3, |ui| ui.has("无需关闭"));
    assert!(u
        .app
        .background_operation_ledger()
        .operations_for_workspace(&a)
        .is_empty());

    // A delayed result from the closed generation is rejected before any UI
    // update: B stays intact and has no 99.9% reading from the forged event.
    let ctx = u.ctx.clone();
    let stale_fast = SshEvent::MonitorFast {
        host_id: a_id.clone(),
        generation: 1,
        request_id: Some(old_request_id),
        state: MonitorUpdateState {
            captured_at_ms: 1,
            ok: true,
            error: None,
            degradations: Vec::new(),
            retry_after_ms: None,
        },
        data: Some(MonitorFastData {
            cpu_percent: Some(99.9),
            ..Default::default()
        }),
    };
    u.app.apply_ssh_event(&ctx, stale_fast.clone());
    u.tick(vec![]);
    u.settle();
    assert!(
        !u.labels.iter().any(|(text, _)| text.contains("99.9")),
        "a closed generation must not update B; visible: {:?}",
        u.labels.iter().rev().take(30).collect::<Vec<_>>()
    );
    assert!(u
        .app
        .background_operation_ledger()
        .operations_for_workspace(&a)
        .is_empty());
    assert_eq!(
        state(u.app.background_operation_ledger(), &b_stream.operation_id),
        TaskState::Running
    );

    // Closed A has no SFTP projection state. A late Connected for its old
    // generation must have NO side effects: no SFTP state rebuild, no ledger
    // change, and B (which keeps its own live SftpUiState) is unaffected.
    assert_eq!(u.app.background_sftp_generation(&a_id), None);
    let b_sftp_before = u.app.background_sftp_generation(&b_id);
    assert!(b_sftp_before.is_some());
    u.app.apply_ssh_event(
        &ctx,
        SshEvent::Status {
            host_id: a_id.clone(),
            generation: 1,
            status: SshStatus::Connected,
        },
    );
    assert_eq!(
        u.app.background_sftp_generation(&a_id),
        None,
        "late Connected must not rebuild SFTP state for closed A"
    );
    assert_eq!(u.app.background_sftp_generation(&b_id), b_sftp_before);
    assert!(u
        .app
        .background_operation_ledger()
        .operations_for_workspace(&a)
        .is_empty());
    assert_eq!(
        state(u.app.background_operation_ledger(), &b_stream.operation_id),
        TaskState::Running
    );
    u.tick(vec![]);
    assert_eq!(u.app.background_sftp_generation(&a_id), None);

    // Reopen A: the generation watermark makes it generation 2, never reusing 1.
    fixture_a.slow_stat.store(false, Ordering::SeqCst);
    u.click_tree_host("t11-a");
    login_host(&mut u, &server_a, secret);
    assert_eq!(server_a.snapshot().shell_requests, 2);
    u.pump(8, |ui| {
        ui.app.background_operation_ledger().iter().any(|op| {
            &op.workspace_id == &a
                && op.kind == BackgroundOperationKind::TerminalStream
                && op.state == TaskState::Running
                && op.generation.get() > old_refresh.generation.get()
        })
    });
    let new_stream = u
        .app
        .background_operation_ledger()
        .iter()
        .find(|op| {
            &op.workspace_id == &a
                && op.kind == BackgroundOperationKind::TerminalStream
                && op.state == TaskState::Running
        })
        .cloned()
        .expect("reopened A terminal stream");
    let reopened_generation = new_stream.generation.get();
    assert!(reopened_generation > old_refresh.generation.get());
    assert_eq!(
        u.app.background_sftp_generation(&a_id),
        Some(reopened_generation),
        "the reopened generation has its own fresh SFTP state"
    );
    u.pump(8, |ui| ui.has_rect("刷新采样") && ui.visible("概览"));

    // The same old-generation event is also rejected after A was reopened.
    u.app.apply_ssh_event(&ctx, stale_fast.clone());
    u.tick(vec![]);
    u.settle();
    assert!(
        !u.labels.iter().any(|(text, _)| text.contains("99.9")),
        "a stale event must not update reopened A; visible: {:?}",
        u.labels.iter().rev().take(30).collect::<Vec<_>>()
    );
    assert_eq!(
        state(
            u.app.background_operation_ledger(),
            &new_stream.operation_id
        ),
        TaskState::Running
    );
    assert!(u
        .app
        .background_operation_ledger()
        .operation_for_request(
            BackgroundOperationKind::MonitorRefresh,
            RequestId::new(old_request_id).unwrap(),
        )
        .is_none());

    // A fresh refresh on the reopened generation is registered and its real
    // monitor result settles that exact OperationId.
    u.click_key("刷新采样");
    u.pump(5, |ui| {
        ui.app.background_operation_ledger().iter().any(|op| {
            &op.workspace_id == &a
                && op.kind == BackgroundOperationKind::MonitorRefresh
                && op.state == TaskState::Running
                && op.generation == new_stream.generation
        })
    });
    let fresh_refresh = u
        .app
        .background_operation_ledger()
        .iter()
        .find(|op| {
            &op.workspace_id == &a
                && op.kind == BackgroundOperationKind::MonitorRefresh
                && op.state == TaskState::Running
                && op.generation == new_stream.generation
        })
        .cloned()
        .expect("fresh refresh record");
    u.pump(12, |ui| {
        ui.app
            .background_operation_ledger()
            .get(&fresh_refresh.operation_id)
            .is_some_and(|op| op.state == TaskState::Succeeded)
    });

    // Make another refresh pending, then lose A's connection. The pending old-
    // generation record fails; B (on its separate server) stays untouched.
    fixture_a.slow_stat.store(true, Ordering::SeqCst);
    u.click_key("刷新采样");
    u.pump(5, |ui| {
        ui.app.background_operation_ledger().iter().any(|op| {
            &op.workspace_id == &a
                && op.kind == BackgroundOperationKind::MonitorRefresh
                && op.state == TaskState::Running
                && op.generation.get() == reopened_generation
        })
    });
    let pending_refresh = u
        .app
        .background_operation_ledger()
        .iter()
        .find(|op| {
            &op.workspace_id == &a
                && op.kind == BackgroundOperationKind::MonitorRefresh
                && op.state == TaskState::Running
                && op.generation.get() == reopened_generation
        })
        .cloned()
        .expect("pending refresh before disconnect");
    server_a.disconnect_all();
    u.pump(8, |ui| {
        ui.app
            .background_operation_ledger()
            .get(&pending_refresh.operation_id)
            .is_some_and(|op| !op.is_active())
    });
    assert_eq!(server_b.snapshot().shell_requests, 1);
    u.pump(6, |ui| ui.visible("重连 / 重新登录"));

    // Reconnect through the real prompt: only A advances to generation 3.
    let shells_before = server_a.snapshot().shell_requests;
    u.left("重连 / 重新登录");
    u.pump(6, |ui| ui.visible("SSH 登录"));
    u.left("输入 SSH 口令");
    u.text(secret);
    u.left("连接");
    u.pump(8, |ui| {
        ui.visible("首次连接：确认主机密钥") || server_a.snapshot().shell_requests > shells_before
    });
    if u.visible("首次连接：确认主机密钥") {
        u.left("接受并继续");
    }
    u.pump_server(8, || server_a.snapshot().shell_requests > shells_before);
    u.pump(8, |ui| {
        ui.app.background_operation_ledger().iter().any(|op| {
            &op.workspace_id == &a
                && op.kind == BackgroundOperationKind::TerminalStream
                && op.state == TaskState::Running
                && op.generation.get() == reopened_generation + 1
        })
    });
    {
        let ledger = u.app.background_operation_ledger();
        assert!(ledger
            .iter()
            .filter(|op| &op.workspace_id == &a && op.generation.get() < reopened_generation + 1)
            .all(|op| !op.is_active()),
            "reconnect must invalidate old-generation work"
        );
        assert_eq!(state(ledger, &b_stream.operation_id), TaskState::Running);
    }
    assert_eq!(server_b.snapshot().shell_requests, 1);

    // H5 removed the workspace-header 关闭工作区 button; the active workspace's
    // terminal-tabs menu now owns the real workspace.close entry.
    assert!(
        !u.visible("关闭工作区"),
        "old header button text must be gone before opening the tabs menu"
    );
    u.click_key("terminal.tabs.menu");
    u.pump(4, |ui| ui.visible("关闭工作区"));
    u.menu_item("关闭工作区");
    u.pump(6, |ui| {
        ui.app
            .background_operation_ledger()
            .operations_for_workspace(&a)
            .is_empty()
    });
    {
        let last = u.app.action_dispatch_log().last().expect("dispatch log");
        assert_eq!(last.action.as_str(), action_ids::WORKSPACE_CLOSE);
        assert_eq!(last.trigger, ActionTrigger::Menu);
        assert_eq!(last.result, ActionResultKind::Executed);
    }
    assert!(
        u.app
            .background_operation_ledger()
            .operations_for_workspace(&b)
            .len()
            > 0
    );
    assert_eq!(server_b.snapshot().shell_requests, 1);

    // Explicit exit shutdown closes B and clears the app-global probe record;
    // it is idempotent.
    u.app.shutdown_real_background_work();
    assert!(u.app.background_operation_ledger().is_empty());
    u.app.shutdown_real_background_work();
    assert!(u.app.background_operation_ledger().is_empty());
    // Closing the last real workspace returns to the H5 server overview
    // (not onboarding); the H5 catalog topbar intentionally has no hostSwitcher.
    u.tick(vec![]);
    u.assert_server_overview_after_close(2);
    drop(u);

    // Same data directory restart: drop the whole App/Ui, let the worker and
    // test-server teardown settle, then reconstruct against the SAME store
    // (never a fresh database). Drive several frames and assert nothing old is
    // re-registered and no automatic remote request is issued.
    std::thread::sleep(Duration::from_millis(120));
    let activity_a = |s: &TestSshServer| {
        let snap = s.snapshot();
        (
            snap.auth_attempts,
            snap.auth_successes,
            snap.channel_opens,
            snap.pty_requests,
            snap.shell_requests,
            snap.exec_requests,
        )
    };
    let before_a = activity_a(&server_a);
    let before_b = activity_a(&server_b);
    let mut restarted = Ui::new_at(data_dir.path());
    for _ in 0..40 {
        restarted.tick(vec![]);
        std::thread::sleep(Duration::from_millis(8));
    }
    restarted.settle();
    assert!(
        restarted.app.background_operation_ledger().is_empty(),
        "same-dir restart must not re-register old tasks: {:?}",
        restarted
            .app
            .background_operation_ledger()
            .iter()
            .map(|op| (op.kind, op.workspace_id.clone(), op.state))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        activity_a(&server_a),
        before_a,
        "same-dir restart must not auto-issue any remote request to A"
    );
    assert_eq!(
        activity_a(&server_b),
        before_b,
        "same-dir restart must not auto-issue any remote request to B"
    );
    assert!(restarted
        .app
        .background_operation_ledger()
        .iter()
        .all(|op| op.state != TaskState::Running));
}

#[test]
fn stale_credential_load_result_cannot_settle_the_active_load_or_fill_wrong_target() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let secret = "t11-credential-secret";
    let server = TestSshServer::start(ServerConfig {
        password: secret.into(),
        ..Default::default()
    });
    let (mut u, host_id, reference) = Ui::new_with_saved_host("t11-cred", server.port, secret);
    // H5 server-overview row has the real 连接 action directly. Click that
    // recorded button once, without settling, so this test can inspect the
    // owned CredentialLoad before poll_real_ssh applies the worker result.
    let pos = u.rect(&format!("ssh.host.connect:{host_id}")).center();
    // Click once and inspect before the next poll_real_ssh: the real Load result
    // is already queued by the worker but not yet applied by the app.
    u.tick(vec![Event::PointerMoved(pos)]);
    for pressed in [true, false] {
        u.tick(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: Btn::Primary,
                pressed,
                modifiers: Mods::default(),
            },
        ]);
    }
    let load = u
        .app
        .background_operation_ledger()
        .iter()
        .find(|op| {
            op.kind == BackgroundOperationKind::CredentialLoad && op.state == TaskState::Running
        })
        .cloned()
        .expect("saved credential load must be owned before its result arrives");
    assert_eq!(load.workspace_id, wid(&host_id));
    assert_eq!(load.generation, gen(1));
    let good_request = load.request_id.expect("load request id").get();
    let wrong_request = if good_request == u64::MAX {
        good_request - 1
    } else {
        good_request + 1
    };
    let ctx = u.ctx.clone();

    // A result carrying another request id is not this prompt's identity: it
    // must neither settle the active load nor submit a wrong-target secret.
    u.app.apply_credential_result(
        &ctx,
        CredentialResult::Loaded {
            request_id: wrong_request,
            host_id: host_id.clone(),
            reference: reference.clone(),
            result: Ok(Some(Zeroizing::new("WRONG-TARGET-SECRET".to_string()))),
        },
    );
    assert_eq!(
        state(u.app.background_operation_ledger(), &load.operation_id),
        TaskState::Running
    );
    assert_eq!(server.snapshot().shell_requests, 0);

    // The matching request id result settles the exact OperationId and starts
    // the real connection; the proof is a real shell request on the test server.
    u.app.apply_credential_result(
        &ctx,
        CredentialResult::Loaded {
            request_id: good_request,
            host_id: host_id.clone(),
            reference: reference.clone(),
            result: Ok(Some(Zeroizing::new(secret.to_string()))),
        },
    );
    assert_eq!(
        state(u.app.background_operation_ledger(), &load.operation_id),
        TaskState::Succeeded
    );
    u.pump(8, |ui| ui.visible("首次连接：确认主机密钥"));
    u.left("接受并继续");
    u.pump_server(8, || server.snapshot().shell_requests > 0);
    u.pump(8, |ui| ui.has("终端 1"));
    assert_eq!(server.snapshot().shell_requests, 1);

    // A duplicate late Load result for the already-succeeded identity is ignored.
    u.app.apply_credential_result(
        &ctx,
        CredentialResult::Loaded {
            request_id: good_request,
            host_id: host_id.clone(),
            reference: reference.clone(),
            result: Ok(Some(Zeroizing::new("WRONG-TARGET-SECRET".to_string()))),
        },
    );
    assert_eq!(
        state(u.app.background_operation_ledger(), &load.operation_id),
        TaskState::Succeeded
    );
    delete_secret(&reference).ok();
}

#[test]
fn interrupted_credential_delete_late_worker_receipt_settles_once_without_success() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let server = TestSshServer::start(ServerConfig::default());
    let mut u = Ui::new_with_hosts(&[("t11-del", server.port)]);
    u.click_tree_host("t11-del");
    login_host(&mut u, &server, "test-secret");
    let host = host_id(&u, "t11-del");
    let old_ref = credential_ref("normal", &host, "public_key");
    let new_ref = credential_ref("normal", &host, "password");

    // Seed the old reference in the same store, reload the app config, then feed
    // the exact CredentialSaved event shape. It opens the real independent
    // old-credential delete confirmation bound to this workspace/generation.
    {
        let mut store = Store::open(&u.run.db_path, Profile::Normal).unwrap();
        let mut config = store.load_config().unwrap();
        let saved = config
            .ssh_hosts
            .iter_mut()
            .find(|candidate| candidate.id == host)
            .expect("seeded host");
        saved.credential_ref = Some(old_ref.clone());
        store.save_config(&config).unwrap();
    }
    u.app
        .sync_config_from_store()
        .expect("reload seeded old ref");
    let ctx = u.ctx.clone();
    u.app.apply_ssh_event(
        &ctx,
        SshEvent::CredentialSaved {
            host_id: host.clone(),
            generation: 1,
            credential_ref: new_ref.clone(),
        },
    );
    u.pump(4, |ui| ui.visible("旧凭据仍保存在系统凭据库"));
    let binding = u
        .app
        .pending_old_credential_binding()
        .expect("old credential delete binding");
    let confirm_pos = u.find("确认删除旧凭据");
    // Confirm in one update only: the real CredentialWorker command is sent,
    // the pending wait + active ledger record exist, but its result has not
    // been polled/applied yet.
    u.click_no_settle(confirm_pos, Btn::Primary);
    let delete_record = u
        .app
        .background_operation_ledger()
        .iter()
        .find(|op| {
            op.kind == BackgroundOperationKind::CredentialDelete && op.state == TaskState::Running
        })
        .cloned()
        .expect("credential delete must have an active ownership record");
    let request_id = delete_record.request_id.expect("request id").get();
    assert_eq!(
        delete_record.workspace_id,
        wid(&host),
        "the pending delete belongs to the real workspace id"
    );
    assert_eq!(delete_record.generation, gen(1));
    assert_eq!(
        u.app.pending_credential_delete_request_ids(),
        vec![request_id]
    );
    assert_eq!(
        u.app.old_credential_submission_state(&binding),
        Some(OperationState::Running {
            past_cancel_boundary: false
        })
    );

    // Interrupt the connection before any poll consumes the worker result. The
    // ledger record for this generation becomes Failed.
    u.app.apply_ssh_event(
        &ctx,
        SshEvent::Status {
            host_id: host.clone(),
            generation: 1,
            status: SshStatus::Interrupted {
                reason: "test interruption before credential delete receipt".to_string(),
            },
        },
    );
    assert_eq!(
        state(
            u.app.background_operation_ledger(),
            &delete_record.operation_id
        ),
        TaskState::Failed
    );

    // Next polls receive the real CredentialWorker Deleted result carrying the
    // matching request id. The inactive/failed record must still settle the
    // pending wait exactly once, as Unknown (never success).
    u.pump(8, |ui| {
        ui.app
            .old_credential_submission_state(&binding)
            .is_some_and(|state| state.is_finished())
    });
    assert_eq!(
        u.app.old_credential_submission_state(&binding),
        Some(OperationState::Unknown),
        "a late matching receipt after interruption is OutcomeUnknown, not success"
    );
    assert!(
        u.app.pending_credential_delete_request_ids().is_empty(),
        "the pending credential delete must be cleared"
    );
    assert_ne!(
        state(
            u.app.background_operation_ledger(),
            &delete_record.operation_id
        ),
        TaskState::Succeeded
    );
    assert!(
        !u.labels
            .iter()
            .any(|(text, _)| text.contains("已从系统凭据库删除保存的凭据")),
        "the late receipt must not show a deletion-success notice: {:?}",
        u.labels.iter().rev().take(30).collect::<Vec<_>>()
    );
    assert!(
        u.has("结果未知") || u.has("核对系统凭据库"),
        "a truthful unknown-outcome notice should be shown: {:?}",
        u.labels.iter().rev().take(30).collect::<Vec<_>>()
    );

    // The same matching receipt delivered again is a no-op: pending stays empty
    // and the gate stays at the same terminal state.
    u.app.apply_credential_result(
        &ctx,
        CredentialResult::Deleted {
            request_id,
            host_id: host.clone(),
            reference: old_ref.clone(),
            result: Ok(()),
        },
    );
    assert_eq!(
        u.app.old_credential_submission_state(&binding),
        Some(OperationState::Unknown)
    );
    assert!(u.app.pending_credential_delete_request_ids().is_empty());

    // Normal UI operations still work after the interrupted deletion: the real
    // reconnect entry opens its login prompt (does not stay wedged on the gate).
    u.pump(6, |ui| ui.visible("重连 / 重新登录"));
    u.left("重连 / 重新登录");
    u.pump(6, |ui| ui.has("SSH 登录"));
}

#[test]
fn independent_workspace_pending_delete_and_close_are_isolated_from_original_connection() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let server = TestSshServer::start(ServerConfig {
        max_sessions: 1,
        ..Default::default()
    });
    let mut u = Ui::new_with_hosts(&[("t11-ind", server.port)]);
    u.click_tree_host("t11-ind");
    login_host(&mut u, &server, "test-secret");
    let config_host = host_id(&u, "t11-ind");
    let original = wid(&config_host);
    let auth_before = server.snapshot().auth_successes;
    assert_eq!(auth_before, 1);

    // The real session-limit rejection exposes the explicit independent entry.
    u.click_key("terminal.tab.new");
    u.pump_server(6, || server.snapshot().channel_rejections >= 1);
    u.pump(5, |ui| ui.visible("另开独立连接…"));
    u.left("另开独立连接…");
    u.pump(6, |ui| ui.has("独立连接 1"));
    u.pump(6, |ui| ui.visible("输入 SSH 口令"));
    u.left("输入 SSH 口令");
    u.text("test-secret");
    u.left("连接");
    u.pump_server(8, || server.snapshot().auth_successes == auth_before + 1);
    let independent_id = format!("{}#independent-1", config_host);
    let independent = wid(&independent_id);
    u.pump(8, |ui| {
        ui.app.background_operation_ledger().iter().any(|op| {
            &op.workspace_id == &independent
                && op.kind == BackgroundOperationKind::TerminalStream
                && op.state == TaskState::Running
        })
    });
    let (original_stream, independent_stream) = {
        let ledger = u.app.background_operation_ledger();
        let find = |workspace: &WorkspaceId| {
            ledger
                .iter()
                .find(|op| {
                    &op.workspace_id == workspace
                        && op.kind == BackgroundOperationKind::TerminalStream
                        && op.state == TaskState::Running
                })
                .cloned()
                .expect("running terminal stream")
        };
        (find(&original), find(&independent))
    };
    assert_ne!(
        original_stream.operation_id,
        independent_stream.operation_id
    );
    assert_eq!(original_stream.generation, gen(1));
    assert_eq!(independent_stream.generation, gen(1));

    // Topbar resolves the independent runtime id back to its config host NAME
    // (H5 switcher is exactly dev@t11-ind); footer owns the live connected
    // state + address:port status, never the legacy suffix or state chip.
    u.settle();
    u.assert_connected_chrome("t11-ind", server.port);
    assert!(!u.has("尚未添加主机"));

    // Open the real old-credential delete confirmation for the INDEPENDENT workspace.
    let old_ref = credential_ref("normal", &config_host, "public_key");
    let new_ref = credential_ref("normal", &config_host, "password");
    {
        let mut store = Store::open(&u.run.db_path, Profile::Normal).unwrap();
        let mut config = store.load_config().unwrap();
        let saved = config
            .ssh_hosts
            .iter_mut()
            .find(|candidate| candidate.id == config_host)
            .expect("seeded host");
        saved.credential_ref = Some(old_ref.clone());
        store.save_config(&config).unwrap();
    }
    u.app
        .sync_config_from_store()
        .expect("reload seeded old ref");
    let ctx = u.ctx.clone();
    u.app.apply_ssh_event(
        &ctx,
        SshEvent::CredentialSaved {
            host_id: independent_id.clone(),
            generation: 1,
            credential_ref: new_ref.clone(),
        },
    );
    u.pump(4, |ui| ui.visible("旧凭据仍保存在系统凭据库"));
    let binding = u
        .app
        .pending_old_credential_binding()
        .expect("independent old credential binding");
    u.click_no_settle(u.find("确认删除旧凭据"), Btn::Primary);
    let delete_record = u
        .app
        .background_operation_ledger()
        .iter()
        .find(|op| {
            op.kind == BackgroundOperationKind::CredentialDelete && op.state == TaskState::Running
        })
        .cloned()
        .expect("independent credential delete record");
    let request_id = delete_record.request_id.expect("request id").get();
    assert_eq!(
        delete_record.workspace_id, independent,
        "the ledger record is owned by the independent workspace id"
    );
    assert_eq!(delete_record.generation, gen(1));
    assert_eq!(
        u.app.pending_credential_delete_request_ids(),
        vec![request_id]
    );

    // Close the ORIGINAL workspace first. Its own ledger records go; the
    // independent workspace's pending wait, gate and ledger stay untouched.
    assert!(u.app.close_real_workspace_for_generation(&config_host, 1));
    {
        let ledger = u.app.background_operation_ledger();
        assert!(ledger.operations_for_workspace(&original).is_empty());
        assert!(ledger
            .operations_for_workspace(&independent)
            .iter()
            .any(|op| { op.operation_id == delete_record.operation_id && op.is_active() }));
        assert!(ledger
            .operations_for_workspace(&independent)
            .iter()
            .any(|op| { op.operation_id == independent_stream.operation_id && op.is_active() }));
    }
    assert_eq!(
        u.app.pending_credential_delete_request_ids(),
        vec![request_id],
        "closing the original connection must not clear the independent pending delete"
    );
    assert_eq!(
        u.app.old_credential_submission_state(&binding),
        Some(OperationState::Running {
            past_cancel_boundary: false
        }),
        "the independent delete gate must still be running after closing the original"
    );

    // Now close the INDEPENDENT workspace: only its own pending/ledger records
    // are released and the gate settles once as outcome-unknown, not success.
    assert!(u
        .app
        .close_real_workspace_for_generation(&independent_id, 1));
    assert!(u
        .app
        .background_operation_ledger()
        .operations_for_workspace(&independent)
        .is_empty());
    assert!(u.app.pending_credential_delete_request_ids().is_empty());
    assert_eq!(
        u.app.old_credential_submission_state(&binding),
        Some(OperationState::Unknown)
    );
    u.pump(6, |ui| {
        ui.app.old_credential_submission_state(&binding) == Some(OperationState::Unknown)
    });
    assert_eq!(
        u.app.old_credential_submission_state(&binding),
        Some(OperationState::Unknown),
        "the late worker receipt must not turn closed pending into success"
    );
    assert!(u
        .app
        .background_operation_ledger()
        .iter()
        .all(|op| op.state != TaskState::Running));
    assert!(!u
        .labels
        .iter()
        .any(|(text, _)| text.contains("已从系统凭据库删除保存的凭据")));

    // No live workspace remains: H5 returns to the server overview (not the old
    // host card / onboarding). Catalog topbar intentionally has no hostSwitcher;
    // the footer still owns disconnected state + selected config address:port.
    u.pump(6, |ui| {
        ui.visible("SSH 服务器") && ui.visible("显示 1 / 1 台")
    });
    u.assert_server_overview_after_close(1);
}
