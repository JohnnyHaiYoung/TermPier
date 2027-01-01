//! B05 real Linux monitoring UI: overview, processes with controlled signal
//! confirmation, Docker containers/logs and systemd services/logs. All data is
//! projected from worker exec-channel events; this module performs no IO.

use super::icons::UiIcon;
use super::widgets::{
    ic_button_sized, ic_button_sized_enabled, mini_button, record_rect, text_width,
    truncate_to_width, UiRectRecord,
};
use super::*;
use crate::m1::errors::{
    sanitize_text, ConfirmBinding, ConfirmToken, OperationState, SubmissionDecision,
};
use crate::m1::ids::{ConnectionGeneration, OperationId};
use crate::m1::task_ownership::{BackgroundOperationKind, OperationCancelOutcome, OperationKey};
use crate::monitor::{
    self, DockerAvailability, DockerStat, MonitorContainersData, MonitorFastData, MonitorLogSource,
    MonitorProcess, MonitorProcessesData, MonitorSystemData, MonitorUpdateState, ProcessIdentity,
    ProcessSignalAction, ProcessSignalOutcome, ServiceAvailability,
};
use crate::ssh::{SshCommand, SshEvent, SshStatus};
use crate::theme::{font_bold, font_mono, font_ui, Palette};
use egui::{
    pos2, vec2, Align, Align2, Color32, CornerRadius, CursorIcon, Layout, Margin, Rect, Response,
    RichText, Sense, Stroke, Ui,
};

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
    return_focus: Option<egui::Id>,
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
    collapse: bool,
    docker_stats: bool,
    open_signal: Option<(ProcessIdentity, String, String)>,
    signal_focus: Option<egui::Id>,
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

/// Local wall-clock `HH:MM:SS` (the monitor status line no longer prints a raw
/// UTC timestamp). Uses the OS local timezone without adding a time crate.
fn clock_local_hms(ms: i64) -> String {
    #[cfg(windows)]
    {
        #[repr(C)]
        #[allow(dead_code)]
        struct FileTime {
            low: u32,
            high: u32,
        }
        #[repr(C)]
        #[allow(dead_code)]
        struct SystemTime {
            year: u16,
            month: u16,
            day_of_week: u16,
            day: u16,
            hour: u16,
            minute: u16,
            second: u16,
            milliseconds: u16,
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn FileTimeToLocalFileTime(src: *const FileTime, dst: *mut FileTime) -> i32;
            fn FileTimeToSystemTime(src: *const FileTime, dst: *mut SystemTime) -> i32;
        }
        let seconds = ms.div_euclid(1000) + 11_644_473_600;
        let ticks = (seconds as i128) * 10_000_000 + (ms.rem_euclid(1000) as i128) * 10_000;
        if (0..=i64::MAX as i128).contains(&ticks) {
            let ticks = ticks as u64;
            let utc = FileTime {
                low: ticks as u32,
                high: (ticks >> 32) as u32,
            };
            let mut local = FileTime { low: 0, high: 0 };
            let mut st = SystemTime {
                year: 0,
                month: 0,
                day_of_week: 0,
                day: 0,
                hour: 0,
                minute: 0,
                second: 0,
                milliseconds: 0,
            };
            let ok = unsafe {
                FileTimeToLocalFileTime(&utc, &mut local) != 0
                    && FileTimeToSystemTime(&local, &mut st) != 0
            };
            if ok {
                return format!("{:02}:{:02}:{:02}", st.hour, st.minute, st.second);
            }
        }
    }
    #[cfg(unix)]
    {
        #[repr(C)]
        #[allow(dead_code)]
        struct Tm {
            tm_sec: i32,
            tm_min: i32,
            tm_hour: i32,
            tm_mday: i32,
            tm_mon: i32,
            tm_year: i32,
            tm_wday: i32,
            tm_yday: i32,
            tm_isdst: i32,
            tm_gmtoff: std::os::raw::c_long,
            tm_zone: *const i8,
        }
        extern "C" {
            fn localtime_r(timep: *const i64, result: *mut Tm) -> *mut Tm;
        }
        let seconds = ms.div_euclid(1000);
        let mut tm: Tm = unsafe { std::mem::zeroed() };
        let result = unsafe { localtime_r(&seconds, &mut tm) };
        if !result.is_null() {
            return format!("{:02}:{:02}:{:02}", tm.tm_hour, tm.tm_min, tm.tm_sec);
        }
    }
    let total = (ms / 1000).max(0);
    let day = total % 86400;
    format!("{:02}:{:02}:{:02}", day / 3600, (day % 3600) / 60, day % 60)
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
            return_focus: None,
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
            return_focus: None,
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
            self.pending_focus_restore = dialog.return_focus;
            if let Some(token) = &dialog.confirmation {
                self.confirm_gate.cancel(token);
            }
            return true;
        }
        false
    }
}

