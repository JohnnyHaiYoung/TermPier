//! B04b transfer/clipboard UI state, confirmation/conflict modals and
//! in-panel task progress/controls. All network/file IO stays in the worker.

use super::real_ops::{sftp_actions, sftp_body, sftp_window};
use super::widgets::{danger_button, dialog_footer, dialog_title_bar, secondary_button};
use super::*;
use crate::m1::errors::{
    sanitize_text, ConfirmBinding, ConfirmToken, OperationState, SubmissionDecision,
};
use crate::m1::ids::ConnectionGeneration;
use crate::m1::task_ownership::{BackgroundOperationKind, OperationCancelOutcome, OperationKey};
use crate::sftp_transfer::{
    SftpConflictResolution, SftpTransferKind, SftpTransferPhase, SftpTransferResult,
    SftpTransferSummary,
};
use crate::ssh::{SshCommand, SshEvent, SshStatus};
use crate::theme::{font_bold, font_mono, font_ui, Palette};
use egui::{RichText, Ui};

#[derive(Clone)]
pub(super) struct RemoteClipboardUi {
    pub host_id: String,
    pub paths: Vec<String>,
    pub cut: bool,
}

#[derive(Clone)]
pub(super) enum TransferDialogAction {
    Upload {
        remote_dir: String,
    },
    Download {
        remote_path: String,
    },
    ConfirmClipboard {
        paths: Vec<String>,
        cut: bool,
    },
    Paste {
        sources: Vec<String>,
        cut: bool,
        dest_dir: String,
    },
}

#[derive(Clone)]
pub(super) struct TransferDialogUi {
    pub host_id: String,
    pub generation: u64,
    pub host_label: String,
    pub action: TransferDialogAction,
    pub local_input: String,
    pub error: Option<String>,
}

#[derive(Clone)]
pub(super) struct TransferConflictUi {
    pub host_id: String,
    pub host_label: String,
    pub generation: u64,
    pub transfer_id: u64,
    pub name: String,
    pub source_path: String,
    pub target_path: String,
    pub target_is_local: bool,
    pub size: Option<u64>,
    /// One-shot confirmation token for overwriting this exact conflict target.
    pub confirmation: Option<ConfirmToken>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TransferTaskState {
    Queued,
    Running,
    Paused,
    Verifying,
    WaitingConflict,
    Completed,
    Failed,
    Cancelled,
}

impl TransferTaskState {
    fn label(self) -> &'static str {
        match self {
            TransferTaskState::Queued => "排队中",
            TransferTaskState::Running => "传输中",
            TransferTaskState::Paused => "已暂停",
            TransferTaskState::Verifying => "校验中",
            TransferTaskState::WaitingConflict => "等待冲突决定",
            TransferTaskState::Completed => "已完成",
            TransferTaskState::Failed => "失败",
            TransferTaskState::Cancelled => "已取消",
        }
    }
    fn is_active(self) -> bool {
        matches!(
            self,
            TransferTaskState::Queued
                | TransferTaskState::Running
                | TransferTaskState::Paused
                | TransferTaskState::Verifying
                | TransferTaskState::WaitingConflict
        )
    }
    fn from_phase(phase: SftpTransferPhase) -> Self {
        match phase {
            SftpTransferPhase::Running => TransferTaskState::Running,
            SftpTransferPhase::Paused => TransferTaskState::Paused,
            SftpTransferPhase::Verifying => TransferTaskState::Verifying,
            SftpTransferPhase::WaitingConflict => TransferTaskState::WaitingConflict,
        }
    }
}

#[derive(Clone)]
pub(super) struct TransferTaskUi {
    pub id: u64,
    pub host_id: String,
    pub generation: u64,
    pub kind_label: String,
    pub state: TransferTaskState,
    pub bytes_done: u64,
    pub total_bytes: u64,
    pub speed_bps: u64,
    pub eta_secs: Option<u64>,
    pub message: String,
    pub failures: Vec<String>,
    pub warnings: Vec<String>,
    pub skipped: usize,
}

fn fmt_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn apply_summary(task: &mut TransferTaskUi, summary: &SftpTransferSummary) {
    task.message = summary.message.clone();
    task.failures = summary.failures.clone();
    task.warnings = summary.warnings.clone();
    task.skipped = summary.skipped;
    task.bytes_done = summary.bytes;
}

impl TermPierApp {
    pub(super) fn real_transfer_host_label(&self, host_id: &str) -> String {
        if let Some(ws) = self.real_ssh.workspaces.get(host_id) {
            format!(
                "{}（{}@{}:{}）",
                ws.display_name, ws.username, ws.host, ws.port
            )
        } else {
            host_id.to_string()
        }
    }

    fn real_transfer_workspace(&self, host_id: &str) -> Option<(u64, String)> {
        self.real_ssh
            .workspaces
            .get(host_id)
            .map(|ws| (ws.generation, self.real_transfer_host_label(host_id)))
    }

