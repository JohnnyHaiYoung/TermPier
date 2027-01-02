//! SSH routing on localhost with independent keys, users and secrets per hop.
mod b02_support;
use b02_support::{ServerConfig, TestSshServer};
use std::time::{Duration, Instant};
use termpier::config::ConfigState;
use termpier::model::{AuthMethod, EnvTag, SshHostDraft};
use termpier::ssh::{ProxyRoute, SshCommand, SshErrorKind, SshEvent, SshStatus, SshWorker};
use termpier::store::{Profile, Store};
use zeroize::Zeroizing;

const USERS: [&str; 3] = ["tpedge", "tpcore", "tpapp"];
const PASSWORDS: [&str; 3] = ["edge-only", "core-only", "target-only"];
const IP: &str = "127.0.0.1";

fn servers() -> [TestSshServer; 3] {
    let start = |i: usize, forward| {
        TestSshServer::start_with_forward(
            ServerConfig {
                user: USERS[i].into(),
                password: PASSWORDS[i].into(),
                ..Default::default()
            },
            forward,
        )
    };
    let app = start(2, None);
    let core = start(1, Some(app.port));
    let edge = start(0, Some(core.port));
    [edge, core, app]
}

fn wait_for(condition: impl Fn() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(
            start.elapsed() < Duration::from_secs(6),
            "timed out waiting for SSH resources"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}
fn idle(s: &[TestSshServer; 3]) {
    wait_for(|| {
        s.iter()
            .all(|host| host.state.lock().unwrap().active_connections == 0)
    });
}

struct Client {
    worker: SshWorker,
    dir: tempfile::TempDir,
    cfg: ConfigState,
    id: String,
    ports: [u16; 3],
    gen: u64,
}
impl Client {
    fn new(ports: [u16; 3]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let worker = SshWorker::spawn(&dir.path().join("normal/termpier.sqlite3"), Profile::Normal);
        let mut cfg = ConfigState::default();
        let mut prev = None;
        let mut id = String::new();
        for (i, port) in ports.into_iter().enumerate() {
            id = cfg
                .add_ssh_host(SshHostDraft {
                    name: USERS[i].into(),
                    address: IP.into(),
                    port,
                    username: USERS[i].into(),
                    env: EnvTag::Test,
                    group_id: None,
                })
                .unwrap()
                .id;
            cfg.ssh_hosts.last_mut().unwrap().proxy_jump = prev;
            prev = Some(format!("id:{id}"));
        }
        Self {
            worker,
            dir,
            cfg,
            id,
            ports,
            gen: 0,
        }
    }
    fn store(&self) -> Store {
        Store::open(
            &self.dir.path().join("normal/termpier.sqlite3"),
            Profile::Normal,
        )
        .unwrap()
    }
    fn connect(&mut self, password: &str) {
        self.gen += 1;
        let route = ProxyRoute::resolve(&self.cfg, &self.id).unwrap();
        assert!(self.worker.connect_via(
            SshCommand::Connect {
                host_id: self.id.clone(),
                generation: self.gen,
                host: IP.into(),
                port: self.ports[2],
                username: USERS[2].into(),
                password: Zeroizing::new(password.into()),
                auth_method: AuthMethod::Password,
                identity_file: None,
                save_credential_ref: None,
                keepalive_secs: 0,
                initial_terminal_id: "t1".into(),
                request_id: 1,
                cols: 80,
                rows: 24,
            },
            route
        ));
    }
    fn disconnect(&self) {
        assert!(self.worker.send(SshCommand::Disconnect {
            host_id: self.id.clone(),
            generation: self.gen
        }));
    }
    fn next(&self) -> SshEvent {
        let start = Instant::now();
        loop {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "SSH event timeout"
            );
            match self.worker.try_recv() {
                None => std::thread::sleep(Duration::from_millis(5)),
                Some(
                    SshEvent::Output { generation, .. }
                    | SshEvent::TerminalExited { generation, .. }
                    | SshEvent::Disconnected { generation, .. },
                ) if generation < self.gen => {}
                Some(SshEvent::Status {
                    generation, status, ..
                }) if generation != self.gen
                    || matches!(
                        status,
                        SshStatus::Connecting
                            | SshStatus::Authenticating
                            | SshStatus::VerifyingHostKey
                            | SshStatus::Connected
                    ) => {}
                Some(event) => return event,
            }
        }
    }
    fn step(&self, i: usize, n: usize) {
        match self.next() {
            SshEvent::RouteStep {
                host_id,
                generation,
                label,
            } => {
                assert!(host_id == self.id && generation == self.gen);
                assert!(label.contains(&format!("第 {}/{n} 跳", i + 1)));
                assert!(label.contains(if i == 2 {
                    "目标服务器"
                } else {
                    "跳板机"
                }));
                assert!(label.contains(&format!("{}@{IP}:{}", USERS[i], self.ports[i])));
            }
            other => panic!("expected route step {i}, got {other:?}"),
        }
    }
    fn key(&self, i: usize, expect_changed: bool) -> (u64, String) {
        match self.next() {
            SshEvent::HostKeyPrompt {
                host_id,
                generation,
                prompt_id,
                host,
                port,
                algorithm,
                fingerprint,
                changed,
                previous,
            } => {
                assert!(host_id == self.id && generation == self.gen);
                assert_eq!((host.as_str(), port), (IP, self.ports[i]));
                assert_eq!(algorithm, "ssh-ed25519");
                assert_eq!(changed, expect_changed);
                assert_eq!(!previous.is_empty(), changed);
                assert!(fingerprint.starts_with("SHA256:"));
                (prompt_id, fingerprint)
            }
            other => panic!("expected host key {i}, got {other:?}"),
        }
    }
    fn decide(&self, prompt_id: u64, accept: bool) {
        let answer = |host_id, generation, prompt_id, accept| {
            assert!(self.worker.send(SshCommand::HostKeyDecision {
                host_id,
                generation,
                prompt_id,
                accept
            }))
        };
        answer("other".into(), self.gen, prompt_id, !accept);
        answer(self.id.clone(), self.gen - 1, prompt_id, !accept);
        answer(self.id.clone(), self.gen, prompt_id + 999, !accept);
        answer(self.id.clone(), self.gen, prompt_id, accept);
    }
    fn password(&self, i: usize, secret: Option<&str>) {
        match self.next() {
            SshEvent::KeyboardInteractivePrompt {
                host_id,
                generation,
                prompt_id,
                local_jump_credential: true,
                name: _,
                instructions,
                prompts,
            } => {
                assert!(host_id == self.id && generation == self.gen);
                assert!(instructions.contains(&format!("{}@{IP}:{}", USERS[i], self.ports[i])));
                assert!(prompts.len() == 1 && !prompts[0].1);
                assert!(self.worker.send(SshCommand::KeyboardInteractiveRespond {
                    host_id,
                    generation,
                    prompt_id,
                    responses: secret.map(|v| vec![Zeroizing::new(v.into())])
                }));
            }
            other => panic!("expected jump password, got {other:?}"),
        }
    }
    fn failure(&self, expected: SshErrorKind) {
        match self.next() {
            SshEvent::Status {
                status: SshStatus::Failed { kind, reason },
                ..
            } => {
                assert_eq!(kind, expected, "{reason}");
                assert!(reason.contains("跳"));
            }
            other => panic!("expected failure, got {other:?}"),
        }
    }
    fn opened(&self) {
        match self.next() {
            SshEvent::TerminalOpened {
                host_id,
                generation,
                terminal_id,
                initial,
                ..
            } => {
                assert!(
                    host_id == self.id && generation == self.gen && initial && terminal_id == "t1"
                );
            }
            other => panic!("expected target terminal, got {other:?}"),
        }
    }
}
#[test]
fn two_jumps_pin_each_key_reuse_trust_and_only_open_target_terminal() {
    let s = servers();
    let ports = s.each_ref().map(|h| h.port);
    let mut c = Client::new(ports);
    for attempt in 1..=2 {
        c.connect(PASSWORDS[2]);
        for i in 0..3 {
            c.step(i, 3);
            if attempt == 1 {
                let (prompt, key) = c.key(i, false);
                assert_eq!(s[i].snapshot().auth_attempts, 0);
                c.decide(prompt, true);
                if i < 2 {
                    c.password(i, Some(PASSWORDS[i]));
                } else {
                    c.opened();
                }
                let known = c.store().known_host_keys(IP, ports[i]).unwrap();
                assert_eq!(known.len(), 1);
                assert_eq!(known[0].fingerprint, key);
            } else if i < 2 {
                c.password(i, Some(PASSWORDS[i]));
            } else {
                c.opened();
            }
        }
        for (i, h) in s.iter().enumerate() {
            let snap = h.snapshot();
            assert_eq!(snap.auth_successes, attempt);
            assert_eq!(snap.pty_requests, if i == 2 { attempt } else { 0 });
            assert_eq!(snap.shell_requests, snap.pty_requests);
            let st = h.state.lock().unwrap();
            assert_eq!(st.connections_started, attempt);
            if i < 2 {
                assert_eq!(
                    st.forwards,
                    vec![(IP.to_string(), u32::from(ports[i + 1])); attempt]
                );
            }
        }
        c.disconnect();
        idle(&s);
    }
}
#[test]
fn keyboard_challenges_at_the_edge_cannot_answer_the_cores_password() {
    let mut s = servers();
    s[0] = TestSshServer::start_with_forward(
        ServerConfig {
            user: USERS[0].into(),
            keyboard_interactive: true,
            ki_code1: "first".into(),
            ki_code2: "second".into(),
            ..Default::default()
        },
        Some(s[1].port),
    );
    let mut c = Client::new(s.each_ref().map(|h| h.port));
    c.cfg.ssh_hosts[0].auth_method = AuthMethod::KeyboardInteractive;
    c.connect(PASSWORDS[2]);
    c.step(0, 3);
    c.decide(c.key(0, false).0, true);
    let mut last = 0;
    for value in ["first", "second"] {
        let SshEvent::KeyboardInteractivePrompt {
            local_jump_credential: false,
            host_id,
            generation,
            prompt_id,
            ..
        } = c.next()
        else {
            panic!("missing server challenge")
        };
        assert!(prompt_id > last);
        last = prompt_id;
        assert!(c.worker.send(SshCommand::KeyboardInteractiveRespond {
            host_id,
            generation,
            prompt_id,
            responses: Some(vec![Zeroizing::new(value.into())])
        }));
    }
    c.step(1, 3);
    c.decide(c.key(1, false).0, true);
    assert!(c.worker.send(SshCommand::KeyboardInteractiveRespond {
        host_id: c.id.clone(),
        generation: c.gen,
        prompt_id: last,
        responses: None
    }));
    c.password(1, Some(PASSWORDS[1]));
    c.step(2, 3);
    c.decide(c.key(2, false).0, true);
    c.opened();
    c.disconnect();
    idle(&s);
    assert_eq!(s[0].snapshot().keyboard_successes, 1);
    assert_eq!(s[1].snapshot().auth_successes, 1);
    assert_eq!(s[2].snapshot().shell_requests, 1);
}

