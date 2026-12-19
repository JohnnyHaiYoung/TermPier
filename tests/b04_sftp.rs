mod b02_support;

use b02_support::{ServerConfig, SftpFixture, SftpScriptPage, SftpTestFs, TestSshServer};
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

#[test]
fn sftp_initialization_is_async_single_flight_and_keeps_terminal_responsive() {
    let mut fs = SftpTestFs::default();
    fs.init_delay(Duration::from_millis(800));
    let server = TestSshServer::start(ServerConfig {
        sftp_fs: std::sync::Arc::new(fs),
        ..Default::default()
    });
    let h = Harness::new();
    connect_and_open_terminal(&h, &server, "sftp-async");
    sftp_list(&h, "sftp-async", 1, 800, None);
    sftp_list(&h, "sftp-async", 1, 801, None);
    // Wait until the server has accepted the subsystem and is delaying INIT.
    let wait_start = Instant::now();
    while server.snapshot().sftp_subsystem_requests == 0
        && wait_start.elapsed() < Duration::from_secs(3)
    {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(server.snapshot().sftp_subsystem_requests, 1);
    let input_start = Instant::now();
    assert!(h.worker.send(SshCommand::Input {
        host_id: "sftp-async".into(),
        generation: 1,
        terminal_id: "t1".into(),
        request_id: 900,
        data: b"pwd\r".to_vec(),
    }));
    let got_input = || {
        server
            .snapshot()
            .raw_inputs
            .values()
            .any(|data| data.windows(3).any(|w| w == b"pwd"))
    };
    while !got_input() && input_start.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(5));
    }
    let input_elapsed = input_start.elapsed();
    assert!(
        got_input(),
        "original terminal input did not reach the server during SFTP init"
    );
    assert!(
        input_elapsed < Duration::from_millis(600),
        "terminal input stalled for {input_elapsed:?} while SFTP init delay is 800ms"
    );
    // Both concurrent first requests are served after the single SFTP init,
    // with no duplicate channel/authentication attempt.
    let mut got_ids = Vec::new();
    let dirs_start = Instant::now();
    while got_ids.len() < 2 && dirs_start.elapsed() < Duration::from_secs(8) {
        if let Some(SshEvent::SftpDirectory {
            request_id, path, ..
        }) = h.worker.try_recv()
        {
            if request_id == 800 || request_id == 801 {
                assert_eq!(path, "/home/dev");
                got_ids.push(request_id);
            }
        } else {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    got_ids.sort();
    assert_eq!(
        got_ids,
        vec![800, 801],
        "both queued first listings must complete"
    );
    let snap = server.snapshot();
    assert_eq!(snap.auth_successes, 1);
    assert_eq!(snap.shell_requests, 1);
    assert_eq!(snap.channel_opens, 2, "terminal + exactly one SFTP channel");
    assert_eq!(
        snap.sftp_subsystem_requests, 1,
        "single-flight initialization"
    );
    assert!(
        snap.sftp_closes >= 2,
        "each listed directory handle is closed"
    );
    send_pwd_and_wait(&h.worker, "sftp-async", 1, "t1");
    assert_eq!(server.snapshot().auth_successes, 1);
}

#[test]
fn failed_sftp_init_answers_all_pending_requests_once_and_explicit_retry_is_allowed() {
    let server = TestSshServer::start(ServerConfig {
        sftp_supported: false,
        ..Default::default()
    });
    let h = Harness::new();
    connect_and_open_terminal(&h, &server, "sftp-init-fail");
    sftp_list(&h, "sftp-init-fail", 1, 810, None);
    sftp_list(&h, "sftp-init-fail", 1, 811, Some("/home/dev/src"));
    let mut errors = Vec::new();
    let started = Instant::now();
    while errors.len() < 2 && started.elapsed() < Duration::from_secs(8) {
        if let Some(SshEvent::SftpError {
            request_id,
            kind,
            reason,
            ..
        }) = h.worker.try_recv()
        {
            if request_id == 810 || request_id == 811 {
                assert_eq!(kind, SftpErrorKind::SubsystemRejected, "{reason}");
                assert!(
                    reason.contains("拒绝") && reason.contains("sftp"),
                    "{reason}"
                );
                errors.push(request_id);
            }
        } else {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    errors.sort();
    assert_eq!(
        errors,
        vec![810, 811],
        "all coalesced pending requests get the init failure"
    );
    std::thread::sleep(Duration::from_millis(120));
    let snap = server.snapshot();
    assert_eq!(
        snap.sftp_subsystem_requests, 1,
        "one init attempt for concurrent requests"
    );
    assert_eq!(snap.sftp_subsystem_rejections, 1);
    assert_eq!(snap.auth_successes, 1);
    // Only an explicit later user request may retry; it is not automatic.
    sftp_list(&h, "sftp-init-fail", 1, 812, None);
    let (kind, reason) = wait_sftp_error(&h.worker, "sftp-init-fail", 1, 812);
    assert_eq!(kind, SftpErrorKind::SubsystemRejected, "{reason}");
    assert_eq!(server.snapshot().sftp_subsystem_requests, 2);
    assert_eq!(server.snapshot().auth_successes, 1);
    send_pwd_and_wait(&h.worker, "sftp-init-fail", 1, "t1");
}

#[test]
fn disconnect_during_sftp_init_cancels_pending_requests_and_reconnect_gets_fresh_state() {
    let mut fs = SftpTestFs::default();
    fs.init_delay(Duration::from_millis(1100));
    let server = TestSshServer::start(ServerConfig {
        sftp_fs: std::sync::Arc::new(fs),
        ..Default::default()
    });
    let h = Harness::new();
    connect_and_open_terminal(&h, &server, "sftp-init-drop");
    sftp_list(&h, "sftp-init-drop", 1, 820, None);
    sftp_list(&h, "sftp-init-drop", 1, 821, Some("/home/dev/src"));
    let started = Instant::now();
    while server.snapshot().sftp_subsystem_requests == 0
        && started.elapsed() < Duration::from_secs(3)
    {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(server.snapshot().sftp_subsystem_requests, 1);
    assert!(h.worker.send(SshCommand::Disconnect {
        host_id: "sftp-init-drop".into(),
        generation: 1,
    }));
    wait_event(
        &h.worker,
        5,
        |event| matches!(event, SshEvent::Status { host_id, generation: 1, status: SshStatus::Closed, .. } if host_id == "sftp-init-drop"),
    );
    // Wait past the delayed INIT; the aborted init/pending requests must not
    // deliver any old-generation directory/error event.
    std::thread::sleep(Duration::from_millis(1250));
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
                generation != 1 || (request_id != 820 && request_id != 821),
                "disconnected init delivered a stale SFTP event: {event:?}"
            );
        }
    }
    // Reconnect as generation 2: fresh init starts only on the new request.
    connect(&h, "sftp-init-drop", server.port, 2, 2, "t1");
    let e = wait_event(&h.worker, 8, |event| {
        matches!(
            event,
            SshEvent::HostKeyPrompt { generation: 2, .. }
                | SshEvent::TerminalOpened { generation: 2, .. }
        )
    });
    if matches!(e, SshEvent::HostKeyPrompt { .. }) {
        if let SshEvent::HostKeyPrompt { prompt_id, .. } = e {
            h.worker.send(SshCommand::HostKeyDecision {
                host_id: "sftp-init-drop".into(),
                generation: 2,
                prompt_id,
                accept: true,
            });
        }
        wait_event(
            &h.worker,
            8,
            |event| matches!(event, SshEvent::TerminalOpened { host_id, generation: 2, .. } if host_id == "sftp-init-drop"),
        );
    }
    assert_eq!(server.snapshot().auth_successes, 2);
    sftp_list(&h, "sftp-init-drop", 2, 830, None);
    let (path, entries, _) = wait_sftp_dir(&h.worker, "sftp-init-drop", 2, 830);
    assert_eq!(path, "/home/dev");
    assert!(entries.iter().any(|entry| entry.name == "readme.txt"));
    let snap = server.snapshot();
    assert_eq!(snap.auth_successes, 2);
    assert_eq!(snap.sftp_subsystem_requests, 2, "one init per generation");
}

#[test]
fn sftp_directory_cap_is_enforced_during_readdir_with_lookahead_and_close() {
    let mut fs = SftpTestFs::default();
    for total in [4095u32, 4096, 4097, 8192] {
        fs.paged_dir(&format!("/home/dev/p{total}"), total);
    }
    let server = TestSshServer::start(ServerConfig {
        sftp_fs: std::sync::Arc::new(fs),
        ..Default::default()
    });
    let h = Harness::new();
    connect_and_open_terminal(&h, &server, "sftp-bound");
    let cases = [
        (4095u32, 4095usize, false, 32usize),
        (4096, 4096, false, 32),
        (4097, 4096, true, 33),
        (8192, 4096, true, 33),
    ];
    for (index, (total, expected_len, expected_truncated, expected_pages)) in
        cases.into_iter().enumerate()
    {
        let path = format!("/home/dev/p{total}");
        let before = server.snapshot();
        let request_id = 900 + index as u64;
        sftp_list(&h, "sftp-bound", 1, request_id, Some(&path));
        let (resolved, entries, truncated) = wait_sftp_dir(&h.worker, "sftp-bound", 1, request_id);
        assert_eq!(resolved, path);
        assert_eq!(entries.len(), expected_len, "total {total}");
        assert_eq!(truncated, expected_truncated, "total {total}");
        let after = server.snapshot();
        assert_eq!(
            after.sftp_readdirs - before.sftp_readdirs,
            expected_pages,
            "wire READDIR pages for {total}: cap must stop reading at 4096 + one lookahead"
        );
        assert_eq!(
            after.sftp_closes - before.sftp_closes,
            1,
            "directory handle must be closed for total {total}"
        );
        let names: std::collections::HashSet<&str> =
            entries.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names.len(), entries.len(), "no duplicates at total {total}");
        for entry in &entries {
            assert!(entry.name.starts_with("sample-"), "{}", entry.name);
            assert_eq!(entry.permissions, "-rw-r--r--");
            assert_eq!(entry.kind, SftpEntryKind::File);
        }
    }
    let snap = server.snapshot();
    assert_eq!(snap.auth_successes, 1);
    assert_eq!(snap.shell_requests, 1);
    assert_eq!(snap.channel_opens, 2);
    assert_eq!(
        snap.sftp_subsystem_requests, 1,
        "same SFTP session reused across directories"
    );
}

