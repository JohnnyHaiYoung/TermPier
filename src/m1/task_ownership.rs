//! Ownership ledger for real background operations (M1-T11 / GATE-ISO-01).
//!
//! `m1::lifecycle::TaskRegistry` records only the runtime's delayed demo
//! deliveries. Real SSH/SFTP/transfer/monitor requests are created by the SSH
//! worker and correlated by a numeric request id, transfer id, delete task id
//! or log id plus the workspace and connection generation. This ledger is the
//! typed ownership record for those operations:
//!
//! * every record carries `OperationId + WorkspaceId + ConnectionGeneration`,
//!   the worker correlation id (when there is one) and the operation kind;
//! * terminal-bound work additionally carries its `ChannelId`, so closing one
//!   terminal releases only that terminal's operations;
//! * cancellation addresses exactly one `OperationId`. Only kinds for which
//!   the worker has a cancellation command (transfer cancel, recursive delete
//!   cancel, monitor log stop) can be cancelled; irreversible writes are
//!   marked [`TaskState::PastCancelBoundary`] at dispatch;
//! * closing a workspace or invalidating a generation affects only the
//!   records whose typed workspace/generation matches. Display names and the
//!   active UI tab are never consulted.
//!
//! The ledger is intentionally in-memory only: after a restart it is empty
//! and no old task is replayed.

use std::collections::BTreeMap;

use crate::m1::ids::{ChannelId, ConnectionGeneration, OperationId, RequestId, WorkspaceId};
use crate::m1::lifecycle::TaskState;

/// Synthetic owner scope for the app-global OS credential-store probe. The
/// probe has no SSH workspace; this stable token keeps its ownership record
/// explicit and separate from every host/workspace id.
pub const CREDENTIAL_PROBE_SCOPE: &str = "termpier-credential-probe";

/// The real background work represented by one ownership record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BackgroundOperationKind {
    /// Establishing an SSH transport (including its initial terminal request).
    Connect,
    /// Opening one new SSH session/PTY/shell channel.
    OpenTerminal,
    /// A long-lived terminal channel that is open until the terminal exits or
    /// is explicitly closed.
    TerminalStream,
    /// Reading one remote directory listing.
    SftpList,
    /// Loading one remote text document.
    SftpReadText,
    /// Writing a text document (save/save as); irreversible once sent.
    SftpSaveText,
    /// Read-only preparation of a bounded delete snapshot.
    SftpPrepareDelete,
    /// Mkdir/create/rename/chmod; irreversible once sent.
    SftpFsMutation,
    /// One upload/download/remote clipboard transfer.
    SftpTransfer,
    /// One recursive or bounded delete task.
    SftpDelete,
    /// The monitor visibility subscription for one workspace generation.
    /// It has no per-request worker correlation id.
    MonitorSubscription,
    /// One Docker statistics sampling request.
    MonitorDockerStats,
    /// One explicit monitor refresh request. The worker echoes its request id
    /// on the first completed monitor sample caused by this refresh.
    MonitorRefresh,
    /// One process signal request; irreversible once sent.
    MonitorSignal,
    /// One bounded monitor log-follow stream.
    MonitorLog,
    /// Availability probe of the app-global OS credential store.
    CredentialProbe,
    /// Loading one saved credential for a captured login prompt target.
    CredentialLoad,
    /// Deleting one saved credential for an explicit host configuration.
    CredentialDelete,
}

impl BackgroundOperationKind {
    /// Stable human-readable label for diagnostics and tests.
    pub fn label(self) -> &'static str {
        match self {
            Self::Connect => "ssh connect",
            Self::OpenTerminal => "open terminal",
            Self::TerminalStream => "terminal stream",
            Self::SftpList => "sftp list",
            Self::SftpReadText => "sftp read text",
            Self::SftpSaveText => "sftp save text",
            Self::SftpPrepareDelete => "sftp prepare delete",
            Self::SftpFsMutation => "sftp fs mutation",
            Self::SftpTransfer => "sftp transfer",
            Self::SftpDelete => "sftp delete",
            Self::MonitorSubscription => "monitor subscription",
            Self::MonitorDockerStats => "monitor docker stats",
            Self::MonitorRefresh => "monitor refresh",
            Self::MonitorSignal => "monitor signal",
            Self::MonitorLog => "monitor log",
            Self::CredentialProbe => "credential probe",
            Self::CredentialLoad => "credential load",
            Self::CredentialDelete => "credential delete",
        }
    }

    /// Whether the SSH worker has a cancellation command for this kind:
    /// `SftpTransferCancel`, `SftpDeleteCancel` or `MonitorLogStop`.
    pub fn has_worker_cancel(self) -> bool {
        matches!(
            self,
            Self::SftpTransfer | Self::SftpDelete | Self::MonitorLog
        )
    }

    /// Whether a running record can be abandoned locally without a worker
    /// cancellation command. Credential-store syscalls cannot be interrupted,
    /// but the caller can stop applying their result. The result must still be
    /// checked against the still-active `OperationId`/request id.
    pub fn is_local_cancellable(self) -> bool {
        matches!(
            self,
            Self::CredentialProbe | Self::CredentialLoad | Self::CredentialDelete
        )
    }

    /// Whether dispatching this request crosses an irreversible boundary, so
    /// it must be recorded as [`TaskState::PastCancelBoundary`] immediately
    /// after the worker accepted it.
    pub fn crosses_irreversible_boundary_on_send(self) -> bool {
        matches!(
            self,
            Self::SftpSaveText | Self::SftpFsMutation | Self::MonitorSignal
        )
    }
}

