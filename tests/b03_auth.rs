mod b02_support;

use b02_support::{ServerConfig, TestSshServer};
use rand_core::OsRng;
use russh::keys::ssh_key::LineEnding;
use russh::keys::{Algorithm, PrivateKey};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use termpier::model::AuthMethod;
use termpier::ssh::{SshCommand, SshErrorKind, SshEvent, SshStatus, SshWorker};
use zeroize::Zeroizing;

static AGENT_ENV_LOCK: Mutex<()> = Mutex::new(());

struct Harness {
    _dir: TempDir,
    worker: SshWorker,
}
impl Harness {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("normal").join("termpier.sqlite3");
        let worker = SshWorker::spawn(&db, termpier::store::Profile::Normal);
        Self { _dir: dir, worker }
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

fn connect_with(
    h: &Harness,
    host_id: &str,
    port: u16,
    username: &str,
    method: AuthMethod,
    identity_file: Option<&Path>,
    secret: &str,
) {
    h.worker.send(SshCommand::Connect {
        host_id: host_id.into(),
        generation: 1,
        host: "127.0.0.1".into(),
        port,
        username: username.into(),
        password: Zeroizing::new(secret.to_string()),
        auth_method: method,
        identity_file: identity_file.map(|p| p.to_string_lossy().to_string()),
        save_credential_ref: None,
        keepalive_secs: 0,
        initial_terminal_id: "t1".into(),
        request_id: 1,
        cols: 80,
        rows: 24,
    });
}

fn accept_host_key(worker: &SshWorker, host_id: &str) {
    let event = wait_event(worker, 5, |event| {
        matches!(event, SshEvent::HostKeyPrompt { .. })
    });
    if let SshEvent::HostKeyPrompt { prompt_id, .. } = event {
        worker.send(SshCommand::HostKeyDecision {
            host_id: host_id.into(),
            generation: 1,
            prompt_id,
            accept: true,
        });
    }
}

#[test]
fn publickey_unencrypted_and_encrypted_success_and_wrong_passphrase_failure() {
    let server = TestSshServer::start(ServerConfig::default());
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let key = PrivateKey::random(&mut OsRng, Algorithm::Ed25519).unwrap();
    let plain_path = dir.path().join("id_ed25519");
    std::fs::write(
        &plain_path,
        key.to_openssh(LineEnding::LF).unwrap().as_bytes(),
    )
    .unwrap();

    connect_with(
        &h,
        "pk-plain",
        server.port,
        "dev",
        AuthMethod::PublicKey,
        Some(&plain_path),
        "",
    );
    accept_host_key(&h.worker, "pk-plain");
    wait_event(
        &h.worker,
        10,
        |event| matches!(event, SshEvent::TerminalOpened { terminal_id, .. } if terminal_id == "t1"),
    );
    let snap = server.snapshot();
    assert_eq!(snap.auth_successes, 1);
    assert_eq!(snap.publickey_successes, 1);
    // The private key file is only a path reference and was not copied into the DB.
    let db = h._dir.path().join("normal").join("termpier.sqlite3");
    let raw = if db.exists() {
        std::fs::read(&db).unwrap_or_default()
    } else {
        Vec::new()
    };
    assert!(!raw.windows(27).any(|w| w == b"BEGIN OPENSSH PRIVATE KEY"));
    assert!(!String::from_utf8_lossy(&raw).contains("id_ed25519"));

    // Encrypted key: correct passphrase succeeds, wrong passphrase fails clearly.
    let mut rng = OsRng;
    let passphrase = "b03-test-only-key-passphrase";
    let encrypted = key.encrypt(&mut rng, passphrase).unwrap();
    assert!(encrypted.is_encrypted());
    let enc_path = dir.path().join("id_ed25519_encrypted");
    std::fs::write(
        &enc_path,
        encrypted.to_openssh(LineEnding::LF).unwrap().as_bytes(),
    )
    .unwrap();

    let server2 = TestSshServer::start(ServerConfig::default());
    let h2 = Harness::new();
    connect_with(
        &h2,
        "pk-enc-ok",
        server2.port,
        "dev",
        AuthMethod::PublicKey,
        Some(&enc_path),
        passphrase,
    );
    accept_host_key(&h2.worker, "pk-enc-ok");
    wait_event(
        &h2.worker,
        10,
        |event| matches!(event, SshEvent::TerminalOpened { terminal_id, .. } if terminal_id == "t1"),
    );
    assert_eq!(server2.snapshot().publickey_successes, 1);

    let server3 = TestSshServer::start(ServerConfig::default());
    let h3 = Harness::new();
    connect_with(
        &h3,
        "pk-enc-bad",
        server3.port,
        "dev",
        AuthMethod::PublicKey,
        Some(&enc_path),
        "deliberately-wrong-passphrase",
    );
    accept_host_key(&h3.worker, "pk-enc-bad");
    let failed = wait_event(&h3.worker, 10, |event| {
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
            assert_eq!(kind, SshErrorKind::KeyFile);
            assert!(reason.contains("私钥"), "{reason}");
            assert!(!reason.contains("deliberately-wrong-passphrase"));
            assert!(!reason.contains("BEGIN OPENSSH PRIVATE KEY"));
        }
        _ => unreachable!(),
    }
    assert_eq!(server3.snapshot().publickey_successes, 0);
    assert_eq!(server3.snapshot().channel_opens, 0);
}

#[test]
fn publickey_rejected_is_auth_failure_and_no_terminal_is_committed() {
    let server = TestSshServer::start(ServerConfig {
        allow_publickey: false,
        ..Default::default()
    });
    let dir = tempfile::tempdir().unwrap();
    let h = Harness::new();
    let key = PrivateKey::random(&mut OsRng, Algorithm::Ed25519).unwrap();
    let path = dir.path().join("id_ed25519");
    std::fs::write(&path, key.to_openssh(LineEnding::LF).unwrap().as_bytes()).unwrap();
    connect_with(
        &h,
        "pk-reject",
        server.port,
        "dev",
        AuthMethod::PublicKey,
        Some(&path),
        "",
    );
    accept_host_key(&h.worker, "pk-reject");
    let failed = wait_event(&h.worker, 10, |event| {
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
            assert!(reason.contains("公钥"), "{reason}");
        }
        _ => unreachable!(),
    }
    assert_eq!(server.snapshot().publickey_successes, 0);
    assert_eq!(server.snapshot().channel_opens, 0);
}

#[test]
fn keyboard_interactive_two_rounds_success_cancel_and_failure() {
    let ki_config = || ServerConfig {
        keyboard_interactive: true,
        ki_code1: "otp-round-one".into(),
        ki_code2: "confirm-round-two".into(),
        ..Default::default()
    };

    // Two-round success.
    let server = TestSshServer::start(ki_config());
    let h = Harness::new();
    connect_with(
        &h,
        "ki-ok",
        server.port,
        "dev",
        AuthMethod::KeyboardInteractive,
        None,
        "",
    );
    accept_host_key(&h.worker, "ki-ok");
    let first = wait_event(&h.worker, 10, |event| {
        matches!(event, SshEvent::KeyboardInteractivePrompt { .. })
    });
    let (first_id, first_prompts) = match first {
        SshEvent::KeyboardInteractivePrompt {
            prompt_id, prompts, ..
        } => (prompt_id, prompts),
        _ => unreachable!(),
    };
    assert_eq!(first_prompts, vec![("动态验证码: ".to_string(), false)]);
    h.worker.send(SshCommand::KeyboardInteractiveRespond {
        host_id: "ki-ok".into(),
        generation: 1,
        prompt_id: first_id,
        responses: Some(vec![Zeroizing::new("otp-round-one".to_string())]),
    });
    let second = wait_event(
        &h.worker,
        10,
        |event| matches!(event, SshEvent::KeyboardInteractivePrompt { prompt_id, .. } if *prompt_id != first_id),
    );
    let (second_id, second_prompts) = match second {
        SshEvent::KeyboardInteractivePrompt {
            prompt_id, prompts, ..
        } => (prompt_id, prompts),
        _ => unreachable!(),
    };
    assert_eq!(second_prompts, vec![("确认口令: ".to_string(), true)]);
    h.worker.send(SshCommand::KeyboardInteractiveRespond {
        host_id: "ki-ok".into(),
        generation: 1,
        prompt_id: second_id,
        responses: Some(vec![Zeroizing::new("confirm-round-two".to_string())]),
    });
    wait_event(
        &h.worker,
        10,
        |event| matches!(event, SshEvent::TerminalOpened { terminal_id, .. } if terminal_id == "t1"),
    );
    let snap = server.snapshot();
    assert_eq!(snap.keyboard_rounds_served, 2);
    assert_eq!(snap.keyboard_successes, 1);
    assert_eq!(snap.auth_successes, 1);

    // Cancel after the first prompt: one clear cancel result, no retry/terminal.
    let server_cancel = TestSshServer::start(ki_config());
    let hc = Harness::new();
    connect_with(
        &hc,
        "ki-cancel",
        server_cancel.port,
        "dev",
        AuthMethod::KeyboardInteractive,
        None,
        "",
    );
    accept_host_key(&hc.worker, "ki-cancel");
    let prompt = wait_event(&hc.worker, 10, |event| {
        matches!(event, SshEvent::KeyboardInteractivePrompt { .. })
    });
    let prompt_id = match prompt {
        SshEvent::KeyboardInteractivePrompt { prompt_id, .. } => prompt_id,
        _ => unreachable!(),
    };
    hc.worker.send(SshCommand::KeyboardInteractiveRespond {
        host_id: "ki-cancel".into(),
        generation: 1,
        prompt_id,
        responses: None,
    });
    let cancelled = wait_event(&hc.worker, 10, |event| {
        matches!(
            event,
            SshEvent::Status {
                status: SshStatus::Failed { .. },
                ..
            }
        )
    });
    match cancelled {
        SshEvent::Status {
            status: SshStatus::Failed { kind, reason },
            ..
        } => {
            assert_eq!(kind, SshErrorKind::Cancelled);
            assert!(reason.contains("取消"), "{reason}");
        }
        _ => unreachable!(),
    }
    assert_eq!(server_cancel.snapshot().keyboard_rounds_served, 1);
    assert_eq!(server_cancel.snapshot().channel_opens, 0);
    std::thread::sleep(Duration::from_millis(150));
    while let Some(event) = hc.worker.try_recv() {
        assert!(
            !matches!(
                event,
                SshEvent::KeyboardInteractivePrompt { .. } | SshEvent::TerminalOpened { .. }
            ),
            "cancelled login must not retry or open a terminal"
        );
    }

    // Wrong first answer: single rejection, no retry loop.
    let server_bad = TestSshServer::start(ki_config());
    let hb = Harness::new();
    connect_with(
        &hb,
        "ki-bad",
        server_bad.port,
        "dev",
        AuthMethod::KeyboardInteractive,
        None,
        "",
    );
    accept_host_key(&hb.worker, "ki-bad");
    let prompt = wait_event(&hb.worker, 10, |event| {
        matches!(event, SshEvent::KeyboardInteractivePrompt { .. })
    });
    let prompt_id = match prompt {
        SshEvent::KeyboardInteractivePrompt { prompt_id, .. } => prompt_id,
        _ => unreachable!(),
    };
    hb.worker.send(SshCommand::KeyboardInteractiveRespond {
        host_id: "ki-bad".into(),
        generation: 1,
        prompt_id,
        responses: Some(vec![Zeroizing::new("wrong-otp".to_string())]),
    });
    let failed = wait_event(&hb.worker, 10, |event| {
        matches!(
            event,
            SshEvent::Status {
                status: SshStatus::Failed { .. },
                ..
            }
        )
    });
    assert!(matches!(
        failed,
        SshEvent::Status {
            status: SshStatus::Failed {
                kind: SshErrorKind::AuthFailed,
                ..
            },
            ..
        }
    ));
    assert_eq!(server_bad.snapshot().keyboard_rounds_served, 1);
    assert_eq!(server_bad.snapshot().keyboard_successes, 0);
}

#[test]
fn keyboard_second_round_rejects_stale_replies_and_cancels_without_opening() {
    let server = TestSshServer::start(ServerConfig {
        keyboard_interactive: true,
        ki_code1: "first-test-answer".into(),
        ki_code2: "second-test-answer".into(),
        ..Default::default()
    });
    let h = Harness::new();
    let host = "ki-cancel-second";
    connect_with(
        &h,
        host,
        server.port,
        "dev",
        AuthMethod::KeyboardInteractive,
        None,
        "",
    );
    accept_host_key(&h.worker, host);
    let next_prompt = || match wait_event(&h.worker, 5, |e| {
        matches!(e, SshEvent::KeyboardInteractivePrompt { .. })
    }) {
        SshEvent::KeyboardInteractivePrompt { prompt_id, .. } => prompt_id,
        _ => unreachable!(),
    };
    let reply = |generation, prompt_id, value: Option<&str>| {
        assert!(h.worker.send(SshCommand::KeyboardInteractiveRespond {
            host_id: host.into(),
            generation,
            prompt_id,
            responses: value.map(|s| vec![Zeroizing::new(s.to_owned())]),
        }));
    };
    let first = next_prompt();
    reply(1, first, Some("first-test-answer"));
    let second = next_prompt();
    assert_ne!(first, second);
    // Either stale answer would authenticate if routed to this round.
    reply(1, first, Some("second-test-answer"));
    reply(0, second, Some("second-test-answer"));
    reply(1, second, None);
    let result = wait_event(&h.worker, 5, |e| {
        matches!(
            e,
            SshEvent::Status {
                status: SshStatus::Failed { .. } | SshStatus::Connected,
                ..
            } | SshEvent::TerminalOpened { .. }
                | SshEvent::CredentialSaved { .. }
        )
    });
    assert!(matches!(
        result,
        SshEvent::Status {
            status: SshStatus::Failed {
                kind: SshErrorKind::Cancelled,
                ..
            },
            ..
        }
    ));
    let snapshot = server.snapshot();
    assert_eq!(snapshot.keyboard_rounds_served, 2);
    assert_eq!(snapshot.keyboard_successes, 0);
    assert_eq!(snapshot.channel_opens, 0);
}

#[test]
fn agent_unavailable_is_explicit_and_does_not_retry() {
    let _guard = AGENT_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // Use a definitely absent test pipe even if this host later enables ssh-agent.
    let absent = format!(r"\\.\pipe\termpier-missing-agent-{}", std::process::id());
    let previous = std::env::var("TERMPIER_TEST_AGENT_PIPE").ok();
    std::env::set_var("TERMPIER_TEST_AGENT_PIPE", &absent);
    let server = TestSshServer::start(ServerConfig::default());
    let h = Harness::new();
    connect_with(
        &h,
        "agent-missing",
        server.port,
        "dev",
        AuthMethod::Agent,
        None,
        "",
    );
    accept_host_key(&h.worker, "agent-missing");
    let failed = wait_event(&h.worker, 10, |event| {
        matches!(
            event,
            SshEvent::Status {
                status: SshStatus::Failed { .. },
                ..
            }
        )
    });
    match previous {
        Some(value) => std::env::set_var("TERMPIER_TEST_AGENT_PIPE", value),
        None => std::env::remove_var("TERMPIER_TEST_AGENT_PIPE"),
    }
    match failed {
        SshEvent::Status {
            status: SshStatus::Failed { kind, reason },
            ..
        } => {
            assert_eq!(kind, SshErrorKind::AgentUnavailable);
            assert!(reason.contains("Agent"), "{reason}");
            assert!(reason.contains("不可用"), "{reason}");
        }
        _ => unreachable!(),
    }
    assert_eq!(server.snapshot().auth_successes, 0);
    assert_eq!(server.snapshot().channel_opens, 0);
    std::thread::sleep(Duration::from_millis(150));
    while let Some(event) = h.worker.try_recv() {
        assert!(
            !matches!(event, SshEvent::TerminalOpened { .. }),
            "agent failure must not open a terminal"
        );
    }
}

#[cfg(windows)]
#[test]
fn agent_provider_success_via_injected_test_pipe_never_exports_or_copies_private_key() {
    use russh::keys::agent::client::AgentClient;
    use std::sync::mpsc;
    use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};

