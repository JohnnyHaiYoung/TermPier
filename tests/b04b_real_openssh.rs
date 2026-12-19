//! Optional real OpenSSH loopback smoke test for B04b transfers.
//! Requires B04_REAL_PORT, B04_REAL_USER, B04_REAL_PASSWORD; set
//! B04_REAL_MAX_SESSIONS=1 to verify cross-transfer MaxSessions rejection.
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};
use termpier::model::AuthMethod;
use termpier::sftp_transfer::{SftpConflictResolution, SftpTransferKind, SftpTransferResult};
use termpier::ssh::{SshCommand, SshEvent, SshWorker};
use zeroize::Zeroizing;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn wait_pred(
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
            panic!("timed out waiting for real OpenSSH B04b event");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_finished(worker: &SshWorker, transfer_id: u64, seconds: u64) -> SftpTransferResult {
    let event = wait_pred(
        worker,
        seconds,
        |event| matches!(event, SshEvent::SftpTransferFinished { transfer_id: id, .. } if *id == transfer_id),
    );
    match event {
        SshEvent::SftpTransferFinished { result, .. } => result,
        _ => unreachable!(),
    }
}

fn summary(result: &SftpTransferResult) -> &termpier::sftp_transfer::SftpTransferSummary {
    match result {
        SftpTransferResult::Completed(s)
        | SftpTransferResult::Failed(s)
        | SftpTransferResult::Cancelled(s) => s,
    }
}

#[test]
#[ignore = "requires a local real OpenSSH server (B04_REAL_PORT/USER/PASSWORD)"]
fn real_openssh_b04b_upload_download_checksum_and_conflict() {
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
    let host_id = "b04b-real-openssh";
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
    let key_event = wait_pred(&worker, 10, |event| {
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
    let opened = wait_pred(&worker, 15, |event| {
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
    let local = tempfile::tempdir().unwrap();
    let source_name = "b04b 上传 报告.txt";
    let source = local.path().join(source_name);
    let payload: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(&source, &payload).unwrap();
    let payload_sha = hex(&Sha256::digest(&payload));

    if max_sessions {
        let home = std::env::var("B04_REAL_HOME").unwrap_or_else(|_| format!("/home/{user}"));
        assert!(worker.send(SshCommand::SftpTransferStart {
            host_id: host_id.into(),
            generation: 1,
            transfer_id: 100,
            kind: SftpTransferKind::Upload {
                local_path: source.display().to_string(),
                remote_dir: home
            },
        }));
        let result = wait_finished(&worker, 100, 15);
        let s = summary(&result).clone();
        assert!(matches!(result, SftpTransferResult::Failed(_)), "{s:?}");
        let joined = s.failures.join(" | ");
        assert!(
            joined.contains("MaxSessions")
                || joined.contains("connect failed")
                || joined.contains("administratively prohibited"),
            "{joined}"
        );
        // Original terminal survives the rejected SFTP init.
        assert!(worker.send(SshCommand::Input {
            host_id: host_id.into(),
            generation: 1,
            terminal_id: "t1".into(),
            request_id: 9,
            data: b"pwd\r".to_vec()
        }));
        let mut out = String::new();
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(8) {
            if let Some(SshEvent::Output { data, .. }) = worker.try_recv() {
                out.push_str(&String::from_utf8_lossy(&data));
                if out.contains("/home/") && out.contains("$ pwd") {
                    break;
                }
            } else {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        assert!(out.contains("/home/"), "terminal output: {out:?}");
        eprintln!("REAL_B04B_MAXSESSIONS_OK: {joined}");
        return;
    }

    // Directory listing establishes the real remote home, reusing the same
    // already authenticated Transport for the later transfers.
    assert!(worker.send(SshCommand::SftpList {
        host_id: host_id.into(),
        generation: 1,
        request_id: 50,
        path: None
    }));
    let home = match wait_pred(&worker, 15, |event| {
        matches!(
            event,
            SshEvent::SftpDirectory { request_id: 50, .. }
                | SshEvent::SftpError { request_id: 50, .. }
        )
    }) {
        SshEvent::SftpDirectory { path, .. } => path,
        other => panic!("real SFTP home list failed: {other:?}"),
    };
    assert!(worker.send(SshCommand::SftpTransferStart {
        host_id: host_id.into(),
        generation: 1,
        transfer_id: 100,
        kind: SftpTransferKind::Upload {
            local_path: source.display().to_string(),
            remote_dir: home.clone()
        },
    }));
    let result = wait_finished(&worker, 100, 20);
    let s = summary(&result).clone();
    assert!(matches!(result, SftpTransferResult::Completed(_)), "{s:?}");
    assert_eq!(s.transferred, 1);
    assert_eq!(s.bytes, payload.len() as u64);
    let remote_path = format!("{home}/{source_name}");

    // Remote listing sees the uploaded size.
    assert!(worker.send(SshCommand::SftpList {
        host_id: host_id.into(),
        generation: 1,
        request_id: 51,
        path: Some(home.clone())
    }));
    let listed = wait_pred(&worker, 15, |event| {
        matches!(
            event,
            SshEvent::SftpDirectory { request_id: 51, .. }
                | SshEvent::SftpError { request_id: 51, .. }
        )
    });
    match listed {
        SshEvent::SftpDirectory { entries, .. } => {
            let entry = entries
                .iter()
                .find(|e| e.name == source_name)
                .expect("uploaded name in real SFTP listing");
            assert_eq!(entry.size, payload.len() as u64);
            assert_eq!(entry.permissions, "-rw-r--r--");
        }
        other => panic!("real listing after upload failed: {other:?}"),
    }
    let download_dir = tempfile::tempdir().unwrap();
    assert!(worker.send(SshCommand::SftpTransferStart {
        host_id: host_id.into(),
        generation: 1,
        transfer_id: 101,
        kind: SftpTransferKind::Download {
            remote_path: remote_path.clone(),
            local_dir: download_dir.path().display().to_string()
        },
    }));
    let result = wait_finished(&worker, 101, 20);
    let s = summary(&result).clone();
    assert!(matches!(result, SftpTransferResult::Completed(_)), "{s:?}");
    let downloaded = std::fs::read(download_dir.path().join(source_name)).unwrap();
    assert_eq!(downloaded.len(), payload.len());
    assert_eq!(
        hex(&Sha256::digest(&downloaded)),
        payload_sha,
        "two sides sha256 must match"
    );
    assert_eq!(downloaded, payload);

    // Explicit overwrite conflict: new local content must only replace the
    // remote target after Overwrite decision; no temp remains.
    let payload2: Vec<u8> = (0..120_000u32).map(|i| (i % 239) as u8).collect();
    std::fs::write(&source, &payload2).unwrap();
    assert!(worker.send(SshCommand::SftpTransferStart {
        host_id: host_id.into(),
        generation: 1,
        transfer_id: 102,
        kind: SftpTransferKind::Upload {
            local_path: source.display().to_string(),
            remote_dir: home.clone()
        },
    }));
    let conflict = wait_pred(&worker, 15, |event| {
        matches!(
            event,
            SshEvent::SftpTransferConflict {
                transfer_id: 102,
                ..
            } | SshEvent::SftpTransferFinished {
                transfer_id: 102,
                ..
            }
        )
    });
    match conflict {
        SshEvent::SftpTransferConflict { target_path, .. } => {
            assert_eq!(target_path, remote_path);
            assert!(worker.send(SshCommand::SftpConflictDecision {
                transfer_id: 102,
                resolution: SftpConflictResolution::Overwrite
            }));
        }
        other => panic!("second upload should prompt a conflict, got {other:?}"),
    }
    let result = wait_finished(&worker, 102, 20);
    let s = summary(&result).clone();
    assert!(matches!(result, SftpTransferResult::Completed(_)), "{s:?}");
    let download2 = tempfile::tempdir().unwrap();
    assert!(worker.send(SshCommand::SftpTransferStart {
        host_id: host_id.into(),
        generation: 1,
        transfer_id: 103,
        kind: SftpTransferKind::Download {
            remote_path: remote_path.clone(),
            local_dir: download2.path().display().to_string()
        },
    }));
    let result = wait_finished(&worker, 103, 20);
    assert!(
        matches!(result, SftpTransferResult::Completed(_)),
        "{:?}",
        summary(&result)
    );
    assert_eq!(
        std::fs::read(download2.path().join(source_name)).unwrap(),
        payload2
    );

    // Terminal remains usable after transfers.
    assert!(worker.send(SshCommand::Input {
        host_id: host_id.into(),
        generation: 1,
        terminal_id: "t1".into(),
        request_id: 90,
        data: b"pwd\r".to_vec()
    }));
    let mut out = String::new();
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(8) {
        if let Some(SshEvent::Output { data, .. }) = worker.try_recv() {
            out.push_str(&String::from_utf8_lossy(&data));
            if out.contains(&home) && out.contains("$ pwd") {
                break;
            }
        } else {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    assert!(
        out.contains(&home),
        "terminal output after transfers: {out:?}"
    );
    eprintln!(
        "REAL_B04B_UPLOAD_DOWNLOAD_OK name={source_name} bytes={} sha256={} remote_home={home}",
        payload.len(),
        payload_sha
    );
}
