//! M1 third-round T11: MonitorRefresh + credential ownership and the real
//! user-facing close-workspace entry.
//!
//! The UI test drives the real egui `TermPierApp::update` loop against two
//! in-process SSH test servers. It opens A and B, starts an in-flight monitor
//! refresh on A, switches to B, and closes A from A's host-row menu (or the
//! active workspace header). It then reopens/reconnects A and proves that a
//! stale generation can never update B or a reopened A.

mod b02_support;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::App;
use egui::{pos2, vec2, Context, Event, Key, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use tempfile::TempDir;
use termpier::app::TermPierApp;
use termpier::cli::{CliOptions, RunConfig};
use termpier::config::ConfigState;
use termpier::credentials::{
    credential_ref, delete_secret, save_secret, CredentialCommand, CredentialResult,
    CredentialWorker,
};
use termpier::m1::actions::{ActionResultKind, ActionTrigger};
use termpier::m1::ids::{ConnectionGeneration, OperationId, RequestId, WorkspaceId};
use termpier::m1::lifecycle::TaskState;
use termpier::m1::task_ownership::{
    BackgroundOperationKind, OperationCancelOutcome, OperationKey, OperationLedger,
    CREDENTIAL_PROBE_SCOPE,
};
use termpier::model::{EnvTag, SshHostDraft};
use termpier::monitor::{MonitorFastData, MonitorUpdateState};
use termpier::shortcuts::action_ids;
use termpier::ssh::SshEvent;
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
    _dir: TempDir,
}

impl Ui {
    fn new() -> Self {
        Self::new_with_hosts(&[])
    }

