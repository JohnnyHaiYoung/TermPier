//! B05 real Linux monitoring UI: overview, processes with controlled signal
//! confirmation, Docker containers/logs and systemd services/logs. All data is
//! projected from worker exec-channel events; this module performs no IO.

use super::widgets::chip;
use super::*;
use crate::m1::errors::{
    sanitize_text, ConfirmBinding, ConfirmToken, OperationState, SubmissionDecision,
};
use crate::m1::ids::{ConnectionGeneration, OperationId};
use crate::m1::task_ownership::{BackgroundOperationKind, OperationCancelOutcome, OperationKey};
use crate::monitor::{
    self, DockerAvailability, DockerStat, MonitorContainersData, MonitorFastData, MonitorLogSource,
    MonitorProcessesData, MonitorSystemData, MonitorUpdateState, ProcessIdentity,
    ProcessSignalAction, ProcessSignalOutcome, ServiceAvailability,
};
use crate::ssh::{SshCommand, SshEvent, SshStatus};
use crate::theme::{font_bold, font_mono, font_ui, Palette};
use egui::{Align2, Color32, RichText, Stroke, Ui};

#[derive(Clone)]
pub(super) struct MonitorSection<T> {
    pub generation: u64,
    pub data: Option<T>,
    pub captured_at_ms: Option<i64>,
    pub last_success_ms: Option<i64>,
    pub ok: bool,
    pub error: Option<String>,
    pub retry_after_ms: Option<u64>,
    pub degradations: Vec<String>,
}

impl<T> Default for MonitorSection<T> {
    fn default() -> Self {
        Self {
            generation: 0,
            data: None,
            captured_at_ms: None,
            last_success_ms: None,
            ok: false,
            error: None,
            retry_after_ms: None,
            degradations: Vec::new(),
        }
    }
}

