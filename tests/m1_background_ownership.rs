//! M1-T11 focused tests: real background operation ownership.
//!
//! These tests cover the typed ownership ledger used by the real SSH paths and
//! its integration with `Runtime` close/reconnect bookkeeping. The ledger is
//! keyed only by explicit OperationId/WorkspaceId/ConnectionGeneration and the
//! worker correlation id: no test (and no lookup) consults an active tab or a
//! display name.

use std::time::{Duration, Instant};

use termpier::m1::ids::{ChannelId, ConnectionGeneration, OperationId, RequestId, WorkspaceId};
use termpier::m1::lifecycle::TaskState;
use termpier::m1::task_ownership::{
    BackgroundOperationKind, OperationCancelOutcome, OperationKey, OperationLedger,
    OwnershipCloseReport,
};
use termpier::workspace::{Runtime, WorkspaceSeed};

fn wid(host: &str) -> WorkspaceId {
    WorkspaceId::new(host).unwrap()
}

fn generation(value: u64) -> ConnectionGeneration {
    ConnectionGeneration::new(value).unwrap()
}

fn channel(id: &str) -> ChannelId {
    ChannelId::new(id).unwrap()
}

fn key(host: &str, generation: u64, request: u64) -> OperationKey {
    OperationKey::request(host, generation, request).unwrap()
}

fn generation_key(host: &str, generation: u64) -> OperationKey {
    OperationKey::generation(host, generation).unwrap()
}

fn seed(host: &str) -> WorkspaceSeed {
    WorkspaceSeed {
        host_id: host.into(),
        home_dir: "/srv".into(),
        username: "dev".into(),
        hostname: "same-display-name".into(),
        banner: vec![],
    }
}

fn state(ledger: &OperationLedger, operation: &OperationId) -> TaskState {
    ledger.get(operation).expect("operation record").state
}

#[test]
fn operation_record_carries_typed_owner_generation_request_kind_and_channel() {
    let mut ledger = OperationLedger::new();
    assert!(ledger.is_empty());
    assert_eq!(ledger.len(), 0);

    let transfer = ledger.begin(key("A", 1, 10), BackgroundOperationKind::SftpTransfer, None);
    let record = ledger.get(&transfer).unwrap();
    assert_eq!(record.operation_id, transfer);
    assert_eq!(record.workspace_id, wid("A"));
    assert_eq!(record.generation, generation(1));
    assert_eq!(record.request_id, Some(RequestId::new(10).unwrap()));
    assert_eq!(record.kind, BackgroundOperationKind::SftpTransfer);
    assert_eq!(record.channel_id, None);
    assert_eq!(record.state, TaskState::Running);
    assert!(record.is_active());
    assert_eq!(ledger.len(), 1);
    assert!(!ledger.is_empty());

    // An OperationId is only found through its exact key and kind.
    assert_eq!(
        ledger.active_request_id(&key("A", 1, 10), BackgroundOperationKind::SftpTransfer),
        Some(transfer.clone())
    );
    assert_eq!(
        ledger.active_request_id(&key("A", 2, 10), BackgroundOperationKind::SftpTransfer),
        None
    );
    assert_eq!(
        ledger.active_request_id(&key("B", 1, 10), BackgroundOperationKind::SftpTransfer),
        None
    );
    assert_eq!(
        ledger.active_request_id(&key("A", 1, 10), BackgroundOperationKind::SftpDelete),
        None
    );
    assert!(ledger.is_request_active(&key("A", 1, 10), BackgroundOperationKind::SftpTransfer));

    // Generation-scoped subscription records have no worker request id.
    let subscription = ledger.begin(
        generation_key("A", 1),
        BackgroundOperationKind::MonitorSubscription,
        None,
    );
    let subscription_record = ledger.get(&subscription).unwrap();
    assert_eq!(subscription_record.request_id, None);
    assert_eq!(subscription_record.workspace_id, wid("A"));
    assert_eq!(subscription_record.generation, generation(1));
    assert_eq!(
        ledger.active_request_id(
            &generation_key("A", 1),
            BackgroundOperationKind::MonitorSubscription
        ),
        Some(subscription.clone())
    );
    assert_eq!(
        ledger.active_request_id(
            &key("A", 1, 10),
            BackgroundOperationKind::MonitorSubscription
        ),
        None,
        "a request-keyed lookup must not match a request-less subscription"
    );
    assert_eq!(ledger.operations_for_workspace(&wid("A")).len(), 2);
    assert_eq!(
        ledger
            .operations_for_generation(&wid("A"), generation(1))
            .len(),
        2
    );
    assert_eq!(
        ledger
            .operations_for_generation(&wid("A"), generation(2))
            .len(),
        0
    );
    assert!(ledger.operations_for_workspace(&wid("B")).is_empty());
}