#[test]
fn sftp_permissions_include_setuid_setgid_and_sticky_bits() {
    let mut fs = SftpTestFs::default();
    fs.dir(
        "/home/dev",
        vec![
            SftpFixture::dir("drop", 0o1777),
            SftpFixture::dir("team", 0o2755),
            SftpFixture::dir("shared", 0o3775),
            SftpFixture::file("sample", 3, 0o4644),
            SftpFixture::file("group", 3, 0o2644),
            SftpFixture::file("stickyfile", 3, 0o1644),
        ],
    );
    let server = TestSshServer::start(ServerConfig {
        sftp_fs: std::sync::Arc::new(fs),
        ..Default::default()
    });
    let h = Harness::new();
    connect_and_open_terminal(&h, &server, "sftp-mode");
    sftp_list(&h, "sftp-mode", 1, 940, None);
    let (_, entries, _) = wait_sftp_dir(&h.worker, "sftp-mode", 1, 940);
    let actual = entries
        .iter()
        .map(|entry| {
            format!(
                "{} {:04o} {}",
                entry.name,
                entry.mode & 0o7777,
                entry.permissions
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        actual,
        [
            "drop 1777 drwxrwxrwt",
            "shared 3775 drwxrwsr-t",
            "team 2755 drwxr-sr-x",
            "group 2644 -rw-r-Sr--",
            "sample 4644 -rwSr--r--",
            "stickyfile 1644 -rw-r--r-T",
        ]
    );
}

#[test]
fn disconnect_during_slow_readdir_cancels_task_and_old_response_never_arrives() {
    let mut fs = SftpTestFs::default();
    fs.delay("/home/dev/src", Duration::from_millis(900));
    let server = TestSshServer::start(ServerConfig {
        sftp_fs: std::sync::Arc::new(fs),
        ..Default::default()
    });
    let h = Harness::new();
    connect_and_open_terminal(&h, &server, "sftp-read-drop");
    sftp_list(&h, "sftp-read-drop", 1, 960, Some("/home/dev/src"));
    let started = Instant::now();
    while server.snapshot().sftp_opendirs == 0 && started.elapsed() < Duration::from_secs(4) {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        server.snapshot().sftp_opendirs > 0,
        "slow readdir should be in flight"
    );
    assert!(h.worker.send(SshCommand::Disconnect {
        host_id: "sftp-read-drop".into(),
        generation: 1,
    }));
    wait_event(
        &h.worker,
        5,
        |event| matches!(event, SshEvent::Status { host_id, generation: 1, status: SshStatus::Closed, .. } if host_id == "sftp-read-drop"),
    );
    std::thread::sleep(Duration::from_millis(1050));
    while let Some(event) = h.worker.try_recv() {
        assert!(
            !matches!(
                event,
                SshEvent::SftpDirectory {
                    request_id: 960,
                    ..
                } | SshEvent::SftpError {
                    request_id: 960,
                    ..
                }
            ),
            "cancelled slow readdir leaked a result: {event:?}"
        );
    }
}

#[test]
fn sftp_readdir_timeout_is_reported_and_handle_is_closed_before_next_list() {
    let mut fs = SftpTestFs::default();
    fs.dir(
        "/home/dev/slow",
        vec![SftpFixture::file("late.txt", 1, 0o644)],
    );
    fs.delay("/home/dev/slow", Duration::from_secs(16));
    let server = TestSshServer::start(ServerConfig {
        sftp_fs: std::sync::Arc::new(fs),
        ..Default::default()
    });
    let h = Harness::new();
    connect_and_open_terminal(&h, &server, "sftp-timeout");
    let closes_before = server.snapshot().sftp_closes;
    let started = Instant::now();
    sftp_list(&h, "sftp-timeout", 1, 970, Some("/home/dev/slow"));
    let event = wait_event(&h.worker, 20, |event| {
        matches!(
            event,
            SshEvent::SftpError {
                request_id: 970,
                ..
            } | SshEvent::SftpDirectory {
                request_id: 970,
                ..
            }
        )
    });
    let elapsed = started.elapsed();
    match event {
        SshEvent::SftpError { kind, reason, .. } => {
            assert_eq!(kind, SftpErrorKind::Timeout, "{reason}");
            assert!(reason.contains("超时"), "{reason}");
        }
        other => panic!("slow readdir should time out instead of draining: {other:?}"),
    }
    assert!(
        elapsed >= Duration::from_secs(14),
        "timeout fired too early: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(19),
        "timeout took too long: {elapsed:?}"
    );
    // The server's delayed READDIR returns at ~16s; the queued CLOSE is then
    // processed. This observes that a CLOSE was sent on the timeout path.
    let close_wait = Instant::now();
    while server.snapshot().sftp_closes <= closes_before
        && close_wait.elapsed() < Duration::from_secs(5)
    {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        server.snapshot().sftp_closes > closes_before,
        "timeout path must close the directory handle"
    );
    // The SFTP session remains reusable for the next explicit request.
    sftp_list(&h, "sftp-timeout", 1, 971, None);
    let (path, entries, _) = wait_sftp_dir(&h.worker, "sftp-timeout", 1, 971);
    assert_eq!(path, "/home/dev");
    assert!(entries.iter().any(|entry| entry.name == "readme.txt"));
    let snap = server.snapshot();
    assert_eq!(snap.auth_successes, 1);
    assert_eq!(snap.shell_requests, 1);
    assert_eq!(snap.sftp_subsystem_requests, 1);
}

fn dots_only() -> Vec<SftpFixture> {
    vec![SftpFixture::dir(".", 0o755), SftpFixture::dir("..", 0o755)]
}

#[test]
fn sftp_dot_only_pages_are_not_eof_and_later_files_or_errors_are_seen() {
    let mut fs = SftpTestFs::default();
    let file = |name: &str| SftpFixture::file(name, 7, 0o644);
    fs.scripted_dir(
        "/home/dev/qa-split",
        vec![
            SftpScriptPage::Entries(dots_only()),
            SftpScriptPage::Entries(vec![file("报告 01.txt")]),
        ],
    );
    fs.scripted_dir(
        "/home/dev/qa-middle",
        vec![
            SftpScriptPage::Entries(vec![file("first.txt")]),
            SftpScriptPage::Entries(dots_only()),
            SftpScriptPage::Entries(vec![file("last.txt")]),
        ],
    );
    fs.scripted_dir(
        "/home/dev/qa-empty",
        vec![SftpScriptPage::Entries(dots_only())],
    );
    fs.scripted_dir(
        "/home/dev/qa-end",
        vec![
            SftpScriptPage::Entries(vec![file("first.txt")]),
            SftpScriptPage::Entries(dots_only()),
        ],
    );
    fs.scripted_dir(
        "/home/dev/qa-denied",
        vec![
            SftpScriptPage::Entries(dots_only()),
            SftpScriptPage::PermissionDenied,
        ],
    );
    fs.scripted_dir(
        "/home/dev/qa-multi-dots",
        vec![
            SftpScriptPage::Entries(dots_only()),
            SftpScriptPage::Entries(dots_only()),
            SftpScriptPage::Entries(dots_only()),
            SftpScriptPage::Entries(vec![file("after.txt")]),
        ],
    );
    let server = TestSshServer::start(ServerConfig {
        sftp_fs: std::sync::Arc::new(fs),
        ..Default::default()
    });
    let h = Harness::new();
    connect_and_open_terminal(&h, &server, "sftp-dot-pages");

    let before = server.snapshot();
    sftp_list(&h, "sftp-dot-pages", 1, 1001, Some("/home/dev/qa-split"));
    let (_, entries, truncated) = wait_sftp_dir(&h.worker, "sftp-dot-pages", 1, 1001);
    assert_eq!(
        entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
        ["报告 01.txt"]
    );
    assert!(!truncated);
    let after = server.snapshot();
    assert_eq!(
        after.sftp_readdirs - before.sftp_readdirs,
        2,
        "dot-only page then file page"
    );
    assert_eq!(after.sftp_closes - before.sftp_closes, 1);

    let before = server.snapshot();
    sftp_list(&h, "sftp-dot-pages", 1, 1002, Some("/home/dev/qa-middle"));
    let (_, entries, truncated) = wait_sftp_dir(&h.worker, "sftp-dot-pages", 1, 1002);
    assert_eq!(
        entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
        ["first.txt", "last.txt"]
    );
    assert!(!truncated);
    let after = server.snapshot();
    assert_eq!(after.sftp_readdirs - before.sftp_readdirs, 3);
    assert_eq!(after.sftp_closes - before.sftp_closes, 1);

    let before = server.snapshot();
    sftp_list(&h, "sftp-dot-pages", 1, 1003, Some("/home/dev/qa-empty"));
    let (_, entries, truncated) = wait_sftp_dir(&h.worker, "sftp-dot-pages", 1, 1003);
    assert!(entries.is_empty());
    assert!(
        !truncated,
        "a dot-only page followed by EOF is a genuine empty directory"
    );
    let after = server.snapshot();
    assert_eq!(after.sftp_readdirs - before.sftp_readdirs, 1);
    assert_eq!(after.sftp_closes - before.sftp_closes, 1);

    let before = server.snapshot();
    sftp_list(&h, "sftp-dot-pages", 1, 1004, Some("/home/dev/qa-end"));
    let (_, entries, truncated) = wait_sftp_dir(&h.worker, "sftp-dot-pages", 1, 1004);
    assert_eq!(
        entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
        ["first.txt"]
    );
    assert!(
        !truncated,
        "trailing dot-only page before EOF must still complete successfully"
    );
    let after = server.snapshot();
    assert_eq!(after.sftp_readdirs - before.sftp_readdirs, 2);
    assert_eq!(after.sftp_closes - before.sftp_closes, 1);

    let before = server.snapshot();
    sftp_list(
        &h,
        "sftp-dot-pages",
        1,
        1005,
        Some("/home/dev/qa-multi-dots"),
    );
    let (_, entries, truncated) = wait_sftp_dir(&h.worker, "sftp-dot-pages", 1, 1005);
    assert_eq!(
        entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
        ["after.txt"]
    );
    assert!(!truncated);
    let after = server.snapshot();
    assert_eq!(
        after.sftp_readdirs - before.sftp_readdirs,
        4,
        "several consecutive dot-only pages are not EOF"
    );
    assert_eq!(after.sftp_closes - before.sftp_closes, 1);

    let before = server.snapshot();
    sftp_list(&h, "sftp-dot-pages", 1, 1006, Some("/home/dev/qa-denied"));
    let (kind, reason) = wait_sftp_error(&h.worker, "sftp-dot-pages", 1, 1006);
    assert_eq!(kind, SftpErrorKind::PermissionDenied, "{reason}");
    assert!(reason.contains("权限被拒绝"), "{reason}");
    let after = server.snapshot();
    assert_eq!(
        after.sftp_readdirs - before.sftp_readdirs,
        1,
        "reads continue past dots and surface the later error"
    );
    assert_eq!(
        after.sftp_closes - before.sftp_closes,
        1,
        "handle closed after later pagination error"
    );

    // The healthy SFTP session remains reusable after the pagination error.
    sftp_list(&h, "sftp-dot-pages", 1, 1007, None);
    let (path, home_entries, _) = wait_sftp_dir(&h.worker, "sftp-dot-pages", 1, 1007);
    assert_eq!(path, "/home/dev");
    assert!(home_entries.iter().any(|entry| entry.name == "readme.txt"));
    let snap = server.snapshot();
    assert_eq!(snap.auth_successes, 1);
    assert_eq!(snap.shell_requests, 1);
    assert_eq!(snap.sftp_subsystem_requests, 1);
}

#[test]
fn sftp_limit_lookahead_skips_dot_only_pages_and_marks_truncated_on_later_file() {
    let mut fs = SftpTestFs::default();
    let mut pages = Vec::new();
    for page in 0..32u32 {
        pages.push(SftpScriptPage::Entries(
            (page * 128..(page + 1) * 128)
                .map(|index| SftpFixture::file(&format!("row-{index:04}.log"), 7, 0o644))
                .collect(),
        ));
    }
    pages.push(SftpScriptPage::Entries(dots_only()));
    pages.push(SftpScriptPage::Entries(dots_only()));
    pages.push(SftpScriptPage::Entries(vec![SftpFixture::file(
        "more.txt", 7, 0o644,
    )]));
    fs.scripted_dir("/home/dev/qa-limit", pages);
    let server = TestSshServer::start(ServerConfig {
        sftp_fs: std::sync::Arc::new(fs),
        ..Default::default()
    });
    let h = Harness::new();
    connect_and_open_terminal(&h, &server, "sftp-dot-limit");
    let before = server.snapshot();
    sftp_list(&h, "sftp-dot-limit", 1, 1010, Some("/home/dev/qa-limit"));
    let (_, entries, truncated) = wait_sftp_dir(&h.worker, "sftp-dot-limit", 1, 1010);
    assert_eq!(entries.len(), 4096);
    assert!(
        truncated,
        "a real file after full-cap + dot-only lookahead must mark truncation"
    );
    assert_eq!(
        entries.first().map(|e| e.name.as_str()),
        Some("row-0000.log")
    );
    assert_eq!(
        entries.last().map(|e| e.name.as_str()),
        Some("row-4095.log")
    );
    let after = server.snapshot();
    assert_eq!(
        after.sftp_readdirs - before.sftp_readdirs,
        35,
        "32 full pages + two dot-only lookahead pages + one more-entry page"
    );
    assert_eq!(after.sftp_closes - before.sftp_closes, 1);
    assert_eq!(after.auth_successes, 1);
    assert_eq!(after.sftp_subsystem_requests, 1);
}

#[test]
fn sftp_repeated_dot_only_pages_hit_no_progress_guard_and_release_handle() {
    let mut fs = SftpTestFs::default();
    fs.scripted_dir(
        "/home/dev/qa-stuck",
        (0..100)
            .map(|_| SftpScriptPage::Entries(dots_only()))
            .collect(),
    );
    let server = TestSshServer::start(ServerConfig {
        sftp_fs: std::sync::Arc::new(fs),
        ..Default::default()
    });
    let h = Harness::new();
    connect_and_open_terminal(&h, &server, "sftp-dot-stuck");
    let before = server.snapshot();
    let started = Instant::now();
    sftp_list(&h, "sftp-dot-stuck", 1, 1020, Some("/home/dev/qa-stuck"));
    let (kind, reason) = wait_sftp_error(&h.worker, "sftp-dot-stuck", 1, 1020);
    assert_eq!(kind, SftpErrorKind::Protocol, "{reason}");
    assert!(
        reason.contains("未返回有效目录条目") && reason.contains("无法确认目录完整性"),
        "no-progress guard must return an explicit completeness error: {reason}"
    );
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(5),
        "no-progress guard should not wait for timeout: {elapsed:?}"
    );
    let after = server.snapshot();
    let pages = after.sftp_readdirs - before.sftp_readdirs;
    assert!(
        pages > 2 && pages <= 64,
        "bounded no-progress pages: {pages}"
    );
    assert_eq!(
        after.sftp_closes - before.sftp_closes,
        1,
        "handle closed on no-progress error"
    );
    // The session is still healthy for an explicit later request.
    sftp_list(&h, "sftp-dot-stuck", 1, 1021, None);
    let (path, entries, _) = wait_sftp_dir(&h.worker, "sftp-dot-stuck", 1, 1021);
    assert_eq!(path, "/home/dev");
    assert!(entries.iter().any(|entry| entry.name == "readme.txt"));
    let snap = server.snapshot();
    assert_eq!(snap.auth_successes, 1);
    // The no-progress response is a protocol error: the unhealthy SFTP state
    // is dropped, and this later explicit request opens one fresh subsystem.
    assert_eq!(snap.sftp_subsystem_requests, 2);
}
