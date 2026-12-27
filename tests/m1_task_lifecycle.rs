use termpier::m1::ids::{ConnectionGeneration, OperationId, WorkspaceId};
use termpier::m1::lifecycle::{TaskCancelOutcome, TaskRegistry, TaskState};

fn wid(s: &str) -> WorkspaceId {
    WorkspaceId::new(s).unwrap()
}
fn gen(n: u64) -> ConnectionGeneration {
    ConnectionGeneration::new(n).unwrap()
}

#[test]
fn cancel_only_affects_the_addressed_operation() {
    let mut r = TaskRegistry::new();
    let a1 = r.start(wid("A"), gen(1));
    let a2 = r.start(wid("A"), gen(1));
    let b1 = r.start(wid("B"), gen(1));
    assert_eq!(r.request_cancel(&a1), TaskCancelOutcome::Cancelled);
    assert_eq!(r.state(&a1), Some(TaskState::Cancelled));
    assert_eq!(r.state(&a2), Some(TaskState::Running));
    assert_eq!(r.state(&b1), Some(TaskState::Running));
    assert_eq!(
        r.request_cancel(&OperationId::new("999999").unwrap()),
        TaskCancelOutcome::NotFound
    );
}

#[test]
fn past_cancel_boundary_is_not_reported_as_cancelled() {
    let mut r = TaskRegistry::new();
    let id = r.start(wid("A"), gen(1));
    assert!(r.mark_past_cancel_boundary(&id));
    assert_eq!(r.request_cancel(&id), TaskCancelOutcome::PastCancelBoundary);
    assert_eq!(r.state(&id), Some(TaskState::PastCancelBoundary));
    assert!(r.finish(&id, true));
    assert_eq!(r.state(&id), Some(TaskState::Succeeded));
    assert_eq!(
        r.request_cancel(&id),
        TaskCancelOutcome::AlreadyTerminal(TaskState::Succeeded)
    );
}

#[test]
fn closing_a_workspace_releases_only_its_tasks_and_never_pretends_for_boundary() {
    let mut r = TaskRegistry::new();
    let a = wid("A");
    let b = wid("B");
    let a_run = r.start(a.clone(), gen(1));
    let a_past = r.start(a.clone(), gen(2));
    let b_run = r.start(b.clone(), gen(1));
    assert!(r.mark_past_cancel_boundary(&a_past));
    let report = r.close_workspace(&a);
    assert_eq!(report.cancelled, 1);
    assert_eq!(report.past_boundary, 1);
    assert_eq!(report.removed, 2);
    assert_eq!(r.state(&a_run), None);
    assert_eq!(r.state(&a_past), None);
    assert_eq!(r.state(&b_run), Some(TaskState::Running));
    assert_eq!(r.tasks_for(&b).len(), 1);
    assert!(r.tasks_for(&a).is_empty());
}

#[test]
fn reconnect_invalidates_old_generation_and_fresh_registry_replays_nothing() {
    let mut r = TaskRegistry::new();
    let a = wid("A");
    let old = r.start(a.clone(), gen(1));
    let current = r.start(a.clone(), gen(2));
    assert_eq!(r.invalidate_generations_before(&a, gen(3)), 2);
    assert_eq!(r.state(&old), Some(TaskState::Failed));
    assert_eq!(r.state(&current), Some(TaskState::Failed));
    drop(r);
    let restarted = TaskRegistry::new();
    assert!(restarted.is_empty());
    assert_eq!(
        restarted.state(&old),
        None,
        "tasks are intentionally in-memory and never replayed"
    );
}

#[test]
fn runtime_reconnect_invalidates_only_old_generation_tasks() {
    use termpier::workspace::{Runtime, WorkspaceSeed};
    let mut rt = Runtime::new();
    for id in ["A", "B"] {
        rt.open_workspace(WorkspaceSeed {
            host_id: id.into(),
            home_dir: "/srv".into(),
            username: "dev".into(),
            hostname: "h".into(),
            banner: vec![],
        });
    }
    let a = wid("A");
    let b = wid("B");
    let old = rt.task_registry_mut().start(a.clone(), gen(1));
    let other = rt.task_registry_mut().start(b.clone(), gen(1));
    assert_eq!(rt.simulate_reconnect("A"), Some(2));
    assert_eq!(rt.task_registry().state(&old), Some(TaskState::Failed));
    assert_eq!(rt.task_registry().state(&other), Some(TaskState::Running));
    assert_eq!(rt.task_registry().get(&old).unwrap().generation.get(), 1);
}

#[test]
fn cancelling_one_runtime_delivery_suppresses_only_that_result_and_settles_tasks() {
    use std::time::{Duration, Instant};
    use termpier::workspace::{Runtime, WorkspaceSeed};
    let mut rt = Runtime::new();
    rt.open_workspace(WorkspaceSeed {
        host_id: "A".into(),
        home_dir: "/srv".into(),
        username: "dev".into(),
        hostname: "h".into(),
        banner: vec![],
    });
    let term = rt.workspace("A").unwrap().terminals[0].id.clone();
    let first = rt
        .enqueue_delayed_output("A", &term, "cancelled-result", Duration::from_millis(300))
        .unwrap();
    let second = rt
        .enqueue_delayed_output("A", &term, "delivered-result", Duration::from_millis(300))
        .unwrap();
    let op1 = rt
        .pending_operation_for_request(first.request_id)
        .unwrap()
        .clone();
    let op2 = rt
        .pending_operation_for_request(second.request_id)
        .unwrap()
        .clone();
    assert_eq!(rt.task_registry().state(&op1), Some(TaskState::Running));
    assert_eq!(
        rt.cancel_pending_request(first.request_id),
        TaskCancelOutcome::Cancelled
    );
    assert_eq!(rt.task_registry().state(&op1), Some(TaskState::Cancelled));
    assert_eq!(rt.task_registry().state(&op2), Some(TaskState::Running));
    let report = rt.deliver_due(Instant::now() + Duration::from_secs(1));
    assert_eq!(
        (
            report.applied,
            report.cancelled,
            report.stale,
            report.unknown
        ),
        (1, 1, 0, 0)
    );
    let lines: Vec<String> = rt.workspace("A").unwrap().terminals[0]
        .lines
        .iter()
        .map(|l| l.text.clone())
        .collect();
    assert!(!lines.iter().any(|t| t == "cancelled-result"));
    assert!(lines.iter().any(|t| t == "delivered-result"));
    assert_eq!(rt.task_registry().state(&op1), Some(TaskState::Cancelled));
    assert_eq!(rt.task_registry().state(&op2), Some(TaskState::Succeeded));
    assert_eq!(rt.pending_count(), 0);
}
