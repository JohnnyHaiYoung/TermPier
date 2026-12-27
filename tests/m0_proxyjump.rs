//! M0-05: a controlled one-hop SSH tunnel over two in-process russh servers.
//! Loopback only: no product SSH route, no external network, no user keys.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rand_core::OsRng;
use russh::keys::{Algorithm, HashAlg, PrivateKey, PublicKey};
use russh::server::{Auth, Msg, Server as _, Session};
use russh::{ChannelMsg, CryptoVec, Disconnect};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::timeout;

const JUMP_USER: &str = "m0-jump-test";
const JUMP_PASSWORD: &str = "m0-jump-pass-only-loopback";
const TARGET_USER: &str = "m0-target-test";
const TARGET_PASSWORD: &str = "m0-target-pass-only-loopback";
const EXEC_REPLY: &[u8] = b"M0_PROXYJUMP_ECHO_OK";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Jump { target_port: u16 },
    Target,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Counts {
    connections: usize,
    auth_ok: usize,
    auth_bad: usize,
    sessions: usize,
    execs: usize,
    direct_allowed: usize,
    direct_denied: usize,
    bridges_active: usize,
    bridges_done: usize,
    bytes_to_target: u64,
    bytes_from_target: u64,
}

struct Endpoint {
    port: u16,
    counts: Arc<Mutex<Counts>>,
    stop: Option<oneshot::Sender<()>>,
    join: Option<JoinHandle<()>>,
}

impl Endpoint {
    async fn start(role: Role, key: PrivateKey) -> Self {
        let counts = Arc::new(Mutex::new(Counts::default()));
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let config = Arc::new(russh::server::Config {
            auth_rejection_time: Duration::from_millis(20),
            keys: vec![key],
            ..Default::default()
        });
        let mut factory = TestServer {
            counts: Arc::clone(&counts),
            role,
        };
        let (ready_tx, ready_rx) = oneshot::channel::<()>();
        let (stop_tx, mut stop_rx) = oneshot::channel::<()>();
        let join = tokio::spawn(async move {
            let mut running = factory.run_on_socket(config, &listener);
            let _ = ready_tx.send(());
            tokio::select! {
                _ = &mut running => {}
                _ = &mut stop_rx => {}
            }
        });
        ready_rx.await.unwrap();
        Self {
            port,
            counts,
            stop: Some(stop_tx),
            join: Some(join),
        }
    }

    fn counts(&self) -> Counts {
        self.counts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    async fn stop(mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(join) = self.join.take() {
            timeout(Duration::from_secs(3), join)
                .await
                .expect("local SSH server did not stop")
                .expect("local SSH server task panicked");
        }
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(join) = self.join.take() {
            join.abort();
        }
    }
}

struct TestServer {
    counts: Arc<Mutex<Counts>>,
    role: Role,
}

struct TestHandler {
    counts: Arc<Mutex<Counts>>,
    role: Role,
}

impl russh::server::Server for TestServer {
    type Handler = TestHandler;

    fn new_client(&mut self, _peer: Option<std::net::SocketAddr>) -> Self::Handler {
        self.counts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .connections += 1;
        TestHandler {
            counts: Arc::clone(&self.counts),
            role: self.role,
        }
    }
}

impl russh::server::Handler for TestHandler {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        let accepted = match self.role {
            Role::Jump { .. } => user == JUMP_USER && password == JUMP_PASSWORD,
            Role::Target => user == TARGET_USER && password == TARGET_PASSWORD,
        };
        let mut counts = self.counts.lock().unwrap_or_else(|e| e.into_inner());
        if accepted {
            counts.auth_ok += 1;
            Ok(Auth::Accept)
        } else {
            counts.auth_bad += 1;
            Ok(Auth::reject())
        }
    }

    // This fixture deliberately has password-only accounts.
    async fn auth_publickey_offered(
        &mut self,
        _user: &str,
        _public_key: &PublicKey,
    ) -> Result<Auth, Self::Error> {
        Ok(Auth::reject())
    }

    async fn auth_publickey(
        &mut self,
        _user: &str,
        _public_key: &PublicKey,
    ) -> Result<Auth, Self::Error> {
        Ok(Auth::reject())
    }

