mod b02_support;

use b02_support::{ServerConfig, TestSshServer, WriteSftpFs};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use termpier::model::AuthMethod;
use termpier::sftp_ops::{
    SftpDeleteSummary, SftpFsAction, SftpFsOutcome, SftpSaveConflictKind, SftpTextSaveRequest,
    MAX_EDIT_BYTES,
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