#[test]
fn accepting_a_stale_prompt_never_overwrites_another_windows_trust_decision() {
    let s = servers();
    let mut c = Client::new(s.each_ref().map(|h| h.port));
    c.connect(PASSWORDS[2]);
    c.step(0, 3);
    let (prompt, _) = c.key(0, false);
    c.store()
        .trust_host_key(IP, s[0].port, "ssh-ed25519", "SHA256:concurrent")
        .unwrap();
    c.decide(prompt, true);
    c.failure(SshErrorKind::HostKeyRejected);
    idle(&s);
    assert_eq!(
        c.store().known_host_keys(IP, s[0].port).unwrap()[0].fingerprint,
        "SHA256:concurrent"
    );
    assert_eq!(s[0].snapshot().auth_attempts, 0);
    assert_eq!(s[1].state.lock().unwrap().connections_started, 0);
}

#[test]
fn changed_key_at_any_hop_rejected_before_auth_or_next_connection() {
    let s = servers();
    let ports = s.each_ref().map(|h| h.port);
    for at in 0..3 {
        let mut c = Client::new(ports);
        c.store()
            .trust_host_key(IP, ports[at], "ssh-ed25519", "SHA256:old")
            .unwrap();
        c.connect(PASSWORDS[2]);
        for (i, secret) in PASSWORDS.iter().enumerate().take(at + 1) {
            c.step(i, 3);
            let (prompt, _) = c.key(i, i == at);
            c.decide(prompt, i != at);
            if i < at {
                c.password(i, Some(secret));
            }
        }
        c.failure(SshErrorKind::HostKeyRejected);
        idle(&s);
        assert_eq!(
            c.store().known_host_keys(IP, ports[at]).unwrap()[0].fingerprint,
            "SHA256:old"
        );
        assert_eq!(s[at].snapshot().auth_attempts, 0);
        for h in &s[at + 1..] {
            assert_eq!(h.state.lock().unwrap().connections_started, 0);
        }
    }
}
#[test]
fn cancelled_password_wrong_password_and_denied_channel_never_fall_back() {
    let s = servers();
    let mut c = Client::new(s.each_ref().map(|h| h.port));
    c.cfg.ssh_hosts[2].proxy_jump = Some("tpedge".into());
    for (secret, error) in [
        (None, SshErrorKind::Cancelled),
        (Some("invalid"), SshErrorKind::AuthFailed),
        (Some(PASSWORDS[0]), SshErrorKind::OpenRejected),
    ] {
        c.connect(PASSWORDS[2]);
        c.step(0, 2);
        if c.gen == 1 {
            c.decide(c.key(0, false).0, true);
        }
        c.password(0, secret);
        if c.gen == 3 {
            assert!(
                matches!(c.next(),SshEvent::RouteStep{label,..} if label.contains("第 2/2 跳 · 目标服务器"))
            );
        }
        c.failure(error);
        idle(&s);
        for h in &s[1..] {
            assert_eq!(h.state.lock().unwrap().connections_started, 0);
        }
    }
    assert_eq!(s[0].state.lock().unwrap().forwards.len(), 1);
}
#[test]
fn cancel_twenty_nested_confirmations_and_discard_late_answers() {
    let s = servers();
    let mut c = Client::new(s.each_ref().map(|h| h.port));
    for n in 0..20 {
        c.connect(PASSWORDS[2]);
        for (i, secret) in PASSWORDS.iter().enumerate().take(2) {
            c.step(i, 3);
            if n == 0 {
                c.decide(c.key(i, false).0, true);
            }
            c.password(i, Some(secret));
        }
        c.step(2, 3);
        let (id, _) = c.key(2, false);
        c.disconnect();
        c.decide(id, true);
        idle(&s);
        assert!(c.store().known_host_keys(IP, s[2].port).unwrap().is_empty());
    }
    assert_eq!(s[2].snapshot().auth_attempts, 0);
}

