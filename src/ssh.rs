//! Real SSH transport worker and event/intent types (B02).
//!
//! The UI never owns a network connection. It sends \`SshCommand\` intents over
//! a channel to one background thread running a Tokio runtime; that thread
//! owns the russh transports/channels and emits \`SshEvent\` projections back.
//! Every event carries workspace/host id, connection generation and — where a
//! terminal is involved — terminal id and request id.

use crate::m1::errors::sanitize_text;
use crate::model::AuthMethod;
use crate::monitor;
use crate::sftp_ops::{
    execute_action, execute_delete, SftpDeleteSummary, SftpFsAction, SftpFsOutcome,
    SftpPathExpectation,
};
pub use crate::sftp_ops::{
    RemoteTextDocument as SftpTextDocument, RemoteTextSnapshot as SftpTextSnapshot,
    SftpFsAction as SftpFileAction, SftpFsOutcome as SftpFileOutcome, SftpSaveConflictKind,
    SftpTextSaveRequest as SftpTextSave,
};
use crate::sftp_transfer::{execute_transfer, TransferControl};
pub use crate::sftp_transfer::{
    SftpConflictResolution, SftpTransferKind, SftpTransferPhase, SftpTransferResult,
    SftpTransferSummary,
};
use crate::store::{KnownHostKey, Profile, Store};
use russh::client;
use russh::keys::{load_secret_key, HashAlg, PrivateKeyWithHashAlg, PublicKey};
use russh::{ChannelMsg, ChannelOpenFailure, Disconnect};
use russh_sftp::client::error::Error as SftpClientError;
use russh_sftp::client::rawsession::RawSftpSession;
use russh_sftp::protocol::{FileType, SftpHandle, StatusCode};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle as ThreadJoinHandle};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use zeroize::Zeroizing;

mod route;
mod transport;
pub use route::ProxyRoute;

pub type RequestId = u64;

