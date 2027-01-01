mod b02_support;

use b02_support::{ExecResponder, ExecResponseSpec, ServerConfig, TestSshServer};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use termpier::model::AuthMethod;
use termpier::monitor::*;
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

fn connect(h: &Harness, host_id: &str, port: u16, generation: u64) {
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
        initial_terminal_id: "t1".into(),
        request_id: 1,
        cols: 80,
        rows: 24,
    }));
    let prompt = wait_event(&h.worker, 5, |event| {
        matches!(
            event,
            SshEvent::HostKeyPrompt { host_id: id, generation: g, .. }
                if id == host_id && *g == generation
        )
    });
    if let SshEvent::HostKeyPrompt { prompt_id, .. } = prompt {
        assert!(h.worker.send(SshCommand::HostKeyDecision {
            host_id: host_id.into(),
            generation,
            prompt_id,
            accept: true,
        }));
    }
    wait_event(
        &h.worker,
        10,
        |event| matches!(event, SshEvent::TerminalOpened { host_id: id, terminal_id, .. } if id == host_id && terminal_id == "t1"),
    );
}

fn open_terminal(h: &Harness, host_id: &str, generation: u64, tid: &str, request_id: u64) {
    assert!(h.worker.send(SshCommand::OpenTerminal {
        host_id: host_id.into(),
        generation,
        terminal_id: tid.into(),
        request_id,
        cols: 80,
        rows: 24,
    }));
    wait_event(
        &h.worker,
        8,
        |event| matches!(event, SshEvent::TerminalOpened { host_id: id, terminal_id, .. } if id == host_id && terminal_id == tid),
    );
}

fn configure(
    h: &Harness,
    host_id: &str,
    generation: u64,
    visible: bool,
    processes: bool,
    containers: bool,
) {
    assert!(h.worker.send(SshCommand::MonitorConfigure {
        host_id: host_id.into(),
        generation,
        visible,
        processes_expanded: processes,
        containers_expanded: containers,
    }));
}

const BOOT: &str = "11111111-2222-3333-4444-555555555555";

fn fast_stdout(work: u64, idle: u64, rx: u64, tx: u64, uptime: &str) -> String {
    format!(
        "#TP_STAT\ncpu  {work} 0 0 {idle} 0 0 0 0 0 0\ncpu0 {work} 0 0 {idle} 0 0 0 0 0 0\n#TP_MEM\nMemTotal: 1000000 kB\nMemAvailable: 400000 kB\nMemFree: 300000 kB\nBuffers: 10000 kB\nCached: 90000 kB\n#TP_NET\nInter-|   Receive                                                |  Transmit\n face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\n  eth0: {rx} 10 0 0 0 0 0 0 {tx} 10 0 0 0 0 0 0\n#TP_UPTIME\n{uptime} 0.0\n#TP_BOOT\n{BOOT}\n#TP_LOAD\n0.10 0.20 0.30 1/100 123\n#TP_CLK\n100\n#TP_END\n"
    )
}

fn proc_stdout(procs: &[(u32, &str, u32, u64, u64, u64, &str)]) -> String {
    // tuple: pid, comm, uid, utime, stime, start, args
    let mut out = String::from("#TP_PS_BEGIN\n");
    for (pid, comm, uid, utime, stime, start, args) in procs {
        let mut tokens = vec!["0".to_string(); 24];
        tokens[0] = "S".to_string();
        tokens[1] = "1".to_string();
        tokens[11] = utime.to_string();
        tokens[12] = stime.to_string();
        tokens[19] = start.to_string();
        tokens[21] = "123".to_string();
        out.push_str(&format!(
            "S\t{pid}\t({comm}) {}\nU\t{pid}\t{uid}\nC\t{pid}\t{args}\n",
            tokens.join(" ")
        ));
    }
    out.push_str("#TP_PS_END\n");
    out
}

fn system_stdout(systemd: &str) -> String {
    format!(
        "#TP_UNAME\nLinux 6.1.0-test x86_64\n#TP_HOST\nedge-test\n#TP_OS\nPRETTY_NAME=\"Alpine Linux 3.20\"\n#TP_BOOT\n{BOOT}\n#TP_UPTIME\n1234.0 1.0\n#TP_DF\nFilesystem 1024-blocks Used Available Capacity Mounted on\n/dev/vda1 1000000 400000 600000 40% /\n#TP_SYSTEMD\n{systemd}\n#TP_END\n"
    )
}

fn containers_stdout(state: &str) -> String {
    let body = match state {
        "normal" => "#TP_DOCKER_BEGIN\nTP_CONTEXT_HOST=unix:///var/run/docker.sock\nabc123def456\tweb\tnginx:latest\trunning\tUp 2 minutes\t0.0.0.0:8080->80/tcp\n#TP_DOCKER_LS_RC=0\n#TP_END\n",
        "empty" => "#TP_DOCKER_BEGIN\nTP_CONTEXT_HOST=unix:///var/run/docker.sock\n#TP_DOCKER_LS_RC=0\n#TP_END\n",
        "missing" => "#TP_DOCKER_BEGIN\nTP_MISSING_DOCKER\n#TP_END\n",
        "permission" => "#TP_DOCKER_BEGIN\nTP_CONTEXT_HOST=unix:///var/run/docker.sock\nGot permission denied while trying to connect to the Docker daemon socket\n#TP_DOCKER_LS_RC=1\n#TP_END\n",
        "remote" => "#TP_DOCKER_BEGIN\nTP_CONTEXT_HOST=tcp://10.0.0.5:2375\nTP_DOCKER_REMOTE_CONTEXT\n#TP_END\n",
        "unknown" => "#TP_DOCKER_BEGIN\nTP_CONTEXT_HOST=\nTP_DOCKER_CONTEXT_UNKNOWN\n#TP_END\n",
        _ => "#TP_DOCKER_BEGIN\n#TP_END\n",
    };
    body.to_string()
}

fn containers_state_name(data: &MonitorContainersData) -> &'static str {
    match data.availability {
        DockerAvailability::Ok => "normal",
        DockerAvailability::Empty => "empty",
        DockerAvailability::MissingComponent => "missing",
        DockerAvailability::PermissionDenied => "permission",
        DockerAvailability::RemoteContext => "remote",
        DockerAvailability::Error => "error",
    }
}

