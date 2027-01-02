//! In-process SSH test double for B02 (no external network, temporary keys only).
#![allow(dead_code)]

use rand_core::OsRng;
use russh::keys::{Algorithm, PrivateKey, PublicKey};
use russh::server::{Auth, Msg, Server as _, Session};
use russh::{Channel, ChannelId, CryptoVec, Pty};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

mod sftp;
mod write_sftp;
#[allow(unused_imports)]
pub use sftp::{SftpFixture, SftpScriptPage, SftpTestFs};
#[allow(unused_imports)]
pub use write_sftp::WriteSftpFs;

#[derive(Clone, Debug)]
pub struct ServerConfig {
    pub user: String,
    pub password: String,
    /// 0 = unlimited; N = at most N open session channels per SSH connection.
    pub max_sessions: usize,
    pub accept_pty: bool,
    pub accept_shell: bool,
    pub allow_publickey: bool,
    /// When Some, only this public key is accepted; None accepts any offered key if allow_publickey.
    pub public_key: Option<PublicKey>,
    pub keyboard_interactive: bool,
    pub ki_code1: String,
    pub ki_code2: String,
    pub sftp_supported: bool,
    pub sftp_fs: Arc<SftpTestFs>,
    pub write_fs: Option<Arc<Mutex<WriteSftpFs>>>,
    pub exec_supported: bool,
    pub exec_responder: Option<ExecResponder>,
}

/// Scripted output for one fake SSH exec request (never runs a command).
#[derive(Clone, Debug, Default)]
pub struct ExecResponseSpec {
    pub chunks: Vec<String>,
    pub stderr: String,
    pub exit_status: Option<u32>,
    pub initial_delay_ms: u64,
    pub chunk_delay_ms: u64,
    pub request_failure: bool,
    pub linger_ms: u64,
}

impl ExecResponseSpec {
    pub fn stdout(text: impl Into<String>) -> Self {
        Self {
            chunks: vec![text.into()],
            exit_status: Some(0),
            ..Self::default()
        }
    }
    pub fn exit(code: u32, text: impl Into<String>) -> Self {
        Self {
            chunks: vec![text.into()],
            exit_status: Some(code),
            ..Self::default()
        }
    }
}

#[derive(Clone)]
pub struct ExecResponder(pub Arc<dyn Fn(&str) -> ExecResponseSpec + Send + Sync>);
impl std::fmt::Debug for ExecResponder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ExecResponder")
    }
}
impl ExecResponder {
    pub fn new(f: impl Fn(&str) -> ExecResponseSpec + Send + Sync + 'static) -> Self {
        Self(Arc::new(f))
    }
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            user: "dev".into(),
            password: "test-secret".into(),
            max_sessions: 0,
            accept_pty: true,
            accept_shell: true,
            allow_publickey: true,
            public_key: None,
            keyboard_interactive: false,
            ki_code1: String::new(),
            ki_code2: String::new(),
            sftp_supported: true,
            sftp_fs: Arc::new(SftpTestFs::default()),
            write_fs: None,
            exec_supported: true,
            exec_responder: None,
        }
    }
}