/// Typed correlation key: the workspace/generation captured at request time
/// and, when the worker echoes one, the numeric request id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperationKey {
    pub workspace_id: WorkspaceId,
    pub generation: ConnectionGeneration,
    /// `None` addresses every request of that workspace generation (used for
    /// connect settlement and generation-scoped subscriptions).
    pub request_id: Option<RequestId>,
}

impl OperationKey {
    /// Key for one worker-correlated request (request id, transfer id,
    /// delete task id or monitor log id). Invalid raw ids yield `None`.
    pub fn request(host_id: &str, generation: u64, request_id: u64) -> Option<Self> {
        Some(Self {
            workspace_id: WorkspaceId::new(host_id).ok()?,
            generation: ConnectionGeneration::new(generation).ok()?,
            request_id: Some(RequestId::new(request_id).ok()?),
        })
    }

    /// Generation-only key for operations that have no worker request id.
    pub fn generation(host_id: &str, generation: u64) -> Option<Self> {
        Some(Self {
            workspace_id: WorkspaceId::new(host_id).ok()?,
            generation: ConnectionGeneration::new(generation).ok()?,
            request_id: None,
        })
    }

    /// Key for the app-global credential-store availability probe.
    pub fn credential_probe(request_id: u64) -> Option<Self> {
        Some(Self {
            workspace_id: WorkspaceId::new(CREDENTIAL_PROBE_SCOPE).ok()?,
            generation: ConnectionGeneration::FIRST,
            request_id: Some(RequestId::new(request_id).ok()?),
        })
    }
}

/// Outcome of cancelling an owned background operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperationCancelOutcome {
    /// The addressed record is now `Cancelled`. When the kind has a worker
    /// cancel command the caller dispatches it for this exact record only.
    Cancelled,
    /// The request was already sent past its irreversible boundary.
    PastCancelBoundary,
    /// The addressed record was already in a terminal state.
    AlreadyTerminal(TaskState),
    /// No record with this `OperationId` exists.
    NotFound,
    /// The record is running, but this kind has no cancellation command; its
    /// state is unchanged and the caller must not pretend it was cancelled.
    NotCancellable,
}

/// One in-memory ownership record for a real background operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackgroundOperation {
    pub operation_id: OperationId,
    pub workspace_id: WorkspaceId,
    pub generation: ConnectionGeneration,
    /// Worker correlation id (SSH request id, transfer id, delete task id,
    /// monitor log id). `None` for generation-scoped monitor subscriptions.
    pub request_id: Option<RequestId>,
    pub kind: BackgroundOperationKind,
    /// Owning terminal/channel, when the operation belongs to one.
    pub channel_id: Option<ChannelId>,
    pub state: TaskState,
}

impl BackgroundOperation {
    /// Running or waiting beyond its cancel boundary (not yet settled).
    pub fn is_active(&self) -> bool {
        matches!(
            self.state,
            TaskState::Running | TaskState::PastCancelBoundary
        )
    }
}

/// What closing one terminal or workspace released.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OwnershipCloseReport {
    /// Records that were still running and became `Cancelled`.
    pub cancelled: usize,
    /// Records that had already crossed an irreversible boundary.
    pub past_boundary: usize,
    /// All records removed by the close operation.
    pub removed: usize,
}

fn matches_key(operation: &BackgroundOperation, key: &OperationKey) -> bool {
    operation.workspace_id == key.workspace_id
        && operation.generation == key.generation
        && key
            .request_id
            .is_none_or(|request| operation.request_id == Some(request))
}

/// In-memory ledger of real background operations.
#[derive(Clone, Debug, Default)]
pub struct OperationLedger {
    operations: BTreeMap<OperationId, BackgroundOperation>,
}