/// Upper bound of entries returned for a single directory listing. Larger
/// remote directories are truncated and flagged to the UI (they are never
/// fetched as a whole tree).
pub const SFTP_MAX_ENTRIES: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SftpEntryKind {
    Directory,
    File,
    Symlink,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SftpEntry {
    pub name: String,
    pub kind: SftpEntryKind,
    pub size: u64,
    /// ls-style permission string, e.g. "drwxr-xr-x".
    pub permissions: String,
    /// Raw SFTP permission bits (type + mode).
    pub mode: u32,
    /// Modification time as Unix seconds when the server supplied it.
    pub modified: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SftpErrorKind {
    OpenRejected,
    SubsystemRejected,
    PermissionDenied,
    NoSuchFile,
    NotDirectory,
    Timeout,
    Disconnected,
    Protocol,
    Failure,
}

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
    KeyFile,
    AgentUnavailable,
    KeyboardInteractive,
    Cancelled,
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
    /// Current server in a routed workspace. Intermediate hops own no terminals.
    RouteStep {
        host_id: String,
        generation: u64,
        label: String,
    },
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
    /// Successful directory listing response for one SFTP request. The
    /// request id/generation let the UI discard late responses after rapid
    /// navigation or reconnect.
    SftpDirectory {
        host_id: String,
        generation: u64,
        request_id: RequestId,
        path: String,
        entries: Vec<SftpEntry>,
        truncated: bool,
    },
    SftpError {
        host_id: String,
        generation: u64,
        request_id: RequestId,
        kind: SftpErrorKind,
        reason: String,
    },
    SftpTransferQueued {
        host_id: String,
        generation: u64,
        transfer_id: u64,
        kind_label: String,
        position: usize,
    },
    SftpTransferStarted {
        host_id: String,
        generation: u64,
        transfer_id: u64,
        kind_label: String,
    },
    SftpTransferProgress {
        host_id: String,
        generation: u64,
        transfer_id: u64,
        bytes_done: u64,
        total_bytes: u64,
        speed_bps: u64,
        eta_secs: Option<u64>,
        phase: SftpTransferPhase,
    },
    SftpTransferConflict {
        host_id: String,
        generation: u64,
        transfer_id: u64,
        name: String,
        source_path: String,
        target_path: String,
        target_is_local: bool,
        size: Option<u64>,
    },
    SftpTransferFinished {
        host_id: String,
        generation: u64,
        transfer_id: u64,
        kind_label: String,
        result: SftpTransferResult,
    },
    SftpFsOpFinished {
        host_id: String,
        generation: u64,
        request_id: RequestId,
        outcome: SftpFsOutcome,
    },
    SftpDeleteProgress {
        host_id: String,
        generation: u64,
        task_id: u64,
        done: u64,
        total: u64,
        current: String,
    },
    SftpDeleteFinished {
        host_id: String,
        generation: u64,
        task_id: u64,
        result: SftpDeleteSummary,
    },
    MonitorFast {
        host_id: String,
        generation: u64,
        /// Request id of the MonitorRefresh that caused this completed sample,
        /// when it was explicitly requested (periodic samples carry None).
        request_id: Option<RequestId>,
        state: monitor::MonitorUpdateState,
        data: Option<monitor::MonitorFastData>,
    },
    MonitorProcesses {
        host_id: String,
        generation: u64,
        request_id: Option<RequestId>,
        state: monitor::MonitorUpdateState,
        data: Option<monitor::MonitorProcessesData>,
    },
    MonitorSystem {
        host_id: String,
        generation: u64,
        request_id: Option<RequestId>,
        state: monitor::MonitorUpdateState,
        data: Option<monitor::MonitorSystemData>,
    },
    MonitorContainers {
        host_id: String,
        generation: u64,
        request_id: Option<RequestId>,
        state: monitor::MonitorUpdateState,
        data: Option<monitor::MonitorContainersData>,
    },
    /// A MonitorRefresh completed without producing a sample (for example the
    /// monitor panel was hidden before a job could run). Successful refreshes
    /// settle through the first tagged MonitorFast/Processes/System/Containers
    /// event instead.
    MonitorRefreshFinished {
        host_id: String,
        generation: u64,
        request_id: RequestId,
        ok: bool,
        error: Option<String>,
    },
    MonitorDockerStats {
        host_id: String,
        generation: u64,
        request_id: RequestId,
        captured_at_ms: i64,
        ok: bool,
        error: Option<String>,
        data: Vec<monitor::DockerStat>,
    },
    MonitorSignalResult {
        host_id: String,
        generation: u64,
        request_id: RequestId,
        pid: u32,
        action: monitor::ProcessSignalAction,
        outcome: monitor::ProcessSignalOutcome,
        message: String,
    },
    MonitorLogData {
        host_id: String,
        generation: u64,
        log_id: u64,
        stderr: bool,
        text: String,
    },
    MonitorLogFinished {
        host_id: String,
        generation: u64,
        log_id: u64,
        stopped: bool,
        truncated: bool,
        error: Option<String>,
    },
    /// Server challenge or a local, non-persistent jump credential. Responses use
    /// SshCommand::KeyboardInteractiveRespond and never persisted.
    KeyboardInteractivePrompt {
        local_jump_credential: bool,
        host_id: String,
        generation: u64,
        prompt_id: u64,
        name: String,
        instructions: String,
        prompts: Vec<(String, bool)>,
    },
    /// Non-secret result of an explicit opt-in credential save in the worker.
    CredentialSaved {
        host_id: String,
        generation: u64,
        credential_ref: String,
    },
    CredentialSaveFailed {
        host_id: String,
        generation: u64,
        message: String,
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
        /// Password for Password auth, or the optional passphrase for a
        /// public-key file. Always in-memory Zeroizing only.
        password: Zeroizing<String>,
        auth_method: AuthMethod,
        /// Public-key file path/reference only (not the key body).
        identity_file: Option<String>,
        /// If Some, save the accepted password/passphrase to the OS keyring
        /// ONLY after authentication succeeds. Never used for OTP replies.
        save_credential_ref: Option<String>,
        keepalive_secs: u32,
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
    /// Start an upload/download/remote clipboard task on the existing SFTP
    /// subsystem. The connection task queues tasks (bounded) and runs at most
    /// SFTP_MAX_CONCURRENT_TRANSFERS at once.
    SftpTransferStart {
        host_id: String,
        generation: u64,
        transfer_id: u64,
        kind: SftpTransferKind,
    },
    SftpTransferPause {
        host_id: String,
        generation: u64,
        transfer_id: u64,
        paused: bool,
    },
    SftpTransferCancel {
        host_id: String,
        generation: u64,
        transfer_id: u64,
    },
    /// Answer a SftpTransferConflict event. Routed by transfer_id directly to
    /// the waiting task (same transfer may ask for multiple conflicts).
    SftpConflictDecision {
        transfer_id: u64,
        resolution: SftpConflictResolution,
    },
    SftpFsOp {
        host_id: String,
        generation: u64,
        request_id: RequestId,
        action: SftpFsAction,
    },
    SftpDeleteStart {
        host_id: String,
        generation: u64,
        task_id: u64,
        paths: Vec<String>,
        recursive: bool,
        expected: Option<SftpPathExpectation>,
    },
    SftpDeleteCancel {
        host_id: String,
        generation: u64,
        task_id: u64,
    },
    /// List one remote directory over the existing authenticated Transport's
    /// lazily-opened SFTP subsystem channel. None means the login (home) dir.
    SftpList {
        host_id: String,
        generation: u64,
        request_id: RequestId,
        path: Option<String>,
    },
    MonitorConfigure {
        host_id: String,
        generation: u64,
        visible: bool,
        processes_expanded: bool,
        containers_expanded: bool,
    },
    MonitorRefresh {
        host_id: String,
        generation: u64,
        request_id: RequestId,
    },
    MonitorDockerStats {
        host_id: String,
        generation: u64,
        request_id: RequestId,
    },
    MonitorSignal {
        host_id: String,
        generation: u64,
        request_id: RequestId,
        action: monitor::ProcessSignalAction,
        identity: monitor::ProcessIdentity,
    },
    MonitorLogStart {
        host_id: String,
        generation: u64,
        log_id: u64,
        source: monitor::MonitorLogSource,
    },
    MonitorLogStop {
        host_id: String,
        generation: u64,
        log_id: u64,
    },
    /// Reply to a keyboard-interactive prompt. None cancels the login.
    /// Each answer is zeroized when dropped and never saved.
    KeyboardInteractiveRespond {
        host_id: String,
        generation: u64,
        prompt_id: u64,
        responses: Option<Vec<Zeroizing<String>>>,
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
            | SshCommand::KeyboardInteractiveRespond {
                host_id,
                generation,
                ..
            }
            | SshCommand::SftpList {
                host_id,
                generation,
                ..
            }
            | SshCommand::SftpTransferStart {
                host_id,
                generation,
                ..
            }
            | SshCommand::SftpTransferPause {
                host_id,
                generation,
                ..
            }
            | SshCommand::SftpTransferCancel {
                host_id,
                generation,
                ..
            }
            | SshCommand::SftpFsOp {
                host_id,
                generation,
                ..
            }
            | SshCommand::SftpDeleteStart {
                host_id,
                generation,
                ..
            }
            | SshCommand::SftpDeleteCancel {
                host_id,
                generation,
                ..
            }
            | SshCommand::MonitorConfigure {
                host_id,
                generation,
                ..
            }
            | SshCommand::MonitorRefresh {
                host_id,
                generation,
                ..
            }
            | SshCommand::MonitorDockerStats {
                host_id,
                generation,
                ..
            }
            | SshCommand::MonitorSignal {
                host_id,
                generation,
                ..
            }
            | SshCommand::MonitorLogStart {
                host_id,
                generation,
                ..
            }
            | SshCommand::MonitorLogStop {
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
            SshCommand::SftpConflictDecision { .. } => ("", 0),
        }
    }
}

/// Handle owned by the application/UI. Dropping it stops the worker thread.
pub struct SshWorker {
    cmd_tx: Option<mpsc::UnboundedSender<(SshCommand, Option<Box<ProxyRoute>>)>>,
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
        self.enqueue(command, None)
    }

    /// Submit the connection and its immutable route in a single queue entry.
    pub fn connect_via(&self, command: SshCommand, route: ProxyRoute) -> bool {
        let SshCommand::Connect {
            host,
            port,
            username,
            ..
        } = &command
        else {
            return false;
        };
        if !route.matches_target(host, *port, username) {
            return false;
        }
        self.enqueue(command, Some(route))
    }

    fn enqueue(&self, command: SshCommand, route: Option<ProxyRoute>) -> bool {
        self.cmd_tx
            .as_ref()
            .map(|tx| tx.send((command, route.map(Box::new))).is_ok())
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
    KeyboardInteractiveRespond {
        prompt_id: u64,
        responses: Option<Vec<Zeroizing<String>>>,
    },
    SftpList {
        request_id: RequestId,
        path: Option<String>,
    },
    SftpTransferStart {
        transfer_id: u64,
        kind: SftpTransferKind,
    },
    SftpTransferPause {
        transfer_id: u64,
        paused: bool,
    },
    SftpTransferCancel {
        transfer_id: u64,
    },
    SftpFsOp {
        request_id: RequestId,
        action: SftpFsAction,
    },
    SftpDeleteStart {
        task_id: u64,
        paths: Vec<String>,
        recursive: bool,
        expected: Option<SftpPathExpectation>,
    },
    SftpDeleteCancel {
        task_id: u64,
    },
    MonitorConfigure {
        visible: bool,
        processes_expanded: bool,
        containers_expanded: bool,
    },
    MonitorRefresh {
        request_id: RequestId,
    },
    MonitorDockerStats {
        request_id: RequestId,
    },
    MonitorSignal {
        request_id: RequestId,
        action: monitor::ProcessSignalAction,
        identity: monitor::ProcessIdentity,
    },
    MonitorLogStart {
        log_id: u64,
        source: monitor::MonitorLogSource,
    },
    MonitorLogStop {
        log_id: u64,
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
    SftpListed {
        request_id: RequestId,
        path: String,
        entries: Vec<SftpEntry>,
        truncated: bool,
    },
    SftpFailed {
        request_id: RequestId,
        kind: SftpErrorKind,
        reason: String,
    },
    SftpReady {
        result: SftpResult<Arc<SftpSessionInfo>>,
    },
    SftpOpDone {
        request_id: RequestId,
        outcome: SftpFsOutcome,
    },
    MonitorDone {
        kind: monitor::MonitorKind,
        result: Result<monitor::ExecOutput, String>,
        request_id: Option<RequestId>,
    },
}

struct TerminalHandle {
    writer: russh::ChannelWriteHalf<client::Msg>,
    read_task: tokio::task::JoinHandle<()>,
}

type PendingKey = std::sync::Mutex<Option<(u64, oneshot::Sender<bool>)>>;

struct ConnectionSlot {
    generation: u64,
    commands: mpsc::UnboundedSender<ConnCommand>,
    pending: std::sync::Weak<PendingKey>,
    cancel_setup: oneshot::Sender<()>,
}

impl ConnectionSlot {
    fn stop(self) {
        let _ = self.cancel_setup.send(());
        let _ = self.commands.send(ConnCommand::Shutdown);
    }
}

async fn worker_main(
    mut cmd_rx: mpsc::UnboundedReceiver<(SshCommand, Option<Box<ProxyRoute>>)>,
    event_tx: std::sync::mpsc::SyncSender<SshEvent>,
    db_path: PathBuf,
    profile: Profile,
) {
    let mut connections: HashMap<String, ConnectionSlot> = HashMap::new();
    let prompt_counter = Arc::new(AtomicU64::new(1));
    let pending_conflicts: Arc<
        std::sync::Mutex<HashMap<u64, mpsc::UnboundedSender<SftpConflictResolution>>>,
    > = Arc::new(std::sync::Mutex::new(HashMap::new()));
    while let Some((command, route)) = cmd_rx.recv().await {
        match command {
            SshCommand::Connect {
                host_id,
                generation,
                host,
                port,
                username,
                password,
                auth_method,
                identity_file,
                save_credential_ref,
                keepalive_secs,
                initial_terminal_id,
                request_id,
                cols,
                rows,
            } => {
                if let Some(old) = connections.remove(&host_id) {
                    old.stop();
                }
                let (conn_tx, conn_rx) = mpsc::unbounded_channel();
                let pending = Arc::new(PendingKey::new(None));
                let (cancel_setup, cancelled) = oneshot::channel();
                connections.insert(
                    host_id.clone(),
                    ConnectionSlot {
                        generation,
                        commands: conn_tx,
                        pending: Arc::downgrade(&pending),
                        cancel_setup,
                    },
                );
                let event_tx = event_tx.clone();
                let prompt_counter = prompt_counter.clone();
                let db_path = db_path.clone();
                let pending_conflicts = Arc::clone(&pending_conflicts);
                tokio::spawn(async move {
                    run_connection(
                        host_id,
                        generation,
                        host,
                        port,
                        username,
                        password,
                        auth_method,
                        identity_file,
                        save_credential_ref,
                        keepalive_secs,
                        initial_terminal_id,
                        request_id,
                        cols,
                        rows,
                        route.map(|boxed| *boxed),
                        cancelled,
                        conn_rx,
                        event_tx,
                        pending,
                        prompt_counter,
                        db_path,
                        profile,
                        pending_conflicts,
                    )
                    .await;
                });
            }
            SshCommand::HostKeyDecision {
                host_id,
                generation,
                prompt_id,
                accept,
            } => {
                if let Some(pending) = connections
                    .get(&host_id)
                    .filter(|slot| slot.generation == generation)
                    .and_then(|slot| slot.pending.upgrade())
                {
                    let mut prompt = pending.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some((_, tx)) = prompt.take_if(|(id, _)| *id == prompt_id) {
                        let _ = tx.send(accept);
                    }
                }
            }
            SshCommand::Disconnect {
                host_id,
                generation,
            } => {
                if connections
                    .get(&host_id)
                    .is_some_and(|slot| slot.generation == generation)
                {
                    if let Some(slot) = connections.remove(&host_id) {
                        slot.stop();
                    }
                }
            }
            SshCommand::SftpConflictDecision {
                transfer_id,
                resolution,
            } => {
                if let Some(tx) = pending_conflicts
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&transfer_id)
                {
                    let _ = tx.send(resolution);
                }
            }
            other => {
                let (host_id, generation) = other.key();
                if let Some(slot) = connections.get(host_id) {
                    if slot.generation == generation {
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
                            SshCommand::KeyboardInteractiveRespond {
                                prompt_id,
                                responses,
                                ..
                            } => Some(ConnCommand::KeyboardInteractiveRespond {
                                prompt_id,
                                responses,
                            }),
                            SshCommand::SftpList {
                                request_id, path, ..
                            } => Some(ConnCommand::SftpList { request_id, path }),
                            SshCommand::SftpTransferStart {
                                transfer_id, kind, ..
                            } => Some(ConnCommand::SftpTransferStart { transfer_id, kind }),
                            SshCommand::SftpTransferPause {
                                transfer_id,
                                paused,
                                ..
                            } => Some(ConnCommand::SftpTransferPause {
                                transfer_id,
                                paused,
                            }),
                            SshCommand::SftpTransferCancel { transfer_id, .. } => {
                                Some(ConnCommand::SftpTransferCancel { transfer_id })
                            }
                            SshCommand::SftpFsOp {
                                request_id, action, ..
                            } => Some(ConnCommand::SftpFsOp { request_id, action }),
                            SshCommand::SftpDeleteStart {
                                task_id,
                                paths,
                                recursive,
                                expected,
                                ..
                            } => Some(ConnCommand::SftpDeleteStart {
                                task_id,
                                paths,
                                recursive,
                                expected,
                            }),
                            SshCommand::SftpDeleteCancel { task_id, .. } => {
                                Some(ConnCommand::SftpDeleteCancel { task_id })
                            }
                            SshCommand::MonitorConfigure {
                                visible,
                                processes_expanded,
                                containers_expanded,
                                ..
                            } => Some(ConnCommand::MonitorConfigure {
                                visible,
                                processes_expanded,
                                containers_expanded,
                            }),
                            SshCommand::MonitorRefresh { request_id, .. } => {
                                Some(ConnCommand::MonitorRefresh { request_id })
                            }
                            SshCommand::MonitorDockerStats { request_id, .. } => {
                                Some(ConnCommand::MonitorDockerStats { request_id })
                            }
                            SshCommand::MonitorSignal {
                                request_id,
                                action,
                                identity,
                                ..
                            } => Some(ConnCommand::MonitorSignal {
                                request_id,
                                action,
                                identity,
                            }),
                            SshCommand::MonitorLogStart { log_id, source, .. } => {
                                Some(ConnCommand::MonitorLogStart { log_id, source })
                            }
                            SshCommand::MonitorLogStop { log_id, .. } => {
                                Some(ConnCommand::MonitorLogStop { log_id })
                            }
                            _ => None,
                        };
                        if let Some(conn_cmd) = conn_cmd {
                            let _ = slot.commands.send(conn_cmd);
                        }
                    }
                }
            }
        }
    }
    for (_, slot) in connections.drain() {
        slot.stop();
    }
}

struct ClientHandler {
    host_id: String,
    generation: u64,
    host: String,
    port: u16,
    events: std::sync::mpsc::SyncSender<SshEvent>,
    pending: std::sync::Weak<PendingKey>,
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
            .map_err(|_| russh::Error::UnknownKey)?;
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
        {
            let Some(pending) = self.pending.upgrade() else {
                return Ok(false);
            };
            *pending.lock().unwrap_or_else(|e| e.into_inner()) = Some((prompt_id, tx));
        }
        self.events
            .send(SshEvent::HostKeyPrompt {
                host_id: self.host_id.clone(),
                generation: self.generation,
                prompt_id,
                host: self.host.clone(),
                port: self.port,
                algorithm: algorithm.clone(),
                fingerprint: fingerprint.clone(),
                changed,
                previous,
            })
            .map_err(|_| russh::Error::UnknownKey)?;
        let accept = rx.await.unwrap_or(false);
        if !accept || self.pending.upgrade().is_none() {
            return Ok(false);
        }
        // Only after the user explicitly accepted do we update trust storage.
        Store::open(&self.db_path, self.profile)
            .and_then(|mut store| {
                store.confirm_host_key(&self.host, self.port, &algorithm, &fingerprint, &known)
            })
            .map_err(|_| russh::Error::UnknownKey)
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
async fn authenticate_password(
    handle: &mut client::Handle<ClientHandler>,
    username: &str,
    password: &str,
) -> Result<(), (SshErrorKind, String)> {
    let res = tokio::time::timeout(
        Duration::from_secs(30),
        handle.authenticate_password(username.to_string(), password.to_string()),
    )
    .await;
    match res {
        Err(_) => Err((
            SshErrorKind::Timeout,
            "认证超时：服务器未在限定时间内响应。".to_string(),
        )),
        Ok(Err(err)) => Err((SshErrorKind::Network, format!("认证过程中连接中断：{err}"))),
        Ok(Ok(result)) if result.success() => Ok(()),
        Ok(Ok(_)) => Err((
            SshErrorKind::AuthFailed,
            "认证失败：服务器拒绝了用户名或口令。".to_string(),
        )),
    }
}

async fn authenticate_public_key_file(
    handle: &mut client::Handle<ClientHandler>,
    username: &str,
    identity_file: Option<&str>,
    passphrase: &str,
) -> Result<(), (SshErrorKind, String)> {
    let Some(path) = identity_file.map(str::trim).filter(|p| !p.is_empty()) else {
        return Err((
            SshErrorKind::KeyFile,
            "未配置公钥文件路径；请填写私钥文件路径（只保存路径，不保存正文）。".to_string(),
        ));
    };
    let pass = if passphrase.is_empty() {
        None
    } else {
        Some(passphrase)
    };
    let key = load_secret_key(path, pass).map_err(|_| {
        (
            SshErrorKind::KeyFile,
            "无法读取或解析私钥文件：请检查文件路径与格式；若私钥已加密，请填写正确的私钥口令。错误提示不会回显私钥或口令。".to_string(),
        )
    })?;
    let hash_alg = handle
        .best_supported_rsa_hash()
        .await
        .ok()
        .flatten()
        .flatten();
    let res = tokio::time::timeout(
        Duration::from_secs(30),
        handle.authenticate_publickey(
            username.to_string(),
            PrivateKeyWithHashAlg::new(Arc::new(key), hash_alg),
        ),
    )
    .await;
    match res {
        Err(_) => Err((SshErrorKind::Timeout, "公钥认证超时。".to_string())),
        Ok(Err(err)) => Err((
            SshErrorKind::Network,
            format!("公钥认证过程中连接中断：{err}"),
        )),
        Ok(Ok(result)) if result.success() => Ok(()),
        Ok(Ok(_)) => Err((
            SshErrorKind::AuthFailed,
            "认证失败：服务器拒绝了该公钥（或私钥口令不正确）。".to_string(),
        )),
    }
}

async fn authenticate_agent(
    handle: &mut client::Handle<ClientHandler>,
    username: &str,
) -> Result<(), (SshErrorKind, String)> {
    #[cfg(windows)]
    {
        use russh::keys::agent::client::AgentClient;
        let pipe_path = std::env::var("TERMPIER_TEST_AGENT_PIPE")
            .unwrap_or_else(|_| r"\\.\pipe\openssh-ssh-agent".to_string());
        let mut agent = match tokio::time::timeout(
            Duration::from_secs(10),
            AgentClient::connect_named_pipe(pipe_path.as_str()),
        )
        .await
        {
            Ok(Ok(agent)) => agent,
            Ok(Err(err)) => {
                return Err((
                    SshErrorKind::AgentUnavailable,
                    format!(
                        "系统 SSH Agent 不可用：{err}。不会自动启动 Agent、导出私钥或添加身份。"
                    ),
                ))
            }
            Err(_) => {
                return Err((
                    SshErrorKind::AgentUnavailable,
                    "连接系统 SSH Agent 超时。".to_string(),
                ))
            }
        };
        let identities =
            match tokio::time::timeout(Duration::from_secs(20), agent.request_identities()).await {
                Err(_) => {
                    return Err((
                        SshErrorKind::Timeout,
                        "请求系统 SSH Agent 身份超时。".to_string(),
                    ))
                }
                Ok(Err(err)) => {
                    return Err((
                        SshErrorKind::AgentUnavailable,
                        format!("系统 SSH Agent 访问失败：{err}"),
                    ))
                }
                Ok(Ok(ids)) => ids,
            };
        if identities.is_empty() {
            return Err((
                SshErrorKind::AgentUnavailable,
                "系统 SSH Agent 中没有可用身份；不会擅自添加身份。".to_string(),
            ));
        }
        let mut accepted = false;
        for key in identities {
            let hash_alg = handle
                .best_supported_rsa_hash()
                .await
                .ok()
                .flatten()
                .flatten();
            let res = tokio::time::timeout(
                Duration::from_secs(20),
                handle.authenticate_publickey_with(username.to_string(), key, hash_alg, &mut agent),
            )
            .await;
            match res {
                Err(_) => return Err((SshErrorKind::Timeout, "SSH Agent 认证超时。".to_string())),
                Ok(Err(err)) => {
                    return Err((SshErrorKind::Protocol, format!("SSH Agent 签名失败：{err}")))
                }
                Ok(Ok(result)) if result.success() => {
                    accepted = true;
                    break;
                }
                Ok(Ok(_)) => continue,
            }
        }
        if accepted {
            Ok(())
        } else {
            Err((
                SshErrorKind::AuthFailed,
                "认证失败：系统 SSH Agent 中的身份均被服务器拒绝。".to_string(),
            ))
        }
    }
    #[cfg(unix)]
    {
        use russh::keys::agent::client::AgentClient;
        let mut agent =
            match tokio::time::timeout(Duration::from_secs(10), AgentClient::connect_env()).await {
                Ok(Ok(agent)) => agent,
                Ok(Err(err)) => {
                    return Err((
                        SshErrorKind::AgentUnavailable,
                        format!(
                        "系统 SSH Agent 不可用：{err}。不会自动启动 Agent、导出私钥或添加身份。"
                    ),
                    ))
                }
                Err(_) => {
                    return Err((
                        SshErrorKind::AgentUnavailable,
                        "连接系统 SSH Agent 超时。".to_string(),
                    ))
                }
            };
        let identities =
            match tokio::time::timeout(Duration::from_secs(20), agent.request_identities()).await {
                Err(_) => {
                    return Err((
                        SshErrorKind::Timeout,
                        "请求系统 SSH Agent 身份超时。".to_string(),
                    ))
                }
                Ok(Err(err)) => {
                    return Err((
                        SshErrorKind::AgentUnavailable,
                        format!("系统 SSH Agent 访问失败：{err}"),
                    ))
                }
                Ok(Ok(ids)) => ids,
            };
        if identities.is_empty() {
            return Err((
                SshErrorKind::AgentUnavailable,
                "系统 SSH Agent 中没有可用身份；不会擅自添加身份。".to_string(),
            ));
        }
        let mut accepted = false;
        for key in identities {
            let hash_alg = handle
                .best_supported_rsa_hash()
                .await
                .ok()
                .flatten()
                .flatten();
            let res = tokio::time::timeout(
                Duration::from_secs(20),
                handle.authenticate_publickey_with(username.to_string(), key, hash_alg, &mut agent),
            )
            .await;
            match res {
                Err(_) => return Err((SshErrorKind::Timeout, "SSH Agent 认证超时。".to_string())),
                Ok(Err(err)) => {
                    return Err((SshErrorKind::Protocol, format!("SSH Agent 签名失败：{err}")))
                }
                Ok(Ok(result)) if result.success() => {
                    accepted = true;
                    break;
                }
                Ok(Ok(_)) => continue,
            }
        }
        if accepted {
            Ok(())
        } else {
            Err((
                SshErrorKind::AuthFailed,
                "认证失败：系统 SSH Agent 中的身份均被服务器拒绝。".to_string(),
            ))
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (handle, username);
        Err((
            SshErrorKind::AgentUnavailable,
            "当前平台不支持系统 SSH Agent。".to_string(),
        ))
    }
}

fn silent_keyboard_round(name: &str, instructions: &str, prompts: &[client::Prompt]) -> bool {
    prompts.is_empty() && name.trim().is_empty() && instructions.trim().is_empty()
}

async fn keyboard_answers(
    conn_rx: &mut mpsc::UnboundedReceiver<ConnCommand>,
    prompt_id: u64,
    expected: usize,
) -> Result<Vec<Zeroizing<String>>, (SshErrorKind, String)> {
    // Unrelated commands and stale replies must not restart the input timeout.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
    loop {
        let cmd = tokio::time::timeout_at(deadline, conn_rx.recv())
            .await
            .map_err(|_| (SshErrorKind::Timeout, "等待键盘交互输入超时。".to_string()))?;
        match cmd {
            Some(ConnCommand::KeyboardInteractiveRespond {
                prompt_id: id,
                responses,
            }) if id == prompt_id => {
                let Some(answers) = responses else { break };
                if answers.len() != expected {
                    return Err((
                        SshErrorKind::KeyboardInteractive,
                        "键盘交互回复数量与服务器提示不匹配。".to_string(),
                    ));
                }
                return Ok(answers);
            }
            None | Some(ConnCommand::Shutdown) => break,
            _ => continue,
        }
    }
    Err((SshErrorKind::Cancelled, "已取消键盘交互认证。".to_string()))
}

#[cfg(test)]
mod keyboard_tests {
    use super::*;

    #[test]
    fn only_blank_zero_question_continuations_are_silent() {
        assert!(silent_keyboard_round("", " \r\n", &[]));
        assert!(!silent_keyboard_round("Notice", "", &[]));
        assert!(!silent_keyboard_round("", "Check your device", &[]));
        let question = client::Prompt {
            prompt: String::new(),
            echo: false,
        };
        assert!(!silent_keyboard_round("", "", &[question]));
    }

    #[tokio::test]
    async fn stale_response_and_cancel_cannot_answer_next_round() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        for (prompt_id, answer) in [(1, Some("old")), (1, None), (2, Some("new"))] {
            tx.send(ConnCommand::KeyboardInteractiveRespond {
                prompt_id,
                responses: answer.map(|s| vec![Zeroizing::new(s.to_owned())]),
            })
            .unwrap();
        }
        drop(tx);
        let answers = keyboard_answers(&mut rx, 2, 1).await.unwrap();
        assert_eq!(answers[0].as_str(), "new");
    }

    #[tokio::test]
    async fn count_mismatch_cancel_shutdown_and_closed_channel_fail_closed() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        for responses in [Some(vec![]), None] {
            tx.send(ConnCommand::KeyboardInteractiveRespond {
                prompt_id: 3,
                responses,
            })
            .unwrap();
        }
        tx.send(ConnCommand::Shutdown).unwrap();
        drop(tx);
        assert_eq!(
            keyboard_answers(&mut rx, 3, 1).await.unwrap_err().0,
            SshErrorKind::KeyboardInteractive
        );
        for _ in 0..3 {
            assert_eq!(
                keyboard_answers(&mut rx, 3, 1).await.unwrap_err().0,
                SshErrorKind::Cancelled
            );
        }
    }
}

async fn authenticate_keyboard_interactive(
    handle: &mut client::Handle<ClientHandler>,
    username: &str,
    host_id: &str,
    generation: u64,
    event_tx: &std::sync::mpsc::SyncSender<SshEvent>,
    conn_rx: &mut mpsc::UnboundedReceiver<ConnCommand>,
    prompt_counter: &Arc<AtomicU64>,
) -> Result<(), (SshErrorKind, String)> {
    use client::KeyboardInteractiveAuthResponse as Ki;
    let started = tokio::time::timeout(
        Duration::from_secs(30),
        handle.authenticate_keyboard_interactive_start(username.to_string(), None::<String>),
    )
    .await;
    let mut reply = match started {
        Err(_) => return Err((SshErrorKind::Timeout, "键盘交互认证超时。".to_string())),
        Ok(Err(err)) => {
            return Err((
                SshErrorKind::Network,
                format!("键盘交互认证启动失败：{err}"),
            ))
        }
        Ok(Ok(reply)) => reply,
    };
    let mut response_deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        match reply {
            Ki::Success => return Ok(()),
            Ki::Failure { .. } => {
                return Err((
                    SshErrorKind::AuthFailed,
                    "键盘交互认证被服务器拒绝或取消。".to_string(),
                ))
            }
            Ki::InfoRequest {
                name,
                instructions,
                prompts,
            } => {
                let plain = if silent_keyboard_round(&name, &instructions, &prompts) {
                    // OpenSSH/PAM can finish with a zero-question continuation.
                    // Acknowledge only an empty message; never swallow a notice.
                    Vec::new()
                } else {
                    let prompt_id = prompt_counter.fetch_add(1, Ordering::Relaxed);
                    let expected = prompts.len();
                    event_tx
                        .send(SshEvent::KeyboardInteractivePrompt {
                            local_jump_credential: false,
                            host_id: host_id.to_string(),
                            generation,
                            prompt_id,
                            name,
                            instructions,
                            prompts: prompts.into_iter().map(|p| (p.prompt, p.echo)).collect(),
                        })
                        .map_err(|_| {
                            (
                                SshErrorKind::Cancelled,
                                "界面已关闭，键盘交互认证取消。".to_string(),
                            )
                        })?;
                    let responses = keyboard_answers(conn_rx, prompt_id, expected).await?;
                    response_deadline = tokio::time::Instant::now() + Duration::from_secs(30);
                    // russh takes ownership of Vec<String>. Move the buffers only
                    // after checking the round, so discarded answers are zeroized.
                    responses
                        .into_iter()
                        .map(|mut s| std::mem::take(&mut *s))
                        .collect()
                };
                // A stream of empty continuations shares one network deadline.
                let next = tokio::time::timeout_at(
                    response_deadline,
                    handle.authenticate_keyboard_interactive_respond(plain),
                )
                .await;
                reply = match next {
                    Err(_) => {
                        return Err((SshErrorKind::Timeout, "键盘交互认证超时。".to_string()))
                    }
                    Ok(Err(err)) => {
                        return Err((SshErrorKind::Network, format!("键盘交互响应失败：{err}")))
                    }
                    Ok(Ok(reply)) => reply,
                };
            }
        }
    }
}