#[derive(Default)]
pub struct ServerState {
    pub connections_started: usize,
    pub active_connections: usize,
    pub session_gate: Option<Arc<tokio::sync::Notify>>,
    pub session_waiting: bool,
    pub forwards: Vec<(String, u32)>,
    pub auth_attempts: usize,
    pub auth_successes: usize,
    pub channel_opens: usize,
    pub channel_rejections: usize,
    pub channel_closes: usize,
    pub pty_requests: usize,
    pub shell_requests: usize,
    pub pty_rejections: usize,
    pub publickey_successes: usize,
    pub keyboard_rounds_served: usize,
    pub keyboard_successes: usize,
    pub sftp_subsystem_requests: usize,
    pub sftp_subsystem_rejections: usize,
    pub sftp_opendirs: usize,
    pub sftp_readdirs: usize,
    pub sftp_closes: usize,
    pub exec_requests: usize,
    pub exec_rejections: usize,
    pub exec_commands: Vec<String>,
    pub inputs: HashMap<usize, Vec<u8>>,
    /// Full raw byte history received per tty (never drained).
    pub raw_inputs: HashMap<usize, Vec<u8>>,
    pub sizes: HashMap<usize, (u32, u32)>,
    pub cwds: HashMap<usize, String>,
    /// tty index -> (server handle, channel id)
    pub handles: HashMap<usize, (russh::server::Handle, ChannelId)>,
    pub channel_to_tty: HashMap<ChannelId, usize>,
    pub next_tty: usize,
    pub disconnected: bool,
}

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub auth_attempts: usize,
    pub auth_successes: usize,
    pub channel_opens: usize,
    pub channel_rejections: usize,
    pub channel_closes: usize,
    pub pty_requests: usize,
    pub shell_requests: usize,
    pub pty_rejections: usize,
    pub publickey_successes: usize,
    pub keyboard_rounds_served: usize,
    pub keyboard_successes: usize,
    pub sftp_subsystem_requests: usize,
    pub sftp_subsystem_rejections: usize,
    pub sftp_opendirs: usize,
    pub sftp_readdirs: usize,
    pub sftp_closes: usize,
    pub exec_requests: usize,
    pub exec_rejections: usize,
    pub exec_commands: Vec<String>,
    pub inputs: HashMap<usize, Vec<u8>>,
    pub raw_inputs: HashMap<usize, Vec<u8>>,
    pub sizes: HashMap<usize, (u32, u32)>,
    pub cwds: HashMap<usize, String>,
    pub tty_count: usize,
}

pub struct TestSshServer {
    pub port: u16,
    pub state: Arc<Mutex<ServerState>>,
    rt: tokio::runtime::Handle,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    join: Option<JoinHandle<()>>,
    pub config: ServerConfig,
}

struct ServerImpl {
    forward_port: Option<u16>,
    state: Arc<Mutex<ServerState>>,
    config: ServerConfig,
    next_conn: usize,
}

struct HandlerImpl {
    forward_port: Option<u16>,
    state: Arc<Mutex<ServerState>>,
    config: ServerConfig,
    active_sessions: usize,
    local_channels: HashMap<ChannelId, usize>,
    ki_round: u8,
    channels: HashMap<ChannelId, Channel<Msg>>,
    all_channels: HashSet<ChannelId>,
}

impl Drop for HandlerImpl {
    fn drop(&mut self) {
        self.state.lock().unwrap().active_connections -= 1;
    }
}

impl russh::server::Server for ServerImpl {
    type Handler = HandlerImpl;
    fn new_client(&mut self, _peer: Option<std::net::SocketAddr>) -> Self::Handler {
        self.next_conn += 1;
        let mut state = self.state.lock().unwrap();
        state.connections_started += 1;
        state.active_connections += 1;
        HandlerImpl {
            forward_port: self.forward_port,
            state: self.state.clone(),
            config: self.config.clone(),
            active_sessions: 0,
            local_channels: HashMap::new(),
            ki_round: 0,
            channels: HashMap::new(),
            all_channels: HashSet::new(),
        }
    }
}

fn push_output_now(session: &mut Session, channel: ChannelId, text: &str) {
    let _ = session.data(channel, CryptoVec::from(text.as_bytes().to_vec()));
}