const MONITOR_HEADER_HEIGHT: f32 = 44.0;
const MONITOR_TABS_HEIGHT: f32 = 43.0;
const MONITOR_TABS: [(SystemTab, &str); 4] = [
    (SystemTab::Overview, "概览"),
    (SystemTab::Processes, "进程"),
    (SystemTab::Docker, "Docker"),
    (SystemTab::Services, "服务"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MonitorSummaryTone {
    Muted,
    Accent,
    Warn,
    Danger,
}

#[derive(Clone, Debug)]
struct MonitorSummary {
    text: String,
    tone: MonitorSummaryTone,
    retry: bool,
    detail: Option<String>,
}

impl MonitorSummary {
    fn paused() -> Self {
        Self {
            text: "采样已暂停".to_string(),
            tone: MonitorSummaryTone::Muted,
            retry: false,
            detail: None,
        }
    }
    fn sampling() -> Self {
        Self {
            text: "采样中…".to_string(),
            tone: MonitorSummaryTone::Accent,
            retry: false,
            detail: None,
        }
    }
    fn waiting(text: &str) -> Self {
        Self {
            text: text.to_string(),
            tone: MonitorSummaryTone::Muted,
            retry: false,
            detail: None,
        }
    }
    fn healthy() -> Self {
        Self {
            text: String::new(),
            tone: MonitorSummaryTone::Muted,
            retry: false,
            detail: None,
        }
    }
}

fn monitor_retry_seconds(retry_after_ms: Option<u64>) -> Option<u64> {
    retry_after_ms.map(|ms| ms.div_ceil(1000).max(1))
}

fn monitor_failure_text(prefix: &str, retry_seconds: Option<u64>) -> String {
    match retry_seconds {
        Some(seconds) => format!("{prefix} · 约 {seconds} 秒后重试"),
        None => prefix.to_string(),
    }
}

fn monitor_tone_color(p: &Palette, tone: MonitorSummaryTone) -> Color32 {
    match tone {
        MonitorSummaryTone::Muted => p.muted,
        MonitorSummaryTone::Accent => p.blue,
        MonitorSummaryTone::Warn => p.warn,
        MonitorSummaryTone::Danger => p.danger,
    }
}

/// Section-level state used by the 进程 / Docker / 服务 tabs. A failed or
/// paused section never gets a second waiting sentence next to its summary.
fn monitor_section_summary<T>(
    section: &MonitorSection<T>,
    waiting_text: &str,
    config_visible: bool,
    refresh_in_flight: bool,
) -> MonitorSummary {
    if !config_visible {
        return MonitorSummary::paused();
    }
    if refresh_in_flight {
        return MonitorSummary::sampling();
    }
    if section.ok {
        if !section.degradations.is_empty() {
            let detail = section
                .degradations
                .iter()
                .map(|d| sanitize_text(d))
                .collect::<Vec<_>>()
                .join(" · ");
            return MonitorSummary {
                text: "部分成功".to_string(),
                tone: MonitorSummaryTone::Warn,
                retry: false,
                detail: Some(detail),
            };
        }
        return MonitorSummary::healthy();
    }
    if let Some(err) = &section.error {
        return MonitorSummary {
            text: monitor_failure_text("采样失败", monitor_retry_seconds(section.retry_after_ms)),
            tone: MonitorSummaryTone::Danger,
            retry: true,
            detail: Some(sanitize_text(err)),
        };
    }
    MonitorSummary::waiting(waiting_text)
}

/// Overview state follows the same semantics as the internal badge model
/// (paused > in-flight > failure > partial > healthy/waiting) but is shown as
/// one compact status row instead of a header badge.
fn monitor_overview_summary(
    view: &HostMonitorUi,
    config_visible: bool,
    refresh_in_flight: bool,
) -> MonitorSummary {
    if !config_visible {
        return MonitorSummary::paused();
    }
    if refresh_in_flight {
        return MonitorSummary::sampling();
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
    let retry_seconds = monitor_retry_seconds(retry_after_ms);
    let mut detail_parts: Vec<String> = Vec::new();
    for (ok, section_error) in [(fast_ok, &view.fast.error), (system_ok, &view.system.error)] {
        if !ok {
            if let Some(err) = section_error {
                detail_parts.push(sanitize_text(err));
            }
        }
    }
    let detail = if detail_parts.is_empty() {
        None
    } else {
        Some(detail_parts.join(" · "))
    };
    if !any_ok {
        if any_error {
            return MonitorSummary {
                text: monitor_failure_text("采样失败", retry_seconds),
                tone: MonitorSummaryTone::Danger,
                retry: true,
                detail,
            };
        }
        return MonitorSummary::waiting("等待首次采样…");
    }
    if any_error {
        return MonitorSummary {
            text: monitor_failure_text("部分失败", retry_seconds),
            tone: MonitorSummaryTone::Warn,
            retry: true,
            detail,
        };
    }
    let degraded = (fast_ok && !view.fast.degradations.is_empty())
        || (system_ok && !view.system.degradations.is_empty());
    if !(fast_ok && system_ok) || degraded {
        return MonitorSummary {
            text: "部分成功".to_string(),
            tone: MonitorSummaryTone::Warn,
            retry: false,
            detail,
        };
    }
    MonitorSummary::healthy()
}

fn monitor_overview_updated_at(view: &HostMonitorUi) -> Option<i64> {
    [view.fast.last_success_ms, view.system.last_success_ms]
        .into_iter()
        .flatten()
        .max()
}

/// One compact status row for the active tab. Failure/back-off text appears
/// exactly once, with the retry action on the right; healthy state only shows
/// the local update time (更新于 HH:MM:SS).
fn render_monitor_status_area(
    ui: &mut Ui,
    p: &Palette,
    summary: &MonitorSummary,
    updated_at_ms: Option<i64>,
    allow_refresh: bool,
    actions: &mut MonitorRenderActions,
) {
    let color = monitor_tone_color(p, summary.tone);
    let has_summary = !summary.text.is_empty();
    let updated = updated_at_ms.map(|ms| format!("更新于 {}", clock_local_hms(ms)));
    let inline_updated = !has_summary;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if has_summary {
            let (dot_rect, _) = ui.allocate_exact_size(vec2(12.0, 18.0), Sense::hover());
            ui.painter().circle_filled(dot_rect.center(), 3.0, color);
            let response = ui.add(
                egui::Label::new(
                    RichText::new(&summary.text)
                        .font(font_ui(12.0))
                        .color(color),
                )
                .wrap_mode(egui::TextWrapMode::Extend),
            );
            if let Some(detail) = &summary.detail {
                let _ = response.on_hover_text(detail);
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if summary.retry {
                if mini_button(ui, p, "重试").clicked() {
                    actions.refresh = true;
                }
            } else {
                let response = ic_button_sized_enabled(
                    ui,
                    p,
                    UiIcon::Refresh,
                    "刷新采样",
                    false,
                    24.0,
                    allow_refresh,
                );
                if response.clicked() {
                    actions.refresh = true;
                }
            }
            if inline_updated {
                if let Some(text) = &updated {
                    ui.label(RichText::new(text).font(font_ui(11.0)).color(p.faint));
                }
            }
        });
    });
    if !inline_updated {
        if let Some(text) = &updated {
            // Do not use Ui::with_layout here: it consumes all remaining vertical
            // space and would push the overview cards below the scroll viewport.
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), 18.0),
                Layout::right_to_left(Align::Center),
                |ui| {
                    ui.label(RichText::new(text).font(font_ui(11.0)).color(p.faint));
                },
            );
        }
    }
}

fn render_monitor_header(
    ui: &mut Ui,
    p: &Palette,
    host_name: &str,
    actions: &mut MonitorRenderActions,
) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, MONITOR_HEADER_HEIGHT), Sense::hover());
    record_rect(ui, "monitor.header", rect);
    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        Stroke::new(1.0, p.line),
    );
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.set_clip_rect(rect);
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.add_space(15.0);
            let max_name_width = (rect.width() - 15.0 - 12.0 - 28.0 - 10.0).max(40.0);
            let name = truncate_to_width(ui, host_name, font_bold(14.0), max_name_width);
            ui.add(
                egui::Label::new(RichText::new(name).font(font_bold(14.0)).color(p.text))
                    .wrap_mode(egui::TextWrapMode::Extend),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(12.0);
                let response =
                    ic_button_sized(ui, p, UiIcon::PanelRight, "收起系统面板", false, 28.0);
                if response.clicked() {
                    actions.collapse = true;
                }
            });
        },
    );
}

