//! Optional REAL Linux loopback smoke test for B05 (ignored by default).
//! It requires an OpenSSH Linux target bound to localhost with a test account
//! whose password is supplied through the environment. It NEVER uses sudo,
//! never uploads a binary, and only signals a sleep process it starts itself
//! through the interactive test terminal. A remote python3 with pidfd support
//! is required for the TERM step; otherwise the strict no-fallback path is
//! expected to report Unsupported and send no signal.
use std::cell::RefCell;
use std::collections::VecDeque;
use std::time::{Duration, Instant};
use termpier::model::AuthMethod;
use termpier::monitor::{
    DockerAvailability, ProcessIdentity, ProcessSignalAction, ProcessSignalOutcome,
    ServiceAvailability,
};
use termpier::ssh::{SshCommand, SshEvent, SshWorker};
use zeroize::Zeroizing;

thread_local! {
    // Several monitor event kinds share one FIFO. A wait predicate must not
    // discard a valid event that a later wait still needs: keep unmatched
    // events and put them back when the wanted event arrives.
    static B05_PENDING: RefCell<VecDeque<SshEvent>> = RefCell::new(VecDeque::new());
}

fn take_event(worker: &SshWorker) -> Option<SshEvent> {
    B05_PENDING
        .with(|pending| pending.borrow_mut().pop_front())
        .or_else(|| worker.try_recv())
}

