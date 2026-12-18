//! Real SSH transport worker and event/intent types (B02).
//!
//! The UI never owns a network connection. It sends \`SshCommand\` intents over
//! a channel to one background thread running a Tokio runtime; that thread
//! owns the russh transports/channels and emits \`SshEvent\` projections back.
//! Every event carries workspace/host id, connection generation and — where a
//! terminal is involved — terminal id and request id.

use crate::store::{KnownHostKey, Profile, Store};
use russh::client;
use russh::keys::{HashAlg, PublicKey};
use russh::{ChannelMsg, ChannelOpenFailure, Disconnect};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle as ThreadJoinHandle};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, Mutex};
use zeroize::Zeroizing;

pub type RequestId = u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SshErrorKind {
    Network,
    Timeout,
    AuthFailed,
    HostKeyRejected,
    OpenRejected,
    PtyRejected,
    ShellRejected,
    Disconnected,
    Protocol,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SshStatus {
    Connecting,
    VerifyingHostKey,
    Authenticating,
    Connected,
    Closed,
    Interrupted { reason: String },
    Failed { reason: String, kind: SshErrorKind },
}

/// Events emitted by the SSH worker. Every variant is bound to a host id and
/// generation; terminal events additionally carry terminal/request ids.
#[derive(Clone, Debug)]
pub enum SshEvent {
    Status {
        host_id: String,
        generation: u64,
        status: SshStatus,
    },
    HostKeyPrompt {
        host_id: String,
        generation: u64,
        prompt_id: u64,
        host: String,
        port: u16,
        algorithm: String,
        fingerprint: String,
        /// True when this endpoint already had a different trusted key.
        changed: bool,
        previous: Vec<String>,
    },
    TerminalOpened {
        host_id: String,
        generation: u64,
        terminal_id: String,
        request_id: RequestId,
        initial: bool,
    },
    TerminalOpenFailed {
        host_id: String,
        generation: u64,
        terminal_id: String,
        request_id: RequestId,
        kind: SshErrorKind,
        reason: String,
        initial: bool,
    },
    Output {
        host_id: String,
        generation: u64,
        terminal_id: String,
        request_id: RequestId,
        data: Vec<u8>,
    },
    TerminalExited {
        host_id: String,
        generation: u64,
        terminal_id: String,
        request_id: RequestId,
        exit_code: Option<u32>,
        reason: Option<String>,
    },
    Disconnected {
        host_id: String,
        generation: u64,
        reason: String,
    },
}

/// UI intents delivered to the SSH worker. Passwords live only in
/// \`Zeroizing<String>\` here and in the connection task until authentication
/// completes; they are never stored, logged or included in events.
pub enum SshCommand {
    Connect {
        host_id: String,
        generation: u64,
        host: String,
        port: u16,
        username: String,
        password: Zeroizing<String>,
        initial_terminal_id: String,
        request_id: RequestId,
        cols: u32,
        rows: u32,
    },
    HostKeyDecision {
        host_id: String,
        generation: u64,
        prompt_id: u64,
        accept: bool,
    },
    OpenTerminal {
        host_id: String,
        generation: u64,
        terminal_id: String,
        request_id: RequestId,
        cols: u32,
        rows: u32,
    },
    Input {
        host_id: String,
        generation: u64,
        terminal_id: String,
        request_id: RequestId,
        data: Vec<u8>,
    },
    Resize {
        host_id: String,
        generation: u64,
        terminal_id: String,
        cols: u32,
        rows: u32,
    },
    CloseTerminal {
        host_id: String,
        generation: u64,
        terminal_id: String,
        request_id: RequestId,
    },
    Disconnect {
        host_id: String,
        generation: u64,
    },
}

impl SshCommand {
    fn key(&self) -> (&str, u64) {
        match self {
            SshCommand::Connect {
                host_id,
                generation,
                ..
            }
            | SshCommand::HostKeyDecision {
                host_id,
                generation,
                ..
            }
            | SshCommand::OpenTerminal {
                host_id,
                generation,
                ..
            }
            | SshCommand::Input {
                host_id,
                generation,
                ..
            }
            | SshCommand::Resize {
                host_id,
                generation,
                ..
            }
            | SshCommand::CloseTerminal {
                host_id,
                generation,
                ..
            }
            | SshCommand::Disconnect {
                host_id,
                generation,
                ..
            } => (host_id.as_str(), *generation),
        }
    }
}

/// Handle owned by the application/UI. Dropping it stops the worker thread.
pub struct SshWorker {
    cmd_tx: Option<mpsc::UnboundedSender<SshCommand>>,
    events: Option<std::sync::mpsc::Receiver<SshEvent>>,
    join: Option<ThreadJoinHandle<()>>,
}

impl SshWorker {
    /// Starts the single background SSH worker thread. No socket is opened
    /// until the first \`SshCommand::Connect\` is sent.
    pub fn spawn(db_path: &Path, profile: Profile) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        // Bounded projection queue: a slow UI blocks SSH event delivery (TCP
        // backpressure) instead of allowing an unbounded terminal flood.
        let (event_tx, event_rx) = std::sync::mpsc::sync_channel::<SshEvent>(256);
        let db_path = db_path.to_path_buf();
        let join = thread::Builder::new()
            .name("termpier-ssh".into())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(1)
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(_) => return,
                };
                rt.block_on(worker_main(cmd_rx, event_tx, db_path, profile));
            })
            .ok();
        Self {
            cmd_tx: Some(cmd_tx),
            events: Some(event_rx),
            join,
        }
    }

    pub fn send(&self, command: SshCommand) -> bool {
        self.cmd_tx
            .as_ref()
            .map(|tx| tx.send(command).is_ok())
            .unwrap_or(false)
    }

    /// Non-blocking poll used once per UI frame.
    pub fn try_recv(&self) -> Option<SshEvent> {
        self.events.as_ref()?.try_recv().ok()
    }
}