fn monitor_underline_tab(ui: &mut Ui, p: &Palette, label: &str, selected: bool) -> Response {
    let font = font_ui(12.0);
    let width = text_width(ui, label, font.clone()) + 20.0;
    let (rect, response) = ui.allocate_exact_size(vec2(width, MONITOR_TABS_HEIGHT), Sense::click());
    if response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let color = if selected {
        p.blue
    } else if response.hovered() {
        p.text
    } else {
        p.faint
    };
    ui.painter()
        .text(rect.center(), Align2::CENTER_CENTER, label, font, color);
    if selected {
        let underline = Rect::from_min_max(
            pos2(rect.left(), rect.bottom() - 2.0),
            pos2(rect.right(), rect.bottom()),
        );
        ui.painter().rect_filled(underline, 0.0, p.blue);
        record_rect(ui, format!("monitor.tab.underline.{label}"), underline);
    }
    record_rect(ui, format!("monitor.tab.{label}"), rect);
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            ui.is_enabled(),
            selected,
            label,
        )
    });
    response
}

/// H5 underline tabfilter bar: 43px high, transparent, no capsule fill,
/// 12px faint text, 10px horizontal padding and a 2px blue underline for the
/// selected tab. Every tab uses the same font/height so geometry is identical.
fn render_monitor_tabs(ui: &mut Ui, p: &Palette, selected: &mut SystemTab) {
    let (bar_rect, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), MONITOR_TABS_HEIGHT),
        Sense::hover(),
    );
    record_rect(ui, "monitor.tabbar", bar_rect);
    ui.painter().hline(
        bar_rect.x_range(),
        bar_rect.bottom() - 0.5,
        Stroke::new(1.0, p.line),
    );
    let mut clicked = None;
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(bar_rect)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.set_clip_rect(bar_rect);
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(5.0);
            for (tab, label) in MONITOR_TABS {
                let response = monitor_underline_tab(ui, p, label, *selected == tab);
                if response.clicked() {
                    clicked = Some(tab);
                }
            }
        },
    );
    if let Some(tab) = clicked {
        *selected = tab;
    }
}

/// 5px H5 meter: line track, rounded 4px, accent foreground fill.
fn monitor_meter(ui: &mut Ui, p: &Palette, fraction: f32, color: Color32) -> Rect {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 5.0), Sense::hover());
    let radius = CornerRadius::same(4);
    ui.painter().rect_filled(rect, radius, p.line);
    let fraction = fraction.clamp(0.0, 1.0);
    if fraction > 0.0 {
        let filled = Rect::from_min_max(
            rect.min,
            pos2(rect.min.x + rect.width() * fraction, rect.max.y),
        );
        ui.painter().rect_filled(filled, radius, color);
    }
    rect
}

fn monitor_card<R>(
    ui: &mut Ui,
    p: &Palette,
    add: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<R> {
    egui::Frame::new()
        .fill(p.panel)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(12))
        .show(ui, add)
}

fn monitor_card_caption(
    ui: &mut Ui,
    p: &Palette,
    title: &str,
    value: Option<&str>,
    mono: bool,
    value_color: Color32,
) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(RichText::new(title).font(font_bold(13.0)).color(p.text));
        if let Some(value) = value {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let font = if mono { font_mono(12.0) } else { font_ui(11.5) };
                ui.label(RichText::new(value).font(font).color(value_color));
            });
        }
    });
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

fn monitor_uptime_text(secs: f64) -> String {
    let total = secs.max(0.0).round() as u64;
    let days = total / 86400;
    let hours = (total % 86400) / 3600;
    let minutes = (total % 3600) / 60;
    if days > 0 {
        format!("{days} 天 {hours} 小时")
    } else if hours > 0 {
        format!("{hours} 小时 {minutes} 分")
    } else {
        format!("{minutes} 分")
    }
}

