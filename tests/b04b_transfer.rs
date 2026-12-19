mod b02_support;

use b02_support::{ServerConfig, TestSshServer, WriteSftpFs};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use termpier::model::AuthMethod;
use termpier::sftp_transfer::{
    SftpConflictResolution, SftpTransferKind, SftpTransferPhase, SftpTransferResult,
};
use termpier::ssh::{SshCommand, SshEvent, SshStatus, SshWorker};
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
            panic!("timed out waiting for transfer event");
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
    let ev = wait_event(&h.worker, 5, |e| {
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
    wait_event(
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

fn start_transfer(h: &Harness, host_id: &str, transfer_id: u64, kind: SftpTransferKind) {
    assert!(h.worker.send(SshCommand::SftpTransferStart {
        host_id: host_id.into(),
        generation: 1,
        transfer_id,
        kind,
    }));
}

fn finish_info(event: SshEvent) -> (u64, SftpTransferResult, String) {
    match event {
        SshEvent::SftpTransferFinished {
            transfer_id,
            kind_label,
            result,
            ..
        } => (transfer_id, result, kind_label),
        other => panic!("not a finished event: {other:?}"),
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
fn upload_download_single_file_with_progress_checksum_and_cleanup() {
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    let server = server_with_fs(fs.clone());
    let h = Harness::new();
    connect(&h, "b04b-io", server.port);
    let local = tempfile::tempdir().unwrap();
    let name = "报告 01.txt";
    let data = vec![b'Z'; 80_000];
    let source = local.path().join(name);
    std::fs::write(&source, &data).unwrap();

    let started = Instant::now();
    start_transfer(
        &h,
        "b04b-io",
        100,
        SftpTransferKind::Upload {
            local_path: source.display().to_string(),
            remote_dir: "/home/dev".into(),
        },
    );
    let mut progress_seen = 0usize;
    let mut max_total = 0u64;
    let result = loop {
        let event = wait_event(&h.worker, 10, |e| {
            matches!(
                e,
                SshEvent::SftpTransferProgress {
                    transfer_id: 100,
                    ..
                } | SshEvent::SftpTransferFinished {
                    transfer_id: 100,
                    ..
                } | SshEvent::SftpTransferConflict {
                    transfer_id: 100,
                    ..
                }
            )
        });
        match event {
            SshEvent::SftpTransferProgress {
                bytes_done,
                total_bytes,
                phase,
                ..
            } => {
                progress_seen += 1;
                max_total = max_total.max(total_bytes);
                assert!(bytes_done <= total_bytes);
                if phase == SftpTransferPhase::Verifying {
                    // verification progress is allowed
                }
            }
            SshEvent::SftpTransferConflict { .. } => panic!("unexpected conflict for new target"),
            SshEvent::SftpTransferFinished { .. } => break finish_info(event).1,
            _ => unreachable!(),
        }
    };
    let result_summary = summary(&result).clone();
    assert!(
        matches!(result, SftpTransferResult::Completed(_)),
        "{result_summary:?}"
    );
    assert_eq!(result_summary.transferred, 1);
    assert_eq!(result_summary.bytes, data.len() as u64);
    assert_eq!(max_total, data.len() as u64);
    assert!(progress_seen >= 1);
    assert!(started.elapsed() < Duration::from_secs(10));
    let remote_data = fs
        .lock()
        .unwrap()
        .file_data("/home/dev/报告 01.txt")
        .expect("uploaded remote file");
    assert_eq!(remote_data, data);
    let paths = fs.lock().unwrap().paths();
    assert!(
        !paths.iter().any(|p| p.contains(".termpier-part-")),
        "upload temp must be removed: {paths:?}"
    );
    assert_eq!(server.snapshot().auth_successes, 1);
    assert_eq!(server.snapshot().shell_requests, 1);
    assert_eq!(server.snapshot().sftp_subsystem_requests, 1);

    // Download the same file into a fresh local directory.
    let download_root = tempfile::tempdir().unwrap();
    start_transfer(
        &h,
        "b04b-io",
        101,
        SftpTransferKind::Download {
            remote_path: "/home/dev/报告 01.txt".into(),
            local_dir: download_root.path().display().to_string(),
        },
    );
    let event = wait_event(&h.worker, 10, |e| {
        matches!(
            e,
            SshEvent::SftpTransferFinished {
                transfer_id: 101,
                ..
            } | SshEvent::SftpTransferConflict {
                transfer_id: 101,
                ..
            }
        )
    });
    let result = match event {
        SshEvent::SftpTransferConflict { .. } => panic!("unexpected download conflict"),
        SshEvent::SftpTransferFinished { .. } => finish_info(event).1,
        _ => unreachable!(),
    };
    let s = summary(&result).clone();
    assert!(matches!(result, SftpTransferResult::Completed(_)), "{s:?}");
    assert_eq!(s.transferred, 1);
    let downloaded = download_root.path().join(name);
    assert_eq!(std::fs::read(&downloaded).unwrap(), data);
    let mut names: Vec<String> = std::fs::read_dir(download_root.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    names.sort();
    assert_eq!(
        names,
        vec![name.to_string()],
        "no temp file may remain beside downloaded file"
    );
    assert_eq!(server.snapshot().auth_successes, 1);
    assert_eq!(
        server.snapshot().sftp_subsystem_requests,
        1,
        "same SFTP session reused"
    );
}

#[test]
fn upload_conflict_skip_rename_overwrite_never_silently_overwrites() {
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    fs.lock()
        .unwrap()
        .add_file("/home/dev/same.txt", b"ORIGINAL", 0o644);
    let server = server_with_fs(fs.clone());
    let h = Harness::new();
    connect(&h, "b04b-conflict", server.port);
    let local = tempfile::tempdir().unwrap();
    let source = local.path().join("same.txt");
    std::fs::write(&source, b"NEW").unwrap();

    let run = |transfer_id: u64, decision: SftpConflictResolution, h: &Harness| {
        start_transfer(
            h,
            "b04b-conflict",
            transfer_id,
            SftpTransferKind::Upload {
                local_path: source.display().to_string(),
                remote_dir: "/home/dev".into(),
            },
        );
        let mut conflicts = 0usize;
        loop {
            let event = wait_event(
                &h.worker,
                10,
                |e| matches!(e, SshEvent::SftpTransferConflict { transfer_id: id, .. } | SshEvent::SftpTransferFinished { transfer_id: id, .. } if *id == transfer_id),
            );
            match event {
                SshEvent::SftpTransferConflict {
                    host_id,
                    generation,
                    name,
                    source_path,
                    target_path,
                    target_is_local,
                    ..
                } => {
                    assert_eq!(host_id, "b04b-conflict");
                    assert_eq!(generation, 1);
                    assert_eq!(name, "same.txt");
                    assert!(source_path.ends_with("same.txt"));
                    assert_eq!(target_path, "/home/dev/same.txt");
                    assert!(!target_is_local);
                    conflicts += 1;
                    assert!(h.worker.send(SshCommand::SftpConflictDecision {
                        transfer_id,
                        resolution: decision
                    }));
                }
                SshEvent::SftpTransferFinished { .. } => return (conflicts, finish_info(event).1),
                _ => unreachable!(),
            }
        }
    };
    let (conflicts, result) = run(200, SftpConflictResolution::Skip, &h);
    assert_eq!(conflicts, 1);
    let s = summary(&result).clone();
    assert!(matches!(result, SftpTransferResult::Completed(_)), "{s:?}");
    assert_eq!(s.skipped, 1);
    assert_eq!(
        fs.lock().unwrap().file_data("/home/dev/same.txt").unwrap(),
        b"ORIGINAL"
    );

    let (_, result) = run(201, SftpConflictResolution::Rename, &h);
    let s = summary(&result).clone();
    assert!(matches!(result, SftpTransferResult::Completed(_)), "{s:?}");
    assert_eq!(s.transferred, 1);
    assert!(s.warnings.iter().any(|w| w.contains("已改名")));
    assert_eq!(
        fs.lock().unwrap().file_data("/home/dev/same.txt").unwrap(),
        b"ORIGINAL"
    );
    assert_eq!(
        fs.lock()
            .unwrap()
            .file_data("/home/dev/same (1).txt")
            .unwrap(),
        b"NEW"
    );

    // Now overwrite the original explicitly; it must only change after the
    // user chooses Overwrite, and the old backup must not remain.
    std::fs::write(&source, b"OVERWRITTEN").unwrap();
    let (_, result) = run(202, SftpConflictResolution::Overwrite, &h);
    let s = summary(&result).clone();
    assert!(matches!(result, SftpTransferResult::Completed(_)), "{s:?}");
    assert_eq!(s.transferred, 1);
    assert_eq!(
        fs.lock().unwrap().file_data("/home/dev/same.txt").unwrap(),
        b"OVERWRITTEN"
    );
    assert_eq!(
        fs.lock()
            .unwrap()
            .file_data("/home/dev/same (1).txt")
            .unwrap(),
        b"NEW"
    );
    let paths = fs.lock().unwrap().paths();
    assert!(
        !paths
            .iter()
            .any(|p| p.contains(".termpier-part-") || p.contains(".termpier-old-")),
        "{paths:?}"
    );
    assert_eq!(server.snapshot().auth_successes, 1);
}

#[test]
fn remote_copy_cut_same_volume_and_cross_volume_fallback_or_preserve() {
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    {
        let mut guard = fs.lock().unwrap();
        guard.add_dir("/home/dev/dst");
        guard.add_file("/home/dev/copy.txt", b"COPYME", 0o644);
        guard.add_file("/home/dev/cut.txt", b"CUTME", 0o644);
        guard.add_file("/home/dev/xmove.txt", b"XDEVME", 0o644);
        guard.add_file("/home/dev/failmove.txt", b"KEEPME", 0o644);
        guard.fail_rename("/home/dev/xmove.txt");
        guard.fail_rename("/home/dev/failmove.txt");
        guard.fail_reads_under("/home/dev/failmove.txt");
    }
    let server = server_with_fs(fs.clone());
    let h = Harness::new();
    connect(&h, "b04b-remote", server.port);
    let run = |transfer_id: u64, kind: SftpTransferKind, h: &Harness| {
        start_transfer(h, "b04b-remote", transfer_id, kind.clone());
        let event = wait_event(
            &h.worker,
            10,
            |e| matches!(e, SshEvent::SftpTransferFinished { transfer_id: id, .. } | SshEvent::SftpTransferConflict { transfer_id: id, .. } if *id == transfer_id),
        );
        match event {
            SshEvent::SftpTransferFinished { .. } => finish_info(event).1,
            SshEvent::SftpTransferConflict { .. } => {
                panic!("unexpected conflict in remote copy/cut setup")
            }
            _ => unreachable!(),
        }
    };
    let result = run(
        300,
        SftpTransferKind::RemoteCopy {
            sources: vec!["/home/dev/copy.txt".into()],
            dest_dir: "/home/dev/dst".into(),
        },
        &h,
    );
    let s = summary(&result).clone();
    assert!(matches!(result, SftpTransferResult::Completed(_)), "{s:?}");
    assert_eq!(
        fs.lock()
            .unwrap()
            .file_data("/home/dev/dst/copy.txt")
            .unwrap(),
        b"COPYME"
    );
    assert_eq!(
        fs.lock().unwrap().file_data("/home/dev/copy.txt").unwrap(),
        b"COPYME"
    );

    let result = run(
        301,
        SftpTransferKind::RemoteCut {
            sources: vec!["/home/dev/cut.txt".into()],
            dest_dir: "/home/dev/dst".into(),
        },
        &h,
    );
    let s = summary(&result).clone();
    assert!(matches!(result, SftpTransferResult::Completed(_)), "{s:?}");
    assert_eq!(
        fs.lock()
            .unwrap()
            .file_data("/home/dev/dst/cut.txt")
            .unwrap(),
        b"CUTME"
    );
    assert!(
        !fs.lock().unwrap().exists("/home/dev/cut.txt"),
        "same-volume cut should RENAME/remove source"
    );

    let result = run(
        302,
        SftpTransferKind::RemoteCut {
            sources: vec!["/home/dev/xmove.txt".into()],
            dest_dir: "/home/dev/dst".into(),
        },
        &h,
    );
    let s = summary(&result).clone();
    assert!(matches!(result, SftpTransferResult::Completed(_)), "{s:?}");
    assert_eq!(
        fs.lock()
            .unwrap()
            .file_data("/home/dev/dst/xmove.txt")
            .unwrap(),
        b"XDEVME"
    );
    assert!(
        !fs.lock().unwrap().exists("/home/dev/xmove.txt"),
        "source removed only after verified fallback copy"
    );

    let result = run(
        303,
        SftpTransferKind::RemoteCut {
            sources: vec!["/home/dev/failmove.txt".into()],
            dest_dir: "/home/dev/dst".into(),
        },
        &h,
    );
    let s = summary(&result).clone();
    assert!(matches!(result, SftpTransferResult::Failed(_)), "{s:?}");
    assert!(!s.failures.is_empty());
    assert_eq!(
        fs.lock()
            .unwrap()
            .file_data("/home/dev/failmove.txt")
            .unwrap(),
        b"KEEPME",
        "failed cross-volume move keeps original"
    );
    assert!(!fs.lock().unwrap().exists("/home/dev/dst/failmove.txt"));
    let paths = fs.lock().unwrap().paths();
    assert!(
        !paths.iter().any(|p| p.contains(".termpier-part-")),
        "{paths:?}"
    );
    assert_eq!(server.snapshot().auth_successes, 1);
    assert_eq!(server.snapshot().sftp_subsystem_requests, 1);
}

fn collect_finish(h: &Harness, transfer_id: u64) -> SftpTransferResult {
    let event = wait_event(
        &h.worker,
        15,
        |e| matches!(e, SshEvent::SftpTransferFinished { transfer_id: id, .. } if *id == transfer_id),
    );
    finish_info(event).1
}

#[test]
fn recursive_upload_download_skip_symlinks_and_report_failures() {
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    {
        let mut g = fs.lock().unwrap();
        g.add_dir("/home/dev/tree");
        g.add_dir("/home/dev/tree/sub");
        g.add_file("/home/dev/tree/a.txt", b"AAA", 0o644);
        g.add_file("/home/dev/tree/sub/b.txt", b"BBBB", 0o644);
        g.add_symlink("/home/dev/tree/link.txt", "a.txt");
    }
    let server = server_with_fs(fs.clone());
    let h = Harness::new();
    connect(&h, "b04b-dir", server.port);
    let download_root = tempfile::tempdir().unwrap();
    start_transfer(
        &h,
        "b04b-dir",
        400,
        SftpTransferKind::Download {
            remote_path: "/home/dev/tree".into(),
            local_dir: download_root.path().display().to_string(),
        },
    );
    let result = collect_finish(&h, 400);
    let s = summary(&result).clone();
    assert!(matches!(result, SftpTransferResult::Completed(_)), "{s:?}");
    assert_eq!(s.transferred, 2);
    assert!(
        s.skipped >= 1 && s.warnings.iter().any(|w| w.contains("符号链接不跟随")),
        "{s:?}"
    );
    assert_eq!(
        std::fs::read(download_root.path().join("tree/a.txt")).unwrap(),
        b"AAA"
    );
    assert_eq!(
        std::fs::read(download_root.path().join("tree/sub/b.txt")).unwrap(),
        b"BBBB"
    );
    assert!(!download_root.path().join("tree/link.txt").exists());
    let leftovers: Vec<_> = std::fs::read_dir(download_root.path().join("tree"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert!(
        !leftovers.iter().any(|n| n.starts_with(".termpier-part-")),
        "{leftovers:?}"
    );

    // Local directory (Chinese file + nested subdir) uploaded recursively.
    let upload_root = tempfile::tempdir().unwrap();
    let top = upload_root.path().join("上传 目录");
    std::fs::create_dir_all(top.join("子 目录")).unwrap();
    std::fs::write(top.join("根文件 01.txt"), b"ROOTDATA").unwrap();
    std::fs::write(top.join("子 目录").join("中文 文件.txt"), b"CHILDDATA").unwrap();
    start_transfer(
        &h,
        "b04b-dir",
        401,
        SftpTransferKind::Upload {
            local_path: top.display().to_string(),
            remote_dir: "/home/dev".into(),
        },
    );
    let result = collect_finish(&h, 401);
    let s = summary(&result).clone();
    assert!(matches!(result, SftpTransferResult::Completed(_)), "{s:?}");
    assert_eq!(s.transferred, 2);
    assert_eq!(
        fs.lock()
            .unwrap()
            .file_data("/home/dev/上传 目录/根文件 01.txt")
            .unwrap(),
        b"ROOTDATA"
    );
    assert_eq!(
        fs.lock()
            .unwrap()
            .file_data("/home/dev/上传 目录/子 目录/中文 文件.txt")
            .unwrap(),
        b"CHILDDATA"
    );
    let paths = fs.lock().unwrap().paths();
    assert!(
        !paths.iter().any(|p| p.contains(".termpier-part-")),
        "{paths:?}"
    );

    // A failure inside a recursive download is reported in the failed list;
    // other entries can still complete and no temp/final partial remains.
    fs.lock()
        .unwrap()
        .fail_reads_under("/home/dev/tree/sub/b.txt");
    let download2 = tempfile::tempdir().unwrap();
    start_transfer(
        &h,
        "b04b-dir",
        402,
        SftpTransferKind::Download {
            remote_path: "/home/dev/tree".into(),
            local_dir: download2.path().display().to_string(),
        },
    );
    let result = collect_finish(&h, 402);
    let s = summary(&result).clone();
    assert!(matches!(result, SftpTransferResult::Failed(_)), "{s:?}");
    assert!(!s.failures.is_empty(), "failed item list must be populated");
    assert_eq!(
        std::fs::read(download2.path().join("tree/a.txt")).unwrap(),
        b"AAA"
    );
    assert!(!download2.path().join("tree/sub/b.txt").exists());
    let all_names: Vec<String> = std::fs::read_dir(download2.path().join("tree").join("sub"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert!(
        !all_names.iter().any(|n| n.contains(".termpier-part-")),
        "{all_names:?}"
    );
    assert_eq!(server.snapshot().auth_successes, 1);
    assert_eq!(server.snapshot().sftp_subsystem_requests, 1);
}

#[test]
fn pause_resume_and_cancel_keep_target_atomic_and_remove_temp() {
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    fs.lock().unwrap().write_delay_ms(55);
    let server = server_with_fs(fs.clone());
    let h = Harness::new();
    connect(&h, "b04b-pause", server.port);
    let local = tempfile::tempdir().unwrap();
    let payload = vec![b'P'; 1_000_000];
    let source = local.path().join("slow.bin");
    std::fs::write(&source, &payload).unwrap();
    start_transfer(
        &h,
        "b04b-pause",
        500,
        SftpTransferKind::Upload {
            local_path: source.display().to_string(),
            remote_dir: "/home/dev".into(),
        },
    );
    // Wait until at least one chunk was written, then pause.
    let started = Instant::now();
    loop {
        let ev = wait_event(&h.worker, 10, |e| {
            matches!(
                e,
                SshEvent::SftpTransferProgress {
                    transfer_id: 500,
                    ..
                } | SshEvent::SftpTransferFinished {
                    transfer_id: 500,
                    ..
                }
            )
        });
        match ev {
            SshEvent::SftpTransferProgress {
                bytes_done, phase, ..
            } if bytes_done > 0 && phase == SftpTransferPhase::Running => break,
            SshEvent::SftpTransferFinished { .. } => {
                panic!("transfer finished before pause could be applied")
            }
            _ => {}
        }
        assert!(started.elapsed() < Duration::from_secs(5));
    }
    assert!(h.worker.send(SshCommand::SftpTransferPause {
        host_id: "b04b-pause".into(),
        generation: 1,
        transfer_id: 500,
        paused: true,
    }));
    let paused = wait_event(&h.worker, 10, |e| {
        matches!(
            e,
            SshEvent::SftpTransferProgress {
                transfer_id: 500,
                phase: SftpTransferPhase::Paused,
                ..
            } | SshEvent::SftpTransferFinished {
                transfer_id: 500,
                ..
            }
        )
    });
    assert!(
        matches!(
            paused,
            SshEvent::SftpTransferProgress {
                phase: SftpTransferPhase::Paused,
                ..
            }
        ),
        "{paused:?}"
    );
    // Target must not exist while paused; only a clearly marked temp may exist.
    assert!(!fs.lock().unwrap().exists("/home/dev/slow.bin"));
    let paths = fs.lock().unwrap().paths();
    assert!(
        paths.iter().any(|p| p.contains(".termpier-part-")),
        "paused transfer should keep a marked temp: {paths:?}"
    );
    assert!(h.worker.send(SshCommand::SftpTransferPause {
        host_id: "b04b-pause".into(),
        generation: 1,
        transfer_id: 500,
        paused: false,
    }));
    let result = collect_finish(&h, 500);
    let s = summary(&result).clone();
    assert!(matches!(result, SftpTransferResult::Completed(_)), "{s:?}");
    assert_eq!(
        fs.lock().unwrap().file_data("/home/dev/slow.bin").unwrap(),
        payload
    );
    let paths = fs.lock().unwrap().paths();
    assert!(
        !paths.iter().any(|p| p.contains(".termpier-part-")),
        "{paths:?}"
    );

    // Cancel a second upload mid-flight: no final file, no temp remains.
    let cancel_source = local.path().join("cancel.bin");
    std::fs::write(&cancel_source, vec![b'C'; 1_000_000]).unwrap();
    start_transfer(
        &h,
        "b04b-pause",
        501,
        SftpTransferKind::Upload {
            local_path: cancel_source.display().to_string(),
            remote_dir: "/home/dev".into(),
        },
    );
    loop {
        let ev = wait_event(&h.worker, 10, |e| {
            matches!(
                e,
                SshEvent::SftpTransferProgress {
                    transfer_id: 501,
                    ..
                } | SshEvent::SftpTransferFinished {
                    transfer_id: 501,
                    ..
                }
            )
        });
        match ev {
            SshEvent::SftpTransferProgress { bytes_done, .. } if bytes_done > 0 => break,
            SshEvent::SftpTransferFinished { .. } => {
                panic!("cancel target transfer finished too early")
            }
            _ => {}
        }
    }
    assert!(h.worker.send(SshCommand::SftpTransferCancel {
        host_id: "b04b-pause".into(),
        generation: 1,
        transfer_id: 501,
    }));
    let result = collect_finish(&h, 501);
    let s = summary(&result).clone();
    assert!(matches!(result, SftpTransferResult::Cancelled(_)), "{s:?}");
    assert!(s.message.contains("已取消"), "{}", s.message);
    assert!(!fs.lock().unwrap().exists("/home/dev/cancel.bin"));
    let paths = fs.lock().unwrap().paths();
    assert!(
        !paths.iter().any(|p| p.contains(".termpier-part-")),
        "cancel must clean temp: {paths:?}"
    );
    assert_eq!(
        std::fs::read(&cancel_source).unwrap(),
        vec![b'C'; 1_000_000]
    );
    assert_eq!(server.snapshot().auth_successes, 1);
}

#[test]
fn transfer_queue_limits_concurrency_to_two_and_runs_queued_jobs() {
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    fs.lock().unwrap().write_delay_ms(40);
    let server = server_with_fs(fs.clone());
    let h = Harness::new();
    connect(&h, "b04b-queue", server.port);
    let local = tempfile::tempdir().unwrap();
    for index in 0..3u8 {
        std::fs::write(
            local.path().join(format!("q{index}.bin")),
            vec![b'Q' + index; 500_000],
        )
        .unwrap();
    }
    // Start all three before draining events.
    for index in 0..3u64 {
        start_transfer(
            &h,
            "b04b-queue",
            600 + index,
            SftpTransferKind::Upload {
                local_path: local
                    .path()
                    .join(format!("q{index}.bin"))
                    .display()
                    .to_string(),
                remote_dir: "/home/dev".into(),
            },
        );
    }
    let mut started: Vec<u64> = Vec::new();
    let mut finished: Vec<u64> = Vec::new();
    let mut queued: Vec<u64> = Vec::new();
    let mut max_active = 0usize;
    let started_at = Instant::now();
    while finished.len() < 3 {
        let event = wait_event(&h.worker, 20, |e| {
            matches!(
                e,
                SshEvent::SftpTransferStarted { .. }
                    | SshEvent::SftpTransferFinished { .. }
                    | SshEvent::SftpTransferQueued { .. }
                    | SshEvent::SftpTransferConflict { .. }
            )
        });
        match event {
            SshEvent::SftpTransferStarted { transfer_id, .. } => {
                started.push(transfer_id);
                let active = started.len() - finished.len();
                max_active = max_active.max(active);
                assert!(active <= 2, "max concurrency exceeded: active={active}");
            }
            SshEvent::SftpTransferQueued { transfer_id, .. } => queued.push(transfer_id),
            SshEvent::SftpTransferConflict { .. } => panic!("unexpected conflict"),
            SshEvent::SftpTransferFinished {
                transfer_id,
                result,
                ..
            } => {
                let s = summary(&result).clone();
                assert!(matches!(result, SftpTransferResult::Completed(_)), "{s:?}");
                finished.push(transfer_id);
            }
            _ => {}
        }
        assert!(started_at.elapsed() < Duration::from_secs(20));
    }
    started.sort();
    assert_eq!(started, vec![600, 601, 602]);
    assert_eq!(finished.len(), 3);
    assert!((1..=2).contains(&max_active), "max_active={max_active}");
    assert_eq!(queued.len(), 3, "every transfer emits a queued event");
    for index in 0..3u8 {
        assert_eq!(
            fs.lock()
                .unwrap()
                .file_data(&format!("/home/dev/q{index}.bin"))
                .unwrap(),
            vec![b'Q' + index; 500_000]
        );
    }
    assert_eq!(server.snapshot().auth_successes, 1);
    assert_eq!(server.snapshot().sftp_subsystem_requests, 1);
}

#[test]
fn transfer_on_max_sessions_rejection_reports_failure_and_keeps_terminal() {
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    let server = TestSshServer::start(ServerConfig {
        max_sessions: 1,
        write_fs: Some(fs),
        ..Default::default()
    });
    let h = Harness::new();
    connect(&h, "b04b-max", server.port);
    let local = tempfile::tempdir().unwrap();
    let source = local.path().join("x.txt");
    std::fs::write(&source, b"x").unwrap();
    start_transfer(
        &h,
        "b04b-max",
        700,
        SftpTransferKind::Upload {
            local_path: source.display().to_string(),
            remote_dir: "/home/dev".into(),
        },
    );
    let result = collect_finish(&h, 700);
    let s = summary(&result).clone();
    assert!(matches!(result, SftpTransferResult::Failed(_)), "{s:?}");
    assert!(
        s.failures
            .iter()
            .any(|f| f.contains("MaxSessions") || f.contains("administratively prohibited")),
        "{s:?}"
    );
    assert_eq!(server.snapshot().auth_successes, 1);
    assert_eq!(server.snapshot().shell_requests, 1);
    assert_eq!(server.snapshot().channel_opens, 1);
    assert_eq!(server.snapshot().channel_rejections, 1);
    assert_eq!(server.snapshot().sftp_subsystem_requests, 0);
    // Original terminal still answers pwd.
    assert!(h.worker.send(SshCommand::Input {
        host_id: "b04b-max".into(),
        generation: 1,
        terminal_id: "t1".into(),
        request_id: 9,
        data: b"pwd\r".to_vec()
    }));
    let started = Instant::now();
    let mut out = String::new();
    while started.elapsed() < Duration::from_secs(5) {
        if let Some(SshEvent::Output { host_id, data, .. }) = h.worker.try_recv() {
            if host_id == "b04b-max" {
                out.push_str(&String::from_utf8_lossy(&data));
                if out.contains("/home/test") && out.contains("$ pwd") {
                    break;
                }
            }
        } else {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    assert!(out.contains("/home/test"), "terminal output: {out:?}");
    assert_eq!(server.snapshot().auth_successes, 1);
}

#[test]
fn download_conflicts_skip_rename_overwrite_and_same_dir_paste_is_no_destructive() {
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    fs.lock()
        .unwrap()
        .add_file("/home/dev/src.txt", b"REMOTE-NEW", 0o644);
    fs.lock()
        .unwrap()
        .add_file("/home/dev/same.txt", b"SAME-SOURCE", 0o644);
    let server = server_with_fs(fs.clone());
    let h = Harness::new();
    connect(&h, "b04b-dlconf", server.port);
    let local = tempfile::tempdir().unwrap();
    let target = local.path().join("src.txt");
    std::fs::write(&target, b"LOCAL-OLD").unwrap();
    let run_dl = |transfer_id: u64, decision: SftpConflictResolution, h: &Harness| {
        start_transfer(
            h,
            "b04b-dlconf",
            transfer_id,
            SftpTransferKind::Download {
                remote_path: "/home/dev/src.txt".into(),
                local_dir: local.path().display().to_string(),
            },
        );
        loop {
            let ev = wait_event(
                &h.worker,
                10,
                |e| matches!(e, SshEvent::SftpTransferConflict { transfer_id: id, .. } | SshEvent::SftpTransferFinished { transfer_id: id, .. } if *id == transfer_id),
            );
            match ev {
                SshEvent::SftpTransferConflict {
                    target_is_local,
                    target_path,
                    name,
                    ..
                } => {
                    assert!(target_is_local);
                    assert_eq!(name, "src.txt");
                    assert!(target_path.ends_with("src.txt"));
                    assert!(h.worker.send(SshCommand::SftpConflictDecision {
                        transfer_id,
                        resolution: decision
                    }));
                }
                SshEvent::SftpTransferFinished { .. } => return finish_info(ev).1,
                _ => unreachable!(),
            }
        }
    };
    let r = run_dl(800, SftpConflictResolution::Skip, &h);
    assert!(matches!(r, SftpTransferResult::Completed(_)));
    assert_eq!(std::fs::read(&target).unwrap(), b"LOCAL-OLD");
    let r = run_dl(801, SftpConflictResolution::Rename, &h);
    let s = summary(&r).clone();
    assert!(matches!(r, SftpTransferResult::Completed(_)), "{s:?}");
    assert_eq!(std::fs::read(&target).unwrap(), b"LOCAL-OLD");
    assert_eq!(
        std::fs::read(local.path().join("src (1).txt")).unwrap(),
        b"REMOTE-NEW"
    );
    let r = run_dl(802, SftpConflictResolution::Overwrite, &h);
    let s = summary(&r).clone();
    assert!(matches!(r, SftpTransferResult::Completed(_)), "{s:?}");
    assert_eq!(std::fs::read(&target).unwrap(), b"REMOTE-NEW");
    let names: Vec<String> = std::fs::read_dir(local.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert!(
        !names.iter().any(|n| n.starts_with(".termpier-")),
        "{names:?}"
    );

    // Cutting and pasting into the same directory asks about the source as a
    // conflict; Skip and even Overwrite must not delete the source in place.
    for (id, decision) in [
        (810u64, SftpConflictResolution::Skip),
        (811, SftpConflictResolution::Overwrite),
    ] {
        start_transfer(
            &h,
            "b04b-dlconf",
            id,
            SftpTransferKind::RemoteCut {
                sources: vec!["/home/dev/same.txt".into()],
                dest_dir: "/home/dev".into(),
            },
        );
        loop {
            let ev = wait_event(
                &h.worker,
                10,
                |e| matches!(e, SshEvent::SftpTransferConflict { transfer_id: x, .. } | SshEvent::SftpTransferFinished { transfer_id: x, .. } if *x == id),
            );
            match ev {
                SshEvent::SftpTransferConflict { .. } => {
                    assert!(h.worker.send(SshCommand::SftpConflictDecision {
                        transfer_id: id,
                        resolution: decision
                    }));
                }
                SshEvent::SftpTransferFinished { .. } => {
                    let _ = finish_info(ev);
                    break;
                }
                _ => unreachable!(),
            }
        }
        assert_eq!(
            fs.lock().unwrap().file_data("/home/dev/same.txt").unwrap(),
            b"SAME-SOURCE",
            "same-dir paste must never delete the source"
        );
        assert!(!fs.lock().unwrap().exists("/home/dev/same (1).txt"));
    }
    assert_eq!(server.snapshot().auth_successes, 1);
}

#[test]
fn transfer_keeps_terminal_responsive_and_disconnect_leaves_no_final_target() {
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    fs.lock().unwrap().write_delay_ms(50);
    let server = server_with_fs(fs.clone());
    let h = Harness::new();
    connect(&h, "b04b-live", server.port);
    let local = tempfile::tempdir().unwrap();
    let source = local.path().join("disconnect.bin");
    std::fs::write(&source, vec![b'D'; 1_000_000]).unwrap();
    start_transfer(
        &h,
        "b04b-live",
        650,
        SftpTransferKind::Upload {
            local_path: source.display().to_string(),
            remote_dir: "/home/dev".into(),
        },
    );
    // Wait for the first bytes to be written, then verify terminal Input is
    // still serviced promptly while the transfer task is running.
    let started = Instant::now();
    loop {
        let ev = wait_event(&h.worker, 10, |e| {
            matches!(
                e,
                SshEvent::SftpTransferProgress {
                    transfer_id: 650,
                    ..
                } | SshEvent::SftpTransferFinished {
                    transfer_id: 650,
                    ..
                }
            )
        });
        match ev {
            SshEvent::SftpTransferProgress { bytes_done, .. } if bytes_done > 0 => break,
            SshEvent::SftpTransferFinished { .. } => {
                panic!("transfer finished too early to test liveness")
            }
            _ => {}
        }
        assert!(started.elapsed() < Duration::from_secs(5));
    }
    let input_started = Instant::now();
    assert!(h.worker.send(SshCommand::Input {
        host_id: "b04b-live".into(),
        generation: 1,
        terminal_id: "t1".into(),
        request_id: 44,
        data: b"pwd\r".to_vec(),
    }));
    let got_input = || {
        server
            .snapshot()
            .raw_inputs
            .values()
            .any(|data| data.windows(3).any(|w| w == b"pwd"))
    };
    while !got_input() && input_started.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        got_input(),
        "terminal input stalled while transfer task was active"
    );
    assert!(
        input_started.elapsed() < Duration::from_millis(800),
        "terminal input latency: {:?}",
        input_started.elapsed()
    );
    // Drop the connection mid-transfer: final path must never appear (the
    // partial temp is clearly marked if the abort left one behind).
    assert!(h.worker.send(SshCommand::Disconnect {
        host_id: "b04b-live".into(),
        generation: 1,
    }));
    wait_event(
        &h.worker,
        5,
        |event| matches!(event, SshEvent::Status { host_id, status: SshStatus::Closed, .. } if host_id == "b04b-live"),
    );
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        !fs.lock().unwrap().exists("/home/dev/disconnect.bin"),
        "disconnect must not promote a partial upload to final target"
    );
    let paths = fs.lock().unwrap().paths();
    assert!(
        !paths.iter().any(|p| p == "/home/dev/disconnect.bin"),
        "{paths:?}"
    );
    // Anything left is an explicitly marked temp (never the final filename).
    assert!(
        paths
            .iter()
            .all(|p| !p.starts_with("/home/dev/disconnect.bin") || p.contains(".termpier-part-")),
        "{paths:?}"
    );
    assert_eq!(std::fs::read(&source).unwrap(), vec![b'D'; 1_000_000]);
}

#[test]
fn r04g_temp_collisions_never_overwrite_user_files_and_cleanup_owned_temp() {
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    fs.lock().unwrap().add_dir("/home/dev/out");
    fs.lock()
        .unwrap()
        .add_file(
            "/home/dev/out/a.txt.termpier-part-900",
            b"user-temp-like",
            0o600,
        )
        .add_file("/home/dev/down.txt", b"download-data", 0o644)
        .add_file(
            "/home/dev/out/copy.txt.termpier-part-902",
            b"user-copy-temp",
            0o600,
        )
        .add_file("/home/dev/copy.txt", b"copy-source", 0o644);
    let server = server_with_fs(fs.clone());
    let h = Harness::new();
    connect(&h, "r04g", server.port);
    let local = tempfile::tempdir().unwrap();
    let up = local.path().join("a.txt");
    std::fs::write(&up, b"upload-data").unwrap();
    start_transfer(
        &h,
        "r04g",
        900,
        SftpTransferKind::Upload {
            local_path: up.display().to_string(),
            remote_dir: "/home/dev/out".into(),
        },
    );
    let r = collect_finish(&h, 900);
    assert!(
        matches!(r, SftpTransferResult::Completed(_)),
        "{:?}",
        summary(&r)
    );
    {
        let f = fs.lock().unwrap();
        assert_eq!(
            f.file_data("/home/dev/out/a.txt.termpier-part-900"),
            Some(b"user-temp-like".to_vec())
        );
        assert_eq!(
            f.file_data("/home/dev/out/a.txt"),
            Some(b"upload-data".to_vec())
        );
        assert!(
            !f.paths().iter().any(|p| p.contains(".termpier-part-900-")),
            "our owned temp must be cleaned: {:?}",
            f.paths()
        );
    }

    // Local download temp collision: preserve the unrelated file, choose a new name.
    let dl_dir = tempfile::tempdir().unwrap();
    let local_other = dl_dir.path().join(".termpier-part-901-1");
    std::fs::write(&local_other, b"user-local-temp").unwrap();
    start_transfer(
        &h,
        "r04g",
        901,
        SftpTransferKind::Download {
            remote_path: "/home/dev/down.txt".into(),
            local_dir: dl_dir.path().display().to_string(),
        },
    );
    let r = collect_finish(&h, 901);
    assert!(
        matches!(r, SftpTransferResult::Completed(_)),
        "{:?}",
        summary(&r)
    );
    assert_eq!(std::fs::read(&local_other).unwrap(), b"user-local-temp");
    assert_eq!(
        std::fs::read(dl_dir.path().join("down.txt")).unwrap(),
        b"download-data"
    );
    let local_names: Vec<String> = std::fs::read_dir(dl_dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert!(
        !local_names
            .iter()
            .any(|n| n.contains(".termpier-part-901-") && n != ".termpier-part-901-1"),
        "{local_names:?}"
    );

    // Remote copy temp collision.
    start_transfer(
        &h,
        "r04g",
        902,
        SftpTransferKind::RemoteCopy {
            sources: vec!["/home/dev/copy.txt".into()],
            dest_dir: "/home/dev/out".into(),
        },
    );
    let r = collect_finish(&h, 902);
    assert!(
        matches!(r, SftpTransferResult::Completed(_)),
        "{:?}",
        summary(&r)
    );
    {
        let f = fs.lock().unwrap();
        assert_eq!(
            f.file_data("/home/dev/out/copy.txt.termpier-part-902"),
            Some(b"user-copy-temp".to_vec())
        );
        assert_eq!(
            f.file_data("/home/dev/out/copy.txt"),
            Some(b"copy-source".to_vec())
        );
        assert!(
            !f.paths().iter().any(|p| p.contains(".termpier-part-902-")),
            "{:?}",
            f.paths()
        );
    }

    // Cancel after a collision: unrelated user file remains, our temp is cleaned.
    fs.lock().unwrap().add_file(
        "/home/dev/out/cancel.bin.termpier-part-903",
        b"reserved-by-user",
        0o600,
    );
    fs.lock().unwrap().write_delay_ms(55);
    let cancel_src = local.path().join("cancel.bin");
    std::fs::write(&cancel_src, vec![b'X'; 1_000_000]).unwrap();
    start_transfer(
        &h,
        "r04g",
        903,
        SftpTransferKind::Upload {
            local_path: cancel_src.display().to_string(),
            remote_dir: "/home/dev/out".into(),
        },
    );
    loop {
        let ev = wait_event(&h.worker, 10, |e| {
            matches!(
                e,
                SshEvent::SftpTransferProgress {
                    transfer_id: 903,
                    ..
                } | SshEvent::SftpTransferFinished {
                    transfer_id: 903,
                    ..
                }
            )
        });
        match ev {
            SshEvent::SftpTransferProgress { bytes_done, .. } if bytes_done > 0 => break,
            SshEvent::SftpTransferFinished { .. } => panic!("cancel transfer finished too early"),
            _ => {}
        }
    }
    assert!(h.worker.send(SshCommand::SftpTransferCancel {
        host_id: "r04g".into(),
        generation: 1,
        transfer_id: 903
    }));
    let r = collect_finish(&h, 903);
    assert!(
        matches!(r, SftpTransferResult::Cancelled(_)),
        "{:?}",
        summary(&r)
    );
    {
        let f = fs.lock().unwrap();
        assert_eq!(
            f.file_data("/home/dev/out/cancel.bin.termpier-part-903"),
            Some(b"reserved-by-user".to_vec())
        );
        assert!(!f.exists("/home/dev/out/cancel.bin"));
        assert!(
            !f.paths().iter().any(|p| p.contains(".termpier-part-903-")),
            "our temp cleaned: {:?}",
            f.paths()
        );
    }

    // Failure after a collision: a write error may clean only the temp this task owns.
    fs.lock().unwrap().write_delay_ms(0);
    fs.lock().unwrap().add_file(
        "/home/dev/out/fail.bin.termpier-part-904",
        b"reserved-fail",
        0o600,
    );
    fs.lock()
        .unwrap()
        .fail_writes_under("/home/dev/out/fail.bin.termpier-part-904");
    let fail_src = local.path().join("fail.bin");
    std::fs::write(&fail_src, b"will-fail").unwrap();
    start_transfer(
        &h,
        "r04g",
        904,
        SftpTransferKind::Upload {
            local_path: fail_src.display().to_string(),
            remote_dir: "/home/dev/out".into(),
        },
    );
    let r = collect_finish(&h, 904);
    assert!(
        matches!(r, SftpTransferResult::Failed(_)),
        "{:?}",
        summary(&r)
    );
    {
        let f = fs.lock().unwrap();
        assert_eq!(
            f.file_data("/home/dev/out/fail.bin.termpier-part-904"),
            Some(b"reserved-fail".to_vec())
        );
        assert!(!f.exists("/home/dev/out/fail.bin"));
        assert!(
            !f.paths().iter().any(|p| p.contains(".termpier-part-904-")),
            "our failed temp cleaned: {:?}",
            f.paths()
        );
    }
}

#[test]
fn r04h_cut_source_guard_stops_on_new_entry_same_length_revision_or_link_swap() {
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    {
        let mut g = fs.lock().unwrap();
        g.add_dir("/home/dev/out");
        g.add_file("/home/dev/group/first.txt", b"first", 0o644)
            .fail_rename("/home/dev/group")
            .write_delay_ms(350);
        g.add_file("/home/dev/revised.txt", b"old", 0o644)
            .fail_rename("/home/dev/revised.txt");
        g.add_file("/home/dev/linkme.txt", b"linkbase", 0o644)
            .fail_rename("/home/dev/linkme.txt")
            .add_file("/home/dev/link-target.txt", b"target", 0o644);
    }
    let server = server_with_fs(fs.clone());
    let h = Harness::new();
    connect(&h, "r04h", server.port);

    // Directory gains a new entry while the copy is in progress: no source is deleted.
    start_transfer(
        &h,
        "r04h",
        910,
        SftpTransferKind::RemoteCut {
            sources: vec!["/home/dev/group".into()],
            dest_dir: "/home/dev/out".into(),
        },
    );
    let t = Instant::now();
    while !fs
        .lock()
        .unwrap()
        .paths()
        .iter()
        .any(|p| p.contains("group/first.txt.termpier-part-"))
    {
        assert!(t.elapsed() < Duration::from_secs(6));
        std::thread::sleep(Duration::from_millis(5));
    }
    fs.lock()
        .unwrap()
        .add_file("/home/dev/group/late.txt", b"new", 0o600);
    let r = collect_finish(&h, 910);
    {
        let f = fs.lock().unwrap();
        assert_eq!(
            f.file_data("/home/dev/group/late.txt"),
            Some(b"new".to_vec()),
            "late source must remain"
        );
        assert_eq!(
            f.file_data("/home/dev/group/first.txt"),
            Some(b"first".to_vec()),
            "changed tree preserves all original sources"
        );
        assert_eq!(
            f.file_data("/home/dev/out/group/first.txt"),
            Some(b"first".to_vec())
        );
        assert!(!f.exists("/home/dev/out/group/late.txt"));
    }
    assert!(
        matches!(r, SftpTransferResult::Failed(_)),
        "{:?}",
        summary(&r)
    );

    // Same-length source replacement after it was read: source (new) must remain.
    start_transfer(
        &h,
        "r04h",
        911,
        SftpTransferKind::RemoteCut {
            sources: vec!["/home/dev/revised.txt".into()],
            dest_dir: "/home/dev/out".into(),
        },
    );
    let t = Instant::now();
    while !fs
        .lock()
        .unwrap()
        .paths()
        .iter()
        .any(|p| p.contains("revised.txt.termpier-part-"))
    {
        assert!(t.elapsed() < Duration::from_secs(6));
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(110));
    fs.lock()
        .unwrap()
        .add_file("/home/dev/revised.txt", b"new", 0o644);
    let r = collect_finish(&h, 911);
    assert_eq!(
        fs.lock().unwrap().file_data("/home/dev/revised.txt"),
        Some(b"new".to_vec())
    );
    assert!(
        matches!(r, SftpTransferResult::Failed(_)),
        "{:?}",
        summary(&r)
    );

    // Link swap after planning: verify detects it and never deletes the replacement.
    start_transfer(
        &h,
        "r04h",
        912,
        SftpTransferKind::RemoteCut {
            sources: vec!["/home/dev/linkme.txt".into()],
            dest_dir: "/home/dev/out".into(),
        },
    );
    let t = Instant::now();
    while !fs
        .lock()
        .unwrap()
        .paths()
        .iter()
        .any(|p| p.contains("linkme.txt.termpier-part-"))
    {
        assert!(t.elapsed() < Duration::from_secs(6));
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(50));
    fs.lock()
        .unwrap()
        .add_symlink("/home/dev/linkme.txt", "/home/dev/link-target.txt");
    let r = collect_finish(&h, 912);
    assert!(
        matches!(r, SftpTransferResult::Failed(_)),
        "{:?}",
        summary(&r)
    );
    let f = fs.lock().unwrap();
    assert!(
        f.exists("/home/dev/linkme.txt"),
        "replacement symlink preserved"
    );
    assert_eq!(
        f.file_data("/home/dev/link-target.txt"),
        Some(b"target".to_vec())
    );
}

#[test]
fn r04g_backup_ownership_and_two_concurrent_instances_do_not_touch_user_files() {
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    {
        let mut g = fs.lock().unwrap();
        g.add_dir("/home/dev/out");
        g.add_file("/home/dev/out/x.txt", b"old-target", 0o644);
        g.add_file(
            "/home/dev/out/x.txt.termpier-old-905",
            b"user-backup-name",
            0o600,
        );
        g.add_file("/home/dev/downx.txt", b"remote-new", 0o644);
        g.advertise_posix_rename(false);
        g.write_delay_ms(15);
    }
    let server = server_with_fs(fs.clone());
    let h = Harness::new();
    connect(&h, "r04g-backup", server.port);
    let local = tempfile::tempdir().unwrap();
    let up = local.path().join("x.txt");
    std::fs::write(&up, b"upload-new").unwrap();
    let run_with_overwrite = |h: &Harness,
                              host: &str,
                              id: u64,
                              kind: SftpTransferKind|
     -> SftpTransferResult {
        start_transfer(h, host, id, kind);
        let mut asked = false;
        loop {
            let ev = wait_event(
                &h.worker,
                15,
                |e| matches!(e, SshEvent::SftpTransferConflict { transfer_id, .. } | SshEvent::SftpTransferFinished { transfer_id, .. } if *transfer_id == id),
            );
            match ev {
                SshEvent::SftpTransferConflict { .. } => {
                    asked = true;
                    assert!(h.worker.send(SshCommand::SftpConflictDecision {
                        transfer_id: id,
                        resolution: SftpConflictResolution::Overwrite
                    }));
                }
                SshEvent::SftpTransferFinished { .. } => {
                    assert!(asked, "overwrite test setup must ask the user first");
                    return finish_info(ev).1;
                }
                _ => unreachable!(),
            }
        }
    };
    let r = run_with_overwrite(
        &h,
        "r04g-backup",
        905,
        SftpTransferKind::Upload {
            local_path: up.display().to_string(),
            remote_dir: "/home/dev/out".into(),
        },
    );
    assert!(
        matches!(r, SftpTransferResult::Completed(_)),
        "{:?}",
        summary(&r)
    );
    {
        let f = fs.lock().unwrap();
        assert_eq!(
            f.file_data("/home/dev/out/x.txt"),
            Some(b"upload-new".to_vec())
        );
        assert_eq!(
            f.file_data("/home/dev/out/x.txt.termpier-old-905"),
            Some(b"user-backup-name".to_vec()),
            "user file matching old backup pattern must survive"
        );
        assert!(
            !f.paths()
                .iter()
                .any(|p| p.contains(".termpier-old-905-") || p.contains(".termpier-part-905")),
            "{:?}",
            f.paths()
        );
    }

    // Local replace backup collision: preserve user's backup-like file; only clean our owned backup.
    let dl_dir = tempfile::tempdir().unwrap();
    std::fs::write(dl_dir.path().join("downx.txt"), b"local-old").unwrap();
    let local_backup = dl_dir.path().join(".termpier-old-906-downx.txt");
    std::fs::write(&local_backup, b"user-local-backup").unwrap();
    let r = run_with_overwrite(
        &h,
        "r04g-backup",
        906,
        SftpTransferKind::Download {
            remote_path: "/home/dev/downx.txt".into(),
            local_dir: dl_dir.path().display().to_string(),
        },
    );
    assert!(
        matches!(r, SftpTransferResult::Completed(_)),
        "{:?}",
        summary(&r)
    );
    assert_eq!(
        std::fs::read(dl_dir.path().join("downx.txt")).unwrap(),
        b"remote-new"
    );
    assert_eq!(std::fs::read(&local_backup).unwrap(), b"user-local-backup");
    let names: Vec<String> = std::fs::read_dir(dl_dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert!(
        !names
            .iter()
            .any(|n| n.starts_with(".termpier-old-906-downx.txt-")
                || n.contains(".termpier-part-906")),
        "{names:?}"
    );

    // Two independent app instances (two workers/connections) both use transfer id 1
    // with the same target filename. Exclusive temp creation must pick distinct names;
    // one final rename wins and the other fails without touching the winner/user files.
    fs.lock().unwrap().write_delay_ms(70);
    let h2 = Harness::new();
    connect(&h2, "r04g-other-instance", server.port);
    let dir_a = local.path().join("inst-a");
    let dir_b = local.path().join("inst-b");
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();
    let fa = dir_a.join("concurrent.txt");
    let fb = dir_b.join("concurrent.txt");
    std::fs::write(&fa, b"AAAA").unwrap();
    std::fs::write(&fb, b"BBBB").unwrap();
    start_transfer(
        &h,
        "r04g-backup",
        1,
        SftpTransferKind::Upload {
            local_path: fa.display().to_string(),
            remote_dir: "/home/dev/out".into(),
        },
    );
    start_transfer(
        &h2,
        "r04g-other-instance",
        1,
        SftpTransferKind::Upload {
            local_path: fb.display().to_string(),
            remote_dir: "/home/dev/out".into(),
        },
    );
    let ra = collect_finish(&h, 1);
    let rb = collect_finish(&h2, 1);
    assert!(
        matches!(ra, SftpTransferResult::Completed(_))
            || matches!(rb, SftpTransferResult::Completed(_)),
        "one instance should win: {ra:?} / {rb:?}"
    );
    {
        let f = fs.lock().unwrap();
        let target = f
            .file_data("/home/dev/out/concurrent.txt")
            .expect("winner target exists");
        assert!(
            target == b"AAAA" || target == b"BBBB",
            "target must be exactly one instance's data"
        );
        assert_eq!(
            f.file_data("/home/dev/out/x.txt.termpier-old-905"),
            Some(b"user-backup-name".to_vec())
        );
        assert!(
            !f.paths()
                .iter()
                .any(|p| p.contains("concurrent.txt.termpier-part-")),
            "both temp names must be gone: {:?}",
            f.paths()
        );
    }
}
// === B04bc 第二轮产品回归：R04-G2/N/O/P/H2（危险路径全部走 WriteSftpFs 内存服务）===
#[test]
fn r04_p_remote_copy_to_own_child_is_rejected() {
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    fs.lock().unwrap().add_dir("/home/dev/out");
    let src = "/home/dev/group";
    let child = "/home/dev/group/sub";
    fs.lock()
        .unwrap()
        .add_file("/home/dev/group/a.txt", b"one", 0o644)
        .add_dir(child);
    let server = server_with_fs(fs.clone());
    let h = Harness::new();
    connect(&h, "B", server.port);
    start_transfer(
        &h,
        "B",
        900,
        SftpTransferKind::RemoteCopy {
            sources: vec![src.into()],
            dest_dir: child.into(),
        },
    );
    let r = collect_finish(&h, 900);
    let f = fs.lock().unwrap();
    assert!(
        !f.exists("/home/dev/group/sub/group"),
        "禁止嵌套复制到自身子目录"
    );
    assert!(!summary(&r).failures.is_empty(), "拒绝必须记录到失败清单");
}
#[test]
fn r04_n_overwrite_is_bound_to_confirmed_version() {
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    fs.lock().unwrap().add_dir("/home/dev/out");
    let src = "/home/dev/a.txt";
    let dest = "/home/dev/out/a.txt";
    fs.lock()
        .unwrap()
        .add_file(src, b"first", 0o644)
        .add_file(dest, b"prior", 0o644)
        .write_delay_ms(500);
    let server = server_with_fs(fs.clone());
    let h = Harness::new();
    connect(&h, "B", server.port);
    start_transfer(
        &h,
        "B",
        901,
        SftpTransferKind::RemoteCopy {
            sources: vec![src.into()],
            dest_dir: "/home/dev/out".into(),
        },
    );
    wait_event(
        &h.worker,
        10,
        |e| matches!(e, SshEvent::SftpTransferConflict { transfer_id, .. } if *transfer_id == 901),
    );
    assert!(h.worker.send(SshCommand::SftpConflictDecision {
        transfer_id: 901,
        resolution: SftpConflictResolution::Overwrite
    }));
    let started = Instant::now();
    loop {
        if fs
            .lock()
            .unwrap()
            .paths()
            .iter()
            .any(|x| x.contains("/out/a.txt.termpier-part-"))
        {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(9),
            "错过临时文件同步点"
        );
        std::thread::sleep(Duration::from_millis(3));
    }
    fs.lock().unwrap().add_file(dest, b"later", 0o600);
    let _ = collect_finish(&h, 901);
    assert_eq!(
        fs.lock().unwrap().file_data(dest),
        Some(b"later".to_vec()),
        "确认后目标新版本必须保留"
    );
}
#[test]
fn r04_o_cancel_during_verify_keeps_source() {
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    fs.lock().unwrap().add_dir("/home/dev/out");
    let src = "/home/dev/a.txt";
    fs.lock()
        .unwrap()
        .add_file(src, b"first", 0o644)
        .fail_rename(src)
        .read_delay_ms(230);
    let server = server_with_fs(fs.clone());
    let h = Harness::new();
    connect(&h, "B", server.port);
    start_transfer(
        &h,
        "B",
        902,
        SftpTransferKind::RemoteCut {
            sources: vec![src.into()],
            dest_dir: "/home/dev/out".into(),
        },
    );
    wait_event(&h.worker, 12, |e| {
        matches!(
            e,
            SshEvent::SftpTransferProgress {
                transfer_id: 902,
                phase: SftpTransferPhase::Verifying,
                ..
            }
        )
    });
    assert!(h.worker.send(SshCommand::SftpTransferCancel {
        host_id: "B".into(),
        generation: 1,
        transfer_id: 902
    }));
    let r = collect_finish(&h, 902);
    assert!(matches!(r, SftpTransferResult::Cancelled(_)));
    assert_eq!(
        fs.lock().unwrap().file_data(src),
        Some(b"first".to_vec()),
        "取消后源必须保留"
    );
}
#[test]
fn r04_g2_download_altered_temp_is_preserved() {
    use std::io::Write;
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    fs.lock().unwrap().add_dir("/home/dev/out");
    let d = tempfile::tempdir().unwrap();
    let path = "/home/dev/download.bin";
    fs.lock()
        .unwrap()
        .add_file(path, &vec![b'x'; 160_000], 0o644)
        .read_delay_ms(140);
    let server = server_with_fs(fs.clone());
    let h = Harness::new();
    connect(&h, "B", server.port);
    start_transfer(
        &h,
        "B",
        903,
        SftpTransferKind::Download {
            remote_path: path.into(),
            local_dir: d.path().display().to_string(),
        },
    );
    let temp = d.path().join(".termpier-part-903-1");
    let started = Instant::now();
    loop {
        if temp
            .metadata()
            .map(|m| m.len() >= 12 && m.len() < 160_000)
            .unwrap_or(false)
        {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(9),
            "错过部分临时文件"
        );
        std::thread::sleep(Duration::from_millis(3));
    }
    {
        let mut file = std::fs::OpenOptions::new().write(true).open(&temp).unwrap();
        file.write_all(b"KEEP_CHANGED").unwrap();
        file.sync_all().unwrap();
    }
    let r = collect_finish(&h, 903);
    assert!(matches!(r, SftpTransferResult::Failed(_)));
    assert!(!d.path().join("download.bin").exists());
    assert!(
        std::fs::read(&temp).is_ok_and(|buf| buf.starts_with(b"KEEP_CHANGED")),
        "被改写的临时文件必须保留"
    );
}
#[test]
fn r04_h2_cut_never_deletes_unplanned_file() {
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    fs.lock().unwrap().add_dir("/home/dev/out");
    let late = "/home/dev/group/late.txt";
    let from = "/home/dev/group/a.txt";
    let dest = "/home/dev/out/group/a.txt";
    fs.lock()
        .unwrap()
        .add_file(from, b"first", 0o644)
        .add_file(dest, b"prior", 0o644);
    let server = server_with_fs(fs.clone());
    let h = Harness::new();
    connect(&h, "B", server.port);
    start_transfer(
        &h,
        "B",
        904,
        SftpTransferKind::RemoteCut {
            sources: vec!["/home/dev/group".into()],
            dest_dir: "/home/dev/out".into(),
        },
    );
    wait_event(
        &h.worker,
        10,
        |e| matches!(e, SshEvent::SftpTransferConflict { transfer_id, .. } if *transfer_id == 904),
    );
    fs.lock().unwrap().add_file(late, b"new", 0o600);
    assert!(h.worker.send(SshCommand::SftpConflictDecision {
        transfer_id: 904,
        resolution: SftpConflictResolution::Overwrite
    }));
    let _ = collect_finish(&h, 904);
    assert_eq!(
        fs.lock().unwrap().file_data(late),
        Some(b"new".to_vec()),
        "未计划的新文件绝不能被删除"
    );
}