impl<T> MonitorSection<T> {
    fn apply(&mut self, generation: u64, state: MonitorUpdateState, data: Option<T>) {
        self.generation = generation;
        self.captured_at_ms = Some(state.captured_at_ms);
        if state.ok {
            if let Some(data) = data {
                self.data = Some(data);
                self.last_success_ms = Some(state.captured_at_ms);
            }
            self.ok = self.data.is_some();
        } else {
            self.ok = false;
        }
        self.error = state.error;
        self.retry_after_ms = state.retry_after_ms;
        self.degradations = state.degradations;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct MonitorUiConfig {
    pub visible: bool,
    pub processes_expanded: bool,
    pub containers_expanded: bool,
}

#[derive(Clone)]
pub(super) struct MonitorLogUi {
    pub log_id: u64,
    pub source: MonitorLogSource,
    pub text: String,
    pub lines: usize,
    pub finished: bool,
    pub stopped: bool,
    pub truncated: bool,
    pub error: Option<String>,
}

#[derive(Clone)]
pub(super) struct ProcessSignalDialogUi {
    pub host_id: String,
    pub host_label: String,
    pub generation: u64,
    pub identity: ProcessIdentity,
    pub process_name: String,
    pub args: String,
    pub action: ProcessSignalAction,
    pub error: Option<String>,
    /// One-shot confirmation token for this exact process identity/generation.
    pub confirmation: Option<ConfirmToken>,
}

#[derive(Clone)]
pub(super) struct AwaitingSignalUi {
    pub request_id: u64,
    pub identity: ProcessIdentity,
    pub process_name: String,
    /// SubmissionGate operation settled by MonitorSignalResult.
    pub operation_id: Option<OperationId>,
}

#[derive(Clone)]
pub(super) struct PendingTermUi {
    pub identity: ProcessIdentity,
    pub process_name: String,
    pub deadline_ms: i64,
}

#[derive(Clone, Default)]
pub(super) struct HostMonitorUi {
    pub generation: u64,
    pub fast: MonitorSection<MonitorFastData>,
    pub processes: MonitorSection<MonitorProcessesData>,
    pub system: MonitorSection<MonitorSystemData>,
    pub containers: MonitorSection<MonitorContainersData>,
    pub docker_stats: Vec<DockerStat>,
    pub docker_stats_at_ms: Option<i64>,
    pub docker_stats_error: Option<String>,
    pub docker_stats_pending: bool,
    pub selected_process: Option<(u32, u64)>,
    pub awaiting_signal: Option<AwaitingSignalUi>,
    pub pending_term: Option<PendingTermUi>,
    pub process_message: Option<String>,
    pub log: Option<MonitorLogUi>,
}

#[derive(Clone, Default)]
struct MonitorRenderActions {
    refresh: bool,
    docker_stats: bool,
    open_signal: Option<(ProcessIdentity, String, String)>,
    open_kill: bool,
    stop_log: bool,
    start_docker_log: Option<String>,
    start_service_log: Option<String>,
}

fn now_unix_ms_i64() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn clock_utc(ms: i64) -> String {
    let total = (ms / 1000).max(0);
    let day = total % 86400;
    format!(
        "{:02}:{:02}:{:02} UTC",
        day / 3600,
        (day % 3600) / 60,
        day % 60
    )
}

fn bytes_rate(value: Option<f64>) -> String {
    match value {
        None => "等待相邻采样".to_string(),
        Some(v) if v < 1024.0 => format!("{v:.0} B/s"),
        Some(v) if v < 1024.0 * 1024.0 => format!("{:.1} KiB/s", v / 1024.0),
        Some(v) => format!("{:.2} MiB/s", v / (1024.0 * 1024.0)),
    }
}

fn kb_size(kb: u64) -> String {
    if kb >= 1024 * 1024 {
        format!("{:.2} GiB", kb as f64 / (1024.0 * 1024.0))
    } else if kb >= 1024 {
        format!("{:.1} MiB", kb as f64 / 1024.0)
    } else {
        format!("{kb} KiB")
    }
}

impl TermPierApp {
    fn host_monitor_mut(&mut self, host_id: &str, generation: u64) -> &mut HostMonitorUi {
        let entry = self
            .real_ssh
            .monitor_hosts
            .entry(host_id.to_string())
            .or_default();
        if entry.generation != generation {
            *entry = HostMonitorUi {
                generation,
                ..HostMonitorUi::default()
            };
        }
        entry
    }

    fn send_monitor_config(&mut self, host_id: &str, config: MonitorUiConfig) {
        let Some(ws) = self.real_ssh.workspaces.get(host_id) else {
            return;
        };
        let generation = ws.generation;
        let sent = self.real_ssh.worker.as_ref().is_some_and(|worker| {
            worker.send(SshCommand::MonitorConfigure {
                host_id: host_id.to_string(),
                generation,
                visible: config.visible,
                processes_expanded: config.processes_expanded,
                containers_expanded: config.containers_expanded,
            })
        });
        if !sent {
            return;
        }
        if let Some(key) = OperationKey::generation(host_id, generation) {
            let ledger = self.runtime.operation_ledger_mut();
            if config.visible {
                if ledger
                    .active_request_id(&key, BackgroundOperationKind::MonitorSubscription)
                    .is_none()
                {
                    ledger.begin(key, BackgroundOperationKind::MonitorSubscription, None);
                }
            } else {
                ledger.finish_request(&key, BackgroundOperationKind::MonitorSubscription, true);
            }
        }
    }

    pub(super) fn real_monitor_sync_visibility(
        &mut self,
        host_id: Option<&str>,
        panel_visible: bool,
        system_tab: SystemTab,
    ) {
        let target_config = MonitorUiConfig {
            visible: panel_visible,
            processes_expanded: panel_visible && system_tab == SystemTab::Processes,
            containers_expanded: panel_visible && system_tab == SystemTab::Docker,
        };
        let mut actions: Vec<(String, MonitorUiConfig)> = Vec::new();
        if let Some(host) = host_id {
            let connected = self
                .real_ssh
                .workspaces
                .get(host)
                .is_some_and(|ws| matches!(ws.status, SshStatus::Connected));
            if connected && self.real_ssh.monitor_configs.get(host).copied() != Some(target_config)
            {
                actions.push((host.to_string(), target_config));
            }
        }
        let others: Vec<(String, MonitorUiConfig)> = self
            .real_ssh
            .monitor_configs
            .iter()
            .filter(|(h, cfg)| cfg.visible && Some(h.as_str()) != host_id)
            .map(|(h, _)| {
                (
                    h.clone(),
                    MonitorUiConfig {
                        visible: false,
                        processes_expanded: false,
                        containers_expanded: false,
                    },
                )
            })
            .collect();
        actions.extend(others);
        for (host, cfg) in actions {
            self.send_monitor_config(&host, cfg);
            self.real_ssh.monitor_configs.insert(host, cfg);
        }
    }

    pub(super) fn real_monitor_on_unavailable(&mut self, host_id: &str, reason: &str) {
        self.real_ssh.monitor_configs.remove(host_id);
        if let Some(ui) = self.real_ssh.monitor_hosts.get_mut(host_id) {
            let error = Some(format!("连接已断开：{reason}"));
            for (ok, err) in [
                (&mut ui.fast.ok as &mut bool, &mut ui.fast.error),
                (&mut ui.processes.ok, &mut ui.processes.error),
                (&mut ui.system.ok, &mut ui.system.error),
                (&mut ui.containers.ok, &mut ui.containers.error),
            ] {
                *ok = false;
                *err = error.clone();
            }
            ui.awaiting_signal = None;
            ui.pending_term = None;
            ui.docker_stats_pending = false;
            if let Some(log) = ui.log.as_mut() {
                log.finished = true;
                log.error = Some(format!("连接已断开：{reason}"));
            }
        }
        if self
            .real_ssh
            .monitor_signal_dialog
            .as_ref()
            .is_some_and(|d| d.host_id == host_id)
        {
            self.cancel_monitor_signal_confirmation();
            self.real_ssh.monitor_signal_dialog = None;
        }
    }

    pub(super) fn real_monitor_on_event(&mut self, event: SshEvent) {
        match event {
            SshEvent::MonitorFast {
                host_id,
                generation,
                request_id,
                state,
                data,
            } => {
                if !self.real_workspace_generation_matches(&host_id, generation) {
                    return;
                }
                if let Some(request_id) = request_id {
                    if let Some(key) = OperationKey::request(&host_id, generation, request_id) {
                        self.runtime.operation_ledger_mut().finish_request(
                            &key,
                            BackgroundOperationKind::MonitorRefresh,
                            state.ok,
                        );
                    }
                }
                let ui = self.host_monitor_mut(&host_id, generation);
                ui.fast.apply(generation, state, data);
            }
            SshEvent::MonitorProcesses {
                host_id,
                generation,
                request_id,
                state,
                data,
            } => {
                if !self.real_workspace_generation_matches(&host_id, generation) {
                    return;
                }
                if let Some(request_id) = request_id {
                    if let Some(key) = OperationKey::request(&host_id, generation, request_id) {
                        self.runtime.operation_ledger_mut().finish_request(
                            &key,
                            BackgroundOperationKind::MonitorRefresh,
                            state.ok,
                        );
                    }
                }
                let ui = self.host_monitor_mut(&host_id, generation);
                ui.processes.apply(generation, state, data);
                if ui.processes.ok {
                    if let Some(procs) = ui.processes.data.as_ref() {
                        let exists = |identity: &ProcessIdentity| {
                            procs.processes.iter().any(|p| {
                                p.pid == identity.pid && p.start_ticks == identity.start_ticks
                            })
                        };
                        if let Some(pending) = ui.pending_term.clone() {
                            if !exists(&pending.identity) {
                                ui.pending_term = None;
                                ui.process_message = Some(format!(
                                    "进程 {} 已退出（复查进程列表）",
                                    pending.process_name
                                ));
                            }
                        }
                        if let Some(sel) = ui.selected_process {
                            if !procs
                                .processes
                                .iter()
                                .any(|p| (p.pid, p.start_ticks) == sel)
                            {
                                ui.selected_process = None;
                            }
                        }
                    }
                }
            }
            SshEvent::MonitorSystem {
                host_id,
                generation,
                request_id,
                state,
                data,
            } => {
                if !self.real_workspace_generation_matches(&host_id, generation) {
                    return;
                }
                if let Some(request_id) = request_id {
                    if let Some(key) = OperationKey::request(&host_id, generation, request_id) {
                        self.runtime.operation_ledger_mut().finish_request(
                            &key,
                            BackgroundOperationKind::MonitorRefresh,
                            state.ok,
                        );
                    }
                }
                let ui = self.host_monitor_mut(&host_id, generation);
                ui.system.apply(generation, state, data);
            }
            SshEvent::MonitorContainers {
                host_id,
                generation,
                request_id,
                state,
                data,
            } => {
                if !self.real_workspace_generation_matches(&host_id, generation) {
                    return;
                }
                if let Some(request_id) = request_id {
                    if let Some(key) = OperationKey::request(&host_id, generation, request_id) {
                        self.runtime.operation_ledger_mut().finish_request(
                            &key,
                            BackgroundOperationKind::MonitorRefresh,
                            state.ok,
                        );
                    }
                }
                let ui = self.host_monitor_mut(&host_id, generation);
                ui.containers.apply(generation, state, data);
            }
            SshEvent::MonitorRefreshFinished {
                host_id,
                generation,
                request_id,
                ok,
                error,
            } => {
                if !self.real_workspace_generation_matches(&host_id, generation) {
                    return;
                }
                let settled = OperationKey::request(&host_id, generation, request_id)
                    .and_then(|key| {
                        self.runtime.operation_ledger_mut().finish_request(
                            &key,
                            BackgroundOperationKind::MonitorRefresh,
                            ok,
                        )
                    })
                    .is_some();
                if settled {
                    if let Some(error) = error {
                        self.set_notice(NoticeKind::Warn, format!("监控刷新未执行：{error}"));
                    }
                }
            }
            SshEvent::MonitorDockerStats {
                host_id,
                generation,
                request_id,
                captured_at_ms,
                ok,
                error,
                data,
            } => {
                if !self.real_workspace_generation_matches(&host_id, generation) {
                    return;
                }
                if let Some(key) = OperationKey::request(&host_id, generation, request_id) {
                    self.runtime.operation_ledger_mut().finish_request(
                        &key,
                        BackgroundOperationKind::MonitorDockerStats,
                        ok,
                    );
                }
                let ui = self.host_monitor_mut(&host_id, generation);
                ui.docker_stats_pending = false;
                ui.docker_stats_at_ms = Some(captured_at_ms);
                if ok {
                    ui.docker_stats = data;
                    ui.docker_stats_error = None;
                } else {
                    ui.docker_stats_error = error;
                }
            }
            SshEvent::MonitorSignalResult {
                host_id,
                generation,
                request_id,
                action,
                outcome,
                message,
                ..
            } => {
                if !self.real_workspace_generation_matches(&host_id, generation) {
                    return;
                }
                if let Some(key) = OperationKey::request(&host_id, generation, request_id) {
                    self.runtime.operation_ledger_mut().finish_request(
                        &key,
                        BackgroundOperationKind::MonitorSignal,
                        outcome == ProcessSignalOutcome::Accepted,
                    );
                }
                let Some(ui) = self.real_ssh.monitor_hosts.get_mut(&host_id) else {
                    return;
                };
                let Some(awaiting) = ui.awaiting_signal.take() else {
                    return;
                };
                if awaiting.request_id != request_id {
                    ui.awaiting_signal = Some(awaiting);
                    return;
                }
                if let Some(operation_id) = awaiting.operation_id.clone() {
                    if outcome == ProcessSignalOutcome::Accepted {
                        let _ = self.submission_gate.settle_success(&operation_id);
                    } else {
                        let _ = self
                            .submission_gate
                            .settle_failure(&operation_id, ErrorCategory::TargetConflict);
                    }
                }
                ui.process_message = Some(message.clone());
                match (&action, &outcome) {
                    (ProcessSignalAction::Term, ProcessSignalOutcome::Accepted) => {
                        ui.pending_term = Some(PendingTermUi {
                            identity: awaiting.identity.clone(),
                            process_name: awaiting.process_name.clone(),
                            deadline_ms: now_unix_ms_i64() + 3000,
                        });
                        self.set_notice(
                            NoticeKind::Info,
                            format!(
                                "已发送 TERM 给进程 {}；等待复查，超时后需另行确认 KILL",
                                awaiting.process_name
                            ),
                        );
                    }
                    (ProcessSignalAction::Kill, ProcessSignalOutcome::Accepted) => {
                        ui.pending_term = None;
                        self.set_notice(
                            NoticeKind::Warn,
                            format!(
                                "已发送 KILL 给进程 {}；需等待进程列表复查",
                                awaiting.process_name
                            ),
                        );
                    }
                    _ => {
                        ui.pending_term = None;
                        self.set_notice(NoticeKind::Warn, message.clone());
                    }
                }
            }
            SshEvent::MonitorLogData {
                host_id,
                generation,
                log_id,
                stderr,
                text,
            } => {
                if !self.real_workspace_generation_matches(&host_id, generation) {
                    return;
                }
                if let Some(ui) = self.real_ssh.monitor_hosts.get_mut(&host_id) {
                    if let Some(log) = ui.log.as_mut() {
                        if log.log_id == log_id {
                            if stderr {
                                log.text.push_str("[stderr] ");
                            }
                            let safe_text = sanitize_text(&text);
                            log.text.push_str(&safe_text);
                            log.lines += text.matches('\n').count();
                        }
                    }
                }
            }
            SshEvent::MonitorLogFinished {
                host_id,
                generation,
                log_id,
                stopped,
                truncated,
                error,
            } => {
                if !self.real_workspace_generation_matches(&host_id, generation) {
                    return;
                }
                if let Some(key) = OperationKey::request(&host_id, generation, log_id) {
                    let ledger = self.runtime.operation_ledger_mut();
                    if stopped {
                        ledger.cancel_request(&key, BackgroundOperationKind::MonitorLog);
                    } else {
                        ledger.finish_request(
                            &key,
                            BackgroundOperationKind::MonitorLog,
                            error.is_none(),
                        );
                    }
                }
                if let Some(ui) = self.real_ssh.monitor_hosts.get_mut(&host_id) {
                    if let Some(log) = ui.log.as_mut() {
                        if log.log_id == log_id {
                            log.finished = true;
                            log.stopped = stopped;
                            log.truncated = truncated;
                            log.error = error.clone();
                        }
                    }
                }
                if let Some(err) = error {
                    self.set_notice(NoticeKind::Warn, format!("日志流：{err}"));
                }
            }
            _ => {}
        }
    }

    fn real_monitor_refresh(&mut self, host_id: &str) {
        let Some(generation) = self
            .real_ssh
            .workspaces
            .get(host_id)
            .map(|ws| ws.generation)
        else {
            return;
        };
        let request_id = self.next_ssh_request_id();
        let sent = self.real_ssh.worker.as_ref().is_some_and(|worker| {
            worker.send(SshCommand::MonitorRefresh {
                host_id: host_id.to_string(),
                generation,
                request_id,
            })
        });
        if sent {
            if let Some(key) = OperationKey::request(host_id, generation, request_id) {
                self.runtime.operation_ledger_mut().begin(
                    key,
                    BackgroundOperationKind::MonitorRefresh,
                    None,
                );
            }
        }
    }

    fn real_monitor_request_docker_stats(&mut self, host_id: &str) {
        let Some(generation) = self
            .real_ssh
            .workspaces
            .get(host_id)
            .map(|ws| ws.generation)
        else {
            return;
        };
        let request_id = self.next_ssh_request_id();
        let sent = self.real_ssh.worker.as_ref().is_some_and(|worker| {
            worker.send(SshCommand::MonitorDockerStats {
                host_id: host_id.to_string(),
                generation,
                request_id,
            })
        });
        if sent {
            if let Some(key) = OperationKey::request(host_id, generation, request_id) {
                self.runtime.operation_ledger_mut().begin(
                    key,
                    BackgroundOperationKind::MonitorDockerStats,
                    None,
                );
            }
            if let Some(ui) = self.real_ssh.monitor_hosts.get_mut(host_id) {
                ui.docker_stats_pending = true;
                ui.docker_stats_error = None;
            }
        }
    }

    fn real_monitor_start_log(&mut self, host_id: &str, source: MonitorLogSource) {
        let Some(generation) = self
            .real_ssh
            .workspaces
            .get(host_id)
            .map(|ws| ws.generation)
        else {
            return;
        };
        let log_id = self.next_ssh_request_id();
        // UI shows one active log per host; stop any previous active stream first.
        let old_log = self
            .real_ssh
            .monitor_hosts
            .get(host_id)
            .and_then(|ui| ui.log.as_ref())
            .filter(|log| !log.finished)
            .map(|log| log.log_id);
        if let Some(old) = old_log {
            let mut cancelled_via_owned = false;
            if let Some(key) = OperationKey::request(host_id, generation, old) {
                if let Some(operation_id) = self
                    .runtime
                    .operation_ledger()
                    .active_request_id(&key, BackgroundOperationKind::MonitorLog)
                {
                    cancelled_via_owned = matches!(
                        self.cancel_background_operation(&operation_id),
                        OperationCancelOutcome::Cancelled
                    );
                }
            }
            if !cancelled_via_owned {
                if let Some(worker) = self.real_ssh.worker.as_ref() {
                    let _ = worker.send(SshCommand::MonitorLogStop {
                        host_id: host_id.to_string(),
                        generation,
                        log_id: old,
                    });
                }
            }
        }
        let label = source.label();
        if let Some(worker) = self.real_ssh.worker.as_ref() {
            if worker.send(SshCommand::MonitorLogStart {
                host_id: host_id.to_string(),
                generation,
                log_id,
                source: source.clone(),
            }) {
                if let Some(key) = OperationKey::request(host_id, generation, log_id) {
                    self.runtime.operation_ledger_mut().begin(
                        key,
                        BackgroundOperationKind::MonitorLog,
                        None,
                    );
                }
                let ui = self.host_monitor_mut(host_id, generation);
                ui.log = Some(MonitorLogUi {
                    log_id,
                    source,
                    text: String::new(),
                    lines: 0,
                    finished: false,
                    stopped: false,
                    truncated: false,
                    error: None,
                });
                self.set_notice(
                    NoticeKind::Info,
                    format!("已开始跟随日志：{label}（限行限字节，不落盘）"),
                );
            }
        }
    }

    fn real_monitor_stop_log(&mut self, host_id: &str) {
        let Some(generation) = self
            .real_ssh
            .workspaces
            .get(host_id)
            .map(|ws| ws.generation)
        else {
            return;
        };
        if let Some(log) = self
            .real_ssh
            .monitor_hosts
            .get(host_id)
            .and_then(|ui| ui.log.as_ref())
            .filter(|log| !log.finished)
            .cloned()
        {
            let mut cancelled_via_owned = false;
            if let Some(key) = OperationKey::request(host_id, generation, log.log_id) {
                if let Some(operation_id) = self
                    .runtime
                    .operation_ledger()
                    .active_request_id(&key, BackgroundOperationKind::MonitorLog)
                {
                    cancelled_via_owned = matches!(
                        self.cancel_background_operation(&operation_id),
                        OperationCancelOutcome::Cancelled
                    );
                }
            }
            if !cancelled_via_owned {
                if let Some(worker) = self.real_ssh.worker.as_ref() {
                    let _ = worker.send(SshCommand::MonitorLogStop {
                        host_id: host_id.to_string(),
                        generation,
                        log_id: log.log_id,
                    });
                }
            }
        }
    }

    /// Bind a signal dialog to its exact target: host, generation, process
    /// identity (boot_id/pid/uid/start_ticks), action, name/args and status.
    fn monitor_signal_binding(dialog: &ProcessSignalDialogUi) -> Option<ConfirmBinding> {
        let generation = ConnectionGeneration::new(dialog.generation).ok()?;
        use sha2::{Digest, Sha256};
        let material = format!(
            "monitor.signal|{}|{}|{}|{}|{}|{}|{}|{}|{}",
            dialog.host_id,
            dialog.generation,
            dialog.identity.boot_id,
            dialog.identity.pid,
            dialog.identity.uid,
            dialog.identity.start_ticks,
            dialog.action.label(),
            dialog.process_name,
            dialog.args
        );
        let digest = Sha256::digest(material.as_bytes());
        let mut first = [0u8; 8];
        first.copy_from_slice(&digest[..8]);
        let version = u64::from_be_bytes(first);
        Some(ConfirmBinding::new(
            "monitor.signal",
            format!(
                "monitor.signal:{}:{}:{}:{}:{}:{}:{}",
                dialog.action.label(),
                dialog.host_id,
                dialog.generation,
                dialog.identity.boot_id,
                dialog.identity.pid,
                dialog.identity.uid,
                dialog.identity.start_ticks
            ),
            generation,
            version,
        ))
    }

    /// Binding of the currently open process-signal confirmation.
    pub fn pending_monitor_signal_binding(&self) -> Option<ConfirmBinding> {
        Self::monitor_signal_binding(self.real_ssh.monitor_signal_dialog.as_ref()?)
    }

    /// SubmissionGate state for a process-signal binding.
    pub fn monitor_signal_submission_state(
        &self,
        binding: &ConfirmBinding,
    ) -> Option<OperationState> {
        self.submission_gate.state_for(binding)
    }

    fn cancel_monitor_signal_confirmation(&mut self) {
        let token = self
            .real_ssh
            .monitor_signal_dialog
            .as_ref()
            .and_then(|dialog| dialog.confirmation.clone());
        if let Some(token) = token {
            self.confirm_gate.cancel(&token);
        }
    }

    fn real_monitor_open_signal_dialog(
        &mut self,
        host_id: &str,
        process_name: String,
        args: String,
        identity: ProcessIdentity,
    ) {
        let Some(generation) = self
            .real_ssh
            .workspaces
            .get(host_id)
            .map(|ws| ws.generation)
        else {
            return;
        };
        let mut dialog = ProcessSignalDialogUi {
            host_id: host_id.to_string(),
            host_label: self.real_transfer_host_label(host_id),
            generation,
            identity,
            process_name,
            args,
            action: ProcessSignalAction::Term,
            error: None,
            confirmation: None,
        };
        dialog.confirmation = Self::monitor_signal_binding(&dialog).map(|binding| {
            self.confirm_gate.open(
                binding.action,
                binding.target,
                binding.generation,
                binding.version,
            )
        });
        self.real_ssh.monitor_signal_dialog = Some(dialog);
    }

    fn real_monitor_open_kill_dialog(&mut self, host_id: &str) {
        let Some(generation) = self
            .real_ssh
            .workspaces
            .get(host_id)
            .map(|ws| ws.generation)
        else {
            return;
        };
        let Some(pending) = self
            .real_ssh
            .monitor_hosts
            .get(host_id)
            .and_then(|ui| ui.pending_term.clone())
        else {
            return;
        };
        let args = self
            .real_ssh
            .monitor_hosts
            .get(host_id)
            .and_then(|ui| ui.processes.data.as_ref())
            .and_then(|d| {
                d.processes.iter().find(|p| {
                    p.pid == pending.identity.pid && p.start_ticks == pending.identity.start_ticks
                })
            })
            .map(|p| p.args.clone())
            .unwrap_or_default();
        let mut dialog = ProcessSignalDialogUi {
            host_id: host_id.to_string(),
            host_label: self.real_transfer_host_label(host_id),
            generation,
            identity: pending.identity,
            process_name: pending.process_name,
            args,
            action: ProcessSignalAction::Kill,
            error: None,
            confirmation: None,
        };
        dialog.confirmation = Self::monitor_signal_binding(&dialog).map(|binding| {
            self.confirm_gate.open(
                binding.action,
                binding.target,
                binding.generation,
                binding.version,
            )
        });
        self.real_ssh.monitor_signal_dialog = Some(dialog);
    }

    fn real_monitor_send_signal(
        &mut self,
        host_id: &str,
        generation: u64,
        identity: ProcessIdentity,
        process_name: String,
        action: ProcessSignalAction,
    ) -> bool {
        let Some(ws) = self.real_ssh.workspaces.get(host_id) else {
            return false;
        };
        if ws.generation != generation || !matches!(ws.status, SshStatus::Connected) {
            return false;
        }
        let request_id = self.next_ssh_request_id();
        let Some(worker) = self.real_ssh.worker.as_ref() else {
            return false;
        };
        if !worker.send(SshCommand::MonitorSignal {
            host_id: host_id.to_string(),
            generation,
            request_id,
            action,
            identity: identity.clone(),
        }) {
            return false;
        }
        if let Some(key) = OperationKey::request(host_id, generation, request_id) {
            let ledger = self.runtime.operation_ledger_mut();
            let operation = ledger.begin(key, BackgroundOperationKind::MonitorSignal, None);
            // A sent signal cannot be recalled; only report its result.
            ledger.mark_past_cancel_boundary(&operation);
        }
        let ui = self.host_monitor_mut(host_id, generation);
        ui.awaiting_signal = Some(AwaitingSignalUi {
            request_id,
            identity,
            process_name,
            operation_id: None,
        });
        ui.process_message = Some(format!("正在向远端发送 {}…", action.label()));
        true
    }

    pub(super) fn real_monitor_dismiss_signal_dialog(&mut self) -> bool {
        if let Some(dialog) = self.real_ssh.monitor_signal_dialog.take() {
            if let Some(token) = &dialog.confirmation {
                self.confirm_gate.cancel(token);
            }
            return true;
        }
        false
    }
}

fn monitor_status_line<T>(
    ui: &mut Ui,
    p: &Palette,
    section: &MonitorSection<T>,
    waiting_text: &str,
) {
    if section.last_success_ms.is_some() {
        if let Some(ms) = section.last_success_ms {
            ui.label(
                RichText::new(format!("上次成功采样：{}", clock_utc(ms)))
                    .font(font_ui(10.4))
                    .color(p.text_muted),
            );
        }
    }
    if !section.ok {
        if let Some(err) = &section.error {
            let retry = section
                .retry_after_ms
                .map(|ms| format!("；退避约 {:.1}s 后重试", ms as f64 / 1000.0))
                .unwrap_or_default();
            ui.add(
                egui::Label::new(
                    RichText::new(format!("采样失效：{}{retry}", sanitize_text(err)))
                        .font(font_ui(10.4))
                        .color(p.danger),
                )
                .wrap_mode(egui::TextWrapMode::Wrap),
            );
        } else if section.data.is_none() {
            ui.label(
                RichText::new(waiting_text)
                    .font(font_ui(10.6))
                    .color(p.text_muted),
            );
        }
    }
    if !section.ok && section.data.is_some() {
        ui.add(
            egui::Label::new(
                RichText::new(
                    "当前显示的是上次成功值（已过期，仅参考；结束/日志等操作仍会在远端重新复核）",
                )
                .font(font_ui(10.2))
                .color(p.warn),
            )
            .wrap_mode(egui::TextWrapMode::Wrap),
        );
    }
    if let Some(ms) = section.captured_at_ms {
        ui.label(
            RichText::new(format!("本次采样时间：{}", clock_utc(ms)))
                .font(font_ui(10.2))
                .color(p.text_muted),
        );
    }
    for degradation in &section.degradations {
        ui.add(
            egui::Label::new(
                RichText::new(format!("降级：{degradation}"))
                    .font(font_ui(10.2))
                    .color(p.warn),
            )
            .wrap_mode(egui::TextWrapMode::Wrap),
        );
    }
}

fn render_monitor_log(
    ui: &mut Ui,
    p: &Palette,
    log: &MonitorLogUi,
    actions: &mut MonitorRenderActions,
) {
    egui::Frame::new()
        .fill(p.surface)
        .stroke(egui::Stroke::new(1.0, p.border))
        .corner_radius(egui::CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(8, 5))
        .show(ui, |ui| {
            ui.label(
                RichText::new(format!("日志 · {}", log.source.label()))
                    .font(font_bold(11.2))
                    .color(p.text),
            );
            let state = if log.finished {
                if log.stopped {
                    "已停止"
                } else if log.truncated {
                    "已截断结束"
                } else {
                    "日志流已结束"
                }
            } else {
                "跟随中（限行/限字节，不落盘）"
            };
            ui.label(
                RichText::new(format!("状态：{state} · {} 行", log.lines))
                    .font(font_ui(10.2))
                    .color(p.text_muted),
            );
            if log.truncated {
                ui.label(
                    RichText::new("日志达到限行/限字节上限，已截断并停止读取")
                        .font(font_ui(10.2))
                        .color(p.warn),
                );
            }
            if let Some(err) = &log.error {
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("日志异常：{}", sanitize_text(err)))
                            .font(font_ui(10.2))
                            .color(p.danger),
                    )
                    .wrap_mode(egui::TextWrapMode::Wrap),
                );
            }
            if !log.finished && ui.button("停止日志").clicked() {
                actions.stop_log = true;
            }
            egui::ScrollArea::vertical()
                .max_height(150.0)
                .id_salt(("tp_monitor_log", log.log_id))
                .show(ui, |ui| {
                    let text = if log.text.is_empty() {
                        "（等待日志输出…）".to_string()
                    } else {
                        sanitize_text(&log.text)
                    };
                    ui.add(
                        egui::Label::new(RichText::new(text).font(font_mono(9.8)).color(p.text))
                            .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                });
        });
}