fn network_rates(rx: Option<f64>, tx: Option<f64>) -> String {
    fn rate(v: f64) -> String {
        if v < 1024.0 {
            format!("{v:.0} B/s")
        } else if v < 1048576.0 {
            format!("{:.1} KiB/s", v / 1024.0)
        } else {
            format!("{:.1} MiB/s", v / 1048576.0)
        }
    }
    match (rx, tx) {
        (Some(r), Some(t)) => format!("↓ {}  ↑ {}", rate(r), rate(t)),
        _ => "等待相邻采样".into(),
    }
}
fn render_monitor_overview(ui: &mut Ui, p: &Palette, view: &HostMonitorUi) {
    let fast = view.fast.data.as_ref().filter(|_| view.fast.ok);
    let system = view.system.data.as_ref().filter(|_| view.system.ok);
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 12.0;
        if let Some(system) = system {
            let card = monitor_card(ui, p, |ui| {
                ui.set_width(ui.available_width());
                let title = if !system.os.is_empty() {
                    system.os.clone()
                } else if !system.hostname.is_empty() {
                    system.hostname.clone()
                } else {
                    "系统信息".to_string()
                };
                ui.label(RichText::new(title).font(font_bold(13.0)).color(p.text));
                let mut meta: Vec<String> = Vec::new();
                if !system.hostname.is_empty() {
                    meta.push(system.hostname.clone());
                }
                if !system.kernel.is_empty() {
                    meta.push(system.kernel.clone());
                }
                if let Some(fast) = fast {
                    if view
                        .fast
                        .degradations
                        .iter()
                        .any(|d| d == monitor::NO_UPTIME)
                    {
                        meta.push("运行时间不可用".into());
                    } else {
                        meta.push(format!("运行 {}", monitor_uptime_text(fast.uptime_secs)));
                    }
                }
                if !meta.is_empty() {
                    ui.add(
                        egui::Label::new(
                            RichText::new(meta.join(" · "))
                                .font(font_ui(12.0))
                                .color(p.muted),
                        )
                        .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                }
            });
            record_rect(ui, "monitor.block.os", card.response.rect);
        }
        if let Some(fast) = fast {
            let cpu_percent = fast.cpu_percent.filter(|_| !fast.cpu_waiting);
            let card = monitor_card(ui, p, |ui| {
                ui.set_width(ui.available_width());
                if let Some(percent) = cpu_percent {
                    monitor_card_caption(
                        ui,
                        p,
                        "CPU",
                        Some(&format!("{percent:.1}%")),
                        true,
                        p.text,
                    );
                } else {
                    monitor_card_caption(ui, p, "CPU", Some("等待相邻采样"), false, p.muted);
                }
                if let Some(percent) = cpu_percent {
                    ui.add_space(8.0);
                    let meter = monitor_meter(ui, p, (percent / 100.0).clamp(0.0, 1.0), p.accent);
                    record_rect(ui, "monitor.meter.cpu", meter);
                }
                ui.add_space(6.0);
                let load = if view.fast.degradations.iter().any(|d| d == monitor::NO_LOAD) {
                    format!("负载不可用 · {} 核", fast.cpu_count)
                } else {
                    format!(
                        "负载 {:.2} / {:.2} / {:.2} · {} 核",
                        fast.load1, fast.load5, fast.load15, fast.cpu_count
                    )
                };
                ui.label(RichText::new(load).font(font_ui(12.0)).color(p.faint));
            });
            record_rect(ui, "monitor.block.cpu", card.response.rect);

            let card = monitor_card(ui, p, |ui| {
                ui.set_width(ui.available_width());
                let total_known = fast.memory_total_kb > 0;
                let value = format!(
                    "{} / {} ({:.1}%)",
                    kb_size(fast.memory_used_kb),
                    kb_size(fast.memory_total_kb),
                    fast.memory_percent
                );
                monitor_card_caption(ui, p, "内存", Some(&value), true, p.muted);
                if total_known {
                    ui.add_space(8.0);
                    let meter = monitor_meter(
                        ui,
                        p,
                        (fast.memory_percent / 100.0).clamp(0.0, 1.0),
                        p.accent,
                    );
                    record_rect(ui, "monitor.meter.memory", meter);
                }
                // MonitorFastData has no swap fields: omit the swap row rather
                // than inventing one (audit HostMonitor field map B).
            });
            record_rect(ui, "monitor.block.memory", card.response.rect);
            let card = monitor_card(ui, p, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 5.0;
                let total = if fast.net.is_empty() {
                    "网卡信息不可用".into()
                } else {
                    network_rates(fast.net_rx_bps, fast.net_tx_bps)
                };
                monitor_card_caption(ui, p, "网络", Some(&total), false, p.muted);
                for iface in &fast.net {
                    ui.label(
                        RichText::new(format!(
                            "{} · {}",
                            iface.name,
                            network_rates(iface.rx_bps, iface.tx_bps)
                        ))
                        .font(font_ui(12.0))
                        .color(p.muted),
                    );
                }
            });
            record_rect(ui, "monitor.block.network", card.response.rect);
        }
        if let Some(system) = system {
            let card = monitor_card(ui, p, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 5.0;
                monitor_card_caption(
                    ui,
                    p,
                    "磁盘",
                    system.disks.is_empty().then_some("挂载信息不可用"),
                    false,
                    p.muted,
                );
                for disk in &system.disks {
                    ui.label(
                        RichText::new(format!(
                            "{} · {} / {} ({}%)",
                            disk.mount,
                            kb_size(disk.used_kb),
                            kb_size(disk.total_kb),
                            disk.use_percent
                        ))
                        .font(font_ui(12.0))
                        .color(p.muted),
                    );
                }
            });
            record_rect(ui, "monitor.block.disks", card.response.rect);
        }
        if let Some(procs) = view.processes.data.as_ref().filter(|_| view.processes.ok) {
            if !procs.processes.is_empty() {
                let card = monitor_card(ui, p, |ui| {
                    // Process sampling is only active on the Processes tab; on
                    // Overview a retained sample is an older, stopped snapshot.
                    // Keep its original success time and mark it paused so it is
                    // never mistaken for live values (fast/system keep updating).
                    if let Some(ms) = view.processes.last_success_ms {
                        ui.label(
                            RichText::new(format!("进程快照 {} · 已暂停", clock_local_hms(ms)))
                                .font(font_ui(11.5))
                                .color(p.muted),
                        );
                    }
                    render_monitor_overview_processes(ui, p, procs);
                });
                record_rect(ui, "monitor.block.processes", card.response.rect);
            }
        }
    });
}

const OVERVIEW_PROCESS_ROWS: usize = 28;