#[test]
fn disconnect_during_pre_banner_and_during_terminal_open_releases_route() {
    use std::io::Read;
    let listener = std::net::TcpListener::bind((IP, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let s = servers();
    let mut ports = s.each_ref().map(|h| h.port);
    ports[0] = listener.local_addr().unwrap().port();
    let mut c = Client::new(ports);
    c.connect(PASSWORDS[2]);
    c.step(0, 3);
    let start = Instant::now();
    let mut stream = loop {
        if let Ok((s, _)) = listener.accept() {
            break s;
        }
        assert!(start.elapsed() < Duration::from_secs(4));
        std::thread::sleep(Duration::from_millis(5));
    };
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(4)))
        .unwrap();
    let mut buf = [0; 256];
    assert!(stream.read(&mut buf).unwrap() > 0);
    c.disconnect();
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(_) => continue,
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => break,
            Err(e) => panic!("connection not cancelled: {e}"),
        }
    }
    assert_eq!(s[1].state.lock().unwrap().connections_started, 0);
    let mut c = Client::new(s.each_ref().map(|h| h.port));
    let gate = std::sync::Arc::new(tokio::sync::Notify::new());
    s[2].state.lock().unwrap().session_gate = Some(gate.clone());
    c.connect(PASSWORDS[2]);
    for (i, secret) in PASSWORDS.iter().enumerate() {
        c.step(i, 3);
        c.decide(c.key(i, false).0, true);
        if i < 2 {
            c.password(i, Some(secret));
        }
    }
    wait_for(|| s[2].state.lock().unwrap().session_waiting);
    c.disconnect();
    wait_for(|| s[0].state.lock().unwrap().active_connections == 0);
    gate.notify_one();
    idle(&s);
    assert_eq!(s[2].snapshot().shell_requests, 0);
}

