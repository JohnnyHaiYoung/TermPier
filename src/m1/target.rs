//! Immutable target snapshots and connection-generation tracking.
//!
//! A [`TargetSnapshot`] captures the exact destination of an asynchronous
//! operation when it is requested. Callbacks validate the captured snapshot
//! against a [`GenerationRegistry`] instead of consulting an "active tab" or
//! any other mutable UI state. Display names are never identities.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::m1::ids::{ConnectionGeneration, IdError, RequestId, WorkspaceId};

/// The immutable target captured when an asynchronous operation is requested.
///
/// Fields are private and there are no setters: once a snapshot exists its
/// workspace, connection generation and request identifier cannot change. A
/// reconnect advances the registry and invalidates snapshots from the old
/// generation; it never edits a snapshot or replays an old request.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct TargetSnapshot {
    workspace_id: WorkspaceId,
    connection_generation: ConnectionGeneration,
    request_id: RequestId,
}

impl TargetSnapshot {
    /// Builds a snapshot from already validated identifiers.
    pub fn new(
        workspace_id: WorkspaceId,
        connection_generation: ConnectionGeneration,
        request_id: RequestId,
    ) -> Self {
        Self {
            workspace_id,
            connection_generation,
            request_id,
        }
    }

    /// Builds a snapshot from raw boundary values, validating each one.
    pub fn from_raw(
        workspace_id: &str,
        connection_generation: u64,
        request_id: u64,
    ) -> Result<Self, IdError> {
        Ok(Self::new(
            WorkspaceId::new(workspace_id)?,
            ConnectionGeneration::new(connection_generation)?,
            RequestId::new(request_id)?,
        ))
    }

    /// The workspace that owns the operation.
    pub fn workspace_id(&self) -> &WorkspaceId {
        &self.workspace_id
    }

    /// The connection generation that was current when the request was created.
    pub fn connection_generation(&self) -> ConnectionGeneration {
        self.connection_generation
    }

    /// The asynchronous request this snapshot was captured for.
    pub fn request_id(&self) -> RequestId {
        self.request_id
    }

    /// Consumes the snapshot and returns its identifiers.
    pub fn into_parts(self) -> (WorkspaceId, ConnectionGeneration, RequestId) {
        (
            self.workspace_id,
            self.connection_generation,
            self.request_id,
        )
    }
}

/// Result of validating a snapshot against the current connection generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetOutcome {
    /// The workspace is registered and the snapshot matches its current generation.
    Current,
    /// No workspace with the snapshot's [`WorkspaceId`] is registered.
    UnknownWorkspace,
    /// The workspace is registered, but its current generation differs from the
    /// snapshot's. Callbacks from the old connection must be discarded.
    StaleGeneration {
        received: ConnectionGeneration,
        current: ConnectionGeneration,
    },
}

impl TargetOutcome {
    /// True only for [`TargetOutcome::Current`].
    pub fn is_current(self) -> bool {
        matches!(self, Self::Current)
    }
}

impl fmt::Display for TargetOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Current => f.write_str("current"),
            Self::UnknownWorkspace => f.write_str("unknown workspace"),
            Self::StaleGeneration { received, current } => {
                write!(f, "stale generation {received} (current is {current})")
            }
        }
    }
}

/// Errors from registration or reconnect bookkeeping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegistryError {
    /// `reconnect` was called for a workspace that is not registered.
    UnknownWorkspace,
    /// `register` was called for a workspace that is already registered.
    AlreadyRegistered,
    /// The workspace is already at [`ConnectionGeneration::MAX`].
    GenerationExhausted,
}

impl fmt::Display for RegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownWorkspace => f.write_str("workspace is not registered"),
            Self::AlreadyRegistered => f.write_str("workspace is already registered"),
            Self::GenerationExhausted => f.write_str("connection generation is exhausted"),
        }
    }
}

impl std::error::Error for RegistryError {}