fn render_monitor_overview_processes(ui: &mut Ui, p: &Palette, procs: &MonitorProcessesData) {
    const CPU_COL_WIDTH: f32 = 56.0;
    const MEM_COL_WIDTH: f32 = 72.0;
    const COL_GAP: f32 = 8.0;
    const ROW_HEIGHT: f32 = 28.0;
    let mut rows: Vec<&MonitorProcess> = procs.processes.iter().collect();
    rows.sort_by(|a, b| {
        let a_cpu = a.cpu_single_percent.unwrap_or(f32::NEG_INFINITY);
        let b_cpu = b.cpu_single_percent.unwrap_or(f32::NEG_INFINITY);
        b_cpu.total_cmp(&a_cpu).then_with(|| a.pid.cmp(&b.pid))
    });
    rows.truncate(OVERVIEW_PROCESS_ROWS);
    let width = ui.available_width();
    let name_width = (width - CPU_COL_WIDTH - MEM_COL_WIDTH - COL_GAP * 2.0).max(60.0);
    let (title_rect, _) = ui.allocate_exact_size(vec2(width, 22.0), Sense::hover());
    ui.painter().text(
        pos2(title_rect.left(), title_rect.center().y),
        Align2::LEFT_CENTER,
        "占用进程",
        font_bold(13.0),
        p.text,
    );
    let (head_rect, _) = ui.allocate_exact_size(vec2(width, 22.0), Sense::hover());
    ui.painter().text(
        pos2(head_rect.left() + 2.0, head_rect.center().y),
        Align2::LEFT_CENTER,
        "名称",
        font_ui(11.0),
        p.faint,
    );
    ui.painter().text(
        pos2(
            head_rect.right() - MEM_COL_WIDTH - COL_GAP,
            head_rect.center().y,
        ),
        Align2::RIGHT_CENTER,
        "CPU %",
        font_ui(11.0),
        p.faint,
    );
    ui.painter().text(
        pos2(head_rect.right(), head_rect.center().y),
        Align2::RIGHT_CENTER,
        "内存",
        font_ui(11.0),
        p.faint,
    );
    for (index, proc_item) in rows.iter().enumerate() {
        let (rect, response) = ui.allocate_exact_size(vec2(width, ROW_HEIGHT), Sense::hover());
        if response.hovered() {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(4), p.hover);
        }
        let name = truncate_to_width(ui, &proc_item.name, font_ui(12.0), name_width);
        ui.painter().text(
            pos2(rect.left() + 2.0, rect.center().y),
            Align2::LEFT_CENTER,
            name,
            font_ui(12.0),
            p.text,
        );
        let cpu_text = match proc_item.cpu_single_percent {
            Some(value) => format!("{value:.1}%"),
            None => "等待".to_string(),
        };
        ui.painter().text(
            pos2(rect.right() - MEM_COL_WIDTH - COL_GAP, rect.center().y),
            Align2::RIGHT_CENTER,
            cpu_text,
            font_mono(11.5),
            p.text,
        );
        let memory_text = kb_size(proc_item.rss_pages.saturating_mul(4));
        ui.painter().text(
            pos2(rect.right(), rect.center().y),
            Align2::RIGHT_CENTER,
            memory_text,
            font_mono(11.5),
            p.muted,
        );
        record_rect(ui, format!("monitor.process.row.{index}"), rect);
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
    if let Some(procs) = view.processes.data.as_ref().filter(|_| view.processes.ok) {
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
                            let trigger = ui.button("结束进程…");
                            if trigger.clicked() {
                                actions.signal_focus = Some(trigger.id);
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
                    let trigger = ui.button("强制结束（KILL）…");
                    if trigger.clicked() {
                        actions.signal_focus = Some(trigger.id);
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
    if let Some(data) = view.containers.data.as_ref().filter(|_| view.containers.ok) {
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
                        RichText::new(format!("统计采样时间：{}", clock_local_hms(ms)))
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
    if let Some(system) = view.system.data.as_ref().filter(|_| view.system.ok) {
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
    }
    if let Some(log) = &view.log {
        if matches!(log.source, MonitorLogSource::SystemdUnit { .. }) {
            ui.add_space(4.0);
            render_monitor_log(ui, p, log, actions);
        }
    }
}

#[allow(dead_code)]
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
/// current failure. Kept as the internal badge/state model; the panel now
/// renders its compact status row through monitor_overview_summary instead.
#[allow(dead_code)]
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
#[allow(clippy::too_many_arguments)]
fn render_monitor_panel_core(
    ui: &mut Ui,
    p: &Palette,
    host_id: &str,
    host_name: &str,
    view: &mut HostMonitorUi,
    system_tab: &mut SystemTab,
    config_visible: bool,
    refresh_in_flight: bool,
    actions: &mut MonitorRenderActions,
) {
    ui.scope(|ui| {
        // Pane header and tab bar are flush (0 vertical gap): 44 + 43 px.
        ui.spacing_mut().item_spacing.y = 0.0;
        render_monitor_header(ui, p, host_name, actions);
        render_monitor_tabs(ui, p, system_tab);
    });
    egui::ScrollArea::vertical()
        .id_salt(("tp_monitor_panel_scroll", host_id))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Frame::new()
                .inner_margin(Margin {
                    left: 15,
                    right: 12,
                    top: 8,
                    bottom: 16,
                })
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let (summary, updated_at) = match *system_tab {
                        SystemTab::Overview => (
                            monitor_overview_summary(view, config_visible, refresh_in_flight),
                            monitor_overview_updated_at(view),
                        ),
                        SystemTab::Processes => (
                            monitor_section_summary(
                                &view.processes,
                                "等待首次进程采样…",
                                config_visible,
                                refresh_in_flight,
                            ),
                            view.processes.last_success_ms,
                        ),
                        SystemTab::Docker => (
                            monitor_section_summary(
                                &view.containers,
                                "等待首次 Docker 采样…",
                                config_visible,
                                refresh_in_flight,
                            ),
                            view.containers.last_success_ms,
                        ),
                        SystemTab::Services => (
                            monitor_section_summary(
                                &view.system,
                                "等待首次服务采样…",
                                config_visible,
                                refresh_in_flight,
                            ),
                            view.system.last_success_ms,
                        ),
                    };
                    render_monitor_status_area(
                        ui,
                        p,
                        &summary,
                        updated_at,
                        config_visible && !refresh_in_flight,
                        actions,
                    );
                    if !config_visible {
                        return;
                    }
                    ui.add_space(10.0);
                    match *system_tab {
                        SystemTab::Overview => render_monitor_overview(ui, p, view),
                        SystemTab::Processes => render_monitor_processes(ui, p, view, actions),
                        SystemTab::Docker => render_monitor_docker(ui, p, view, actions),
                        SystemTab::Services => render_monitor_services(ui, p, view, actions),
                    }
                });
        });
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
        let host_name = self
            .real_ssh
            .workspaces
            .get(host_id)
            .map(|ws| ws.display_name.clone())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| host_id.to_string());
        let mut tab = self.system_tab;
        render_monitor_panel_core(
            ui,
            p,
            host_id,
            &host_name,
            &mut view,
            &mut tab,
            config_visible,
            refresh_in_flight,
            &mut actions,
        );
        self.system_tab = tab;
        self.real_ssh
            .monitor_hosts
            .insert(host_id.to_string(), view);
        if actions.refresh {
            self.real_monitor_refresh(host_id);
        }
        if actions.collapse {
            self.on_sidebar_button(crate::layout::Side::Right, ui.ctx());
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
        if let (Some(id), Some(dialog)) = (
            actions.signal_focus,
            self.real_ssh.monitor_signal_dialog.as_mut(),
        ) {
            dialog.return_focus = Some(id);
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
            use super::widgets::{
                danger_button, dialog_frame, dialog_title_bar, secondary_button, DIALOG_FOOTER_GAP,
                DIALOG_FOOTER_HEIGHT, DIALOG_FOOTER_PAD_X, DIALOG_FOOTER_PAD_Y,
            };
            let binding = Self::monitor_signal_binding(&dialog);
            let blocked = binding.as_ref().is_some_and(|b| {
                matches!(
                    self.submission_gate.state_for(b),
                    Some(
                        OperationState::Running { .. }
                            | OperationState::Unknown
                            | OperationState::Succeeded
                    )
                )
            }) || self
                .real_ssh
                .monitor_hosts
                .get(&dialog.host_id)
                .is_some_and(|h| h.awaiting_signal.is_some());
            let token_ok = binding
                .as_ref()
                .zip(dialog.confirmation.as_ref())
                .is_some_and(|(b, t)| self.confirm_gate.validate(t, b).is_ok());
            let enabled = identity_ok && token_ok && !blocked;
            let restore = dialog.return_focus;
            egui::Window::new(title)
                .title_bar(false).frame(dialog_frame(p)).movable(false)
                .id(egui::Id::new("tp_monitor_signal_dialog"))
                .order(egui::Order::Foreground)
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_width((ctx.screen_rect().width()-40.0).clamp(280.0,560.0));
                    ui.spacing_mut().item_spacing.y=0.0;
                    cancel=dialog_title_bar(ui,p,title);
                    egui::Frame::new().inner_margin(Margin::symmetric(20,12)).show(ui,|ui|{
                    ui.spacing_mut().item_spacing.y=6.0;
                    egui::ScrollArea::vertical().max_height((ctx.screen_rect().height()-200.0).max(100.0)).show(ui,|ui|{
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
                    if blocked {ui.colored_label(p.warn,"请求已提交或结果未确认，不可重复发送。");}else if !token_ok && identity_ok {ui.colored_label(p.danger,"确认令牌无效，请重新打开确认。");}
                    });});
                    // Same fixed 56px footer allocation as dialog_footer. Using a
                    // bare right-to-left Frame here previously expanded to the
                    // remaining height, producing ~197-217px blank footers.
                    let (footer_rect, _) = ui.allocate_exact_size(
                        egui::Vec2::new(ui.available_width(), DIALOG_FOOTER_HEIGHT),
                        Sense::hover(),
                    );
                    ui.painter().hline(
                        ui.max_rect().x_range(),
                        footer_rect.top() + 0.5,
                        Stroke::new(1.0, p.line),
                    );
                    record_rect(ui, "monitor.signal.footer", footer_rect);
                    let footer_inner = Rect::from_min_max(
                        pos2(
                            footer_rect.left() + DIALOG_FOOTER_PAD_X,
                            footer_rect.top() + DIALOG_FOOTER_PAD_Y,
                        ),
                        pos2(
                            footer_rect.right() - DIALOG_FOOTER_PAD_X,
                            footer_rect.bottom() - DIALOG_FOOTER_PAD_Y,
                        ),
                    );
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(footer_inner)
                            .layout(Layout::right_to_left(Align::Center)),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = DIALOG_FOOTER_GAP;
                            let label = match dialog.action {
                                ProcessSignalAction::Term => "确认发送 TERM",
                                ProcessSignalAction::Kill => "确认发送 KILL",
                            };
                            let submit = ui
                                .add_enabled_ui(enabled, |ui| danger_button(ui, p, label))
                                .inner;
                            record_rect(ui, "monitor.signal.confirm", submit.rect);
                            confirm = enabled && submit.clicked();
                            let back = secondary_button(ui, p, "取消");
                            record_rect(ui, "monitor.signal.cancel", back.rect);
                            cancel |= back.clicked();
                        },
                    );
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
            if self.real_ssh.monitor_signal_dialog.is_none() {
                self.pending_focus_restore = restore;
            }
        }
    }
}