impl russh::server::Handler for HandlerImpl {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        let mut st = self.state.lock().unwrap();
        st.auth_attempts += 1;
        if user == self.config.user && password == self.config.password {
            st.auth_successes += 1;
            Ok(Auth::Accept)
        } else {
            Ok(Auth::reject())
        }
    }

    async fn auth_publickey_offered(
        &mut self,
        user: &str,
        public_key: &PublicKey,
    ) -> Result<Auth, Self::Error> {
        if !self.config.allow_publickey || user != self.config.user {
            return Ok(Auth::reject());
        }
        if let Some(expected) = &self.config.public_key {
            if expected != public_key {
                return Ok(Auth::reject());
            }
        }
        Ok(Auth::Accept)
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        public_key: &PublicKey,
    ) -> Result<Auth, Self::Error> {
        if !self.config.allow_publickey || user != self.config.user {
            return Ok(Auth::reject());
        }
        if let Some(expected) = &self.config.public_key {
            if expected != public_key {
                return Ok(Auth::reject());
            }
        }
        let mut st = self.state.lock().unwrap();
        st.publickey_successes += 1;
        st.auth_successes += 1;
        Ok(Auth::Accept)
    }

    async fn auth_keyboard_interactive<'a>(
        &'a mut self,
        user: &str,
        _submethods: &str,
        response: Option<russh::server::Response<'a>>,
    ) -> Result<Auth, Self::Error> {
        if !self.config.keyboard_interactive || user != self.config.user {
            return Ok(Auth::reject());
        }
        let Some(mut response) = response else {
            self.ki_round = 0;
            let mut st = self.state.lock().unwrap();
            st.keyboard_rounds_served += 1;
            return Ok(Auth::Partial {
                name: Cow::Borrowed("OTP 登录（测试替身）"),
                instructions: Cow::Borrowed("请输入第一轮动态验证码；该值只用于本次测试。"),
                prompts: Cow::Owned(vec![(Cow::Borrowed("动态验证码: "), false)]),
            });
        };
        let answer = response
            .next()
            .map(|bytes| String::from_utf8_lossy(&bytes).to_string())
            .unwrap_or_default();
        if self.ki_round == 0 {
            if answer != self.config.ki_code1 {
                return Ok(Auth::reject());
            }
            self.ki_round = 1;
            let mut st = self.state.lock().unwrap();
            st.keyboard_rounds_served += 1;
            Ok(Auth::Partial {
                name: Cow::Borrowed("确认口令（测试替身）"),
                instructions: Cow::Borrowed("请输入第二轮口令。"),
                prompts: Cow::Owned(vec![(Cow::Borrowed("确认口令: "), true)]),
            })
        } else if self.ki_round == 1 && answer == self.config.ki_code2 {
            let mut st = self.state.lock().unwrap();
            st.keyboard_successes += 1;
            st.auth_successes += 1;
            Ok(Auth::Accept)
        } else {
            Ok(Auth::reject())
        }
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host: &str,
        port: u32,
        _origin: &str,
        _origin_port: u32,
        _session: &mut Session,
    ) -> Result<bool, Self::Error> {
        self.state
            .lock()
            .unwrap()
            .forwards
            .push((host.into(), port));
        let Some(allowed) = self.forward_port else {
            return Ok(false);
        };
        if host != "127.0.0.1" || port != u32::from(allowed) {
            return Ok(false);
        }
        let Ok(mut tcp) = tokio::net::TcpStream::connect(("127.0.0.1", allowed)).await else {
            return Ok(false);
        };
        tokio::spawn(async move {
            let mut stream = channel.into_stream();
            let (mut cr, mut cw) = tokio::io::split(&mut stream);
            let (mut sr, mut sw) = tcp.split();
            tokio::select! {
                _ = tokio::io::copy(&mut cr,&mut sw) => {}
                _ = tokio::io::copy(&mut sr,&mut cw) => {}
            }
        });
        Ok(true)
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        _session: &mut Session,
    ) -> Result<bool, Self::Error> {
        let gate = self.state.lock().unwrap().session_gate.take();
        if let Some(gate) = gate {
            self.state.lock().unwrap().session_waiting = true;
            gate.notified().await;
        }
        let mut st = self.state.lock().unwrap();
        if self.config.max_sessions > 0 && self.active_sessions >= self.config.max_sessions {
            st.channel_rejections += 1;
            return Ok(false);
        }
        self.active_sessions += 1;
        drop(st);
        self.all_channels.insert(channel.id());
        self.channels.insert(channel.id(), channel);
        Ok(true)
    }

    async fn subsystem_request(
        &mut self,
        channel_id: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        {
            let mut st = self.state.lock().unwrap();
            st.sftp_subsystem_requests += 1;
            st.channel_opens += 1;
        }
        if name == "sftp" && self.config.sftp_supported {
            if let Some(channel) = self.channels.remove(&channel_id) {
                let _ = session.channel_success(channel_id);
                let read_handler =
                    sftp::TestSftpHandler::new(self.config.sftp_fs.clone(), self.state.clone());
                let write_fs = self.config.write_fs.clone();
                let write_state = self.state.clone();
                let stream = channel.into_stream();
                let init_delay_ms = self.config.sftp_fs.init_delay_ms;
                tokio::spawn(async move {
                    if init_delay_ms > 0 {
                        tokio::time::sleep(Duration::from_millis(init_delay_ms)).await;
                    }
                    if let Some(write_fs) = write_fs {
                        let handler = write_sftp::TestWriteSftpHandler::new(write_fs, write_state);
                        let _ = tokio::time::timeout(
                            Duration::from_secs(60),
                            russh_sftp::server::run(stream, handler),
                        )
                        .await;
                    } else {
                        let _ = tokio::time::timeout(
                            Duration::from_secs(60),
                            russh_sftp::server::run(stream, read_handler),
                        )
                        .await;
                    }
                });
                return Ok(());
            }
        }
        {
            let mut st = self.state.lock().unwrap();
            st.sftp_subsystem_rejections += 1;
        }
        let _ = session.channel_failure(channel_id);
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let command = String::from_utf8_lossy(data).to_string();
        let spec = if self.config.exec_supported {
            self.config.exec_responder.as_ref().map(|r| (r.0)(&command))
        } else {
            None
        };
        {
            let mut st = self.state.lock().unwrap();
            st.exec_requests += 1;
            st.exec_commands.push(command.clone());
            if spec.is_some() {
                st.channel_opens += 1;
            } else {
                st.exec_rejections += 1;
            }
        }
        let Some(spec) = spec else {
            let _ = session.channel_failure(channel);
            return Ok(());
        };
        if spec.request_failure {
            let _ = session.channel_failure(channel);
            return Ok(());
        }
        let _ = session.channel_success(channel);
        let handle = session.handle();
        tokio::spawn(async move {
            if spec.initial_delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(spec.initial_delay_ms)).await;
            }
            for chunk in spec.chunks {
                if !chunk.is_empty() {
                    let bytes = CryptoVec::from(chunk.into_bytes());
                    if handle.data(channel, bytes).await.is_err() {
                        return;
                    }
                }
                if spec.chunk_delay_ms > 0 {
                    tokio::time::sleep(Duration::from_millis(spec.chunk_delay_ms)).await;
                }
            }
            if !spec.stderr.is_empty() {
                let _ = handle
                    .extended_data(channel, 1, CryptoVec::from(spec.stderr.into_bytes()))
                    .await;
            }
            if let Some(code) = spec.exit_status {
                let _ = handle.exit_status_request(channel, code).await;
            }
            if spec.linger_ms > 0 {
                tokio::time::sleep(Duration::from_millis(spec.linger_ms)).await;
            }
            let _ = handle.eof(channel).await;
            let _ = handle.close(channel).await;
        });
        Ok(())
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _term: &str,
        col_width: u32,
        row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        _modes: &[(Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        {
            let mut st = self.state.lock().unwrap();
            st.pty_requests += 1;
            if !self.config.accept_pty {
                st.pty_rejections += 1;
                let _ = session.channel_failure(channel);
                return Ok(());
            }
            let tty = st.next_tty;
            st.next_tty += 1;
            st.sizes.insert(tty, (col_width, row_height));
            st.cwds.insert(tty, "/home/test".to_string());
            st.inputs.insert(tty, Vec::new());
            st.channel_to_tty.insert(channel, tty);
            self.local_channels.insert(channel, tty);
        }
        let _ = session.channel_success(channel);
        Ok(())
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        {
            let mut st = self.state.lock().unwrap();
            st.channel_opens += 1;
        }
        if !self.config.accept_shell {
            let _ = session.channel_failure(channel);
            return Ok(());
        }
        let tty = {
            let mut st = self.state.lock().unwrap();
            st.shell_requests += 1;
            let tty = *st.channel_to_tty.get(&channel).unwrap_or(&9999);
            st.handles.insert(tty, (session.handle(), channel));
            tty
        };
        let _ = session.channel_success(channel);
        push_output_now(session, channel, &format!("mock-ssh ready tty={tty}\r\n$ "));
        Ok(())
    }

    async fn window_change_request(
        &mut self,
        channel: ChannelId,
        col_width: u32,
        row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        let mut st = self.state.lock().unwrap();
        if let Some(tty) = st.channel_to_tty.get(&channel).copied() {
            st.sizes.insert(tty, (col_width, row_height));
        }
        Ok(())
    }

    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let mut respond: Vec<String> = Vec::new();
        {
            let mut st = self.state.lock().unwrap();
            let Some(tty) = st.channel_to_tty.get(&channel).copied() else {
                return Ok(());
            };
            let mut lines: Vec<String> = Vec::new();
            st.raw_inputs
                .entry(tty)
                .or_default()
                .extend_from_slice(data);
            {
                let buf = st.inputs.entry(tty).or_default();
                buf.extend_from_slice(data);
                while let Some(pos) = buf.iter().position(|b| *b == b'\r' || *b == b'\n') {
                    let line_bytes: Vec<u8> = buf.drain(..=pos).collect();
                    let mut line =
                        String::from_utf8_lossy(&line_bytes[..line_bytes.len() - 1]).to_string();
                    line = line.trim_end_matches('\n').to_string();
                    lines.push(line);
                }
            }
            for line in lines {
                respond.push(format!("$ {line}\r\n"));
                match line.as_str() {
                    "pwd" => respond.push(format!(
                        "{}\r\n",
                        st.cwds.get(&tty).cloned().unwrap_or_default()
                    )),
                    "tty" => respond.push(format!("/dev/pts/{}\r\n", tty + 1)),
                    "stty size" => {
                        let (cols, rows) = st.sizes.get(&tty).copied().unwrap_or((80, 24));
                        respond.push(format!("{rows} {cols}\r\n"));
                    }
                    other if other.starts_with("cd ") => {
                        let target = other.trim_start_matches("cd ").trim();
                        let next = if target.starts_with('/') {
                            target.to_string()
                        } else if target == ".." {
                            "/home".to_string()
                        } else {
                            format!(
                                "{}/{}",
                                st.cwds.get(&tty).cloned().unwrap_or_default(),
                                target
                            )
                        };
                        st.cwds.insert(tty, next);
                    }
                    other if other.starts_with("echo ") => {
                        respond.push(format!("{}\r\n", &other[5..]));
                    }
                    _ => {}
                }
            }
            if data.contains(&0x03) {
                respond.push("^C\r\n".to_string());
            }
        }
        for text in respond {
            push_output_now(session, channel, &text);
        }
        Ok(())
    }

    async fn channel_close(
        &mut self,
        channel: ChannelId,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        let was_local = self.local_channels.remove(&channel).is_some();
        let was_tracked = self.all_channels.remove(&channel);
        if was_local || was_tracked {
            self.active_sessions = self.active_sessions.saturating_sub(1);
            if was_local {
                let mut st = self.state.lock().unwrap();
                st.channel_closes += 1;
                if let Some(tty) = st.channel_to_tty.get(&channel).copied() {
                    st.handles.remove(&tty);
                }
            }
        }
        Ok(())
    }

    async fn channel_eof(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channel_close(channel, session).await
    }
}

