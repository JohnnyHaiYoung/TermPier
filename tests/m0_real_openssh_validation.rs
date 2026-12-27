//! Real OpenSSH authentication and changed host-key prompt probe.
//! Ignored by default; requires a temporary loopback sshd with password and
//! public-key auth enabled.
use std::sync::Arc;
use std::time::{Duration, Instant};

use russh_sftp::client::rawsession::RawSftpSession;
use tokio::io::{AsyncBufReadExt, BufReader};

use termpier::model::AuthMethod;
use termpier::sftp_transfer::{SftpTransferKind, SftpTransferResult};
use termpier::ssh::{SshCommand, SshErrorKind, SshEvent, SshStatus, SshWorker};
use termpier::store::{Profile, Store};
use zeroize::Zeroizing;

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
            panic!("timed out waiting for real OpenSSH auth event");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn connect(
    worker: &SshWorker,
    host_id: &str,
    port: u16,
    user: &str,
    method: AuthMethod,
    password: &str,
    identity_file: Option<&str>,
) {
    assert!(worker.send(SshCommand::Connect {
        host_id: host_id.into(),
        generation: 1,
        host: "127.0.0.1".into(),
        port,
        username: user.into(),
        password: Zeroizing::new(password.to_string()),
        auth_method: method,
        identity_file: identity_file.map(str::to_string),
        save_credential_ref: None,
        keepalive_secs: 30,
        initial_terminal_id: "t1".into(),
        request_id: 1,
        cols: 100,
        rows: 30,
    }));
}

fn accept_prompt(worker: &SshWorker, host_id: &str, mut check: impl FnMut(&str, bool, &[String])) {
    let event = wait_event(
        worker,
        10,
        |event| matches!(event, SshEvent::HostKeyPrompt { host_id: h, .. } if h == host_id),
    );
    let SshEvent::HostKeyPrompt {
        prompt_id,
        fingerprint,
        changed,
        previous,
        ..
    } = event
    else {
        unreachable!()
    };
    check(&fingerprint, changed, &previous);
    assert!(worker.send(SshCommand::HostKeyDecision {
        host_id: host_id.into(),
        generation: 1,
        prompt_id,
        accept: true,
    }));
}