#[cfg(test)]
mod monitor_badge_tests {
    use super::*;

    #[test]
    fn monitor_signal_guard_cancel_escape_and_pending() {
        use crate::app::widgets::recorded_rect;
        use crate::cli::{CliOptions, RunConfig};
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let run = RunConfig::from_options(&CliOptions {
            demo: false,
            data_dir: Some(dir.path().into()),
            ..Default::default()
        });
        let mut app =
            TermPierApp::new(&eframe::CreationContext::_new_kittest(ctx.clone()), run).unwrap();
        let focus = Some(egui::Id::new("trigger"));
        let mut dialog = ProcessSignalDialogUi {
            host_id: "fixture".into(),
            host_label: "fixture".into(),
            generation: 1,
            identity: ProcessIdentity {
                pid: 12,
                uid: 1000,
                start_ticks: 12,
                boot_id: "boot".into(),
            },
            process_name: "worker".into(),
            args: String::new(),
            action: ProcessSignalAction::Term,
            error: None,
            confirmation: None,
            return_focus: focus,
        };
        let frame = |app: &mut TermPierApp, events| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(960., 720.))),
                    events,
                    ..Default::default()
                },
                |ctx| app.show_real_monitor_modals(ctx, &Palette::light()),
            );
        };
        for case in ["escape", "cancel", "invalid", "revoked", "pending"] {
            if case == "invalid" {
                dialog.identity.pid = 0;
            } else {
                dialog.identity.pid = 12;
            }
            let b = TermPierApp::monitor_signal_binding(&dialog).unwrap();
            let token =
                app.confirm_gate
                    .open(b.action.clone(), b.target.clone(), b.generation, b.version);
            dialog.confirmation = Some(token.clone());
            app.real_ssh.monitor_signal_dialog = Some(dialog.clone());
            if case == "revoked" {
                app.confirm_gate.cancel(&token);
            }
            if case == "pending" {
                assert!(matches!(
                    app.submission_gate.begin(&b),
                    SubmissionDecision::Started(_)
                ));
            }
            for _ in 0..4 {
                frame(&mut app, vec![]);
            }
            let submit = recorded_rect(&ctx, "monitor.signal.confirm").unwrap();
            let cancel = recorded_rect(&ctx, "monitor.signal.cancel").unwrap();
            let footer = recorded_rect(&ctx, "monitor.signal.footer").unwrap();
            assert!(
                (footer.height() - crate::app::widgets::DIALOG_FOOTER_HEIGHT).abs() <= 0.5,
                "TERM footer height must match shared 56px footer: {footer:?}"
            );
            assert!(footer.contains_rect(submit) && footer.contains_rect(cancel));
            assert!(cancel.right() < submit.left());
            if case != "escape" {
                let pos = if case == "cancel" { cancel } else { submit }.center();
                for pressed in [true, false] {
                    frame(
                        &mut app,
                        vec![
                            egui::Event::PointerMoved(pos),
                            egui::Event::PointerButton {
                                pos,
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: Default::default(),
                            },
                        ],
                    );
                }
            }
            if case != "cancel" {
                assert!(app
                    .real_ssh
                    .monitor_signal_dialog
                    .as_ref()
                    .unwrap()
                    .error
                    .is_none());
                app.handle_escape();
            }
            assert!(app.real_ssh.monitor_signal_dialog.is_none(), "{case}");
            assert_eq!(app.pending_focus_restore.take(), focus);
            assert!(app.confirm_gate.validate(&token, &b).is_err());
            if case == "pending" {
                assert!(matches!(
                    app.submission_gate.state_for(&b),
                    Some(OperationState::Running { .. })
                ));
            } else {
                assert!(app.submission_gate.state_for(&b).is_none());
            }
        }
    }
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

/// Headless renderer used by tests/gate_ui_monitor_h5.rs. It drives the exact
/// real monitor panel renderer with public monitor fixture data instead of a
/// live SSH connection; it is not part of normal application behavior.
#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct GateUiMonitorH5Text {
    pub text: String,
    pub rect: Rect,
    pub color: Color32,
}

#[doc(hidden)]
pub struct GateUiMonitorH5 {
    ctx: egui::Context,
    view: HostMonitorUi,
    host_id: String,
    host_name: String,
    tab: SystemTab,
    config_visible: bool,
    refresh_in_flight: bool,
    dark: bool,
    time: f64,
    width: f32,
    height: f32,
    last_shapes: Vec<egui::epaint::ClippedShape>,
    last_rects: Vec<UiRectRecord>,
    last_texts: Vec<GateUiMonitorH5Text>,
    pub refresh_count: u64,
    pub collapse_count: u64,
    pub docker_stats_count: u64,
    pub tab_changes: u64,
}