    async fn channel_open_session(
        &mut self,
        _channel: russh::Channel<Msg>,
        _session: &mut Session,
    ) -> Result<bool, Self::Error> {
        let target = matches!(self.role, Role::Target);
        if target {
            self.counts
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .sessions += 1;
        }
        Ok(target)
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: russh::Channel<Msg>,
        host_to_connect: &str,
        port_to_connect: u32,
        _originator_address: &str,
        _originator_port: u32,
        _session: &mut Session,
    ) -> Result<bool, Self::Error> {
        let Role::Jump { target_port } = self.role else {
            self.counts
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .direct_denied += 1;
            return Ok(false);
        };
        // Closed allow-list: this fixture is not a general SOCKS/SSH proxy.
        if host_to_connect != "127.0.0.1" || port_to_connect != u32::from(target_port) {
            self.counts
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .direct_denied += 1;
            return Ok(false);
        }
        let tcp = match timeout(
            Duration::from_secs(2),
            TcpStream::connect(("127.0.0.1", target_port)),
        )
        .await
        {
            Ok(Ok(tcp)) => tcp,
            _ => {
                self.counts
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .direct_denied += 1;
                return Ok(false);
            }
        };
        let mut channel = channel.into_stream();
        {
            let mut counts = self.counts.lock().unwrap_or_else(|e| e.into_inner());
            counts.direct_allowed += 1;
            counts.bridges_active += 1;
        }
        let counts = Arc::clone(&self.counts);
        tokio::spawn(async move {
            let mut tcp = tcp;
            let result = timeout(
                Duration::from_secs(10),
                tokio::io::copy_bidirectional(&mut channel, &mut tcp),
            )
            .await;
            let mut counts = counts.lock().unwrap_or_else(|e| e.into_inner());
            counts.bridges_active = counts.bridges_active.saturating_sub(1);
            counts.bridges_done += 1;
            if let Ok(Ok((to_target, from_target))) = result {
                counts.bytes_to_target += to_target as u64;
                counts.bytes_from_target += from_target as u64;
            }
        });
        Ok(true)
    }

    async fn exec_request(
        &mut self,
        channel: russh::ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if !matches!(self.role, Role::Target) || data != b"m0-echo" {
            session.channel_failure(channel)?;
            return Ok(());
        }
        {
            let mut counts = self.counts.lock().unwrap_or_else(|e| e.into_inner());
            counts.execs += 1;
        }
        session.channel_success(channel)?;
        session.data(channel, CryptoVec::from(EXEC_REPLY.to_vec()))?;
        session.exit_status_request(channel, 0)?;
        session.eof(channel)?;
        session.close(channel)?;
        Ok(())
    }
}

struct PinnedHostKey {
    expected: String,
    rejected: Arc<AtomicBool>,
}

impl PinnedHostKey {
    fn new(expected: &str) -> (Self, Arc<AtomicBool>) {
        let rejected = Arc::new(AtomicBool::new(false));
        (
            Self {
                expected: expected.to_string(),
                rejected: Arc::clone(&rejected),
            },
            rejected,
        )
    }
}

impl russh::client::Handler for PinnedHostKey {
    type Error = russh::Error;

    async fn check_server_key(&mut self, key: &PublicKey) -> Result<bool, Self::Error> {
        let accepted = key.fingerprint(HashAlg::Sha256).to_string() == self.expected;
        if !accepted {
            self.rejected.store(true, Ordering::SeqCst);
        }
        Ok(accepted)
    }
}

fn new_host_key() -> (PrivateKey, String) {
    let key = PrivateKey::random(&mut OsRng, Algorithm::Ed25519).unwrap();
    let fingerprint = key.public_key().fingerprint(HashAlg::Sha256).to_string();
    (key, fingerprint)
}

fn client_config() -> Arc<russh::client::Config> {
    Arc::new(russh::client::Config {
        inactivity_timeout: Some(Duration::from_secs(8)),
        ..Default::default()
    })
}

async fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    let started = Instant::now();
    while !condition() {
        assert!(
            started.elapsed() < Duration::from_secs(4),
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn connect_authenticated_jump(
    port: u16,
    expected: &str,
) -> russh::client::Handle<PinnedHostKey> {
    let (handler, rejected) = PinnedHostKey::new(expected);
    let mut session = timeout(
        Duration::from_secs(4),
        russh::client::connect(client_config(), ("127.0.0.1", port), handler),
    )
    .await
    .expect("jump connect timeout")
    .expect("jump host key did not match");
    assert!(!rejected.load(Ordering::SeqCst));
    let auth = timeout(
        Duration::from_secs(4),
        session.authenticate_password(JUMP_USER, JUMP_PASSWORD),
    )
    .await
    .expect("jump auth timeout")
    .expect("jump auth");
    assert!(auth.success(), "temporary jump password was not accepted");
    session
}

async fn echo_through_tunnel(
    jump: &russh::client::Handle<PinnedHostKey>,
    target_port: u16,
    expected_target: &str,
) -> russh::client::Handle<PinnedHostKey> {
    let channel = timeout(
        Duration::from_secs(4),
        jump.channel_open_direct_tcpip("127.0.0.1", target_port.into(), "127.0.0.1", 51001),
    )
    .await
    .expect("direct-tcpip open timeout")
    .expect("direct-tcpip was denied");
    let stream = channel.into_stream();
    let (handler, rejected) = PinnedHostKey::new(expected_target);
    let mut target = timeout(
        Duration::from_secs(4),
        russh::client::connect_stream(client_config(), stream, handler),
    )
    .await
    .expect("target handshake timeout")
    .expect("target host key did not match");
    assert!(!rejected.load(Ordering::SeqCst));
    let auth = timeout(
        Duration::from_secs(4),
        target.authenticate_password(TARGET_USER, TARGET_PASSWORD),
    )
    .await
    .expect("target auth timeout")
    .expect("target auth");
    assert!(auth.success(), "temporary target password was not accepted");

    let mut channel = timeout(Duration::from_secs(4), target.channel_open_session())
        .await
        .expect("target channel timeout")
        .expect("target session channel");
    timeout(Duration::from_secs(4), channel.exec(true, "m0-echo"))
        .await
        .expect("exec timeout")
        .expect("exec request");
    let mut output = Vec::new();
    let mut exit = None;
    loop {
        let message = timeout(Duration::from_secs(4), channel.wait())
            .await
            .expect("exec reply timeout");
        let Some(message) = message else { break };
        match message {
            ChannelMsg::Data { data } => output.extend_from_slice(&data),
            ChannelMsg::ExitStatus { exit_status } => exit = Some(exit_status),
            _ => {}
        }
    }
    assert_eq!(output, EXEC_REPLY, "echo through the tunnel changed bytes");
    assert_eq!(exit, Some(0), "remote echo exit status");
    target
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn russh_loopback_proxyjump_verifies_both_keys_relays_echo_and_cleans_up() {
    timeout(Duration::from_secs(20), async {
        let (target_key, target_fp) = new_host_key();
        let (jump_key, jump_fp) = new_host_key();
        assert_ne!(jump_fp, target_fp);
        let target = Endpoint::start(Role::Target, target_key).await;
        let jump = Endpoint::start(Role::Jump { target_port: target.port }, jump_key).await;

        // A real key from a different endpoint is still the wrong key here.
        let (handler, rejected) = PinnedHostKey::new(&target_fp);
        let refused_jump = timeout(
            Duration::from_secs(4),
            russh::client::connect(client_config(), ("127.0.0.1", jump.port), handler),
        )
        .await
        .expect("wrong jump key handshake timeout");
        assert!(refused_jump.is_err());
        assert!(rejected.load(Ordering::SeqCst));
        assert_eq!(jump.counts().auth_ok, 0, "wrong jump key must not authenticate");

        let jump_session = connect_authenticated_jump(jump.port, &jump_fp).await;

        // The jump key is trusted, but the tunneled target presents a different
        // key and must be rejected by its own independent pin before auth.
        let channel = timeout(
            Duration::from_secs(4),
            jump_session.channel_open_direct_tcpip(
                "127.0.0.1",
                target.port.into(),
                "127.0.0.1",
                51000,
            ),
        )
        .await
        .expect("direct-tcpip open timeout")
        .expect("direct-tcpip allowed");
        let stream = channel.into_stream();
        let (handler, wrong_target) = PinnedHostKey::new(&jump_fp);
        let refused_target = timeout(
            Duration::from_secs(4),
            russh::client::connect_stream(client_config(), stream, handler),
        )
        .await
        .expect("wrong target key handshake timeout");
        assert!(refused_target.is_err());
        assert!(wrong_target.load(Ordering::SeqCst));
        wait_until("wrong-key tunnel relay cleanup", || {
            jump.counts().bridges_active == 0 && jump.counts().bridges_done >= 1
        })
        .await;
        assert_eq!(target.counts().auth_ok, 0);
        assert_eq!(jump.counts().direct_allowed, 1);

        // Forwarding is pinned to the one configured loopback destination.
        let denied = timeout(
            Duration::from_secs(4),
            jump_session.channel_open_direct_tcpip("127.0.0.2", target.port.into(), "127.0.0.1", 50000),
        )
        .await
        .expect("policy denial timeout");
        assert!(denied.is_err(), "fixture must not be an open forwarder");
        let denied_port = timeout(
            Duration::from_secs(4),
            jump_session.channel_open_direct_tcpip(
                "127.0.0.1",
                target.port.wrapping_add(1).into(),
                "127.0.0.1",
                50001,
            ),
        )
        .await
        .expect("policy denial timeout");
        assert!(denied_port.is_err());
        assert_eq!(jump.counts().direct_denied, 2);

        let target_session = echo_through_tunnel(&jump_session, target.port, &target_fp).await;
        let after_echo = target.counts();
        assert_eq!(after_echo.auth_ok, 1);
        assert_eq!(after_echo.execs, 1);
        assert!(jump.counts().bytes_to_target > 0);
        assert!(jump.counts().bytes_from_target > 0);

        let _ = timeout(
            Duration::from_secs(4),
            target_session.disconnect(Disconnect::ByApplication, "M0 done", ""),
        )
        .await;
        wait_until("authenticated tunnel cleanup", || {
            jump.counts().bridges_active == 0
        })
        .await;
        let _ = timeout(
            Duration::from_secs(4),
            jump_session.disconnect(Disconnect::ByApplication, "M0 done", ""),
        )
        .await;
        jump.stop().await;
        target.stop().await;
        eprintln!(
            "M0_PROXYJUMP_RUSSH_OK jump_key=verified target_key=verified wrong_keys=rejected echo_bytes={} forwarding=allowlisted cleanup=joined",
            EXEC_REPLY.len()
        );
    })
    .await
    .expect("proxyjump test timed out");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn russh_loopback_proxyjump_peer_cancel_releases_tunnel_and_session_stays_usable() {
    timeout(Duration::from_secs(20), async {
        let (target_key, target_fp) = new_host_key();
        let (jump_key, jump_fp) = new_host_key();
        let target = Endpoint::start(Role::Target, target_key).await;
        let jump = Endpoint::start(
            Role::Jump {
                target_port: target.port,
            },
            jump_key,
        )
        .await;
        let jump_session = connect_authenticated_jump(jump.port, &jump_fp).await;

        let channel = timeout(
            Duration::from_secs(4),
            jump_session.channel_open_direct_tcpip(
                "127.0.0.1",
                target.port.into(),
                "127.0.0.1",
                51002,
            ),
        )
        .await
        .expect("direct-tcpip open timeout")
        .expect("direct-tcpip allowed");
        let stream = channel.into_stream();
        assert_eq!(jump.counts().bridges_active, 1);
        // Cancel before any target authentication or SSH banner exchange.
        drop(stream);
        wait_until("cancelled relay cleanup", || {
            jump.counts().bridges_active == 0 && jump.counts().bridges_done >= 1
        })
        .await;
        assert_eq!(jump.counts().direct_allowed, 1);
        assert_eq!(
            target.counts().auth_ok,
            0,
            "cancelled tunnel must not authenticate to the target"
        );

        // The jump transport and its allow-listed forwarding remain usable.
        let target_session = echo_through_tunnel(&jump_session, target.port, &target_fp).await;
        assert_eq!(target.counts().execs, 1);
        let _ = timeout(
            Duration::from_secs(4),
            target_session.disconnect(Disconnect::ByApplication, "M0 done", ""),
        )
        .await;
        wait_until("second tunnel cleanup", || {
            jump.counts().bridges_active == 0 && jump.counts().bridges_done >= 2
        })
        .await;
        let _ = timeout(
            Duration::from_secs(4),
            jump_session.disconnect(Disconnect::ByApplication, "M0 done", ""),
        )
        .await;
        jump.stop().await;
        target.stop().await;
        eprintln!(
            "M0_PROXYJUMP_CANCEL_OK unauthenticated_peer_closed=true relay_tasks=0 later_tunnel=ok"
        );
    })
    .await
    .expect("proxyjump cancellation test timed out");
}