    fn real_transfer_start(&mut self, host_id: &str, kind: SftpTransferKind) -> bool {
        let Some((generation, _)) = self.real_transfer_workspace(host_id) else {
            self.set_notice(NoticeKind::Warn, "SSH 工作区不存在，无法开始传输。");
            return false;
        };
        if !matches!(
            self.real_ssh.workspaces.get(host_id).map(|ws| &ws.status),
            Some(SshStatus::Connected)
        ) {
            self.set_notice(
                NoticeKind::Warn,
                "SSH 当前未连接；请先重连并打开 SFTP 浏览后再传输。",
            );
            return false;
        }
        let transfer_id = self.next_ssh_request_id();
        let sent = self.real_ssh.worker.as_ref().is_some_and(|worker| {
            worker.send(SshCommand::SftpTransferStart {
                host_id: host_id.to_string(),
                generation,
                transfer_id,
                kind,
            })
        });
        if sent {
            if let Some(key) = OperationKey::request(host_id, generation, transfer_id) {
                self.runtime.operation_ledger_mut().begin(
                    key,
                    BackgroundOperationKind::SftpTransfer,
                    None,
                );
            }
        }
        sent
    }

    pub(super) fn real_transfer_open_upload(&mut self, host_id: &str, remote_dir: &str) {
        if remote_dir.trim().is_empty() {
            self.set_notice(NoticeKind::Warn, "请先进入远端目标目录后再上传。");
            return;
        }
        let host_label = self.real_transfer_host_label(host_id);
        let Some(ws) = self.real_ssh.workspaces.get(host_id) else {
            return;
        };
        self.real_ssh.transfer_dialog = Some(TransferDialogUi {
            generation: ws.generation,
            host_id: host_id.to_string(),
            host_label,
            action: TransferDialogAction::Upload {
                remote_dir: remote_dir.to_string(),
            },
            local_input: String::new(),
            error: None,
        });
    }

    pub(super) fn real_transfer_open_download(&mut self, host_id: &str, remote_path: &str) {
        let host_label = self.real_transfer_host_label(host_id);
        let Some(ws) = self.real_ssh.workspaces.get(host_id) else {
            return;
        };
        self.real_ssh.transfer_dialog = Some(TransferDialogUi {
            generation: ws.generation,
            host_id: host_id.to_string(),
            host_label,
            action: TransferDialogAction::Download {
                remote_path: remote_path.to_string(),
            },
            local_input: String::new(),
            error: None,
        });
    }

    pub(super) fn real_transfer_open_clipboard(
        &mut self,
        host_id: &str,
        paths: Vec<String>,
        cut: bool,
    ) {
        if paths.is_empty() {
            self.set_notice(NoticeKind::Warn, "没有可复制/剪切的远端条目。");
            return;
        }
        let host_label = self.real_transfer_host_label(host_id);
        let Some(ws) = self.real_ssh.workspaces.get(host_id) else {
            return;
        };
        self.real_ssh.transfer_dialog = Some(TransferDialogUi {
            generation: ws.generation,
            host_id: host_id.to_string(),
            host_label,
            action: TransferDialogAction::ConfirmClipboard { paths, cut },
            local_input: String::new(),
            error: None,
        });
    }

    pub(super) fn real_transfer_open_paste(&mut self, host_id: &str) {
        let Some(clipboard) = self.real_ssh.remote_clipboard.clone() else {
            self.set_notice(
                NoticeKind::Info,
                "远端剪贴板为空：请先在文件菜单中复制或剪切条目。",
            );
            return;
        };
        if clipboard.host_id != host_id {
            self.set_notice(
                NoticeKind::Warn,
                "远端剪贴板属于其他主机工作区；本轮仅支持同一主机工作区内剪切/复制粘贴。",
            );
            return;
        }
        let Some(dest_dir) = self
            .real_ssh
            .sftp
            .get(host_id)
            .and_then(|state| state.current_path.clone())
        else {
            self.set_notice(
                NoticeKind::Warn,
                "请先打开并加载 SFTP 浏览，再粘贴到当前目录。",
            );
            return;
        };
        let host_label = self.real_transfer_host_label(host_id);
        let Some(ws) = self.real_ssh.workspaces.get(host_id) else {
            return;
        };
        self.real_ssh.transfer_dialog = Some(TransferDialogUi {
            generation: ws.generation,
            host_id: host_id.to_string(),
            host_label,
            action: TransferDialogAction::Paste {
                sources: clipboard.paths,
                cut: clipboard.cut,
                dest_dir,
            },
            local_input: String::new(),
            error: None,
        });
    }