impl GateUiMonitorH5 {
    fn new_h5(dark: bool) -> Self {
        let ctx = egui::Context::default();
        let _ = crate::theme::install_fonts(&ctx);
        let mut harness = Self {
            ctx,
            view: HostMonitorUi::default(),
            host_id: "gate-ui-h5-host".to_string(),
            host_name: "edge-test".to_string(),
            tab: SystemTab::Overview,
            config_visible: true,
            refresh_in_flight: false,
            dark,
            time: 1.0,
            width: 317.0,
            height: 900.0,
            last_shapes: Vec::new(),
            last_rects: Vec::new(),
            last_texts: Vec::new(),
            refresh_count: 0,
            collapse_count: 0,
            docker_stats_count: 0,
            tab_changes: 0,
        };
        harness.step();
        harness
    }

    pub fn set_dark(&mut self, dark: bool) {
        self.dark = dark;
    }

    pub fn set_size(&mut self, width: f32, height: f32) {
        self.width = width;
        self.height = height;
    }

    pub fn set_host_name(&mut self, name: &str) {
        self.host_name = name.to_string();
    }

    pub fn set_tab(&mut self, index: usize) {
        if let Some((tab, _)) = MONITOR_TABS.get(index) {
            self.tab = *tab;
        }
    }

    pub fn set_paused(&mut self, paused: bool) {
        self.config_visible = !paused;
    }

    pub fn set_refresh_in_flight(&mut self, in_flight: bool) {
        self.refresh_in_flight = in_flight;
    }

    pub fn reset_data(&mut self) {
        self.view = HostMonitorUi::default();
    }

    pub fn fast_ok(&mut self, data: MonitorFastData, at_ms: i64) {
        self.view.fast.data = Some(data);
        self.view.fast.ok = true;
        self.view.fast.error = None;
        self.view.fast.captured_at_ms = Some(at_ms);
        self.view.fast.last_success_ms = Some(at_ms);
        self.view.fast.retry_after_ms = None;
        self.view.fast.degradations.clear();
    }

    pub fn fast_with_degradations(
        &mut self,
        data: MonitorFastData,
        at_ms: i64,
        degradations: Vec<String>,
    ) {
        self.fast_ok(data, at_ms);
        self.view.fast.degradations = degradations;
    }
    pub fn fast_error(&mut self, error: &str, retry_after_ms: Option<u64>, at_ms: i64) {
        self.view.fast.ok = false;
        self.view.fast.error = Some(error.to_string());
        self.view.fast.retry_after_ms = retry_after_ms;
        self.view.fast.captured_at_ms = Some(at_ms);
    }

    pub fn system_ok(&mut self, data: MonitorSystemData, at_ms: i64) {
        self.view.system.data = Some(data);
        self.view.system.ok = true;
        self.view.system.error = None;
        self.view.system.captured_at_ms = Some(at_ms);
        self.view.system.last_success_ms = Some(at_ms);
        self.view.system.retry_after_ms = None;
        self.view.system.degradations.clear();
    }

    pub fn system_error(&mut self, error: &str, retry_after_ms: Option<u64>, at_ms: i64) {
        self.view.system.ok = false;
        self.view.system.error = Some(error.to_string());
        self.view.system.retry_after_ms = retry_after_ms;
        self.view.system.captured_at_ms = Some(at_ms);
    }

    pub fn processes_ok(&mut self, data: MonitorProcessesData, at_ms: i64) {
        self.view.processes.data = Some(data);
        self.view.processes.ok = true;
        self.view.processes.error = None;
        self.view.processes.captured_at_ms = Some(at_ms);
        self.view.processes.last_success_ms = Some(at_ms);
        self.view.processes.retry_after_ms = None;
    }

    pub fn processes_error(&mut self, error: &str, retry_after_ms: Option<u64>, at_ms: i64) {
        self.view.processes.ok = false;
        self.view.processes.error = Some(error.to_string());
        self.view.processes.retry_after_ms = retry_after_ms;
        self.view.processes.captured_at_ms = Some(at_ms);
    }

    pub fn containers_ok(&mut self, data: MonitorContainersData, at_ms: i64) {
        self.view.containers.data = Some(data);
        self.view.containers.ok = true;
        self.view.containers.error = None;
        self.view.containers.captured_at_ms = Some(at_ms);
        self.view.containers.last_success_ms = Some(at_ms);
        self.view.containers.retry_after_ms = None;
    }

    pub fn containers_error(&mut self, error: &str, retry_after_ms: Option<u64>, at_ms: i64) {
        self.view.containers.ok = false;
        self.view.containers.error = Some(error.to_string());
        self.view.containers.retry_after_ms = retry_after_ms;
        self.view.containers.captured_at_ms = Some(at_ms);
    }

    pub fn set_docker_stats(&mut self, stats: Vec<DockerStat>, at_ms: i64) {
        self.view.docker_stats = stats;
        self.view.docker_stats_at_ms = Some(at_ms);
        self.view.docker_stats_error = None;
        self.view.docker_stats_pending = false;
    }

    pub fn set_docker_stats_error(&mut self, error: &str) {
        self.view.docker_stats_error = Some(error.to_string());
        self.view.docker_stats_pending = false;
    }

    pub fn step(&mut self) {
        self.run_events(Vec::new());
    }

    pub fn settle(&mut self) {
        for _ in 0..3 {
            self.step();
        }
    }

    pub fn hover_text(&mut self, exact: &str) -> bool {
        let Some(pos) = self
            .last_texts
            .iter()
            .rev()
            .find(|item| item.text == exact)
            .map(|item| item.rect.center())
        else {
            return false;
        };
        self.run_events(vec![egui::Event::PointerMoved(pos)]);
        true
    }

    pub fn click_text(&mut self, exact: &str) -> bool {
        let Some(pos) = self
            .last_texts
            .iter()
            .rev()
            .find(|item| item.text == exact)
            .map(|item| item.rect.center())
        else {
            return false;
        };
        self.click_pos(pos);
        true
    }

    pub fn click_recorded(&mut self, key: &str) -> bool {
        let Some(pos) = self
            .last_rects
            .iter()
            .rev()
            .find(|record| record.key == key)
            .map(|record| record.rect.center())
        else {
            return false;
        };
        self.click_pos(pos);
        true
    }

