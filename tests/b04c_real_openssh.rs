//! Optional real OpenSSH loopback smoke test for B04c file ops/text save.
use std::time::{Duration, Instant};
use termpier::model::AuthMethod;
use termpier::sftp_ops::{SftpFsAction, SftpFsOutcome, SftpSaveConflictKind, SftpTextSaveRequest};
use termpier::ssh::{SshCommand, SshEvent, SshWorker};
use zeroize::Zeroizing;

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
            panic!("timed out waiting for real OpenSSH B04c event");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
fn op(worker: &SshWorker, host: &str, id: u64, action: SftpFsAction) -> SftpFsOutcome {
    assert!(worker.send(SshCommand::SftpFsOp {
        host_id: host.into(),
        generation: 1,
        request_id: id,
        action,
    }));
    let event = wait_pred(
        worker,
        15,
        |e| matches!(e, SshEvent::SftpFsOpFinished { request_id, .. } if *request_id == id),
    );
    match event {
        SshEvent::SftpFsOpFinished { outcome, .. } => outcome,
        _ => unreachable!(),
    }
}
fn open_doc(
    worker: &SshWorker,
    host: &str,
    id: u64,
    path: &str,
) -> termpier::sftp_ops::RemoteTextDocument {
    match op(
        worker,
        host,
        id,
        SftpFsAction::OpenText { path: path.into() },
    ) {
        SftpFsOutcome::TextLoaded { document } => document,
        other => panic!("open text failed: {other:?}"),
    }
}
fn save_req(
    source: &str,
    target: &str,
    content: &str,
    baseline: &termpier::sftp_ops::RemoteTextSnapshot,
) -> SftpFsAction {
    SftpFsAction::SaveText {
        request: SftpTextSaveRequest {
            source_path: source.into(),
            target_path: target.into(),
            content: content.into(),
            baseline: baseline.clone(),
            overwrite_target: false,
            expected_target: None,
        },
    }
}
fn delete(
    worker: &SshWorker,
    host: &str,
    task_id: u64,
    path: &str,
    recursive: bool,
) -> termpier::sftp_ops::SftpDeleteSummary {
    assert!(worker.send(SshCommand::SftpDeleteStart {
        host_id: host.into(),
        generation: 1,
        task_id,
        paths: vec![path.into()],
        recursive,
        expected: None,
    }));
    let event = wait_pred(
        worker,
        20,
        |e| matches!(e, SshEvent::SftpDeleteFinished { task_id: id, .. } if *id == task_id),
    );
    match event {
        SshEvent::SftpDeleteFinished { result, .. } => result,
        _ => unreachable!(),
    }
}