type SftpResult<T> = Result<T, (SftpErrorKind, String)>;

const SFTP_OPERATION_TIMEOUT: Duration = Duration::from_secs(15);
const SFTP_CLOSE_TIMEOUT: Duration = Duration::from_secs(1);
/// A single legitimate READDIR page may contain only `.`/`..` (or be empty).
/// Keep reading through such pages; only a long run of pages with no new
/// selectable entry is treated as a misbehaving-server no-progress guard.
const SFTP_MAX_CONSECUTIVE_IDLE_PAGES: usize = 64;

/// ls-style permission text including setuid/setgid/sticky special bits.
fn format_sftp_permissions(kind: SftpEntryKind, mode: u32) -> String {
    let type_char = match kind {
        SftpEntryKind::Directory => 'd',
        SftpEntryKind::File => '-',
        SftpEntryKind::Symlink => 'l',
        SftpEntryKind::Other => '?',
    };
    let mut out = String::with_capacity(10);
    out.push(type_char);
    let setuid = mode & 0o4000 != 0;
    let setgid = mode & 0o2000 != 0;
    let sticky = mode & 0o1000 != 0;
    let owner = (mode >> 6) & 0o7;
    let group = (mode >> 3) & 0o7;
    let other = mode & 0o7;
    out.push(if owner & 0b100 != 0 { 'r' } else { '-' });
    out.push(if owner & 0b010 != 0 { 'w' } else { '-' });
    out.push(match (owner & 0b001 != 0, setuid) {
        (true, true) => 's',
        (true, false) => 'x',
        (false, true) => 'S',
        (false, false) => '-',
    });
    out.push(if group & 0b100 != 0 { 'r' } else { '-' });
    out.push(if group & 0b010 != 0 { 'w' } else { '-' });
    out.push(match (group & 0b001 != 0, setgid) {
        (true, true) => 's',
        (true, false) => 'x',
        (false, true) => 'S',
        (false, false) => '-',
    });
    out.push(if other & 0b100 != 0 { 'r' } else { '-' });
    out.push(if other & 0b010 != 0 { 'w' } else { '-' });
    out.push(match (other & 0b001 != 0, sticky) {
        (true, true) => 't',
        (true, false) => 'x',
        (false, true) => 'T',
        (false, false) => '-',
    });
    out
}