    fn click_pos(&mut self, pos: egui::Pos2) {
        self.run_events(vec![egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            self.run_events(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::default(),
                },
            ]);
        }
        self.step();
    }

    fn run_events(&mut self, events: Vec<egui::Event>) {
        self.time += 0.05;
        let raw = egui::RawInput {
            time: Some(self.time),
            screen_rect: Some(Rect::from_min_size(
                pos2(0.0, 0.0),
                vec2(self.width, self.height),
            )),
            events,
            ..Default::default()
        };
        let palette = crate::theme::apply(
            &self.ctx,
            if self.dark {
                crate::model::ThemeSetting::Dark
            } else {
                crate::model::ThemeSetting::Light
            },
        );
        let mut tab = self.tab;
        let mut actions = MonitorRenderActions::default();
        let width = self.width;
        let host_id = self.host_id.as_str();
        let host_name = self.host_name.as_str();
        let config_visible = self.config_visible;
        let refresh_in_flight = self.refresh_in_flight;
        let view = &mut self.view;
        let ctx = &self.ctx;
        let output = ctx.run(raw, |ctx| {
            egui::SidePanel::right("gate_ui_monitor_h5_panel")
                .exact_width(width)
                .resizable(false)
                .frame(egui::Frame::new().fill(palette.panel))
                .show(ctx, |ui| {
                    let rect = ui.max_rect();
                    ui.painter().rect_filled(rect, 0.0, palette.panel);
                    ui.painter().vline(
                        rect.left() + 0.5,
                        rect.y_range(),
                        Stroke::new(1.0, palette.line),
                    );
                    render_monitor_panel_core(
                        ui,
                        &palette,
                        host_id,
                        host_name,
                        view,
                        &mut tab,
                        config_visible,
                        refresh_in_flight,
                        &mut actions,
                    );
                });
        });
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            if let egui::Shape::Text(text_shape) = &clipped.shape {
                let rect = text_shape.visual_bounding_rect();
                if rect.intersects(clipped.clip_rect) {
                    let color = text_shape
                        .override_text_color
                        .or_else(|| {
                            text_shape
                                .galley
                                .job
                                .sections
                                .first()
                                .map(|section| section.format.color)
                        })
                        .unwrap_or(text_shape.fallback_color);
                    texts.push(GateUiMonitorH5Text {
                        text: text_shape.galley.text().to_owned(),
                        rect,
                        color,
                    });
                }
            }
        }
        self.last_texts = texts;
        self.last_shapes = output.shapes;
        self.last_rects = super::widgets::ui_rects(&self.ctx);
        if actions.refresh {
            self.refresh_count += 1;
        }
        if actions.collapse {
            self.collapse_count += 1;
        }
        if actions.docker_stats {
            self.docker_stats_count += 1;
        }
        if tab != self.tab {
            self.tab = tab;
            self.tab_changes += 1;
        }
    }

    pub fn texts(&self) -> &[GateUiMonitorH5Text] {
        &self.last_texts
    }

    pub fn has_text(&self, needle: &str) -> bool {
        self.last_texts
            .iter()
            .any(|item| item.text.contains(needle))
    }

    pub fn count_text_exact(&self, exact: &str) -> usize {
        self.last_texts
            .iter()
            .filter(|item| item.text == exact)
            .count()
    }

    pub fn count_text(&self, needle: &str) -> usize {
        self.last_texts
            .iter()
            .filter(|item| item.text.contains(needle))
            .count()
    }

    pub fn text_exact(&self, exact: &str) -> Option<&GateUiMonitorH5Text> {
        self.last_texts.iter().find(|item| item.text == exact)
    }

    pub fn recorded(&self, key: &str) -> Vec<Rect> {
        self.last_rects
            .iter()
            .filter(|record| record.key == key)
            .map(|record| record.rect)
            .collect()
    }

    pub fn rects(&self) -> &[UiRectRecord] {
        &self.last_rects
    }

    pub fn shapes(&self) -> &[egui::epaint::ClippedShape] {
        &self.last_shapes
    }

    pub fn palette(&self) -> Palette {
        if self.dark {
            Palette::dark()
        } else {
            Palette::light()
        }
    }
}

impl TermPierApp {
    #[doc(hidden)]
    pub fn gate_ui_monitor_h5(dark: bool) -> GateUiMonitorH5 {
        GateUiMonitorH5::new_h5(dark)
    }
}

#[cfg(test)]
mod monitor_signal_modal_tests {
    use super::*;
    use egui::Pos2;

    #[test]
    fn monitor_signal_footer_is_56_and_scrim_is_single_for_term_and_kill() {
        use crate::app::widgets::recorded_rect;
        use crate::cli::{CliOptions, RunConfig};
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let run = RunConfig::from_options(&CliOptions {
            demo: false,
            data_dir: Some(dir.path().into()),
            ..Default::default()
        });
        let mut app =
            TermPierApp::new(&eframe::CreationContext::_new_kittest(ctx.clone()), run).unwrap();
        let p = Palette::light();
        for (action, label) in [
            (ProcessSignalAction::Term, "TERM"),
            (ProcessSignalAction::Kill, "KILL"),
        ] {
            let mut dialog = ProcessSignalDialogUi {
                host_id: "fixture".into(),
                host_label: "fixture".into(),
                generation: 1,
                identity: ProcessIdentity {
                    pid: 12,
                    uid: 1000,
                    start_ticks: 12,
                    boot_id: "boot".into(),
                },
                process_name: "worker".into(),
                args: "worker --serve".into(),
                action,
                error: None,
                confirmation: None,
                return_focus: None,
            };
            let binding = TermPierApp::monitor_signal_binding(&dialog).unwrap();
            let token = app.confirm_gate.open(
                binding.action.clone(),
                binding.target.clone(),
                binding.generation,
                binding.version,
            );
            dialog.confirmation = Some(token);
            app.real_ssh.monitor_signal_dialog = Some(dialog);
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(960.0, 720.0))),
                    ..Default::default()
                },
                |ctx| {
                    app.show_modal(ctx, &p);
                    app.show_real_ssh_overlays(ctx, &p);
                },
            );
            let footer = recorded_rect(&ctx, "monitor.signal.footer")
                .unwrap_or_else(|| panic!("{label} footer missing"));
            assert!(
                (footer.height() - crate::app::widgets::DIALOG_FOOTER_HEIGHT).abs() <= 0.5,
                "{label} footer must be exactly 56px, got {footer:?}"
            );
            let submit = recorded_rect(&ctx, "monitor.signal.confirm").unwrap();
            let cancel = recorded_rect(&ctx, "monitor.signal.cancel").unwrap();
            assert!(footer.contains_rect(submit) && footer.contains_rect(cancel));
            let screen = Rect::from_min_size(Pos2::ZERO, vec2(960.0, 720.0));
            let scrims = out
                .shapes
                .iter()
                .filter(|cs| {
                    matches!(
                        &cs.shape,
                        egui::Shape::Rect(rect)
                            if rect.fill == p.scrim && rect.rect.width() >= screen.width() - 1.0
                                && rect.rect.height() >= screen.height() - 1.0
                    )
                })
                .count();
            assert_eq!(scrims, 1, "{label} must paint exactly one modal scrim");
            app.real_ssh.monitor_signal_dialog = None;
        }
    }
}