#[test]
fn cancel_only_affects_the_addressed_operation_and_never_claims_unsupported_cancel() {
    let mut ledger = OperationLedger::new();
    let transfer1 = ledger.begin(key("A", 1, 1), BackgroundOperationKind::SftpTransfer, None);
    let transfer2 = ledger.begin(key("A", 1, 2), BackgroundOperationKind::SftpTransfer, None);
    let delete = ledger.begin(key("A", 1, 3), BackgroundOperationKind::SftpDelete, None);
    let log = ledger.begin(key("B", 1, 4), BackgroundOperationKind::MonitorLog, None);
    let list = ledger.begin(key("A", 1, 5), BackgroundOperationKind::SftpList, None);
    let save = ledger.begin(key("A", 1, 6), BackgroundOperationKind::SftpSaveText, None);
    let signal = ledger.begin(key("A", 1, 7), BackgroundOperationKind::MonitorSignal, None);
    let mutation = ledger.begin(
        key("A", 1, 8),
        BackgroundOperationKind::SftpFsMutation,
        None,
    );
    assert!(ledger.mark_past_cancel_boundary(&save));
    assert!(ledger.mark_past_cancel_boundary(&signal));
    assert!(ledger.mark_past_cancel_boundary(&mutation));
    assert!(!ledger.mark_past_cancel_boundary(&save));
    assert_eq!(state(&ledger, &save), TaskState::PastCancelBoundary);

    // Cancelling transfer1 changes only transfer1.
    assert_eq!(ledger.cancel(&transfer1), OperationCancelOutcome::Cancelled);
    assert_eq!(state(&ledger, &transfer1), TaskState::Cancelled);
    assert_eq!(state(&ledger, &transfer2), TaskState::Running);
    assert_eq!(state(&ledger, &delete), TaskState::Running);
    assert_eq!(state(&ledger, &log), TaskState::Running);
    assert_eq!(state(&ledger, &list), TaskState::Running);
    assert_eq!(
        ledger.cancel(&transfer1),
        OperationCancelOutcome::AlreadyTerminal(TaskState::Cancelled)
    );

    // Kinds with a worker cancel command can be cancelled, one id at a time.
    assert_eq!(ledger.cancel(&delete), OperationCancelOutcome::Cancelled);
    assert_eq!(ledger.cancel(&log), OperationCancelOutcome::Cancelled);
    assert_eq!(state(&ledger, &delete), TaskState::Cancelled);
    assert_eq!(state(&ledger, &log), TaskState::Cancelled);
    assert_eq!(state(&ledger, &transfer2), TaskState::Running);

    // Running kinds without a worker cancel command are not pretended cancelled.
    assert_eq!(ledger.cancel(&list), OperationCancelOutcome::NotCancellable);
    assert_eq!(state(&ledger, &list), TaskState::Running);
    // Irreversible writes report their boundary instead of changing state.
    assert_eq!(
        ledger.cancel(&save),
        OperationCancelOutcome::PastCancelBoundary
    );
    assert_eq!(
        ledger.cancel(&signal),
        OperationCancelOutcome::PastCancelBoundary
    );
    assert_eq!(
        ledger.cancel(&mutation),
        OperationCancelOutcome::PastCancelBoundary
    );
    assert_eq!(state(&ledger, &save), TaskState::PastCancelBoundary);
    assert_eq!(
        ledger.cancel(&OperationId::new("missing-op").unwrap()),
        OperationCancelOutcome::NotFound
    );

    // A cancelled record is never overwritten by a late success; the sibling
    // transfer still settles independently.
    assert!(!ledger.finish(&transfer1, true));
    assert_eq!(state(&ledger, &transfer1), TaskState::Cancelled);
    assert!(ledger.finish(&transfer2, true));
    assert_eq!(state(&ledger, &transfer2), TaskState::Succeeded);
    assert_eq!(
        ledger.cancel(&transfer2),
        OperationCancelOutcome::AlreadyTerminal(TaskState::Succeeded)
    );
}

