//! Optional real OpenSSH loopback smoke test for B04 SFTP (ignored by default).
//! Enable with B04_REAL_PORT, B04_REAL_USER, B04_REAL_PASSWORD and optionally
//! B04_REAL_MAX_SESSIONS=1. It never runs against anything but localhost.
use std::time::{Duration, Instant};
use termpier::model::AuthMethod;
use termpier::ssh::{SftpEntry, SftpEntryKind, SftpErrorKind, SshCommand, SshEvent, SshWorker};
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
            panic!("timed out waiting for real OpenSSH event");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
#[ignore = "requires a local real OpenSSH server (B04_REAL_PORT/USER/PASSWORD)"]
fn real_openssh_sftp_browse() {
    let port: u16 = std::env::var("B04_REAL_PORT")
        .expect("B04_REAL_PORT")
        .parse()
        .unwrap();
    let user = std::env::var("B04_REAL_USER").expect("B04_REAL_USER");
    let password = std::env::var("B04_REAL_PASSWORD").expect("B04_REAL_PASSWORD");
    let max_sessions = std::env::var("B04_REAL_MAX_SESSIONS").unwrap_or_default() == "1";
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("normal").join("termpier.sqlite3");
    let worker = SshWorker::spawn(&db, termpier::store::Profile::Normal);
    let host_id = "b04-real-openssh";
    assert!(worker.send(SshCommand::Connect {
        host_id: host_id.into(),
        generation: 1,
        host: "127.0.0.1".into(),
        port,
        username: user.clone(),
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
    let key_event = wait_event(&worker, 10, |event| {
        matches!(event, SshEvent::HostKeyPrompt { .. })
    });
    if let SshEvent::HostKeyPrompt { prompt_id, .. } = key_event {
        worker.send(SshCommand::HostKeyDecision {
            host_id: host_id.into(),
            generation: 1,
            prompt_id,
            accept: true,
        });
    }
    let opened = wait_event(&worker, 15, |event| {
        matches!(
            event,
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
        "terminal open failed: {opened:?}"
    );
    let list = |request_id: u64, path: Option<&str>| {
        assert!(worker.send(SshCommand::SftpList {
            host_id: host_id.into(),
            generation: 1,
            request_id,
            path: path.map(str::to_string),
        }));
    };
    let wait_dir = |request_id: u64| -> (String, Vec<SftpEntry>, bool) {
        let event = wait_event(
            &worker,
            15,
            |event| matches!(event, SshEvent::SftpDirectory { request_id: r, .. } if *r == request_id),
        );
        match event {
            SshEvent::SftpDirectory {
                path,
                entries,
                truncated,
                ..
            } => (path, entries, truncated),
            _ => unreachable!(),
        }
    };
    let wait_err = |request_id: u64| -> (SftpErrorKind, String) {
        let event = wait_event(
            &worker,
            15,
            |event| matches!(event, SshEvent::SftpError { request_id: r, .. } if *r == request_id),
        );
        match event {
            SshEvent::SftpError { kind, reason, .. } => (kind, reason),
            _ => unreachable!(),
        }
    };
    let send_pwd = || {
        assert!(worker.send(SshCommand::Input {
            host_id: host_id.into(),
            generation: 1,
            terminal_id: "t1".into(),
            request_id: 9000,
            data: b"pwd\r".to_vec(),
        }));
        let mut text = String::new();
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(8) {
            if let Some(SshEvent::Output {
                host_id: id, data, ..
            }) = worker.try_recv()
            {
                if id == host_id {
                    text.push_str(&String::from_utf8_lossy(&data));
                    if text.contains("/home/devb04") && (text.contains("pwd") || text.contains("$"))
                    {
                        break;
                    }
                }
            } else {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        assert!(
            text.contains("/home/devb04"),
            "terminal pwd output: {text:?}"
        );
    };

    if max_sessions {
        list(100, None);
        let (kind, reason) = wait_err(100);
        assert_eq!(kind, SftpErrorKind::OpenRejected, "{reason}");
        assert!(
            reason
                .to_lowercase()
                .contains("administratively prohibited")
                || reason.to_lowercase().contains("connect failed"),
            "{reason}"
        );
        assert!(reason.contains("MaxSessions"), "{reason}");
        assert!(reason.contains("原终端未受影响"), "{reason}");
        std::thread::sleep(Duration::from_millis(250));
        while let Some(event) = worker.try_recv() {
            assert!(
                !matches!(
                    event,
                    SshEvent::SftpDirectory { .. } | SshEvent::SftpError { .. }
                ),
                "unexpected extra SFTP event: {event:?}"
            );
        }
        send_pwd();
        eprintln!("REAL_OPENSSH_MAXSESSIONS_OK: {reason}");
        return;
    }

    list(100, None);
    let (path, entries, truncated) = wait_dir(100);
    assert_eq!(path, "/home/devb04");
    assert!(!truncated);
    let find = |name: &str| {
        entries
            .iter()
            .find(|e| e.name == name)
            .unwrap_or_else(|| panic!("missing {name}: {entries:?}"))
    };
    let src = find("src");
    assert_eq!(src.kind, SftpEntryKind::Directory);
    assert_eq!(src.permissions, "drwxr-xr-x");
    assert_eq!(src.mode & 0o7777, 0o755);
    assert_eq!(src.modified, Some(1_700_000_000));
    let readme = find("readme.txt");
    assert_eq!(readme.kind, SftpEntryKind::File);
    assert_eq!(readme.size, 17);
    assert_eq!(readme.permissions, "-rw-r--r--");
    assert_eq!(readme.modified, Some(1_700_123_456));
    let unicode = find("中文 文件.txt");
    assert_eq!(unicode.kind, SftpEntryKind::File);
    assert_eq!(unicode.size, 13);
    assert_eq!(unicode.permissions, "-rw-------");
    assert_eq!(unicode.modified, Some(1_700_000_000));
    let hidden = find(".hidden");
    assert_eq!(hidden.size, 7);
    assert_eq!(hidden.permissions, "-rw-------");
    let link = find("link-to-src");
    assert_eq!(link.kind, SftpEntryKind::Symlink);
    assert_eq!(link.permissions, "lrwxrwxrwx");
    let private = find("private");
    assert_eq!(private.kind, SftpEntryKind::Directory);
    assert_eq!(private.permissions, "drwx------");
    assert_eq!(private.mode & 0o7777, 0o700);
    let plain = find("plain.txt");
    assert_eq!(plain.size, 16);
    assert_eq!(plain.permissions, "-rw-r--r--");
    let empty = find("empty");
    assert_eq!(empty.kind, SftpEntryKind::Directory);
    // ls -lan comparison: directories first, then files, then symlinks.
    let first_file = entries
        .iter()
        .position(|e| e.kind != SftpEntryKind::Directory)
        .unwrap();
    assert!(entries[..first_file]
        .iter()
        .all(|e| e.kind == SftpEntryKind::Directory));
    eprintln!("REAL_OPENSSH_HOME entries={entries:#?}");

    list(101, Some("/home/devb04/src"));
    let (sub_path, sub_entries, _) = wait_dir(101);
    assert_eq!(sub_path, "/home/devb04/src");
    let main = sub_entries.iter().find(|e| e.name == "main.rs").unwrap();
    assert_eq!(main.size, 1234);
    assert_eq!(main.permissions, "-rw-r--r--");
    assert_eq!(main.modified, Some(1_700_000_000));
    assert!(sub_entries
        .iter()
        .any(|e| e.name == "nested" && e.kind == SftpEntryKind::Directory));
    eprintln!("REAL_OPENSSH_SRC entries={sub_entries:#?}");

    list(102, Some("/home/devb04/empty"));
    let (empty_path, empty_entries, _) = wait_dir(102);
    assert_eq!(empty_path, "/home/devb04/empty");
    assert!(empty_entries.is_empty());

    list(103, Some("/home/devb04/private"));
    let (kind, reason) = wait_err(103);
    assert_eq!(kind, SftpErrorKind::PermissionDenied, "{reason}");
    assert!(
        reason.contains("权限被拒绝") || reason.to_lowercase().contains("permission denied"),
        "{reason}"
    );
    eprintln!("REAL_OPENSSH_DENIED: {reason}");

    list(104, Some("/home/devb04/not-there"));
    let (kind, reason) = wait_err(104);
    assert_eq!(kind, SftpErrorKind::NoSuchFile, "{reason}");
    assert!(
        reason.contains("不存在") || reason.to_lowercase().contains("no such file"),
        "{reason}"
    );

    list(105, Some("/home/devb04/plain.txt"));
    let (kind, reason) = wait_err(105);
    assert_eq!(kind, SftpErrorKind::NotDirectory, "{reason}");
    assert!(reason.contains("不是目录"), "{reason}");

    send_pwd();
    eprintln!("REAL_OPENSSH_SFTP_OK port={port} user={user}");
}