fn responder(
    fast_calls: Arc<AtomicUsize>,
    signal_calls: Arc<AtomicUsize>,
    docker_state: &'static str,
) -> ExecResponder {
    ExecResponder::new(move |cmd| {
        if cmd == CMD_FAST || cmd.contains("#TP_STAT") {
            let n = fast_calls.fetch_add(1, Ordering::SeqCst);
            let out = if n == 0 {
                fast_stdout(100, 300, 1000, 2000, "100.0")
            } else {
                fast_stdout(200, 400, 4000, 5000, "103.0")
            };
            ExecResponseSpec::stdout(out)
        } else if cmd == CMD_PROCESSES || cmd.contains("#TP_PS_BEGIN") {
            ExecResponseSpec::stdout(proc_stdout(&[
                (42, "sleep", 1000, 10, 5, 777, "sleep 30"),
                (43, "worker", 1000, 30, 5, 888, "worker --serve"),
            ]))
        } else if cmd == CMD_SYSTEM || cmd.contains("#TP_UNAME") {
            ExecResponseSpec::stdout(system_stdout(
                "TP_SYSTEMD=yes\nssh.service loaded active running OpenSSH server\nTP_SYSTEMD_RC=0",
            ))
        } else if cmd == CMD_CONTAINERS || cmd.contains("docker container ls") {
            ExecResponseSpec::stdout(containers_stdout(docker_state))
        } else if cmd == CMD_DOCKER_STATS || cmd.contains("docker stats") {
            ExecResponseSpec::stdout(
                "abc123def456\tweb\t1.25%\t12MiB / 1GiB\t1.17%\t1kB / 2kB\t0B / 0B\nTP_DOCKER_STATS_RC=0\n",
            )
        } else if cmd.contains("TP_SIGNAL_SENT") && cmd.contains("pidfd_send_signal") {
            let n = signal_calls.fetch_add(1, Ordering::SeqCst);
            let out = match n {
                0 => "TP_SIGNAL_SENT pidfd\n",
                1 => "TP_SIGNAL_PERMISSION_DENIED\n",
                2 => "TP_SIGNAL_IDENTITY_MISMATCH\n",
                _ => "TP_SIGNAL_ALREADY_EXITED\n",
            };
            ExecResponseSpec::stdout(out)
        } else if cmd.contains("docker logs") {
            ExecResponseSpec {
                chunks: (0..20)
                    .map(|i| format!("2026-01-01T00:00:{:02}Z line-{i}\n", i))
                    .collect(),
                exit_status: None,
                chunk_delay_ms: 25,
                linger_ms: 1500,
                ..ExecResponseSpec::default()
            }
        } else if cmd.contains("journalctl") {
            ExecResponseSpec::stdout("2026-01-01T00:00:00Z ssh.service started\n")
        } else {
            ExecResponseSpec::exit(127, "unexpected test exec command")
        }
    })
}

fn out(stdout: impl Into<String>) -> ExecOutput {
    ExecOutput {
        stdout: stdout.into(),
        stderr: String::new(),
        exit_status: Some(0),
        truncated: false,
    }
}

#[test]
fn fast_first_sample_waits_then_diffs_cpu_and_net_and_resets_on_counter_or_boot_change() {
    let first = out(fast_stdout(100, 300, 1000, 2000, "100.0"));
    let (c0, deg) = parse_fast(&first).unwrap();
    assert!(deg.is_empty(), "{deg:?}");
    assert_eq!(c0.memory_total_kb, 1_000_000);
    assert_eq!(c0.memory_used_kb, 600_000);
    let (d0, waiting) = build_fast_diff(None, &c0, 0);
    assert!(waiting);
    assert!(d0.cpu_percent.is_none());
    assert!(d0.cpu_waiting);
    assert!(d0.net_rx_bps.is_none());
    assert!(d0.net_waiting);
    assert!(d0.memory_percent > 59.9 && d0.memory_percent < 60.1);

    let second = out(fast_stdout(200, 400, 4000, 5000, "103.0"));
    let (c1, deg) = parse_fast(&second).unwrap();
    assert!(deg.is_empty(), "{deg:?}");
    let (d1, waiting) = build_fast_diff(Some(&c0), &c1, 3000);
    assert!(!waiting);
    assert!(
        (d1.cpu_percent.unwrap() - 50.0).abs() < 0.01,
        "{:?}",
        d1.cpu_percent
    );
    assert!(!d1.cpu_waiting);
    assert_eq!(d1.cpu_count, 1);
    let rx = d1.net_rx_bps.unwrap();
    let tx = d1.net_tx_bps.unwrap();
    assert!((900.0..=1100.0).contains(&rx), "rx {rx}");
    assert!((900.0..=1100.0).contains(&tx), "tx {tx}");
    assert!(d1.net[0].rx_bps.is_some());
    assert_eq!(d1.net[0].rx_bytes, 4000);

    // Boot identifier change and lower counters invalidate the delta and wait again.
    let rebooted =
        out(fast_stdout(10, 20, 10, 20, "1.0")
            .replace(BOOT, "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"));
    let (c2, _) = parse_fast(&rebooted).unwrap();
    let (d2, waiting) = build_fast_diff(Some(&c1), &c2, 3000);
    assert!(waiting);
    assert!(d2.cpu_percent.is_none());
    assert!(d2.net_rx_bps.is_none());
    let lower = out(fast_stdout(50, 60, 100, 200, "104.0"));
    let (c3, _) = parse_fast(&lower).unwrap();
    let (d3, waiting) = build_fast_diff(Some(&c1), &c3, 3000);
    assert!(waiting || d3.cpu_percent.is_none());
    assert!(d3.net_rx_bps.is_none());
}

#[test]
fn fast_missing_sections_degrade_and_missing_core_metrics_fail_cleanly() {
    let base = fast_stdout(100, 300, 1, 2, "10.0");
    let net_body = base
        .split("#TP_NET\n")
        .nth(1)
        .unwrap()
        .split("#TP_UPTIME")
        .next()
        .unwrap()
        .to_string();
    let missing_net = out(base.replace(net_body.as_str(), "!MISS:/proc/net/dev\n"));
    let (c, deg) = parse_fast(&missing_net).unwrap();
    assert!(deg.iter().any(|d| d.contains("/proc/net/dev")), "{deg:?}");
    assert!(c.net.is_empty());
    let missing_mem = out("#TP_STAT\ncpu  1 0 0 1\n#TP_MEM\n!MISS:/proc/meminfo\n#TP_END\n");
    assert!(parse_fast(&missing_mem).unwrap_err().contains("meminfo"));
    let missing_stat = out("#TP_STAT\n!MISS:/proc/stat\n#TP_END\n");
    assert!(parse_fast(&missing_stat)
        .unwrap_err()
        .contains("/proc/stat"));
}

#[test]
fn process_parser_records_identity_fields_and_single_core_cpu_basis() {
    let first = out(proc_stdout(&[
        (42, "sleep", 1000, 10, 5, 777, "sleep 30"),
        (43, "worker", 1001, 3, 4, 888, "worker"),
    ]));
    let raw0 = parse_processes(&first, Some(BOOT)).unwrap();
    assert_eq!(raw0.processes.len(), 2);
    let p42 = raw0.processes.iter().find(|p| p.pid == 42).unwrap();
    assert_eq!(p42.name, "sleep");
    assert_eq!(p42.uid, 1000);
    assert_eq!(p42.ppid, 1);
    assert_eq!(p42.utime_ticks, 10);
    assert_eq!(p42.stime_ticks, 5);
    assert_eq!(p42.start_ticks, 777);
    assert_eq!(p42.args, "sleep 30");
    let (procs0, waiting) = diff_processes(None, &raw0, 0, 100);
    assert!(waiting);
    assert!(procs0.iter().all(|p| p.cpu_single_percent.is_none()));

    let second = out(proc_stdout(&[
        (42, "sleep", 1000, 35, 10, 777, "sleep 30"),
        (43, "worker", 1001, 3, 4, 888, "worker"),
    ]));
    let raw1 = parse_processes(&second, Some(BOOT)).unwrap();
    let (procs1, waiting) = diff_processes(Some(&raw0), &raw1, 1000, 100);
    assert!(!waiting);
    let p42 = procs1.iter().find(|p| p.pid == 42).unwrap();
    // 30 ticks over 1s * 100 ticks/s = 30% on a single-core basis.
    assert!(
        (p42.cpu_single_percent.unwrap() - 30.0).abs() < 0.01,
        "{:?}",
        p42.cpu_single_percent
    );
    assert!(
        procs1
            .iter()
            .find(|p| p.pid == 43)
            .unwrap()
            .cpu_single_percent
            .unwrap()
            .abs()
            < 0.01
    );

    let mut rebooted = raw1.clone();
    rebooted.boot_id = "new-boot-id".to_string();
    let (procs2, waiting) = diff_processes(Some(&raw1), &rebooted, 1000, 100);
    assert!(waiting);
    assert!(procs2.iter().all(|p| p.cpu_single_percent.is_none()));
    assert_eq!(raw0.processes[0].uid.max(42), 1000);
}