#[test]
fn settlement_matches_exact_workspace_generation_request_and_kind() {
    let mut ledger = OperationLedger::new();
    let a = ledger.begin(key("A", 1, 7), BackgroundOperationKind::SftpList, None);
    let b = ledger.begin(key("B", 1, 7), BackgroundOperationKind::SftpList, None);
    assert_eq!(
        ledger.finish_request(&key("A", 2, 7), BackgroundOperationKind::SftpList, true),
        None,
        "the same workspace at another generation is not the owner"
    );
    assert_eq!(
        ledger.finish_request(&key("A", 1, 8), BackgroundOperationKind::SftpList, true),
        None,
        "another request id is not the owner"
    );
    assert_eq!(
        ledger.finish_request(&key("A", 1, 7), BackgroundOperationKind::SftpTransfer, true),
        None,
        "another kind is not the owner"
    );
    assert_eq!(state(&ledger, &a), TaskState::Running);
    assert_eq!(state(&ledger, &b), TaskState::Running);

    assert_eq!(
        ledger.finish_request(&key("A", 1, 7), BackgroundOperationKind::SftpList, true),
        Some(a.clone())
    );
    assert_eq!(state(&ledger, &a), TaskState::Succeeded);
    assert_eq!(state(&ledger, &b), TaskState::Running);
    assert_eq!(
        ledger.finish_request(&key("A", 1, 7), BackgroundOperationKind::SftpList, false),
        None,
        "an already settled record is not overwritten"
    );
    assert_eq!(
        ledger.finish_request(&key("B", 1, 7), BackgroundOperationKind::SftpList, false),
        Some(b.clone())
    );
    assert_eq!(state(&ledger, &b), TaskState::Failed);

    // Connect and the initial terminal open share the numeric request id but
    // stay distinct typed records; a kind-targeted settle touches only one.
    let connect = ledger.begin(key("C", 1, 9), BackgroundOperationKind::Connect, None);
    let open = ledger.begin(key("C", 1, 9), BackgroundOperationKind::OpenTerminal, None);
    assert_eq!(
        ledger.finish_request(&key("C", 1, 9), BackgroundOperationKind::Connect, true),
        Some(connect.clone())
    );
    assert_eq!(state(&ledger, &open), TaskState::Running);
    assert_eq!(
        ledger.finish_request_any(&key("C", 1, 9), false),
        vec![open.clone()]
    );
    assert_eq!(state(&ledger, &open), TaskState::Failed);
    assert_eq!(
        ledger.finish_request_any(&key("C", 1, 9), true),
        Vec::<OperationId>::new()
    );

    // Terminal stream settlement is bound to its channel id.
    let first = ledger.begin(
        key("A", 1, 20),
        BackgroundOperationKind::TerminalStream,
        Some(channel("chan-1")),
    );
    let second = ledger.begin(
        key("A", 1, 21),
        BackgroundOperationKind::TerminalStream,
        Some(channel("chan-2")),
    );
    assert_eq!(
        ledger.finish_channel(
            &wid("A"),
            &channel("chan-2"),
            BackgroundOperationKind::TerminalStream,
            true
        ),
        Some(second.clone())
    );
    assert_eq!(state(&ledger, &second), TaskState::Succeeded);
    assert_eq!(state(&ledger, &first), TaskState::Running);
}

