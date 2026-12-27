//! Runtime workspace state: ownership, terminal pages, generations and events.
//!
//! Configuration (crate::config) and runtime state are deliberately separate.
//! A workspace is created per explicit open and owns its terminals and
//! presentation state. Every asynchronous demo result carries the workspace
//! id, connection generation, request id and terminal id so it can only be
//! applied to the exact session that issued it.

use crate::demo;
use crate::m1::ids::{ChannelId, ConnectionGeneration, OperationId, RequestId, WorkspaceId};
use crate::m1::lifecycle::{TaskCancelOutcome, TaskRegistry, TaskState, WorkspaceCloseReport};
use crate::m1::target::{GenerationRegistry, TargetOutcome, TargetSnapshot};
use crate::m1::task_ownership::{OperationLedger, OwnershipCloseReport};
use crate::model::new_id;
use std::collections::HashMap;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    Banner,
    Output,
    Command,
    Error,
    System,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalLine {
    pub kind: LineKind,
    pub text: String,
}

impl TerminalLine {
    pub fn new(kind: LineKind, text: impl Into<String>) -> Self {
        Self {
            kind,
            text: text.into(),
        }
    }
}

/// One terminal page. Names, cwd, input and scroll position are page-local.
#[derive(Clone, Debug, PartialEq)]
pub struct Terminal {
    pub id: String,
    pub title: String,
    pub cwd: String,
    pub lines: Vec<TerminalLine>,
    pub input: String,
    /// Last scroll offset in logical points, restored when switching tabs.
    pub scroll_y: f32,
    /// Set after new output so the UI scrolls this page to the bottom once.
    pub scroll_to_bottom: bool,
    /// Last measured character grid reported by the desktop layer.
    pub cols: usize,
    pub rows: usize,
}