#[test]
fn distribution_version_falls_back_to_version_id_not_kernel() {
    for (fields, expected) in [
        ("NAME=Alpine\nVERSION_ID=3.20", "Alpine 3.20"),
        ("PRETTY_NAME=Alpine\nVERSION_ID=3.20", "Alpine 3.20"),
        ("PRETTY_NAME=Alpine 3.20\nVERSION_ID=3.20", "Alpine 3.20"),
        ("NAME=Alpine", "Alpine"),
    ] {
        let sample = system_stdout("").replace("PRETTY_NAME=\"Alpine Linux 3.20\"", fields);
        let (data, _) = parse_system(&out(sample)).unwrap();
        assert_eq!(data.os, expected);
    }
}

#[test]
fn docker_systemd_normal_empty_missing_permission_remote_and_non_systemd_are_distinct() {
    for (input, expected) in [
        ("normal", "normal"),
        ("empty", "empty"),
        ("missing", "missing"),
        ("permission", "permission"),
        ("remote", "remote"),
        ("unknown", "error"),
    ] {
        let (data, _) = parse_containers(&out(containers_stdout(input))).unwrap();
        assert_eq!(containers_state_name(&data), expected, "input={input}");
        if expected == "remote" {
            assert!(data.context.as_deref().unwrap().contains("10.0.0.5"));
            assert!(data.containers.is_empty());
        }
    }
    let (normal, _) = parse_containers(&out(containers_stdout("normal"))).unwrap();
    assert_eq!(normal.containers[0].id, "abc123def456");
    assert_eq!(normal.containers[0].name, "web");
    assert_eq!(normal.containers[0].state, "running");
    assert!(normal.context.as_deref().unwrap().starts_with("unix://"));

    let cases = [
        ("TP_SYSTEMD=no", ServiceAvailability::NotSystemd),
        (
            "TP_SYSTEMD=yes\nTP_MISSING_SYSTEMCTL",
            ServiceAvailability::MissingComponent,
        ),
        (
            "TP_SYSTEMD=yes\npermission denied\nTP_SYSTEMD_RC=1",
            ServiceAvailability::PermissionDenied,
        ),
        (
            "TP_SYSTEMD=yes\nTP_SYSTEMD_RC=0",
            ServiceAvailability::Empty,
        ),
        (
            "TP_SYSTEMD=yes\nssh.service loaded active running OpenSSH server\nTP_SYSTEMD_RC=0",
            ServiceAvailability::Ok,
        ),
    ];
    for (section, expected) in cases {
        let (data, _) = parse_system(&out(system_stdout(section))).unwrap();
        assert_eq!(data.services.availability, expected, "section={section}");
        assert_eq!(data.hostname, "edge-test");
        assert_eq!(data.disks.len(), 1);
        assert_eq!(data.disks[0].mount, "/");
        assert_eq!(data.disks[0].use_percent, 40);
        if expected == ServiceAvailability::Ok {
            assert_eq!(data.services.units[0].name, "ssh.service");
            assert_eq!(data.services.units[0].active, "active");
        }
    }
    let stats = parse_docker_stats(&out(
        "abc123def456\t/web\t1.25%\t12MiB / 1GiB\t1.17%\t1kB / 2kB\t0B / 0B\nTP_DOCKER_STATS_RC=0\n",
    ))
    .unwrap();
    assert_eq!(stats.len(), 1);
    assert_eq!(stats[0].name, "web");
    assert!((stats[0].cpu_percent - 1.25).abs() < 0.01);
    assert!((stats[0].mem_percent - 1.17).abs() < 0.01);
}

#[test]
fn signal_and_log_commands_validate_all_inputs_and_never_sudo_or_shell_fallback() {
    let identity = ProcessIdentity {
        boot_id: BOOT.into(),
        pid: 4242,
        uid: 1000,
        start_ticks: 777,
    };
    validate_process_identity(&identity).unwrap();
    let term = build_signal_command(&identity, ProcessSignalAction::Term).unwrap();
    let kill = build_signal_command(&identity, ProcessSignalAction::Kill).unwrap();
    assert!(term.contains("pidfd_send_signal"));
    assert!(term.contains("pidfd_open"));
    assert!(term.contains("TP_SIGNAL_UNSUPPORTED"));
    assert!(term.ends_with(" 4242 1000 777 11111111-2222-3333-4444-555555555555 15"));
    assert!(kill.ends_with(" 9"));
    assert!(!term.contains("sudo"));
    assert!(!term.contains("kill -"));
    assert!(!term.contains("os.kill("));
    for bad in [
        ProcessIdentity {
            pid: 0,
            ..identity.clone()
        },
        ProcessIdentity {
            pid: 4_194_305,
            ..identity.clone()
        },
        ProcessIdentity {
            start_ticks: 0,
            ..identity.clone()
        },
        ProcessIdentity {
            boot_id: String::new(),
            ..identity.clone()
        },
        ProcessIdentity {
            boot_id: "abc; rm -rf /".into(),
            ..identity.clone()
        },
    ] {
        assert!(build_signal_command(&bad, ProcessSignalAction::Term).is_err());
    }

    let outcomes = [
        ("TP_SIGNAL_SENT pidfd\n", ProcessSignalOutcome::Accepted),
        (
            "TP_SIGNAL_ALREADY_EXITED\n",
            ProcessSignalOutcome::AlreadyExited,
        ),
        (
            "TP_SIGNAL_PERMISSION_DENIED\n",
            ProcessSignalOutcome::PermissionDenied,
        ),
        (
            "TP_SIGNAL_IDENTITY_MISMATCH\n",
            ProcessSignalOutcome::IdentityMismatch,
        ),
        (
            "TP_SIGNAL_BOOT_CHANGED\n",
            ProcessSignalOutcome::BootChanged,
        ),
        ("TP_SIGNAL_UNSUPPORTED\n", ProcessSignalOutcome::Unsupported),
        ("TP_SIGNAL_ERROR send:bad\n", ProcessSignalOutcome::Error),
    ];
    for (text, expected) in outcomes {
        let (actual, _) = parse_signal_output(&out(text));
        assert_eq!(actual, expected, "{text}");
    }
    assert_eq!(
        parse_signal_output(&out("TP_SIGNAL_SENT pidfd\n")).0,
        ProcessSignalOutcome::Accepted
    );

    let docker_log = build_log_command(&MonitorLogSource::DockerContainer {
        id: "abc123".into(),
    })
    .unwrap();
    assert!(docker_log.contains("docker logs --follow --tail 100 --timestamps -- abc123"));
    assert!(docker_log.contains("TP_DOCKER_REMOTE_CONTEXT"));
    assert!(docker_log.contains("TP_DOCKER_CONTEXT_UNKNOWN"));
    assert!(!docker_log.contains("sudo"));
    let unit_log = build_log_command(&MonitorLogSource::SystemdUnit {
        unit: "ssh.service".into(),
    })
    .unwrap();
    assert!(unit_log.contains("journalctl --follow --no-pager -n 100 --unit=ssh.service"));
    assert!(unit_log.contains("TP_SYSTEMD=no"));
    assert!(!unit_log.contains("sudo"));
    assert!(build_log_command(&MonitorLogSource::DockerContainer { id: "-bad".into() }).is_err());
    assert!(build_log_command(&MonitorLogSource::DockerContainer { id: "x;id".into() }).is_err());
    assert!(build_log_command(&MonitorLogSource::SystemdUnit {
        unit: "ssh.service;id".into()
    })
    .is_err());
    assert!(build_log_command(&MonitorLogSource::SystemdUnit {
        unit: "--all".into()
    })
    .is_err());

    assert!(CMD_FAST.contains("/proc/stat") && !CMD_FAST.contains("sudo"));
    assert!(CMD_PROCESSES.contains("#TP_PS_BEGIN") && !CMD_PROCESSES.contains("sudo"));
    assert!(CMD_SYSTEM.contains("systemctl list-units") && !CMD_SYSTEM.contains("sudo"));
    assert!(CMD_CONTAINERS.contains("docker container ls") && !CMD_CONTAINERS.contains("sudo"));
}