#[test]
fn generation_loss_and_invalidation_are_scoped_to_workspace_and_generation() {
    let mut ledger = OperationLedger::new();
    let a1_transfer = ledger.begin(key("A", 1, 10), BackgroundOperationKind::SftpTransfer, None);
    let a1_terminal = ledger.begin(
        key("A", 1, 11),
        BackgroundOperationKind::TerminalStream,
        Some(channel("chan-a1")),
    );
    let a1_save = ledger.begin(key("A", 1, 12), BackgroundOperationKind::SftpSaveText, None);
    assert!(ledger.mark_past_cancel_boundary(&a1_save));
    let a2_transfer = ledger.begin(key("A", 2, 20), BackgroundOperationKind::SftpTransfer, None);
    let b1_transfer = ledger.begin(key("B", 1, 30), BackgroundOperationKind::SftpTransfer, None);

    assert_eq!(ledger.fail_generation(&wid("A"), generation(1)), 3);
    assert_eq!(state(&ledger, &a1_transfer), TaskState::Failed);
    assert_eq!(state(&ledger, &a1_terminal), TaskState::Failed);
    assert_eq!(state(&ledger, &a1_save), TaskState::Failed);
    assert_eq!(state(&ledger, &a2_transfer), TaskState::Running);
    assert_eq!(state(&ledger, &b1_transfer), TaskState::Running);
    assert_eq!(ledger.fail_generation(&wid("A"), generation(1)), 0);
    assert!(
        !ledger.finish(&a1_transfer, true),
        "failed work is never replayed as success"
    );

    let mut ledger = OperationLedger::new();
    let old = ledger.begin(key("A", 1, 1), BackgroundOperationKind::SftpTransfer, None);
    let current = ledger.begin(key("A", 2, 2), BackgroundOperationKind::SftpTransfer, None);
    let other = ledger.begin(key("B", 1, 3), BackgroundOperationKind::SftpTransfer, None);
    let already_done = ledger.begin(key("A", 1, 4), BackgroundOperationKind::SftpTransfer, None);
    assert!(ledger.finish(&already_done, true));
    assert_eq!(
        ledger.invalidate_generations_before(&wid("A"), generation(2)),
        1
    );
    assert_eq!(state(&ledger, &old), TaskState::Failed);
    assert_eq!(state(&ledger, &already_done), TaskState::Succeeded);
    assert_eq!(state(&ledger, &current), TaskState::Running);
    assert_eq!(state(&ledger, &other), TaskState::Running);
    assert_eq!(
        ledger.invalidate_generations_before(&wid("A"), generation(1)),
        0
    );
}

#[test]
fn closing_terminal_releases_only_its_channel_records() {
    let mut ledger = OperationLedger::new();
    let pending_open = ledger.begin(
        key("A", 1, 1),
        BackgroundOperationKind::OpenTerminal,
        Some(channel("chan-1")),
    );
    let stream1 = ledger.begin(
        key("A", 1, 1),
        BackgroundOperationKind::TerminalStream,
        Some(channel("chan-1")),
    );
    let stream2 = ledger.begin(
        key("A", 1, 2),
        BackgroundOperationKind::TerminalStream,
        Some(channel("chan-2")),
    );
    let transfer = ledger.begin(key("A", 1, 3), BackgroundOperationKind::SftpTransfer, None);
    let b_stream = ledger.begin(
        key("B", 1, 1),
        BackgroundOperationKind::TerminalStream,
        Some(channel("chan-b")),
    );

    let report = ledger.close_terminal(&wid("A"), &channel("chan-1"));
    assert_eq!(
        report,
        OwnershipCloseReport {
            cancelled: 2,
            past_boundary: 0,
            removed: 2,
        }
    );
    assert!(ledger.get(&pending_open).is_none());
    assert!(ledger.get(&stream1).is_none());
    assert_eq!(state(&ledger, &stream2), TaskState::Running);
    assert_eq!(state(&ledger, &transfer), TaskState::Running);
    assert_eq!(state(&ledger, &b_stream), TaskState::Running);
    assert_eq!(ledger.len(), 3);

    // A wrong workspace with the same channel token cannot close A's records.
    assert_eq!(
        ledger.close_terminal(&wid("B"), &channel("chan-2")),
        OwnershipCloseReport::default()
    );
    assert_eq!(state(&ledger, &stream2), TaskState::Running);
    assert_eq!(state(&ledger, &b_stream), TaskState::Running);
}