#[test]
#[ignore = "requires a local real OpenSSH server plus B04_REAL_PORT/USER/PASSWORD and B04_REAL_IDENTITY_FILE"]
fn real_openssh_publickey_auth_and_changed_hostkey_confirmation() {
    let port: u16 = std::env::var("B04_REAL_PORT")
        .expect("B04_REAL_PORT")
        .parse()
        .unwrap();
    let user = std::env::var("B04_REAL_USER").expect("B04_REAL_USER");
    let identity = std::env::var("B04_REAL_IDENTITY_FILE").expect("B04_REAL_IDENTITY_FILE");
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("normal").join("termpier.sqlite3");
    let worker = SshWorker::spawn(&db, Profile::Normal);

    // First real connection uses public-key auth (no password secret supplied).
    connect(
        &worker,
        "m0-pk",
        port,
        &user,
        AuthMethod::PublicKey,
        "",
        Some(&identity),
    );
    let mut initial_fp = String::new();
    accept_prompt(&worker, "m0-pk", |fp, changed, previous| {
        assert!(!changed, "new endpoint must not claim a previous key");
        assert!(previous.is_empty());
        assert!(fp.starts_with("SHA256:"), "unexpected fingerprint {fp}");
        initial_fp = fp.to_string();
    });
    let opened = wait_event(&worker, 15, |event| {
        matches!(event, SshEvent::TerminalOpened { host_id, .. } if host_id == "m0-pk")
            || matches!(event, SshEvent::TerminalOpenFailed { host_id, .. } if host_id == "m0-pk")
            || matches!(event, SshEvent::Status { host_id, status: SshStatus::Failed { .. }, .. } if host_id == "m0-pk")
    });
    assert!(
        matches!(opened, SshEvent::TerminalOpened { .. }),
        "public-key auth failed: {opened:?}"
    );

    let stored = Store::open(&db, Profile::Normal)
        .unwrap()
        .known_host_keys("127.0.0.1", port)
        .unwrap();
    assert!(
        stored.iter().any(|key| key.fingerprint == initial_fp),
        "accepted fingerprint was not stored: {stored:?}"
    );

    // Replace the trust record, as if this endpoint had a different old key.
    let old_fp = "SHA256:old-trusted-fingerprint";
    Store::open(&db, Profile::Normal)
        .unwrap()
        .trust_host_key("127.0.0.1", port, "ssh-ed25519", old_fp)
        .unwrap();
    connect(
        &worker,
        "m0-changed",
        port,
        &user,
        AuthMethod::PublicKey,
        "",
        Some(&identity),
    );
    let prompt = wait_event(
        &worker,
        10,
        |event| matches!(event, SshEvent::HostKeyPrompt { host_id, .. } if host_id == "m0-changed"),
    );
    let SshEvent::HostKeyPrompt {
        prompt_id,
        changed,
        previous,
        ..
    } = prompt
    else {
        unreachable!()
    };
    assert!(changed, "changed host key must be flagged");
    assert!(
        previous.iter().any(|p| p.contains(old_fp)),
        "previous keys: {previous:?}"
    );
    assert!(worker.send(SshCommand::HostKeyDecision {
        host_id: "m0-changed".into(),
        generation: 1,
        prompt_id,
        accept: false,
    }));
    let refused = wait_event(
        &worker,
        10,
        |event| matches!(event, SshEvent::Status { host_id, status: SshStatus::Failed { .. }, .. } if host_id == "m0-changed"),
    );
    assert!(
        matches!(
            refused,
            SshEvent::Status {
                status: SshStatus::Failed {
                    kind: SshErrorKind::HostKeyRejected,
                    ..
                },
                ..
            }
        ),
        "{refused:?}"
    );
    let still_old = Store::open(&db, Profile::Normal)
        .unwrap()
        .known_host_keys("127.0.0.1", port)
        .unwrap();
    assert!(
        still_old.iter().any(|key| key.fingerprint == old_fp),
        "rejecting a changed key must keep old trust: {still_old:?}"
    );

    // An explicit acceptance is required again and only then replaces trust.
    connect(
        &worker,
        "m0-accepted-change",
        port,
        &user,
        AuthMethod::PublicKey,
        "",
        Some(&identity),
    );
    let prompt = wait_event(
        &worker,
        10,
        |event| matches!(event, SshEvent::HostKeyPrompt { host_id, changed: true, .. } if host_id == "m0-accepted-change"),
    );
    let SshEvent::HostKeyPrompt { prompt_id, .. } = prompt else {
        unreachable!()
    };
    assert!(worker.send(SshCommand::HostKeyDecision {
        host_id: "m0-accepted-change".into(),
        generation: 1,
        prompt_id,
        accept: true,
    }));
    let opened2 = wait_event(&worker, 15, |event| {
        matches!(event, SshEvent::TerminalOpened { host_id, .. } if host_id == "m0-accepted-change")
            || matches!(event, SshEvent::TerminalOpenFailed { host_id, .. } if host_id == "m0-accepted-change")
            || matches!(event, SshEvent::Status { host_id, status: SshStatus::Failed { .. }, .. } if host_id == "m0-accepted-change")
    });
    assert!(
        matches!(opened2, SshEvent::TerminalOpened { .. }),
        "explicit changed-key acceptance failed: {opened2:?}"
    );
    let after = Store::open(&db, Profile::Normal)
        .unwrap()
        .known_host_keys("127.0.0.1", port)
        .unwrap();
    assert!(
        after.iter().any(|key| key.fingerprint == initial_fp),
        "new explicit trust should be stored: {after:?}"
    );
    eprintln!("M0_REAL_PK_AUTH_OK port={port} user={user} fingerprint={initial_fp}");
    eprintln!("M0_REAL_HOSTKEY_CHANGED_OK rejected_without_overwrite=true explicit_accept_updates_trust=true");
}
#[test]
#[ignore = "requires a local real OpenSSH server plus B04_REAL_PORT/USER/PASSWORD"]
fn real_openssh_sftp_upload_cancel_midflight_cleans_partial() {
    let port: u16 = std::env::var("B04_REAL_PORT")
        .expect("B04_REAL_PORT")
        .parse()
        .unwrap();
    let user = std::env::var("B04_REAL_USER").expect("B04_REAL_USER");
    let password = std::env::var("B04_REAL_PASSWORD").expect("B04_REAL_PASSWORD");
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("normal").join("termpier.sqlite3");
    let worker = SshWorker::spawn(&db, Profile::Normal);
    let host_id = "m0-sftp-cancel";
    connect(
        &worker,
        host_id,
        port,
        &user,
        AuthMethod::Password,
        &password,
        None,
    );
    accept_prompt(&worker, host_id, |_, _, _| {});
    let opened = wait_event(&worker, 15, |event| {
        matches!(event, SshEvent::TerminalOpened { host_id: h, .. } if h == host_id)
            || matches!(event, SshEvent::TerminalOpenFailed { host_id: h, .. } if h == host_id)
    });
    assert!(
        matches!(opened, SshEvent::TerminalOpened { .. }),
        "{opened:?}"
    );

    let local = tempfile::tempdir().unwrap();
    let source = local.path().join("m0-cancel-source.bin");
    let bytes = 64 * 1024 * 1024usize;
    std::fs::write(&source, vec![0x5a_u8; bytes]).unwrap();
    let transfer_id = 7001_u64;
    assert!(worker.send(SshCommand::SftpTransferStart {
        host_id: host_id.into(),
        generation: 1,
        transfer_id,
        kind: SftpTransferKind::Upload {
            local_path: source.display().to_string(),
            remote_dir: "/home/devb04".into(),
        },
    }));

    // Wait until bytes are actually in flight, then cancel through the public
    // worker control path. This exercises a real SFTP session, not a fake FS.
    let progress = wait_event(&worker, 20, |event| {
        matches!(event, SshEvent::SftpTransferProgress { transfer_id: id, .. } if *id == transfer_id)
            || matches!(event, SshEvent::SftpTransferFinished { transfer_id: id, .. } if *id == transfer_id)
    });
    assert!(
        matches!(progress, SshEvent::SftpTransferProgress { .. }),
        "transfer finished before cancel: {progress:?}"
    );
    assert!(worker.send(SshCommand::SftpTransferCancel {
        host_id: host_id.into(),
        generation: 1,
        transfer_id
    }));
    let finished = wait_event(
        &worker,
        20,
        |event| matches!(event, SshEvent::SftpTransferFinished { transfer_id: id, .. } if *id == transfer_id),
    );
    let SshEvent::SftpTransferFinished { result, .. } = finished else {
        unreachable!()
    };
    assert!(
        matches!(result, SftpTransferResult::Cancelled(_)),
        "cancel result: {result:?}"
    );

    // The canceled file must not be visible at the final name and no partial temp
    // should remain. The source file must be untouched.
    assert!(worker.send(SshCommand::SftpList {
        host_id: host_id.into(),
        generation: 1,
        request_id: 7002,
        path: Some("/home/devb04".into())
    }));
    let listed = wait_event(&worker, 15, |event| {
        matches!(
            event,
            SshEvent::SftpDirectory {
                request_id: 7002,
                ..
            } | SshEvent::SftpError {
                request_id: 7002,
                ..
            }
        )
    });
    let SshEvent::SftpDirectory { entries, .. } = listed else {
        panic!("list after cancel failed: {listed:?}")
    };
    let leaked: Vec<_> = entries
        .iter()
        .filter(|e| e.name.contains("m0-cancel-source") || e.name.contains(".termpier-part-"))
        .collect();
    assert!(leaked.is_empty(), "cancel left remote entries: {leaked:?}");
    assert_eq!(std::fs::metadata(&source).unwrap().len() as usize, bytes);
    eprintln!("M0_REAL_SFTP_CANCEL_OK transfer_id={transfer_id} cleanup_verified=true source_untouched=true");
}