impl TestSshServer {
    pub fn start(config: ServerConfig) -> Self {
        Self::start_with_forward(config, None)
    }
    pub fn start_with_forward(config: ServerConfig, forward_port: Option<u16>) -> Self {
        let state = Arc::new(Mutex::new(ServerState::default()));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<(u16, tokio::runtime::Handle)>();
        let (shutdown_tx, mut shutdown_rx) = tokio::sync::oneshot::channel::<()>();
        let state_thread = state.clone();
        let config_thread = config.clone();
        let join = std::thread::Builder::new()
            .name("termpier-test-ssh-server".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(1)
                    .enable_all()
                    .build()
                    .unwrap();
                let handle = rt.handle().clone();
                rt.block_on(async move {
                    let std_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                    std_listener.set_nonblocking(true).unwrap();
                    let port = std_listener.local_addr().unwrap().port();
                    let listener = tokio::net::TcpListener::from_std(std_listener).unwrap();
                    let mut server_cfg = russh::server::Config {
                        auth_rejection_time: Duration::from_millis(20),
                        ..Default::default()
                    };
                    server_cfg
                        .keys
                        .push(PrivateKey::random(&mut OsRng, Algorithm::Ed25519).unwrap());
                    let server_cfg = Arc::new(server_cfg);
                    let mut server = ServerImpl {
                        forward_port,
                        state: state_thread,
                        config: config_thread,
                        next_conn: 0,
                    };
                    let mut running = server.run_on_socket(server_cfg, &listener);
                    let _ = ready_tx.send((port, handle));
                    tokio::select! {
                        _ = &mut running => {},
                        _ = &mut shutdown_rx => {},
                    }
                });
            })
            .unwrap();
        let (port, rt) = ready_rx.recv().unwrap();
        Self {
            port,
            state,
            rt,
            shutdown: Some(shutdown_tx),
            join: Some(join),
            config,
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        let st = self.state.lock().unwrap();
        Snapshot {
            auth_attempts: st.auth_attempts,
            auth_successes: st.auth_successes,
            channel_opens: st.channel_opens,
            channel_rejections: st.channel_rejections,
            channel_closes: st.channel_closes,
            pty_requests: st.pty_requests,
            shell_requests: st.shell_requests,
            pty_rejections: st.pty_rejections,
            publickey_successes: st.publickey_successes,
            keyboard_rounds_served: st.keyboard_rounds_served,
            keyboard_successes: st.keyboard_successes,
            sftp_subsystem_requests: st.sftp_subsystem_requests,
            sftp_subsystem_rejections: st.sftp_subsystem_rejections,
            sftp_opendirs: st.sftp_opendirs,
            sftp_readdirs: st.sftp_readdirs,
            sftp_closes: st.sftp_closes,
            exec_requests: st.exec_requests,
            exec_rejections: st.exec_rejections,
            exec_commands: st.exec_commands.clone(),
            inputs: st.inputs.clone(),
            raw_inputs: st.raw_inputs.clone(),
            sizes: st.sizes.clone(),
            cwds: st.cwds.clone(),
            tty_count: st.next_tty,
        }
    }