#[test]
fn closing_workspace_releases_only_its_records_and_reports_the_cancel_boundary() {
    let mut ledger = OperationLedger::new();
    let running = ledger.begin(key("A", 1, 1), BackgroundOperationKind::SftpTransfer, None);
    let boundary = ledger.begin(key("A", 1, 2), BackgroundOperationKind::SftpSaveText, None);
    assert!(ledger.mark_past_cancel_boundary(&boundary));
    let done = ledger.begin(key("A", 1, 3), BackgroundOperationKind::SftpList, None);
    assert!(ledger.finish(&done, true));
    let other = ledger.begin(key("B", 1, 1), BackgroundOperationKind::SftpTransfer, None);

    let report = ledger.close_workspace(&wid("A"));
    assert_eq!(
        report,
        OwnershipCloseReport {
            cancelled: 1,
            past_boundary: 1,
            removed: 3,
        }
    );
    assert!(ledger.get(&running).is_none());
    assert!(ledger.get(&boundary).is_none());
    assert!(ledger.get(&done).is_none());
    assert_eq!(state(&ledger, &other), TaskState::Running);
    assert_eq!(ledger.len(), 1);
    assert_eq!(
        ledger.close_workspace(&wid("A")),
        OwnershipCloseReport::default()
    );
    assert_eq!(ledger.operations_for_workspace(&wid("A")).len(), 0);
    assert_eq!(ledger.operations_for_workspace(&wid("B")).len(), 1);
}

#[test]
fn runtime_sync_and_reconnect_invalidate_only_old_generation_owned_operations() {
    let mut rt = Runtime::new();
    rt.open_workspace(seed("A"));
    rt.open_workspace(seed("B"));
    let a1 = rt.operation_ledger_mut().begin(
        key("A", 1, 10),
        BackgroundOperationKind::SftpTransfer,
        None,
    );
    let b1 = rt.operation_ledger_mut().begin(
        key("B", 1, 10),
        BackgroundOperationKind::SftpTransfer,
        None,
    );

    assert!(rt.sync_real_generation("A", 2));
    assert_eq!(rt.target_registry().current(&wid("A")), Some(generation(2)));
    assert_eq!(rt.target_registry().current(&wid("B")), Some(generation(1)));
    assert_eq!(state(rt.operation_ledger(), &a1), TaskState::Failed);
    assert_eq!(state(rt.operation_ledger(), &b1), TaskState::Running);
    assert!(
        !rt.sync_real_generation("A", 1),
        "a backwards generation is refused"
    );
    assert_eq!(rt.target_registry().current(&wid("A")), Some(generation(2)));

    let a2 = rt.operation_ledger_mut().begin(
        key("A", 2, 20),
        BackgroundOperationKind::SftpTransfer,
        None,
    );
    assert_eq!(rt.simulate_reconnect("A"), Some(3));
    assert_eq!(rt.target_registry().current(&wid("A")), Some(generation(3)));
    assert_eq!(state(rt.operation_ledger(), &a2), TaskState::Failed);
    assert_eq!(state(rt.operation_ledger(), &b1), TaskState::Running);
    assert_eq!(rt.target_registry().current(&wid("B")), Some(generation(1)));

    // A new generation starts its own operation and is not affected by old ones.
    let a3 = rt.operation_ledger_mut().begin(
        key("A", 3, 30),
        BackgroundOperationKind::SftpTransfer,
        None,
    );
    assert_eq!(state(rt.operation_ledger(), &a3), TaskState::Running);
    assert_eq!(rt.operation_ledger().len(), 4);
}