fn sftp_channel_open_reason(reason: ChannelOpenFailure) -> String {
    let detail = match reason {
        ChannelOpenFailure::AdministrativelyProhibited => {
            "administratively prohibited：服务器策略拒绝，可能达到该连接允许的会话数（如 MaxSessions）"
        }
        ChannelOpenFailure::ResourceShortage => "resource shortage：服务器资源不足",
        ChannelOpenFailure::ConnectFailed => {
            "connect failed：服务器无法建立通道（OpenSSH 在达到 MaxSessions 等会话数上限时也会返回此原因）"
        }
        ChannelOpenFailure::UnknownChannelType => "unknown channel type：服务器不支持会话通道",
        _ => "服务器拒绝了会话通道",
    };
    format!("服务器拒绝打开 SFTP 会话通道（{detail}）。原终端未受影响。")
}

pub(crate) fn map_sftp_client_error(error: &SftpClientError) -> (SftpErrorKind, String) {
    match error {
        SftpClientError::Status(status) => match status.status_code {
            StatusCode::NoSuchFile => (
                SftpErrorKind::NoSuchFile,
                format!("目录不存在：{}", status.error_message),
            ),
            StatusCode::PermissionDenied => (
                SftpErrorKind::PermissionDenied,
                format!("权限被拒绝：{}", status.error_message),
            ),
            StatusCode::NoConnection | StatusCode::ConnectionLost => {
                (SftpErrorKind::Disconnected, "SFTP 连接已断开。".to_string())
            }
            StatusCode::OpUnsupported => (
                SftpErrorKind::Protocol,
                "服务器不支持该 SFTP 操作。".to_string(),
            ),
            _ => (
                SftpErrorKind::Failure,
                format!("SFTP 服务器错误：{}", status.error_message),
            ),
        },
        SftpClientError::Timeout => (SftpErrorKind::Timeout, "SFTP 请求超时。".to_string()),
        SftpClientError::IO(message) => (
            SftpErrorKind::Disconnected,
            format!("SFTP 连接中断：{message}"),
        ),
        SftpClientError::Limited(message) => (
            SftpErrorKind::Failure,
            format!("SFTP 请求超出服务器限制：{message}"),
        ),
        SftpClientError::UnexpectedPacket | SftpClientError::UnexpectedBehavior(_) => {
            (SftpErrorKind::Protocol, "SFTP 协议错误。".to_string())
        }
    }
}

fn now_unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Executes one fixed monitoring command on a NEW independent SSH exec channel
/// opened on the already-authenticated Transport. It never writes to an
/// interactive terminal channel and never authenticates again.
async fn exec_monitor_capture(
    handle: &client::Handle<ClientHandler>,
    command: &str,
    timeout_ms: u64,
    max_output: usize,
    max_stderr: usize,
) -> Result<monitor::ExecOutput, String> {
    let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
    let mut channel = match tokio::time::timeout_at(deadline, handle.channel_open_session()).await {
        Err(_) => return Err("等待打开监控 exec 会话通道超时（终端未受影响）".to_string()),
        Ok(Err(russh::Error::ChannelOpenFailure(reason))) => {
            return Err(format!(
            "服务器拒绝打开监控 exec 会话通道（connect failed：{}）；终端与其他 SFTP 功能不受影响",
            sftp_channel_open_reason(reason)
        ))
        }
        Ok(Err(err)) => return Err(format!("打开监控 exec 会话通道失败：{err}")),
        Ok(Ok(channel)) => channel,
    };
    if let Err(err) = channel.exec(true, command.as_bytes().to_vec()).await {
        let _ = channel.close().await;
        return Err(format!("发送固定监控 exec 请求失败：{err}"));
    }
    let mut stdout: Vec<u8> = Vec::new();
    let mut stderr: Vec<u8> = Vec::new();
    let mut exit_status: Option<u32> = None;
    let mut truncated = false;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            let _ = channel.close().await;
            return Err(format!(
                "监控采集超时（{} ms），本次结果丢弃并进入退避；终端未受影响",
                timeout_ms
            ));
        }
        let message = match tokio::time::timeout(remaining, channel.wait()).await {
            Err(_) => {
                let _ = channel.close().await;
                return Err(format!(
                    "监控采集超时（{} ms），本次结果丢弃并进入退避；终端未受影响",
                    timeout_ms
                ));
            }
            Ok(message) => message,
        };
        match message {
            Some(ChannelMsg::Success) => {}
            Some(ChannelMsg::Failure) => {
                let _ = channel.close().await;
                return Err("服务器拒绝监控 exec 请求（命令未执行，可能被策略限制）".to_string());
            }
            Some(ChannelMsg::Data { data }) => {
                let remaining = max_output.saturating_sub(stdout.len());
                if remaining == 0 {
                    truncated = true;
                    let _ = channel.close().await;
                    break;
                }
                let take = remaining.min(data.len());
                stdout.extend_from_slice(&data[..take]);
                if take < data.len() {
                    truncated = true;
                    let _ = channel.close().await;
                    break;
                }
            }
            Some(ChannelMsg::ExtendedData { data, .. }) => {
                let remaining = max_stderr.saturating_sub(stderr.len());
                let take = remaining.min(data.len());
                stderr.extend_from_slice(&data[..take]);
            }
            Some(ChannelMsg::ExitStatus { exit_status: code }) => {
                exit_status = Some(code);
            }
            Some(ChannelMsg::Eof) => {}
            Some(ChannelMsg::Close) | None => break,
            Some(_) => {}
        }
    }
    let _ = channel.close().await;
    let output = monitor::ExecOutput {
        stdout: String::from_utf8_lossy(&stdout).to_string(),
        stderr: String::from_utf8_lossy(&stderr).to_string(),
        exit_status,
        truncated,
    };
    if !truncated && exit_status.is_none() {
        return Err("监控 exec 通道在返回退出码前关闭，结果不可信".to_string());
    }
    Ok(output)
}