fn render_monitor_overview(ui: &mut Ui, p: &Palette, view: &HostMonitorUi) {
    ui.label(
        RichText::new("实时 Linux 监控（独立只读 exec 通道；不注入终端）")
            .font(font_ui(10.6))
            .color(p.text_muted),
    );
    ui.add_space(4.0);
    monitor_status_line(ui, p, &view.fast, "等待首次采样…");
    if let Some(fast) = &view.fast.data {
        ui.label(
            RichText::new(if fast.cpu_waiting {
                "CPU：等待相邻采样（首次或计数器重置）".to_string()
            } else {
                format!(
                    "CPU：{:.1}% 整机（{} 逻辑核）",
                    fast.cpu_percent.unwrap_or(0.0),
                    fast.cpu_count
                )
            })
            .font(font_bold(11.4))
            .color(p.text),
        );
        ui.label(
            RichText::new(format!(
                "内存：{} / {}（{:.1}%）",
                kb_size(fast.memory_used_kb),
                kb_size(fast.memory_total_kb),
                fast.memory_percent
            ))
            .font(font_ui(11.0))
            .color(p.text),
        );
        ui.label(
            RichText::new(format!(
                "负载：{:.2} / {:.2} / {:.2} · 运行 {:.0}s",
                fast.load1, fast.load5, fast.load15, fast.uptime_secs
            ))
            .font(font_ui(10.6))
            .color(p.text_muted),
        );
        ui.label(
            RichText::new(format!(
                "网卡：↓ {} · ↑ {}",
                bytes_rate(fast.net_rx_bps),
                bytes_rate(fast.net_tx_bps)
            ))
            .font(font_ui(10.8))
            .color(p.text),
        );
        for iface in fast.net.iter().take(4) {
            ui.label(
                RichText::new(format!(
                    "  {} ↓ {} ↑ {}",
                    iface.name,
                    bytes_rate(iface.rx_bps),
                    bytes_rate(iface.tx_bps)
                ))
                .font(font_mono(9.8))
                .color(p.text_muted),
            );
        }
        if let Some(boot) = &fast.boot_id {
            ui.label(
                RichText::new(format!(
                    "主机启动标识：{}",
                    boot.chars().take(12).collect::<String>()
                ))
                .font(font_mono(9.8))
                .color(p.text_muted),
            );
        }
    }
    ui.add_space(8.0);
    ui.label(
        RichText::new("静态信息 / 磁盘 / 服务")
            .font(font_bold(11.4))
            .color(p.text),
    );
    monitor_status_line(ui, p, &view.system, "等待首次系统信息采样…");
    if let Some(system) = &view.system.data {
        ui.add(
            egui::Label::new(
                RichText::new(format!(
                    "{} · {} · {}",
                    system.hostname, system.os, system.kernel
                ))
                .font(font_ui(10.6))
                .color(p.text),
            )
            .wrap_mode(egui::TextWrapMode::Wrap),
        );
        if let Some(boot) = &system.boot_id {
            ui.label(
                RichText::new(format!(
                    "boot_id：{}",
                    boot.chars().take(12).collect::<String>()
                ))
                .font(font_mono(9.8))
                .color(p.text_muted),
            );
        }
        for disk in &system.disks {
            ui.label(
                RichText::new(format!(
                    "磁盘 {}：{} / {}（{}%）",
                    if disk.mount.is_empty() {
                        &disk.filesystem
                    } else {
                        &disk.mount
                    },
                    kb_size(disk.used_kb),
                    kb_size(disk.total_kb),
                    disk.use_percent
                ))
                .font(font_ui(10.4))
                .color(p.text),
            );
        }
        if system.disks.is_empty() {
            ui.label(
                RichText::new("磁盘列表为空或 df 不可用")
                    .font(font_ui(10.2))
                    .color(p.warn),
            );
        }
        ui.label(
            RichText::new(service_summary_text(&system.services))
                .font(font_ui(10.4))
                .color(p.text_muted),
        );
    }
}