#[test]
fn runtime_close_terminal_and_close_others_release_only_their_owned_channels() {
    let mut rt = Runtime::new();
    rt.open_workspace(seed("A"));
    rt.open_workspace(seed("B"));
    let a1 = rt.workspace("A").unwrap().terminals[0].id.clone();
    let b1 = rt.workspace("B").unwrap().terminals[0].id.clone();
    let a2 = rt.copy_terminal("A").unwrap();
    let a3 = rt.copy_terminal("A").unwrap();
    let a1_record = rt.operation_ledger_mut().begin(
        key("A", 1, 1),
        BackgroundOperationKind::TerminalStream,
        Some(ChannelId::new(a1.as_str()).unwrap()),
    );
    let a2_record = rt.operation_ledger_mut().begin(
        key("A", 1, 2),
        BackgroundOperationKind::TerminalStream,
        Some(ChannelId::new(a2.as_str()).unwrap()),
    );
    let a3_record = rt.operation_ledger_mut().begin(
        key("A", 1, 3),
        BackgroundOperationKind::TerminalStream,
        Some(ChannelId::new(a3.as_str()).unwrap()),
    );
    let b1_record = rt.operation_ledger_mut().begin(
        key("B", 1, 1),
        BackgroundOperationKind::TerminalStream,
        Some(ChannelId::new(b1.as_str()).unwrap()),
    );
    let workspace_transfer = rt.operation_ledger_mut().begin(
        key("A", 1, 4),
        BackgroundOperationKind::SftpTransfer,
        None,
    );

    // Closing one tab removes only that terminal's ownership records.
    assert!(rt.close_terminal("A", &a1));
    assert!(rt.operation_ledger().get(&a1_record).is_none());
    for still_owned in [&a2_record, &a3_record, &b1_record, &workspace_transfer] {
        assert_eq!(
            state(rt.operation_ledger(), still_owned),
            TaskState::Running
        );
    }
    assert_eq!(rt.workspace("A").unwrap().terminals.len(), 2);
    assert_eq!(rt.workspace("B").unwrap().terminals.len(), 1);

    // Closing the others keeps a2 and releases only a3's ownership record.
    assert_eq!(rt.close_other_terminals("A", &a2), Some(1));
    assert!(rt.operation_ledger().get(&a3_record).is_none());
    assert_eq!(state(rt.operation_ledger(), &a2_record), TaskState::Running);
    assert_eq!(state(rt.operation_ledger(), &b1_record), TaskState::Running);
    assert_eq!(
        state(rt.operation_ledger(), &workspace_transfer),
        TaskState::Running
    );
    let remaining: Vec<String> = rt
        .workspace("A")
        .unwrap()
        .terminals
        .iter()
        .map(|terminal| terminal.id.clone())
        .collect();
    assert_eq!(remaining, vec![a2]);
}

#[test]
fn runtime_close_workspace_releases_owned_records_pending_events_and_target_generation() {
    let mut rt = Runtime::new();
    rt.open_workspace(seed("A"));
    rt.open_workspace(seed("B"));
    let a_term = rt.workspace("A").unwrap().terminals[0].id.clone();
    let pending = rt
        .enqueue_delayed_output("A", &a_term, "late-result", Duration::from_secs(30))
        .unwrap();
    assert_eq!(rt.pending_count(), 1);
    assert_eq!(rt.task_registry().len(), 1);
    let a_transfer = rt.operation_ledger_mut().begin(
        key("A", 1, 10),
        BackgroundOperationKind::SftpTransfer,
        None,
    );
    let a_save = rt.operation_ledger_mut().begin(
        key("A", 1, 11),
        BackgroundOperationKind::SftpSaveText,
        None,
    );
    assert!(rt.operation_ledger_mut().mark_past_cancel_boundary(&a_save));
    let b_transfer = rt.operation_ledger_mut().begin(
        key("B", 1, 10),
        BackgroundOperationKind::SftpTransfer,
        None,
    );

    let (tasks, operations) = rt.close_workspace("A").expect("A exists");
    assert_eq!(tasks.removed, 1);
    assert_eq!(tasks.cancelled, 1);
    assert_eq!(
        operations,
        OwnershipCloseReport {
            cancelled: 1,
            past_boundary: 1,
            removed: 2,
        }
    );
    assert!(rt.workspace("A").is_none());
    assert!(rt.workspace("B").is_some());
    assert_eq!(rt.pending_count(), 0);
    assert_eq!(rt.task_registry().len(), 0);
    assert_eq!(rt.target_registry().current(&wid("A")), None);
    assert_eq!(rt.target_registry().current(&wid("B")), Some(generation(1)));
    assert!(rt.operation_ledger().get(&a_transfer).is_none());
    assert!(rt.operation_ledger().get(&a_save).is_none());
    assert_eq!(
        state(rt.operation_ledger(), &b_transfer),
        TaskState::Running
    );
    assert_eq!(
        rt.operation_ledger()
            .operations_for_workspace(&wid("A"))
            .len(),
        0
    );

    // The dropped pending event must never be delivered, cancelled or replayed.
    let report = rt.deliver_due(Instant::now() + Duration::from_secs(60));
    assert_eq!(
        (
            report.applied,
            report.cancelled,
            report.stale,
            report.unknown
        ),
        (0, 0, 0, 0)
    );
    assert!(!rt.workspace("A").is_some_and(|ws| ws
        .terminals
        .iter()
        .flat_map(|t| t.lines.iter())
        .any(|l| l.text == "late-result")));
    assert_eq!(pending.request_id, 1);
    assert!(rt.close_workspace("A").is_none());
    assert!(rt.workspace("B").is_some());
}