    pub(super) fn real_transfer_pause(&mut self, transfer_id: u64, paused: bool) {
        let Some(task) = self.real_ssh.transfers.iter().find(|t| t.id == transfer_id) else {
            return;
        };
        let host_id = task.host_id.clone();
        let generation = task.generation;
        if let Some(worker) = self.real_ssh.worker.as_ref() {
            let _ = worker.send(SshCommand::SftpTransferPause {
                host_id,
                generation,
                transfer_id,
                paused,
            });
        }
    }

    pub(super) fn real_transfer_cancel(&mut self, transfer_id: u64) {
        let Some(task) = self.real_ssh.transfers.iter().find(|t| t.id == transfer_id) else {
            return;
        };
        let host_id = task.host_id.clone();
        let generation = task.generation;
        if let Some(key) = OperationKey::request(&host_id, generation, transfer_id) {
            if let Some(operation_id) = self
                .runtime
                .operation_ledger()
                .active_request_id(&key, BackgroundOperationKind::SftpTransfer)
            {
                if matches!(
                    self.cancel_background_operation(&operation_id),
                    OperationCancelOutcome::Cancelled
                ) {
                    return;
                }
            }
        }
        if let Some(worker) = self.real_ssh.worker.as_ref() {
            let _ = worker.send(SshCommand::SftpTransferCancel {
                host_id,
                generation,
                transfer_id,
            });
        }
    }

    /// Bind a transfer-conflict overwrite to the host/generation/transfer id,
    /// source and target (local vs remote) plus the conflict metadata.
    fn transfer_conflict_overwrite_binding(
        conflict: &TransferConflictUi,
    ) -> Option<ConfirmBinding> {
        let generation = ConnectionGeneration::new(conflict.generation).ok()?;
        use sha2::{Digest, Sha256};
        let material = format!(
            "sftp.transfer.overwrite|{}|{}|{}|{}|{}|{}|{}|{:?}",
            conflict.host_id,
            conflict.generation,
            conflict.transfer_id,
            conflict.name,
            conflict.source_path,
            conflict.target_path,
            conflict.target_is_local,
            conflict.size
        );
        let digest = Sha256::digest(material.as_bytes());
        let mut first = [0u8; 8];
        first.copy_from_slice(&digest[..8]);
        let version = u64::from_be_bytes(first);
        Some(ConfirmBinding::new(
            "sftp.transfer.overwrite",
            format!(
                "transfer.overwrite:{}:{}:{}:{}:{}",
                conflict.host_id,
                conflict.generation,
                conflict.transfer_id,
                conflict.target_is_local,
                conflict.target_path
            ),
            generation,
            version,
        ))
    }

    /// Binding of the current transfer-conflict overwrite confirmation.
    pub fn pending_transfer_conflict_binding(&self) -> Option<ConfirmBinding> {
        Self::transfer_conflict_overwrite_binding(self.real_ssh.transfer_conflicts.first()?)
    }

    /// SubmissionGate state for a transfer-conflict overwrite binding.
    pub fn transfer_conflict_submission_state(
        &self,
        binding: &ConfirmBinding,
    ) -> Option<OperationState> {
        self.submission_gate.state_for(binding)
    }

    pub(super) fn real_transfer_decide(
        &mut self,
        transfer_id: u64,
        resolution: SftpConflictResolution,
    ) -> bool {
        let active = self.runtime.operation_ledger().iter().any(|operation| {
            operation.kind == BackgroundOperationKind::SftpTransfer
                && operation.is_active()
                && operation
                    .request_id
                    .is_some_and(|request| request.get() == transfer_id)
        });
        if !active {
            return false;
        }
        if let Some(worker) = self.real_ssh.worker.as_ref() {
            return worker.send(SshCommand::SftpConflictDecision {
                transfer_id,
                resolution,
            });
        }
        false
    }