fn service_summary_text(services: &monitor::MonitorServicesData) -> String {
    match services.availability {
        ServiceAvailability::Ok => format!("systemd：{} 个服务", services.units.len()),
        ServiceAvailability::Empty => "systemd：正常，当前服务列表为空".to_string(),
        ServiceAvailability::MissingComponent => "systemd：缺少 systemctl/组件".to_string(),
        ServiceAvailability::PermissionDenied => "systemd：无权限读取（不自动 sudo）".to_string(),
        ServiceAvailability::NotSystemd => "systemd：远端非 systemd 环境".to_string(),
        ServiceAvailability::Error => "systemd：采集错误".to_string(),
    }
}

fn render_monitor_processes(
    ui: &mut Ui,
    p: &Palette,
    view: &mut HostMonitorUi,
    actions: &mut MonitorRenderActions,
) {
    ui.label(
        RichText::new("进程 CPU 口径：单核 %（100% = 1 核；多线程进程可超过 100%）")
            .font(font_ui(10.2))
            .color(p.text_muted),
    );
    monitor_status_line(ui, p, &view.processes, "展开进程页签后等待采样…");
    if let Some(procs) = &view.processes.data {
        ui.label(
            RichText::new(format!(
                "同一采样时间的进程：{} 个{}",
                procs.total,
                if procs.waiting_for_delta {
                    " · 首次采样，进程 CPU 等待相邻采样"
                } else {
                    ""
                }
            ))
            .font(font_ui(10.4))
            .color(p.text_muted),
        );
        if procs.truncated {
            ui.label(
                RichText::new("进程列表输出被截断")
                    .font(font_ui(10.2))
                    .color(p.warn),
            );
        }
        egui::ScrollArea::vertical()
            .max_height(260.0)
            .id_salt(("tp_monitor_process_list", procs.boot_id.clone()))
            .show(ui, |ui| {
                for proc in procs.processes.iter().take(260) {
                    let selected = view.selected_process == Some((proc.pid, proc.start_ticks));
                    let cpu = proc
                        .cpu_single_percent
                        .map(|v| format!("{v:.1}%"))
                        .unwrap_or_else(|| "等待".to_string());
                    let label = format!(
                        "{:>6}  {:<12} uid={:<5} {}",
                        proc.pid,
                        proc.name.chars().take(12).collect::<String>(),
                        if proc.uid == u32::MAX {
                            "?".to_string()
                        } else {
                            proc.uid.to_string()
                        },
                        cpu
                    );
                    let resp =
                        ui.selectable_label(selected, RichText::new(label).font(font_mono(9.8)));
                    if resp.clicked() {
                        view.selected_process = Some((proc.pid, proc.start_ticks));
                        view.process_message = None;
                    }
                }
            });
        if let Some((pid, start)) = view.selected_process {
            if let Some(proc) = procs
                .processes
                .iter()
                .find(|p| p.pid == pid && p.start_ticks == start)
            {
                ui.add_space(4.0);
                egui::Frame::new()
                    .fill(p.surface)
                    .stroke(egui::Stroke::new(1.0, p.border))
                    .corner_radius(egui::CornerRadius::same(6))
                    .inner_margin(egui::Margin::symmetric(8, 5))
                    .show(ui, |ui| {
                        ui.label(RichText::new(format!("{}（PID {}）", proc.name, proc.pid)).font(font_bold(11.2)).color(p.text));
                        ui.label(RichText::new(format!("UID {} · PPID {} · 状态 {} · RSS {} KiB", proc.uid, proc.ppid, proc.state, proc.rss_pages.saturating_mul(4))).font(font_ui(10.2)).color(p.text_muted));
                        ui.add(egui::Label::new(RichText::new(format!("启动时间戳（ticks）：{}", proc.start_ticks)).font(font_mono(9.8)).color(p.text_muted)).wrap_mode(egui::TextWrapMode::Wrap));
                        ui.add(egui::Label::new(RichText::new(format!("参数：{}", proc.args)).font(font_mono(9.6)).color(p.text_muted)).wrap_mode(egui::TextWrapMode::Wrap));
                        let boot_id = procs.boot_id.clone().unwrap_or_default();
                        let identity = ProcessIdentity {
                            boot_id: boot_id.clone(),
                            pid: proc.pid,
                            uid: proc.uid,
                            start_ticks: proc.start_ticks,
                        };
                        let verifiable = monitor::validate_process_identity(&identity).is_ok();
                        if view.awaiting_signal.is_some() {
                            ui.label(RichText::new("正在等待上一次结束请求的结果，请稍候…").font(font_ui(10.2)).color(p.text_muted));
                        } else if verifiable {
                            if ui.button("结束进程…").clicked() {
                                actions.open_signal = Some((identity.clone(), proc.name.clone(), proc.args.clone()));
                            }
                        } else {
                            ui.label(RichText::new("无法复核身份（缺少 boot_id/启动时间或 UID）：当前只读，不发送信号").font(font_ui(10.2)).color(p.warn));
                        }
                        ui.label(RichText::new("默认发送 TERM；超时后需另行确认 KILL，不会自动升级；远端优先 pidfd_send_signal，无 pidfd 时只读。").font(font_ui(9.8)).color(p.text_muted));
                    });
            }
        }
        if let Some(pending) = &view.pending_term {
            let still_present = procs.processes.iter().any(|p| {
                p.pid == pending.identity.pid && p.start_ticks == pending.identity.start_ticks
            });
            if still_present {
                if now_unix_ms_i64() >= pending.deadline_ms {
                    ui.label(
                        RichText::new(format!(
                            "TERM 已发送但进程 {} 仍存在（超时）；不会自动升级。",
                            pending.process_name
                        ))
                        .font(font_ui(10.4))
                        .color(p.warn),
                    );
                    if ui.button("强制结束（KILL）…").clicked() {
                        actions.open_kill = true;
                    }
                } else {
                    ui.label(
                        RichText::new(format!(
                            "TERM 已发送给 {}；等待复查（超时后可另行确认 KILL）",
                            pending.process_name
                        ))
                        .font(font_ui(10.4))
                        .color(p.text_muted),
                    );
                }
            }
        }
    }
    if let Some(message) = &view.process_message {
        ui.add(
            egui::Label::new(
                RichText::new(sanitize_text(message))
                    .font(font_ui(10.4))
                    .color(p.warn),
            )
            .wrap_mode(egui::TextWrapMode::Wrap),
        );
    }
}