#[test]
#[ignore = "requires the isolated OpenSSH fixture in tests/fixtures/run_m2_proxyjump.ps1"]
fn openssh_rejects_shortcut_then_allows_two_pinned_jumps() {
    use std::io::BufRead;
    let fixture = std::env::var("TERMPIER_JUMP_FIXTURE").unwrap();
    let values: Vec<_> = fixture.split_whitespace().collect();
    assert_eq!(values.len(), 6);
    let mut input = std::io::stdin().lock();
    let secrets: [Zeroizing<String>; 3] = std::array::from_fn(|_| {
        let mut token = Zeroizing::new(String::new());
        input.read_line(&mut token).unwrap();
        let len = token.trim_end().len();
        token.truncate(len);
        assert!(len == 48 && token.bytes().all(|b| b.is_ascii_hexdigit()));
        token
    });
    let ports = std::array::from_fn(|i| values[2 * i].parse::<u16>().unwrap());
    assert!(ports.iter().all(|p| *p > 1024));
    // Repeat with independent trust databases. Present a different known host
    // fingerprint at each position and leave the stored value untouched on rejection.
    for at in 0..3 {
        let mut rejected = Client::new(ports);
        let old = values[2 * ((at + 1) % 3) + 1];
        assert_ne!(old, values[2 * at + 1]);
        rejected
            .store()
            .trust_host_key(IP, ports[at], "ssh-ed25519", old)
            .unwrap();
        rejected.connect(&secrets[2]);
        for (i, secret) in secrets.iter().enumerate().take(at + 1) {
            rejected.step(i, 3);
            let (id, fp) = rejected.key(i, i == at);
            assert_eq!(fp, values[2 * i + 1]);
            rejected.decide(id, i != at);
            if i < at {
                rejected.password(i, Some(secret));
            }
        }
        rejected.failure(SshErrorKind::HostKeyRejected);
        let known = rejected.store().known_host_keys(IP, ports[at]).unwrap();
        assert_eq!(known.len(), 1);
        assert_eq!(known[0].fingerprint, old);
        println!(
            "hop={} changed_key=rejected previous_trust=preserved",
            at + 1
        );
    }
    let mut c = Client::new(ports);
    // All ports are reachable. The edge only permits the core, never the app.
    let full = c.cfg.ssh_hosts[2].proxy_jump.replace("tpedge".into());
    c.connect(&secrets[2]);
    c.step(0, 2);
    let (id, fp) = c.key(0, false);
    assert_eq!(fp, values[1]);
    c.decide(id, true);
    c.password(0, Some(&secrets[0]));
    assert!(
        matches!(c.next(),SshEvent::RouteStep{label,..} if label.contains("第 2/2 跳 · 目标服务器"))
    );
    c.failure(SshErrorKind::OpenRejected);
    c.cfg.ssh_hosts[2].proxy_jump = full;
    c.connect(&secrets[2]);
    for (i, secret) in secrets.iter().enumerate() {
        c.step(i, 3);
        if i > 0 {
            let (id, fp) = c.key(i, false);
            assert_eq!(fp, values[2 * i + 1]);
            c.decide(id, true);
        }
        if i < 2 {
            c.password(i, Some(secret));
        }
    }
    c.opened();
    for (i, port) in ports.iter().enumerate() {
        let known = c.store().known_host_keys(IP, *port).unwrap();
        assert_eq!(known.len(), 1);
        assert_eq!(known[0].fingerprint, values[2 * i + 1]);
        println!(
            "hop={} port={port} verified={}",
            i + 1,
            known[0].fingerprint
        );
    }
    assert!(c.worker.send(SshCommand::Input {
        host_id: c.id.clone(),
        generation: c.gen,
        terminal_id: "t1".into(),
        request_id: 2,
        data: b"tpjump-ping\n".to_vec()
    }));
    let mut output = Vec::new();
    loop {
        let SshEvent::Output {
            host_id,
            generation,
            terminal_id,
            data,
            ..
        } = c.next()
        else {
            panic!("target closed before channel response")
        };
        assert!(host_id == c.id && generation == c.gen && terminal_id == "t1");
        output.extend_from_slice(&data);
        assert!(output.len() <= 8192);
        if output
            .windows(b"TPJUMP_CHANNEL_OK".len())
            .any(|w| w == b"TPJUMP_CHANNEL_OK")
        {
            break;
        }
    }
    c.disconnect();
    println!("shortcut=denied pinned=3 terminal=opened channel_reply=ok");
}