    fn new_with_hosts(hosts: &[(&str, u16)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let run = RunConfig::from_options(&CliOptions {
            demo: false,
            data_dir: Some(dir.path().into()),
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
            _dir: dir,
        };
        ui.settle();
        ui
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
            _dir: dir,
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

    fn click_tree_host(&mut self, name: &str) {
        if let Some(pos) = self
            .labels
            .iter()
            .rev()
            .find(|(text, pos)| text == name && pos.x < 340.0)
            .map(|(_, pos)| *pos)
        {
            self.click(pos, Btn::Primary);
            self.settle();
            return;
        }
        // While a workspace is active the left panel shows its files instead of
        // the host tree; choose the target through the real top host switcher.
        let switcher = self
            .labels
            .iter()
            .rev()
            .find(|(text, _)| text.contains('▾'))
            .unwrap_or_else(|| {
                panic!(
                    "missing host switcher; visible: {:?}",
                    self.labels.iter().rev().take(25).collect::<Vec<_>>()
                )
            })
            .1;
        self.click(switcher, Btn::Primary);
        self.tick(vec![]);
        let pos = self
            .labels
            .iter()
            .rev()
            .find(|(text, _)| text == name)
            .unwrap_or_else(|| {
                panic!(
                    "missing switcher host label {name}; visible: {:?}",
                    self.labels.iter().rev().take(40).collect::<Vec<_>>()
                )
            })
            .1;
        self.click(pos, Btn::Primary);
        self.settle();
    }

    fn right_click_tree_host(&mut self, name: &str) {
        let pos = match self
            .labels
            .iter()
            .rev()
            .find(|(text, pos)| text == name && pos.x < 340.0)
            .map(|(_, pos)| *pos)
        {
            Some(pos) => pos,
            None => {
                // Open the host switcher (it host the same ui_ssh_tree rows and
                // their right-click / ⋯ SshHostRow management menu).
                let switcher = self
                    .labels
                    .iter()
                    .rev()
                    .find(|(text, _)| text.contains('▾'))
                    .unwrap_or_else(|| {
                        panic!(
                            "missing host switcher; visible: {:?}",
                            self.labels.iter().rev().take(25).collect::<Vec<_>>()
                        )
                    })
                    .1;
                self.click(switcher, Btn::Primary);
                self.tick(vec![]);
                self.labels
                    .iter()
                    .rev()
                    .find(|(text, _)| text == name)
                    .unwrap_or_else(|| {
                        panic!(
                            "missing switcher host label {name}; visible: {:?}",
                            self.labels.iter().rev().take(40).collect::<Vec<_>>()
                        )
                    })
                    .1
            }
        };
        self.click(pos, Btn::Secondary);
        self.tick(vec![]);
    }

    fn menu_item(&mut self, label: &str) {
        let pos = self
            .labels
            .iter()
            .rev()
            .find(|(text, pos)| text == label && pos.x < 600.0)
            .unwrap_or_else(|| {
                panic!(
                    "missing left-side menu label {label}; visible tail: {:?}",
                    self.labels.iter().rev().take(25).collect::<Vec<_>>()
                )
            })
            .1;
        self.click(pos, Btn::Primary);
    }

    fn header_button(&mut self, label: &str) {
        let pos = self
            .labels
            .iter()
            .rev()
            .find(|(text, pos)| text == label && pos.x > 600.0)
            .unwrap_or_else(|| {
                panic!(
                    "missing header button {label}; visible tail: {:?}",
                    self.labels.iter().rev().take(25).collect::<Vec<_>>()
                )
            })
            .1;
        self.click(pos, Btn::Primary);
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
    u.left("连接…");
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
    let mut u = Ui::new_with_hosts(&[("t11-a", server_a.port), ("t11-b", server_b.port)]);

    // Open A through the real dialogs; its workspace owns Connect, the initial
    // terminal, the long-lived TerminalStream and the app-global credential probe.
    u.click_tree_host("t11-a");
    u.pump(5, |ui| ui.visible("连接…"));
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

    // Open B on its own server, then return to A to start a delayed refresh.
    u.click_tree_host("t11-b");
    u.pump(5, |ui| ui.visible("连接…"));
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
    u.pump(8, |ui| ui.has("实时 Linux 监控") && ui.visible("刷新采样"));
    fixture_a.slow_stat.store(true, Ordering::SeqCst);
    u.left("刷新采样");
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
    u.pump(4, |ui| {
        ui.labels
            .iter()
            .any(|(text, pos)| text == "关闭工作区" && pos.x < 340.0)
    });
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
    u.pump(4, |ui| {
        ui.labels
            .iter()
            .any(|(text, pos)| text == "关闭工作区" && pos.x < 340.0)
    });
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

    // Reopen A: the generation watermark makes it generation 2, never reusing 1.
    fixture_a.slow_stat.store(false, Ordering::SeqCst);
    u.click_tree_host("t11-a");
    u.pump(6, |ui| ui.visible("连接…"));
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
    u.pump(8, |ui| ui.has("实时 Linux 监控") && ui.visible("刷新采样"));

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
    u.left("刷新采样");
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
    u.left("刷新采样");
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

    // Active A now offers the header button. It dispatches action workspace.close
    // with the captured generation and releases all of A's records.
    u.header_button("关闭工作区");
    u.pump(6, |ui| {
        ui.app
            .background_operation_ledger()
            .operations_for_workspace(&a)
            .is_empty()
    });
    {
        let last = u.app.action_dispatch_log().last().expect("dispatch log");
        assert_eq!(last.action.as_str(), action_ids::WORKSPACE_CLOSE);
        assert_eq!(last.trigger, ActionTrigger::Button);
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
    // it is idempotent. A fresh app has no old operations to replay.
    u.app.shutdown_real_background_work();
    assert!(u.app.background_operation_ledger().is_empty());
    u.app.shutdown_real_background_work();
    assert!(u.app.background_operation_ledger().is_empty());
    drop(u);
    let fresh = Ui::new();
    assert!(fresh.app.background_operation_ledger().is_empty());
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
    u.click_tree_host("t11-cred");
    u.pump(5, |ui| ui.visible("连接…"));
    let pos = u.find("连接…");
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
