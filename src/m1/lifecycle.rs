//! M1-04 workspace task ownership and cancellation boundaries.
//!
//! Task records are intentionally in-memory only: after a process restart the
//! registry is empty and old tasks are never replayed. Every task is bound to
//! an explicit WorkspaceId/ConnectionGeneration/OperationId. Cancellation acts
//! only on the addressed OperationId; a task that crossed its irrevocable
//! boundary reports that cancellation is no longer available.
use crate::m1::ids::{ConnectionGeneration, OperationId, WorkspaceId};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskState {
    Running,
    PastCancelBoundary,
    Succeeded,
    Failed,
    Cancelled,
}

impl TaskState {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Cancelled)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskRecord {
    pub operation_id: OperationId,
    pub workspace_id: WorkspaceId,
    pub generation: ConnectionGeneration,
    pub state: TaskState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskCancelOutcome {
    Cancelled,
    AlreadyTerminal(TaskState),
    PastCancelBoundary,
    NotFound,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct WorkspaceCloseReport {
    pub cancelled: usize,
    pub past_boundary: usize,
    pub removed: usize,
}

#[derive(Clone, Debug, Default)]
pub struct TaskRegistry {
    tasks: BTreeMap<OperationId, TaskRecord>,
}

impl TaskRegistry {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn len(&self) -> usize {
        self.tasks.len()
    }
    pub fn is_empty(&self) -> bool {
        self.tasks.is_empty()
    }
    pub fn get(&self, id: &OperationId) -> Option<&TaskRecord> {
        self.tasks.get(id)
    }
    pub fn state(&self, id: &OperationId) -> Option<TaskState> {
        self.tasks.get(id).map(|t| t.state)
    }
    pub fn tasks_for(&self, workspace_id: &WorkspaceId) -> Vec<&TaskRecord> {
        self.tasks
            .values()
            .filter(|t| &t.workspace_id == workspace_id)
            .collect()
    }

    /// Starts one in-memory task for an explicit workspace generation. The
    /// caller can only later address it through the returned OperationId.
    pub fn start(
        &mut self,
        workspace_id: WorkspaceId,
        generation: ConnectionGeneration,
    ) -> OperationId {
        let operation_id = OperationId::generate();
        self.tasks.insert(
            operation_id.clone(),
            TaskRecord {
                operation_id: operation_id.clone(),
                workspace_id,
                generation,
                state: TaskState::Running,
            },
        );
        operation_id
    }

    /// Cancellation affects exactly the addressed task and only while it is
    /// still before its irreversible boundary. Other tasks remain untouched.
    pub fn request_cancel(&mut self, id: &OperationId) -> TaskCancelOutcome {
        let Some(task) = self.tasks.get_mut(id) else {
            return TaskCancelOutcome::NotFound;
        };
        match task.state {
            TaskState::Running => {
                task.state = TaskState::Cancelled;
                TaskCancelOutcome::Cancelled
            }
            TaskState::PastCancelBoundary => TaskCancelOutcome::PastCancelBoundary,
            terminal => TaskCancelOutcome::AlreadyTerminal(terminal),
        }
    }

    pub fn mark_past_cancel_boundary(&mut self, id: &OperationId) -> bool {
        match self.tasks.get_mut(id) {
            Some(task) if task.state == TaskState::Running => {
                task.state = TaskState::PastCancelBoundary;
                true
            }
            _ => false,
        }
    }

    pub fn finish(&mut self, id: &OperationId, success: bool) -> bool {
        match self.tasks.get_mut(id) {
            Some(task)
                if matches!(
                    task.state,
                    TaskState::Running | TaskState::PastCancelBoundary
                ) =>
            {
                task.state = if success {
                    TaskState::Succeeded
                } else {
                    TaskState::Failed
                };
                true
            }
            _ => false,
        }
    }

    /// Closes only the named workspace. Running tasks owned by it are
    /// cancelled; tasks past the cancel boundary are reported (not pretended
    /// cancelled); all its records are removed. Other workspaces are untouched.
    pub fn close_workspace(&mut self, workspace_id: &WorkspaceId) -> WorkspaceCloseReport {
        let ids: Vec<OperationId> = self
            .tasks
            .iter()
            .filter(|(_, t)| &t.workspace_id == workspace_id)
            .map(|(id, _)| id.clone())
            .collect();
        let mut report = WorkspaceCloseReport::default();
        for id in ids {
            if let Some(task) = self.tasks.get_mut(&id) {
                match task.state {
                    TaskState::Running => {
                        task.state = TaskState::Cancelled;
                        report.cancelled += 1;
                    }
                    TaskState::PastCancelBoundary => report.past_boundary += 1,
                    state if state.is_terminal() => {}
                    _ => {}
                }
            }
            self.tasks.remove(&id);
            report.removed += 1;
        }
        report
    }

    /// A reconnect invalidates old work metadata. It does not replay anything:
    /// records from older generations are marked Failed and terminal/removal
    /// is left to the caller. Returns the number of records invalidated.
    pub fn invalidate_generations_before(
        &mut self,
        workspace_id: &WorkspaceId,
        current: ConnectionGeneration,
    ) -> usize {
        let mut n = 0;
        for t in self
            .tasks
            .values_mut()
            .filter(|t| &t.workspace_id == workspace_id)
        {
            if t.generation < current && !t.state.is_terminal() {
                t.state = TaskState::Failed;
                n += 1;
            }
        }
        n
    }
}