#[allow(clippy::too_many_arguments)]
async fn run_monitor_log(
    handle: Arc<client::Handle<ClientHandler>>,
    command: String,
    cancel: Arc<std::sync::atomic::AtomicBool>,
    events: mpsc::Sender<SshEvent>,
    host_id: String,
    generation: u64,
    log_id: u64,
) {
    let mut stopped = false;
    let mut truncated = false;
    let mut error: Option<String> = None;
    let mut channel =
        match tokio::time::timeout(Duration::from_secs(5), handle.channel_open_session()).await {
            Err(_) => {
                let _ = events
                    .send(SshEvent::MonitorLogFinished {
                        host_id,
                        generation,
                        log_id,
                        stopped: false,
                        truncated: false,
                        error: Some("等待打开日志 exec 通道超时".to_string()),
                    })
                    .await;
                return;
            }
            Ok(Err(russh::Error::ChannelOpenFailure(reason))) => {
                let _ = events
                    .send(SshEvent::MonitorLogFinished {
                        host_id,
                        generation,
                        log_id,
                        stopped: false,
                        truncated: false,
                        error: Some(format!(
                            "服务器拒绝打开日志 exec 通道（connect failed：{}）",
                            sftp_channel_open_reason(reason)
                        )),
                    })
                    .await;
                return;
            }
            Ok(Err(err)) => {
                let _ = events
                    .send(SshEvent::MonitorLogFinished {
                        host_id,
                        generation,
                        log_id,
                        stopped: false,
                        truncated: false,
                        error: Some(format!("打开日志 exec 通道失败：{err}")),
                    })
                    .await;
                return;
            }
            Ok(Ok(channel)) => channel,
        };
    if let Err(err) = channel.exec(true, command.into_bytes()).await {
        let _ = channel.close().await;
        let _ = events
            .send(SshEvent::MonitorLogFinished {
                host_id,
                generation,
                log_id,
                stopped: false,
                truncated: false,
                error: Some(format!("发送日志 exec 请求失败：{err}")),
            })
            .await;
        return;
    }
    let mut lines = 0usize;
    let mut bytes = 0usize;
    let mut exit_status: Option<u32> = None;
    loop {
        if cancel.load(Ordering::SeqCst) {
            stopped = true;
            let _ = channel.close().await;
            break;
        }
        let message = match tokio::time::timeout(Duration::from_millis(80), channel.wait()).await {
            Err(_) => continue,
            Ok(message) => message,
        };
        match message {
            Some(ChannelMsg::Success) => {}
            Some(ChannelMsg::Failure) => {
                error = Some("服务器拒绝日志 exec 请求".to_string());
                let _ = channel.close().await;
                break;
            }
            Some(ChannelMsg::Data { data }) => {
                let text = String::from_utf8_lossy(&data).to_string();
                let newlines = text.matches('\n').count();
                let mut piece = text.as_str();
                let mut cut = false;
                if lines >= monitor::LOG_MAX_LINES {
                    truncated = true;
                    break;
                }
                if lines + newlines > monitor::LOG_MAX_LINES {
                    let allow = monitor::LOG_MAX_LINES - lines;
                    let mut seen = 0usize;
                    let mut pos = 0usize;
                    for (idx, ch) in text.char_indices() {
                        if ch == '\n' {
                            seen += 1;
                            if seen >= allow {
                                pos = idx + 1;
                                break;
                            }
                        }
                    }
                    piece = &text[..pos];
                    truncated = true;
                    cut = true;
                }
                if bytes + piece.len() > monitor::LOG_MAX_BYTES {
                    let remain = monitor::LOG_MAX_BYTES.saturating_sub(bytes);
                    let mut pos = remain;
                    while pos > 0 && !piece.is_char_boundary(pos) {
                        pos -= 1;
                    }
                    piece = &piece[..pos];
                    truncated = true;
                    cut = true;
                }
                if !piece.is_empty() {
                    lines += piece.matches('\n').count();
                    bytes += piece.len();
                    let _ = events
                        .send(SshEvent::MonitorLogData {
                            host_id: host_id.clone(),
                            generation,
                            log_id,
                            stderr: false,
                            text: sanitize_text(piece),
                        })
                        .await;
                }
                if cut {
                    let _ = channel.close().await;
                    break;
                }
            }
            Some(ChannelMsg::ExtendedData { data, .. }) => {
                let text = sanitize_text(&String::from_utf8_lossy(&data));
                if bytes + text.len() > monitor::LOG_MAX_BYTES {
                    truncated = true;
                    let _ = channel.close().await;
                    break;
                }
                bytes += text.len();
                lines += text.matches('\n').count();
                if lines > monitor::LOG_MAX_LINES {
                    truncated = true;
                    let _ = channel.close().await;
                    break;
                }
                let _ = events
                    .send(SshEvent::MonitorLogData {
                        host_id: host_id.clone(),
                        generation,
                        log_id,
                        stderr: true,
                        text,
                    })
                    .await;
            }
            Some(ChannelMsg::ExitStatus { exit_status: code }) => {
                exit_status = Some(code);
            }
            Some(ChannelMsg::Eof) => {}
            Some(ChannelMsg::Close) | None => break,
            Some(_) => {}
        }
    }
    let _ = channel.close().await;
    if error.is_none() && exit_status.is_some_and(|code| code != 0) && !truncated && !stopped {
        error = Some(format!("日志命令退出码 {:?}", exit_status));
    }
    let _ = events
        .send(SshEvent::MonitorLogFinished {
            host_id,
            generation,
            log_id,
            stopped,
            truncated,
            error,
        })
        .await;
}

/// Opens the SFTP subsystem on the SAME authenticated russh Handle as the
/// terminals. It never authenticates again and never runs a shell command.
async fn open_sftp_session(
    handle: &client::Handle<ClientHandler>,
) -> SftpResult<Arc<SftpSessionInfo>> {
    let mut channel =
        match tokio::time::timeout(Duration::from_secs(15), handle.channel_open_session()).await {
            Err(_) => {
                return Err((
                    SftpErrorKind::Timeout,
                    "等待打开 SFTP 会话通道超时。原终端未受影响。".to_string(),
                ))
            }
            Ok(Err(russh::Error::ChannelOpenFailure(reason))) => {
                return Err((
                    SftpErrorKind::OpenRejected,
                    sftp_channel_open_reason(reason),
                ))
            }
            Ok(Err(err)) => {
                return Err((
                    SftpErrorKind::Disconnected,
                    format!("打开 SFTP 会话通道失败：{err}"),
                ))
            }
            Ok(Ok(channel)) => channel,
        };
    let sent = channel.request_subsystem(true, "sftp").await;
    if let Err(err) = sent {
        let _ = channel.close().await;
        return Err((
            SftpErrorKind::Protocol,
            format!("发送 SFTP 子系统请求失败：{err}"),
        ));
    }
    loop {
        match tokio::time::timeout(Duration::from_secs(15), channel.wait()).await {
            Err(_) => {
                let _ = channel.close().await;
                return Err((
                    SftpErrorKind::Timeout,
                    "等待服务器确认 SFTP 子系统请求超时。原终端未受影响。".to_string(),
                ));
            }
            Ok(Some(ChannelMsg::Success)) => break,
            Ok(Some(ChannelMsg::Failure)) => {
                let _ = channel.close().await;
                return Err((
                    SftpErrorKind::SubsystemRejected,
                    "服务器拒绝 SFTP 子系统请求（SSH_MSG_CHANNEL_FAILURE：sftp subsystem 未启用或策略拒绝）。原终端未受影响。".to_string(),
                ));
            }
            Ok(Some(ChannelMsg::OpenFailure(reason))) => {
                return Err((
                    SftpErrorKind::OpenRejected,
                    sftp_channel_open_reason(reason),
                ));
            }
            Ok(Some(ChannelMsg::Close)) | Ok(Some(ChannelMsg::Eof)) | Ok(None) => {
                let _ = channel.close().await;
                return Err((
                    SftpErrorKind::SubsystemRejected,
                    "服务器在 SFTP 子系统请求阶段关闭了通道。原终端未受影响。".to_string(),
                ));
            }
            Ok(Some(ChannelMsg::Data { .. })) | Ok(Some(ChannelMsg::ExtendedData { .. })) => {
                // No SFTP payload is valid before subsystem success; ignore and keep waiting for the reply.
                continue;
            }
            Ok(Some(_)) => continue,
        }
    }
    let stream = channel.into_stream();
    let session = RawSftpSession::new(stream);
    session.set_timeout(SFTP_OPERATION_TIMEOUT.as_secs());
    match tokio::time::timeout(SFTP_OPERATION_TIMEOUT, session.init()).await {
        Err(_) => Err((
            SftpErrorKind::Timeout,
            "SFTP 会话初始化超时。原终端未受影响。".to_string(),
        )),
        Ok(Err(err)) => Err(map_sftp_client_error(&err)),
        Ok(Ok(version)) => {
            let posix_rename = version.extensions.contains_key("posix-rename@openssh.com");
            Ok(Arc::new(SftpSessionInfo {
                session: Arc::new(session),
                posix_rename,
            }))
        }
    }
}

async fn await_sftp_or_timeout<F, T>(deadline: tokio::time::Instant, future: F) -> SftpResult<T>
where
    F: std::future::Future<Output = Result<T, SftpClientError>>,
{
    tokio::select! {
        biased;
        _ = tokio::time::sleep_until(deadline) => Err((
            SftpErrorKind::Timeout,
            "SFTP 目录列表请求超时。".to_string(),
        )),
        result = future => result.map_err(|err| map_sftp_client_error(&err)),
    }
}

/// Reads READDIR pages only until the cap plus at most one lookahead page is
/// known. It never drains a large directory. The caller owns and closes the
/// directory handle on every path (success, error, timeout).
async fn sftp_read_entries_bounded(
    session: &RawSftpSession,
    handle: &SftpHandle,
    deadline: tokio::time::Instant,
) -> SftpResult<(Vec<SftpEntry>, bool)> {
    let mut entries: Vec<SftpEntry> = Vec::new();
    let mut truncated = false;
    let mut idle_pages: usize = 0;
    loop {
        let page = tokio::select! {
            biased;
            _ = tokio::time::sleep_until(deadline) => {
                return Err((
                    SftpErrorKind::Timeout,
                    "SFTP 目录列表请求超时。".to_string(),
                ));
            }
            result = session.readdir(handle.clone()) => result,
        };
        let page = match page {
            Ok(page) => page,
            Err(SftpClientError::Status(status)) if status.status_code == StatusCode::Eof => break,
            Err(err) => return Err(map_sftp_client_error(&err)),
        };
        // Filtering `.`/`..` is independent from the end-of-directory
        // decision: a NAME page with only dot entries is still a valid page
        // and NEVER means EOF. Only StatusCode::Eof, an error, the 4096-entry
        // cap/lookahead rule, or the no-progress guard below may end the loop.
        let mut added_any = false;
        for file in page.files {
            let name = file.filename.to_string();
            if name.is_empty() || name == "." || name == ".." {
                continue;
            }
            if entries.len() >= SFTP_MAX_ENTRIES {
                truncated = true;
                break;
            }
            let metadata = file.attrs;
            let kind = match metadata.file_type() {
                FileType::Dir => SftpEntryKind::Directory,
                FileType::File => SftpEntryKind::File,
                FileType::Symlink => SftpEntryKind::Symlink,
                FileType::Other => SftpEntryKind::Other,
            };
            let mode = metadata.permissions.unwrap_or(0);
            entries.push(SftpEntry {
                name,
                kind,
                size: metadata.size.unwrap_or(0),
                permissions: format_sftp_permissions(kind, mode),
                mode,
                modified: metadata.mtime,
            });
            added_any = true;
        }
        if truncated {
            break;
        }
        if added_any {
            idle_pages = 0;
        } else {
            idle_pages += 1;
            if idle_pages >= SFTP_MAX_CONSECUTIVE_IDLE_PAGES {
                return Err((
                    SftpErrorKind::Protocol,
                    format!(
                        "SFTP 服务器连续 {idle_pages} 页未返回有效目录条目（仅 . / .. 或空页），无法确认目录完整性；已停止读取并关闭目录句柄。"
                    ),
                ));
            }
        }
        // If entries.len() == SFTP_MAX_ENTRIES we deliberately read once more:
        // a lookahead page with any non-dot entry marks truncated=true; a
        // lookahead page with only dots is skipped and reading continues.
    }
    Ok((entries, truncated))
}