impl Terminal {
    pub fn new(id: String, title: String, cwd: String, lines: Vec<TerminalLine>) -> Self {
        Self {
            id,
            title,
            cwd,
            lines,
            input: String::new(),
            scroll_y: 0.0,
            scroll_to_bottom: false,
            cols: 80,
            rows: 24,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceSeed {
    pub host_id: String,
    pub home_dir: String,
    pub username: String,
    pub hostname: String,
    pub banner: Vec<TerminalLine>,
}

/// A running workspace and everything that belongs to its host session.
#[derive(Clone, Debug, PartialEq)]
pub struct Workspace {
    pub host_id: String,
    /// Incremented by reconnect. Old-generation events become stale.
    pub generation: u64,
    pub home_dir: String,
    pub username: String,
    pub hostname: String,
    pub banner: Vec<TerminalLine>,
    pub terminals: Vec<Terminal>,
    pub active_terminal: Option<String>,
    next_terminal_number: u32,
    /// Selected directory in the left file panel (independent per workspace).
    pub file_dir: String,
    pub selected_file: Option<String>,
    pub file_scroll_y: f32,
    pub system_scroll_y: f32,
    /// Number of stale / undeliverable demo events discarded for this workspace.
    pub discarded_events: u32,
    /// Number of valid demo events applied to this workspace.
    pub applied_events: u32,
}

impl Workspace {
    pub fn new(seed: WorkspaceSeed) -> Self {
        let first_id = new_id("term");
        let first = Terminal::new(
            first_id.clone(),
            "终端 1".to_string(),
            seed.home_dir.clone(),
            seed.banner.clone(),
        );
        Self {
            host_id: seed.host_id,
            generation: 1,
            home_dir: seed.home_dir.clone(),
            username: seed.username,
            hostname: seed.hostname,
            banner: seed.banner,
            terminals: vec![first],
            active_terminal: Some(first_id),
            next_terminal_number: 2,
            file_dir: seed.home_dir,
            selected_file: None,
            file_scroll_y: 0.0,
            system_scroll_y: 0.0,
            discarded_events: 0,
            applied_events: 0,
        }
    }

    pub fn active_terminal(&self) -> Option<&Terminal> {
        let id = self.active_terminal.as_deref()?;
        self.terminals.iter().find(|t| t.id == id)
    }

    pub fn active_terminal_mut(&mut self) -> Option<&mut Terminal> {
        let id = self.active_terminal.clone()?;
        self.terminals.iter_mut().find(|t| t.id == id)
    }

    pub fn terminal(&self, id: &str) -> Option<&Terminal> {
        self.terminals.iter().find(|t| t.id == id)
    }

    pub fn terminal_mut(&mut self, id: &str) -> Option<&mut Terminal> {
        self.terminals.iter_mut().find(|t| t.id == id)
    }

    fn allocate_terminal_number(&mut self) -> u32 {
        let n = self.next_terminal_number;
        self.next_terminal_number += 1;
        n
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceEvent {
    pub host_id: String,
    pub generation: u64,
    pub request_id: u64,
    pub terminal_id: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EventOutcome {
    Applied,
    StaleGeneration { received: u64, current: u64 },
    UnknownTerminal,
    UnknownWorkspace,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PendingEvent {
    pub due: Instant,
    pub event: WorkspaceEvent,
    /// M1-04 task for this queued delivery; None only for boundary-invalid ids.
    pub operation: Option<OperationId>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DeliveryReport {
    pub applied: usize,
    pub stale: usize,
    pub unknown: usize,
    /// Expired events suppressed because the owning OperationId was cancelled.
    pub cancelled: usize,
}

impl DeliveryReport {
    pub fn total(&self) -> usize {
        self.applied + self.stale + self.unknown + self.cancelled
    }
}

/// Owns all runtime workspaces and the small simulated event bus.
#[derive(Clone)]
pub struct Runtime {
    workspaces: HashMap<String, Workspace>,
    order: Vec<String>,
    pending: Vec<PendingEvent>,
    next_request_id: u64,
    /// Product-level M1 generation registry. Workspace maps remain keyed by the
    /// legacy string id, while all event validation and reconnect advancement
    /// now pass through the strong-typed M1 target snapshot.
    target_registry: GenerationRegistry,
    /// M1-04 in-memory task ownership. Deliberately never persisted/replayed.
    task_registry: TaskRegistry,
    /// M1-T11 in-memory ownership for real SSH/SFTP/transfer/monitor work.
    operation_ledger: OperationLedger,
}

impl Default for Runtime {
    fn default() -> Self {
        Self::new()
    }
}

impl Runtime {
    pub fn new() -> Self {
        Self {
            workspaces: HashMap::new(),
            order: Vec::new(),
            pending: Vec::new(),
            next_request_id: 1,
            target_registry: GenerationRegistry::new(),
            task_registry: TaskRegistry::new(),
            operation_ledger: OperationLedger::new(),
        }
    }

    /// Creates an empty real-SSH workspace before any channel is committed.
    /// No terminal tab exists until the server accepts session+PTY+shell.
    pub fn add_remote_workspace(
        &mut self,
        host_id: &str,
        home_dir: &str,
        username: &str,
        hostname: &str,
    ) -> &mut Workspace {
        let workspace = Workspace {
            host_id: host_id.to_string(),
            generation: 1,
            home_dir: home_dir.to_string(),
            username: username.to_string(),
            hostname: hostname.to_string(),
            banner: Vec::new(),
            terminals: Vec::new(),
            active_terminal: None,
            next_terminal_number: 1,
            file_dir: String::new(),
            selected_file: None,
            file_scroll_y: 0.0,
            system_scroll_y: 0.0,
            discarded_events: 0,
            applied_events: 0,
        };
        let wid = runtime_workspace_id(host_id);
        // A re-opened workspace must not inherit ownership records from an
        // earlier runtime that used the same host id.
        self.operation_ledger.close_workspace(&wid);
        self.target_registry.unregister(&wid);
        self.target_registry
            .register(&wid, ConnectionGeneration::FIRST)
            .expect("fresh remote workspace target registration");
        self.workspaces.insert(host_id.to_string(), workspace);
        self.order.push(host_id.to_string());
        self.workspace_mut(host_id).expect("just inserted")
    }

    /// Commits a terminal tab only after the SSH worker confirmed session+PTY+shell.
    pub fn add_remote_terminal(
        &mut self,
        host_id: &str,
        terminal_id: &str,
        cols: usize,
        rows: usize,
    ) -> Option<String> {
        let ws = self.workspace_mut(host_id)?;
        let title = format!("终端 {}", ws.next_terminal_number);
        ws.next_terminal_number += 1;
        let mut term = Terminal::new(
            terminal_id.to_string(),
            title.clone(),
            ws.home_dir.clone(),
            Vec::new(),
        );
        term.cols = cols.max(1);
        term.rows = rows.max(1);
        ws.terminals.push(term);
        ws.active_terminal = Some(terminal_id.to_string());
        Some(title)
    }

    pub fn workspace_ids(&self) -> &[String] {
        &self.order
    }

    pub fn workspace(&self, host_id: &str) -> Option<&Workspace> {
        self.workspaces.get(host_id)
    }

    pub fn workspace_mut(&mut self, host_id: &str) -> Option<&mut Workspace> {
        self.workspaces.get_mut(host_id)
    }

    /// Creates the workspace if absent; an existing workspace (and its
    /// terminals, focus, directory and scroll positions) is never reset.
    pub fn open_workspace(&mut self, seed: WorkspaceSeed) -> &mut Workspace {
        let host_id = seed.host_id.clone();
        if !self.workspaces.contains_key(&host_id) {
            self.order.push(host_id.clone());
            self.workspaces
                .insert(host_id.clone(), Workspace::new(seed));
            let wid = runtime_workspace_id(&host_id);
            if !self.target_registry.contains(&wid) {
                self.target_registry
                    .register(&wid, ConnectionGeneration::FIRST)
                    .expect("fresh workspace target registration");
            }
        }
        self.workspaces
            .get_mut(&host_id)
            .expect("workspace inserted above")
    }

    /// Opens a workspace for a known demo host. Normal profiles never call this.
    pub fn ensure_demo_workspace(&mut self, host_id: &str) -> bool {
        let Some(info) = demo::host_info(host_id) else {
            return false;
        };
        if self.workspaces.contains_key(host_id) {
            return true;
        }
        let seed = WorkspaceSeed {
            host_id: host_id.to_string(),
            home_dir: info.home.to_string(),
            username: info.username.to_string(),
            hostname: info.name.to_string(),
            banner: demo::banner(host_id),
        };
        self.open_workspace(seed);
        true
    }

    /// "复制终端": a new independent page on the same host workspace and
    /// generation. It does not copy input, output, cwd or scroll state.
    pub fn copy_terminal(&mut self, host_id: &str) -> Option<String> {
        let ws = self.workspaces.get_mut(host_id)?;
        let number = ws.allocate_terminal_number();
        let mut lines = ws.banner.clone();
        lines.push(TerminalLine::new(
            LineKind::System,
            "新终端 · 同一主机与工作区，独立样例页；未复制原终端的输入、输出或当前目录。",
        ));
        let term = Terminal::new(
            new_id("term"),
            format!("终端 {number}"),
            ws.home_dir.clone(),
            lines,
        );
        let id = term.id.clone();
        ws.terminals.push(term);
        ws.active_terminal = Some(id.clone());
        Some(id)
    }

    /// Opens a new demo terminal at a specific directory (directory menu action).
    pub fn new_terminal_in_dir(&mut self, host_id: &str, dir: Option<&str>) -> Option<String> {
        let ws = self.workspaces.get_mut(host_id)?;
        let number = ws.allocate_terminal_number();
        let cwd = dir
            .map(str::to_string)
            .unwrap_or_else(|| ws.home_dir.clone());
        let mut lines = ws.banner.clone();
        lines.push(TerminalLine::new(
            LineKind::System,
            "新终端 · 同一主机与工作区，独立样例页。",
        ));
        let term = Terminal::new(new_id("term"), format!("终端 {number}"), cwd, lines);
        let id = term.id.clone();
        ws.terminals.push(term);
        ws.active_terminal = Some(id.clone());
        Some(id)
    }

    pub fn set_active_terminal(&mut self, host_id: &str, terminal_id: &str) -> bool {
        let Some(ws) = self.workspaces.get_mut(host_id) else {
            return false;
        };
        if ws.terminals.iter().any(|t| t.id == terminal_id) {
            ws.active_terminal = Some(terminal_id.to_string());
            true
        } else {
            false
        }
    }

    /// Closes only the given page. Host, other terminals and workspace remain.
    /// Returns true when the page existed and was removed.
    pub fn close_terminal(&mut self, host_id: &str, terminal_id: &str) -> bool {
        let Some(ws) = self.workspaces.get_mut(host_id) else {
            return false;
        };
        let Some(index) = ws.terminals.iter().position(|t| t.id == terminal_id) else {
            return false;
        };
        let was_active = ws.active_terminal.as_deref() == Some(terminal_id);
        ws.terminals.remove(index);
        if was_active {
            ws.active_terminal = if ws.terminals.is_empty() {
                None
            } else {
                let next = index.min(ws.terminals.len() - 1);
                Some(ws.terminals[next].id.clone())
            };
        }
        if let (Ok(wid), Ok(channel)) = (WorkspaceId::new(host_id), ChannelId::new(terminal_id)) {
            // M1-T11: closing this page releases only operations bound to it.
            self.operation_ledger.close_terminal(&wid, &channel);
        }
        true
    }

    /// Closes every terminal except keep_id. Returns the number closed.
    pub fn close_other_terminals(&mut self, host_id: &str, keep_id: &str) -> Option<usize> {
        let ws = self.workspaces.get_mut(host_id)?;
        if !ws.terminals.iter().any(|t| t.id == keep_id) {
            return None;
        }
        let removed: Vec<String> = ws
            .terminals
            .iter()
            .filter(|t| t.id != keep_id)
            .map(|t| t.id.clone())
            .collect();
        let before = ws.terminals.len();
        ws.terminals.retain(|t| t.id == keep_id);
        ws.active_terminal = Some(keep_id.to_string());
        if let Ok(wid) = WorkspaceId::new(host_id) {
            for terminal_id in &removed {
                if let Ok(channel) = ChannelId::new(terminal_id.as_str()) {
                    self.operation_ledger.close_terminal(&wid, &channel);
                }
            }
        }
        Some(before - 1)
    }

    pub fn rename_terminal(
        &mut self,
        host_id: &str,
        terminal_id: &str,
        new_title: &str,
    ) -> Result<(), &'static str> {
        let title = new_title.trim();
        if title.is_empty() {
            return Err("页签名称不能为空");
        }
        let Some(ws) = self.workspaces.get_mut(host_id) else {
            return Err("工作区不存在");
        };
        let Some(term) = ws.terminals.iter_mut().find(|t| t.id == terminal_id) else {
            return Err("该终端页签不存在或已关闭");
        };
        term.title = title.to_string();
        Ok(())
    }

    /// Simulates a reconnect: bumps the connection generation. Pending events
    /// from the old generation will be discarded when they arrive. No input is replayed.
    pub fn simulate_reconnect(&mut self, host_id: &str) -> Option<u64> {
        let wid = runtime_workspace_id(host_id);
        let generation = match self.target_registry.reconnect(&wid) {
            Ok(generation) => generation,
            Err(_) => {
                // A legacy runtime path may have inserted a workspace before
                // registry registration existed; seed it once and reconnect.
                let current = self.workspaces.get(host_id)?.generation;
                let next = current.checked_add(1)?;
                let generation = ConnectionGeneration::new(next).ok()?;
                let _ = self.target_registry.register(&wid, generation);
                generation
            }
        };
        // M1-04: reconnect invalidates only old-generation work records; it
        // never replays their results and other workspaces are untouched.
        self.task_registry
            .invalidate_generations_before(&wid, generation);
        self.operation_ledger
            .invalidate_generations_before(&wid, generation);
        let ws = self.workspaces.get_mut(host_id)?;
        ws.generation = generation.get();
        let hostname = ws.hostname.clone();
        if let Some(term) = ws.active_terminal_mut() {
            term.lines.push(TerminalLine::new(
                LineKind::System,
                format!("—— 已模拟重连：{hostname} 连接代际更新为 {generation}。旧代际的延迟事件将被丢弃，不重放输入。——"),
            ));
            term.scroll_to_bottom = true;
        }
        Some(generation.get())
    }

    pub fn generation(&self, host_id: &str) -> Option<u64> {
        self.workspaces.get(host_id).map(|w| w.generation)
    }

    /// Validate an immutable M1 snapshot against the runtime registry.
    pub fn validate_target(&mut self, target: &TargetSnapshot) -> TargetOutcome {
        self.target_registry.validate(target)
    }

    /// Product-level M1 snapshot for a request aimed at this workspace.
    pub fn target_snapshot(&self, host_id: &str, request_id: RequestId) -> Option<TargetSnapshot> {
        let ws = self.workspaces.get(host_id)?;
        let wid = WorkspaceId::new(host_id).ok()?;
        let generation = ConnectionGeneration::new(ws.generation).ok()?;
        Some(TargetSnapshot::new(wid, generation, request_id))
    }

    /// Read-only view of the M1 generation registry for isolation tests.
    pub fn target_registry(&self) -> &GenerationRegistry {
        &self.target_registry
    }

    /// Read-only view of M1-04 in-memory task ownership.
    pub fn task_registry(&self) -> &TaskRegistry {
        &self.task_registry
    }

    /// Mutable task entry point for real runtime operations/tests.
    pub fn task_registry_mut(&mut self) -> &mut TaskRegistry {
        &mut self.task_registry
    }

    /// M1-T11 ownership ledger for real background operations.
    pub fn operation_ledger(&self) -> &OperationLedger {
        &self.operation_ledger
    }

    /// Mutable ownership ledger entry point used by the real SSH paths.
    pub fn operation_ledger_mut(&mut self) -> &mut OperationLedger {
        &mut self.operation_ledger
    }

    /// M1-T11: aligns the target registry with the generation a real SSH
    /// workspace entered (initial 1 or an incremented reconnect), then
    /// invalidates older-generation task and ownership records. It never moves
    /// a registered generation backwards.
    pub fn sync_real_generation(&mut self, host_id: &str, generation: u64) -> bool {
        let (Ok(wid), Ok(target)) = (
            WorkspaceId::new(host_id),
            ConnectionGeneration::new(generation),
        ) else {
            return false;
        };
        loop {
            match self.target_registry.current(&wid) {
                Some(current) if current == target => break,
                Some(current) if current < target => {
                    if self.target_registry.reconnect(&wid).is_err() {
                        return false;
                    }
                }
                Some(_) => return false,
                None => {
                    if self.target_registry.register(&wid, target).is_err() {
                        return false;
                    }
                    break;
                }
            }
        }
        self.task_registry
            .invalidate_generations_before(&wid, target);
        self.operation_ledger
            .invalidate_generations_before(&wid, target);
        true
    }

    /// M1-T11: closes one runtime workspace on the owning side. Pending events
    /// for it are dropped, its target generation is unregistered, and its task
    /// and operation records are released. Other workspaces are untouched.
    /// Returns the task and ownership close reports when the workspace existed.
    pub fn close_workspace(
        &mut self,
        host_id: &str,
    ) -> Option<(WorkspaceCloseReport, OwnershipCloseReport)> {
        let wid = WorkspaceId::new(host_id).ok()?;
        if !self.workspaces.contains_key(host_id) {
            return None;
        }
        self.workspaces.remove(host_id);
        self.order.retain(|id| id != host_id);
        self.pending
            .retain(|pending| pending.event.host_id != host_id);
        self.target_registry.unregister(&wid);
        let tasks = self.task_registry.close_workspace(&wid);
        let operations = self.operation_ledger.close_workspace(&wid);
        Some((tasks, operations))
    }

    fn next_request(&mut self) -> u64 {
        let id = self.next_request_id;
        self.next_request_id += 1;
        id
    }

    /// Queues a demo output event bound to a specific generation, due at a
    /// specific instant. Used by the shell 'ping' builtin and by tests.
    pub fn enqueue_event_at(
        &mut self,
        host_id: &str,
        terminal_id: &str,
        generation: u64,
        text: impl Into<String>,
        due: Instant,
    ) -> Option<WorkspaceEvent> {
        let ws = self.workspaces.get(host_id)?;
        if !ws.terminals.iter().any(|t| t.id == terminal_id) {
            return None;
        }
        let request_id = self.next_request();
        let event = WorkspaceEvent {
            host_id: host_id.to_string(),
            generation,
            request_id,
            terminal_id: terminal_id.to_string(),
            text: text.into(),
        };
        let operation = match (
            WorkspaceId::new(host_id),
            ConnectionGeneration::new(generation),
        ) {
            (Ok(workspace), Ok(generation)) => {
                Some(self.task_registry.start(workspace, generation))
            }
            _ => None,
        };
        self.pending.push(PendingEvent {
            due,
            event: event.clone(),
            operation,
        });
        Some(event)
    }

    /// Queues simulated terminal output for the current generation after delay.
    pub fn enqueue_delayed_output(
        &mut self,
        host_id: &str,
        terminal_id: &str,
        text: impl Into<String>,
        delay: Duration,
    ) -> Option<WorkspaceEvent> {
        let generation = self.workspaces.get(host_id)?.generation;
        let due = Instant::now() + delay;
        self.enqueue_event_at(host_id, terminal_id, generation, text, due)
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    /// OperationId bound to one still-queued M1-04 task, for precise cancellation.
    pub fn pending_operation_for_request(&self, request_id: u64) -> Option<&OperationId> {
        self.pending
            .iter()
            .find(|pending| pending.event.request_id == request_id)
            .and_then(|pending| pending.operation.as_ref())
    }

    /// Cancels exactly the queued task that issued `request_id`. Other queued
    /// tasks and other workspaces are untouched.
    pub fn cancel_pending_request(&mut self, request_id: u64) -> TaskCancelOutcome {
        let Some(operation) = self
            .pending
            .iter()
            .find(|pending| pending.event.request_id == request_id)
            .and_then(|pending| pending.operation.clone())
        else {
            return TaskCancelOutcome::NotFound;
        };
        self.task_registry.request_cancel(&operation)
    }

    /// Applies an event only to the workspace, generation and terminal that
    /// issued it. The active host or active tab is never consulted.
    pub fn apply_event(&mut self, event: WorkspaceEvent) -> EventOutcome {
        // M1-02: validate the immutable typed target snapshot against the
        // product generation registry; never infer the target from an active
        // tab or the current UI host. Invalid (zero) ids are rejected.
        let Ok(snapshot) =
            TargetSnapshot::from_raw(&event.host_id, event.generation, event.request_id)
        else {
            return EventOutcome::UnknownWorkspace;
        };
        match self.target_registry.validate(&snapshot) {
            TargetOutcome::UnknownWorkspace => return EventOutcome::UnknownWorkspace,
            TargetOutcome::StaleGeneration { received, current } => {
                if let Some(ws) = self.workspaces.get_mut(&event.host_id) {
                    ws.discarded_events += 1;
                }
                return EventOutcome::StaleGeneration {
                    received: received.get(),
                    current: current.get(),
                };
            }
            TargetOutcome::Current => {}
        }
        let Some(ws) = self.workspaces.get_mut(&event.host_id) else {
            return EventOutcome::UnknownWorkspace;
        };
        if event.generation != ws.generation {
            ws.discarded_events += 1;
            let current = ws.generation;
            return EventOutcome::StaleGeneration {
                received: event.generation,
                current,
            };
        }
        let Some(term) = ws.terminals.iter_mut().find(|t| t.id == event.terminal_id) else {
            ws.discarded_events += 1;
            return EventOutcome::UnknownTerminal;
        };
        for part in event.text.split('\n') {
            term.lines.push(TerminalLine::new(LineKind::Output, part));
        }
        term.scroll_to_bottom = true;
        ws.applied_events += 1;
        EventOutcome::Applied
    }

    /// Delivers every queued event whose due time has passed, in queue order.
    pub fn deliver_due(&mut self, now: Instant) -> DeliveryReport {
        let mut due_events = Vec::new();
        let mut remaining = Vec::new();
        for pending in self.pending.drain(..) {
            if pending.due <= now {
                due_events.push(pending);
            } else {
                remaining.push(pending);
            }
        }
        self.pending = remaining;
        let mut report = DeliveryReport::default();
        for pending in due_events {
            let event = pending.event;
            if pending
                .operation
                .as_ref()
                .is_some_and(|id| self.task_registry.state(id) == Some(TaskState::Cancelled))
            {
                report.cancelled += 1;
                continue;
            }
            let outcome = self.apply_event(event);
            let success = matches!(outcome, EventOutcome::Applied);
            if let Some(operation) = pending.operation.as_ref() {
                self.task_registry.finish(operation, success);
            }
            match outcome {
                EventOutcome::Applied => report.applied += 1,
                EventOutcome::StaleGeneration { .. } | EventOutcome::UnknownTerminal => {
                    report.stale += 1
                }
                EventOutcome::UnknownWorkspace => report.unknown += 1,
            }
        }
        report
    }

    /// Executes one of the local, simulated demo shell builtins.
    /// No operating-system process, network packet or real command is invoked.
    pub fn run_demo_command(&mut self, host_id: &str, terminal_id: &str, raw: &str) {
        let mut delayed: Vec<(Duration, String)> = Vec::new();
        let mut want_reconnect = false;

        {
            let Some(ws) = self.workspaces.get_mut(host_id) else {
                return;
            };
            let Some(term) = ws.terminals.iter_mut().find(|t| t.id == terminal_id) else {
                return;
            };
            let input = raw.trim().to_string();
            term.input.clear();

            if input == "clear" {
                term.lines.clear();
                term.scroll_y = 0.0;
                term.scroll_to_bottom = false;
                return;
            }

            let prompt = format!("{}@{}{} $ {}", ws.username, ws.hostname, term.cwd, input);
            term.lines
                .push(TerminalLine::new(LineKind::Command, prompt));

            let mut push = |kind: LineKind, text: String| {
                term.lines.push(TerminalLine::new(kind, text));
            };

            if input.is_empty() {
                push(LineKind::Output, String::new());
                term.scroll_to_bottom = true;
                return;
            }

            let mut parts = input.split_whitespace();
            let name = parts.next().unwrap_or("");
            let args: Vec<&str> = parts.collect();

            match name {
                "help" => {
                    let lines = [
                        "演示 Shell 仅支持以下本地模拟命令（不执行真实程序、不访问网络）：",
                        "  help            显示本帮助",
                        "  pwd             显示当前演示目录",
                        "  ls [-a] [目录]  列出演示文件",
                        "  cd [目录]       切换当前演示目录（无参数回到登录目录）",
                        "  whoami          显示演示登录用户",
                        "  hostname        显示虚构主机名",
                        "  uname [-a]      显示演示内核信息",
                        "  echo <文本>     回显文本",
                        "  date            显示固定的演示时间",
                        "  ping <目标>     排队输出 3 条延迟模拟回显事件（不发送网络包）",
                        "  reconnect       模拟重连：提升工作区连接代际，旧延迟事件将被丢弃",
                        "  clear           清空当前演示页面输出",
                        "  exit            仅提示，不关闭主机或页签",
                    ];
                    for line in lines {
                        push(LineKind::Output, line.to_string());
                    }
                }
                "pwd" => push(LineKind::Output, term.cwd.clone()),
                "ls" => {
                    let mut show_hidden = false;
                    let mut target: Option<String> = None;
                    for arg in &args {
                        if *arg == "-a" || *arg == "-la" || *arg == "-al" || *arg == "--all" {
                            show_hidden = true;
                        } else if arg.starts_with('-') {
                            push(LineKind::Error, format!("ls: 演示 Shell 不支持选项 {arg}"));
                            target = None;
                            break;
                        } else if target.is_none() {
                            target = Some((*arg).to_string());
                        }
                    }
                    if !(args.iter().any(|a| a.starts_with('-') && !matches!(*a, "-a" | "-la" | "-al" | "--all"))) {
                        let path = target
                            .as_deref()
                            .map(|t| demo::normalize_path(&term.cwd, t))
                            .unwrap_or_else(|| term.cwd.clone());
                        match demo::list_dir(host_id, &path) {
                            Some(entries) => {
                                let items: Vec<String> = entries
                                    .iter()
                                    .filter(|e| show_hidden || !e.is_hidden())
                                    .map(|e| if e.is_dir { format!("{}/", e.name) } else { e.name.to_string() })
                                    .collect();
                                if items.is_empty() {
                                    push(LineKind::Output, "（空目录）".to_string());
                                } else {
                                    for chunk in items.chunks(4) {
                                        push(LineKind::Output, chunk.join("   "));
                                    }
                                }
                            }
                            None => push(
                                LineKind::Error,
                                format!("ls: 无法访问 '{path}'：不是演示目录或不存在"),
                            ),
                        }
                    }
                }
                "cd" => {
                    let target_arg = args.first().copied();
                    let path = match target_arg {
                        None => ws.home_dir.clone(),
                        Some(t) => demo::normalize_path(&term.cwd, t),
                    };
                    if demo::is_dir(host_id, &path) {
                        term.cwd = path;
                    } else {
                        push(LineKind::Error, format!("cd: 无法进入 '{path}'：不是演示目录或不存在"));
                    }
                }
                "whoami" => push(LineKind::Output, ws.username.clone()),
                "hostname" => push(LineKind::Output, ws.hostname.clone()),
                "uname" => {
                    let info = demo::host_info(host_id);
                    let kernel = info.map(|i| i.kernel).unwrap_or("demo-kernel");
                    let arch = info.map(|i| i.arch).unwrap_or("x86_64");
                    if args.is_empty() {
                        push(LineKind::Output, "Linux".to_string());
                    } else {
                        push(
                            LineKind::Output,
                            format!("Linux {} {kernel} {arch} #1 SMP PREEMPT_DYNAMIC (演示内核信息)", ws.hostname),
                        );
                    }
                }
                "echo" => {
                    let rest = input
                        .strip_prefix("echo")
                        .map(|s| s.strip_prefix(' ').unwrap_or(s))
                        .unwrap_or("");
                    push(LineKind::Output, rest.to_string());
                }
                "date" => push(
                    LineKind::Output,
                    "演示终端不读取系统时钟。样例时间：2026-12-17 10:24:05 +0800（虚构）".to_string(),
                ),
                "ping" => {
                    if let Some(target) = args.first().copied() {
                        push(LineKind::Output, format!("PING {target}（演示模拟，不发送网络包）"));
                        let address = demo::host_info(host_id).map(|i| i.address).unwrap_or("10.0.0.1");
                        for seq in 1..=3u32 {
                            let line = format!(
                                "[模拟] 64 bytes from {target} ({address}): icmp_seq={seq} ttl=64 time=0.{seq}2 ms"
                            );
                            delayed.push((Duration::from_millis(350 + u64::from(seq) * 400), line));
                        }
                    } else {
                        push(LineKind::Output, "用法: ping <演示目标>".to_string());
                    }
                }
                "reconnect" => {
                    push(
                        LineKind::System,
                        "即将模拟重连：提升连接代际；排队中的旧代际延迟结果会被丢弃，不重放输入。".to_string(),
                    );
                    want_reconnect = true;
                }
                "exit" | "logout" => push(
                    LineKind::Output,
                    "演示终端不会退出主机；请用页签菜单、关闭按钮或平台快捷键关闭当前页。".to_string(),
                ),
                _ => push(
                    LineKind::Error,
                    format!("演示 Shell 未实现命令 '{name}'：本批次不执行任何真实命令。输入 help 查看可用的本地模拟命令。"),
                ),
            }
            term.scroll_to_bottom = true;
        }

        for (delay, text) in delayed {
            self.enqueue_delayed_output(host_id, terminal_id, text, delay);
        }
        if want_reconnect {
            self.simulate_reconnect(host_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seed(id: &str, home: &str, user: &str) -> WorkspaceSeed {
        WorkspaceSeed {
            host_id: id.to_string(),
            home_dir: home.to_string(),
            username: user.to_string(),
            hostname: format!("{id}-host"),
            banner: vec![TerminalLine::new(
                LineKind::Banner,
                format!("banner for {id}"),
            )],
        }
    }

    fn runtime_ab() -> Runtime {
        let mut rt = Runtime::new();
        rt.open_workspace(seed("A", "/srv/a", "alice"));
        rt.open_workspace(seed("B", "/srv/b", "bob"));
        rt
    }

    #[test]
    fn copy_three_terminals_then_close_first_leaves_three_independent_tabs_and_b_unchanged() {
        let mut rt = runtime_ab();
        let a_original = rt.workspace("A").unwrap().terminals[0].id.clone();
        rt.workspace_mut("A")
            .unwrap()
            .active_terminal_mut()
            .unwrap()
            .input = "draft in first".into();
        rt.workspace_mut("A")
            .unwrap()
            .active_terminal_mut()
            .unwrap()
            .cwd = "/srv/a/sub".into();
        rt.workspace_mut("A")
            .unwrap()
            .terminal_mut(&a_original)
            .unwrap()
            .scroll_y = 123.0;
        rt.workspace_mut("A").unwrap().file_dir = "/srv/a/files".into();
        rt.workspace_mut("A").unwrap().selected_file = Some("README".into());
        rt.workspace_mut("A").unwrap().file_scroll_y = 42.0;

        let b_before = rt.workspace("B").unwrap().clone();

        let t2 = rt.copy_terminal("A").unwrap();
        let t3 = rt.copy_terminal("A").unwrap();
        let t4 = rt.copy_terminal("A").unwrap();
        assert_eq!(rt.workspace("A").unwrap().terminals.len(), 4);
        assert_eq!(
            rt.workspace("A").unwrap().active_terminal.as_deref(),
            Some(t4.as_str())
        );

        // Copies are fresh: no input, output, cwd or scroll position copied.
        let copied = rt.workspace("A").unwrap().terminal(&t4).unwrap();
        assert!(copied.input.is_empty());
        assert_eq!(copied.cwd, "/srv/a");
        assert_eq!(copied.scroll_y, 0.0);
        assert!(!copied
            .lines
            .iter()
            .any(|l| l.text.contains("draft in first")));
        assert_eq!(
            rt.workspace("A")
                .unwrap()
                .terminals
                .iter()
                .map(|t| t.title.as_str())
                .collect::<Vec<_>>(),
            vec!["终端 1", "终端 2", "终端 3", "终端 4"]
        );

        // Close the first (original) page: only it is removed.
        assert!(rt.close_terminal("A", &a_original));
        let a = rt.workspace("A").unwrap();
        assert_eq!(a.terminals.len(), 3);
        let ids: Vec<&str> = a.terminals.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, vec![t2.as_str(), t3.as_str(), t4.as_str()]);
        assert!(!ids.contains(&a_original.as_str()));
        assert_eq!(a.active_terminal.as_deref(), Some(t4.as_str()));
        assert_eq!(a.file_dir, "/srv/a/files");
        assert_eq!(a.selected_file.as_deref(), Some("README"));
        assert_eq!(a.file_scroll_y, 42.0);
        assert_eq!(a.terminals[0].id, t2);
        assert!(a.terminals.iter().all(|t| t.id != a_original));

        // B is completely unchanged.
        assert_eq!(rt.workspace("B").unwrap(), &b_before);
    }

    #[test]
    fn closing_active_tab_selects_a_neighbor_and_last_tab_keeps_workspace() {
        let mut rt = runtime_ab();
        let first = rt.workspace("A").unwrap().terminals[0].id.clone();
        let second = rt.copy_terminal("A").unwrap();
        let third = rt.copy_terminal("A").unwrap();
        rt.set_active_terminal("A", &second);
        assert!(rt.close_terminal("A", &second));
        assert_eq!(
            rt.workspace("A").unwrap().active_terminal.as_deref(),
            Some(third.as_str())
        );
        assert!(rt.close_terminal("A", &third));
        assert_eq!(
            rt.workspace("A").unwrap().active_terminal.as_deref(),
            Some(first.as_str())
        );
        assert!(rt.close_terminal("A", &first));
        let ws = rt.workspace("A").unwrap();
        assert!(ws.terminals.is_empty());
        assert_eq!(ws.active_terminal, None);
        // Workspace and host still exist; a new terminal can be created.
        assert!(rt.workspace("B").unwrap().terminals.len() == 1);
        assert!(rt.copy_terminal("A").is_some());
        assert_eq!(rt.workspace("A").unwrap().terminals.len(), 1);
    }

    #[test]
    fn closing_and_renaming_only_affect_the_targeted_terminal() {
        let mut rt = runtime_ab();
        let a2 = rt.copy_terminal("A").unwrap();
        rt.rename_terminal("A", &a2, "  日志  ").unwrap();
        assert_eq!(
            rt.workspace("A").unwrap().terminal(&a2).unwrap().title,
            "日志"
        );
        assert_eq!(rt.workspace("A").unwrap().terminals[0].title, "终端 1");
        assert!(rt.rename_terminal("A", &a2, "   ").is_err());
        assert!(rt.rename_terminal("A", "missing", "x").is_err());
        // Unknown ids never affect another workspace.
        assert!(!rt.close_terminal("B", &a2));
        assert!(rt.workspace("B").unwrap().terminals[0].id != a2);
    }

    #[test]
    fn valid_and_old_generation_events_route_to_a_while_b_is_active() {
        let mut rt = runtime_ab();
        let a_term = rt.workspace("A").unwrap().terminals[0].id.clone();
        let b_term = rt.workspace("B").unwrap().terminals[0].id.clone();
        let old_generation = rt.generation("A").unwrap();
        let now = Instant::now();
        let old_event = rt
            .enqueue_event_at("A", &a_term, old_generation, "OLD GENERATION RESULT", now)
            .unwrap();
        // Simulate reconnect: generation moves to 2. The old event is already queued.
        assert_eq!(rt.simulate_reconnect("A"), Some(2));
        let new_generation = rt.generation("A").unwrap();
        let valid_event = rt
            .enqueue_event_at("A", &a_term, new_generation, "VALID RESULT FOR A", now)
            .unwrap();
        // The user is now looking at B. Routing must not consult active host.
        let b_before = rt.workspace("B").unwrap().clone();

        let report = rt.deliver_due(now + Duration::from_secs(1));
        assert_eq!(report.applied, 1);
        assert_eq!(report.stale, 1);
        assert_eq!(report.unknown, 0);
        assert_eq!(old_event.request_id + 1, valid_event.request_id);

        let a = rt.workspace("A").unwrap();
        let a_lines: Vec<&str> = a
            .terminal(&a_term)
            .unwrap()
            .lines
            .iter()
            .map(|l| l.text.as_str())
            .collect();
        assert!(a_lines.contains(&"VALID RESULT FOR A"));
        assert!(!a_lines.contains(&"OLD GENERATION RESULT"));
        assert_eq!(a.applied_events, 1);
        assert_eq!(a.discarded_events, 1);
        // B never received either result.
        let b = rt.workspace("B").unwrap();
        assert_eq!(b, &b_before);
        assert!(!b
            .terminal(&b_term)
            .unwrap()
            .lines
            .iter()
            .any(|l| l.text.contains("RESULT")));
        assert_eq!(b.discarded_events, 0);
        assert_eq!(b.applied_events, 0);
    }

    #[test]
    fn events_target_the_issuing_terminal_not_whichever_tab_is_active() {
        let mut rt = runtime_ab();
        let a1 = rt.workspace("A").unwrap().terminals[0].id.clone();
        let a2 = rt.copy_terminal("A").unwrap();
        assert_eq!(
            rt.workspace("A").unwrap().active_terminal.as_deref(),
            Some(a2.as_str())
        );
        let generation = rt.generation("A").unwrap();
        let now = Instant::now();
        rt.enqueue_event_at("A", &a1, generation, "for tab 1", now);
        let report = rt.deliver_due(now);
        assert_eq!(report.applied, 1);
        let ws = rt.workspace("A").unwrap();
        assert!(ws
            .terminal(&a1)
            .unwrap()
            .lines
            .iter()
            .any(|l| l.text == "for tab 1"));
        assert!(!ws
            .terminal(&a2)
            .unwrap()
            .lines
            .iter()
            .any(|l| l.text == "for tab 1"));
    }

    #[test]
    fn events_to_a_closed_terminal_or_unknown_workspace_are_discarded() {
        let mut rt = runtime_ab();
        let a_term = rt.workspace("A").unwrap().terminals[0].id.clone();
        let gen_a = rt.generation("A").unwrap();
        let now = Instant::now();
        rt.enqueue_event_at("A", &a_term, gen_a, "too late", now);
        assert!(rt.close_terminal("A", &a_term));
        let report = rt.deliver_due(now);
        assert_eq!(report.applied, 0);
        assert_eq!(report.stale, 1);
        assert_eq!(report.unknown, 0);
        let a = rt.workspace("A").unwrap();
        assert_eq!(a.discarded_events, 1);
        assert!(a.terminals.is_empty());
        let ghost = WorkspaceEvent {
            host_id: "ghost".into(),
            generation: 1,
            request_id: 999,
            terminal_id: "term".into(),
            text: "nowhere".into(),
        };
        assert_eq!(rt.apply_event(ghost), EventOutcome::UnknownWorkspace);
    }

    #[test]
    fn events_are_delivered_only_when_due() {
        let mut rt = runtime_ab();
        let term = rt.workspace("A").unwrap().terminals[0].id.clone();
        let gen_a = rt.generation("A").unwrap();
        let now = Instant::now();
        rt.enqueue_event_at("A", &term, gen_a, "later", now + Duration::from_millis(500));
        let early = rt.deliver_due(now + Duration::from_millis(100));
        assert_eq!(early.total(), 0);
        assert_eq!(rt.pending_count(), 1);
        let later = rt.deliver_due(now + Duration::from_millis(600));
        assert_eq!(later.applied, 1);
        assert_eq!(rt.pending_count(), 0);
    }

    #[test]
    fn ping_uses_delayed_events_and_the_demo_shell_never_touches_real_state() {
        let mut rt = Runtime::new();
        assert!(rt.ensure_demo_workspace(demo::DEMO_HOST_A_ID));
        assert!(rt.ensure_demo_workspace(demo::DEMO_HOST_B_ID));
        let a1 = rt.workspace(demo::DEMO_HOST_A_ID).unwrap().terminals[0]
            .id
            .clone();
        rt.run_demo_command(demo::DEMO_HOST_A_ID, &a1, "pwd");
        let a = rt.workspace(demo::DEMO_HOST_A_ID).unwrap();
        assert!(a
            .terminal(&a1)
            .unwrap()
            .lines
            .iter()
            .any(|l| l.text == "/srv/orders"));
        rt.run_demo_command(demo::DEMO_HOST_A_ID, &a1, "cd config");
        assert_eq!(
            rt.workspace(demo::DEMO_HOST_A_ID)
                .unwrap()
                .terminal(&a1)
                .unwrap()
                .cwd,
            "/srv/orders/config"
        );
        rt.run_demo_command(demo::DEMO_HOST_A_ID, &a1, "ls -a");
        let term_text: String = rt
            .workspace(demo::DEMO_HOST_A_ID)
            .unwrap()
            .terminal(&a1)
            .unwrap()
            .lines
            .iter()
            .map(|l| l.text.clone())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(term_text.contains(".editorconfig"));
        assert!(term_text.contains("workers.toml"));

        rt.workspace_mut(demo::DEMO_HOST_A_ID)
            .unwrap()
            .terminal_mut(&a1)
            .unwrap()
            .input = "ping orders.demo".into();
        rt.run_demo_command(demo::DEMO_HOST_A_ID, &a1, "ping orders.demo");
        assert_eq!(rt.pending_count(), 3);
        // Input is always cleared after submission.
        assert!(rt
            .workspace(demo::DEMO_HOST_A_ID)
            .unwrap()
            .terminal(&a1)
            .unwrap()
            .input
            .is_empty());
        let report = rt.deliver_due(Instant::now() + Duration::from_secs(5));
        assert_eq!(report.applied, 3);
        let a = rt.workspace(demo::DEMO_HOST_A_ID).unwrap();
        assert_eq!(
            a.terminal(&a1)
                .unwrap()
                .lines
                .iter()
                .filter(|l| l.text.starts_with("[模拟]"))
                .count(),
            3
        );
        // Host B was never touched by A's commands.
        let b = rt.workspace(demo::DEMO_HOST_B_ID).unwrap();
        assert_eq!(b.applied_events, 0);
        assert_eq!(b.terminals[0].cwd, "/srv/billing");
    }

    #[test]
    fn demo_shell_help_and_unknown_commands_are_explicitly_simulated() {
        let mut rt = Runtime::new();
        rt.ensure_demo_workspace(demo::DEMO_HOST_B_ID);
        let term = rt.workspace(demo::DEMO_HOST_B_ID).unwrap().terminals[0]
            .id
            .clone();
        rt.run_demo_command(demo::DEMO_HOST_B_ID, &term, "help");
        rt.run_demo_command(demo::DEMO_HOST_B_ID, &term, "rm -rf /");
        let lines = &rt
            .workspace(demo::DEMO_HOST_B_ID)
            .unwrap()
            .terminal(&term)
            .unwrap()
            .lines;
        let text: String = lines
            .iter()
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("本地模拟命令"));
        assert!(text.contains("本批次不执行任何真实命令"));
        assert!(lines.iter().any(|l| l.kind == LineKind::Error));
        // 'clear' empties the page without touching the workspace.
        rt.run_demo_command(demo::DEMO_HOST_B_ID, &term, "clear");
        assert!(rt
            .workspace(demo::DEMO_HOST_B_ID)
            .unwrap()
            .terminal(&term)
            .unwrap()
            .lines
            .is_empty());
        assert!(rt.workspace(demo::DEMO_HOST_B_ID).is_some());
    }

    #[test]
    fn reconnect_discards_pending_results_after_generation_bump() {
        let mut rt = Runtime::new();
        rt.ensure_demo_workspace(demo::DEMO_HOST_A_ID);
        let term = rt.workspace(demo::DEMO_HOST_A_ID).unwrap().terminals[0]
            .id
            .clone();
        rt.run_demo_command(demo::DEMO_HOST_A_ID, &term, "ping demo");
        assert_eq!(rt.pending_count(), 3);
        let before = rt.generation(demo::DEMO_HOST_A_ID).unwrap();
        assert_eq!(
            rt.simulate_reconnect(demo::DEMO_HOST_A_ID),
            Some(before + 1)
        );
        let report = rt.deliver_due(Instant::now() + Duration::from_secs(10));
        assert_eq!(report.applied, 0);
        assert_eq!(report.stale, 3);
        let a = rt.workspace(demo::DEMO_HOST_A_ID).unwrap();
        assert_eq!(a.discarded_events, 3);
        assert_eq!(a.applied_events, 0);
        assert_eq!(
            a.terminal(&term)
                .unwrap()
                .lines
                .iter()
                .filter(|l| l.text.starts_with("[模拟]"))
                .count(),
            0
        );
    }
}

fn runtime_workspace_id(host_id: &str) -> WorkspaceId {
    WorkspaceId::new(host_id).expect("runtime workspace id must be a valid M1 workspace id")
}