impl Drop for SshWorker {
    fn drop(&mut self) {
        self.cmd_tx.take();
        // Drop the event receiver first so a worker blocked on a full bounded
        // queue unblocks immediately, then wait for the thread to stop.
        self.events.take();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

// ---------------------------------------------------------------- worker core

enum ConnCommand {
    OpenTerminal {
        terminal_id: String,
        request_id: RequestId,
        cols: u32,
        rows: u32,
    },
    Input {
        terminal_id: String,
        data: Vec<u8>,
    },
    Resize {
        terminal_id: String,
        cols: u32,
        rows: u32,
    },
    CloseTerminal {
        terminal_id: String,
    },
    Shutdown,
}

enum ConnEvent {
    Output {
        terminal_id: String,
        request_id: RequestId,
        data: Vec<u8>,
    },
    ExitStatus {
        terminal_id: String,
        code: u32,
    },
    ChannelClosed {
        terminal_id: String,
        request_id: RequestId,
        reason: Option<String>,
    },
}

struct TerminalHandle {
    writer: russh::ChannelWriteHalf<client::Msg>,
    read_task: tokio::task::JoinHandle<()>,
}

async fn worker_main(
    mut cmd_rx: mpsc::UnboundedReceiver<SshCommand>,
    event_tx: std::sync::mpsc::SyncSender<SshEvent>,
    db_path: PathBuf,
    profile: Profile,
) {
    let mut connections: HashMap<String, (u64, mpsc::UnboundedSender<ConnCommand>)> =
        HashMap::new();
    let pending_hostkeys: Arc<Mutex<HashMap<u64, oneshot::Sender<bool>>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let prompt_counter = Arc::new(AtomicU64::new(1));
    while let Some(command) = cmd_rx.recv().await {
        match command {
            SshCommand::Connect {
                host_id,
                generation,
                host,
                port,
                username,
                password,
                initial_terminal_id,
                request_id,
                cols,
                rows,
            } => {
                if let Some((_, old_tx)) = connections.remove(&host_id) {
                    let _ = old_tx.send(ConnCommand::Shutdown);
                }
                let (conn_tx, conn_rx) = mpsc::unbounded_channel();
                connections.insert(host_id.clone(), (generation, conn_tx));
                let event_tx = event_tx.clone();
                let pending = pending_hostkeys.clone();
                let prompt_counter = prompt_counter.clone();
                let db_path = db_path.clone();
                tokio::spawn(async move {
                    run_connection(
                        host_id,
                        generation,
                        host,
                        port,
                        username,
                        password,
                        initial_terminal_id,
                        request_id,
                        cols,
                        rows,
                        conn_rx,
                        event_tx,
                        pending,
                        prompt_counter,
                        db_path,
                        profile,
                    )
                    .await;
                });
            }
            SshCommand::HostKeyDecision {
                host_id: _,
                generation: _,
                prompt_id,
                accept,
            } => {
                if let Some(tx) = pending_hostkeys.lock().await.remove(&prompt_id) {
                    let _ = tx.send(accept);
                }
            }
            other => {
                let (host_id, generation) = other.key();
                if let Some((current_generation, conn_tx)) = connections.get(host_id) {
                    if *current_generation == generation {
                        let conn_cmd = match other {
                            SshCommand::OpenTerminal {
                                terminal_id,
                                request_id,
                                cols,
                                rows,
                                ..
                            } => Some(ConnCommand::OpenTerminal {
                                terminal_id,
                                request_id,
                                cols,
                                rows,
                            }),
                            SshCommand::Input {
                                terminal_id, data, ..
                            } => Some(ConnCommand::Input { terminal_id, data }),
                            SshCommand::Resize {
                                terminal_id,
                                cols,
                                rows,
                                ..
                            } => Some(ConnCommand::Resize {
                                terminal_id,
                                cols,
                                rows,
                            }),
                            SshCommand::CloseTerminal { terminal_id, .. } => {
                                Some(ConnCommand::CloseTerminal { terminal_id })
                            }
                            SshCommand::Disconnect { .. } => Some(ConnCommand::Shutdown),
                            _ => None,
                        };
                        if let Some(conn_cmd) = conn_cmd {
                            let _ = conn_tx.send(conn_cmd);
                        }
                    }
                }
            }
        }
    }
    for (_, (_, tx)) in connections.drain() {
        let _ = tx.send(ConnCommand::Shutdown);
    }
}

struct ClientHandler {
    host_id: String,
    generation: u64,
    host: String,
    port: u16,
    events: std::sync::mpsc::SyncSender<SshEvent>,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<bool>>>>,
    prompt_counter: Arc<AtomicU64>,
    db_path: PathBuf,
    profile: Profile,
}

impl client::Handler for ClientHandler {
    type Error = russh::Error;

    async fn check_server_key(&mut self, key: &PublicKey) -> Result<bool, Self::Error> {
        let algorithm = key.algorithm().as_str().to_string();
        let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
        let known: Vec<KnownHostKey> = Store::open(&self.db_path, self.profile)
            .and_then(|store| store.known_host_keys(&self.host, self.port))
            .unwrap_or_default();
        if let Some(record) = known.iter().find(|k| k.algorithm == algorithm) {
            if record.fingerprint == fingerprint {
                return Ok(true);
            }
        }
        let changed = !known.is_empty();
        let previous = known
            .iter()
            .map(|k| format!("{} {}", k.algorithm, k.fingerprint))
            .collect::<Vec<_>>();
        let prompt_id = self.prompt_counter.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(prompt_id, tx);
        let _ = self.events.send(SshEvent::HostKeyPrompt {
            host_id: self.host_id.clone(),
            generation: self.generation,
            prompt_id,
            host: self.host.clone(),
            port: self.port,
            algorithm: algorithm.clone(),
            fingerprint: fingerprint.clone(),
            changed,
            previous,
        });
        let accept = rx.await.unwrap_or(false);
        if !accept {
            return Ok(false);
        }
        // Only after the user explicitly accepted do we update trust storage.
        if let Ok(mut store) = Store::open(&self.db_path, self.profile) {
            let _ = store.trust_host_key(&self.host, self.port, &algorithm, &fingerprint);
        }
        Ok(true)
    }
}

fn open_failure(kind: SshErrorKind, reason: String) -> (SshErrorKind, String) {
    (kind, reason)
}

fn channel_open_failure(reason: ChannelOpenFailure) -> (SshErrorKind, String) {
    let detail = match reason {
        ChannelOpenFailure::AdministrativelyProhibited => {
            "administratively prohibited：服务器策略拒绝，可能达到该连接允许的会话数（如 MaxSessions）"
        }
        ChannelOpenFailure::ResourceShortage => "resource shortage：服务器资源不足",
        ChannelOpenFailure::ConnectFailed => "connect failed：服务器无法建立通道",
        ChannelOpenFailure::UnknownChannelType => "unknown channel type：服务器不支持会话通道",
        _ => "服务器拒绝了会话通道",
    };
    open_failure(
        SshErrorKind::OpenRejected,
        format!("服务器拒绝打开新会话（{detail}）。原终端未受影响。"),
    )
}

async fn request_reply(
    channel: &mut russh::Channel<client::Msg>,
    sent: Result<(), russh::Error>,
    stage: &str,
    kind: SshErrorKind,
) -> Result<(), (SshErrorKind, String)> {
    if let Err(e) = sent {
        return Err(open_failure(
            SshErrorKind::Protocol,
            format!("发送 {stage} 请求失败：{e}"),
        ));
    }
    loop {
        match channel.wait().await {
            Some(ChannelMsg::Success) => return Ok(()),
            Some(ChannelMsg::Failure) => {
                return Err(open_failure(
                    kind,
                    format!("服务器拒绝了{stage}请求（SSH_MSG_CHANNEL_FAILURE）。原终端未受影响。"),
                ))
            }
            Some(ChannelMsg::OpenFailure(reason)) => return Err(channel_open_failure(reason)),
            Some(ChannelMsg::Close) | Some(ChannelMsg::Eof) | None => {
                return Err(open_failure(
                    kind,
                    format!("服务器在{stage}阶段关闭了会话通道。原终端未受影响。"),
                ))
            }
            // Data/banner before the shell is unexpected; keep waiting for the reply.
            Some(_) => continue,
        }
    }
}

async fn open_terminal(
    handle: &client::Handle<ClientHandler>,
    terminal_id: &str,
    request_id: RequestId,
    cols: u32,
    rows: u32,
    internal_tx: &mpsc::Sender<ConnEvent>,
) -> Result<TerminalHandle, (SshErrorKind, String)> {
    let mut channel = match handle.channel_open_session().await {
        Ok(channel) => channel,
        Err(russh::Error::ChannelOpenFailure(reason)) => return Err(channel_open_failure(reason)),
        Err(e) => {
            return Err(open_failure(
                SshErrorKind::Network,
                format!("打开 SSH 会话通道失败：{e}"),
            ))
        }
    };
    let cols = cols.max(1);
    let rows = rows.max(1);
    let sent = channel
        .request_pty(true, "xterm-256color", cols, rows, 0, 0, &[])
        .await;
    if let Err(err) = request_reply(&mut channel, sent, "PTY", SshErrorKind::PtyRejected).await {
        let _ = channel.close().await;
        return Err(err);
    }
    let sent = channel.request_shell(true).await;
    if let Err(err) = request_reply(&mut channel, sent, "Shell", SshErrorKind::ShellRejected).await
    {
        let _ = channel.close().await;
        return Err(err);
    }
    let (mut read_half, write_half) = channel.split();
    let internal = internal_tx.clone();
    let tid = terminal_id.to_string();
    let read_task = tokio::spawn(async move {
        loop {
            match read_half.wait().await {
                Some(ChannelMsg::Data { data }) => {
                    if internal
                        .send(ConnEvent::Output {
                            terminal_id: tid.clone(),
                            request_id,
                            data: data.to_vec(),
                        })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Some(ChannelMsg::ExtendedData { data, .. }) => {
                    let _ = internal
                        .send(ConnEvent::Output {
                            terminal_id: tid.clone(),
                            request_id,
                            data: data.to_vec(),
                        })
                        .await;
                }
                Some(ChannelMsg::ExitStatus { exit_status }) => {
                    let _ = internal
                        .send(ConnEvent::ExitStatus {
                            terminal_id: tid.clone(),
                            code: exit_status,
                        })
                        .await;
                }
                Some(ChannelMsg::Close) => {
                    let _ = internal
                        .send(ConnEvent::ChannelClosed {
                            terminal_id: tid.clone(),
                            request_id,
                            reason: None,
                        })
                        .await;
                    break;
                }
                None => {
                    let _ = internal
                        .send(ConnEvent::ChannelClosed {
                            terminal_id: tid.clone(),
                            request_id,
                            reason: None,
                        })
                        .await;
                    break;
                }
                Some(ChannelMsg::OpenFailure(reason)) => {
                    let _ = internal
                        .send(ConnEvent::ChannelClosed {
                            terminal_id: tid.clone(),
                            request_id,
                            reason: Some(format!("{reason:?}")),
                        })
                        .await;
                    break;
                }
                _ => {}
            }
        }
    });
    Ok(TerminalHandle {
        writer: write_half,
        read_task,
    })
}

#[allow(clippy::too_many_arguments)]
async fn run_connection(
    host_id: String,
    generation: u64,
    host: String,
    port: u16,
    username: String,
    password: Zeroizing<String>,
    initial_terminal_id: String,
    initial_request_id: RequestId,
    initial_cols: u32,
    initial_rows: u32,
    mut conn_rx: mpsc::UnboundedReceiver<ConnCommand>,
    event_tx: std::sync::mpsc::SyncSender<SshEvent>,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<bool>>>>,
    prompt_counter: Arc<AtomicU64>,
    db_path: PathBuf,
    profile: Profile,
) {
    let send_status = |status: SshStatus| {
        let _ = event_tx.send(SshEvent::Status {
            host_id: host_id.clone(),
            generation,
            status,
        });
    };
    send_status(SshStatus::Connecting);
    send_status(SshStatus::VerifyingHostKey);
    let handler = ClientHandler {
        host_id: host_id.clone(),
        generation,
        host: host.clone(),
        port,
        events: event_tx.clone(),
        pending,
        prompt_counter,
        db_path,
        profile,
    };
    let config = Arc::new(client::Config {
        inactivity_timeout: None,
        keepalive_interval: None,
        ..Default::default()
    });
    let connect_fut = tokio::time::timeout(
        Duration::from_secs(120),
        client::connect(config, (host.as_str(), port), handler),
    );
    tokio::pin!(connect_fut);
    let connected = loop {
        tokio::select! {
            result = &mut connect_fut => break result,
            command = conn_rx.recv() => {
                match command {
                    Some(ConnCommand::Shutdown) | None => {
                        // Reconnect/replacement or worker shutdown cancels an
                        // in-flight handshake/host-key prompt without authenticating.
                        send_status(SshStatus::Closed);
                        return;
                    }
                    Some(_) => {
                        // No terminal exists yet; other commands are not valid here.
                    }
                }
            }
        }
    };
    let mut handle = match connected {
        Ok(Ok(handle)) => handle,
        Ok(Err(err)) => {
            let (kind, reason) = match err {
                russh::Error::UnknownKey => (
                    SshErrorKind::HostKeyRejected,
                    "主机密钥未被接受，连接已取消（没有信任该密钥）。".to_string(),
                ),
                russh::Error::ConnectionTimeout
                | russh::Error::InactivityTimeout
                | russh::Error::KeepaliveTimeout => {
                    (SshErrorKind::Timeout, "SSH 连接超时。".to_string())
                }
                other => (SshErrorKind::Network, format!("SSH 连接失败：{other}")),
            };
            send_status(SshStatus::Failed { reason, kind });
            return;
        }
        Err(_) => {
            send_status(SshStatus::Failed {
                reason: "SSH 连接或主机校验超时。".to_string(),
                kind: SshErrorKind::Timeout,
            });
            return;
        }
    };
    send_status(SshStatus::Authenticating);
    let auth = tokio::time::timeout(
        Duration::from_secs(30),
        handle.authenticate_password(username, password.as_str()),
    )
    .await;
    drop(password);
    match auth {
        Err(_) => {
            let _ = handle
                .disconnect(Disconnect::ByApplication, "authentication timeout", "")
                .await;
            send_status(SshStatus::Failed {
                reason: "认证超时：服务器未在限定时间内响应。".to_string(),
                kind: SshErrorKind::Timeout,
            });
            return;
        }
        Ok(Ok(result)) if result.success() => {}
        Ok(Ok(_)) => {
            let _ = handle
                .disconnect(Disconnect::ByApplication, "authentication failed", "")
                .await;
            send_status(SshStatus::Failed {
                reason: "认证失败：服务器拒绝了用户名或口令。".to_string(),
                kind: SshErrorKind::AuthFailed,
            });
            return;
        }
        Ok(Err(err)) => {
            let _ = handle
                .disconnect(Disconnect::ByApplication, "authentication error", "")
                .await;
            send_status(SshStatus::Failed {
                reason: format!("认证过程中连接中断：{err}"),
                kind: SshErrorKind::AuthFailed,
            });
            return;
        }
    }
    send_status(SshStatus::Connected);

    let (internal_tx, mut internal_rx) = mpsc::channel::<ConnEvent>(64);
    let mut terminals: HashMap<String, TerminalHandle> = HashMap::new();
    let mut exit_codes: HashMap<String, u32> = HashMap::new();

    match open_terminal(
        &handle,
        &initial_terminal_id,
        initial_request_id,
        initial_cols,
        initial_rows,
        &internal_tx,
    )
    .await
    {
        Ok(terminal) => {
            terminals.insert(initial_terminal_id.clone(), terminal);
            let _ = event_tx.send(SshEvent::TerminalOpened {
                host_id: host_id.clone(),
                generation,
                terminal_id: initial_terminal_id.clone(),
                request_id: initial_request_id,
                initial: true,
            });
        }
        Err((kind, reason)) => {
            let _ = event_tx.send(SshEvent::TerminalOpenFailed {
                host_id: host_id.clone(),
                generation,
                terminal_id: initial_terminal_id.clone(),
                request_id: initial_request_id,
                kind,
                reason,
                initial: true,
            });
        }
    }

    let mut ticker = tokio::time::interval(Duration::from_millis(80));
    let mut intentional_close = false;
    loop {
        tokio::select! {
            command = conn_rx.recv() => {
                match command {
                    Some(ConnCommand::OpenTerminal { terminal_id, request_id, cols, rows }) => {
                        match open_terminal(&handle, &terminal_id, request_id, cols, rows, &internal_tx).await {
                            Ok(terminal) => {
                                terminals.insert(terminal_id.clone(), terminal);
                                let _ = event_tx.send(SshEvent::TerminalOpened {
                                    host_id: host_id.clone(), generation, terminal_id,
                                    request_id, initial: false,
                                });
                            }
                            Err((kind, reason)) => {
                                let _ = event_tx.send(SshEvent::TerminalOpenFailed {
                                    host_id: host_id.clone(), generation, terminal_id,
                                    request_id, kind, reason, initial: false,
                                });
                            }
                        }
                    }
                    Some(ConnCommand::Input { terminal_id, data }) => {
                        if data.is_empty() { continue; }
                        if let Some(terminal) = terminals.get(&terminal_id) {
                            let _ = terminal.writer.data(std::io::Cursor::new(data)).await;
                        }
                    }
                    Some(ConnCommand::Resize { terminal_id, cols, rows }) => {
                        if let Some(terminal) = terminals.get(&terminal_id) {
                            let _ = terminal
                                .writer
                                .window_change(cols.max(1), rows.max(1), 0, 0)
                                .await;
                        }
                    }
                    Some(ConnCommand::CloseTerminal { terminal_id }) => {
                        if let Some(terminal) = terminals.remove(&terminal_id) {
                            terminal.read_task.abort();
                            let _ = terminal.writer.close().await;
                        }
                        exit_codes.remove(&terminal_id);
                        if terminals.is_empty() {
                            intentional_close = true;
                            let _ = handle
                                .disconnect(Disconnect::ByApplication, "all terminals closed", "")
                                .await;
                            send_status(SshStatus::Closed);
                            break;
                        }
                    }
                    Some(ConnCommand::Shutdown) | None => {
                        intentional_close = true;
                        let _ = handle
                            .disconnect(Disconnect::ByApplication, "client closing", "")
                            .await;
                        send_status(SshStatus::Closed);
                        break;
                    }
                }
            }
            event = internal_rx.recv() => {
                match event {
                    Some(ConnEvent::Output { terminal_id, request_id, data }) => {
                        if terminals.contains_key(&terminal_id) {
                            let _ = event_tx.send(SshEvent::Output {
                                host_id: host_id.clone(), generation, terminal_id,
                                request_id, data,
                            });
                        }
                    }
                    Some(ConnEvent::ExitStatus { terminal_id, code }) => {
                        exit_codes.insert(terminal_id, code);
                    }
                    Some(ConnEvent::ChannelClosed { terminal_id, request_id, reason }) => {
                        if let Some(terminal) = terminals.remove(&terminal_id) {
                            drop(terminal.read_task);
                            let exit_code = exit_codes.remove(&terminal_id);
                            let _ = event_tx.send(SshEvent::TerminalExited {
                                host_id: host_id.clone(), generation, terminal_id: terminal_id.clone(),
                                request_id, exit_code, reason,
                            });
                            if terminals.is_empty() {
                                if handle.is_closed() {
                                    // The transport itself dropped; this is an involuntary
                                    // interruption, not a local channel close. Leave
                                    // intentional_close=false so Disconnected is emitted.
                                    break;
                                }
                                // No other channel users on this healthy transport: close it.
                                let _ = handle
                                    .disconnect(Disconnect::ByApplication, "all terminals ended", "")
                                    .await;
                                send_status(SshStatus::Closed);
                                intentional_close = true;
                                break;
                            }
                        }
                    }
                    None => {}
                }
            }
            _ = ticker.tick() => {
                if handle.is_closed() {
                    break;
                }
            }
        }
    }
    for (_, terminal) in terminals.drain() {
        terminal.read_task.abort();
    }
    if !intentional_close {
        for (_, _) in exit_codes.drain() {}
        let _ = event_tx.send(SshEvent::Disconnected {
            host_id: host_id.clone(),
            generation,
            reason: "SSH 连接已断开；旧终端为只读历史，请手动重连。".to_string(),
        });
    }
}

/// Maps an internal terminal-open failure kind to a short machine-friendly tag.
impl SshErrorKind {
    pub fn tag(self) -> &'static str {
        match self {
            SshErrorKind::Network => "network",
            SshErrorKind::Timeout => "timeout",
            SshErrorKind::AuthFailed => "auth",
            SshErrorKind::HostKeyRejected => "host_key_rejected",
            SshErrorKind::OpenRejected => "open_rejected",
            SshErrorKind::PtyRejected => "pty_rejected",
            SshErrorKind::ShellRejected => "shell_rejected",
            SshErrorKind::Disconnected => "disconnected",
            SshErrorKind::Protocol => "protocol",
        }
    }
}