fn wait_event(
    worker: &SshWorker,
    seconds: u64,
    mut predicate: impl FnMut(&SshEvent) -> bool,
) -> SshEvent {
    let started = Instant::now();
    let mut deferred = VecDeque::new();
    loop {
        while let Some(event) = take_event(worker) {
            if predicate(&event) {
                B05_PENDING.with(|pending| {
                    let mut pending = pending.borrow_mut();
                    for old in deferred.drain(..).rev() {
                        pending.push_front(old);
                    }
                });
                return event;
            }
            deferred.push_back(event);
        }
        if started.elapsed() > Duration::from_secs(seconds) {
            panic!("timed out waiting for real OpenSSH B05 event");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
#[ignore = "requires a local real Linux OpenSSH target (B05_REAL_PORT/USER/PASSWORD)"]
fn real_linux_exec_monitor_and_supervised_term_exit() {
    let env = |k: &str| std::env::var(k).ok();
    let port: u16 = env("B05_REAL_PORT")
        .or_else(|| env("B04_REAL_PORT"))
        .expect("B05_REAL_PORT or B04_REAL_PORT")
        .parse()
        .unwrap();
    let user = env("B05_REAL_USER")
        .or_else(|| env("B04_REAL_USER"))
        .expect("B05_REAL_USER or B04_REAL_USER");
    let password = env("B05_REAL_PASSWORD")
        .or_else(|| env("B04_REAL_PASSWORD"))
        .expect("B05_REAL_PASSWORD or B04_REAL_PASSWORD");
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("normal").join("termpier.sqlite3");
    let worker = SshWorker::spawn(&db, termpier::store::Profile::Normal);
    let host_id = "b05-real-openssh";
    assert!(worker.send(SshCommand::Connect {
        host_id: host_id.into(),
        generation: 1,
        host: "127.0.0.1".into(),
        port,
        username: user,
        password: Zeroizing::new(password),
        auth_method: AuthMethod::Password,
        identity_file: None,
        save_credential_ref: None,
        keepalive_secs: 30,
        initial_terminal_id: "t1".into(),
        request_id: 1,
        cols: 100,
        rows: 30,
    }));
    let key = wait_event(&worker, 10, |e| matches!(e, SshEvent::HostKeyPrompt { .. }));
    if let SshEvent::HostKeyPrompt { prompt_id, .. } = key {
        assert!(worker.send(SshCommand::HostKeyDecision {
            host_id: host_id.into(),
            generation: 1,
            prompt_id,
            accept: true,
        }));
    }
    let opened = wait_event(&worker, 15, |e| {
        matches!(
            e,
            SshEvent::TerminalOpened { .. }
                | SshEvent::TerminalOpenFailed { .. }
                | SshEvent::Status {
                    status: termpier::ssh::SshStatus::Failed { .. },
                    ..
                }
        )
    });
    assert!(
        matches!(opened, SshEvent::TerminalOpened { .. }),
        "{opened:?}"
    );

    // Wait briefly for shell prompt, then record the terminal input baseline via
    // a harmless terminal command BEFORE enabling monitor sampling.
    assert!(worker.send(SshCommand::Input {
        host_id: host_id.into(),
        generation: 1,
        terminal_id: "t1".into(),
        request_id: 900,
        data: b"echo B05_BEFORE_\n".to_vec(),
    }));
    let mut before_output = String::new();
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(8) && !before_output.contains("B05_BEFORE_") {
        if let Some(SshEvent::Output {
            host_id: id, data, ..
        }) = worker.try_recv()
        {
            if id == host_id {
                before_output.push_str(&String::from_utf8_lossy(&data));
            }
        } else {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    // The shell echoes the typed command; the marker appears in output.
    assert!(
        before_output.contains("B05_BEFORE_"),
        "terminal did not answer: {before_output:?}"
    );

    assert!(worker.send(SshCommand::MonitorConfigure {
        host_id: host_id.into(),
        generation: 1,
        visible: true,
        processes_expanded: true,
        containers_expanded: true,
    }));
    let fast = wait_event(
        &worker,
        12,
        |e| matches!(e, SshEvent::MonitorFast { state, data, .. } if state.ok && data.is_some()),
    );
    let SshEvent::MonitorFast { data, .. } = fast else {
        unreachable!()
    };
    let fast = data.unwrap();
    assert!(fast.memory_total_kb > 0);
    assert!(fast.cpu_count >= 1);
    let fast_second = wait_event(
        &worker,
        10,
        |e| matches!(e, SshEvent::MonitorFast { state, data: Some(d), .. } if state.ok && d.cpu_percent.is_some()),
    );
    assert!(matches!(fast_second, SshEvent::MonitorFast { .. }));
    let system_event = wait_event(
        &worker,
        12,
        |e| matches!(e, SshEvent::MonitorSystem { state, data, .. } if state.ok && data.is_some()),
    );
    let SshEvent::MonitorSystem {
        data: Some(system),
        state: system_state,
        ..
    } = system_event
    else {
        unreachable!()
    };
    assert!(!system.hostname.is_empty());
    assert!(!system.kernel.is_empty());
    assert!(
        !system.disks.is_empty(),
        "expected at least the / disk; degradations={:?}",
        system_state.degradations
    );
    // Alpine (loopback container) is non-systemd and usually has no Docker CLI.
    assert!(
        matches!(
            system.services.availability,
            ServiceAvailability::NotSystemd
                | ServiceAvailability::MissingComponent
                | ServiceAvailability::Ok
                | ServiceAvailability::Empty
        ),
        "systemd state {:?}",
        system.services.availability
    );
    let containers_event = wait_event(
        &worker,
        12,
        |e| matches!(e, SshEvent::MonitorContainers { state, data, .. } if state.ok && data.is_some()),
    );
    let SshEvent::MonitorContainers {
        data: Some(containers),
        ..
    } = containers_event
    else {
        unreachable!()
    };
    assert!(
        matches!(
            containers.availability,
            DockerAvailability::MissingComponent
                | DockerAvailability::Ok
                | DockerAvailability::Empty
                | DockerAvailability::PermissionDenied
                | DockerAvailability::RemoteContext
        ),
        "containers state {:?}",
        containers.availability
    );

    let processes_event = wait_event(&worker, 14, |e| {
        matches!(
            e,
            SshEvent::MonitorProcesses { state, data, .. }
                if state.ok && data.as_ref().is_some_and(|d| d.boot_id.is_some())
        )
    });
    let SshEvent::MonitorProcesses {
        data: Some(processes),
        ..
    } = processes_event
    else {
        unreachable!()
    };
    assert!(!processes.processes.is_empty());
    assert!(
        processes.boot_id.is_some(),
        "real Linux must expose boot_id"
    );
    assert!(!processes.processes.iter().any(|p| p.args.contains("TP_US")));

    // Start ONLY a test sleep process through the interactive terminal, then
    // discover it from the regular process snapshot and signal it via the
    // monitor's supervised path (TERM only here; KILL is separate by design).
    assert!(worker.send(SshCommand::Input {
        host_id: host_id.into(),
        generation: 1,
        terminal_id: "t1".into(),
        request_id: 901,
        data: b"sleep 120 & echo TPSTEST:$!\n".to_vec(),
    }));
    let mut terminal_text = String::new();
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(8) && !terminal_text.contains("TPSTEST:") {
        while let Some(event) = worker.try_recv() {
            if let SshEvent::Output {
                host_id: id, data, ..
            } = event
            {
                if id == host_id {
                    terminal_text.push_str(&String::from_utf8_lossy(&data));
                }
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    // The interactive shell echoes the typed command (`echo TPSTEST:$!`)
    // before printing the expansion. Skip that non-numeric echo and use the
    // first occurrence whose following text is an actual decimal PID.
    let pid = terminal_text
        .split("TPSTEST:")
        .skip(1)
        .find_map(|rest| {
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if digits.is_empty() {
                None
            } else {
                digits.parse::<u32>().ok()
            }
        })
        .unwrap_or_else(|| panic!("could not parse TPSTEST pid from terminal: {terminal_text:?}"));
    let process_event = wait_event(
        &worker,
        16,
        |e| matches!(e, SshEvent::MonitorProcesses { state, data: Some(d), .. } if state.ok && d.processes.iter().any(|p| p.pid == pid)),
    );
    let SshEvent::MonitorProcesses {
        data: Some(procs), ..
    } = process_event
    else {
        unreachable!()
    };
    let target = procs.processes.iter().find(|p| p.pid == pid).unwrap();
    assert!(
        target.args.contains("sleep 120"),
        "refusing to signal unexpected process: {}",
        target.args
    );
    let identity = ProcessIdentity {
        boot_id: procs.boot_id.clone().expect("boot_id"),
        pid: target.pid,
        uid: target.uid,
        start_ticks: target.start_ticks,
    };
    assert!(worker.send(SshCommand::MonitorSignal {
        host_id: host_id.into(),
        generation: 1,
        request_id: 902,
        action: ProcessSignalAction::Term,
        identity,
    }));
    let result = wait_event(&worker, 10, |e| {
        matches!(
            e,
            SshEvent::MonitorSignalResult {
                request_id: 902,
                ..
            }
        )
    });
    let SshEvent::MonitorSignalResult {
        outcome, message, ..
    } = result
    else {
        unreachable!()
    };
    match outcome {
        ProcessSignalOutcome::Accepted => {
            // Re-observe through the process list until the test PID disappears.
            let exited = wait_event(
                &worker,
                16,
                |e| matches!(e, SshEvent::MonitorProcesses { state, data: Some(d), .. } if state.ok && !d.processes.iter().any(|p| p.pid == pid)),
            );
            assert!(matches!(exited, SshEvent::MonitorProcesses { .. }));
        }
        ProcessSignalOutcome::Unsupported => {
            panic!("real TERM probe needs python3 with os.pidfd_open + signal.pidfd_send_signal; strict policy sent nothing: {message}");
        }
        other => panic!("real TERM probe ended {other:?}: {message}"),
    }
    let mut after = String::new();
    assert!(worker.send(SshCommand::Input {
        host_id: host_id.into(),
        generation: 1,
        terminal_id: "t1".into(),
        request_id: 903,
        data: b"echo B05_AFTER_OK\n".to_vec(),
    }));
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(8) && !after.contains("B05_AFTER_OK") {
        if let Some(SshEvent::Output {
            host_id: id, data, ..
        }) = worker.try_recv()
        {
            if id == host_id {
                after.push_str(&String::from_utf8_lossy(&data));
            }
        } else {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    assert!(
        after.contains("B05_AFTER_OK"),
        "terminal unavailable after monitor/signal: {after:?}"
    );
}