#[test]
fn same_workspace_four_terminals_share_one_exec_monitor_group_and_never_inject_shell_input() {
    let fast_calls = Arc::new(AtomicUsize::new(0));
    let signal_calls = Arc::new(AtomicUsize::new(0));
    let server = TestSshServer::start(ServerConfig {
        exec_responder: Some(responder(fast_calls.clone(), signal_calls, "normal")),
        ..Default::default()
    });
    let h = Harness::new();
    let host = "monitor-shared";
    connect(&h, host, server.port, 1);
    open_terminal(&h, host, 1, "t2", 2);
    open_terminal(&h, host, 1, "t3", 3);
    open_terminal(&h, host, 1, "t4", 4);
    assert!(server.snapshot().raw_inputs.values().all(|v| v.is_empty()));
    configure(&h, host, 1, true, false, false);

    let first = wait_event(
        &h.worker,
        8,
        |e| matches!(e, SshEvent::MonitorFast { host_id, generation, .. } if host_id == host && *generation == 1),
    );
    let SshEvent::MonitorFast { state, data, .. } = first else {
        unreachable!()
    };
    assert!(state.ok, "{state:?}");
    assert_eq!(state.degradations.len(), 0);
    let d0 = data.unwrap();
    assert!(d0.cpu_waiting && d0.cpu_percent.is_none());

    let system = wait_event(
        &h.worker,
        8,
        |e| matches!(e, SshEvent::MonitorSystem { host_id, generation, .. } if host_id == host && *generation == 1),
    );
    let SshEvent::MonitorSystem { state, data, .. } = system else {
        unreachable!()
    };
    assert!(state.ok, "{state:?}");
    let sys = data.unwrap();
    assert_eq!(sys.hostname, "edge-test");
    assert_eq!(sys.services.availability, ServiceAvailability::Ok);

    let second = wait_event(
        &h.worker,
        8,
        |e| matches!(e, SshEvent::MonitorFast { state, data, .. } if state.ok && data.as_ref().is_some_and(|d| d.cpu_percent.is_some())),
    );
    let SshEvent::MonitorFast { data, .. } = second else {
        unreachable!()
    };
    let d1 = data.unwrap();
    assert!(
        (d1.cpu_percent.unwrap() - 50.0).abs() < 0.1,
        "{:?}",
        d1.cpu_percent
    );
    let rx = d1.net_rx_bps.unwrap();
    assert!((900.0..=1100.0).contains(&rx), "rx {rx}");
    let tx = d1.net_tx_bps.unwrap();
    assert!((900.0..=1100.0).contains(&tx), "tx {tx}");

    // Four terminals still share one sampling group: only ~2 fast samples for
    // the first 3.5s+ window, not 4x8=32 exec calls. No process tabs/container
    // tabs are expanded, so those detailed queries must not have run.
    let snap = server.snapshot();
    assert_eq!(snap.auth_successes, 1, "monitor never re-authenticates");
    assert!(
        fast_calls.load(Ordering::SeqCst) >= 2 && fast_calls.load(Ordering::SeqCst) <= 4,
        "fast calls {}",
        fast_calls.load(Ordering::SeqCst)
    );
    assert_eq!(snap.exec_requests, snap.exec_commands.len());
    assert!(
        snap.exec_commands
            .iter()
            .all(|c| c == CMD_FAST || c == CMD_SYSTEM),
        "{:?}",
        snap.exec_commands
    );
    assert!(!snap
        .exec_commands
        .iter()
        .any(|c| c.contains("#TP_PS_BEGIN") || c.contains("docker container ls")));
    assert!(
        snap.raw_inputs.values().all(|v| v.is_empty()),
        "monitor commands must never be injected into any terminal: {:?}",
        snap.raw_inputs
    );

    // The terminal stays fully interactive while monitoring runs.
    assert!(h.worker.send(SshCommand::Input {
        host_id: host.into(),
        generation: 1,
        terminal_id: "t1".into(),
        request_id: 10,
        data: b"pwd\n".to_vec(),
    }));
    let started = Instant::now();
    let mut terminal_text = Vec::new();
    while started.elapsed() < Duration::from_secs(4) {
        while let Some(event) = h.worker.try_recv() {
            if let SshEvent::Output {
                terminal_id, data, ..
            } = event
            {
                if terminal_id == "t1" {
                    terminal_text.extend_from_slice(&data);
                }
            }
        }
        if String::from_utf8_lossy(&terminal_text).contains("/home/test") {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(String::from_utf8_lossy(&terminal_text).contains("/home/test"));
    let snap = server.snapshot();
    assert_eq!(
        snap.raw_inputs.get(&0).map(|v| v.as_slice()),
        Some(&b"pwd\n"[..])
    );
    assert!(
        snap.raw_inputs
            .values()
            .all(|v| !String::from_utf8_lossy(v).contains("/proc/")),
        "no monitor script leaked into shell input"
    );
}

#[test]
fn hiding_stops_sampling_and_expansion_controls_only_detail_queries() {
    let fast_calls = Arc::new(AtomicUsize::new(0));
    let signal_calls = Arc::new(AtomicUsize::new(0));
    let server = TestSshServer::start(ServerConfig {
        exec_responder: Some(responder(fast_calls, signal_calls, "normal")),
        ..Default::default()
    });
    let h = Harness::new();
    let host = "monitor-visibility";
    connect(&h, host, server.port, 1);
    configure(&h, host, 1, true, false, false);
    wait_event(
        &h.worker,
        8,
        |e| matches!(e, SshEvent::MonitorFast { state, .. } if state.ok),
    );
    // Let the initial System sample finish as well.
    wait_event(
        &h.worker,
        8,
        |e| matches!(e, SshEvent::MonitorSystem { state, .. } if state.ok),
    );
    let snap = server.snapshot();
    assert!(
        snap.exec_commands
            .iter()
            .all(|c| c == CMD_FAST || c == CMD_SYSTEM),
        "without expanded tabs no process/container query is allowed: {:?}",
        snap.exec_commands
    );
    assert!(!snap
        .exec_commands
        .iter()
        .any(|c| c.contains("#TP_PS_BEGIN")));
    assert!(!snap
        .exec_commands
        .iter()
        .any(|c| c.contains("docker container ls")));

    configure(&h, host, 1, false, false, false);
    // Let any already in-flight exec settle, then verify stopping.
    std::thread::sleep(Duration::from_millis(350));
    let stopped_at = server.snapshot().exec_requests;
    std::thread::sleep(Duration::from_millis(3400));
    assert_eq!(
        server.snapshot().exec_requests,
        stopped_at,
        "hidden panel must stop new sampling (no background exec growth)"
    );
    while h.worker.try_recv().is_some() {}
    configure(&h, host, 1, true, true, false);
    wait_event(
        &h.worker,
        8,
        |e| matches!(e, SshEvent::MonitorProcesses { state, .. } if state.ok),
    );
    let snap = server.snapshot();
    assert!(snap.exec_commands.iter().any(|c| c == CMD_PROCESSES));
    assert!(!snap
        .exec_commands
        .iter()
        .any(|c| c.contains("docker container ls")));
    assert!(snap.raw_inputs.values().all(|v| v.is_empty()));

    // Collapsing the process list stops its 5s detail query without stopping
    // the 3s resource query or the terminal.
    configure(&h, host, 1, true, false, false);
    std::thread::sleep(Duration::from_millis(300));
    let ps_stopped_at = server
        .snapshot()
        .exec_commands
        .iter()
        .filter(|c| *c == CMD_PROCESSES)
        .count();
    std::thread::sleep(Duration::from_millis(5300));
    let ps_after = server
        .snapshot()
        .exec_commands
        .iter()
        .filter(|c| *c == CMD_PROCESSES)
        .count();
    assert_eq!(
        ps_after, ps_stopped_at,
        "collapsed process tab must stop 5s queries"
    );
    let fast_after = server
        .snapshot()
        .exec_commands
        .iter()
        .filter(|c| *c == CMD_FAST)
        .count();
    assert!(
        fast_after >= 3,
        "fast 3s sampling remains active: {fast_after}"
    );
}

#[test]
fn consecutive_failures_back_off_and_keep_the_terminal_working() {
    let fast_calls = Arc::new(AtomicUsize::new(0));
    let calls_for_responder = Arc::clone(&fast_calls);
    let server = TestSshServer::start(ServerConfig {
        exec_responder: Some(ExecResponder::new(move |cmd| {
            if cmd == CMD_FAST {
                calls_for_responder.fetch_add(1, Ordering::SeqCst);
                ExecResponseSpec {
                    stderr: "permission denied reading /proc/stat".to_string(),
                    exit_status: Some(1),
                    ..ExecResponseSpec::default()
                }
            } else if cmd == CMD_SYSTEM {
                ExecResponseSpec::stdout(system_stdout("TP_SYSTEMD=no"))
            } else {
                ExecResponseSpec::exit(127, "unexpected")
            }
        })),
        ..Default::default()
    });
    let h = Harness::new();
    let host = "monitor-backoff";
    connect(&h, host, server.port, 1);
    configure(&h, host, 1, true, false, false);
    let first = wait_event(&h.worker, 8, |e| matches!(e, SshEvent::MonitorFast { .. }));
    let SshEvent::MonitorFast { state, data, .. } = first else {
        unreachable!()
    };
    assert!(!state.ok);
    assert!(data.is_none());
    assert!(
        state
            .error
            .as_deref()
            .unwrap()
            .contains("permission denied"),
        "{:?}",
        state.error
    );
    let retry1 = state.retry_after_ms.unwrap();
    assert!((2900..=3300).contains(&retry1), "first backoff {retry1}");
    assert_eq!(fast_calls.load(Ordering::SeqCst), 1);

    // Terminal is independent even while the monitor is failing/backing off.
    assert!(h.worker.send(SshCommand::Input {
        host_id: host.into(),
        generation: 1,
        terminal_id: "t1".into(),
        request_id: 11,
        data: b"pwd\n".to_vec(),
    }));
    let started = Instant::now();
    let mut terminal_text = Vec::new();
    while started.elapsed() < Duration::from_secs(3) {
        while let Some(event) = h.worker.try_recv() {
            if let SshEvent::Output {
                terminal_id, data, ..
            } = event
            {
                if terminal_id == "t1" {
                    terminal_text.extend_from_slice(&data);
                }
            }
        }
        if String::from_utf8_lossy(&terminal_text).contains("/home/test") {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(String::from_utf8_lossy(&terminal_text).contains("/home/test"));

    let second = wait_event(
        &h.worker,
        8,
        |e| matches!(e, SshEvent::MonitorFast { .. } if !state_ok(e)),
    );
    let SshEvent::MonitorFast { state, .. } = second else {
        unreachable!()
    };
    let retry2 = state.retry_after_ms.unwrap();
    assert!(
        (5500..=6400).contains(&retry2),
        "second consecutive backoff {retry2}"
    );
    assert!(fast_calls.load(Ordering::SeqCst) >= 2);
    assert_eq!(server.snapshot().auth_successes, 1);
}

fn state_ok(event: &SshEvent) -> bool {
    matches!(event, SshEvent::MonitorFast { state, .. } if state.ok)
}

#[test]
fn monitor_timeout_is_bounded_reported_and_does_not_freeze_the_terminal() {
    let server = TestSshServer::start(ServerConfig {
        exec_responder: Some(ExecResponder::new(|cmd| {
            if cmd == CMD_FAST || cmd == CMD_SYSTEM {
                ExecResponseSpec::stdout(if cmd == CMD_FAST {
                    fast_stdout(1, 1, 1, 1, "10.0")
                } else {
                    system_stdout("TP_SYSTEMD=no")
                })
            } else if cmd == CMD_PROCESSES {
                ExecResponseSpec {
                    initial_delay_ms: 12_000,
                    chunks: vec![proc_stdout(&[(42, "slow", 1000, 1, 1, 777, "slow")])],
                    exit_status: Some(0),
                    ..ExecResponseSpec::default()
                }
            } else {
                ExecResponseSpec::exit(127, "unexpected")
            }
        })),
        ..Default::default()
    });
    let h = Harness::new();
    let host = "monitor-timeout";
    connect(&h, host, server.port, 1);
    configure(&h, host, 1, true, true, false);
    // While one exec is waiting for the 8s timeout, user input must still flow.
    std::thread::sleep(Duration::from_millis(350));
    assert!(h.worker.send(SshCommand::Input {
        host_id: host.into(),
        generation: 1,
        terminal_id: "t1".into(),
        request_id: 12,
        data: b"pwd\n".to_vec(),
    }));
    let started = Instant::now();
    let mut terminal_text = Vec::new();
    while started.elapsed() < Duration::from_secs(3) {
        while let Some(event) = h.worker.try_recv() {
            if let SshEvent::Output {
                terminal_id, data, ..
            } = event
            {
                if terminal_id == "t1" {
                    terminal_text.extend_from_slice(&data);
                }
            }
        }
        if String::from_utf8_lossy(&terminal_text).contains("/home/test") {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(String::from_utf8_lossy(&terminal_text).contains("/home/test"));
    let event = wait_event(&h.worker, 12, |e| {
        matches!(e, SshEvent::MonitorProcesses { .. })
    });
    let SshEvent::MonitorProcesses { state, data, .. } = event else {
        unreachable!()
    };
    assert!(!state.ok);
    assert!(data.is_none());
    assert!(
        state.error.as_deref().unwrap().contains("超时"),
        "{:?}",
        state.error
    );
    let retry = state.retry_after_ms.unwrap();
    assert!(
        (4900..=6200).contains(&retry),
        "process timeout backoff {retry}"
    );
    // Still no shell command bytes; timeout only touched its own exec channel.
    assert!(server.snapshot().raw_inputs.get(&0).map(|v| v.as_slice()) == Some(&b"pwd\n"[..]));
}

#[test]
fn oversized_exec_output_is_capped_marked_truncated_and_does_not_block_other_samples() {
    let server = TestSshServer::start(ServerConfig {
        exec_responder: Some(ExecResponder::new(|cmd| {
            if cmd == CMD_FAST {
                let mut giant = fast_stdout(100, 300, 1000, 2000, "10.0");
                giant.push_str(&"X".repeat(MONITOR_MAX_OUTPUT + 64 * 1024));
                ExecResponseSpec::stdout(giant)
            } else if cmd == CMD_SYSTEM {
                ExecResponseSpec::stdout(system_stdout("TP_SYSTEMD=no"))
            } else {
                ExecResponseSpec::exit(127, "unexpected")
            }
        })),
        ..Default::default()
    });
    let h = Harness::new();
    let host = "monitor-cap";
    connect(&h, host, server.port, 1);
    configure(&h, host, 1, true, false, false);
    let event = wait_event(&h.worker, 7, |e| matches!(e, SshEvent::MonitorFast { .. }));
    let SshEvent::MonitorFast { state, data, .. } = event else {
        unreachable!()
    };
    assert!(state.ok, "partial valid frame remains usable: {state:?}");
    assert!(
        state.degradations.iter().any(|d| d.contains("截断")),
        "{:?}",
        state.degradations
    );
    let d = data.unwrap();
    assert_eq!(d.memory_total_kb, 1_000_000);
    let event = wait_event(&h.worker, 5, |e| {
        matches!(e, SshEvent::MonitorSystem { .. })
    });
    assert!(matches!(event, SshEvent::MonitorSystem { state, .. } if state.ok));
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(3) {
        if server
            .snapshot()
            .exec_commands
            .iter()
            .filter(|c| *c == CMD_FAST)
            .count()
            >= 2
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        server
            .snapshot()
            .exec_commands
            .iter()
            .filter(|c| *c == CMD_FAST)
            .count()
            >= 2,
        "cap must not wedge the scheduler"
    );
    assert_eq!(server.snapshot().auth_successes, 1);
}

fn signal_identity(pid: u32, uid: u32, start: u64) -> ProcessIdentity {
    ProcessIdentity {
        boot_id: BOOT.into(),
        pid,
        uid,
        start_ticks: start,
    }
}

fn send_signal(
    h: &Harness,
    host: &str,
    request_id: u64,
    identity: ProcessIdentity,
    action: ProcessSignalAction,
) {
    assert!(h.worker.send(SshCommand::MonitorSignal {
        host_id: host.into(),
        generation: 1,
        request_id,
        action,
        identity,
    }));
}

fn wait_signal(
    worker: &SshWorker,
    request_id: u64,
) -> (ProcessSignalOutcome, String, ProcessSignalAction) {
    let event = wait_event(
        worker,
        8,
        |e| matches!(e, SshEvent::MonitorSignalResult { request_id: r, .. } if *r == request_id),
    );
    let SshEvent::MonitorSignalResult {
        outcome,
        message,
        action,
        ..
    } = event
    else {
        unreachable!()
    };
    (outcome, message, action)
}

#[test]
fn four_process_classes_use_pidfd_with_default_term_separate_kill_and_no_fallback() {
    let commands: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&commands);
    let server = TestSshServer::start(ServerConfig {
        exec_responder: Some(ExecResponder::new(move |cmd| {
            if cmd.contains("pidfd_send_signal") {
                recorded.lock().unwrap().push(cmd.to_string());
                let tail: Vec<&str> = cmd.split_whitespace().rev().take(5).collect();
                // reversed tail: signal, boot_id, start_ticks, uid, pid
                let sig = tail[0];
                let pid = tail[4].parse::<u32>().unwrap_or(0);
                let out = match (pid, sig) {
                    (101, _) => "TP_SIGNAL_SENT pidfd\n", // exits normally
                    (110, "15") | (110, "9") => "TP_SIGNAL_SENT pidfd\n", // ignores TERM; KILL only after explicit confirm
                    (102, _) => "TP_SIGNAL_PERMISSION_DENIED\n",          // no permission
                    (103, _) => "TP_SIGNAL_IDENTITY_MISMATCH\n", // PID reused / changed identity
                    (104, _) => "TP_SIGNAL_ALREADY_EXITED\n",
                    (105, _) => "TP_SIGNAL_UNSUPPORTED\n",
                    (106, _) => "TP_SIGNAL_BOOT_CHANGED\n",
                    (107, _) => "TP_SIGNAL_ERROR send:EPERM\n",
                    _ => "TP_SIGNAL_ERROR unexpected\n",
                };
                ExecResponseSpec::stdout(out)
            } else {
                ExecResponseSpec::exit(127, "unexpected exec")
            }
        })),
        ..Default::default()
    });
    let h = Harness::new();
    let host = "signal-four";
    connect(&h, host, server.port, 1);

    // Normal exit path.
    send_signal(
        &h,
        host,
        100,
        signal_identity(101, 1000, 7001),
        ProcessSignalAction::Term,
    );
    let (outcome, message, action) = wait_signal(&h.worker, 100);
    assert_eq!(outcome, ProcessSignalOutcome::Accepted, "{message}");
    assert_eq!(action, ProcessSignalAction::Term);
    let first = commands.lock().unwrap().last().cloned().unwrap();
    assert!(
        first.ends_with(" 101 1000 7001 11111111-2222-3333-4444-555555555555 15"),
        "{first}"
    );
    assert!(first.contains("pidfd_open") && first.contains("pidfd_send_signal"));
    assert!(
        first.contains("TP_SIGNAL_UNSUPPORTED"),
        "no python3/pidfd path must refuse fallback"
    );
    assert!(!first.contains("sudo") && !first.contains("kill -") && !first.contains("os.kill("));

    // Refuses TERM: only TERM is sent; no automatic KILL follows.
    send_signal(
        &h,
        host,
        101,
        signal_identity(110, 1000, 7010),
        ProcessSignalAction::Term,
    );
    assert_eq!(
        wait_signal(&h.worker, 101).0,
        ProcessSignalOutcome::Accepted
    );
    std::thread::sleep(Duration::from_millis(900));
    let pid110_signals: Vec<String> = commands
        .lock()
        .unwrap()
        .iter()
        .filter(|c| c.contains(" 110 1000 7010 "))
        .cloned()
        .collect();
    assert_eq!(
        pid110_signals.len(),
        1,
        "must not auto-escalate to KILL: {pid110_signals:?}"
    );
    assert!(pid110_signals[0].ends_with(" 15"));
    // Explicit second confirmation -> KILL only then.
    send_signal(
        &h,
        host,
        102,
        signal_identity(110, 1000, 7010),
        ProcessSignalAction::Kill,
    );
    let (outcome, _, action) = wait_signal(&h.worker, 102);
    assert_eq!(outcome, ProcessSignalOutcome::Accepted);
    assert_eq!(action, ProcessSignalAction::Kill);
    let pid110_signals: Vec<String> = commands
        .lock()
        .unwrap()
        .iter()
        .filter(|c| c.contains(" 110 1000 7010 "))
        .cloned()
        .collect();
    assert_eq!(pid110_signals.len(), 2);
    assert!(pid110_signals[1].ends_with(" 9"));

    // No permission.
    send_signal(
        &h,
        host,
        103,
        signal_identity(102, 1000, 7020),
        ProcessSignalAction::Term,
    );
    assert_eq!(
        wait_signal(&h.worker, 103).0,
        ProcessSignalOutcome::PermissionDenied
    );
    // PID reused / start time/UID mismatch must never send an effective signal.
    send_signal(
        &h,
        host,
        104,
        signal_identity(103, 1000, 7030),
        ProcessSignalAction::Term,
    );
    assert_eq!(
        wait_signal(&h.worker, 104).0,
        ProcessSignalOutcome::IdentityMismatch
    );
    send_signal(
        &h,
        host,
        105,
        signal_identity(104, 1000, 7040),
        ProcessSignalAction::Term,
    );
    assert_eq!(
        wait_signal(&h.worker, 105).0,
        ProcessSignalOutcome::AlreadyExited
    );
    send_signal(
        &h,
        host,
        106,
        signal_identity(105, 1000, 7050),
        ProcessSignalAction::Term,
    );
    assert_eq!(
        wait_signal(&h.worker, 106).0,
        ProcessSignalOutcome::Unsupported
    );
    send_signal(
        &h,
        host,
        107,
        signal_identity(106, 1000, 7060),
        ProcessSignalAction::Term,
    );
    assert_eq!(
        wait_signal(&h.worker, 107).0,
        ProcessSignalOutcome::BootChanged
    );
    send_signal(
        &h,
        host,
        108,
        signal_identity(107, 1000, 7070),
        ProcessSignalAction::Term,
    );
    assert_eq!(wait_signal(&h.worker, 108).0, ProcessSignalOutcome::Error);

    // Invalid identities are rejected locally and never reach an exec channel.
    let before = server.snapshot().exec_requests;
    send_signal(
        &h,
        host,
        109,
        signal_identity(0, 1000, 7080),
        ProcessSignalAction::Term,
    );
    let (outcome, message, _) = wait_signal(&h.worker, 109);
    assert_eq!(outcome, ProcessSignalOutcome::Error);
    assert!(message.contains("拒绝"), "{message}");
    send_signal(
        &h,
        host,
        110,
        ProcessIdentity {
            boot_id: "bad;id".into(),
            ..signal_identity(108, 1000, 7080)
        },
        ProcessSignalAction::Term,
    );
    assert_eq!(wait_signal(&h.worker, 110).0, ProcessSignalOutcome::Error);
    assert_eq!(
        server.snapshot().exec_requests,
        before,
        "invalid input must not open exec channels"
    );
    assert_eq!(server.snapshot().auth_successes, 1);
    assert!(server.snapshot().raw_inputs.values().all(|v| v.is_empty()));
}

fn log_responder(stop_case: bool) -> ExecResponder {
    ExecResponder::new(move |cmd| {
        if cmd.contains("docker logs") {
            if stop_case {
                ExecResponseSpec {
                    chunks: (0..80)
                        .map(|i| format!("2026-01-01T00:00:{:02}Z stream-{i}\n", i % 60))
                        .collect(),
                    exit_status: None,
                    chunk_delay_ms: 20,
                    linger_ms: 2000,
                    ..ExecResponseSpec::default()
                }
            } else {
                ExecResponseSpec {
                    chunks: vec![(0..520)
                        .map(|i| format!("bounded-{i}\n"))
                        .collect::<String>()],
                    exit_status: Some(0),
                    ..ExecResponseSpec::default()
                }
            }
        } else if cmd.contains("journalctl") {
            ExecResponseSpec::stdout("2026-01-01T00:00:00Z ssh.service started\n")
        } else if cmd == CMD_FAST || cmd == CMD_SYSTEM {
            ExecResponseSpec::exit(127, "not configured for this log test")
        } else {
            ExecResponseSpec::exit(127, "unexpected exec")
        }
    })
}

#[test]
fn docker_follow_log_streams_bounded_can_be_stopped_and_never_restarts_automatically() {
    let server = TestSshServer::start(ServerConfig {
        exec_responder: Some(log_responder(true)),
        ..Default::default()
    });
    let h = Harness::new();
    let host = "logs-stop";
    connect(&h, host, server.port, 1);
    assert!(h.worker.send(SshCommand::MonitorLogStart {
        host_id: host.into(),
        generation: 1,
        log_id: 7,
        source: MonitorLogSource::DockerContainer {
            id: "abc123".into()
        },
    }));
    let first = wait_event(
        &h.worker,
        5,
        |e| matches!(e, SshEvent::MonitorLogData { log_id, .. } if *log_id == 7),
    );
    let SshEvent::MonitorLogData { text, stderr, .. } = first else {
        unreachable!()
    };
    assert!(!stderr);
    assert!(text.contains("stream-"), "{text}");
    let commands_at_stop = server.snapshot().exec_commands.len();
    assert!(h.worker.send(SshCommand::MonitorLogStop {
        host_id: host.into(),
        generation: 1,
        log_id: 7,
    }));
    let finished = wait_event(
        &h.worker,
        4,
        |e| matches!(e, SshEvent::MonitorLogFinished { log_id, .. } if *log_id == 7),
    );
    let SshEvent::MonitorLogFinished {
        stopped,
        truncated,
        error,
        ..
    } = finished
    else {
        unreachable!()
    };
    assert!(stopped, "user stop must be reported as stopped");
    assert!(!truncated);
    assert!(error.is_none(), "{error:?}");
    // No new log data or automatic restart after the explicit stop.
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(350) {
        while let Some(event) = h.worker.try_recv() {
            assert!(
                !matches!(event, SshEvent::MonitorLogData { log_id, .. } if log_id == 7),
                "no data may arrive after stop completion"
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let snap = server.snapshot();
    assert_eq!(
        snap.exec_commands.len(),
        commands_at_stop,
        "no automatic log restart"
    );
    assert_eq!(snap.auth_successes, 1);
    let logs: Vec<&String> = snap
        .exec_commands
        .iter()
        .filter(|c| c.contains("docker logs"))
        .collect();
    assert_eq!(logs.len(), 1);
    assert!(logs[0].contains("--follow --tail 100 --timestamps -- abc123"));
    assert!(logs[0].contains("TP_DOCKER_REMOTE_CONTEXT"));
    assert!(!logs[0].contains("sudo"));
    assert!(snap.raw_inputs.values().all(|v| v.is_empty()));

    // Terminal still works while the stopped log channel is gone.
    assert!(h.worker.send(SshCommand::Input {
        host_id: host.into(),
        generation: 1,
        terminal_id: "t1".into(),
        request_id: 12,
        data: b"pwd\n".to_vec(),
    }));
    let started = Instant::now();
    let mut terminal_text = Vec::new();
    while started.elapsed() < Duration::from_secs(3) {
        while let Some(event) = h.worker.try_recv() {
            if let SshEvent::Output {
                terminal_id, data, ..
            } = event
            {
                if terminal_id == "t1" {
                    terminal_text.extend_from_slice(&data);
                }
            }
        }
        if String::from_utf8_lossy(&terminal_text).contains("/home/test") {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(String::from_utf8_lossy(&terminal_text).contains("/home/test"));
}

#[test]
fn logs_are_line_and_byte_bounded_indicate_truncation_and_reject_injected_targets() {
    let server = TestSshServer::start(ServerConfig {
        exec_responder: Some(log_responder(false)),
        ..Default::default()
    });
    let h = Harness::new();
    let host = "logs-bound";
    connect(&h, host, server.port, 1);
    let before_exec = server.snapshot().exec_requests;
    assert!(h.worker.send(SshCommand::MonitorLogStart {
        host_id: host.into(),
        generation: 1,
        log_id: 21,
        source: MonitorLogSource::DockerContainer {
            id: "bad;id".into()
        },
    }));
    let bad = wait_event(
        &h.worker,
        4,
        |e| matches!(e, SshEvent::MonitorLogFinished { log_id, .. } if *log_id == 21),
    );
    let SshEvent::MonitorLogFinished { error, .. } = bad else {
        unreachable!()
    };
    assert!(error.is_some(), "invalid container id must be rejected");
    assert_eq!(
        server.snapshot().exec_requests,
        before_exec,
        "invalid ref must not open an exec channel"
    );

    assert!(h.worker.send(SshCommand::MonitorLogStart {
        host_id: host.into(),
        generation: 1,
        log_id: 22,
        source: MonitorLogSource::DockerContainer {
            id: "abc123".into()
        },
    }));
    let mut text = String::new();
    let mut finished_flags = None;
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(6) && finished_flags.is_none() {
        while let Some(event) = h.worker.try_recv() {
            match event {
                SshEvent::MonitorLogData {
                    log_id: 22,
                    text: chunk,
                    ..
                } => text.push_str(&chunk),
                SshEvent::MonitorLogFinished {
                    log_id: 22,
                    stopped,
                    truncated,
                    error,
                    ..
                } => {
                    finished_flags = Some((stopped, truncated, error));
                }
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let (stopped, truncated, error) = finished_flags.expect("bounded log should finish by itself");
    assert!(!stopped);
    assert!(truncated, "reaching the line/byte cap must be indicated");
    assert!(error.is_none(), "{error:?}");
    let lines = text.lines().count();
    assert!(lines <= LOG_MAX_LINES, "line cap exceeded: {lines}");
    assert!(
        text.len() <= LOG_MAX_BYTES,
        "byte cap exceeded: {}",
        text.len()
    );
    assert!(text.contains("bounded-0"));
    let snap = server.snapshot();
    let log_cmds = snap
        .exec_commands
        .iter()
        .filter(|c| c.contains("docker logs"))
        .count();
    assert_eq!(
        log_cmds, 1,
        "bounded/truncated log must not retry in a loop"
    );

    // Service log follows the fixed journalctl whitelist and ends normally.
    assert!(h.worker.send(SshCommand::MonitorLogStart {
        host_id: host.into(),
        generation: 1,
        log_id: 23,
        source: MonitorLogSource::SystemdUnit {
            unit: "ssh.service".into()
        },
    }));
    let mut service_log = String::new();
    let mut service_finished = None;
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(5) && service_finished.is_none() {
        while let Some(event) = h.worker.try_recv() {
            match event {
                SshEvent::MonitorLogData {
                    log_id: 23, text, ..
                } => service_log.push_str(&text),
                SshEvent::MonitorLogFinished {
                    log_id: 23,
                    stopped,
                    truncated,
                    error,
                    ..
                } => {
                    service_finished = Some((stopped, truncated, error));
                }
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let (_, truncated, error) = service_finished.expect("journal log should complete");
    assert!(!truncated);
    assert!(error.is_none(), "{error:?}");
    assert!(service_log.contains("ssh.service started"));
    let snap = server.snapshot();
    let journal = snap
        .exec_commands
        .iter()
        .find(|c| c.contains("journalctl"))
        .unwrap();
    assert!(journal.contains("--follow --no-pager -n 100 --unit=ssh.service"));
    assert!(journal.contains("if [ ! -d /run/systemd/system ]"));
    assert!(!journal.contains("sudo"));
    assert_eq!(snap.auth_successes, 1);
    assert!(snap.raw_inputs.values().all(|v| v.is_empty()));
}

#[test]
fn docker_containers_stats_and_remote_context_are_handled_on_the_monitor_channels() {
    let fast_calls = Arc::new(AtomicUsize::new(0));
    let signal_calls = Arc::new(AtomicUsize::new(0));
    let server = TestSshServer::start(ServerConfig {
        exec_responder: Some(responder(fast_calls, signal_calls, "normal")),
        ..Default::default()
    });
    let h = Harness::new();
    let host = "docker-normal";
    connect(&h, host, server.port, 1);
    configure(&h, host, 1, true, false, true);
    let event = wait_event(&h.worker, 8, |e| {
        matches!(e, SshEvent::MonitorContainers { .. })
    });
    let SshEvent::MonitorContainers { state, data, .. } = event else {
        unreachable!()
    };
    assert!(state.ok, "{state:?}");
    let d = data.unwrap();
    assert_eq!(d.availability, DockerAvailability::Ok);
    assert_eq!(d.containers.len(), 1);
    assert_eq!(d.containers[0].name, "web");
    assert!(d.context.as_deref().unwrap().starts_with("unix://"));
    assert!(!server.snapshot().raw_inputs.values().any(|v| !v.is_empty()));

    assert!(h.worker.send(SshCommand::MonitorDockerStats {
        host_id: host.into(),
        generation: 1,
        request_id: 55,
    }));
    let event = wait_event(&h.worker, 8, |e| {
        matches!(e, SshEvent::MonitorDockerStats { request_id: 55, .. })
    });
    let SshEvent::MonitorDockerStats {
        ok, data, error, ..
    } = event
    else {
        unreachable!()
    };
    assert!(ok, "{error:?}");
    assert_eq!(data.len(), 1);
    assert_eq!(data[0].name, "web");
    assert!((data[0].cpu_percent - 1.25).abs() < 0.01);
    let snap = server.snapshot();
    assert!(snap.exec_commands.iter().any(|c| c == CMD_CONTAINERS));
    assert!(snap.exec_commands.iter().any(|c| c == CMD_DOCKER_STATS));
    assert_eq!(snap.auth_successes, 1);

    // Hiding stops 5s container detail collection too.
    configure(&h, host, 1, false, false, false);
    std::thread::sleep(Duration::from_millis(300));
    let count = |server: &TestSshServer| {
        server
            .snapshot()
            .exec_commands
            .iter()
            .filter(|c| *c == CMD_CONTAINERS)
            .count()
    };
    let at = count(&server);
    std::thread::sleep(Duration::from_millis(5300));
    assert_eq!(
        count(&server),
        at,
        "hidden Docker tab stops container queries"
    );

    // A remote Docker context is surfaced and no containers are mislabeled local.
    let fast_calls = Arc::new(AtomicUsize::new(0));
    let signal_calls = Arc::new(AtomicUsize::new(0));
    let remote = TestSshServer::start(ServerConfig {
        exec_responder: Some(responder(fast_calls, signal_calls, "remote")),
        ..Default::default()
    });
    let h2 = Harness::new();
    let host2 = "docker-remote";
    connect(&h2, host2, remote.port, 1);
    configure(&h2, host2, 1, true, false, true);
    let event = wait_event(&h2.worker, 8, |e| {
        matches!(e, SshEvent::MonitorContainers { .. })
    });
    let SshEvent::MonitorContainers { state, data, .. } = event else {
        unreachable!()
    };
    assert!(state.ok, "{state:?}");
    let d = data.unwrap();
    assert_eq!(d.availability, DockerAvailability::RemoteContext);
    assert!(d.containers.is_empty());
    assert!(d.context.as_deref().unwrap().contains("10.0.0.5"));
    assert!(!remote.snapshot().raw_inputs.values().any(|v| !v.is_empty()));
}
