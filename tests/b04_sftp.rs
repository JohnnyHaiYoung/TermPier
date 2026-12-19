mod b02_support;

use b02_support::{ServerConfig, SftpFixture, SftpTestFs, TestSshServer};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use termpier::model::AuthMethod;
use termpier::ssh::{
    SftpEntry, SftpEntryKind, SftpErrorKind, SshCommand, SshEvent, SshStatus, SshWorker,
};
use zeroize::Zeroizing;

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

fn connect(
    h: &Harness,
    host_id: &str,
    port: u16,
    generation: u64,
    request_id: u64,
    terminal_id: &str,
) {
    assert!(h.worker.send(SshCommand::Connect {
        host_id: host_id.into(),
        generation,
        host: "127.0.0.1".into(),
        port,
        username: "dev".into(),
        password: Zeroizing::new("test-secret".to_string()),
        auth_method: AuthMethod::Password,
        identity_file: None,
        save_credential_ref: None,
        keepalive_secs: 0,
        initial_terminal_id: terminal_id.into(),
        request_id,
        cols: 80,
        rows: 24,
    }));
}

fn accept_host_key(worker: &SshWorker, host_id: &str, generation: u64) {
    let event = wait_event(worker, 5, |event| {
        matches!(
            event,
            SshEvent::HostKeyPrompt {
                host_id: h,
                generation: g,
                ..
            } if h == host_id && *g == generation
        )
    });
    if let SshEvent::HostKeyPrompt { prompt_id, .. } = event {
        worker.send(SshCommand::HostKeyDecision {
            host_id: host_id.into(),
            generation,
            prompt_id,
            accept: true,
        });
    }
}

fn connect_and_open_terminal(h: &Harness, server: &TestSshServer, host_id: &str) {
    connect(h, host_id, server.port, 1, 1, "t1");
    accept_host_key(&h.worker, host_id, 1);
    wait_event(
        &h.worker,
        10,
        |event| matches!(event, SshEvent::TerminalOpened { host_id: id, terminal_id, .. } if id == host_id && terminal_id == "t1"),
    );
}

fn sftp_list(h: &Harness, host_id: &str, generation: u64, request_id: u64, path: Option<&str>) {
    assert!(h.worker.send(SshCommand::SftpList {
        host_id: host_id.into(),
        generation,
        request_id,
        path: path.map(str::to_string),
    }));
}

fn wait_sftp_dir(
    worker: &SshWorker,
    host_id: &str,
    generation: u64,
    request_id: u64,
) -> (String, Vec<SftpEntry>, bool) {
    let event = wait_event(worker, 10, |event| {
        matches!(
            event,
            SshEvent::SftpDirectory { host_id: h, generation: g, request_id: r, .. }
                if h == host_id && *g == generation && *r == request_id
        )
    });
    match event {
        SshEvent::SftpDirectory {
            path,
            entries,
            truncated,
            ..
        } => (path, entries, truncated),
        _ => unreachable!(),
    }
}

fn wait_sftp_error(
    worker: &SshWorker,
    host_id: &str,
    generation: u64,
    request_id: u64,
) -> (SftpErrorKind, String) {
    let event = wait_event(worker, 10, |event| {
        matches!(
            event,
            SshEvent::SftpError { host_id: h, generation: g, request_id: r, .. }
                if h == host_id && *g == generation && *r == request_id
        )
    });
    match event {
        SshEvent::SftpError { kind, reason, .. } => (kind, reason),
        _ => unreachable!(),
    }
}