    pub(super) fn real_transfer_on_event(&mut self, event: SshEvent) {
        match event {
            SshEvent::SftpTransferQueued {
                host_id,
                generation,
                transfer_id,
                kind_label,
                position,
            } => {
                let Some((gen, _)) = self.real_transfer_workspace(&host_id) else {
                    return;
                };
                if gen != generation {
                    return;
                }
                if let Some(task) = self
                    .real_ssh
                    .transfers
                    .iter_mut()
                    .rev()
                    .find(|t| t.id == transfer_id && t.host_id == host_id)
                {
                    task.state = TransferTaskState::Queued;
                    task.kind_label = kind_label;
                    task.message = format!("排队中（第 {position} 位）；最多同时执行 2 个传输任务");
                    return;
                }
                self.real_ssh.transfers.push(TransferTaskUi {
                    id: transfer_id,
                    host_id,
                    generation,
                    kind_label,
                    state: TransferTaskState::Queued,
                    bytes_done: 0,
                    total_bytes: 0,
                    speed_bps: 0,
                    eta_secs: None,
                    message: format!("排队中（第 {position} 位）；最多同时执行 2 个传输任务"),
                    failures: Vec::new(),
                    warnings: Vec::new(),
                    skipped: 0,
                });
            }
            SshEvent::SftpTransferStarted {
                host_id,
                generation,
                transfer_id,
                kind_label,
            } => {
                let Some((gen, _)) = self.real_transfer_workspace(&host_id) else {
                    return;
                };
                if gen != generation {
                    return;
                }
                if let Some(task) = self
                    .real_ssh
                    .transfers
                    .iter_mut()
                    .rev()
                    .find(|t| t.id == transfer_id && t.host_id == host_id)
                {
                    task.state = TransferTaskState::Running;
                    task.kind_label = kind_label;
                    task.message = "传输中…".to_string();
                } else {
                    self.real_ssh.transfers.push(TransferTaskUi {
                        id: transfer_id,
                        host_id,
                        generation,
                        kind_label,
                        state: TransferTaskState::Running,
                        bytes_done: 0,
                        total_bytes: 0,
                        speed_bps: 0,
                        eta_secs: None,
                        message: "传输中…".to_string(),
                        failures: Vec::new(),
                        warnings: Vec::new(),
                        skipped: 0,
                    });
                }
            }
            SshEvent::SftpTransferProgress {
                host_id,
                generation,
                transfer_id,
                bytes_done,
                total_bytes,
                speed_bps,
                eta_secs,
                phase,
            } => {
                let Some((gen, _)) = self.real_transfer_workspace(&host_id) else {
                    return;
                };
                if gen != generation {
                    return;
                }
                if let Some(task) = self
                    .real_ssh
                    .transfers
                    .iter_mut()
                    .rev()
                    .find(|t| t.id == transfer_id && t.host_id == host_id)
                {
                    task.bytes_done = bytes_done;
                    task.total_bytes = total_bytes;
                    task.speed_bps = speed_bps;
                    task.eta_secs = eta_secs;
                    task.state = TransferTaskState::from_phase(phase);
                }
            }
            SshEvent::SftpTransferConflict {
                host_id,
                generation,
                transfer_id,
                name,
                source_path,
                target_path,
                target_is_local,
                size,
            } => {
                let Some((gen, host_label)) = self.real_transfer_workspace(&host_id) else {
                    return;
                };
                if gen != generation {
                    return;
                }
                if let Some(task) = self
                    .real_ssh
                    .transfers
                    .iter_mut()
                    .rev()
                    .find(|t| t.id == transfer_id && t.host_id == host_id)
                {
                    task.state = TransferTaskState::WaitingConflict;
                    task.message = format!("等待同名冲突决定：{target_path}");
                }
                if !self
                    .real_ssh
                    .transfer_conflicts
                    .iter()
                    .any(|c| c.transfer_id == transfer_id && c.target_path == target_path)
                {
                    let mut conflict = TransferConflictUi {
                        host_id,
                        host_label,
                        generation,
                        transfer_id,
                        name,
                        source_path,
                        target_path,
                        target_is_local,
                        size,
                        confirmation: None,
                    };
                    conflict.confirmation = Self::transfer_conflict_overwrite_binding(&conflict)
                        .map(|binding| {
                            self.confirm_gate.open(
                                binding.action,
                                binding.target,
                                binding.generation,
                                binding.version,
                            )
                        });
                    self.real_ssh.transfer_conflicts.push(conflict);
                }
            }
            SshEvent::SftpTransferFinished {
                host_id,
                generation,
                transfer_id,
                kind_label,
                result,
            } => {
                let Some((gen, _)) = self.real_transfer_workspace(&host_id) else {
                    return;
                };
                if gen != generation {
                    return;
                }
                if let Some(key) = OperationKey::request(&host_id, generation, transfer_id) {
                    let ledger = self.runtime.operation_ledger_mut();
                    match &result {
                        SftpTransferResult::Completed(_) => {
                            ledger.finish_request(
                                &key,
                                BackgroundOperationKind::SftpTransfer,
                                true,
                            );
                        }
                        SftpTransferResult::Failed(_) => {
                            ledger.finish_request(
                                &key,
                                BackgroundOperationKind::SftpTransfer,
                                false,
                            );
                        }
                        SftpTransferResult::Cancelled(_) => {
                            ledger.cancel_request(&key, BackgroundOperationKind::SftpTransfer);
                        }
                    }
                }
                let removed_tokens: Vec<ConfirmToken> = self
                    .real_ssh
                    .transfer_conflicts
                    .iter()
                    .filter(|c| c.transfer_id == transfer_id)
                    .filter_map(|c| c.confirmation.clone())
                    .collect();
                for token in removed_tokens {
                    self.confirm_gate.cancel(&token);
                }
                self.real_ssh
                    .transfer_conflicts
                    .retain(|c| c.transfer_id != transfer_id);
                let (state, summary) = match &result {
                    SftpTransferResult::Completed(s) => (TransferTaskState::Completed, s),
                    SftpTransferResult::Failed(s) => (TransferTaskState::Failed, s),
                    SftpTransferResult::Cancelled(s) => (TransferTaskState::Cancelled, s),
                };
                if let Some(task) = self
                    .real_ssh
                    .transfers
                    .iter_mut()
                    .rev()
                    .find(|t| t.id == transfer_id && t.host_id == host_id)
                {
                    task.state = state;
                    task.kind_label = kind_label;
                    apply_summary(task, summary);
                } else {
                    let mut task = TransferTaskUi {
                        id: transfer_id,
                        host_id,
                        generation,
                        kind_label,
                        state,
                        bytes_done: 0,
                        total_bytes: 0,
                        speed_bps: 0,
                        eta_secs: None,
                        message: String::new(),
                        failures: Vec::new(),
                        warnings: Vec::new(),
                        skipped: 0,
                    };
                    apply_summary(&mut task, summary);
                    self.real_ssh.transfers.push(task);
                }
                let notice = match state {
                    TransferTaskState::Completed => NoticeKind::Success,
                    TransferTaskState::Failed => NoticeKind::Warn,
                    _ => NoticeKind::Info,
                };
                self.set_notice(notice, summary.message.clone());
            }
            _ => {}
        }
    }