fn render_monitor_docker(
    ui: &mut Ui,
    p: &Palette,
    view: &mut HostMonitorUi,
    actions: &mut MonitorRenderActions,
) {
    monitor_status_line(ui, p, &view.containers, "展开 Docker 页签后等待采样…");
    if let Some(data) = &view.containers.data {
        if let Some(ctx) = &data.context {
            if !ctx.is_empty() {
                ui.label(
                    RichText::new(format!("Docker 上下文端点：{ctx}"))
                        .font(font_mono(9.8))
                        .color(p.text_muted),
                );
            }
        }
        match data.availability {
            DockerAvailability::Ok => {
                ui.label(
                    RichText::new(format!("容器（{}）", data.containers.len()))
                        .font(font_bold(11.2))
                        .color(p.text),
                );
                for c in &data.containers {
                    ui.label(
                        RichText::new(format!("{}（{}）", c.name, c.state))
                            .font(font_ui(10.8))
                            .color(p.text),
                    );
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!(
                                "  {} · {} · {}",
                                c.id.chars().take(12).collect::<String>(),
                                c.image,
                                c.status
                            ))
                            .font(font_mono(9.4))
                            .color(p.text_muted),
                        )
                        .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                    if ui.button(format!("日志：{}", c.name)).clicked() {
                        actions.start_docker_log = Some(c.id.clone());
                    }
                }
                if ui.button("刷新容器统计（按需）").clicked() {
                    actions.docker_stats = true;
                }
                if view.docker_stats_pending {
                    ui.label(
                        RichText::new("正在按需采集 docker stats…")
                            .font(font_ui(10.2))
                            .color(p.text_muted),
                    );
                }
                if let Some(err) = &view.docker_stats_error {
                    ui.label(
                        RichText::new(format!("统计采集失败：{}", sanitize_text(err)))
                            .font(font_ui(10.2))
                            .color(p.danger),
                    );
                }
                if let Some(ms) = view.docker_stats_at_ms {
                    ui.label(
                        RichText::new(format!("统计采样时间：{}", clock_utc(ms)))
                            .font(font_ui(10.0))
                            .color(p.text_muted),
                    );
                }
                for st in &view.docker_stats {
                    ui.label(
                        RichText::new(format!(
                            "{}：CPU {:.2}% · 内存 {}（{:.2}%）",
                            st.name, st.cpu_percent, st.mem_usage, st.mem_percent
                        ))
                        .font(font_ui(10.2))
                        .color(p.text),
                    );
                }
            }
            DockerAvailability::Empty => {
                ui.label(
                    RichText::new("Docker 正常：当前没有容器（空列表）。")
                        .font(font_ui(10.8))
                        .color(p.text_muted),
                );
            }
            DockerAvailability::MissingComponent => {
                ui.label(
                    RichText::new("Docker 降级：远端缺少 docker CLI/组件。")
                        .font(font_ui(10.8))
                        .color(p.warn),
                );
            }
            DockerAvailability::PermissionDenied => {
                ui.label(
                    RichText::new(
                        "Docker 无权限：当前用户无权访问 daemon（不自动 sudo、不改用户组）。",
                    )
                    .font(font_ui(10.8))
                    .color(p.warn),
                );
            }
            DockerAvailability::RemoteContext => {
                ui.add(
                    egui::Label::new(
                        RichText::new(
                            "Docker 上下文指向其他服务器：已停止自动采集，不把远端集群误标本机。",
                        )
                        .font(font_ui(10.8))
                        .color(p.warn),
                    )
                    .wrap_mode(egui::TextWrapMode::Wrap),
                );
            }
            DockerAvailability::Error => {
                ui.add(
                    egui::Label::new(
                        RichText::new("Docker 采集错误")
                            .font(font_ui(10.8))
                            .color(p.danger),
                    )
                    .wrap_mode(egui::TextWrapMode::Wrap),
                );
            }
        }
        if let Some(msg) = &data.message {
            ui.add(
                egui::Label::new(
                    RichText::new(sanitize_text(msg))
                        .font(font_ui(10.2))
                        .color(p.text_muted),
                )
                .wrap_mode(egui::TextWrapMode::Wrap),
            );
        }
    }
    if let Some(log) = &view.log {
        ui.add_space(4.0);
        render_monitor_log(ui, p, log, actions);
    }
}