impl OperationLedger {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.operations.len()
    }

    pub fn is_empty(&self) -> bool {
        self.operations.is_empty()
    }

    pub fn get(&self, id: &OperationId) -> Option<&BackgroundOperation> {
        self.operations.get(id)
    }

    /// All records in deterministic `OperationId` order.
    pub fn iter(&self) -> impl Iterator<Item = &BackgroundOperation> {
        self.operations.values()
    }

    /// The record of one kind carrying an exact worker request id, if any.
    /// Request ids are unique within the app's request counter, so this is the
    /// pending-map lookup for credential worker results and similar callbacks.
    pub fn operation_for_request(
        &self,
        kind: BackgroundOperationKind,
        request_id: RequestId,
    ) -> Option<&BackgroundOperation> {
        self.operations
            .values()
            .find(|op| op.kind == kind && op.request_id == Some(request_id))
    }

    pub fn operations_for_workspace(
        &self,
        workspace_id: &WorkspaceId,
    ) -> Vec<&BackgroundOperation> {
        self.operations
            .values()
            .filter(|op| &op.workspace_id == workspace_id)
            .collect()
    }

    pub fn operations_for_generation(
        &self,
        workspace_id: &WorkspaceId,
        generation: ConnectionGeneration,
    ) -> Vec<&BackgroundOperation> {
        self.operations
            .values()
            .filter(|op| &op.workspace_id == workspace_id && op.generation == generation)
            .collect()
    }

    /// Starts one record in [`TaskState::Running`] and returns its new
    /// [`OperationId`]. `key.request_id` is the worker correlation id (if any);
    /// `channel_id` is the owning terminal channel (if any).
    pub fn begin(
        &mut self,
        key: OperationKey,
        kind: BackgroundOperationKind,
        channel_id: Option<ChannelId>,
    ) -> OperationId {
        let operation_id = OperationId::generate();
        self.operations.insert(
            operation_id.clone(),
            BackgroundOperation {
                operation_id: operation_id.clone(),
                workspace_id: key.workspace_id,
                generation: key.generation,
                request_id: key.request_id,
                kind,
                channel_id,
                state: TaskState::Running,
            },
        );
        operation_id
    }

    /// First active record matching the key and kind. A key with
    /// `request_id: None` addresses any request of that workspace generation.
    pub fn active_request_id(
        &self,
        key: &OperationKey,
        kind: BackgroundOperationKind,
    ) -> Option<OperationId> {
        self.operations
            .values()
            .find(|op| op.kind == kind && op.is_active() && matches_key(op, key))
            .map(|op| op.operation_id.clone())
    }

    /// First active record matching the key, regardless of kind.
    pub fn active_request_any(&self, key: &OperationKey) -> Option<OperationId> {
        self.operations
            .values()
            .find(|op| op.is_active() && matches_key(op, key))
            .map(|op| op.operation_id.clone())
    }

    /// Whether an active record of this kind matches the key.
    pub fn is_request_active(&self, key: &OperationKey, kind: BackgroundOperationKind) -> bool {
        self.active_request_id(key, kind).is_some()
    }

    /// First active record for a terminal channel and kind.
    pub fn active_channel_id(
        &self,
        workspace_id: &WorkspaceId,
        channel_id: &ChannelId,
        kind: BackgroundOperationKind,
    ) -> Option<OperationId> {
        self.operations
            .values()
            .find(|op| {
                &op.workspace_id == workspace_id
                    && op.channel_id.as_ref() == Some(channel_id)
                    && op.kind == kind
                    && op.is_active()
            })
            .map(|op| op.operation_id.clone())
    }

    /// Marks a running record as beyond its irreversible cancel boundary.
    pub fn mark_past_cancel_boundary(&mut self, id: &OperationId) -> bool {
        match self.operations.get_mut(id) {
            Some(op) if op.state == TaskState::Running => {
                op.state = TaskState::PastCancelBoundary;
                true
            }
            _ => false,
        }
    }

    /// Cancels exactly the addressed record. Other records are never touched.
    pub fn cancel(&mut self, id: &OperationId) -> OperationCancelOutcome {
        let Some(op) = self.operations.get_mut(id) else {
            return OperationCancelOutcome::NotFound;
        };
        match op.state {
            TaskState::Running if op.kind.has_worker_cancel() || op.kind.is_local_cancellable() => {
                op.state = TaskState::Cancelled;
                OperationCancelOutcome::Cancelled
            }
            TaskState::Running => OperationCancelOutcome::NotCancellable,
            TaskState::PastCancelBoundary => OperationCancelOutcome::PastCancelBoundary,
            state => OperationCancelOutcome::AlreadyTerminal(state),
        }
    }

    /// Settles a running or past-boundary record as succeeded/failed.
    /// Cancelled and already-settled records are left untouched.
    pub fn finish(&mut self, id: &OperationId, success: bool) -> bool {
        match self.operations.get_mut(id) {
            Some(op) if matches!(op.state, TaskState::Running | TaskState::PastCancelBoundary) => {
                op.state = if success {
                    TaskState::Succeeded
                } else {
                    TaskState::Failed
                };
                true
            }
            _ => false,
        }
    }

    /// Settles the active record matching key and kind. Returns its id only
    /// when it was actually settled (cancelled/already terminal records are
    /// not overwritten by a late response).
    pub fn finish_request(
        &mut self,
        key: &OperationKey,
        kind: BackgroundOperationKind,
        success: bool,
    ) -> Option<OperationId> {
        let id = self.active_request_id(key, kind)?;
        if self.finish(&id, success) {
            Some(id)
        } else {
            None
        }
    }

    /// Settles every active record matching the key, regardless of kind.
    pub fn finish_request_any(&mut self, key: &OperationKey, success: bool) -> Vec<OperationId> {
        let ids: Vec<OperationId> = self
            .operations
            .values()
            .filter(|op| op.is_active() && matches_key(op, key))
            .map(|op| op.operation_id.clone())
            .collect();
        ids.into_iter()
            .filter(|id| self.finish(id, success))
            .collect()
    }

    /// Settles the active record bound to one terminal channel and kind.
    pub fn finish_channel(
        &mut self,
        workspace_id: &WorkspaceId,
        channel_id: &ChannelId,
        kind: BackgroundOperationKind,
        success: bool,
    ) -> Option<OperationId> {
        let id = self.active_channel_id(workspace_id, channel_id, kind)?;
        if self.finish(&id, success) {
            Some(id)
        } else {
            None
        }
    }

    /// Cancels the active record matching key and kind, if any.
    pub fn cancel_request(
        &mut self,
        key: &OperationKey,
        kind: BackgroundOperationKind,
    ) -> OperationCancelOutcome {
        let Some(id) = self.active_request_id(key, kind) else {
            return OperationCancelOutcome::NotFound;
        };
        self.cancel(&id)
    }

    /// Marks every active record of the exact workspace generation as failed
    /// (connection lost, disconnect, failed connect). Other generations and
    /// other workspaces are untouched.
    pub fn fail_generation(
        &mut self,
        workspace_id: &WorkspaceId,
        generation: ConnectionGeneration,
    ) -> usize {
        let mut failed = 0;
        for op in self.operations.values_mut() {
            if &op.workspace_id == workspace_id && op.generation == generation && op.is_active() {
                op.state = TaskState::Failed;
                failed += 1;
            }
        }
        failed
    }

    /// Invalidates active records from older generations after a reconnect.
    /// They are marked failed, never replayed or retried.
    pub fn invalidate_generations_before(
        &mut self,
        workspace_id: &WorkspaceId,
        current: ConnectionGeneration,
    ) -> usize {
        let mut invalidated = 0;
        for op in self.operations.values_mut() {
            if &op.workspace_id == workspace_id && op.generation < current && op.is_active() {
                op.state = TaskState::Failed;
                invalidated += 1;
            }
        }
        invalidated
    }

    /// Releases only the records owned by one terminal of the workspace.
    /// Running records become cancelled; records past their boundary are
    /// reported and also removed. Other terminals and workspaces stay.
    pub fn close_terminal(
        &mut self,
        workspace_id: &WorkspaceId,
        channel_id: &ChannelId,
    ) -> OwnershipCloseReport {
        let ids: Vec<OperationId> = self
            .operations
            .values()
            .filter(|op| {
                &op.workspace_id == workspace_id && op.channel_id.as_ref() == Some(channel_id)
            })
            .map(|op| op.operation_id.clone())
            .collect();
        self.remove_records(&ids)
    }

    /// Releases only the records owned by the named workspace. Running records
    /// become cancelled, records past their boundary are reported and all its
    /// records are removed. Other workspaces are untouched.
    pub fn close_workspace(&mut self, workspace_id: &WorkspaceId) -> OwnershipCloseReport {
        let ids: Vec<OperationId> = self
            .operations
            .values()
            .filter(|op| &op.workspace_id == workspace_id)
            .map(|op| op.operation_id.clone())
            .collect();
        self.remove_records(&ids)
    }

    fn remove_records(&mut self, ids: &[OperationId]) -> OwnershipCloseReport {
        let mut report = OwnershipCloseReport::default();
        for id in ids {
            if let Some(op) = self.operations.get_mut(id) {
                match op.state {
                    TaskState::Running => {
                        op.state = TaskState::Cancelled;
                        report.cancelled += 1;
                    }
                    TaskState::PastCancelBoundary => report.past_boundary += 1,
                    _ => {}
                }
            }
            if self.operations.remove(id).is_some() {
                report.removed += 1;
            }
        }
        report
    }
}