#[test]
#[ignore = "requires a local real OpenSSH server (B04_REAL_PORT/USER/PASSWORD)"]
fn real_openssh_b04c_mkdir_chmod_rename_text_atomic_delete() {
    let port: u16 = std::env::var("B04_REAL_PORT")
        .expect("B04_REAL_PORT")
        .parse()
        .unwrap();
    let user = std::env::var("B04_REAL_USER").expect("B04_REAL_USER");
    let password = std::env::var("B04_REAL_PASSWORD").expect("B04_REAL_PASSWORD");
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("normal").join("termpier.sqlite3");
    let worker = SshWorker::spawn(&db, termpier::store::Profile::Normal);
    let host = "b04c-real-openssh";
    assert!(worker.send(SshCommand::Connect {
        host_id: host.into(),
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
    let key = wait_pred(&worker, 10, |e| matches!(e, SshEvent::HostKeyPrompt { .. }));
    if let SshEvent::HostKeyPrompt { prompt_id, .. } = key {
        worker.send(SshCommand::HostKeyDecision {
            host_id: host.into(),
            generation: 1,
            prompt_id,
            accept: true,
        });
    }
    let opened = wait_pred(&worker, 15, |e| {
        matches!(
            e,
            SshEvent::TerminalOpened { .. } | SshEvent::TerminalOpenFailed { .. }
        )
    });
    assert!(
        matches!(opened, SshEvent::TerminalOpened { .. }),
        "{opened:?}"
    );
    assert!(worker.send(SshCommand::SftpList {
        host_id: host.into(),
        generation: 1,
        request_id: 50,
        path: None
    }));
    let home = match wait_pred(&worker, 15, |e| {
        matches!(
            e,
            SshEvent::SftpDirectory { request_id: 50, .. }
                | SshEvent::SftpError { request_id: 50, .. }
        )
    }) {
        SshEvent::SftpDirectory { path, .. } => path,
        other => panic!("home listing failed: {other:?}"),
    };
    let folder = format!("{home}/b04c 验收目录");
    let file = format!("{folder}/文本 文件.txt");
    let renamed = format!("{folder}/改名 后.txt");
    match op(
        &worker,
        host,
        60,
        SftpFsAction::Mkdir {
            path: folder.clone(),
        },
    ) {
        SftpFsOutcome::Mkdir { .. } => {}
        other => panic!("mkdir failed: {other:?}"),
    }
    match op(
        &worker,
        host,
        61,
        SftpFsAction::CreateFile { path: file.clone() },
    ) {
        SftpFsOutcome::CreatedFile { .. } => {}
        other => panic!("create failed: {other:?}"),
    }
    let doc0 = open_doc(&worker, host, 62, &file);
    assert_eq!(doc0.content, "");
    let v1 = "初版\n中文 内容\n";
    match op(
        &worker,
        host,
        63,
        save_req(&file, &file, v1, &doc0.snapshot),
    ) {
        SftpFsOutcome::TextSaved {
            replaced,
            created,
            document,
            ..
        } => {
            assert!(replaced && !created, "expected atomic replace");
            assert_eq!(document.content, v1);
        }
        other => panic!("first save failed: {other:?}"),
    }
    let doc1 = open_doc(&worker, host, 64, &file);
    assert_eq!(doc1.content, v1);
    assert_eq!(doc1.snapshot.permissions.map(|p| p & 0o7777), Some(0o644));

    // Save with fresh baseline succeeds; saving again with the old baseline
    // reports SourceChanged and leaves the newer remote content untouched.
    let v2 = "第二版\n原子保存\n";
    match op(
        &worker,
        host,
        65,
        save_req(&file, &file, v2, &doc1.snapshot),
    ) {
        SftpFsOutcome::TextSaved { document, .. } => assert_eq!(document.content, v2),
        other => panic!("second save failed: {other:?}"),
    }
    match op(
        &worker,
        host,
        66,
        save_req(&file, &file, "STALE", &doc1.snapshot),
    ) {
        SftpFsOutcome::SaveConflict {
            kind: SftpSaveConflictKind::SourceChanged,
            ..
        } => {}
        other => panic!("expected SourceChanged, got {other:?}"),
    }
    assert_eq!(open_doc(&worker, host, 67, &file).content, v2);

    match op(
        &worker,
        host,
        68,
        SftpFsAction::SetPermissions {
            path: file.clone(),
            mode: 0o600,
        },
    ) {
        SftpFsOutcome::Permissions { mode: 0o600, .. } => {}
        other => panic!("chmod failed: {other:?}"),
    }
    let doc2 = open_doc(&worker, host, 69, &file);
    assert_eq!(doc2.snapshot.permissions.map(|p| p & 0o7777), Some(0o600));
    match op(
        &worker,
        host,
        70,
        SftpFsAction::Rename {
            from: file.clone(),
            to: renamed.clone(),
        },
    ) {
        SftpFsOutcome::Renamed { .. } => {}
        other => panic!("rename failed: {other:?}"),
    }
    assert_eq!(open_doc(&worker, host, 71, &renamed).content, v2);
    match op(
        &worker,
        host,
        72,
        SftpFsAction::OpenText { path: file.clone() },
    ) {
        SftpFsOutcome::Error { .. } => {}
        other => panic!("old path should be gone: {other:?}"),
    }

    let summary = delete(&worker, host, 80, &renamed, false);
    assert!(
        !summary.cancelled && summary.failures.is_empty(),
        "{summary:?}"
    );
    assert_eq!(summary.deleted, vec![renamed.clone()]);
    let summary = delete(&worker, host, 81, &folder, true);
    assert!(
        !summary.cancelled && summary.failures.is_empty(),
        "{summary:?}"
    );
    match op(
        &worker,
        host,
        73,
        SftpFsAction::OpenText {
            path: renamed.clone(),
        },
    ) {
        SftpFsOutcome::Error { .. } => {}
        other => panic!("deleted file should be gone: {other:?}"),
    }

    assert!(worker.send(SshCommand::Input {
        host_id: host.into(),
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
        "terminal output after B04c ops: {out:?}"
    );
    eprintln!("REAL_B04C_OK virtual_dir_created_deleted=true text_atomic_save=true permission_0644_to_0600=true rename_delete=true terminal_alive=true");
}