    let _guard = AGENT_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_TEST_AGENT_PIPE").ok();
    let pipe = format!(
        r"\\.\pipe\termpier-b03-agent-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let key = PrivateKey::random(&mut OsRng, Algorithm::Ed25519).unwrap();
    let public_fingerprint = key
        .public_key()
        .fingerprint(russh::keys::HashAlg::Sha256)
        .to_string();
    let key_for_agent = key.clone();
    let pipe_for_agent = pipe.clone();
    let (ready_tx, ready_rx) = mpsc::channel::<()>();
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let agent_thread = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let pipe_for_listener = pipe_for_agent.clone();
            let (conn_tx, mut conn_rx) =
                tokio::sync::mpsc::channel::<std::io::Result<NamedPipeServer>>(8);
            // Create the first server instance before spawning the accept loop.
            // This removes the scheduling race where the client retries for a
            // pipe that does not exist yet. Creation errors are loud so a
            // sandbox that denies named pipes is distinguishable from a hang.
            let first_server = ServerOptions::new()
                .first_pipe_instance(true)
                .create(&pipe_for_listener)
                .expect("create first injected test agent pipe server");
            let listener_task = tokio::spawn(async move {
                let mut server = first_server;
                loop {
                    if server.connect().await.is_err() {
                        break;
                    }
                    if conn_tx.send(Ok(server)).await.is_err() {
                        break;
                    }
                    let next = match ServerOptions::new().create(&pipe_for_listener) {
                        Ok(server) => server,
                        Err(error) => {
                            eprintln!("create next injected test agent pipe server: {error}");
                            break;
                        }
                    };
                    server = next;
                }
            });
            let stream = futures::stream::poll_fn(move |cx| conn_rx.poll_recv(cx));
            let accept_task = tokio::spawn(async move {
                let _ =
                    russh::keys::agent::server::serve::<NamedPipeServer, _, ()>(stream, ()).await;
            });
            // The test provider adds one identity only to its private test pipe.
            let mut client = None;
            for _ in 0..1000 {
                match AgentClient::connect_named_pipe(&pipe_for_agent).await {
                    Ok(connected) => {
                        client = Some(connected);
                        break;
                    }
                    Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
                }
            }
            let mut client = client.expect("connect to injected test agent pipe");
            client
                .add_identity(&key_for_agent, &[])
                .await
                .expect("populate injected test signature provider");
            let _ = ready_tx.send(());
            let _ = stop_rx.await;
            accept_task.abort();
            listener_task.abort();
        });
    });
    ready_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("test agent provider should become ready");
    std::env::set_var("TERMPIER_TEST_AGENT_PIPE", &pipe);
    let server = TestSshServer::start(ServerConfig::default());
    let h = Harness::new();
    connect_with(
        &h,
        "agent-injected-provider",
        server.port,
        "dev",
        AuthMethod::Agent,
        None,
        "",
    );
    accept_host_key(&h.worker, "agent-injected-provider");
    let outcome = wait_event(&h.worker, 12, |event| {
        matches!(
            event,
            SshEvent::TerminalOpened { .. }
                | SshEvent::Status {
                    status: SshStatus::Failed { .. },
                    ..
                }
        )
    });
    match previous {
        Some(value) => std::env::set_var("TERMPIER_TEST_AGENT_PIPE", value),
        None => std::env::remove_var("TERMPIER_TEST_AGENT_PIPE"),
    }
    let _ = stop_tx.send(());
    let _ = agent_thread.join();
    match outcome {
        SshEvent::TerminalOpened { .. } => {}
        other => panic!("agent authentication with injected provider failed: {other:?}"),
    }
    let snap = server.snapshot();
    assert_eq!(
        snap.publickey_successes, 1,
        "server saw one signed publickey auth"
    );
    assert_eq!(snap.auth_successes, 1);
    // No private-key body or provider secret is ever stored in the worker DB
    // or in any UI event; we only keep non-secret host metadata.
    let db = h._dir.path().join("normal").join("termpier.sqlite3");
    if let Ok(raw) = std::fs::read(&db) {
        let text = String::from_utf8_lossy(&raw);
        assert!(!text.contains("BEGIN OPENSSH PRIVATE KEY"));
        assert!(!text.contains(&public_fingerprint));
    }
}