pub(crate) async fn sftp_list_directory(
    session: Arc<RawSftpSession>,
    path: Option<String>,
) -> SftpResult<(String, Vec<SftpEntry>, bool)> {
    let deadline = tokio::time::Instant::now() + SFTP_OPERATION_TIMEOUT;
    let target = path.unwrap_or_else(|| ".".to_string());
    let name = await_sftp_or_timeout(deadline, session.realpath(target)).await?;
    let Some(first) = name.files.into_iter().next() else {
        return Err((
            SftpErrorKind::Protocol,
            "SFTP realpath 未返回路径。".to_string(),
        ));
    };
    let resolved = first.filename.to_string();
    let attrs = await_sftp_or_timeout(deadline, session.stat(resolved.clone())).await?;
    if !attrs.attrs.is_dir() {
        return Err((
            SftpErrorKind::NotDirectory,
            format!("目标不是目录：{resolved}"),
        ));
    }
    let dir = await_sftp_or_timeout(deadline, session.opendir(resolved.clone())).await?;
    let outcome = sftp_read_entries_bounded(session.as_ref(), &dir.handle, deadline).await;
    // Release the remote directory handle on success, error and timeout alike.
    let _ = tokio::time::timeout(SFTP_CLOSE_TIMEOUT, session.close(dir.handle)).await;
    let (mut entries, truncated) = outcome?;
    let rank = |kind: SftpEntryKind| match kind {
        SftpEntryKind::Directory => 0,
        SftpEntryKind::File => 1,
        SftpEntryKind::Symlink => 2,
        SftpEntryKind::Other => 3,
    };
    entries.sort_by(|a, b| {
        rank(a.kind)
            .cmp(&rank(b.kind))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok((resolved, entries, truncated))
}

const SFTP_MAX_CONCURRENT_TRANSFERS: usize = 2;
const SFTP_MAX_QUEUED_TRANSFERS: usize = 64;

struct TransferJob {
    transfer_id: u64,
    kind: SftpTransferKind,
}

struct ActiveTransfer {
    control: Arc<TransferControl>,
    task: tokio::task::JoinHandle<()>,
}

type ConflictSenders =
    Arc<std::sync::Mutex<HashMap<u64, mpsc::UnboundedSender<SftpConflictResolution>>>>;

#[allow(clippy::too_many_arguments)]
async fn pump_sftp_transfers(
    session: &Arc<RawSftpSession>,
    host_id: &str,
    generation: u64,
    pending: &mut VecDeque<TransferJob>,
    active: &mut HashMap<u64, ActiveTransfer>,
    transfer_events: &mpsc::Sender<SshEvent>,
    pending_conflicts: &ConflictSenders,
) {
    while active.len() < SFTP_MAX_CONCURRENT_TRANSFERS {
        let Some(job) = pending.pop_front() else {
            break;
        };
        let (conflict_tx, conflict_rx) = mpsc::unbounded_channel();
        pending_conflicts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(job.transfer_id, conflict_tx);
        let control = Arc::new(TransferControl::new());
        let kind_label = job.kind.label().to_string();
        let _ = transfer_events
            .send(SshEvent::SftpTransferStarted {
                host_id: host_id.to_string(),
                generation,
                transfer_id: job.transfer_id,
                kind_label,
            })
            .await;
        let events = transfer_events.clone();
        let task_session = Arc::clone(session);
        let host = host_id.to_string();
        let task_control = Arc::clone(&control);
        let conflict_cleanup = Arc::clone(pending_conflicts);
        let transfer_id = job.transfer_id;
        let task = tokio::spawn(async move {
            execute_transfer(
                task_session,
                events,
                conflict_rx,
                task_control,
                host,
                generation,
                transfer_id,
                job.kind,
            )
            .await;
            conflict_cleanup
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&transfer_id);
        });
        active.insert(
            transfer_id,
            ActiveTransfer {
                control: Arc::clone(&control),
                task,
            },
        );
    }
}

struct PendingSftpRequest {
    request_id: RequestId,
    path: Option<String>,
}

#[derive(Clone)]
struct SftpSessionInfo {
    session: Arc<RawSftpSession>,
    posix_rename: bool,
}

enum SftpConnectionState {
    Initializing,
    Ready(Arc<SftpSessionInfo>),
}

struct PendingSftpDelete {
    task_id: u64,
    paths: Vec<String>,
    recursive: bool,
    expected: Option<SftpPathExpectation>,
}

#[allow(clippy::too_many_arguments)]
fn spawn_sftp_delete_task(
    session: Arc<RawSftpSession>,
    pending: PendingSftpDelete,
    cancel: Arc<std::sync::atomic::AtomicBool>,
    host_id: &str,
    generation: u64,
    events: mpsc::Sender<SshEvent>,
    tasks: &mut Vec<tokio::task::JoinHandle<()>>,
) {
    let PendingSftpDelete {
        task_id,
        paths,
        recursive,
        expected,
    } = pending;
    let hi = host_id.to_string();
    let task = tokio::spawn(async move {
        let result = execute_delete(
            session,
            paths,
            recursive,
            cancel,
            expected,
            &hi,
            generation,
            task_id,
            events.clone(),
        )
        .await;
        let _ = events
            .send(SshEvent::SftpDeleteFinished {
                host_id: hi,
                generation,
                task_id,
                result,
            })
            .await;
    });
    tasks.push(task);
}

struct PendingSftpOp {
    request_id: RequestId,
    action: SftpFsAction,
}

fn spawn_sftp_op_task(
    session: Arc<RawSftpSession>,
    posix_rename: bool,
    pending: PendingSftpOp,
    internal_tx: mpsc::Sender<ConnEvent>,
    tasks: &mut Vec<tokio::task::JoinHandle<()>>,
) {
    let PendingSftpOp { request_id, action } = pending;
    let task = tokio::spawn(async move {
        let outcome = execute_action(session, posix_rename, request_id, action).await;
        let _ = internal_tx
            .send(ConnEvent::SftpOpDone {
                request_id,
                outcome,
            })
            .await;
    });
    tasks.push(task);
}

fn spawn_sftp_list_task(
    session: Arc<RawSftpSession>,
    pending: PendingSftpRequest,
    internal_tx: mpsc::Sender<ConnEvent>,
    tasks: &mut Vec<tokio::task::JoinHandle<()>>,
) {
    let PendingSftpRequest { request_id, path } = pending;
    let task = tokio::spawn(async move {
        match sftp_list_directory(session, path).await {
            Ok((resolved, entries, truncated)) => {
                let _ = internal_tx
                    .send(ConnEvent::SftpListed {
                        request_id,
                        path: resolved,
                        entries,
                        truncated,
                    })
                    .await;
            }
            Err((kind, reason)) => {
                let _ = internal_tx
                    .send(ConnEvent::SftpFailed {
                        request_id,
                        kind,
                        reason,
                    })
                    .await;
            }
        }
    });
    tasks.push(task);
}

struct ActiveLogTask {
    cancel: Arc<std::sync::atomic::AtomicBool>,
    task: tokio::task::JoinHandle<()>,
}

#[allow(clippy::too_many_arguments)]
async fn run_connection(
    host_id: String,
    generation: u64,
    host: String,
    port: u16,
    username: String,
    password: Zeroizing<String>,
    auth_method: AuthMethod,
    identity_file: Option<String>,
    save_credential_ref: Option<String>,
    keepalive_secs: u32,
    initial_terminal_id: String,
    initial_request_id: RequestId,
    initial_cols: u32,
    initial_rows: u32,
    route: Option<ProxyRoute>,
    mut cancelled: oneshot::Receiver<()>,
    mut conn_rx: mpsc::UnboundedReceiver<ConnCommand>,
    event_tx: std::sync::mpsc::SyncSender<SshEvent>,
    pending: Arc<PendingKey>,
    prompt_counter: Arc<AtomicU64>,
    db_path: PathBuf,
    profile: Profile,
    pending_conflicts: Arc<
        std::sync::Mutex<HashMap<u64, mpsc::UnboundedSender<SftpConflictResolution>>>,
    >,
) {
    let send_status = |status: SshStatus| {
        let _ = event_tx.send(SshEvent::Status {
            host_id: host_id.clone(),
            generation,
            status,
        });
    };
    send_status(SshStatus::Connecting);
    let setup = transport::Setup {
        workspace: &host_id,
        generation,
        events: &event_tx,
        commands: &mut conn_rx,
        pending,
        counter: prompt_counter,
        db_path,
        profile,
        keepalive_secs,
    };
    let target = transport::Endpoint {
        address: &host,
        port,
        user: &username,
        method: auth_method,
        identity: identity_file.as_deref(),
    };
    let (handle, _chain) = tokio::select! {
        biased;
        _ = &mut cancelled => { send_status(SshStatus::Closed); return; }
        result = setup.establish(route,target,&password) => match result {
            Ok(pair) => pair,
            Err((kind,reason)) => {send_status(SshStatus::Failed{reason,kind});return;}
        }
    };
    let saved_secret = (save_credential_ref.is_some()
        && !password.is_empty()
        && matches!(auth_method, AuthMethod::Password | AuthMethod::PublicKey))
    .then_some(password);
    // Only after authentication succeeds, and only when the user explicitly
    // opted in, save the accepted password/passphrase to the OS keyring.
    if let (Some(secret), Some(reference)) = (saved_secret.as_ref(), save_credential_ref.as_deref())
    {
        match crate::credentials::save_secret(reference, secret.as_str()) {
            Ok(()) => {
                let _ = event_tx.send(SshEvent::CredentialSaved {
                    host_id: host_id.clone(),
                    generation,
                    credential_ref: reference.to_string(),
                });
            }
            Err(message) => {
                let _ = event_tx.send(SshEvent::CredentialSaveFailed {
                    host_id: host_id.clone(),
                    generation,
                    message: format!(
                        "保存到系统凭据库失败：{message}。本次仍已登录，但该凭据未保存，也不会写入任何明文文件。"
                    ),
                });
            }
        }
    }
    drop(saved_secret);
    send_status(SshStatus::Connected);
    // Shared so background SFTP initialization/list tasks can open channels on
    // the SAME authenticated Handle without blocking the terminal event loop.
    let handle = Arc::new(handle);

    let (internal_tx, mut internal_rx) = mpsc::channel::<ConnEvent>(64);
    let mut terminals: HashMap<String, TerminalHandle> = HashMap::new();
    let mut exit_codes: HashMap<String, u32> = HashMap::new();
    // SFTP belongs to the authenticated Transport, not to any terminal tab.
    // It is opened lazily on the first listing and reused for later listings.
    let mut sftp_state: Option<SftpConnectionState> = None;
    let mut pending_sftp: Vec<PendingSftpRequest> = Vec::new();
    let mut sftp_tasks: Vec<tokio::task::JoinHandle<()>> = Vec::new();
    let mut pending_ops: VecDeque<PendingSftpOp> = VecDeque::new();
    let mut pending_deletes: VecDeque<PendingSftpDelete> = VecDeque::new();
    let mut active_deletes: HashMap<u64, Arc<std::sync::atomic::AtomicBool>> = HashMap::new();
    let mut monitor_runtime = monitor::MonitorRuntime::new();
    let mut monitor_task: Option<tokio::task::JoinHandle<()>> = None;
    // MonitorRefresh requests waiting for their first completed sample. Each
    // refresh's request id is attached to (at most) one MonitorDone job/event
    // so the UI can settle exactly the OperationId that issued it.
    let mut monitor_refresh_queue: VecDeque<RequestId> = VecDeque::new();
    let mut monitor_in_flight_refresh: Option<RequestId> = None;
    let mut active_logs: HashMap<u64, ActiveLogTask> = HashMap::new();
    let mut pending_transfers: VecDeque<TransferJob> = VecDeque::new();
    let mut active_transfers: HashMap<u64, ActiveTransfer> = HashMap::new();
    let (transfer_event_tx, mut transfer_event_rx) = mpsc::channel::<SshEvent>(64);

    let initial = tokio::select! {
        biased;
        _ = &mut cancelled => { send_status(SshStatus::Closed); return; }
        result = open_terminal(handle.as_ref(), &initial_terminal_id, initial_request_id,
            initial_cols, initial_rows, &internal_tx) => result,
    };
    match initial {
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
                        match open_terminal(handle.as_ref(), &terminal_id, request_id, cols, rows, &internal_tx).await {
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
                        // Keep the Transport while SFTP (or a future other
                        // channel user) still needs it. Closing one tab never
                        // closes SFTP; only the final user closes the connection.
                        if terminals.is_empty() && sftp_state.is_none() {
                            intentional_close = true;
                            let _ = handle
                                .disconnect(Disconnect::ByApplication, "all terminals closed", "")
                                .await;
                            send_status(SshStatus::Closed);
                            break;
                        }
                    }
                    Some(ConnCommand::SftpList { request_id, path }) => {
                        sftp_tasks.retain(|task| !task.is_finished());
                        let pending = PendingSftpRequest { request_id, path };
                        match &sftp_state {
                            Some(SftpConnectionState::Ready(info)) => {
                                spawn_sftp_list_task(
                                    info.session.clone(),
                                    pending,
                                    internal_tx.clone(),
                                    &mut sftp_tasks,
                                );
                            }
                            Some(SftpConnectionState::Initializing) => {
                                // Concurrent first requests all wait for the one
                                // in-flight initialization; no duplicate SFTP channel.
                                pending_sftp.push(pending);
                            }
                            None => {
                                sftp_state = Some(SftpConnectionState::Initializing);
                                pending_sftp.push(pending);
                                let init_handle = Arc::clone(&handle);
                                let init_tx = internal_tx.clone();
                                let init_task = tokio::spawn(async move {
                                    let result = open_sftp_session(&init_handle).await;
                                    let _ = init_tx.send(ConnEvent::SftpReady { result }).await;
                                });
                                sftp_tasks.push(init_task);
                            }
                        }
                    }
                    Some(ConnCommand::SftpTransferStart { transfer_id, kind }) => {
                        if pending_transfers.len() + active_transfers.len() >= SFTP_MAX_QUEUED_TRANSFERS {
                            let summary = SftpTransferSummary {
                                message: format!("传输队列已满（最多 {SFTP_MAX_QUEUED_TRANSFERS} 个等待/进行中任务），本次请求未入队"),
                                failures: vec![format!("传输队列已满：transfer_id={transfer_id}")],
                                ..Default::default()
                            };
                            let _ = event_tx.send(SshEvent::SftpTransferFinished {
                                host_id: host_id.clone(),
                                generation,
                                transfer_id,
                                kind_label: kind.label().to_string(),
                                result: SftpTransferResult::Failed(summary),
                            });
                            continue;
                        }
                        let kind_label = kind.label().to_string();
                        let position = pending_transfers.len() + active_transfers.len() + 1;
                        pending_transfers.push_back(TransferJob { transfer_id, kind });
                        let _ = event_tx.send(SshEvent::SftpTransferQueued {
                            host_id: host_id.clone(),
                            generation,
                            transfer_id,
                            kind_label,
                            position,
                        });
                        if sftp_state.is_none() {
                            sftp_state = Some(SftpConnectionState::Initializing);
                            let init_handle = Arc::clone(&handle);
                            let init_tx = internal_tx.clone();
                            let init_task = tokio::spawn(async move {
                                let result = open_sftp_session(&init_handle).await;
                                let _ = init_tx.send(ConnEvent::SftpReady { result }).await;
                            });
                            sftp_tasks.push(init_task);
                        }
                        if let Some(SftpConnectionState::Ready(info)) = &sftp_state {
                            let session = Arc::clone(&info.session);
                            pump_sftp_transfers(
                                &session,
                                &host_id,
                                generation,
                                &mut pending_transfers,
                                &mut active_transfers,
                                &transfer_event_tx,
                                &pending_conflicts,
                            )
                            .await;
                        }
                    }
                    Some(ConnCommand::SftpTransferPause { transfer_id, paused }) => {
                        if let Some(active) = active_transfers.get(&transfer_id) {
                            active.control.set_paused(paused);
                        }
                    }
                    Some(ConnCommand::SftpTransferCancel { transfer_id }) => {
                        if let Some(active) = active_transfers.get(&transfer_id) {
                            active.control.cancel();
                        } else if let Some(index) = pending_transfers
                            .iter()
                            .position(|job| job.transfer_id == transfer_id)
                        {
                            if let Some(job) = pending_transfers.remove(index) {
                                let summary = SftpTransferSummary {
                                    message: format!("{}已取消（排队中，未开始）", job.kind.label()),
                                    ..Default::default()
                                };
                                let _ = event_tx.send(SshEvent::SftpTransferFinished {
                                    host_id: host_id.clone(),
                                    generation,
                                    transfer_id,
                                    kind_label: job.kind.label().to_string(),
                                    result: SftpTransferResult::Cancelled(summary),
                                });
                            }
                        }
                    }
                    Some(ConnCommand::SftpFsOp { request_id, action }) => {
                        sftp_tasks.retain(|task| !task.is_finished());
                        let pending = PendingSftpOp {
                            request_id,
                            action,
                        };
                        match &sftp_state {
                            Some(SftpConnectionState::Ready(info)) => {
                                spawn_sftp_op_task(
                                    info.session.clone(),
                                    info.posix_rename,
                                    pending,
                                    internal_tx.clone(),
                                    &mut sftp_tasks,
                                );
                            }
                            Some(SftpConnectionState::Initializing) => {
                                pending_ops.push_back(pending);
                            }
                            None => {
                                sftp_state = Some(SftpConnectionState::Initializing);
                                pending_ops.push_back(pending);
                                let init_handle = Arc::clone(&handle);
                                let init_tx = internal_tx.clone();
                                let init_task = tokio::spawn(async move {
                                    let result = open_sftp_session(&init_handle).await;
                                    let _ = init_tx.send(ConnEvent::SftpReady { result }).await;
                                });
                                sftp_tasks.push(init_task);
                            }
                        }
                    }
                    Some(ConnCommand::SftpDeleteStart {
                        task_id,
                        paths,
                        recursive,
                        expected,
                    }) => {
                        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
                        active_deletes.insert(task_id, Arc::clone(&cancel));
                        let pending = PendingSftpDelete {
                            task_id,
                            paths,
                            recursive,
                            expected,
                        };
                        sftp_tasks.retain(|task| !task.is_finished());
                        match &sftp_state {
                            Some(SftpConnectionState::Ready(info)) => {
                                spawn_sftp_delete_task(
                                    Arc::clone(&info.session),
                                    pending,
                                    cancel,
                                    &host_id,
                                    generation,
                                    transfer_event_tx.clone(),
                                    &mut sftp_tasks,
                                );
                            }
                            Some(SftpConnectionState::Initializing) => {
                                pending_deletes.push_back(pending);
                            }
                            None => {
                                sftp_state = Some(SftpConnectionState::Initializing);
                                pending_deletes.push_back(pending);
                                let init_handle = Arc::clone(&handle);
                                let init_tx = internal_tx.clone();
                                let init_task = tokio::spawn(async move {
                                    let result = open_sftp_session(&init_handle).await;
                                    let _ = init_tx.send(ConnEvent::SftpReady { result }).await;
                                });
                                sftp_tasks.push(init_task);
                            }
                        }
                    }
                    Some(ConnCommand::SftpDeleteCancel { task_id }) => {
                        if let Some(cancel) = active_deletes.get(&task_id) {
                            cancel.store(true, Ordering::SeqCst);
                        }
                    }
                    Some(ConnCommand::MonitorConfigure {
                        visible,
                        processes_expanded,
                        containers_expanded,
                    }) => {
                        monitor_runtime.configure(
                            visible,
                            processes_expanded,
                            containers_expanded,
                            std::time::Instant::now(),
                        );
                        if !visible {
                            if let Some(task) = monitor_task.take() {
                                task.abort();
                            }
                            monitor_runtime.in_flight = None;
                            let cancelled = monitor_in_flight_refresh.take();
                            for request_id in cancelled.into_iter().chain(monitor_refresh_queue.drain(..)) {
                                let _ = event_tx.send(SshEvent::MonitorRefreshFinished {
                                    host_id: host_id.clone(),
                                    generation,
                                    request_id,
                                    ok: false,
                                    error: Some("监控面板已隐藏，刷新请求已取消".to_string()),
                                });
                            }
                        }
                    }
                    Some(ConnCommand::MonitorRefresh { request_id }) => {
                        if monitor_runtime.visible {
                            monitor_runtime.refresh_now(std::time::Instant::now());
                            monitor_refresh_queue.push_back(request_id);
                        } else {
                            let _ = event_tx.send(SshEvent::MonitorRefreshFinished {
                                host_id: host_id.clone(),
                                generation,
                                request_id,
                                ok: false,
                                error: Some("监控面板当前不可见，未启动刷新".to_string()),
                            });
                        }
                    }
                    Some(ConnCommand::MonitorDockerStats { request_id }) => {
                        let h = Arc::clone(&handle);
                        let events = transfer_event_tx.clone();
                        let hi = host_id.clone();
                        tokio::spawn(async move {
                            let result = exec_monitor_capture(
                                h.as_ref(),
                                monitor::CMD_DOCKER_STATS,
                                monitor::STATS_TIMEOUT_MS,
                                monitor::MONITOR_MAX_OUTPUT,
                                monitor::MONITOR_MAX_STDERR,
                            )
                            .await
                            .and_then(|out| monitor::parse_docker_stats(&out));
                            match result {
                                Ok(data) => {
                                    let _ = events
                                        .send(SshEvent::MonitorDockerStats {
                                            host_id: hi,
                                            generation,
                                            request_id,
                                            captured_at_ms: now_unix_ms(),
                                            ok: true,
                                            error: None,
                                            data,
                                        })
                                        .await;
                                }
                                Err(err) => {
                                    let _ = events
                                        .send(SshEvent::MonitorDockerStats {
                                            host_id: hi,
                                            generation,
                                            request_id,
                                            captured_at_ms: now_unix_ms(),
                                            ok: false,
                                            error: Some(err),
                                            data: Vec::new(),
                                        })
                                        .await;
                                }
                            }
                        });
                    }
                    Some(ConnCommand::MonitorSignal {
                        request_id,
                        action,
                        identity,
                    }) => match monitor::build_signal_command(&identity, action) {
                        Err(message) => {
                            let _ = event_tx.send(SshEvent::MonitorSignalResult {
                                host_id: host_id.clone(),
                                generation,
                                request_id,
                                pid: identity.pid,
                                action,
                                outcome: monitor::ProcessSignalOutcome::Error,
                                message: format!("拒绝结束请求（只读）：{message}"),
                            });
                        }
                        Ok(command) => {
                            let h = Arc::clone(&handle);
                            let events = transfer_event_tx.clone();
                            let hi = host_id.clone();
                            let pid = identity.pid;
                            tokio::spawn(async move {
                                let result = exec_monitor_capture(
                                    h.as_ref(),
                                    &command,
                                    monitor::SIGNAL_TIMEOUT_MS,
                                    16 * 1024,
                                    16 * 1024,
                                )
                                .await;
                                let (outcome, message) = match result {
                                    Ok(out) => monitor::parse_signal_output(&out),
                                    Err(err) => (
                                        monitor::ProcessSignalOutcome::Error,
                                        format!("信号请求失败：{err}"),
                                    ),
                                };
                                let _ = events
                                    .send(SshEvent::MonitorSignalResult {
                                        host_id: hi,
                                        generation,
                                        request_id,
                                        pid,
                                        action,
                                        outcome,
                                        message,
                                    })
                                    .await;
                            });
                        }
                    },
                    Some(ConnCommand::MonitorLogStart { log_id, source }) => {
                        let command = monitor::build_log_command(&source);
                        if active_logs.len() >= monitor::MAX_ACTIVE_LOGS
                            || active_logs.contains_key(&log_id)
                        {
                            let _ = event_tx.send(SshEvent::MonitorLogFinished {
                                host_id: host_id.clone(),
                                generation,
                                log_id,
                                stopped: false,
                                truncated: false,
                                error: Some(format!(
                                    "日志并发上限 {}；请先停止已有日志",
                                    monitor::MAX_ACTIVE_LOGS
                                )),
                            });
                        } else if let Err(err) = command {
                            let _ = event_tx.send(SshEvent::MonitorLogFinished {
                                host_id: host_id.clone(),
                                generation,
                                log_id,
                                stopped: false,
                                truncated: false,
                                error: Some(err),
                            });
                        } else {
                            let command = command.unwrap();
                            let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
                            let events = transfer_event_tx.clone();
                            let h = Arc::clone(&handle);
                            let hi = host_id.clone();
                            let c2 = Arc::clone(&cancel);
                            let task = tokio::spawn(async move {
                                run_monitor_log(h, command, c2, events, hi, generation, log_id)
                                    .await;
                            });
                            active_logs.insert(log_id, ActiveLogTask { cancel, task });
                        }
                    }
                    Some(ConnCommand::MonitorLogStop { log_id }) => {
                        if let Some(log) = active_logs.get(&log_id) {
                            log.cancel.store(true, Ordering::SeqCst);
                        }
                    }
                    Some(ConnCommand::KeyboardInteractiveRespond { .. }) => {}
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
            transfer_event = transfer_event_rx.recv() => {
                if let Some(event) = transfer_event {
                    let finished_id = match &event {
                        SshEvent::SftpTransferFinished { transfer_id, .. } => Some(*transfer_id),
                        _ => None,
                    };
                    let delete_finished_id = match &event {
                        SshEvent::SftpDeleteFinished { task_id, .. } => Some(*task_id),
                        _ => None,
                    };
                    let log_finished_id = match &event {
                        SshEvent::MonitorLogFinished { log_id, .. } => Some(*log_id),
                        _ => None,
                    };
                    let _ = event_tx.send(event);
                    if let Some(task_id) = delete_finished_id {
                        active_deletes.remove(&task_id);
                    }
                    if let Some(log_id) = log_finished_id {
                        active_logs.remove(&log_id);
                    }
                    if let Some(id) = finished_id {
                        if let Some(active) = active_transfers.remove(&id) {
                            active.task.abort();
                        }
                        pending_conflicts
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(&id);
                        if let Some(SftpConnectionState::Ready(info)) = &sftp_state {
                            let session = Arc::clone(&info.session);
                            pump_sftp_transfers(
                                &session,
                                &host_id,
                                generation,
                                &mut pending_transfers,
                                &mut active_transfers,
                                &transfer_event_tx,
                                &pending_conflicts,
                            )
                            .await;
                        }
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
                            if terminals.is_empty() && sftp_state.is_none() {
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
                    Some(ConnEvent::SftpListed { request_id, path: resolved, entries, truncated }) => {
                        let _ = event_tx.send(SshEvent::SftpDirectory {
                            host_id: host_id.clone(),
                            generation,
                            request_id,
                            path: resolved,
                            entries,
                            truncated,
                        });
                    }
                    Some(ConnEvent::MonitorDone {
                        kind,
                        result,
                        request_id,
                    }) => {
                        let now = std::time::Instant::now();
                        let now_ms = now_unix_ms();
                        let visible = monitor_runtime.visible;
                        monitor_in_flight_refresh = None;
                        match kind {
                            monitor::MonitorKind::Fast => {
                                let (state, data) = monitor_runtime.finish_fast(now, now_ms, result);
                                if visible {
                                    let _ = event_tx.send(SshEvent::MonitorFast {
                                        host_id: host_id.clone(),
                                        generation,
                                        request_id,
                                        state,
                                        data,
                                    });
                                }
                            }
                            monitor::MonitorKind::Processes => {
                                let (state, data) =
                                    monitor_runtime.finish_processes(now, now_ms, result);
                                if visible {
                                    let _ = event_tx.send(SshEvent::MonitorProcesses {
                                        host_id: host_id.clone(),
                                        generation,
                                        request_id,
                                        state,
                                        data,
                                    });
                                }
                            }
                            monitor::MonitorKind::System => {
                                let (state, data) =
                                    monitor_runtime.finish_system(now, now_ms, result);
                                if visible {
                                    let _ = event_tx.send(SshEvent::MonitorSystem {
                                        host_id: host_id.clone(),
                                        generation,
                                        request_id,
                                        state,
                                        data,
                                    });
                                }
                            }
                            monitor::MonitorKind::Containers => {
                                let (state, data) =
                                    monitor_runtime.finish_containers(now, now_ms, result);
                                if visible {
                                    let _ = event_tx.send(SshEvent::MonitorContainers {
                                        host_id: host_id.clone(),
                                        generation,
                                        request_id,
                                        state,
                                        data,
                                    });
                                }
                            }
                        }
                        if !visible {
                            if let Some(request_id) = request_id {
                                let _ = event_tx.send(SshEvent::MonitorRefreshFinished {
                                    host_id: host_id.clone(),
                                    generation,
                                    request_id,
                                    ok: false,
                                    error: Some("监控面板已隐藏，刷新结果已取消".to_string()),
                                });
                            }
                        }
                    }
                    Some(ConnEvent::SftpOpDone { request_id, outcome }) => {
                        let _ = event_tx.send(SshEvent::SftpFsOpFinished {
                            host_id: host_id.clone(),
                            generation,
                            request_id,
                            outcome,
                        });
                    }
                    Some(ConnEvent::SftpReady { result }) => {
                        match result {
                            Ok(info) => {
                                sftp_state = Some(SftpConnectionState::Ready(Arc::clone(&info)));
                                let session = Arc::clone(&info.session);
                                for pending in pending_sftp.drain(..) {
                                    spawn_sftp_list_task(
                                        session.clone(),
                                        pending,
                                        internal_tx.clone(),
                                        &mut sftp_tasks,
                                    );
                                }
                                for pending in pending_ops.drain(..) {
                                    spawn_sftp_op_task(
                                        session.clone(),
                                        info.posix_rename,
                                        pending,
                                        internal_tx.clone(),
                                        &mut sftp_tasks,
                                    );
                                }
                                for pending in pending_deletes.drain(..) {
                                    if let Some(cancel) = active_deletes.get(&pending.task_id).cloned() {
                                        spawn_sftp_delete_task(
                                            Arc::clone(&session),
                                            pending,
                                            cancel,
                                            &host_id,
                                            generation,
                                            transfer_event_tx.clone(),
                                            &mut sftp_tasks,
                                        );
                                    }
                                }
                                pump_sftp_transfers(
                                    &session,
                                    &host_id,
                                    generation,
                                    &mut pending_transfers,
                                    &mut active_transfers,
                                    &transfer_event_tx,
                                    &pending_conflicts,
                                )
                                .await;
                            }
                            Err((kind, reason)) => {
                                // Explicit later retry may initialize again; this
                                // failure itself is never retried automatically.
                                sftp_state = None;
                                for pending in pending_sftp.drain(..) {
                                    let _ = event_tx.send(SshEvent::SftpError {
                                        host_id: host_id.clone(),
                                        generation,
                                        request_id: pending.request_id,
                                        kind,
                                        reason: reason.clone(),
                                    });
                                }
                                for pending in pending_ops.drain(..) {
                                    let _ = event_tx.send(SshEvent::SftpFsOpFinished {
                                        host_id: host_id.clone(),
                                        generation,
                                        request_id: pending.request_id,
                                        outcome: SftpFsOutcome::Error {
                                            operation: pending.action.label().to_string(),
                                            message: format!("SFTP 初始化失败：{reason}"),
                                        },
                                    });
                                }
                                for pending in pending_deletes.drain(..) {
                                    active_deletes.remove(&pending.task_id);
                                    let _ = event_tx.send(SshEvent::SftpDeleteFinished {
                                        host_id: host_id.clone(),
                                        generation,
                                        task_id: pending.task_id,
                                        result: SftpDeleteSummary {
                                            message: format!("SFTP 初始化失败：{reason}"),
                                            failures: vec![reason.clone()],
                                            ..Default::default()
                                        },
                                    });
                                }
                                for job in pending_transfers.drain(..) {
                                    let _ = event_tx.send(SshEvent::SftpTransferFinished {
                                        host_id: host_id.clone(),
                                        generation,
                                        transfer_id: job.transfer_id,
                                        kind_label: job.kind.label().to_string(),
                                        result: SftpTransferResult::Failed(SftpTransferSummary {
                                            message: format!("SFTP 初始化失败：{reason}"),
                                            failures: vec![reason.clone()],
                                            ..Default::default()
                                        }),
                                    });
                                }
                                if terminals.is_empty() {
                                    if handle.is_closed() {
                                        break;
                                    }
                                    let _ = handle
                                        .disconnect(
                                            Disconnect::ByApplication,
                                            "SFTP initialization failed with no remaining channel users",
                                            "",
                                        )
                                        .await;
                                    send_status(SshStatus::Closed);
                                    intentional_close = true;
                                    break;
                                }
                            }
                        }
                    }
                    Some(ConnEvent::SftpFailed { request_id, kind, reason }) => {
                        let _ = event_tx.send(SshEvent::SftpError {
                            host_id: host_id.clone(),
                            generation,
                            request_id,
                            kind,
                            reason,
                        });
                        // A lost/malformed subsystem session is dropped so the
                        // next explicit user request can open a fresh one. Other
                        // per-directory errors keep the healthy session reusable.
                        if matches!(kind, SftpErrorKind::Disconnected | SftpErrorKind::Protocol) {
                            sftp_state = None;
                            if terminals.is_empty() {
                                if handle.is_closed() {
                                    break;
                                }
                                let _ = handle
                                    .disconnect(
                                        Disconnect::ByApplication,
                                        "SFTP session ended with no remaining channel users",
                                        "",
                                    )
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
                if let Some(kind) = monitor_runtime.next_job(std::time::Instant::now()) {
                    let h = Arc::clone(&handle);
                    let tx = internal_tx.clone();
                    let refresh_request = monitor_refresh_queue.pop_front();
                    monitor_in_flight_refresh = refresh_request;
                    let task = tokio::spawn(async move {
                        let result = exec_monitor_capture(
                            h.as_ref(),
                            kind.command(),
                            monitor::MONITOR_TIMEOUT_MS,
                            monitor::MONITOR_MAX_OUTPUT,
                            monitor::MONITOR_MAX_STDERR,
                        )
                        .await;
                        let _ = tx
                            .send(ConnEvent::MonitorDone {
                                kind,
                                result,
                                request_id: refresh_request,
                            })
                            .await;
                    });
                    if let Some(old) = monitor_task.replace(task) {
                        old.abort();
                    }
                }
            }
        }
    }
    for (_, terminal) in terminals.drain() {
        terminal.read_task.abort();
    }
    for task in sftp_tasks.drain(..) {
        task.abort();
    }
    for (transfer_id, active) in active_transfers.drain() {
        active.control.cancel();
        active.task.abort();
        pending_conflicts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&transfer_id);
    }
    for job in pending_transfers.drain(..) {
        pending_conflicts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&job.transfer_id);
    }
    for (_, cancel) in active_deletes.drain() {
        cancel.store(true, Ordering::SeqCst);
    }
    if let Some(task) = monitor_task.take() {
        task.abort();
    }
    for (_, log) in active_logs.drain() {
        log.cancel.store(true, Ordering::SeqCst);
        log.task.abort();
    }
    pending_ops.clear();
    pending_deletes.clear();
    drop(transfer_event_tx);
    drop(transfer_event_rx);
    drop(sftp_state);
    pending_sftp.clear();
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
            SshErrorKind::KeyFile => "key_file",
            SshErrorKind::AgentUnavailable => "agent_unavailable",
            SshErrorKind::KeyboardInteractive => "keyboard_interactive",
            SshErrorKind::Cancelled => "cancelled",
        }
    }
}
