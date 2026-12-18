mod b02_support;

use b02_support::{ServerConfig, TestSshServer};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use termpier::model::AuthMethod;
use termpier::ssh::{RequestId, SshCommand, SshErrorKind, SshEvent, SshStatus, SshWorker};
use termpier::store::{Profile, Store};
use zeroize::Zeroizing;

struct Harness {
    _dir: TempDir,
    worker: SshWorker,
    db_path: std::path::PathBuf,
    profile: Profile,
}

impl Harness {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("normal").join("termpier.sqlite3");
        let profile = Profile::Normal;
        let worker = SshWorker::spawn(&db_path, profile);
        Self {
            _dir: dir,
            worker,
            db_path,
            profile,
        }
    }
    fn store(&self) -> Store {
        Store::open(&self.db_path, self.profile).unwrap()
    }
}

fn wait_event(
    worker: &SshWorker,
    seconds: u64,
    mut predicate: impl FnMut(&SshEvent) -> bool,
) -> SshEvent {
    let started = Instant::now();
    loop {
        while let Some(event) = worker.try_recv() {
            if predicate(&event) {
                return event;
            }
        }
        if started.elapsed() > Duration::from_secs(seconds) {
            panic!("timed out waiting for SSH event");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[allow(clippy::too_many_arguments)]
fn connect(
    h: &Harness,
    host_id: &str,
    generation: u64,
    port: u16,
    password: &str,
    initial_terminal: &str,
    request_id: RequestId,
    cols: u32,
    rows: u32,
) {
    h.worker.send(SshCommand::Connect {
        host_id: host_id.into(),
        generation,
        host: "127.0.0.1".into(),
        port,
        username: "dev".into(),
        password: Zeroizing::new(password.to_string()),
        auth_method: AuthMethod::Password,
        identity_file: None,
        save_credential_ref: None,
        keepalive_secs: 0,
        initial_terminal_id: initial_terminal.into(),
        request_id,
        cols,
        rows,
    });
}

fn wait_output(worker: &SshWorker, seconds: u64, terminal_id: &str, needle: &str) -> Vec<u8> {
    let started = Instant::now();
    let mut collected = Vec::new();
    loop {
        while let Some(event) = worker.try_recv() {
            if let SshEvent::Output {
                terminal_id: tid,
                data,
                ..
            } = event
            {
                if tid == terminal_id {
                    collected.extend_from_slice(&data);
                    if String::from_utf8_lossy(&collected).contains(needle) {
                        return collected;
                    }
                }
            }
        }
        if started.elapsed() > Duration::from_secs(seconds) {
            panic!(
                "timed out waiting for output {needle:?} on {terminal_id}; got {:?}",
                String::from_utf8_lossy(&collected)
            );
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn send_input(worker: &SshWorker, host_id: &str, generation: u64, terminal_id: &str, data: &[u8]) {
    worker.send(SshCommand::Input {
        host_id: host_id.into(),
        generation,
        terminal_id: terminal_id.into(),
        request_id: 1,
        data: data.to_vec(),
    });
}

fn accept_host_key(worker: &SshWorker, host_id: &str, generation: u64) -> SshEvent {
    let prompt = wait_event(worker, 5, |event| {
        matches!(event, SshEvent::HostKeyPrompt { .. })
    });
    if let SshEvent::HostKeyPrompt { prompt_id, .. } = &prompt {
        assert!(worker.send(SshCommand::HostKeyDecision {
            host_id: host_id.into(),
            generation,
            prompt_id: *prompt_id,
            accept: true,
        }));
    }
    prompt
}

#[test]
fn once_authenticated_connection_hosts_four_independent_terminals() {
    let server = TestSshServer::start(ServerConfig::default());
    let harness = Harness::new();
    let host_id = "host-a";
    let generation = 1;
    connect(
        &harness,
        host_id,
        generation,
        server.port,
        "test-secret",
        "t1",
        1,
        90,
        25,
    );
    let prompt = accept_host_key(&harness.worker, host_id, generation);
    match prompt {
        SshEvent::HostKeyPrompt {
            fingerprint,
            changed,
            previous,
            algorithm,
            ..
        } => {
            assert!(
                fingerprint.starts_with("SHA256:"),
                "fingerprint format: {fingerprint}"
            );
            assert!(!changed);
            assert!(previous.is_empty());
            assert!(!algorithm.is_empty());
        }
        _ => unreachable!(),
    }
    let opened = wait_event(
        &harness.worker,
        10,
        |event| matches!(event, SshEvent::TerminalOpened { terminal_id, .. } if terminal_id == "t1"),
    );
    assert!(matches!(
        opened,
        SshEvent::TerminalOpened {
            initial: true,
            request_id: 1,
            ..
        }
    ));
    wait_output(&harness.worker, 5, "t1", "mock-ssh ready");

    // Three copies on the same authenticated transport.
    for (index, tid) in ["t2", "t3", "t4"].iter().enumerate() {
        let request_id = index as u64 + 2;
        harness.worker.send(SshCommand::OpenTerminal {
            host_id: host_id.into(),
            generation,
            terminal_id: (*tid).into(),
            request_id,
            cols: 90,
            rows: 25,
        });
        let opened = wait_event(
            &harness.worker,
            5,
            |event| matches!(event, SshEvent::TerminalOpened { terminal_id, .. } if terminal_id == *tid),
        );
        assert!(matches!(
            opened,
            SshEvent::TerminalOpened { initial: false, .. }
        ));
    }
    let snap = server.snapshot();
    assert_eq!(
        snap.auth_attempts, 1,
        "password authentication must happen exactly once"
    );
    assert_eq!(snap.auth_successes, 1);
    assert_eq!(snap.channel_opens, 4);
    assert_eq!(snap.pty_requests, 4);
    assert_eq!(snap.shell_requests, 4);
    assert_eq!(snap.tty_count, 4);
    assert_eq!(snap.sizes.get(&0), Some(&(90, 25)));

    // Each terminal has a distinct PTY and sees its own cwd.
    for (idx, tid) in ["t1", "t2", "t3", "t4"].iter().enumerate() {
        send_input(&harness.worker, host_id, generation, tid, b"tty\r");
        let out = wait_output(&harness.worker, 5, tid, "/dev/pts/");
        let text = String::from_utf8_lossy(&out);
        assert!(
            text.contains(&format!("/dev/pts/{}", idx + 1)),
            "{tid}: {text}"
        );
    }
    send_input(&harness.worker, host_id, generation, "t1", b"cd /tmp\r");
    wait_output(&harness.worker, 5, "t1", "$ cd /tmp");
    send_input(&harness.worker, host_id, generation, "t1", b"pwd\r");
    let t1_pwd = wait_output(&harness.worker, 5, "t1", "/tmp");
    assert!(String::from_utf8_lossy(&t1_pwd).contains("/tmp"));
    send_input(&harness.worker, host_id, generation, "t2", b"pwd\r");
    let t2_pwd = wait_output(&harness.worker, 5, "t2", "/home/test");
    let t2_text = String::from_utf8_lossy(&t2_pwd);
    assert!(t2_text.contains("/home/test"));
    assert!(!t2_text.contains("$ cd /tmp"), "t2 must not share t1's cwd");

    // Resize only t3; initial sizes of the other PTYs stay unchanged.
    harness.worker.send(SshCommand::Resize {
        host_id: host_id.into(),
        generation,
        terminal_id: "t3".into(),
        cols: 123,
        rows: 41,
    });
    let started = Instant::now();
    loop {
        let snap = server.snapshot();
        if snap.sizes.get(&2) == Some(&(123, 41)) {
            assert_eq!(snap.sizes.get(&0), Some(&(90, 25)));
            assert_eq!(snap.sizes.get(&1), Some(&(90, 25)));
            assert_eq!(snap.sizes.get(&3), Some(&(90, 25)));
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "resize was not delivered"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    send_input(&harness.worker, host_id, generation, "t3", b"stty size\r");
    let stty = wait_output(&harness.worker, 5, "t3", "41 123");
    assert!(String::from_utf8_lossy(&stty).contains("41 123"));
    send_input(&harness.worker, host_id, generation, "t2", b"stty size\r");
    let stty2 = wait_output(&harness.worker, 5, "t2", "25 90");
    assert!(String::from_utf8_lossy(&stty2).contains("25 90"));

    // Closing the first terminal only closes its own channel.
    harness.worker.send(SshCommand::CloseTerminal {
        host_id: host_id.into(),
        generation,
        terminal_id: "t1".into(),
        request_id: 1,
    });
    // The close is an explicit local intent: no TerminalExited event is needed,
    // but the server must see exactly this channel closed.
    let started = Instant::now();
    loop {
        let snap = server.snapshot();
        if snap.channel_closes == 1 {
            assert_eq!(snap.auth_successes, 1);
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "channel_close was not delivered"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(snap.auth_successes, 1);
    send_input(&harness.worker, host_id, generation, "t2", b"echo alive\r");
    let alive = wait_output(&harness.worker, 5, "t2", "alive");
    assert!(String::from_utf8_lossy(&alive).contains("alive"));
}

#[test]
fn new_session_rejection_preserves_existing_terminal_and_does_not_reauth() {
    let server = TestSshServer::start(ServerConfig {
        max_sessions: 1,
        ..Default::default()
    });
    let harness = Harness::new();
    let host_id = "host-b";
    connect(
        &harness,
        host_id,
        1,
        server.port,
        "test-secret",
        "t1",
        1,
        80,
        24,
    );
    accept_host_key(&harness.worker, host_id, 1);
    wait_event(
        &harness.worker,
        10,
        |event| matches!(event, SshEvent::TerminalOpened { terminal_id, .. } if terminal_id == "t1"),
    );
    wait_output(&harness.worker, 5, "t1", "mock-ssh ready");

    harness.worker.send(SshCommand::OpenTerminal {
        host_id: host_id.into(),
        generation: 1,
        terminal_id: "t2".into(),
        request_id: 2,
        cols: 80,
        rows: 24,
    });
    let failed = wait_event(
        &harness.worker,
        5,
        |event| matches!(event, SshEvent::TerminalOpenFailed { terminal_id, .. } if terminal_id == "t2"),
    );
    match failed {
        SshEvent::TerminalOpenFailed {
            kind,
            reason,
            initial,
            ..
        } => {
            assert_eq!(kind, SshErrorKind::OpenRejected);
            assert!(!initial);
            assert!(
                reason.contains("拒绝") && reason.contains("MaxSessions"),
                "reason: {reason}"
            );
        }
        _ => unreachable!(),
    }
    let snap = server.snapshot();
    assert_eq!(
        snap.auth_successes, 1,
        "rejection must not trigger a second login"
    );
    assert_eq!(snap.channel_rejections, 1);
    assert_eq!(snap.tty_count, 1);
    // Existing terminal still works and no terminal "t2" was created.
    send_input(&harness.worker, host_id, 1, "t1", b"echo original-ok\r");
    let out = wait_output(&harness.worker, 5, "t1", "original-ok");
    assert!(String::from_utf8_lossy(&out).contains("original-ok"));
    assert!(!server.snapshot().inputs.contains_key(&1));
}

#[test]
fn pty_rejection_is_reported_as_pty_stage() {
    let server = TestSshServer::start(ServerConfig {
        accept_pty: false,
        ..Default::default()
    });
    let harness = Harness::new();
    connect(
        &harness,
        "host-c",
        1,
        server.port,
        "test-secret",
        "t1",
        1,
        80,
        24,
    );
    accept_host_key(&harness.worker, "host-c", 1);
    let failed = wait_event(&harness.worker, 10, |event| {
        matches!(event, SshEvent::TerminalOpenFailed { initial: true, .. })
    });
    match failed {
        SshEvent::TerminalOpenFailed { kind, reason, .. } => {
            assert_eq!(kind, SshErrorKind::PtyRejected);
            assert!(reason.contains("PTY"), "reason: {reason}");
            assert!(reason.contains("拒绝"));
        }
        _ => unreachable!(),
    }
    assert_eq!(server.snapshot().pty_rejections, 1);
    assert_eq!(server.snapshot().auth_successes, 1);
}

#[test]
fn wrong_password_is_auth_failure_and_changed_host_key_needs_explicit_acceptance() {
    let server = TestSshServer::start(ServerConfig::default());
    let harness = Harness::new();
    let host_id = "host-d";
    connect(
        &harness,
        host_id,
        1,
        server.port,
        "wrong-password",
        "t1",
        1,
        80,
        24,
    );
    accept_host_key(&harness.worker, host_id, 1);
    let failed = wait_event(&harness.worker, 10, |event| {
        matches!(
            event,
            SshEvent::Status {
                status: SshStatus::Failed { .. },
                ..
            }
        )
    });
    match failed {
        SshEvent::Status {
            status: SshStatus::Failed { kind, reason },
            ..
        } => {
            assert_eq!(kind, SshErrorKind::AuthFailed);
            assert!(reason.contains("认证失败"));
        }
        _ => unreachable!(),
    }
    assert_eq!(server.snapshot().auth_successes, 0);
    assert_eq!(server.snapshot().channel_opens, 0);

    // Pretend an old trusted key for this endpoint exists (a different key).
    let old_fp = "SHA256:old-trusted-fingerprint";
    let mut store = harness.store();
    store
        .trust_host_key("127.0.0.1", server.port, "ssh-ed25519", old_fp)
        .unwrap();
    let host_id = "host-e";
    connect(
        &harness,
        host_id,
        1,
        server.port,
        "test-secret",
        "te",
        1,
        80,
        24,
    );
    let prompt = wait_event(&harness.worker, 5, |event| {
        matches!(event, SshEvent::HostKeyPrompt { changed: true, .. })
    });
    let prompt_id = match &prompt {
        SshEvent::HostKeyPrompt {
            prompt_id,
            previous,
            ..
        } => {
            assert!(previous.iter().any(|p| p.contains(old_fp)), "{previous:?}");
            *prompt_id
        }
        _ => unreachable!(),
    };
    // Reject the changed key: connection must fail and the old trust record stays.
    harness.worker.send(SshCommand::HostKeyDecision {
        host_id: host_id.into(),
        generation: 1,
        prompt_id,
        accept: false,
    });
    let failed = wait_event(
        &harness.worker,
        10,
        |event| matches!(event, SshEvent::Status { status: SshStatus::Failed { .. }, host_id: h, .. } if h == host_id),
    );
    assert!(matches!(
        failed,
        SshEvent::Status {
            status: SshStatus::Failed {
                kind: SshErrorKind::HostKeyRejected,
                ..
            },
            ..
        }
    ));
    assert_eq!(
        harness
            .store()
            .known_host_keys("127.0.0.1", server.port)
            .unwrap()[0]
            .fingerprint,
        old_fp
    );
    assert_eq!(server.snapshot().auth_successes, 0);

    // A second attempt prompts again; explicit acceptance updates the trust record.
    let host_id = "host-f";
    connect(
        &harness,
        host_id,
        1,
        server.port,
        "test-secret",
        "tf",
        1,
        80,
        24,
    );
    let prompt = wait_event(
        &harness.worker,
        5,
        |event| matches!(event, SshEvent::HostKeyPrompt { changed: true, host_id: h, .. } if h == host_id),
    );
    let prompt_id = match prompt {
        SshEvent::HostKeyPrompt { prompt_id, .. } => prompt_id,
        _ => unreachable!(),
    };
    harness.worker.send(SshCommand::HostKeyDecision {
        host_id: host_id.into(),
        generation: 1,
        prompt_id,
        accept: true,
    });
    wait_event(
        &harness.worker,
        10,
        |event| matches!(event, SshEvent::TerminalOpened { terminal_id, host_id: h, .. } if h == host_id && terminal_id == "tf"),
    );
    let keys = harness
        .store()
        .known_host_keys("127.0.0.1", server.port)
        .unwrap();
    assert_ne!(keys[0].fingerprint, old_fp);
    assert!(keys[0].fingerprint.starts_with("SHA256:"));
    assert_eq!(server.snapshot().auth_successes, 1);
}

#[test]
fn disconnect_then_manual_reconnect_uses_new_generation_and_does_not_replay_old_input() {
    let server = TestSshServer::start(ServerConfig::default());
    let harness = Harness::new();
    let host_id = "host-g";
    connect(
        &harness,
        host_id,
        1,
        server.port,
        "test-secret",
        "t1",
        1,
        80,
        24,
    );
    accept_host_key(&harness.worker, host_id, 1);
    wait_event(
        &harness.worker,
        10,
        |event| matches!(event, SshEvent::TerminalOpened { terminal_id, generation: 1, .. } if terminal_id == "t1"),
    );
    wait_output(&harness.worker, 5, "t1", "mock-ssh ready");
    send_input(&harness.worker, host_id, 1, "t1", b"cd /tmp\r");
    wait_output(&harness.worker, 5, "t1", "$ cd /tmp");
    let old_raw = server
        .snapshot()
        .raw_inputs
        .get(&0)
        .cloned()
        .unwrap_or_default();
    assert!(old_raw.windows(8).any(|w| w == b"cd /tmp\r"));

    // Remote side drops the whole SSH connection. The worker reports interruption;
    // the UI is responsible for making old terminals read-only.
    server.disconnect_all();
    let disconnected = wait_event(
        &harness.worker,
        8,
        |event| matches!(event, SshEvent::Disconnected { host_id: h, generation: 1, .. } if h == host_id),
    );
    match disconnected {
        SshEvent::Disconnected { reason, .. } => assert!(!reason.is_empty()),
        _ => unreachable!(),
    }

    // Manual reconnect: new generation, fresh authentication (not cached), same
    // trusted host key auto-accepted without another fingerprint prompt.
    connect(
        &harness,
        host_id,
        2,
        server.port,
        "test-secret",
        "t2",
        2,
        100,
        30,
    );
    let opened = wait_event(
        &harness.worker,
        10,
        |event| matches!(event, SshEvent::TerminalOpened { terminal_id, generation: 2, .. } if terminal_id == "t2"),
    );
    assert!(matches!(opened, SshEvent::TerminalOpened { terminal_id, .. } if terminal_id == "t2"));
    // Only one disconnect was observed; no unexpected host-key prompt was needed.
    wait_output(&harness.worker, 5, "t2", "mock-ssh ready");
    let snap = server.snapshot();
    assert_eq!(
        snap.auth_successes, 2,
        "reconnect must authenticate again at the transport level"
    );
    assert_eq!(snap.channel_opens, 2);
    assert_eq!(snap.tty_count, 2);
    assert_eq!(snap.sizes.get(&1), Some(&(100, 30)));
    // Old input is not automatically replayed into the new PTY.
    send_input(&harness.worker, host_id, 2, "t2", b"pwd\r");
    let pwd = wait_output(&harness.worker, 5, "t2", "/home/test");
    assert!(String::from_utf8_lossy(&pwd).contains("/home/test"));
    assert_eq!(
        server
            .snapshot()
            .raw_inputs
            .get(&0)
            .cloned()
            .unwrap_or_default(),
        old_raw,
        "old PTY must not receive any new automatically re-sent input"
    );
    let new_raw = server
        .snapshot()
        .raw_inputs
        .get(&1)
        .cloned()
        .unwrap_or_default();
    assert!(new_raw.windows(4).any(|w| w == b"pwd\r"));
    assert!(!new_raw.windows(8).any(|w| w == b"cd /tmp\r"));
}

#[test]
fn shell_rejection_is_reported_as_shell_stage_and_half_open_channel_is_closed() {
    let server = TestSshServer::start(ServerConfig {
        accept_shell: false,
        ..Default::default()
    });
    let harness = Harness::new();
    connect(
        &harness,
        "host-h",
        1,
        server.port,
        "test-secret",
        "t1",
        1,
        80,
        24,
    );
    accept_host_key(&harness.worker, "host-h", 1);
    let failed = wait_event(
        &harness.worker,
        10,
        |event| matches!(event, SshEvent::TerminalOpenFailed { host_id: h, initial: true, .. } if h == "host-h"),
    );
    match failed {
        SshEvent::TerminalOpenFailed { kind, reason, .. } => {
            assert_eq!(kind, SshErrorKind::ShellRejected);
            assert!(reason.contains("Shell"), "reason: {reason}");
            assert!(reason.contains("拒绝"));
        }
        _ => unreachable!(),
    }
    // The failed attempt must release its channel; no terminal was ever committed.
    assert_eq!(server.snapshot().shell_requests, 0);
    assert_eq!(server.snapshot().pty_requests, 1);
    let started = Instant::now();
    loop {
        if server.snapshot().channel_closes >= 1 {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "half-open channel was not closed"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}