struct AcceptEphemeralKey;

impl russh::client::Handler for AcceptEphemeralKey {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        _server_public_key: &russh::keys::PublicKey,
    ) -> Result<bool, Self::Error> {
        Ok(true)
    }
}

// Negotiate the SFTP subsystem with the lockfile's russh-sftp client directly.
// This intentionally does not use a product SFTP event: the assertion is the
// protocol VERSION reply from a separately authenticated real OpenSSH server.
#[tokio::test(flavor = "current_thread")]
#[ignore = "requires a local real OpenSSH server plus M0_REAL_PORT/USER/PASSWORD"]
async fn real_openssh_sftp_version_reply_is_three() {
    let port: u16 = std::env::var("M0_REAL_PORT")
        .expect("M0_REAL_PORT")
        .parse()
        .unwrap();
    let user = std::env::var("M0_REAL_USER").expect("M0_REAL_USER");
    let password = std::env::var("M0_REAL_PASSWORD").expect("M0_REAL_PASSWORD");

    // Independently capture the plain SSH identification before negotiating.
    let mut tcp = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::net::TcpStream::connect(("127.0.0.1", port)),
    )
    .await
    .expect("connect banner socket")
    .expect("connect banner socket");
    let mut banner = String::new();
    tokio::time::timeout(
        Duration::from_secs(5),
        BufReader::new(&mut tcp).read_line(&mut banner),
    )
    .await
    .expect("read server banner")
    .expect("read server banner");
    drop(tcp);
    assert!(
        banner.starts_with("SSH-2.0-OpenSSH_"),
        "not an OpenSSH banner: {banner:?}"
    );

    let config = russh::client::Config {
        inactivity_timeout: Some(Duration::from_secs(15)),
        ..Default::default()
    };
    let mut session = tokio::time::timeout(
        Duration::from_secs(10),
        russh::client::connect(Arc::new(config), ("127.0.0.1", port), AcceptEphemeralKey),
    )
    .await
    .expect("SSH connect timeout")
    .expect("SSH connect");
    let auth = tokio::time::timeout(
        Duration::from_secs(10),
        session.authenticate_password(user, password),
    )
    .await
    .expect("SSH auth timeout")
    .expect("SSH auth");
    assert!(auth.success(), "password auth rejected");
    let channel = tokio::time::timeout(Duration::from_secs(10), session.channel_open_session())
        .await
        .expect("open session timeout")
        .expect("open session");
    tokio::time::timeout(
        Duration::from_secs(10),
        channel.request_subsystem(true, "sftp"),
    )
    .await
    .expect("request subsystem timeout")
    .expect("request sftp subsystem");

    let raw = RawSftpSession::new(channel.into_stream());
    let version = tokio::time::timeout(Duration::from_secs(10), raw.init())
        .await
        .expect("SFTP VERSION timeout")
        .expect("SFTP VERSION");
    assert_eq!(version.version, 3, "SFTP protocol version");
    assert!(
        !version.extensions.is_empty(),
        "real OpenSSH SFTP server should advertise its extensions"
    );
    let mut extensions: Vec<&str> = version.extensions.keys().map(String::as_str).collect();
    extensions.sort_unstable();
    eprintln!(
        "M0_REAL_SFTP_VERSION_OK banner={} version={} extensions={}",
        banner.trim(),
        version.version,
        extensions.join(",")
    );
    let _ = session
        .disconnect(russh::Disconnect::ByApplication, "M0 SFTP probe done", "")
        .await;
}