fn send_pwd_and_wait(
    worker: &SshWorker,
    host_id: &str,
    generation: u64,
    terminal_id: &str,
) -> String {
    assert!(worker.send(SshCommand::Input {
        host_id: host_id.into(),
        generation,
        terminal_id: terminal_id.into(),
        request_id: 9999,
        data: b"pwd\r".to_vec(),
    }));
    let mut output = String::new();
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(5) {
        if let Some(SshEvent::Output {
            host_id: id,
            generation: g,
            terminal_id: t,
            data,
            ..
        }) = worker.try_recv()
        {
            if id == host_id && g == generation && t == terminal_id {
                output.push_str(&String::from_utf8_lossy(&data));
                if output.contains("$ pwd") && output.contains("/home/test") {
                    break;
                }
            }
        } else {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    assert!(
        output.contains("$ pwd"),
        "terminal did not echo input: {output:?}"
    );
    assert!(
        output.contains("/home/test"),
        "terminal did not answer pwd after SFTP work: {output:?}"
    );
    output
}

#[test]
fn sftp_lists_home_metadata_over_same_auth_and_reuses_subsystem_channel() {
    let server = TestSshServer::start(ServerConfig::default());
    let h = Harness::new();
    connect_and_open_terminal(&h, &server, "sftp-a");
    let before = server.snapshot();
    assert_eq!(before.auth_successes, 1);
    assert_eq!(before.shell_requests, 1);
    assert_eq!(before.channel_opens, 1);
    assert_eq!(before.sftp_subsystem_requests, 0);

    sftp_list(&h, "sftp-a", 1, 100, None);
    let (path, entries, truncated) = wait_sftp_dir(&h.worker, "sftp-a", 1, 100);
    assert_eq!(path, "/home/dev");
    assert!(!truncated);
    assert_eq!(
        server.snapshot().auth_successes,
        1,
        "SFTP must not re-authenticate"
    );
    assert_eq!(
        server.snapshot().shell_requests,
        1,
        "SFTP must not open another shell"
    );
    assert_eq!(server.snapshot().sftp_subsystem_requests, 1);
    assert!(server.snapshot().sftp_opendirs >= 1);

    let find = |name: &str| {
        entries
            .iter()
            .find(|e| e.name == name)
            .unwrap_or_else(|| panic!("missing {name}"))
    };
    let src = find("src");
    assert_eq!(src.kind, SftpEntryKind::Directory);
    assert_eq!(src.size, 4096);
    assert_eq!(src.permissions, "drwxr-xr-x");
    assert_eq!(src.mode & 0o7777, 0o755);
    assert_eq!(src.modified, Some(1_700_000_000));
    let readme = find("readme.txt");
    assert_eq!(readme.kind, SftpEntryKind::File);
    assert_eq!(readme.size, 42);
    assert_eq!(readme.permissions, "-rw-r--r--");
    assert_eq!(readme.mode & 0o7777, 0o644);
    assert_eq!(readme.modified, Some(1_700_123_456));
    let unicode = find("空格 文件.txt");
    assert_eq!(unicode.kind, SftpEntryKind::File);
    assert_eq!(unicode.size, 7);
    assert_eq!(unicode.permissions, "-rw-------");
    assert_eq!(find(".hidden").kind, SftpEntryKind::File);
    let link = find("link-to-src");
    assert_eq!(link.kind, SftpEntryKind::Symlink);
    assert_eq!(link.permissions, "lrwxrwxrwx");
    assert_eq!(link.size, 7);
    // Directories are listed first, then files, symlinks; hidden entries are
    // still returned by the worker (the UI applies the settings filter).
    let first_non_dir = entries
        .iter()
        .position(|e| e.kind != SftpEntryKind::Directory)
        .unwrap();
    assert!(entries[..first_non_dir]
        .iter()
        .all(|e| e.kind == SftpEntryKind::Directory));
    assert!(entries.iter().any(|e| e.name == ".hidden"));

    // Enter a subdirectory: path is canonicalized by the server and the same
    // SFTP subsystem channel is reused.
    sftp_list(&h, "sftp-a", 1, 101, Some("/home/dev/src"));
    let (path2, entries2, _) = wait_sftp_dir(&h.worker, "sftp-a", 1, 101);
    assert_eq!(path2, "/home/dev/src");
    assert!(entries2
        .iter()
        .any(|e| e.name == "main.rs" && e.size == 1234));
    assert!(entries2
        .iter()
        .any(|e| e.name == "nested" && e.kind == SftpEntryKind::Directory));
    let after = server.snapshot();
    assert_eq!(after.auth_successes, 1);
    assert_eq!(after.shell_requests, 1);
    assert_eq!(
        after.sftp_subsystem_requests, 1,
        "SFTP session must be reused"
    );
    assert_eq!(after.channel_opens, 2, "terminal + one SFTP channel");

    // The original terminal still works after the SFTP channel was opened.
    send_pwd_and_wait(&h.worker, "sftp-a", 1, "t1");
    assert_eq!(server.snapshot().auth_successes, 1);
}

#[test]
fn sftp_empty_permission_denied_missing_and_not_directory_errors_are_explicit() {
    let mut fs = SftpTestFs::default();
    fs.dir(
        "/home/dev",
        vec![
            SftpFixture::dir("empty", 0o755),
            SftpFixture::dir("private", 0o700),
            SftpFixture::file("plain.txt", 12, 0o644),
            SftpFixture::file(".only-hidden", 1, 0o600),
        ],
    );
    fs.dir("/home/dev/empty", vec![]);
    fs.dir(
        "/home/dev/private",
        vec![SftpFixture::file("secret.txt", 9, 0o600)],
    );
    fs.deny("/home/dev/private");
    let config = ServerConfig {
        sftp_fs: std::sync::Arc::new(fs),
        ..Default::default()
    };
    let server = TestSshServer::start(config);
    let h = Harness::new();
    connect_and_open_terminal(&h, &server, "sftp-err");

    sftp_list(&h, "sftp-err", 1, 200, Some("/home/dev/empty"));
    let (path, entries, truncated) = wait_sftp_dir(&h.worker, "sftp-err", 1, 200);
    assert_eq!(path, "/home/dev/empty");
    assert!(entries.is_empty());
    assert!(!truncated);

    sftp_list(&h, "sftp-err", 1, 201, Some("/home/dev/private"));
    let (kind, reason) = wait_sftp_error(&h.worker, "sftp-err", 1, 201);
    assert_eq!(kind, SftpErrorKind::PermissionDenied, "{reason}");
    assert!(
        reason.contains("权限") || reason.to_lowercase().contains("permission denied"),
        "{reason}"
    );

    sftp_list(&h, "sftp-err", 1, 202, Some("/home/dev/does-not-exist"));
    let (kind, reason) = wait_sftp_error(&h.worker, "sftp-err", 1, 202);
    assert_eq!(kind, SftpErrorKind::NoSuchFile, "{reason}");
    assert!(
        reason.contains("不存在") || reason.to_lowercase().contains("no such file"),
        "{reason}"
    );

    sftp_list(&h, "sftp-err", 1, 203, Some("/home/dev/plain.txt"));
    let (kind, reason) = wait_sftp_error(&h.worker, "sftp-err", 1, 203);
    assert_eq!(kind, SftpErrorKind::NotDirectory, "{reason}");
    assert!(reason.contains("不是目录"), "{reason}");

    // A subsequent good listing on the same SFTP session still works.
    sftp_list(&h, "sftp-err", 1, 204, None);
    let (_, entries, _) = wait_sftp_dir(&h.worker, "sftp-err", 1, 204);
    assert!(entries.iter().any(|e| e.name == "plain.txt"));
    assert!(entries.iter().any(|e| e.name == ".only-hidden"));
    let snap = server.snapshot();
    assert_eq!(snap.auth_successes, 1);
    assert_eq!(snap.sftp_subsystem_requests, 1);
}

#[test]
fn sftp_subsystem_rejected_shows_real_reason_keeps_terminal_and_does_not_retry() {
    let config = ServerConfig {
        sftp_supported: false,
        ..Default::default()
    };
    let server = TestSshServer::start(config);
    let h = Harness::new();
    connect_and_open_terminal(&h, &server, "sftp-reject");
    sftp_list(&h, "sftp-reject", 1, 300, None);
    let (kind, reason) = wait_sftp_error(&h.worker, "sftp-reject", 1, 300);
    assert_eq!(kind, SftpErrorKind::SubsystemRejected, "{reason}");
    assert!(
        reason.contains("拒绝") && reason.contains("sftp"),
        "{reason}"
    );
    assert!(reason.contains("原终端未受影响"), "{reason}");
    std::thread::sleep(Duration::from_millis(150));
    let snap = server.snapshot();
    assert_eq!(snap.sftp_subsystem_requests, 1, "no automatic retry");
    assert_eq!(snap.sftp_subsystem_rejections, 1);
    assert_eq!(snap.auth_successes, 1);
    assert_eq!(
        snap.channel_opens, 2,
        "terminal channel + rejected SFTP channel"
    );
    // Original terminal is unaffected.
    send_pwd_and_wait(&h.worker, "sftp-reject", 1, "t1");
}

#[test]
fn sftp_max_sessions_rejection_reports_real_reason_keeps_terminal_and_does_not_retry() {
    let config = ServerConfig {
        max_sessions: 1,
        ..Default::default()
    };
    let server = TestSshServer::start(config);
    let h = Harness::new();
    connect_and_open_terminal(&h, &server, "sftp-max");
    sftp_list(&h, "sftp-max", 1, 400, None);
    let (kind, reason) = wait_sftp_error(&h.worker, "sftp-max", 1, 400);
    assert_eq!(kind, SftpErrorKind::OpenRejected, "{reason}");
    assert!(
        reason
            .to_lowercase()
            .contains("administratively prohibited"),
        "{reason}"
    );
    assert!(reason.contains("MaxSessions"), "{reason}");
    assert!(reason.contains("原终端未受影响"), "{reason}");
    std::thread::sleep(Duration::from_millis(150));
    let snap = server.snapshot();
    assert_eq!(
        snap.channel_opens, 1,
        "only the original terminal channel exists"
    );
    assert_eq!(
        snap.channel_rejections, 1,
        "one rejected SFTP open, no loop"
    );
    assert_eq!(
        snap.sftp_subsystem_requests, 0,
        "SFTP was refused before subsystem"
    );
    assert_eq!(snap.auth_successes, 1, "no re-authentication");
    send_pwd_and_wait(&h.worker, "sftp-max", 1, "t1");
    assert_eq!(server.snapshot().auth_successes, 1);
}

#[test]
fn closing_a_terminal_does_not_close_sftp_and_closing_the_last_owner_cleans_up() {
    let server = TestSshServer::start(ServerConfig::default());
    let h = Harness::new();
    connect_and_open_terminal(&h, &server, "sftp-life");
    sftp_list(&h, "sftp-life", 1, 500, None);
    let _ = wait_sftp_dir(&h.worker, "sftp-life", 1, 500);

    // Closing the only terminal tab keeps the Transport alive because SFTP
    // is still an active channel user.
    assert!(h.worker.send(SshCommand::CloseTerminal {
        host_id: "sftp-life".into(),
        generation: 1,
        terminal_id: "t1".into(),
        request_id: 501,
    }));
    std::thread::sleep(Duration::from_millis(100));
    sftp_list(&h, "sftp-life", 1, 502, Some("/home/dev/src"));
    let (path, entries, _) = wait_sftp_dir(&h.worker, "sftp-life", 1, 502);
    assert_eq!(path, "/home/dev/src");
    assert!(entries.iter().any(|e| e.name == "main.rs"));
    let snap = server.snapshot();
    assert_eq!(snap.auth_successes, 1);
    assert_eq!(snap.sftp_subsystem_requests, 1);
    assert_eq!(snap.channel_opens, 2);

    // Disconnect (workspace/application cleanup) closes the connection and
    // its SFTP channel; no later response is produced for an old request.
    assert!(h.worker.send(SshCommand::Disconnect {
        host_id: "sftp-life".into(),
        generation: 1,
    }));
    wait_event(
        &h.worker,
        5,
        |event| matches!(event, SshEvent::Status { host_id: id, status: SshStatus::Closed, .. } if id == "sftp-life"),
    );
    sftp_list(&h, "sftp-life", 1, 503, None);
    std::thread::sleep(Duration::from_millis(150));
    while let Some(event) = h.worker.try_recv() {
        assert!(
            !matches!(
                event,
                SshEvent::SftpDirectory {
                    request_id: 503,
                    ..
                } | SshEvent::SftpError {
                    request_id: 503,
                    ..
                }
            ),
            "disconnected connection must not answer SFTP: {event:?}"
        );
    }
}

#[test]
fn fast_directory_request_wins_and_reconnect_rejects_old_generation() {
    let mut fs = SftpTestFs::default();
    fs.delay("/home/dev/src", Duration::from_millis(450));
    let config = ServerConfig {
        sftp_fs: std::sync::Arc::new(fs),
        ..Default::default()
    };
    let server = TestSshServer::start(config);
    let h = Harness::new();
    connect_and_open_terminal(&h, &server, "sftp-race");

    // Old slow request A ("src") then newer fast request B (home). They are
    // independent tasks on the same SFTP session, so B completes before A.
    sftp_list(&h, "sftp-race", 1, 600, Some("/home/dev/src"));
    sftp_list(&h, "sftp-race", 1, 601, None);
    let mut order = Vec::new();
    let started = Instant::now();
    while order.len() < 2 && started.elapsed() < Duration::from_secs(5) {
        if let Some(SshEvent::SftpDirectory {
            request_id, path, ..
        }) = h.worker.try_recv()
        {
            order.push((request_id, path));
        } else {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    assert_eq!(
        order.len(),
        2,
        "both requested listings should complete: {order:?}"
    );
    assert_eq!(
        order[0],
        (601, "/home/dev".to_string()),
        "newer request must finish first: {order:?}"
    );
    assert_eq!(order[1], (600, "/home/dev/src".to_string()));
    assert_eq!(server.snapshot().sftp_subsystem_requests, 1);
    assert_eq!(server.snapshot().auth_successes, 1);

    // Disconnect and reconnect with generation + 1. Commands carrying the old
    // generation are ignored by the worker; only the new generation answers.
    assert!(h.worker.send(SshCommand::Disconnect {
        host_id: "sftp-race".into(),
        generation: 1,
    }));
    wait_event(
        &h.worker,
        5,
        |event| matches!(event, SshEvent::Status { host_id: id, generation: 1, status: SshStatus::Closed, .. } if id == "sftp-race"),
    );
    connect(&h, "sftp-race", server.port, 2, 2, "t1");
    // Host key decision is requested again for the new connection generation.
    let e = wait_event(&h.worker, 8, |event| {
        matches!(
            event,
            SshEvent::HostKeyPrompt { generation: 2, .. }
                | SshEvent::TerminalOpened { generation: 2, .. }
        )
    });
    if let SshEvent::HostKeyPrompt { prompt_id, .. } = e {
        assert!(h.worker.send(SshCommand::HostKeyDecision {
            host_id: "sftp-race".into(),
            generation: 2,
            prompt_id,
            accept: true,
        }));
        wait_event(
            &h.worker,
            8,
            |event| matches!(event, SshEvent::TerminalOpened { host_id: id, generation: 2, .. } if id == "sftp-race"),
        );
    }
    let auth_after_reconnect = server.snapshot().auth_successes;
    assert_eq!(auth_after_reconnect, 2);

    sftp_list(&h, "sftp-race", 1, 700, Some("/home/dev/src")); // stale generation
    sftp_list(&h, "sftp-race", 2, 701, None);
    let (path, _, _) = wait_sftp_dir(&h.worker, "sftp-race", 2, 701);
    assert_eq!(path, "/home/dev");
    std::thread::sleep(Duration::from_millis(150));
    while let Some(event) = h.worker.try_recv() {
        if let SshEvent::SftpDirectory {
            generation,
            request_id,
            ..
        }
        | SshEvent::SftpError {
            generation,
            request_id,
            ..
        } = event
        {
            assert!(
                generation == 2 && request_id == 701,
                "old generation leaked: gen={generation} req={request_id}"
            );
        }
    }
    assert_eq!(server.snapshot().auth_successes, 2);
}