    pub(super) fn real_transfer_on_unavailable(&mut self, host_id: &str, reason: &str) {
        for task in self
            .real_ssh
            .transfers
            .iter_mut()
            .filter(|t| t.host_id == host_id)
        {
            if task.state.is_active() {
                task.state = TransferTaskState::Failed;
                task.message = format!("传输中断：{reason}；未完成的目标不会被当作完整文件");
            }
        }
        let removed_tokens: Vec<ConfirmToken> = self
            .real_ssh
            .transfer_conflicts
            .iter()
            .filter(|c| c.host_id == host_id)
            .filter_map(|c| c.confirmation.clone())
            .collect();
        for token in removed_tokens {
            self.confirm_gate.cancel(&token);
        }
        self.real_ssh
            .transfer_conflicts
            .retain(|c| c.host_id != host_id);
    }

    /// Compact in-panel task list with progress/speed/ETA and controls.
    pub(super) fn show_real_transfer_tasks(&mut self, ui: &mut Ui, p: &Palette, host_id: &str) {
        let tasks: Vec<TransferTaskUi> = self
            .real_ssh
            .transfers
            .iter()
            .filter(|t| t.host_id == host_id)
            .cloned()
            .collect();
        if tasks.is_empty() {
            return;
        }
        ui.add_space(4.0);
        for task in tasks {
            let mut pause_request: Option<bool> = None;
            let mut cancel_request = false;
            let mut dismiss_request = false;
            egui::Frame::new()
                .fill(p.surface)
                .stroke(egui::Stroke::new(1.0, p.border))
                .corner_radius(egui::CornerRadius::same(6))
                .inner_margin(egui::Margin::symmetric(8, 5))
                .show(ui, |ui| {
                    ui.set_width((ui.available_width() - 6.0).max(80.0));
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(format!("{} · {}", task.kind_label, task.state.label()))
                                .font(font_bold(11.4))
                                .color(if task.state == TransferTaskState::Failed {
                                    p.danger
                                } else {
                                    p.text
                                }),
                        );
                        ui.label(
                            RichText::new(format!("#{}", task.id))
                                .font(font_mono(10.2))
                                .color(p.text_faint),
                        );
                    });
                    let fraction = if task.total_bytes > 0 {
                        (task.bytes_done as f32 / task.total_bytes as f32).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    ui.add(
                        egui::ProgressBar::new(fraction)
                            .desired_width(ui.available_width().max(60.0))
                            .show_percentage(),
                    );
                    let total_text = if task.total_bytes > 0 {
                        fmt_bytes(task.total_bytes)
                    } else {
                        "大小待统计".to_string()
                    };
                    let eta_text = task
                        .eta_secs
                        .map(|s| format!(" · 剩余约 {s}s"))
                        .unwrap_or_default();
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!(
                                "{} / {} · {}/s{}",
                                fmt_bytes(task.bytes_done),
                                total_text,
                                fmt_bytes(task.speed_bps),
                                eta_text
                            ))
                            .font(font_ui(10.5))
                            .color(p.text_muted),
                        )
                        .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                    if !task.message.is_empty() {
                        ui.add(
                            egui::Label::new(
                                RichText::new(sanitize_text(&task.message))
                                    .font(font_ui(10.8))
                                    .color(p.text_muted),
                            )
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                    }
                    for failure in task.failures.iter().take(4) {
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!("失败：{}", sanitize_text(failure)))
                                    .font(font_ui(10.4))
                                    .color(p.danger),
                            )
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                    }
                    for warning in task.warnings.iter().take(2) {
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!("提示：{}", sanitize_text(warning)))
                                    .font(font_ui(10.2))
                                    .color(p.warn),
                            )
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                    }
                    ui.horizontal_wrapped(|ui| {
                        if task.state.is_active() {
                            match task.state {
                                TransferTaskState::Paused => {
                                    if ui.button("继续").clicked() {
                                        pause_request = Some(false);
                                    }
                                }
                                TransferTaskState::Running
                                | TransferTaskState::Verifying
                                | TransferTaskState::WaitingConflict => {
                                    if ui.button("暂停").clicked() {
                                        pause_request = Some(true);
                                    }
                                }
                                _ => {}
                            }
                            if ui.button("取消").clicked() {
                                cancel_request = true;
                            }
                        } else if ui.button("清除记录").clicked() {
                            dismiss_request = true;
                        }
                    });
                });
            if let Some(paused) = pause_request {
                self.real_transfer_pause(task.id, paused);
            }
            if cancel_request {
                self.real_transfer_cancel(task.id);
            }
            if dismiss_request {
                self.real_ssh.transfers.retain(|t| t.id != task.id);
            }
        }
    }

    fn real_transfer_modal_title(action: &TransferDialogAction) -> &'static str {
        match action {
            TransferDialogAction::Upload { .. } => "上传确认",
            TransferDialogAction::Download { .. } => "下载确认",
            TransferDialogAction::ConfirmClipboard { cut: false, .. } => "复制确认（远端）",
            TransferDialogAction::ConfirmClipboard { cut: true, .. } => "剪切确认（远端）",
            TransferDialogAction::Paste { cut: false, .. } => "粘贴确认（复制）",
            TransferDialogAction::Paste { cut: true, .. } => "粘贴确认（剪切）",
        }
    }

    pub(super) fn show_real_transfer_modals(&mut self, ctx: &egui::Context, p: &Palette) {
        if let Some(mut dialog) = self.real_ssh.transfer_dialog.take() {
            let title = Self::real_transfer_modal_title(&dialog.action);
            let mut cancel = false;
            let mut confirm = false;
            if self.active_workspace_host() != Some(dialog.host_id.as_str())
                || !self
                    .real_ssh
                    .workspaces
                    .get(&dialog.host_id)
                    .is_some_and(|ws| ws.generation == dialog.generation)
            {
                self.set_notice(NoticeKind::Warn, "传输确认已失效，未发送请求。");
                return;
            }
            sftp_window("tp_real_transfer_dialog",title,p).show(ctx,|ui|{
ui.set_width(520.0);
cancel=dialog_title_bar(ui,p,title);
sftp_body(ui,|ui|{
                    ui.label(
                        RichText::new(format!("主机：{}", dialog.host_label))
                            .font(font_ui(12.4))
                            .color(p.text),
                    );
                    let action = dialog.action.clone();
                    match &action {
                        TransferDialogAction::Upload { remote_dir } => {
                            ui.label(RichText::new(format!("远端目标目录：{remote_dir}")).font(font_mono(11.2)));
                            ui.label(RichText::new("本地源（文件或目录）：").font(font_ui(11.2)));
                            ui.add(
                                egui::TextEdit::singleline(&mut dialog.local_input)
                                    .hint_text("本地文件或目录路径")
                                    .desired_width(480.0),
                            );
                            ui.label(RichText::new("本地目录将递归上传；符号链接不跟随并会提示；逐文件原子写入并校验 SHA-256。").font(font_ui(10.6)).color(p.text_muted));
                        }
                        TransferDialogAction::Download { remote_path } => {
                            ui.label(RichText::new(format!("远端源：{remote_path}")).font(font_mono(11.2)));
                            ui.label(RichText::new("本地保存目录：").font(font_ui(11.2)));
                            ui.add(
                                egui::TextEdit::singleline(&mut dialog.local_input)
                                    .hint_text("本地保存目录路径")
                                    .desired_width(480.0),
                            );
                            ui.label(RichText::new("远端目录将递归下载；符号链接不跟随并会提示；逐文件临时文件校验后原子落盘。").font(font_ui(10.6)).color(p.text_muted));
                        }
                        TransferDialogAction::ConfirmClipboard { paths, cut } => {
                            ui.label(RichText::new(format!("操作：{}", if *cut { "远端剪切" } else { "远端复制" })).font(font_ui(11.5)));
                            for path in paths {
                                ui.add(egui::Label::new(RichText::new(format!("远端源：{path}")).font(font_mono(11.0))).wrap_mode(egui::TextWrapMode::Wrap));
                            }
                            ui.label(RichText::new("仅同一主机工作区内粘贴可用；粘贴时会再次列出目标路径并确认。").font(font_ui(10.6)).color(p.text_muted));
                        }
                        TransferDialogAction::Paste { sources, cut, dest_dir } => {
                            ui.label(RichText::new(format!("操作：{}", if *cut { "远端剪切" } else { "远端复制" })).font(font_ui(11.5)));
                            ui.label(RichText::new(format!("远端目标目录：{dest_dir}")).font(font_mono(11.2)));
                            for source in sources {
                                ui.add(egui::Label::new(RichText::new(format!("远端源：{source}")).font(font_mono(11.0))).wrap_mode(egui::TextWrapMode::Wrap));
                            }
                            ui.label(RichText::new("剪切优先同卷 RENAME；跨卷失败转复制+校验后删源，失败时保留原件。同名冲突逐项询问。").font(font_ui(10.6)).color(p.text_muted));
                        }
                    }
                    ui.label(RichText::new("同名目标不会被静默覆盖：将逐项询问 覆盖 / 改名保存 / 跳过。").font(font_ui(10.8)).color(p.warn));
                    if let Some(error) = dialog.error.clone() {
                        ui.add(
                            egui::Label::new(
                            RichText::new(sanitize_text(&error))
                                .font(font_ui(11.0))
                                .color(p.danger),
                        )
                                .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                    }
});
                        let confirm_label = match &dialog.action {
                            TransferDialogAction::Upload { .. } => "确认上传",
                            TransferDialogAction::Download { .. } => "确认下载",
                            TransferDialogAction::ConfirmClipboard { cut: false, .. } => "确认复制",
                            TransferDialogAction::ConfirmClipboard { cut: true, .. } => "确认剪切",
                            TransferDialogAction::Paste { cut: false, .. } => "确认粘贴",
                            TransferDialogAction::Paste { cut: true, .. } => "确认粘贴",
                        };
let (dismiss,submit)=dialog_footer(ui,p,confirm_label,matches!(dialog.action,TransferDialogAction::Paste{cut:true,..}));cancel|=dismiss;confirm=submit;
                });
            if cancel {
                self.restore_sftp_focus(&dialog.host_id);
                return;
            }
            if confirm {
                let action = dialog.action.clone();
                let host_id = dialog.host_id.clone();
                match action {
                    TransferDialogAction::Upload { remote_dir } => {
                        let path = dialog.local_input.trim().to_string();
                        if path.is_empty() {
                            dialog.error = Some("请输入本地文件或目录路径。".to_string());
                        } else if self.real_transfer_start(
                            &host_id,
                            SftpTransferKind::Upload {
                                local_path: path,
                                remote_dir,
                            },
                        ) {
                            self.restore_sftp_focus(&dialog.host_id);
                            return;
                        } else {
                            dialog.error =
                                Some("无法开始上传：SSH 未连接或工作区不可用。".to_string());
                        }
                    }
                    TransferDialogAction::Download { remote_path } => {
                        let dir = dialog.local_input.trim().to_string();
                        if dir.is_empty() {
                            dialog.error = Some("请输入本地保存目录路径。".to_string());
                        } else if self.real_transfer_start(
                            &host_id,
                            SftpTransferKind::Download {
                                remote_path,
                                local_dir: dir,
                            },
                        ) {
                            self.restore_sftp_focus(&dialog.host_id);
                            return;
                        } else {
                            dialog.error =
                                Some("无法开始下载：SSH 未连接或工作区不可用。".to_string());
                        }
                    }
                    TransferDialogAction::ConfirmClipboard { paths, cut } => {
                        self.real_ssh.remote_clipboard = Some(RemoteClipboardUi {
                            host_id,
                            paths: paths.clone(),
                            cut,
                        });
                        self.set_notice(
                            NoticeKind::Info,
                            format!(
                                "已{}到远端剪贴板：{}；请进入目标目录后执行粘贴并确认。",
                                if cut { "剪切" } else { "复制" },
                                paths.join("、")
                            ),
                        );
                        self.restore_sftp_focus(&dialog.host_id);
                        return;
                    }
                    TransferDialogAction::Paste {
                        sources,
                        cut,
                        dest_dir,
                    } => {
                        let kind = if cut {
                            SftpTransferKind::RemoteCut { sources, dest_dir }
                        } else {
                            SftpTransferKind::RemoteCopy { sources, dest_dir }
                        };
                        if self.real_transfer_start(&host_id, kind) {
                            self.restore_sftp_focus(&dialog.host_id);
                            return;
                        } else {
                            dialog.error =
                                Some("无法开始粘贴：SSH 未连接或工作区不可用。".to_string());
                        }
                    }
                }
            }
            self.real_ssh.transfer_dialog = Some(dialog);
            return;
        }

        if let Some(mut conflict) = self.real_ssh.transfer_conflicts.first().cloned() {
            let mut decision: Option<SftpConflictResolution> = None;
            sftp_window("tp_real_transfer_conflict","同名冲突",p).show(ctx,|ui|{
ui.set_width(540.0);
let close=dialog_title_bar(ui,p,"同名冲突");
sftp_body(ui,|ui|{
                    ui.label(RichText::new(format!("主机：{}", conflict.host_label)).font(font_ui(12.4)));
                    ui.label(RichText::new(format!("来源：{}", conflict.source_path)).font(font_mono(11.0)).color(p.text_muted));
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!(
                                "{}目标已存在：{}",
                                if conflict.target_is_local { "本地" } else { "远端" },
                                conflict.target_path
                            ))
                            .font(font_mono(11.4)),
                        )
                        .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                    if let Some(size) = conflict.size {
                        ui.label(RichText::new(format!("目标名称：{} · 现有大小约 {}", conflict.name, fmt_bytes(size))).font(font_ui(11.0)).color(p.text_muted));
                    }
                    ui.label(RichText::new("不会静默覆盖：请选择 覆盖 / 改名保存 / 跳过（跳过会在任务摘要中记录）。").font(font_ui(11.0)).color(p.warn));
});
sftp_actions(ui,p,|ui|{
                        if danger_button(ui,p,"覆盖").clicked() {
                            decision = Some(SftpConflictResolution::Overwrite);
                        }
                        if secondary_button(ui,p,"改名保存").clicked() {
                            decision = Some(SftpConflictResolution::Rename);
                        }
                        if close || secondary_button(ui,p,"跳过").clicked() {
                            decision = Some(SftpConflictResolution::Skip);
                        }
                    });
                });
            if let Some(decision) = decision {
                let host_id = conflict.host_id.clone();
                if matches!(decision, SftpConflictResolution::Overwrite) {
                    let binding = Self::transfer_conflict_overwrite_binding(&conflict);
                    let token = conflict.confirmation.clone();
                    let mut keep_conflict = false;
                    match (binding, token) {
                        (Some(binding), Some(token)) => {
                            match self.confirm_gate.validate(&token, &binding) {
                                Ok(()) => match self.submission_gate.begin(&binding) {
                                    SubmissionDecision::Started(operation_id) => {
                                        if self.real_transfer_decide(
                                            conflict.transfer_id,
                                            SftpConflictResolution::Overwrite,
                                        ) {
                                            let _ =
                                                self.submission_gate.settle_success(&operation_id);
                                            self.confirm_gate.cancel(&token);
                                        } else {
                                            let _ = self.submission_gate.settle_failure(
                                                &operation_id,
                                                ErrorCategory::ConfigError,
                                            );
                                            self.confirm_gate.cancel(&token);
                                            conflict.confirmation =
                                                Self::transfer_conflict_overwrite_binding(
                                                    &conflict,
                                                )
                                                .map(|binding| {
                                                    self.confirm_gate.open(
                                                        binding.action,
                                                        binding.target,
                                                        binding.generation,
                                                        binding.version,
                                                    )
                                                });
                                            self.set_notice(
                                                NoticeKind::Warn,
                                                "无法发送覆盖决定：SSH worker 不可用。".to_string(),
                                            );
                                            keep_conflict = true;
                                        }
                                    }
                                    _ => {
                                        self.confirm_gate.cancel(&token);
                                        conflict.confirmation = None;
                                        self.set_notice(
                                            NoticeKind::Warn,
                                            "该覆盖决定已提交或结果未确认，本次不会重复发送；请选择改名保存/跳过，或等待传输结果。"
                                                .to_string(),
                                        );
                                        keep_conflict = true;
                                    }
                                },
                                Err(_) => {
                                    self.confirm_gate.cancel(&token);
                                    conflict.confirmation = None;
                                    self.set_notice(
                                        NoticeKind::Warn,
                                        "覆盖决定确认已失效（目标/版本/连接代际变化），未发送任何覆盖；请重新处理冲突。"
                                            .to_string(),
                                    );
                                    keep_conflict = true;
                                }
                            }
                        }
                        _ => {
                            if let Some(token) = &conflict.confirmation {
                                self.confirm_gate.cancel(token);
                            }
                            conflict.confirmation = None;
                            self.set_notice(
                                NoticeKind::Warn,
                                "覆盖确认令牌缺失或无效，未发送覆盖；请改名保存/跳过或重新触发冲突。"
                                    .to_string(),
                            );
                            keep_conflict = true;
                        }
                    }
                    self.real_ssh.transfer_conflicts.remove(0);
                    if keep_conflict {
                        self.real_ssh.transfer_conflicts.insert(0, conflict);
                    }
                } else {
                    if let Some(stored) = self.real_ssh.transfer_conflicts.first() {
                        if let Some(token) = &stored.confirmation {
                            let token = token.clone();
                            self.confirm_gate.cancel(&token);
                        }
                    }
                    self.real_ssh.transfer_conflicts.remove(0);
                    let _ = self.real_transfer_decide(conflict.transfer_id, decision);
                }
                self.restore_sftp_focus(&host_id);
            }
        }
    }
}