fn connect_generation(
    worker: &SshWorker,
    host_id: &str,
    generation: u64,
    port: u16,
    user: &str,
    password: &str,
    terminal_id: &str,
    request_id: u64,
) {
    assert!(worker.send(SshCommand::Connect {
        host_id: host_id.to_string(),
        generation,
        host: "127.0.0.1".into(),
        port,
        username: user.to_string(),
        password: Zeroizing::new(password.to_string()),
        auth_method: AuthMethod::Password,
        identity_file: None,
        save_credential_ref: None,
        keepalive_secs: 30,
        initial_terminal_id: terminal_id.to_string(),
        request_id,
        cols: 100,
        rows: 30,
    }));
}

// Wait only for output on the specified connection generation and terminal.
// Commands are split by shell quotes so the echoed input does not satisfy the
// marker assertion; only shell execution produces the contiguous marker.
fn wait_output_contains(
    worker: &SshWorker,
    seconds: u64,
    generation: u64,
    terminal_id: &str,
    needle: &str,
) -> String {
    let started = Instant::now();
    let mut output = Vec::new();
    loop {
        while let Some(event) = worker.try_recv() {
            if let SshEvent::Output {
                generation: got_generation,
                terminal_id: got_terminal,
                data,
                ..
            } = event
            {
                if got_generation == generation && got_terminal == terminal_id {
                    output.extend_from_slice(&data);
                    let text = String::from_utf8_lossy(&output);
                    if text.contains(needle) {
                        return text.into_owned();
                    }
                }
            }
        }
        if started.elapsed() > Duration::from_secs(seconds) {
            let tail = String::from_utf8_lossy(&output);
            panic!("timed out waiting for {needle} on {generation}/{terminal_id}: {tail:?}");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn terminal_outcome_for(event: &SshEvent, host_id: &str, generation: u64) -> bool {
    match event {
        SshEvent::TerminalOpened {
            host_id: h,
            generation: g,
            ..
        }
        | SshEvent::TerminalOpenFailed {
            host_id: h,
            generation: g,
            ..
        }
        | SshEvent::HostKeyPrompt {
            host_id: h,
            generation: g,
            ..
        }
        | SshEvent::Status {
            host_id: h,
            generation: g,
            status: SshStatus::Failed { .. },
            ..
        } => h == host_id && *g == generation,
        _ => false,
    }
}

#[test]
#[ignore = "requires a local real OpenSSH server plus M0_REAL_PORT/USER/PASSWORD"]
fn real_openssh_involuntary_drop_then_manual_reconnect_discards_old_input() {
    let port: u16 = std::env::var("M0_REAL_PORT")
        .expect("M0_REAL_PORT")
        .parse()
        .unwrap();
    let user = std::env::var("M0_REAL_USER").expect("M0_REAL_USER");
    let password = std::env::var("M0_REAL_PASSWORD").expect("M0_REAL_PASSWORD");
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("normal").join("termpier.sqlite3");
    let worker = SshWorker::spawn(&db, Profile::Normal);
    let host_id = "m0-real-reconnect";

    connect_generation(&worker, host_id, 1, port, &user, &password, "t1", 1);
    accept_prompt(&worker, host_id, |_, changed, _| assert!(!changed));
    let opened = wait_event(&worker, 15, |event| terminal_outcome_for(event, host_id, 1));
    assert!(
        matches!(opened, SshEvent::TerminalOpened { .. }),
        "{opened:?}"
    );
    assert!(worker.send(SshCommand::Input {
        host_id: host_id.into(),
        generation: 1,
        terminal_id: "t1".into(),
        request_id: 2,
        data: b"echo M0_READY_\"1\"\n".to_vec(),
    }));
    wait_output_contains(&worker, 10, 1, "t1", "M0_READY_1");

    // End only this authenticated session's sshd child via the shell. The main
    // listening sshd stays up for the explicit reconnect below.
    assert!(worker.send(SshCommand::Input {
        host_id: host_id.into(),
        generation: 1,
        terminal_id: "t1".into(),
        request_id: 3,
        data: b"kill -HUP $PPID\n".to_vec(),
    }));
    let dropped = wait_event(&worker, 10, |event| {
        matches!(
            event,
            SshEvent::Disconnected { host_id: h, generation: 1, .. } if h == host_id
        )
    });
    let SshEvent::Disconnected { reason, .. } = dropped else {
        unreachable!()
    };
    assert!(!reason.is_empty());
    assert!(
        Store::open(&db, Profile::Normal)
            .unwrap()
            .known_host_keys("127.0.0.1", port)
            .unwrap()
            .iter()
            .any(|key| key.fingerprint.starts_with("SHA256:")),
        "accepted key should remain trusted for the same endpoint"
    );

    // The next connection is explicit and is a new generation. It must not
    // prompt again for the already-trusted endpoint and must not inherit t1.
    connect_generation(&worker, host_id, 2, port, &user, &password, "t2", 4);
    let reopened = wait_event(&worker, 15, |event| terminal_outcome_for(event, host_id, 2));
    assert!(
        matches!(reopened, SshEvent::TerminalOpened { .. }),
        "{reopened:?}"
    );

    // Late old-generation input and an old Disconnect must be inert. Even if
    // they were executed, the old echo marker would surface in gen 2 output.
    assert!(worker.send(SshCommand::Input {
        host_id: host_id.into(),
        generation: 1,
        terminal_id: "t1".into(),
        request_id: 5,
        data: b"echo M0_STALE_\"1\"\n".to_vec(),
    }));
    assert!(worker.send(SshCommand::Disconnect {
        host_id: host_id.into(),
        generation: 1,
    }));
    assert!(worker.send(SshCommand::Input {
        host_id: host_id.into(),
        generation: 2,
        terminal_id: "t2".into(),
        request_id: 6,
        data: b"echo M0_NEW_\"2\"\n".to_vec(),
    }));
    let fresh = wait_output_contains(&worker, 10, 2, "t2", "M0_NEW_2");
    assert!(
        !fresh.contains("M0_STALE_1"),
        "stale input executed: {fresh:?}"
    );
    assert!(worker.send(SshCommand::Disconnect {
        host_id: host_id.into(),
        generation: 2,
    }));
    eprintln!("M0_REAL_RECONNECT_OK fresh_generation=2 old_input_discarded=true");
}