// ---------------------------------------------------------------------------
// Real UI integration: in-process SSH test double + the real egui app update
// loop. This drives the actual connect/open-terminal/close-tab/close-workspace
// paths wired above and asserts their ownership records.
// ---------------------------------------------------------------------------

mod b02_support;

use b02_support::{ServerConfig, TestSshServer};
use eframe::App;
use egui::{vec2, Context, Event, Key, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use tempfile::TempDir;
use termpier::app::widgets::recorded_rect;
use termpier::app::TermPierApp;
use termpier::cli::{CliOptions, RunConfig};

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
        let mut ui = Self {
            ctx,
            app,
            frame: eframe::Frame::_new_kittest(),
            w: 1440.0,
            h: 900.0,
            t: 1.0,
            labels: vec![],
            _dir: dir,
        };
        ui.settle();
        ui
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

    fn click_recorded(&mut self, key: &str) {
        let rect = recorded_rect(&self.ctx, key).unwrap_or_else(|| {
            panic!(
                "missing recorded widget {key}; visible tail: {:?}",
                self.labels.iter().rev().take(30).collect::<Vec<_>>()
            )
        });
        self.click(rect.center(), Btn::Primary);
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
}

#[test]
fn ui_real_ssh_connect_records_owned_operations_and_close_releases_only_owned_work() {
    let server = TestSshServer::start(ServerConfig::default());
    let mut u = Ui::new();

    // Create a normal host config and connect through the real dialogs.
    u.left("新建 SSH 连接");
    u.text("qa-ownership");
    u.left("例如：192.0.2.10 或 api.internal");
    u.text("127.0.0.1");
    let port_pos = u.find("22");
    u.click(port_pos, Btn::Primary);
    u.replace_text(&server.port.to_string());
    u.left("例如：dev");
    u.text("dev");
    u.left("保存主机");
    u.pump(5, |ui| ui.visible("连接"));
    u.left("连接");
    u.pump(5, |ui| ui.visible("SSH 登录"));
    u.left("输入 SSH 口令");
    u.text("test-secret");
    u.left("连接");
    u.pump(5, |ui| ui.visible("首次连接：确认主机密钥"));
    u.left("接受并继续");
    u.pump_server(6, || server.snapshot().shell_requests == 1);
    u.pump(5, |ui| ui.visible("终端 1"));
    u.pump(5, |ui| {
        ui.app.background_operation_ledger().iter().any(|op| {
            op.kind == BackgroundOperationKind::TerminalStream && op.state == TaskState::Running
        })
    });

    let (workspace_id, first_stream_id, first_channel) = {
        let ledger = u.app.background_operation_ledger();
        let stream = ledger
            .iter()
            .find(|op| {
                op.kind == BackgroundOperationKind::TerminalStream && op.state == TaskState::Running
            })
            .expect("the opened real terminal must be owned");
        assert_eq!(stream.generation.get(), 1);
        let channel = stream.channel_id.clone().expect("terminal channel id");
        let workspace_id = stream.workspace_id.clone();
        let connect = ledger
            .iter()
            .find(|op| {
                op.workspace_id == workspace_id && op.kind == BackgroundOperationKind::Connect
            })
            .expect("connect record");
        assert_eq!(connect.state, TaskState::Succeeded);
        let open = ledger
            .iter()
            .find(|op| {
                op.workspace_id == workspace_id && op.kind == BackgroundOperationKind::OpenTerminal
            })
            .expect("initial terminal open record");
        assert_eq!(open.state, TaskState::Succeeded);
        assert_eq!(connect.request_id, open.request_id);
        assert_eq!(open.request_id, stream.request_id);
        assert_eq!(open.channel_id.as_ref(), Some(&channel));
        (workspace_id, stream.operation_id.clone(), channel)
    };

    // "+" opens a second terminal on the same connection: a distinct OperationId,
    // channel and request id, still bound to the same workspace generation.
    u.click_recorded("terminal.tab.new");
    u.pump_server(6, || server.snapshot().channel_opens == 2);
    u.pump(5, |ui| ui.visible("终端 2"));
    u.pump(5, |ui| {
        ui.app
            .background_operation_ledger()
            .iter()
            .filter(|op| {
                op.kind == BackgroundOperationKind::TerminalStream && op.state == TaskState::Running
            })
            .count()
            == 2
    });
    assert_eq!(
        server.snapshot().auth_successes,
        1,
        "the second terminal must reuse the same owned connection generation"
    );
    let (second_stream_id, second_channel) = {
        let ledger = u.app.background_operation_ledger();
        let second = ledger
            .iter()
            .find(|op| {
                op.kind == BackgroundOperationKind::TerminalStream
                    && op.state == TaskState::Running
                    && op.operation_id != first_stream_id
            })
            .expect("the second real terminal must have its own ownership record");
        let channel = second.channel_id.clone().expect("second terminal channel");
        assert_ne!(channel, first_channel);
        assert_eq!(second.workspace_id, workspace_id);
        (second.operation_id.clone(), channel)
    };

    // Closing the last-rendered tab ("终端 2") releases only its channel's records.
    // H5 tabs use real vector close icons recorded as "关闭 终端 2" / terminal.tab.close:<id>.
    u.click_recorded("关闭 终端 2");
    u.pump(5, |ui| !ui.visible("终端 2") && ui.visible("终端 1"));
    u.pump(5, |ui| {
        ui.app
            .background_operation_ledger()
            .iter()
            .filter(|op| {
                op.kind == BackgroundOperationKind::TerminalStream && op.state == TaskState::Running
            })
            .count()
            == 1
    });
    {
        let ledger = u.app.background_operation_ledger();
        let remaining: Vec<_> = ledger
            .iter()
            .filter(|op| op.kind == BackgroundOperationKind::TerminalStream)
            .collect();
        assert_eq!(remaining.len(), 1);
        assert_eq!(
            remaining[0].operation_id, first_stream_id,
            "the surviving terminal keeps its original OperationId"
        );
        assert!(ledger.get(&second_stream_id).is_none());
        assert!(ledger
            .iter()
            .all(|op| op.channel_id.as_ref() != Some(&second_channel)));
        assert!(ledger.iter().any(|op| {
            op.workspace_id == workspace_id && op.kind == BackgroundOperationKind::Connect
        }));
    }

    // A stale generation cannot close the workspace; the captured generation can.
    assert!(!u
        .app
        .close_real_workspace_for_generation(workspace_id.as_str(), 2));
    assert!(!u.app.background_operation_ledger().is_empty());
    assert!(u
        .app
        .close_real_workspace_for_generation(workspace_id.as_str(), 1));
    // Closing the workspace releases all of its records; the app-global
    // credential-store probe is not owned by that workspace and remains.
    assert!(u
        .app
        .background_operation_ledger()
        .operations_for_workspace(&workspace_id)
        .is_empty());
    assert!(u
        .app
        .background_operation_ledger()
        .iter()
        .any(|op| op.kind == BackgroundOperationKind::CredentialProbe));
    assert!(!u
        .app
        .close_real_workspace_for_generation(workspace_id.as_str(), 1));
    // Exit shutdown is idempotent after the explicit close.
    u.app.shutdown_real_background_work();
    assert!(u.app.background_operation_ledger().is_empty());
    u.settle();
}