fn render_monitor_services(
    ui: &mut Ui,
    p: &Palette,
    view: &mut HostMonitorUi,
    actions: &mut MonitorRenderActions,
) {
    monitor_status_line(ui, p, &view.system, "等待系统信息/服务采样…");
    let Some(system) = &view.system.data else {
        ui.label(
            RichText::new("尚未取得服务状态。")
                .font(font_ui(10.6))
                .color(p.text_muted),
        );
        return;
    };
    let services = &system.services;
    match services.availability {
        ServiceAvailability::Ok => {
            ui.label(
                RichText::new(format!("systemd 服务（{}）", services.units.len()))
                    .font(font_bold(11.2))
                    .color(p.text),
            );
            for unit in &services.units {
                ui.label(
                    RichText::new(format!("{} · {} / {}", unit.name, unit.active, unit.sub))
                        .font(font_ui(10.4))
                        .color(p.text),
                );
                if ui.button(format!("日志：{}", unit.name)).clicked() {
                    actions.start_service_log = Some(unit.name.clone());
                }
            }
        }
        ServiceAvailability::Empty => {
            ui.label(
                RichText::new("systemd 正常：当前服务列表为空。")
                    .font(font_ui(10.8))
                    .color(p.text_muted),
            );
        }
        ServiceAvailability::MissingComponent => {
            ui.label(
                RichText::new("systemd 降级：远端缺少 systemctl/组件。")
                    .font(font_ui(10.8))
                    .color(p.warn),
            );
        }
        ServiceAvailability::PermissionDenied => {
            ui.label(
                RichText::new("systemd 无权限：当前用户不可读取服务状态（不自动 sudo）。")
                    .font(font_ui(10.8))
                    .color(p.warn),
            );
        }
        ServiceAvailability::NotSystemd => {
            ui.label(RichText::new("非 systemd 环境：/run/systemd/system 不存在，服务页签只读降级；/proc 与磁盘仍可用。").font(font_ui(10.8)).color(p.warn));
        }
        ServiceAvailability::Error => {
            ui.label(
                RichText::new("systemd 采集错误")
                    .font(font_ui(10.8))
                    .color(p.danger),
            );
        }
    }
    if let Some(msg) = &services.message {
        ui.add(
            egui::Label::new(
                RichText::new(sanitize_text(msg))
                    .font(font_ui(10.2))
                    .color(p.text_muted),
            )
            .wrap_mode(egui::TextWrapMode::Wrap),
        );
    }
    if let Some(log) = &view.log {
        if matches!(log.source, MonitorLogSource::SystemdUnit { .. }) {
            ui.add_space(4.0);
            render_monitor_log(ui, p, log, actions);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MonitorBadgeTone {
    Neutral,
    Accent,
    Warn,
    Danger,
}

/// Single badge model for the monitor panel header. It is derived only from
/// the same sampled-section state the body renders: a visible error may never
/// be labelled as "waiting" and a healthy/last-known value may never hide a
/// current failure.
fn monitor_badge_model(
    view: &HostMonitorUi,
    config_visible: bool,
    refresh_in_flight: bool,
) -> (String, MonitorBadgeTone) {
    if !config_visible {
        return ("采样暂停".to_string(), MonitorBadgeTone::Neutral);
    }
    if refresh_in_flight {
        return ("采样中…".to_string(), MonitorBadgeTone::Accent);
    }
    let fast_ok = view.fast.ok;
    let system_ok = view.system.ok;
    let any_ok = fast_ok || system_ok;
    let any_error = view.fast.error.is_some() || view.system.error.is_some();
    let retry_after_ms = [
        if fast_ok {
            None
        } else {
            view.fast.retry_after_ms
        },
        if system_ok {
            None
        } else {
            view.system.retry_after_ms
        },
    ]
    .into_iter()
    .flatten()
    .min();
    let retry_suffix = retry_after_ms
        .map(|ms| format!(" · 退避 {:.1}s 后重试", ms as f64 / 1000.0))
        .unwrap_or_default();
    if !any_ok {
        if any_error {
            return (format!("采样失败{retry_suffix}"), MonitorBadgeTone::Danger);
        }
        return ("等待采样".to_string(), MonitorBadgeTone::Accent);
    }
    if any_error {
        return (format!("部分失败{retry_suffix}"), MonitorBadgeTone::Warn);
    }
    if !(fast_ok && system_ok) {
        // One required overview section succeeded, the other has no result
        // yet (or is incomplete): partial success, never a fabricated "all-ok".
        return ("部分成功".to_string(), MonitorBadgeTone::Warn);
    }
    let degraded = (fast_ok && !view.fast.degradations.is_empty())
        || (system_ok && !view.system.degradations.is_empty());
    if degraded {
        return ("部分成功".to_string(), MonitorBadgeTone::Warn);
    }
    ("只读采样".to_string(), MonitorBadgeTone::Accent)
}
impl TermPierApp {
    pub(super) fn real_monitor_panel(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        host_id: &str,
        rect: Rect,
    ) {
        ui.painter().rect_filled(rect, 0.0, p.panel);
        ui.painter().vline(
            rect.left() + 0.5,
            rect.y_range(),
            Stroke::new(1.0, p.border),
        );
        let mut view = self
            .real_ssh
            .monitor_hosts
            .get(host_id)
            .cloned()
            .unwrap_or_default();
        let mut actions = MonitorRenderActions::default();
        let config_visible = self
            .real_ssh
            .monitor_configs
            .get(host_id)
            .is_some_and(|cfg| cfg.visible);
        let refresh_in_flight = self
            .runtime
            .workspace(host_id)
            .and_then(|ws| {
                let workspace_id = crate::m1::ids::WorkspaceId::new(host_id).ok()?;
                let generation = ConnectionGeneration::new(ws.generation).ok()?;
                Some(
                    self.runtime
                        .operation_ledger()
                        .operations_for_generation(&workspace_id, generation)
                        .iter()
                        .any(|op| {
                            op.kind == BackgroundOperationKind::MonitorRefresh && op.is_active()
                        }),
                )
            })
            .unwrap_or(false);
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.label(
                RichText::new("系统信息")
                    .font(font_bold(14.0))
                    .color(p.text),
            );
            let (badge, tone) = monitor_badge_model(&view, config_visible, refresh_in_flight);
            let (fg, bg) = match tone {
                MonitorBadgeTone::Neutral => (p.text_muted, p.surface),
                MonitorBadgeTone::Accent => (p.accent_text, p.accent_soft),
                MonitorBadgeTone::Warn => (p.warn, p.warn_soft),
                MonitorBadgeTone::Danger => (p.danger, p.danger_soft),
            };
            let _ = chip(ui, p, &badge, fg, bg);
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            for (tab, label) in [
                (SystemTab::Overview, "概览"),
                (SystemTab::Processes, "进程"),
                (SystemTab::Docker, "Docker"),
                (SystemTab::Services, "服务"),
            ] {
                let selected = self.system_tab == tab;
                let resp = ui.add(
                    egui::Button::new(
                        RichText::new(label)
                            .font(if selected {
                                font_bold(11.8)
                            } else {
                                font_ui(11.8)
                            })
                            .color(if selected {
                                p.accent_text
                            } else {
                                p.text_muted
                            }),
                    )
                    .fill(if selected {
                        p.accent_soft
                    } else {
                        Color32::TRANSPARENT
                    })
                    .stroke(Stroke::NONE)
                    .corner_radius(egui::CornerRadius::same(6)),
                );
                if resp.clicked() {
                    self.system_tab = tab;
                }
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            if ui.button("刷新采样").clicked() {
                actions.refresh = true;
            }
            ui.label(
                RichText::new("独立 SSH exec · 只读命令")
                    .font(font_ui(9.8))
                    .color(p.text_muted),
            );
        });
        ui.add_space(2.0);
        egui::ScrollArea::vertical()
            .id_salt(("tp_monitor_panel_scroll", host_id))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.add_space(12.0);
                    ui.vertical(|ui| {
                        ui.set_width((ui.available_width() - 8.0).max(160.0));
                        match self.system_tab {
                            SystemTab::Overview => render_monitor_overview(ui, p, &view),
                            SystemTab::Processes => {
                                render_monitor_processes(ui, p, &mut view, &mut actions)
                            }
                            SystemTab::Docker => {
                                render_monitor_docker(ui, p, &mut view, &mut actions)
                            }
                            SystemTab::Services => {
                                render_monitor_services(ui, p, &mut view, &mut actions)
                            }
                        }
                    });
                });
            });
        self.real_ssh
            .monitor_hosts
            .insert(host_id.to_string(), view);
        if actions.refresh {
            self.real_monitor_refresh(host_id);
        }
        if actions.docker_stats {
            self.real_monitor_request_docker_stats(host_id);
        }
        if let Some((identity, name, args)) = actions.open_signal {
            self.real_monitor_open_signal_dialog(host_id, name, args, identity);
        }
        if actions.open_kill {
            self.real_monitor_open_kill_dialog(host_id);
        }
        if actions.stop_log {
            self.real_monitor_stop_log(host_id);
        }
        if let Some(id) = actions.start_docker_log {
            self.real_monitor_start_log(host_id, MonitorLogSource::DockerContainer { id });
        }
        if let Some(unit) = actions.start_service_log {
            self.real_monitor_start_log(host_id, MonitorLogSource::SystemdUnit { unit });
        }
    }

    pub(super) fn show_real_monitor_modals(&mut self, ctx: &egui::Context, p: &Palette) {
        if let Some(mut dialog) = self.real_ssh.monitor_signal_dialog.take() {
            let mut cancel = false;
            let mut confirm = false;
            let title = match dialog.action {
                ProcessSignalAction::Term => "结束进程确认（TERM）",
                ProcessSignalAction::Kill => "强制结束确认（KILL）",
            };
            let identity_ok = monitor::validate_process_identity(&dialog.identity).is_ok();
            egui::Window::new(title)
                .id(egui::Id::new("tp_monitor_signal_dialog"))
                .order(egui::Order::Foreground)
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_max_width(560.0);
                    ui.label(RichText::new(format!("主机：{}", dialog.host_label)).font(font_ui(12.0)));
                    ui.label(RichText::new(format!("进程：{}（PID {}）", dialog.process_name, dialog.identity.pid)).font(font_ui(11.6)));
                    ui.label(RichText::new(format!("UID {} · 启动时间戳 {}", dialog.identity.uid, dialog.identity.start_ticks)).font(font_mono(10.4)).color(p.text_muted));
                    ui.add(egui::Label::new(RichText::new(format!("boot_id：{}", dialog.identity.boot_id)).font(font_mono(10.0)).color(p.text_muted)).wrap_mode(egui::TextWrapMode::Wrap));
                    ui.add(egui::Label::new(RichText::new(format!("参数：{}", dialog.args)).font(font_mono(9.8)).color(p.text_muted)).wrap_mode(egui::TextWrapMode::Wrap));
                    if !identity_ok {
                        ui.label(RichText::new("无法复核主机启动标识、PID/UID/进程启动时间：当前只读，不发送信号。").font(font_ui(11.0)).color(p.danger));
                    } else {
                        ui.label(RichText::new("发送前会在同一次远端操作中重新核对 boot_id、UID 与进程启动时间；优先使用 pidfd_send_signal，无 pidfd 时拒绝降级。").font(font_ui(10.6)).color(p.warn));
                    }
                    if dialog.action == ProcessSignalAction::Kill {
                        ui.label(RichText::new("TERM 已超时且进程仍存在；KILL 是另行确认的强制动作，不会自动发送。").font(font_ui(10.8)).color(p.warn));
                    }
                    if let Some(err) = dialog.error.clone() {
                        ui.label(
                        RichText::new(sanitize_text(&err))
                            .font(font_ui(11.0))
                            .color(p.danger),
                    );
                    }
                    ui.add_space(5.0);
                    ui.horizontal(|ui| {
                        if ui.button("取消").clicked() {
                            cancel = true;
                        }
                        let label = match dialog.action {
                            ProcessSignalAction::Term => "确认发送 TERM",
                            ProcessSignalAction::Kill => "确认发送 KILL",
                        };
                        if ui.add_enabled(identity_ok, egui::Button::new(label)).clicked() {
                            confirm = true;
                        }
                    });
                });
            if cancel {
                if let Some(token) = &dialog.confirmation {
                    self.confirm_gate.cancel(token);
                }
                // read-only cancel; no signal
            } else if confirm {
                let binding = Self::monitor_signal_binding(&dialog);
                let token = dialog.confirmation.clone();
                let mut keep_dialog = true;
                match (binding, token) {
                    (Some(binding), Some(token)) => {
                        match self.confirm_gate.validate(&token, &binding) {
                            Ok(()) => match self.submission_gate.begin(&binding) {
                                SubmissionDecision::Started(operation_id) => {
                                    if self.real_monitor_send_signal(
                                        &dialog.host_id,
                                        dialog.generation,
                                        dialog.identity.clone(),
                                        dialog.process_name.clone(),
                                        dialog.action,
                                    ) {
                                        if let Some(ui) =
                                            self.real_ssh.monitor_hosts.get_mut(&dialog.host_id)
                                        {
                                            if let Some(awaiting) = ui.awaiting_signal.as_mut() {
                                                awaiting.operation_id = Some(operation_id);
                                            }
                                        }
                                        self.confirm_gate.cancel(&token);
                                        keep_dialog = false;
                                    } else {
                                        let _ = self.submission_gate.settle_failure(
                                            &operation_id,
                                            ErrorCategory::ConfigError,
                                        );
                                        self.confirm_gate.cancel(&token);
                                        dialog.confirmation = Self::monitor_signal_binding(&dialog)
                                            .map(|binding| {
                                                self.confirm_gate.open(
                                                    binding.action,
                                                    binding.target,
                                                    binding.generation,
                                                    binding.version,
                                                )
                                            });
                                        dialog.error = Some(
                                            "无法发送结束请求：连接代际已变化/SSH 未连接/身份不可复核"
                                                .to_string(),
                                        );
                                    }
                                }
                                _ => {
                                    self.confirm_gate.cancel(&token);
                                    dialog.confirmation = None;
                                    dialog.error = Some(
                                        "该信号请求已提交或结果未确认，本次不会重复发送；请取消后继续观察进程状态。"
                                            .to_string(),
                                    );
                                }
                            },
                            Err(_) => {
                                self.confirm_gate.cancel(&token);
                                dialog.confirmation = None;
                                dialog.error = Some(
                                    "信号确认已失效（目标进程、启动标识或连接代际已变化），未发送任何信号；请重新打开确认。"
                                        .to_string(),
                                );
                            }
                        }
                    }
                    _ => {
                        if let Some(token) = &dialog.confirmation {
                            self.confirm_gate.cancel(token);
                        }
                        dialog.confirmation = None;
                        dialog.error = Some(
                            "信号确认令牌缺失或无效，未发送任何信号；请取消后重新打开确认。"
                                .to_string(),
                        );
                    }
                }
                if keep_dialog {
                    self.real_ssh.monitor_signal_dialog = Some(dialog);
                }
            } else {
                self.real_ssh.monitor_signal_dialog = Some(dialog);
            }
        }
    }
}