    /// Sends raw output from the test server into a channel identified by tty index.
    pub fn send_output(&self, tty: usize, text: &str) {
        let (handle, channel) = {
            let st = self.state.lock().unwrap();
            match st.handles.get(&tty) {
                Some((h, c)) => (h.clone(), *c),
                None => return,
            }
        };
        let data = text.as_bytes().to_vec();
        let _ = self
            .rt
            .block_on(async move { handle.data(channel, CryptoVec::from(data)).await });
    }

    /// Server-side close of one channel (simulates a remote shell exiting).
    pub fn close_channel(&self, tty: usize) {
        let (handle, channel) = {
            let st = self.state.lock().unwrap();
            match st.handles.get(&tty) {
                Some((h, c)) => (h.clone(), *c),
                None => return,
            }
        };
        let _ = self.rt.block_on(async move { handle.close(channel).await });
    }

    /// Server-initiated whole-connection disconnect (sends SSH_MSG_DISCONNECT).
    pub fn disconnect_all(&self) {
        // HashMap order is unspecified. After a workspace is reopened, old
        // handles can still be present; disconnecting only values().next()
        // could repeatedly pick a dead handle and never notify the live
        // connection. Tear down every registered connection instead.
        let handles: Vec<_> = {
            let st = self.state.lock().unwrap();
            st.handles.values().map(|(h, _)| h.clone()).collect()
        };
        for handle in handles {
            let _ = self.rt.block_on(async move {
                handle
                    .disconnect(
                        russh::Disconnect::ByApplication,
                        "test server disconnected".to_string(),
                        String::new(),
                    )
                    .await
            });
        }
    }

    pub fn is_alive(&self) -> bool {
        self.join
            .as_ref()
            .map(|j| !j.is_finished())
            .unwrap_or(false)
    }
}

impl Drop for TestSshServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}