/// Tracks the current connection generation per workspace.
///
/// The registry is keyed by typed [`WorkspaceId`] and deliberately never
/// consults display names, host addresses or the active UI tab. It is
/// in-memory runtime state: restarting the application must not replay old
/// tasks or resurrect old generations.
#[derive(Clone, Debug, Default)]
pub struct GenerationRegistry {
    current: BTreeMap<WorkspaceId, ConnectionGeneration>,
    rejected_unknown: u64,
    rejected_stale: u64,
}

impl GenerationRegistry {
    /// Creates an empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a newly opened workspace at `generation`.
    ///
    /// A [`WorkspaceId`] can be registered only once. Callers that need a new
    /// generation for an existing workspace must call [`Self::reconnect`].
    /// Re-registering an existing workspace is refused so that an older
    /// generation can never be reinstated by accident.
    pub fn register(
        &mut self,
        workspace_id: &WorkspaceId,
        generation: ConnectionGeneration,
    ) -> Result<(), RegistryError> {
        if self.current.contains_key(workspace_id) {
            return Err(RegistryError::AlreadyRegistered);
        }
        self.current.insert(workspace_id.clone(), generation);
        Ok(())
    }

    /// Advances an existing workspace to its next connection generation.
    ///
    /// Returns the new generation. Unknown workspaces and an exhausted
    /// counter leave the registry unchanged.
    pub fn reconnect(
        &mut self,
        workspace_id: &WorkspaceId,
    ) -> Result<ConnectionGeneration, RegistryError> {
        let current = self
            .current
            .get_mut(workspace_id)
            .ok_or(RegistryError::UnknownWorkspace)?;
        let next = current
            .checked_next()
            .ok_or(RegistryError::GenerationExhausted)?;
        *current = next;
        Ok(next)
    }

    /// Removes a workspace whose connection or workspace has closed.
    pub fn unregister(&mut self, workspace_id: &WorkspaceId) -> Option<ConnectionGeneration> {
        self.current.remove(workspace_id)
    }

    /// Returns the generation currently registered for `workspace_id`.
    pub fn current(&self, workspace_id: &WorkspaceId) -> Option<ConnectionGeneration> {
        self.current.get(workspace_id).copied()
    }

    /// Validates a captured snapshot against the current generation.
    ///
    /// Returns [`TargetOutcome::Current`] only when the snapshot's workspace is
    /// registered with the same generation. Unknown workspaces and generation
    /// mismatches (older or otherwise different generations) are rejected and
    /// counted; a `Current` result is not counted. The snapshot's request id
    /// travels with callbacks for request correlation and does not affect
    /// generational validity. This is the only entry point that changes the
    /// rejection counters.
    pub fn validate(&mut self, target: &TargetSnapshot) -> TargetOutcome {
        match self.current.get(target.workspace_id()) {
            None => {
                self.rejected_unknown = self.rejected_unknown.saturating_add(1);
                TargetOutcome::UnknownWorkspace
            }
            Some(&current) if current == target.connection_generation() => TargetOutcome::Current,
            Some(&current) => {
                self.rejected_stale = self.rejected_stale.saturating_add(1);
                TargetOutcome::StaleGeneration {
                    received: target.connection_generation(),
                    current,
                }
            }
        }
    }

    /// Checks a snapshot without recording a rejection.
    pub fn is_current(&self, target: &TargetSnapshot) -> bool {
        self.current.get(target.workspace_id()) == Some(&target.connection_generation())
    }

    /// Whether a generation is registered for `workspace_id`.
    pub fn contains(&self, workspace_id: &WorkspaceId) -> bool {
        self.current.contains_key(workspace_id)
    }

    /// Number of registered workspaces.
    pub fn len(&self) -> usize {
        self.current.len()
    }

    /// Whether no workspace is registered.
    pub fn is_empty(&self) -> bool {
        self.current.is_empty()
    }

    /// Total number of snapshots rejected by [`Self::validate`].
    pub fn rejected(&self) -> u64 {
        self.rejected_unknown.saturating_add(self.rejected_stale)
    }

    /// Number of snapshots rejected because their workspace was unknown.
    pub fn rejected_unknown_workspace(&self) -> u64 {
        self.rejected_unknown
    }

    /// Number of snapshots rejected because their generation was not current.
    pub fn rejected_stale_generation(&self) -> u64 {
        self.rejected_stale
    }
}
