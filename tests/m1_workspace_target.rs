//! M1-02/04 integration: Runtime reconnect and event routing use m1 targets.
use std::time::Duration;
use termpier::m1::ids::{ConnectionGeneration, RequestId, WorkspaceId};
use termpier::m1::target::TargetOutcome;
use termpier::workspace::{EventOutcome, Runtime, WorkspaceSeed};

fn seed(host_id: &str) -> WorkspaceSeed {
    WorkspaceSeed {
        host_id: host_id.into(),
        home_dir: "/srv".into(),
        username: "dev".into(),
        hostname: "same-display-name".into(),
        banner: vec![],
    }
}

#[test]
fn runtime_tracks_m1_generation_registry_and_rejects_old_events() {
    let mut rt = Runtime::new();
    rt.open_workspace(seed("A"));
    rt.open_workspace(seed("B"));
    let a_term = rt.workspace("A").unwrap().terminals[0].id.clone();
    let wid_a = WorkspaceId::new("A").unwrap();
    let wid_b = WorkspaceId::new("B").unwrap();
    assert_eq!(
        rt.target_registry().current(&wid_a),
        Some(ConnectionGeneration::FIRST)
    );
    assert_eq!(
        rt.target_registry().current(&wid_b),
        Some(ConnectionGeneration::FIRST)
    );
    let snap_a = rt.target_snapshot("A", RequestId::new(7).unwrap()).unwrap();
    assert_eq!(snap_a.workspace_id().as_str(), "A");
    assert_eq!(snap_a.connection_generation(), ConnectionGeneration::FIRST);
    assert_eq!(rt.validate_target(&snap_a), TargetOutcome::Current);
    let event = rt
        .enqueue_event_at(
            "A",
            &a_term,
            1,
            "old after reconnect",
            std::time::Instant::now(),
        )
        .unwrap();
    assert_eq!(rt.simulate_reconnect("A"), Some(2));
    assert_eq!(
        rt.target_registry().current(&wid_a),
        Some(ConnectionGeneration::new(2).unwrap())
    );
    assert_eq!(
        rt.target_registry().current(&wid_b),
        Some(ConnectionGeneration::FIRST)
    );
    assert_eq!(
        rt.apply_event(event),
        EventOutcome::StaleGeneration {
            received: 1,
            current: 2
        }
    );
    assert_eq!(rt.target_registry().rejected_stale_generation(), 1);
    let ghost = termpier::workspace::WorkspaceEvent {
        host_id: "ghost".into(),
        generation: 1,
        request_id: 1,
        terminal_id: "t".into(),
        text: "x".into(),
    };
    assert_eq!(rt.apply_event(ghost), EventOutcome::UnknownWorkspace);
    assert_eq!(rt.target_registry().rejected_unknown_workspace(), 1);
    // no active tab/host variable is read: B stays at generation one, A is current.
    let b_term = rt.workspace("B").unwrap().terminals[0].id.clone();
    let valid_b = rt
        .enqueue_event_at("B", &b_term, 1, "b-ok", std::time::Instant::now())
        .unwrap();
    assert_eq!(rt.apply_event(valid_b), EventOutcome::Applied);
}

#[test]
fn runtime_delayed_delivery_uses_m1_target_and_does_not_route_to_other_workspace() {
    let mut rt = Runtime::new();
    rt.open_workspace(seed("A"));
    rt.open_workspace(seed("B"));
    let a = rt.workspace("A").unwrap().terminals[0].id.clone();
    let _ = rt
        .enqueue_delayed_output("A", &a, "after-delay", Duration::from_millis(50))
        .unwrap();
    let report = rt.deliver_due(std::time::Instant::now() + Duration::from_millis(100));
    assert_eq!(report.applied, 1);
    assert!(rt
        .workspace("A")
        .unwrap()
        .terminal(&a)
        .unwrap()
        .lines
        .iter()
        .any(|l| l.text == "after-delay"));
    assert!(!rt
        .workspace("B")
        .unwrap()
        .terminals
        .iter()
        .flat_map(|t| t.lines.iter())
        .any(|l| l.text == "after-delay"));
    assert_eq!(rt.target_registry().len(), 2);
}
