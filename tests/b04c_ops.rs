mod b02_support;

use b02_support::{ServerConfig, TestSshServer, WriteSftpFs};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use termpier::model::AuthMethod;
use termpier::sftp_ops::{
    SftpDeleteSummary, SftpFsAction, SftpFsOutcome, SftpPathExpectation, SftpSaveConflictKind,
    SftpTextSaveRequest, MAX_EDIT_BYTES,
};
use termpier::ssh::{SshCommand, SshEvent, SshWorker};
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
            panic!("timed out waiting for B04c event");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}
fn connect(h: &Harness, host_id: &str, port: u16) {
    assert!(h.worker.send(SshCommand::Connect {
        host_id: host_id.into(),
        generation: 1,
        host: "127.0.0.1".into(),
        port,
        username: "dev".into(),
        password: Zeroizing::new("test-secret".to_string()),
        auth_method: AuthMethod::Password,
        identity_file: None,
        save_credential_ref: None,
        keepalive_secs: 0,
        initial_terminal_id: "t1".into(),
        request_id: 1,
        cols: 80,
        rows: 24,
    }));
    let ev = wait_pred(&h.worker, 5, |e| {
        matches!(e, SshEvent::HostKeyPrompt { .. })
    });
    if let SshEvent::HostKeyPrompt { prompt_id, .. } = ev {
        h.worker.send(SshCommand::HostKeyDecision {
            host_id: host_id.into(),
            generation: 1,
            prompt_id,
            accept: true,
        });
    }
    wait_pred(
        &h.worker,
        10,
        |event| matches!(event, SshEvent::TerminalOpened { host_id: id, terminal_id, .. } if id == host_id && terminal_id == "t1"),
    );
}
fn server_with_fs(fs: Arc<Mutex<WriteSftpFs>>) -> TestSshServer {
    TestSshServer::start(ServerConfig {
        write_fs: Some(fs),
        ..Default::default()
    })
}
fn op(h: &Harness, host_id: &str, request_id: u64, action: SftpFsAction) -> SftpFsOutcome {
    assert!(h.worker.send(SshCommand::SftpFsOp {
        host_id: host_id.into(),
        generation: 1,
        request_id,
        action,
    }));
    let event = wait_pred(
        &h.worker,
        10,
        |event| matches!(event, SshEvent::SftpFsOpFinished { request_id: id, .. } if *id == request_id),
    );
    match event {
        SshEvent::SftpFsOpFinished { outcome, .. } => outcome,
        _ => unreachable!(),
    }
}
fn start_delete(h: &Harness, host_id: &str, task_id: u64, paths: Vec<&str>, recursive: bool) {
    assert!(h.worker.send(SshCommand::SftpDeleteStart {
        host_id: host_id.into(),
        generation: 1,
        task_id,
        paths: paths.into_iter().map(str::to_string).collect(),
        recursive,
        expected: None,
    }));
}
fn wait_delete(h: &Harness, task_id: u64) -> SftpDeleteSummary {
    let event = wait_pred(
        &h.worker,
        15,
        |event| matches!(event, SshEvent::SftpDeleteFinished { task_id: id, .. } if *id == task_id),
    );
    match event {
        SshEvent::SftpDeleteFinished { result, .. } => result,
        _ => unreachable!(),
    }
}
fn sha_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn mkdir_create_rename_and_chmod_validate_and_never_overwrite() {
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    fs.lock()
        .unwrap()
        .add_file("/home/dev/existing.txt", b"KEEP", 0o644);
    let server = server_with_fs(fs.clone());
    let h = Harness::new();
    connect(&h, "b04c-ops", server.port);

    let outcome = op(
        &h,
        "b04c-ops",
        10,
        SftpFsAction::Mkdir {
            path: "/home/dev/中文 新目录".into(),
        },
    );
    assert!(
        matches!(outcome, SftpFsOutcome::Mkdir { .. }),
        "{outcome:?}"
    );
    assert!(fs.lock().unwrap().exists("/home/dev/中文 新目录"));
    // Existing target is never overwritten by mkdir.
    let outcome = op(
        &h,
        "b04c-ops",
        11,
        SftpFsAction::Mkdir {
            path: "/home/dev/existing.txt".into(),
        },
    );
    assert!(
        matches!(outcome, SftpFsOutcome::Error { .. }),
        "{outcome:?}"
    );

    let outcome = op(
        &h,
        "b04c-ops",
        12,
        SftpFsAction::CreateFile {
            path: "/home/dev/新建 文件.txt".into(),
        },
    );
    assert!(
        matches!(outcome, SftpFsOutcome::CreatedFile { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        fs.lock()
            .unwrap()
            .file_data("/home/dev/新建 文件.txt")
            .unwrap(),
        b""
    );
    let outcome = op(
        &h,
        "b04c-ops",
        13,
        SftpFsAction::CreateFile {
            path: "/home/dev/existing.txt".into(),
        },
    );
    assert!(
        matches!(outcome, SftpFsOutcome::Error { .. }),
        "existing file must not be truncated: {outcome:?}"
    );
    assert_eq!(
        fs.lock()
            .unwrap()
            .file_data("/home/dev/existing.txt")
            .unwrap(),
        b"KEEP"
    );

    // Rename file to a new path in another directory.
    fs.lock().unwrap().add_dir("/home/dev/dst");
    let outcome = op(
        &h,
        "b04c-ops",
        14,
        SftpFsAction::Rename {
            from: "/home/dev/新建 文件.txt".into(),
            to: "/home/dev/dst/改名 文件.txt".into(),
        },
    );
    assert!(
        matches!(outcome, SftpFsOutcome::Renamed { .. }),
        "{outcome:?}"
    );
    assert!(!fs.lock().unwrap().exists("/home/dev/新建 文件.txt"));
    assert!(fs.lock().unwrap().exists("/home/dev/dst/改名 文件.txt"));

    // Rename over an existing target fails and preserves both files.
    fs.lock()
        .unwrap()
        .add_file("/home/dev/dst/改名 文件.txt", b"MOVED", 0o644);
    fs.lock()
        .unwrap()
        .add_file("/home/dev/other.txt", b"OTHER", 0o644);
    let outcome = op(
        &h,
        "b04c-ops",
        15,
        SftpFsAction::Rename {
            from: "/home/dev/other.txt".into(),
            to: "/home/dev/dst/改名 文件.txt".into(),
        },
    );
    assert!(
        matches!(outcome, SftpFsOutcome::Error { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        fs.lock().unwrap().file_data("/home/dev/other.txt").unwrap(),
        b"OTHER"
    );
    assert_eq!(
        fs.lock()
            .unwrap()
            .file_data("/home/dev/dst/改名 文件.txt")
            .unwrap(),
        b"MOVED"
    );

    // Moving a directory inside itself is rejected (no recursive-to-self).
    let outcome = op(
        &h,
        "b04c-ops",
        16,
        SftpFsAction::Mkdir {
            path: "/home/dev/tree".into(),
        },
    );
    assert!(matches!(outcome, SftpFsOutcome::Mkdir { .. }));
    let outcome = op(
        &h,
        "b04c-ops",
        17,
        SftpFsAction::Rename {
            from: "/home/dev/tree".into(),
            to: "/home/dev/tree/sub/tree".into(),
        },
    );
    assert!(
        matches!(outcome, SftpFsOutcome::Error { .. }),
        "{outcome:?}"
    );
    assert!(fs.lock().unwrap().exists("/home/dev/tree"));

    // chmod: valid mode applied and verified; invalid mode/root/symlink rejected.
    let outcome = op(
        &h,
        "b04c-ops",
        18,
        SftpFsAction::SetPermissions {
            path: "/home/dev/existing.txt".into(),
            mode: 0o600,
        },
    );
    assert!(
        matches!(outcome, SftpFsOutcome::Permissions { mode: 0o600, .. }),
        "{outcome:?}"
    );
    assert_eq!(
        fs.lock().unwrap().mode("/home/dev/existing.txt"),
        Some(0o600)
    );
    let outcome = op(
        &h,
        "b04c-ops",
        19,
        SftpFsAction::SetPermissions {
            path: "/home/dev/existing.txt".into(),
            mode: 0o77777,
        },
    );
    assert!(
        matches!(outcome, SftpFsOutcome::Error { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        fs.lock().unwrap().mode("/home/dev/existing.txt"),
        Some(0o600)
    );
    fs.lock()
        .unwrap()
        .add_symlink("/home/dev/link", "/home/dev/existing.txt");
    let outcome = op(
        &h,
        "b04c-ops",
        20,
        SftpFsAction::SetPermissions {
            path: "/home/dev/link".into(),
            mode: 0o777,
        },
    );
    assert!(
        matches!(outcome, SftpFsOutcome::Error { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        fs.lock().unwrap().mode("/home/dev/existing.txt"),
        Some(0o600)
    );
    assert_eq!(server.snapshot().auth_successes, 1);
    assert_eq!(server.snapshot().sftp_subsystem_requests, 1);
}

#[test]
fn recursive_delete_unlinks_symlinks_without_following_and_supports_cancel() {
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    {
        let mut g = fs.lock().unwrap();
        g.add_file("/home/dev/outside.txt", b"OUTSIDE", 0o644);
        g.add_dir("/home/dev/tree/sub");
        g.add_file("/home/dev/tree/a.txt", b"A", 0o644);
        g.add_file("/home/dev/tree/sub/b 中文.txt", b"B", 0o644);
        g.add_symlink("/home/dev/tree/link-out", "../outside.txt");
        g.add_file("/home/dev/big/00.txt", b"0", 0o644);
    }
    let server = server_with_fs(fs.clone());
    let h = Harness::new();
    connect(&h, "b04c-del", server.port);

    start_delete(&h, "b04c-del", 100, vec!["/home/dev/tree"], true);
    let first_progress = wait_pred(&h.worker, 10, |e| {
        matches!(e, SshEvent::SftpDeleteProgress { task_id: 100, .. })
    });
    assert!(matches!(first_progress, SshEvent::SftpDeleteProgress { total, .. } if total > 0));
    let summary = wait_delete(&h, 100);
    assert!(!summary.cancelled, "{summary:?}");
    assert!(summary.failures.is_empty(), "{summary:?}");
    assert!(!fs.lock().unwrap().exists("/home/dev/tree"));
    assert!(!fs.lock().unwrap().exists("/home/dev/tree/link-out"));
    assert_eq!(
        fs.lock()
            .unwrap()
            .file_data("/home/dev/outside.txt")
            .unwrap(),
        b"OUTSIDE",
        "symlink target must not be touched"
    );

    // Non-recursive directory delete on a nonempty dir reports failure and
    // leaves contents in place; recursive=false never traverses.
    fs.lock().unwrap().add_dir("/home/dev/nonempty");
    fs.lock()
        .unwrap()
        .add_file("/home/dev/nonempty/x.txt", b"X", 0o644);
    start_delete(&h, "b04c-del", 101, vec!["/home/dev/nonempty"], false);
    let summary = wait_delete(&h, 101);
    assert!(
        summary
            .failures
            .iter()
            .any(|f| f.contains("/home/dev/nonempty")),
        "{summary:?}"
    );
    assert_eq!(
        fs.lock()
            .unwrap()
            .file_data("/home/dev/nonempty/x.txt")
            .unwrap(),
        b"X"
    );

    // Root deletion is rejected without any change.
    start_delete(&h, "b04c-del", 102, vec!["/"], true);
    let summary = wait_delete(&h, 102);
    assert!(summary.deleted.is_empty());
    assert!(!summary.failures.is_empty());
    assert!(fs.lock().unwrap().exists("/"));

    // Cancellable recursive delete with per-entry delay: partial success and
    // clear cancelled summary. Remaining entries stay untouched.
    {
        let mut g = fs.lock().unwrap();
        for i in 0..40u32 {
            g.add_file(&format!("/home/dev/big/{i:02}.txt"), b"payload", 0o644);
        }
        g.delete_delay_ms(25);
    }
    start_delete(&h, "b04c-del", 103, vec!["/home/dev/big"], true);
    let progress = wait_pred(
        &h.worker,
        10,
        |e| matches!(e, SshEvent::SftpDeleteProgress { task_id: id, done, total, .. } if *id == 103 && *done > 0 && *done < *total),
    );
    assert!(matches!(progress, SshEvent::SftpDeleteProgress { .. }));
    assert!(h.worker.send(SshCommand::SftpDeleteCancel {
        host_id: "b04c-del".into(),
        generation: 1,
        task_id: 103
    }));
    let summary = wait_delete(&h, 103);
    assert!(summary.cancelled, "{summary:?}");
    assert!(!summary.deleted.is_empty());
    assert!(
        summary.deleted.len() < 41,
        "cancel should leave remaining entries"
    );
    assert!(summary.message.contains("已取消"), "{}", summary.message);
    // At least one original file or directory remains on the server.
    let remaining = fs
        .lock()
        .unwrap()
        .paths()
        .into_iter()
        .filter(|p| p.starts_with("/home/dev/big"))
        .count();
    assert!(
        remaining > 0,
        "cancel must not finish deleting the whole tree"
    );
    assert_eq!(server.snapshot().auth_successes, 1);
    assert_eq!(server.snapshot().sftp_subsystem_requests, 1);
}

#[test]
fn text_editor_save_conflicts_atomic_replace_save_as_and_permissions() {
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    let initial = "第一行\nhello 世界\n";
    fs.lock()
        .unwrap()
        .add_file("/home/dev/note 中文.txt", initial.as_bytes(), 0o600);
    fs.lock()
        .unwrap()
        .add_file("/home/dev/existing.txt", b"EXISTING", 0o640);
    fs.lock()
        .unwrap()
        .add_file("/home/dev/target-conflict.txt", b"TARGET-A", 0o604);
    let server = server_with_fs(fs.clone());
    let h = Harness::new();
    connect(&h, "b04c-edit", server.port);
    let note = "/home/dev/note 中文.txt";

    let outcome = op(
        &h,
        "b04c-edit",
        20,
        SftpFsAction::OpenText { path: note.into() },
    );
    let doc = match outcome {
        SftpFsOutcome::TextLoaded { document } => document,
        other => panic!("open text expected TextLoaded: {other:?}"),
    };
    assert_eq!(doc.content, initial);
    assert_eq!(doc.snapshot.size, initial.len() as u64);
    assert_eq!(doc.snapshot.sha256, sha_hex(initial.as_bytes()));
    assert_eq!(doc.snapshot.permissions.map(|p| p & 0o7777), Some(0o600));
    assert!(doc.snapshot.modified.is_some());

    // Save in place: replaced=true, content and permissions preserved, no temp
    // leftovers; the returned snapshot can be used for the next save.
    let draft1 = "第二版\n原子替换 ok\n".to_string();
    let outcome = op(
        &h,
        "b04c-edit",
        21,
        SftpFsAction::SaveText {
            request: SftpTextSaveRequest {
                source_path: note.into(),
                target_path: note.into(),
                content: draft1.clone(),
                baseline: doc.snapshot.clone(),
                overwrite_target: false,
                expected_target: None,
            },
        },
    );
    let saved_doc = match outcome {
        SftpFsOutcome::TextSaved {
            document,
            created,
            replaced,
            ..
        } => {
            assert!(replaced && !created);
            assert_eq!(document.content, draft1);
            document
        }
        other => panic!("save expected TextSaved: {other:?}"),
    };
    assert_eq!(
        fs.lock().unwrap().file_data(note).unwrap(),
        draft1.as_bytes()
    );
    assert_eq!(fs.lock().unwrap().mode(note), Some(0o600));
    let paths = fs.lock().unwrap().paths();
    assert!(
        !paths.iter().any(|p| p.contains(".termpier-edit-")),
        "{paths:?}"
    );

    // Another writer changes the source: saving the stale baseline conflicts,
    // does not overwrite, and leaves no temp.
    fs.lock()
        .unwrap()
        .add_file(note, b"REMOTE-OTHER-WRITER", 0o600);
    let outcome = op(
        &h,
        "b04c-edit",
        22,
        SftpFsAction::SaveText {
            request: SftpTextSaveRequest {
                source_path: note.into(),
                target_path: note.into(),
                content: "STALE-DRAFT".into(),
                baseline: saved_doc.snapshot.clone(),
                overwrite_target: false,
                expected_target: None,
            },
        },
    );
    match outcome {
        SftpFsOutcome::SaveConflict {
            target_path,
            kind: SftpSaveConflictKind::SourceChanged,
            current: Some(current),
            ..
        } => {
            assert_eq!(target_path, note);
            assert_eq!(current.sha256, sha_hex(b"REMOTE-OTHER-WRITER"));
        }
        other => panic!("expected SourceChanged conflict: {other:?}"),
    }
    assert_eq!(
        fs.lock().unwrap().file_data(note).unwrap(),
        b"REMOTE-OTHER-WRITER"
    );
    assert!(!fs
        .lock()
        .unwrap()
        .paths()
        .iter()
        .any(|p| p.contains(".termpier-edit-")));

    // Link swap: target path is now a symlink; never follow or overwrite it.
    fs.lock()
        .unwrap()
        .add_file("/home/dev/real-target.txt", b"REAL-TARGET", 0o644);
    fs.lock()
        .unwrap()
        .add_symlink(note, "/home/dev/real-target.txt");
    let outcome = op(
        &h,
        "b04c-edit",
        23,
        SftpFsAction::SaveText {
            request: SftpTextSaveRequest {
                source_path: note.into(),
                target_path: note.into(),
                content: "DRAFT".into(),
                baseline: saved_doc.snapshot.clone(),
                overwrite_target: false,
                expected_target: None,
            },
        },
    );
    assert!(
        matches!(
            outcome,
            SftpFsOutcome::SaveConflict {
                kind: SftpSaveConflictKind::SourceSymlink,
                ..
            }
        ),
        "{outcome:?}"
    );
    assert_eq!(
        fs.lock()
            .unwrap()
            .file_data("/home/dev/real-target.txt")
            .unwrap(),
        b"REAL-TARGET"
    );
    assert!(fs.lock().unwrap().exists(note));

    // A server which did not advertise posix-rename at SFTP INIT is tested
    // on a fresh connection (capability is negotiated once per SFTP session).
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    {
        let mut g = fs.lock().unwrap();
        g.add_file(note, b"BASE-NOT-POSIX", 0o644);
        g.add_file("/home/dev/existing.txt", b"EXISTING", 0o640);
        g.add_file("/home/dev/target-conflict.txt", b"TARGET-A", 0o604);
        g.advertise_posix_rename(false);
    }
    let server = server_with_fs(fs.clone());
    let h2 = Harness::new();
    connect(&h2, "b04c-noposix", server.port);
    let host = "b04c-noposix";
    let doc_base = match op(&h2, host, 24, SftpFsAction::OpenText { path: note.into() }) {
        SftpFsOutcome::TextLoaded { document } => document,
        other => panic!("open expected TextLoaded: {other:?}"),
    };
    let outcome = op(
        &h2,
        host,
        25,
        SftpFsAction::SaveText {
            request: SftpTextSaveRequest {
                source_path: note.into(),
                target_path: note.into(),
                content: "NO-ATOMIC".into(),
                baseline: doc_base.snapshot.clone(),
                overwrite_target: false,
                expected_target: None,
            },
        },
    );
    assert!(
        matches!(
            outcome,
            SftpFsOutcome::SaveConflict {
                kind: SftpSaveConflictKind::AtomicUnsupported,
                ..
            }
        ),
        "{outcome:?}"
    );
    assert_eq!(
        fs.lock().unwrap().file_data(note).unwrap(),
        b"BASE-NOT-POSIX"
    );
    assert_eq!(fs.lock().unwrap().mode(note), Some(0o644));
    assert!(!fs
        .lock()
        .unwrap()
        .paths()
        .iter()
        .any(|p| p.contains(".termpier-edit-")));

    // Save As to a fresh path works even without posix-rename; preserves
    // baseline permissions (0644 here) and leaves the source untouched.
    let outcome = op(
        &h2,
        host,
        26,
        SftpFsAction::SaveText {
            request: SftpTextSaveRequest {
                source_path: note.into(),
                target_path: "/home/dev/另存 新文件.txt".into(),
                content: "SAVE-AS-NEW".into(),
                baseline: doc_base.snapshot.clone(),
                overwrite_target: false,
                expected_target: None,
            },
        },
    );
    match outcome {
        SftpFsOutcome::TextSaved {
            created,
            replaced,
            document,
            ..
        } => {
            assert!(created && !replaced);
            assert_eq!(document.path, "/home/dev/另存 新文件.txt");
            assert_eq!(document.content, "SAVE-AS-NEW");
        }
        other => panic!("save-as new expected TextSaved: {other:?}"),
    }
    assert_eq!(
        fs.lock()
            .unwrap()
            .file_data("/home/dev/另存 新文件.txt")
            .unwrap(),
        b"SAVE-AS-NEW"
    );
    assert_eq!(
        fs.lock().unwrap().mode("/home/dev/另存 新文件.txt"),
        Some(0o644)
    );
    assert_eq!(
        fs.lock().unwrap().file_data(note).unwrap(),
        b"BASE-NOT-POSIX"
    );

    // Existing Save As target requires explicit overwrite + matching expected snapshot.
    // Without posix-rename, overwriting an existing target must refuse and
    // leave it unchanged (a fresh name remains usable).
    let outcome = op(
        &h2,
        host,
        27,
        SftpFsAction::SaveText {
            request: SftpTextSaveRequest {
                source_path: note.into(),
                target_path: "/home/dev/existing.txt".into(),
                content: "REPLACE-TARGET".into(),
                baseline: doc_base.snapshot.clone(),
                overwrite_target: false,
                expected_target: None,
            },
        },
    );
    let expected = match outcome {
        SftpFsOutcome::SaveConflict {
            kind: SftpSaveConflictKind::TargetExists,
            current: Some(snapshot),
            ..
        } => snapshot,
        other => panic!("expected TargetExists conflict: {other:?}"),
    };
    assert_eq!(
        fs.lock()
            .unwrap()
            .file_data("/home/dev/existing.txt")
            .unwrap(),
        b"EXISTING"
    );
    let outcome = op(
        &h2,
        host,
        28,
        SftpFsAction::SaveText {
            request: SftpTextSaveRequest {
                source_path: note.into(),
                target_path: "/home/dev/existing.txt".into(),
                content: "REPLACE-TARGET".into(),
                baseline: doc_base.snapshot.clone(),
                overwrite_target: true,
                expected_target: Some(expected.clone()),
            },
        },
    );
    assert!(
        matches!(
            outcome,
            SftpFsOutcome::SaveConflict {
                kind: SftpSaveConflictKind::AtomicUnsupported,
                ..
            }
        ),
        "{outcome:?}"
    );
    assert_eq!(
        fs.lock()
            .unwrap()
            .file_data("/home/dev/existing.txt")
            .unwrap(),
        b"EXISTING"
    );
    assert_eq!(
        fs.lock().unwrap().mode("/home/dev/existing.txt"),
        Some(0o640)
    );
    assert_eq!(
        fs.lock().unwrap().file_data(note).unwrap(),
        b"BASE-NOT-POSIX",
        "Save As must not modify source"
    );

    // Overwrite confirmation is stale if target changes before save.
    let stale = match op(
        &h2,
        host,
        29,
        SftpFsAction::SaveText {
            request: SftpTextSaveRequest {
                source_path: note.into(),
                target_path: "/home/dev/target-conflict.txt".into(),
                content: "NEW".into(),
                baseline: doc_base.snapshot.clone(),
                overwrite_target: false,
                expected_target: None,
            },
        },
    ) {
        SftpFsOutcome::SaveConflict {
            kind: SftpSaveConflictKind::TargetExists,
            current: Some(s),
            ..
        } => s,
        other => panic!("expected TargetExists: {other:?}"),
    };
    fs.lock()
        .unwrap()
        .add_file("/home/dev/target-conflict.txt", b"TARGET-B", 0o604);
    let outcome = op(
        &h2,
        host,
        30,
        SftpFsAction::SaveText {
            request: SftpTextSaveRequest {
                source_path: note.into(),
                target_path: "/home/dev/target-conflict.txt".into(),
                content: "NEW".into(),
                baseline: doc_base.snapshot.clone(),
                overwrite_target: true,
                expected_target: Some(stale),
            },
        },
    );
    assert!(
        matches!(
            outcome,
            SftpFsOutcome::SaveConflict {
                kind: SftpSaveConflictKind::TargetChanged,
                ..
            }
        ),
        "{outcome:?}"
    );
    assert_eq!(
        fs.lock()
            .unwrap()
            .file_data("/home/dev/target-conflict.txt")
            .unwrap(),
        b"TARGET-B"
    );

    // Source deleted after open => conflict SourceMissing, no file created.
    fs.lock().unwrap().remove_node(note);
    let outcome = op(
        &h2,
        host,
        31,
        SftpFsAction::SaveText {
            request: SftpTextSaveRequest {
                source_path: note.into(),
                target_path: note.into(),
                content: "MISSING-SOURCE".into(),
                baseline: doc_base.snapshot.clone(),
                overwrite_target: false,
                expected_target: None,
            },
        },
    );
    assert!(
        matches!(
            outcome,
            SftpFsOutcome::SaveConflict {
                kind: SftpSaveConflictKind::SourceMissing,
                ..
            }
        ),
        "{outcome:?}"
    );
    assert!(!fs.lock().unwrap().exists(note));
    assert!(!fs
        .lock()
        .unwrap()
        .paths()
        .iter()
        .any(|p| p.contains(".termpier-edit-")));

    // Binary/non-UTF8 and oversize files are rejected for text editing.
    fs.lock()
        .unwrap()
        .add_file("/home/dev/binary.bin", &[0xff, 0xfe, 0x00], 0o644);
    let outcome = op(
        &h2,
        host,
        32,
        SftpFsAction::OpenText {
            path: "/home/dev/binary.bin".into(),
        },
    );
    assert!(
        matches!(outcome, SftpFsOutcome::Error { .. }),
        "{outcome:?}"
    );
    fs.lock().unwrap().add_file(
        "/home/dev/too-big.txt",
        &vec![b'a'; MAX_EDIT_BYTES + 1],
        0o644,
    );
    let outcome = op(
        &h2,
        host,
        33,
        SftpFsAction::OpenText {
            path: "/home/dev/too-big.txt".into(),
        },
    );
    assert!(
        matches!(outcome, SftpFsOutcome::Error { .. }),
        "{outcome:?}"
    );
    assert_eq!(server.snapshot().auth_successes, 1);
    assert_eq!(server.snapshot().sftp_subsystem_requests, 1);
}

fn wait_outcome(h: &Harness, request_id: u64) -> SftpFsOutcome {
    let event = wait_pred(
        &h.worker,
        10,
        |event| matches!(event, SshEvent::SftpFsOpFinished { request_id: id, .. } if *id == request_id),
    );
    match event {
        SshEvent::SftpFsOpFinished { outcome, .. } => outcome,
        _ => unreachable!(),
    }
}
fn save_action(
    source: &str,
    target: &str,
    content: &str,
    baseline: &termpier::sftp_ops::RemoteTextSnapshot,
    overwrite: bool,
    expected: Option<termpier::sftp_ops::RemoteTextSnapshot>,
) -> SftpFsAction {
    SftpFsAction::SaveText {
        request: SftpTextSaveRequest {
            source_path: source.into(),
            target_path: target.into(),
            content: content.into(),
            baseline: baseline.clone(),
            overwrite_target: overwrite,
            expected_target: expected,
        },
    }
}
fn wait_for_edit_temp(fs: &Arc<Mutex<WriteSftpFs>>) {
    let started = Instant::now();
    while !fs
        .lock()
        .unwrap()
        .paths()
        .iter()
        .any(|p| p.contains(".termpier-edit-"))
    {
        assert!(
            started.elapsed() < Duration::from_secs(6),
            "editor temp never appeared"
        );
        std::thread::sleep(Duration::from_millis(3));
    }
}

#[test]
fn r04i_target_change_during_temp_upload_aborts_both_save_and_confirmed_overwrite() {
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    let src = "/home/dev/source.txt";
    let dest = "/home/dev/target.txt";
    fs.lock()
        .unwrap()
        .add_file(src, b"base", 0o644)
        .add_file(dest, b"other", 0o644);
    let server = server_with_fs(fs.clone());
    let h = Harness::new();
    connect(&h, "r04i", server.port);
    let snap_src = match op(
        &h,
        "r04i",
        1100,
        SftpFsAction::OpenText { path: src.into() },
    ) {
        SftpFsOutcome::TextLoaded { document } => document.snapshot,
        other => panic!("open src failed: {other:?}"),
    };
    let snap_dest = match op(
        &h,
        "r04i",
        1101,
        SftpFsAction::OpenText { path: dest.into() },
    ) {
        SftpFsOutcome::TextLoaded { document } => document.snapshot,
        other => panic!("open dest failed: {other:?}"),
    };
    fs.lock().unwrap().write_delay_ms(350);

    // Same-path save: another writer changes content + mode while our temp uploads.
    assert!(h.worker.send(SshCommand::SftpFsOp {
        host_id: "r04i".into(),
        generation: 1,
        request_id: 1102,
        action: save_action(src, src, "draft", &snap_src, false, None),
    }));
    wait_for_edit_temp(&fs);
    fs.lock().unwrap().add_file(src, b"late", 0o600);
    let outcome = wait_outcome(&h, 1102);
    assert!(
        matches!(outcome, SftpFsOutcome::SaveConflict { .. }),
        "{outcome:?}"
    );
    {
        let f = fs.lock().unwrap();
        assert_eq!(f.file_data(src), Some(b"late".to_vec()));
        assert_eq!(f.mode(src), Some(0o600));
        assert!(
            !f.paths().iter().any(|p| p.contains(".termpier-edit-")),
            "owned temp must be cleaned: {:?}",
            f.paths()
        );
    }

    // Confirmed overwrite of an existing Save As target: target changes during our temp upload.
    assert!(h.worker.send(SshCommand::SftpFsOp {
        host_id: "r04i".into(),
        generation: 1,
        request_id: 1103,
        action: save_action(src, dest, "draft", &snap_src, true, Some(snap_dest)),
    }));
    wait_for_edit_temp(&fs);
    fs.lock().unwrap().add_file(dest, b"late", 0o600);
    let outcome = wait_outcome(&h, 1103);
    assert!(
        matches!(outcome, SftpFsOutcome::SaveConflict { .. }),
        "{outcome:?}"
    );
    {
        let f = fs.lock().unwrap();
        assert_eq!(f.file_data(dest), Some(b"late".to_vec()));
        assert_eq!(f.mode(dest), Some(0o600));
        assert!(
            !f.paths().iter().any(|p| p.contains(".termpier-edit-")),
            "owned temp must be cleaned: {:?}",
            f.paths()
        );
    }

    // Unchanged controls still succeed on both paths.
    fs.lock().unwrap().write_delay_ms(10);
    let src_ctrl = "/home/dev/control-src.txt";
    let dst_ctrl = "/home/dev/control-dst.txt";
    fs.lock()
        .unwrap()
        .add_file(src_ctrl, b"base", 0o644)
        .add_file(dst_ctrl, b"old", 0o644);
    let ctrl_src = match op(
        &h,
        "r04i",
        1104,
        SftpFsAction::OpenText {
            path: src_ctrl.into(),
        },
    ) {
        SftpFsOutcome::TextLoaded { document } => document.snapshot,
        other => panic!("open control src failed: {other:?}"),
    };
    let ctrl_dst = match op(
        &h,
        "r04i",
        1105,
        SftpFsAction::OpenText {
            path: dst_ctrl.into(),
        },
    ) {
        SftpFsOutcome::TextLoaded { document } => document.snapshot,
        other => panic!("open control dst failed: {other:?}"),
    };
    assert!(matches!(
        op(
            &h,
            "r04i",
            1106,
            save_action(src_ctrl, src_ctrl, "saved", &ctrl_src, false, None)
        ),
        SftpFsOutcome::TextSaved { .. }
    ));
    assert!(matches!(
        op(
            &h,
            "r04i",
            1107,
            save_action(
                src_ctrl,
                dst_ctrl,
                "saved-dst",
                &ctrl_src,
                true,
                Some(ctrl_dst)
            )
        ),
        SftpFsOutcome::TextSaved { .. }
    ));
    assert_eq!(
        fs.lock().unwrap().file_data(src_ctrl),
        Some(b"saved".to_vec())
    );
    assert_eq!(
        fs.lock().unwrap().file_data(dst_ctrl),
        Some(b"saved-dst".to_vec())
    );
}

#[test]
fn r04l_save_as_confirmation_binds_path_existence_content_permissions_and_version() {
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    let src = "/home/dev/source.txt";
    let dest = "/home/dev/target.txt";
    let other = "/home/dev/not-confirmed.txt";
    fs.lock()
        .unwrap()
        .add_file(src, b"base", 0o644)
        .add_file(dest, b"other", 0o644)
        .add_file(other, b"other", 0o644);
    let server = server_with_fs(fs.clone());
    let h = Harness::new();
    connect(&h, "r04l", server.port);
    let snap_src = match op(
        &h,
        "r04l",
        1200,
        SftpFsAction::OpenText { path: src.into() },
    ) {
        SftpFsOutcome::TextLoaded { document } => document.snapshot,
        other => panic!("open src failed: {other:?}"),
    };
    let snap_dest = match op(
        &h,
        "r04l",
        1201,
        SftpFsAction::OpenText { path: dest.into() },
    ) {
        SftpFsOutcome::TextLoaded { document } => document.snapshot,
        other => panic!("open dest failed: {other:?}"),
    };
    // Confirmed snapshot belongs to dest path; applying it to another same-content path is rejected.
    let outcome = op(
        &h,
        "r04l",
        1202,
        save_action(
            src,
            other,
            "draft",
            &snap_src,
            true,
            Some(snap_dest.clone()),
        ),
    );
    assert!(
        matches!(outcome, SftpFsOutcome::SaveConflict { .. }),
        "{outcome:?}"
    );
    assert_eq!(fs.lock().unwrap().file_data(other), Some(b"other".to_vec()));

    // Confirmed target disappears: must not be recreated by overwrite=true.
    assert!(fs.lock().unwrap().remove_node(dest));
    let outcome = op(
        &h,
        "r04l",
        1203,
        save_action(src, dest, "draft", &snap_src, true, Some(snap_dest.clone())),
    );
    assert!(
        matches!(
            outcome,
            SftpFsOutcome::SaveConflict {
                kind: SftpSaveConflictKind::TargetMissing,
                ..
            }
        ),
        "{outcome:?}"
    );
    assert!(!fs.lock().unwrap().exists(dest));

    // Only permissions changed after confirmation: full identity mismatch rejects overwrite.
    fs.lock().unwrap().add_file(dest, b"other", 0o644);
    let fresh_dest = match op(
        &h,
        "r04l",
        1204,
        SftpFsAction::OpenText { path: dest.into() },
    ) {
        SftpFsOutcome::TextLoaded { document } => document.snapshot,
        other => panic!("open fresh dest failed: {other:?}"),
    };
    fs.lock().unwrap().add_file(dest, b"other", 0o600);
    let outcome = op(
        &h,
        "r04l",
        1205,
        save_action(src, dest, "draft", &snap_src, true, Some(fresh_dest)),
    );
    assert!(
        matches!(
            outcome,
            SftpFsOutcome::SaveConflict {
                kind: SftpSaveConflictKind::TargetChanged,
                ..
            }
        ),
        "{outcome:?}"
    );
    assert_eq!(fs.lock().unwrap().file_data(dest), Some(b"other".to_vec()));
    assert_eq!(fs.lock().unwrap().mode(dest), Some(0o600));

    // Missing expected snapshot for overwrite target is also rejected.
    let outcome = op(
        &h,
        "r04l",
        1206,
        save_action(src, dest, "draft", &snap_src, true, None),
    );
    assert!(
        matches!(outcome, SftpFsOutcome::SaveConflict { .. }),
        "{outcome:?}"
    );
    assert_eq!(fs.lock().unwrap().file_data(dest), Some(b"other".to_vec()));
    assert_eq!(fs.lock().unwrap().mode(dest), Some(0o600));
}

#[test]
fn r04j_delete_confirmation_is_bound_to_type_and_subtree_fingerprint() {
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    let dir = "/home/dev/confirm";
    fs.lock().unwrap().add_dir(dir);
    fs.lock()
        .unwrap()
        .add_file("/home/dev/confirm/child.txt", b"one", 0o644);
    fs.lock()
        .unwrap()
        .add_file("/home/dev/outside.txt", b"outside", 0o644);
    let server = server_with_fs(fs.clone());
    let h = Harness::new();
    connect(&h, "r04j", server.port);

    fn prepare(h: &Harness, host: &str, id: u64, path: &str) -> SftpPathExpectation {
        match op(
            h,
            host,
            id,
            SftpFsAction::PrepareDelete { path: path.into() },
        ) {
            SftpFsOutcome::DeletePrepared { expectation } => expectation,
            other => panic!("prepare delete failed: {other:?}"),
        }
    }
    fn delete_expected(
        h: &Harness,
        host: &str,
        id: u64,
        path: &str,
        expected: SftpPathExpectation,
    ) -> SftpDeleteSummary {
        assert!(h.worker.send(SshCommand::SftpDeleteStart {
            host_id: host.into(),
            generation: 1,
            task_id: id,
            paths: vec![path.into()],
            recursive: true,
            expected: Some(expected),
        }));
        wait_delete(h, id)
    }

    // Directory replaced by a regular file after the confirmation snapshot was prepared.
    let exp = prepare(&h, "r04j", 1300, dir);
    assert!(matches!(exp.kind, termpier::ssh::SftpEntryKind::Directory));
    assert!(exp.fingerprint.is_some());
    fs.lock().unwrap().remove_node(dir);
    fs.lock().unwrap().add_file(dir, b"unrelated", 0o600);
    let summary = delete_expected(&h, "r04j", 1300, dir, exp);
    assert!(
        !summary.failures.is_empty() && summary.deleted.is_empty(),
        "{summary:?}"
    );
    assert_eq!(
        fs.lock().unwrap().file_data(dir),
        Some(b"unrelated".to_vec())
    );

    // Restore directory, then replace it by a symlink before confirmation.
    fs.lock().unwrap().remove_node(dir);
    fs.lock().unwrap().add_dir(dir);
    fs.lock()
        .unwrap()
        .add_file("/home/dev/confirm/child.txt", b"one", 0o644);
    let exp = prepare(&h, "r04j", 1301, dir);
    fs.lock().unwrap().add_symlink(dir, "/home/dev/outside.txt");
    let summary = delete_expected(&h, "r04j", 1301, dir, exp);
    assert!(
        !summary.failures.is_empty() && summary.deleted.is_empty(),
        "{summary:?}"
    );
    assert!(fs.lock().unwrap().exists(dir));
    assert_eq!(
        fs.lock().unwrap().file_data("/home/dev/outside.txt"),
        Some(b"outside".to_vec())
    );

    // Same path rebuilt as a directory with different contents: fingerprint mismatch rejects.
    fs.lock().unwrap().remove_node(dir);
    fs.lock().unwrap().add_dir(dir);
    fs.lock()
        .unwrap()
        .add_file("/home/dev/confirm/child.txt", b"one", 0o644);
    let exp = prepare(&h, "r04j", 1302, dir);
    fs.lock().unwrap().remove_node(dir);
    fs.lock().unwrap().add_dir(dir);
    fs.lock()
        .unwrap()
        .add_file("/home/dev/confirm/child.txt", b"two", 0o644);
    let summary = delete_expected(&h, "r04j", 1302, dir, exp);
    assert!(
        !summary.failures.is_empty() && summary.deleted.is_empty(),
        "{summary:?}"
    );
    assert_eq!(
        fs.lock().unwrap().file_data("/home/dev/confirm/child.txt"),
        Some(b"two".to_vec())
    );

    // Matching expected snapshot still deletes normally.
    let exp = prepare(&h, "r04j", 1303, dir);
    let summary = delete_expected(&h, "r04j", 1303, dir, exp);
    assert!(summary.failures.is_empty(), "{summary:?}");
    assert!(!fs.lock().unwrap().exists(dir));
}

#[test]
fn r04k_delete_rejects_noncanonical_and_dangerous_paths_before_any_change() {
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    fs.lock()
        .unwrap()
        .add_file("/home/dev/keep.txt", b"keep", 0o644);
    fs.lock().unwrap().add_dir("/home/dev/sub");
    fs.lock()
        .unwrap()
        .add_file("/home/dev/sub/child.txt", b"child", 0o644);
    let server = server_with_fs(fs.clone());
    let h = Harness::new();
    connect(&h, "r04k", server.port);
    let before = fs.lock().unwrap().paths();
    let bad_paths = [
        "/",
        "/.",
        "./",
        ".",
        "..",
        "/..",
        "//",
        "/home/dev/",
        "/home/dev//sub",
        "/home/dev/../dev",
        "/home/dev/./sub",
        "home/dev",
        "~",
        "/home/dev/sub/.",
        "/home/dev/sub/../sub",
        "/home/dev/\0bad",
    ];
    for (index, bad) in bad_paths.iter().enumerate() {
        let task_id = 1400 + index as u64;
        assert!(h.worker.send(SshCommand::SftpDeleteStart {
            host_id: "r04k".into(),
            generation: 1,
            task_id,
            paths: vec![bad.to_string()],
            recursive: true,
            expected: None,
        }));
        let summary = wait_delete(&h, task_id);
        assert!(
            !summary.failures.is_empty(),
            "path {bad:?} must be rejected: {summary:?}"
        );
        assert_eq!(
            fs.lock().unwrap().paths(),
            before,
            "path {bad:?} changed synthetic tree"
        );
        assert!(fs.lock().unwrap().file_data("/home/dev/keep.txt").is_some());
    }
}
// === B04bc 第二轮产品回归：R04-J2/I2/G2-save（危险删除/保存路径全部走 WriteSftpFs 内存服务）===
#[test]
fn r04_j2_delete_detects_content_change() {
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    let dir = "/home/dev/scope";
    let z = "/home/dev/scope/z.txt";
    fs.lock()
        .unwrap()
        .add_file("/home/dev/scope/a.txt", b"one", 0o644)
        .add_file("/home/dev/scope/b.txt", b"two", 0o644)
        .add_file(z, b"old", 0o644)
        .delete_delay_ms(360);
    let server = server_with_fs(fs.clone());
    let h = Harness::new();
    connect(&h, "J", server.port);
    let expected = match op(
        &h,
        "J",
        930,
        SftpFsAction::PrepareDelete { path: dir.into() },
    ) {
        SftpFsOutcome::DeletePrepared { expectation } => expectation,
        x => panic!("prepare failed: {x:?}"),
    };
    assert!(expected.fingerprint.is_some());
    assert!(h.worker.send(SshCommand::SftpDeleteStart {
        host_id: "J".into(),
        generation: 1,
        task_id: 931,
        paths: vec![dir.into()],
        recursive: true,
        expected: Some(expected)
    }));
    let _ = wait_pred(&h.worker, 12, |e| {
        matches!(
            e,
            SshEvent::SftpDeleteProgress {
                task_id: 931,
                done: 1,
                ..
            }
        )
    });
    fs.lock().unwrap().add_file(z, b"new", 0o644);
    let result = wait_delete(&h, 931);
    let f = fs.lock().unwrap();
    assert_eq!(
        f.file_data(z),
        Some(b"new".to_vec()),
        "改写后的后续成员必须保留"
    );
    assert!(!result.failures.is_empty());
}
#[test]
fn r04_g2_save_replaced_temp_is_preserved() {
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    let path = "/home/dev/edit.txt";
    fs.lock().unwrap().add_file(path, b"base", 0o644);
    let server = server_with_fs(fs.clone());
    let h = Harness::new();
    connect(&h, "I", server.port);
    let baseline = match op(&h, "I", 940, SftpFsAction::OpenText { path: path.into() }) {
        SftpFsOutcome::TextLoaded { document } => document.snapshot,
        _ => panic!("could not load baseline"),
    };
    fs.lock().unwrap().read_delay_ms(240);
    assert!(h.worker.send(SshCommand::SftpFsOp {
        host_id: "I".into(),
        generation: 1,
        request_id: 941,
        action: SftpFsAction::SaveText {
            request: SftpTextSaveRequest {
                source_path: path.into(),
                target_path: path.into(),
                content: "xxxxx".into(),
                baseline,
                overwrite_target: false,
                expected_target: None
            }
        }
    }));
    let t = Instant::now();
    let temp = loop {
        {
            let f = fs.lock().unwrap();
            if let Some(p) = f.paths().into_iter().find(|p| {
                p.contains(".termpier-edit-") && f.file_data(p).is_some_and(|v| v.len() == 5)
            }) {
                break p;
            }
        }
        assert!(
            t.elapsed() < Duration::from_secs(6),
            "full temporary write never observed"
        );
        std::thread::sleep(Duration::from_millis(3));
    };
    fs.lock().unwrap().add_file(&temp, b"other", 0o600);
    let e = wait_pred(&h.worker, 14, |e| {
        matches!(
            e,
            SshEvent::SftpFsOpFinished {
                request_id: 941,
                ..
            }
        )
    });
    let SshEvent::SftpFsOpFinished { outcome, .. } = e else {
        unreachable!()
    };
    let f = fs.lock().unwrap();
    assert_eq!(f.file_data(path), Some(b"base".to_vec()));
    assert_eq!(
        f.file_data(&temp),
        Some(b"other".to_vec()),
        "被替换的临时对象必须保留"
    );
    assert!(!matches!(outcome, SftpFsOutcome::TextSaved { .. }));
}
#[test]
fn r04_i2_save_target_change_during_temp_verify_is_conflict() {
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    let path = "/home/dev/edit.txt";
    fs.lock().unwrap().add_file(path, b"base", 0o644);
    let server = server_with_fs(fs.clone());
    let h = Harness::new();
    connect(&h, "I", server.port);
    let baseline = match op(&h, "I", 950, SftpFsAction::OpenText { path: path.into() }) {
        SftpFsOutcome::TextLoaded { document } => document.snapshot,
        _ => panic!("could not load baseline"),
    };
    let size = 512 * 1024;
    fs.lock().unwrap().read_delay_ms(75);
    assert!(h.worker.send(SshCommand::SftpFsOp {
        host_id: "I".into(),
        generation: 1,
        request_id: 951,
        action: SftpFsAction::SaveText {
            request: SftpTextSaveRequest {
                source_path: path.into(),
                target_path: path.into(),
                content: "x".repeat(size),
                baseline,
                overwrite_target: false,
                expected_target: None
            }
        }
    }));
    let t = Instant::now();
    loop {
        {
            let f = fs.lock().unwrap();
            if f.paths().iter().any(|p| {
                p.contains(".termpier-edit-") && f.file_data(p).is_some_and(|v| v.len() == size)
            }) {
                break;
            }
        }
        assert!(
            t.elapsed() < Duration::from_secs(6),
            "full temporary write never observed"
        );
        std::thread::sleep(Duration::from_millis(3));
    }
    std::thread::sleep(Duration::from_millis(2030));
    {
        let mut f = fs.lock().unwrap();
        assert_eq!(
            f.file_data(path),
            Some(b"base".to_vec()),
            "edit already committed"
        );
        f.add_file(path, b"late", 0o600);
    }
    let e = wait_pred(&h.worker, 14, |e| {
        matches!(
            e,
            SshEvent::SftpFsOpFinished {
                request_id: 951,
                ..
            }
        )
    });
    let SshEvent::SftpFsOpFinished { outcome, .. } = e else {
        unreachable!()
    };
    let f = fs.lock().unwrap();
    assert_eq!(f.file_data(path), Some(b"late".to_vec()), "新版本必须保留");
    assert!(matches!(outcome, SftpFsOutcome::SaveConflict { .. }));
}