#[cfg(test)]
mod monitor_badge_tests {
    use super::*;

    fn label(view: &HostMonitorUi, config_visible: bool, refreshing: bool) -> String {
        monitor_badge_model(view, config_visible, refreshing).0
    }

    #[test]
    fn monitor_badge_matches_waiting_sampling_partial_failure_backoff_and_pause() {
        let mut view = HostMonitorUi::default();
        assert_eq!(label(&view, true, false), "等待采样");
        assert_eq!(label(&view, false, false), "采样暂停");

        // A pending refresh is a real sampling state, not a frozen old badge.
        assert_eq!(label(&view, true, true), "采样中…");

        // Failure without any successful sample: never "等待采样". Backoff
        // seconds come from the failed sections the body also prints.
        view.fast.error = Some("fast exec denied".into());
        view.fast.retry_after_ms = Some(6_000);
        assert_eq!(label(&view, true, false), "采样失败 · 退避 6.0s 后重试");
        assert_eq!(
            monitor_badge_model(&view, true, false).1,
            MonitorBadgeTone::Danger
        );
        view.system.error = Some("system exec denied".into());
        view.system.retry_after_ms = Some(30_000);
        assert_eq!(label(&view, true, false), "采样失败 · 退避 6.0s 后重试");

        // One success while another section still fails is partial failure
        // (not "只读采样"), and keeps the failed section's retry information.
        view.fast.ok = true;
        view.fast.error = None;
        view.fast.retry_after_ms = None;
        assert_eq!(label(&view, true, false), "部分失败 · 退避 30.0s 后重试");
        assert_eq!(
            monitor_badge_model(&view, true, false).1,
            MonitorBadgeTone::Warn
        );

        // A success with no other section result yet is only partial success.
        view.system.error = None;
        view.system.retry_after_ms = None;
        assert_eq!(label(&view, true, false), "部分成功");

        // Success with degradation is still partial; fully successful is the
        // existing healthy state.
        view.system.ok = true;
        assert_eq!(label(&view, true, false), "只读采样");
        view.fast.degradations = vec!["network counters missing".into()];
        assert_eq!(label(&view, true, false), "部分成功");
        view.fast.degradations.clear();
        view.system.degradations = vec!["df unavailable".into()];
        assert_eq!(label(&view, true, false), "部分成功");

        // Paused stays paused even if the last state had failures; if a real
        // refresh is in flight the refreshed state says so explicitly.
        view.fast.ok = false;
        view.fast.error = Some("fast exec denied".into());
        view.system.ok = false;
        view.system.error = Some("system exec denied".into());
        view.system.retry_after_ms = Some(6_000);
        assert_eq!(label(&view, false, false), "采样暂停");
        assert_eq!(label(&view, true, true), "采样中…");
        assert_eq!(
            monitor_badge_model(&view, true, true).1,
            MonitorBadgeTone::Accent
        );
    }
}
