//! B04c UI: create/rename/chmod/delete dialogs, recursive delete task panel,
//! and a UTF-8 text editor with baseline conflict protection and Save As.

use super::widgets::{
    danger_button, dialog_footer, dialog_frame, dialog_title_bar, primary_button, secondary_button,
};
use super::*;
use crate::m1::errors::{
    sanitize_text, ConfirmBinding, ConfirmToken, OperationState, SubmissionDecision,
};
use crate::m1::ids::{ConnectionGeneration, OperationId};
use crate::m1::task_ownership::{BackgroundOperationKind, OperationCancelOutcome, OperationKey};
use crate::sftp_ops::{
    RemoteTextDocument, RemoteTextSnapshot, SftpDeleteSummary, SftpFsAction, SftpFsOutcome,
    SftpPathExpectation, SftpSaveConflictKind, SftpTextSaveRequest,
};
use crate::ssh::SftpEntryKind;
use crate::ssh::{SshCommand, SshEvent, SshStatus};
use crate::theme::{font_bold, font_mono, font_ui, Palette};
use egui::{Align2, RichText, Ui};
pub(super) fn sftp_window(
    id: &'static str,
    title: &'static str,
    p: &Palette,
) -> egui::Window<'static> {
    egui::Window::new(title)
        .id(egui::Id::new(id))
        .order(egui::Order::Foreground)
        .title_bar(false)
        .frame(dialog_frame(p))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
}
pub(super) fn sftp_body(ui: &mut Ui, body: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(20, 14))
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .max_height((ui.ctx().screen_rect().height() - 200.0).max(120.0))
                .show(ui, body);
        });
}
pub(super) fn sftp_actions(ui: &mut Ui, p: &Palette, actions: impl FnOnce(&mut Ui)) {
    ui.painter().hline(
        ui.max_rect().x_range(),
        ui.cursor().top(),
        egui::Stroke::new(1.0, p.line),
    );
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(20, 12))
        .show(ui, |ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                actions(ui);
            });
        });
}

#[derive(Clone)]
pub(super) struct EditorUi {
    pub host_id: String,
    pub host_label: String,
    pub generation: u64,
    pub path: String,
    pub content: String,
    pub original_content: String,
    pub baseline: RemoteTextSnapshot,
    pub saving: bool,
    pub saving_request_id: Option<u64>,
    pub sent_content: Option<String>,
    pub error: Option<String>,
    pub notice: Option<String>,
    /// SubmissionGate operation for an explicit overwrite-save target submit.
    pub overwrite_operation: Option<OperationId>,
}

impl EditorUi {
    fn dirty(&self) -> bool {
        self.content != self.original_content
    }
}

#[derive(Clone)]
pub(super) struct EditorLoadingUi {
    pub host_id: String,
    pub host_label: String,
    pub generation: u64,
    pub request_id: u64,
    pub path: String,
}

#[derive(Clone)]
pub(super) struct EditConflictUi {
    pub host_id: String,
    pub host_label: String,
    pub generation: u64,
    pub source_path: String,
    pub target_path: String,
    pub kind: SftpSaveConflictKind,
    pub reason: String,
    pub current: Option<RemoteTextSnapshot>,
    /// One-shot confirmation token for overwriting this exact current target.
    pub confirmation: Option<ConfirmToken>,
}

#[derive(Clone)]
pub(super) struct SaveAsUi {
    pub host_id: String,
    pub path: String,
    pub error: Option<String>,
}

#[derive(Clone)]
pub(super) enum FsDialogKind {
    Mkdir {
        parent: String,
    },
    CreateFile {
        parent: String,
    },
    Rename {
        from: String,
    },
    Permissions {
        path: String,
    },
    DeletePreparing {
        path: String,
    },
    Delete {
        paths: Vec<String>,
        is_dir: bool,
        expectations: Vec<SftpPathExpectation>,
    },
}

#[derive(Clone)]
pub(super) struct FsDialogUi {
    pub host_id: String,
    pub host_label: String,
    pub generation: u64,
    pub kind: FsDialogKind,
    pub path_input: String,
    pub mode_input: String,
    pub recursive: bool,
    pub error: Option<String>,
    pub pending_request: Option<u64>,
    /// One-shot confirmation token for a prepared SFTP delete snapshot.
    pub confirmation: Option<ConfirmToken>,
    /// Last real submission OperationId started from this dialog.
    pub operation_id: Option<OperationId>,
}

impl FsDialogUi {
    fn title(&self) -> &'static str {
        match self.kind {
            FsDialogKind::Mkdir { .. } => "新建目录",
            FsDialogKind::CreateFile { .. } => "新建文件",
            FsDialogKind::Rename { .. } => "重命名 / 移动",
            FsDialogKind::Permissions { .. } => "修改权限",
            FsDialogKind::DeletePreparing { .. } => "准备删除确认",
            FsDialogKind::Delete { .. } => "删除确认",
        }
    }
}

#[derive(Clone)]
pub(super) struct DeleteTaskUi {
    pub task_id: u64,
    pub host_id: String,
    pub generation: u64,
    pub recursive: bool,
    pub done: u64,
    pub total: u64,
    pub current: String,
    pub summary: Option<SftpDeleteSummary>,
    /// SubmissionGate operation started for this task; settled on SftpDeleteFinished.
    pub submission_operation: Option<OperationId>,
}

fn snapshot_sha_short(snapshot: &RemoteTextSnapshot) -> String {
    snapshot.sha256.chars().take(12).collect()
}

impl TermPierApp {
    pub(super) fn restore_sftp_focus(&mut self, host_id: &str) {
        if !self.real_ssh.has_modal() && self.active_workspace_host() == Some(host_id) {
            self.restore_real_terminal_focus_for(host_id);
        }
    }
    pub(super) fn real_ops_dismiss_modal(&mut self) -> bool {
        // Conflict/Save As dialogs cancel back to the editor without dropping
        // the draft. The editor itself is not dismissed by Escape so a draft
        // cannot be lost with a single stray key; use its close button.
        if let Some(conflict) = self.real_ssh.edit_conflict.take() {
            if let Some(token) = &conflict.confirmation {
                self.confirm_gate.cancel(token);
            }
            return true;
        }
        if self.real_ssh.edit_save_as.take().is_some() {
            return true;
        }
        if self
            .real_ssh
            .fs_dialog
            .as_ref()
            .is_some_and(|d| d.pending_request.is_some())
        {
            return true;
        }
        if let Some(dialog) = self.real_ssh.fs_dialog.take() {
            self.restore_sftp_focus(&dialog.host_id);
            if let Some(token) = &dialog.confirmation {
                self.confirm_gate.cancel(token);
            }
            return true;
        }
        if self.real_ssh.editor.is_some() || self.real_ssh.editor_loading.is_some() {
            return true;
        }
        false
    }

    fn real_ops_workspace(&self, host_id: &str) -> Option<(u64, String)> {
        self.real_ssh
            .workspaces
            .get(host_id)
            .map(|ws| (ws.generation, self.real_transfer_host_label(host_id)))
    }

    fn real_ops_connected(&self, host_id: &str) -> bool {
        matches!(
            self.real_ssh.workspaces.get(host_id).map(|ws| &ws.status),
            Some(SshStatus::Connected)
        )
    }

    fn real_ops_current_dir(&self, host_id: &str) -> Option<String> {
        self.real_ssh
            .sftp
            .get(host_id)
            .and_then(|state| state.current_path.clone())
    }

    /// Stable identity/version binding for a prepared single-target SFTP delete.
    /// The version is a hash of the prepared subtree fingerprint; the target
    /// includes the host and path; the generation is the connection generation
    /// captured when the delete snapshot was prepared. Recursive is a separate
    /// explicit checkbox and is still sent with the delete request.
    fn sftp_delete_binding(dialog: &FsDialogUi) -> Option<ConfirmBinding> {
        let FsDialogKind::Delete {
            paths,
            expectations,
            ..
        } = &dialog.kind
        else {
            return None;
        };
        if expectations.len() != 1 || paths.len() != 1 || paths[0] != expectations[0].path {
            return None;
        }
        let expected = &expectations[0];
        let fingerprint = expected
            .fingerprint
            .as_deref()
            .filter(|value| !value.is_empty())?;
        let generation = ConnectionGeneration::new(dialog.generation).ok()?;
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(fingerprint.as_bytes());
        let mut first = [0u8; 8];
        first.copy_from_slice(&digest[..8]);
        let version = u64::from_be_bytes(first);
        Some(ConfirmBinding::new(
            "sftp.delete",
            format!("sftp.delete:{}:{}", dialog.host_id, expected.path),
            generation,
            version,
        ))
    }

    /// Binding of the currently open SFTP delete confirmation, if any.
    pub fn pending_sftp_delete_binding(&self) -> Option<ConfirmBinding> {
        Self::sftp_delete_binding(self.real_ssh.fs_dialog.as_ref()?)
    }

    /// SubmissionGate state for an SFTP delete binding (None if never started).
    pub fn sftp_delete_submission_state(&self, binding: &ConfirmBinding) -> Option<OperationState> {
        self.submission_gate.state_for(binding)
    }

    /// Bind an overwrite-save confirmation to the exact host/generation/target
    /// and the full current target snapshot (including content hash and
    /// metadata). Only the explicit TargetExists overwrite route can open it.
    fn sftp_overwrite_binding(conflict: &EditConflictUi) -> Option<ConfirmBinding> {
        if !matches!(conflict.kind, SftpSaveConflictKind::TargetExists) {
            return None;
        }
        let snapshot = conflict.current.as_ref()?;
        let generation = ConnectionGeneration::new(conflict.generation).ok()?;
        use sha2::{Digest, Sha256};
        let material = format!(
            "sftp.overwrite_save|{}|{}|{}|{}|{}|{:?}|{:?}|{:?}|{:?}|{}|{}",
            conflict.host_id,
            conflict.source_path,
            conflict.target_path,
            snapshot.path,
            snapshot.size,
            snapshot.modified,
            snapshot.permissions,
            snapshot.uid,
            snapshot.gid,
            snapshot.sha256,
            conflict.generation,
        );
        let digest = Sha256::digest(material.as_bytes());
        let mut first = [0u8; 8];
        first.copy_from_slice(&digest[..8]);
        let version = u64::from_be_bytes(first);
        Some(ConfirmBinding::new(
            "sftp.overwrite_save",
            format!(
                "sftp.overwrite_save:{}:{}",
                conflict.host_id, conflict.target_path
            ),
            generation,
            version,
        ))
    }

    /// Binding of the currently open overwrite-save confirmation, if any.
    pub fn pending_sftp_overwrite_binding(&self) -> Option<ConfirmBinding> {
        Self::sftp_overwrite_binding(self.real_ssh.edit_conflict.as_ref()?)
    }

    /// SubmissionGate state for an SFTP overwrite-save binding.
    pub fn sftp_overwrite_submission_state(
        &self,
        binding: &ConfirmBinding,
    ) -> Option<OperationState> {
        self.submission_gate.state_for(binding)
    }

    fn discard_edit_conflict(&mut self) {
        if let Some(conflict) = self.real_ssh.edit_conflict.take() {
            if let Some(token) = &conflict.confirmation {
                self.confirm_gate.cancel(token);
            }
        }
    }

    fn real_ops_send(
        &mut self,
        host_id: &str,
        generation: u64,
        request_id: u64,
        action: SftpFsAction,
    ) -> bool {
        let kind = match &action {
            SftpFsAction::OpenText { .. } => BackgroundOperationKind::SftpReadText,
            SftpFsAction::SaveText { .. } => BackgroundOperationKind::SftpSaveText,
            SftpFsAction::PrepareDelete { .. } => BackgroundOperationKind::SftpPrepareDelete,
            SftpFsAction::Mkdir { .. }
            | SftpFsAction::CreateFile { .. }
            | SftpFsAction::Rename { .. }
            | SftpFsAction::SetPermissions { .. } => BackgroundOperationKind::SftpFsMutation,
        };
        let sent = self.real_ssh.worker.as_ref().is_some_and(|worker| {
            worker.send(SshCommand::SftpFsOp {
                host_id: host_id.to_string(),
                generation,
                request_id,
                action,
            })
        });
        if sent {
            if let Some(key) = OperationKey::request(host_id, generation, request_id) {
                let ledger = self.runtime.operation_ledger_mut();
                let operation = ledger.begin(key, kind, None);
                if kind.crosses_irreversible_boundary_on_send() {
                    ledger.mark_past_cancel_boundary(&operation);
                }
            }
        }
        sent
    }

    pub(super) fn real_ops_open_editor(&mut self, host_id: &str, path: &str, reload: bool) {
        if !self.real_ops_connected(host_id) {
            self.set_notice(NoticeKind::Warn, "SSH 当前未连接，无法打开文本编辑器。");
            return;
        }
        let Some((generation, host_label)) = self.real_ops_workspace(host_id) else {
            return;
        };
        let request_id = self.next_ssh_request_id();
        if self.real_ops_send(
            host_id,
            generation,
            request_id,
            SftpFsAction::OpenText {
                path: path.to_string(),
            },
        ) {
            self.real_ssh.editor_loading = Some(EditorLoadingUi {
                host_id: host_id.to_string(),
                host_label,
                generation,
                request_id,
                path: path.to_string(),
            });
            if !reload {
                if let Some(editor) = self.real_ssh.editor.as_mut() {
                    editor.error = None;
                }
            }
        } else {
            self.set_notice(
                NoticeKind::Warn,
                "无法发送文本加载请求：SSH worker 不可用。",
            );
        }
    }

    pub(super) fn real_ops_open_rename(&mut self, host_id: &str, path: &str) {
        let Some((generation, host_label)) = self.real_ops_workspace(host_id) else {
            return;
        };
        self.real_ssh.fs_dialog = Some(FsDialogUi {
            host_id: host_id.to_string(),
            host_label,
            generation,
            kind: FsDialogKind::Rename {
                from: path.to_string(),
            },
            path_input: String::new(),
            mode_input: String::new(),
            recursive: false,
            error: None,
            pending_request: None,
            confirmation: None,
            operation_id: None,
        });
    }

    pub(super) fn real_ops_open_permissions(&mut self, host_id: &str, path: &str) {
        let Some((generation, host_label)) = self.real_ops_workspace(host_id) else {
            return;
        };
        self.real_ssh.fs_dialog = Some(FsDialogUi {
            host_id: host_id.to_string(),
            host_label,
            generation,
            kind: FsDialogKind::Permissions {
                path: path.to_string(),
            },
            path_input: String::new(),
            mode_input: String::new(),
            recursive: false,
            error: None,
            pending_request: None,
            confirmation: None,
            operation_id: None,
        });
    }

    pub(super) fn real_ops_open_delete(&mut self, host_id: &str, path: &str, _is_dir: bool) {
        let Some((generation, host_label)) = self.real_ops_workspace(host_id) else {
            return;
        };
        if !self.real_ops_connected(host_id) {
            self.set_notice(NoticeKind::Warn, "SSH 当前未连接，无法删除。");
            return;
        }
        let request_id = self.next_ssh_request_id();
        let action = SftpFsAction::PrepareDelete {
            path: path.to_string(),
        };
        if self.real_ops_send(host_id, generation, request_id, action) {
            self.real_ssh.fs_dialog = Some(FsDialogUi {
                host_id: host_id.to_string(),
                host_label,
                generation,
                kind: FsDialogKind::DeletePreparing {
                    path: path.to_string(),
                },
                path_input: String::new(),
                mode_input: String::new(),
                recursive: false,
                error: None,
                pending_request: Some(request_id),
                confirmation: None,
                operation_id: None,
            });
        } else {
            self.set_notice(
                NoticeKind::Warn,
                "无法发送删除确认准备请求：SSH worker 不可用。",
            );
        }
    }

    pub(super) fn real_ops_open_mkdir(&mut self, host_id: &str) {
        let Some(parent) = self.real_ops_current_dir(host_id) else {
            self.set_notice(NoticeKind::Warn, "请先打开文件面板并进入目标目录。");
            return;
        };
        let Some((generation, host_label)) = self.real_ops_workspace(host_id) else {
            return;
        };
        self.real_ssh.fs_dialog = Some(FsDialogUi {
            host_id: host_id.to_string(),
            host_label,
            generation,
            kind: FsDialogKind::Mkdir { parent },
            path_input: String::new(),
            mode_input: String::new(),
            recursive: false,
            error: None,
            pending_request: None,
            confirmation: None,
            operation_id: None,
        });
    }

    pub(super) fn real_ops_open_create_file(&mut self, host_id: &str) {
        let Some(parent) = self.real_ops_current_dir(host_id) else {
            self.set_notice(NoticeKind::Warn, "请先打开文件面板并进入目标目录。");
            return;
        };
        let Some((generation, host_label)) = self.real_ops_workspace(host_id) else {
            return;
        };
        self.real_ssh.fs_dialog = Some(FsDialogUi {
            host_id: host_id.to_string(),
            host_label,
            generation,
            kind: FsDialogKind::CreateFile { parent },
            path_input: String::new(),
            mode_input: String::new(),
            recursive: false,
            error: None,
            pending_request: None,
            confirmation: None,
            operation_id: None,
        });
    }

    fn real_ops_refresh(&mut self, host_id: &str) {
        self.real_sftp_refresh(host_id);
    }

    pub(super) fn real_ops_on_active_host_changed(&mut self, new_host: Option<&str>) {
        let stale_dialog = self
            .real_ssh
            .fs_dialog
            .as_ref()
            .is_some_and(|dialog| Some(dialog.host_id.as_str()) != new_host);
        if stale_dialog {
            if let Some(dialog) = self.real_ssh.fs_dialog.take() {
                if let Some(token) = &dialog.confirmation {
                    self.confirm_gate.cancel(token);
                }
            }
            self.set_notice(
                NoticeKind::Warn,
                "主机已切换：未提交的操作确认已作废，未发送任何请求。".to_string(),
            );
        }
        let stale_save_as = self
            .real_ssh
            .edit_save_as
            .as_ref()
            .is_some_and(|save_as| Some(save_as.host_id.as_str()) != new_host);
        if stale_save_as {
            self.real_ssh.edit_save_as = None;
        }
        let stale_conflict = self
            .real_ssh
            .edit_conflict
            .as_ref()
            .is_some_and(|conflict| Some(conflict.host_id.as_str()) != new_host);
        if stale_conflict {
            self.discard_edit_conflict();
        }
        let stale_loading = self
            .real_ssh
            .editor_loading
            .as_ref()
            .is_some_and(|loading| Some(loading.host_id.as_str()) != new_host);
        if stale_loading {
            self.real_ssh.editor_loading = None;
        }
    }

    pub(super) fn real_ops_on_unavailable(&mut self, host_id: &str, reason: &str) {
        let mut invalidated = false;
        if let Some(dialog) = self.real_ssh.fs_dialog.take() {
            if dialog.host_id == host_id {
                if let Some(token) = &dialog.confirmation {
                    self.confirm_gate.cancel(token);
                }
                invalidated = true;
            } else {
                self.real_ssh.fs_dialog = Some(dialog);
            }
        }
        if self
            .real_ssh
            .editor_loading
            .as_ref()
            .is_some_and(|loading| loading.host_id == host_id)
        {
            self.real_ssh.editor_loading = None;
            invalidated = true;
        }
        if self
            .real_ssh
            .edit_conflict
            .as_ref()
            .is_some_and(|conflict| conflict.host_id == host_id)
        {
            self.discard_edit_conflict();
            invalidated = true;
        }
        if self
            .real_ssh
            .edit_save_as
            .as_ref()
            .is_some_and(|save_as| save_as.host_id == host_id)
        {
            self.real_ssh.edit_save_as = None;
            invalidated = true;
        }
        if let Some(editor) = self.real_ssh.editor.as_mut() {
            if editor.host_id == host_id {
                if editor.saving {
                    editor.error = Some(format!(
                        "连接已断开（{reason}）：保存结果未知，草稿仍保留；请重连后重新加载远端核对"
                    ));
                }
                editor.saving = false;
                editor.saving_request_id = None;
                editor.sent_content = None;
            }
        }
        for task in self
            .real_ssh
            .deletes
            .iter_mut()
            .filter(|task| task.host_id == host_id && task.summary.is_none())
        {
            task.summary = Some(SftpDeleteSummary {
                cancelled: true,
                message: format!(
                    "连接已断开（{reason}）；删除任务结果未知，请重连后核对远端，未把取消当作成功"
                ),
                ..Default::default()
            });
        }
        if invalidated {
            self.set_notice(
                NoticeKind::Warn,
                format!("连接已断开（{reason}）：未提交的操作确认已作废，草稿保留。"),
            );
        }
    }

    pub(super) fn real_ops_on_event(&mut self, event: SshEvent) {
        match event {
            SshEvent::SftpFsOpFinished {
                host_id,
                generation,
                request_id,
                outcome,
            } => {
                // Ignore stale generations/workspaces entirely.
                let Some(ws) = self.real_ssh.workspaces.get(&host_id) else {
                    return;
                };
                if ws.generation != generation {
                    return;
                }
                self.real_ops_handle_outcome(&host_id, generation, request_id, outcome);
            }
            SshEvent::SftpDeleteProgress {
                host_id,
                generation,
                task_id,
                done,
                total,
                current,
            } => {
                if self
                    .real_ssh
                    .workspaces
                    .get(&host_id)
                    .is_none_or(|ws| ws.generation != generation)
                {
                    return;
                }
                if let Some(task) = self
                    .real_ssh
                    .deletes
                    .iter_mut()
                    .rev()
                    .find(|t| t.task_id == task_id && t.host_id == host_id)
                {
                    task.done = done;
                    task.total = total;
                    task.current = current;
                }
            }
            SshEvent::SftpDeleteFinished {
                host_id,
                generation,
                task_id,
                result,
            } => {
                if self
                    .real_ssh
                    .workspaces
                    .get(&host_id)
                    .is_none_or(|ws| ws.generation != generation)
                {
                    return;
                }
                if let Some(key) = OperationKey::request(&host_id, generation, task_id) {
                    let ledger = self.runtime.operation_ledger_mut();
                    if result.cancelled {
                        ledger.cancel_request(&key, BackgroundOperationKind::SftpDelete);
                    } else {
                        ledger.finish_request(
                            &key,
                            BackgroundOperationKind::SftpDelete,
                            result.failures.is_empty(),
                        );
                    }
                }
                let submission_operation = if let Some(task) = self
                    .real_ssh
                    .deletes
                    .iter_mut()
                    .rev()
                    .find(|t| t.task_id == task_id && t.host_id == host_id)
                {
                    task.done = task.total.max(task.done);
                    task.summary = Some(result.clone());
                    task.submission_operation.clone()
                } else {
                    self.real_ssh.deletes.push(DeleteTaskUi {
                        task_id,
                        host_id: host_id.clone(),
                        generation,
                        recursive: false,
                        done: 0,
                        total: 0,
                        current: String::new(),
                        summary: Some(result.clone()),
                        submission_operation: None,
                    });
                    None
                };
                if let Some(operation_id) = submission_operation {
                    if result.cancelled {
                        let _ = self
                            .submission_gate
                            .settle_failure(&operation_id, ErrorCategory::UserCancelled);
                    } else if result.failures.is_empty() && result.skipped.is_empty() {
                        let _ = self.submission_gate.settle_success(&operation_id);
                    } else {
                        // Known partial/complete failure: definite, non-applied
                        // remainder; a new explicit confirmation is required.
                        let _ = self
                            .submission_gate
                            .settle_failure(&operation_id, ErrorCategory::TargetConflict);
                    }
                }
                let kind = if result.cancelled {
                    NoticeKind::Info
                } else if !result.failures.is_empty() || !result.skipped.is_empty() {
                    NoticeKind::Warn
                } else {
                    NoticeKind::Success
                };
                self.set_notice(kind, result.message.clone());
                self.real_ops_refresh(&host_id);
            }
            _ => {}
        }
    }

    fn real_ops_handle_outcome(
        &mut self,
        host_id: &str,
        generation: u64,
        request_id: u64,
        outcome: SftpFsOutcome,
    ) {
        // M1-T11: the response completes exactly the request recorded for this
        // workspace generation and numeric request id. Cancelled/already
        // settled records are not overwritten by a late response.
        if let Some(key) = OperationKey::request(host_id, generation, request_id) {
            let success = !matches!(
                outcome,
                SftpFsOutcome::Error { .. } | SftpFsOutcome::SaveConflict { .. }
            );
            self.runtime
                .operation_ledger_mut()
                .finish_request_any(&key, success);
        }
        // 1. A text-load request (open/reload).
        if self
            .real_ssh
            .editor_loading
            .as_ref()
            .is_some_and(|loading| {
                loading.request_id == request_id
                    && loading.host_id == host_id
                    && loading.generation == generation
            })
        {
            let loading = self.real_ssh.editor_loading.take().unwrap();
            match outcome {
                SftpFsOutcome::TextLoaded { document } => {
                    let document: RemoteTextDocument = document;
                    let editor = EditorUi {
                        host_id: loading.host_id.clone(),
                        host_label: loading.host_label.clone(),
                        generation: loading.generation,
                        path: document.path.clone(),
                        original_content: document.content.clone(),
                        content: document.content,
                        baseline: document.snapshot,
                        saving: false,
                        saving_request_id: None,
                        sent_content: None,
                        error: None,
                        notice: Some("已加载远端文本；保存前会复核基线，不静默覆盖。".to_string()),
                        overwrite_operation: None,
                    };
                    self.real_ssh.editor = Some(editor);
                    self.discard_edit_conflict();
                    self.real_ssh.edit_save_as = None;
                }
                SftpFsOutcome::Error { message, .. } => {
                    if let Some(editor) = self.real_ssh.editor.as_mut() {
                        editor.error = Some(message.clone());
                    }
                    self.set_notice(NoticeKind::Warn, format!("加载文本失败：{message}"));
                }
                other => {
                    let message = format!("加载文本返回了意外结果：{other:?}");
                    if let Some(editor) = self.real_ssh.editor.as_mut() {
                        editor.error = Some(message.clone());
                    }
                    self.set_notice(NoticeKind::Warn, message);
                }
            }
            return;
        }

        // 2. A text save request from the editor.
        if self.real_ssh.editor.as_ref().is_some_and(|editor| {
            editor.saving
                && editor.host_id == host_id
                && editor.generation == generation
                && editor.saving_request_id == Some(request_id)
        }) {
            let sent_content = self
                .real_ssh
                .editor
                .as_ref()
                .and_then(|editor| editor.sent_content.clone())
                .unwrap_or_default();
            let overwrite_operation = self
                .real_ssh
                .editor
                .as_ref()
                .and_then(|editor| editor.overwrite_operation.clone());
            let overwrite_saved = matches!(&outcome, SftpFsOutcome::TextSaved { .. });
            if let Some(editor) = self.real_ssh.editor.as_mut() {
                editor.saving = false;
                editor.saving_request_id = None;
                editor.sent_content = None;
                editor.overwrite_operation = None;
            }
            match outcome {
                SftpFsOutcome::TextSaved {
                    document,
                    created,
                    replaced,
                    notice,
                } => {
                    if let Some(editor) = self.real_ssh.editor.as_mut() {
                        // R04-M: bind the callback to
                        // the draft version that was sent. If the user kept
                        // typing during the slow save, keep that newer draft;
                        // only advance the saved baseline/path.
                        let newer_draft = editor.content != sent_content;
                        editor.path = document.path.clone();
                        editor.original_content = document.content.clone();
                        if !newer_draft {
                            editor.content = document.content.clone();
                        }
                        editor.baseline = document.snapshot;
                        editor.error = None;
                        editor.notice = Some(if newer_draft {
                            "已保存发送时的版本；保存期间继续输入的内容仍保留为未保存草稿（远端尚未包含这些新输入）".to_string()
                        } else {
                            notice.clone()
                        });
                    }
                    self.discard_edit_conflict();
                    self.real_ssh.edit_save_as = None;
                    self.set_notice(
                        NoticeKind::Success,
                        if created {
                            format!("已另存并校验：{}", document.path)
                        } else if replaced {
                            format!("已原子替换并复读校验：{}", document.path)
                        } else {
                            format!("保存完成：{}", document.path)
                        },
                    );
                    self.real_ops_refresh(host_id);
                }
                SftpFsOutcome::SaveConflict {
                    target_path,
                    kind,
                    reason,
                    current,
                } => {
                    let mut conflict = EditConflictUi {
                        host_id: host_id.to_string(),
                        host_label: self.real_transfer_host_label(host_id),
                        generation,
                        source_path: self
                            .real_ssh
                            .editor
                            .as_ref()
                            .map(|e| e.path.clone())
                            .unwrap_or_default(),
                        target_path,
                        kind,
                        reason,
                        current,
                        confirmation: None,
                    };
                    conflict.confirmation =
                        Self::sftp_overwrite_binding(&conflict).map(|binding| {
                            self.confirm_gate.open(
                                binding.action,
                                binding.target,
                                binding.generation,
                                binding.version,
                            )
                        });
                    self.real_ssh.edit_conflict = Some(conflict);
                }
                SftpFsOutcome::Error { message, .. } => {
                    if let Some(editor) = self.real_ssh.editor.as_mut() {
                        editor.error = Some(message.clone());
                    }
                    self.set_notice(NoticeKind::Warn, format!("保存失败：{message}"));
                }
                other => {
                    let message = format!("保存返回了意外结果：{other:?}");
                    if let Some(editor) = self.real_ssh.editor.as_mut() {
                        editor.error = Some(message);
                    }
                }
            }
            if let Some(operation_id) = overwrite_operation {
                if overwrite_saved {
                    let _ = self.submission_gate.settle_success(&operation_id);
                } else {
                    // Conflict, explicit error, or unexpected outcome: no success
                    // was established; require a fresh explicit confirmation.
                    let _ = self
                        .submission_gate
                        .settle_failure(&operation_id, ErrorCategory::TargetConflict);
                }
            }
            return;
        }

        // 3. A simple file operation dialog waiting for this request.
        if self
            .real_ssh
            .fs_dialog
            .as_ref()
            .and_then(|dialog| dialog.pending_request)
            == Some(request_id)
        {
            let dialog = self.real_ssh.fs_dialog.take().unwrap();
            match outcome {
                SftpFsOutcome::Mkdir { path } => {
                    self.set_notice(NoticeKind::Success, format!("已新建目录：{path}"));
                    self.real_ops_refresh(host_id);
                    self.restore_sftp_focus(host_id);
                }
                SftpFsOutcome::CreatedFile { path } => {
                    self.set_notice(NoticeKind::Success, format!("已新建文件：{path}"));
                    self.real_ops_refresh(host_id);
                    self.restore_sftp_focus(host_id);
                }
                SftpFsOutcome::Renamed { from, to } => {
                    self.set_notice(NoticeKind::Success, format!("已重命名/移动：{from} → {to}"));
                    self.real_ops_refresh(host_id);
                    self.restore_sftp_focus(host_id);
                }
                SftpFsOutcome::Permissions { path, mode } => {
                    self.set_notice(
                        NoticeKind::Success,
                        format!("已修改权限并复核：{path} → {:04o}", mode),
                    );
                    self.real_ops_refresh(host_id);
                    self.restore_sftp_focus(host_id);
                }
                SftpFsOutcome::DeletePrepared { expectation } => {
                    let mut dialog = dialog;
                    if matches!(&dialog.kind, FsDialogKind::DeletePreparing { .. }) {
                        dialog.kind = FsDialogKind::Delete {
                            paths: vec![expectation.path.clone()],
                            is_dir: matches!(expectation.kind, SftpEntryKind::Directory),
                            expectations: vec![expectation],
                        };
                        dialog.pending_request = None;
                        dialog.error = None;
                        dialog.recursive = false;
                        dialog.operation_id = None;
                        dialog.confirmation = Self::sftp_delete_binding(&dialog).map(|binding| {
                            self.confirm_gate.open(
                                binding.action,
                                binding.target,
                                binding.generation,
                                binding.version,
                            )
                        });
                        if dialog.confirmation.is_none() {
                            dialog.error = Some(
                                "删除确认快照缺少完整指纹或代际信息，已拒绝确认；请关闭后重新打开。"
                                    .to_string(),
                            );
                        }
                    } else {
                        dialog.error =
                            Some("删除确认准备返回了意外顺序的结果；未执行删除".to_string());
                        dialog.pending_request = None;
                    }
                    self.real_ssh.fs_dialog = Some(dialog);
                }
                SftpFsOutcome::Error { message, .. } => {
                    let mut dialog = dialog;
                    dialog.error = Some(message);
                    dialog.pending_request = None;
                    self.real_ssh.fs_dialog = Some(dialog);
                }
                other => {
                    let mut dialog = dialog;
                    dialog.error = Some(format!("操作返回了意外结果：{other:?}"));
                    dialog.pending_request = None;
                    self.real_ssh.fs_dialog = Some(dialog);
                }
            }
            return;
        }
        // Stale or unrecognized result: ignore. (Never touch newer state.)
        let _ = (request_id, outcome);
    }

    fn real_ops_send_save(&mut self, target_path: &str) -> bool {
        let Some(editor) = self.real_ssh.editor.as_ref() else {
            return false;
        };
        let host_id = editor.host_id.clone();
        let generation = editor.generation;
        let saving = editor.saving;
        let request = SftpTextSaveRequest {
            source_path: editor.path.clone(),
            target_path: target_path.to_string(),
            content: editor.content.clone(),
            baseline: editor.baseline.clone(),
            overwrite_target: false,
            expected_target: None,
        };
        let Some((current_generation, _)) = self.real_ops_workspace(&host_id) else {
            return false;
        };
        if generation != current_generation || saving {
            return false;
        }
        let sent_content = request.content.clone();
        let request_id = self.next_ssh_request_id();
        if self.real_ops_send(
            &host_id,
            generation,
            request_id,
            SftpFsAction::SaveText { request },
        ) {
            if let Some(editor) = self.real_ssh.editor.as_mut() {
                editor.saving = true;
                editor.saving_request_id = Some(request_id);
                editor.sent_content = Some(sent_content);
                editor.error = None;
            }
            true
        } else {
            false
        }
    }

    fn real_ops_send_overwrite_save(
        &mut self,
        target_path: &str,
        expected: RemoteTextSnapshot,
    ) -> bool {
        let Some(editor) = self.real_ssh.editor.as_ref() else {
            return false;
        };
        let host_id = editor.host_id.clone();
        let generation = editor.generation;
        let saving = editor.saving;
        let request = SftpTextSaveRequest {
            source_path: editor.path.clone(),
            target_path: target_path.to_string(),
            content: editor.content.clone(),
            baseline: editor.baseline.clone(),
            overwrite_target: true,
            expected_target: Some(expected),
        };
        let Some((current_generation, _)) = self.real_ops_workspace(&host_id) else {
            return false;
        };
        if generation != current_generation || saving {
            return false;
        }
        let sent_content = request.content.clone();
        let request_id = self.next_ssh_request_id();
        if self.real_ops_send(
            &host_id,
            generation,
            request_id,
            SftpFsAction::SaveText { request },
        ) {
            if let Some(editor) = self.real_ssh.editor.as_mut() {
                editor.saving = true;
                editor.saving_request_id = Some(request_id);
                editor.sent_content = Some(sent_content);
                editor.error = None;
            }
            true
        } else {
            false
        }
    }

    fn real_ops_open_save_as_dialog(&mut self, _suggested: String) {
        let Some(editor) = self.real_ssh.editor.as_ref() else {
            return;
        };
        self.real_ssh.edit_save_as = Some(SaveAsUi {
            host_id: editor.host_id.clone(),
            path: String::new(),
            error: None,
        });
    }

    pub(super) fn show_real_ops_tasks(&mut self, ui: &mut Ui, p: &Palette, host_id: &str) {
        let tasks: Vec<DeleteTaskUi> = self
            .real_ssh
            .deletes
            .iter()
            .filter(|t| t.host_id == host_id)
            .cloned()
            .collect();
        if tasks.is_empty() {
            return;
        }
        for task in tasks {
            let mut cancel = false;
            let mut clear = false;
            egui::Frame::new()
                .fill(p.surface)
                .stroke(egui::Stroke::new(1.0, p.border))
                .corner_radius(egui::CornerRadius::same(6))
                .inner_margin(egui::Margin::symmetric(8, 5))
                .show(ui, |ui| {
                    ui.set_width((ui.available_width() - 6.0).max(80.0));
                    let header = if task.summary.is_none() {
                        format!(
                            "删除{} · 删除中",
                            if task.recursive { "（递归）" } else { "" }
                        )
                    } else if task.summary.as_ref().is_some_and(|s| s.cancelled) {
                        "删除 · 已取消".to_string()
                    } else {
                        "删除 · 已完成".to_string()
                    };
                    ui.label(RichText::new(header).font(font_bold(11.4)).color(p.text));
                    let fraction = if task.total > 0 {
                        (task.done as f32 / task.total as f32).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    ui.add(
                        egui::ProgressBar::new(fraction)
                            .desired_width(ui.available_width().max(60.0))
                            .show_percentage(),
                    );
                    if let Some(summary) = &task.summary {
                        ui.add(
                            egui::Label::new(
                                RichText::new(sanitize_text(&summary.message))
                                    .font(font_ui(10.8))
                                    .color(p.text_muted),
                            )
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                        for failure in summary.failures.iter().take(4) {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("失败：{}", sanitize_text(failure)))
                                        .font(font_ui(10.4))
                                        .color(p.danger),
                                )
                                .wrap_mode(egui::TextWrapMode::Wrap),
                            );
                        }
                        for skipped in summary.skipped.iter().take(2) {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("跳过：{}", sanitize_text(skipped)))
                                        .font(font_ui(10.2))
                                        .color(p.warn),
                                )
                                .wrap_mode(egui::TextWrapMode::Wrap),
                            );
                        }
                    } else {
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!(
                                    "{} / {} 项 · {}",
                                    task.done,
                                    task.total,
                                    sanitize_text(&task.current)
                                ))
                                .font(font_ui(10.5))
                                .color(p.text_muted),
                            )
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                    }
                    ui.horizontal(|ui| {
                        if task.summary.is_none() {
                            if ui.button("取消删除").clicked() {
                                cancel = true;
                            }
                        } else if ui.button("清除记录").clicked() {
                            clear = true;
                        }
                    });
                });
            if cancel {
                let mut cancelled_via_owned = false;
                if let Some(key) =
                    OperationKey::request(&task.host_id, task.generation, task.task_id)
                {
                    if let Some(operation_id) = self
                        .runtime
                        .operation_ledger()
                        .active_request_id(&key, BackgroundOperationKind::SftpDelete)
                    {
                        cancelled_via_owned = matches!(
                            self.cancel_background_operation(&operation_id),
                            OperationCancelOutcome::Cancelled
                        );
                    }
                }
                if !cancelled_via_owned {
                    if let Some(worker) = self.real_ssh.worker.as_ref() {
                        let _ = worker.send(SshCommand::SftpDeleteCancel {
                            host_id: task.host_id.clone(),
                            generation: task.generation,
                            task_id: task.task_id,
                        });
                    }
                }
            }
            if clear {
                self.real_ssh.deletes.retain(|t| t.task_id != task.task_id);
            }
        }
    }

    pub(super) fn show_real_ops_modals(&mut self, ctx: &egui::Context, p: &Palette) {
        if let Some(loading) = self.real_ssh.editor_loading.clone() {
            sftp_window("tp_real_editor_loading", "正在加载文本", p).show(ctx, |ui| {
                ui.set_width(560.0);
                ui.disable();
                let _ = dialog_title_bar(ui, p, "正在加载文本");
                sftp_body(ui, |ui| {
                    ui.label(
                        RichText::new(format!("主机：{}", loading.host_label)).font(font_ui(12.0)),
                    );
                    ui.label(
                        RichText::new(format!("远端文件：{}", loading.path)).font(font_mono(11.0)),
                    );
                    ui.label(
                        RichText::new("正在读取并记录大小、修改时间、权限与 SHA-256 基线…")
                            .font(font_ui(11.0))
                            .color(p.text_muted),
                    );
                });
            });
            return;
        }

        if self.real_ssh.edit_save_as.is_none() && self.real_ssh.edit_conflict.is_none() {
            if let Some(mut editor) = self.real_ssh.editor.take() {
                let mut close = false;
                let mut reload = false;
                let mut save_as = false;
                let mut save = false;
                let dirty = editor.dirty();
                sftp_window("tp_real_text_editor","文本编辑（UTF-8）",p).resizable(true).default_width(760.0).show(ctx,|ui|{
ui.set_max_width(860.0);
// Saving locks actions, not edits made after the submitted snapshot.
close = ui.add_enabled_ui(!editor.saving, |ui| dialog_title_bar(ui,p,"文本编辑（UTF-8）")).inner;
sftp_body(ui,|ui|{
                    ui.label(RichText::new(format!("主机：{}", editor.host_label)).font(font_ui(12.0)));
                    ui.label(RichText::new(format!("远端路径：{}", editor.path)).font(font_mono(11.2)));
                    ui.label(
                        RichText::new(format!(
                            "基线：{} 字节 · 权限 {} · mtime {} · sha256 {} / {}{}",
                            editor.baseline.size,
                            editor.baseline.permissions.map(|p| format!("{:04o}", p & 0o7777)).unwrap_or_else(|| "未知".to_string()),
                            editor.baseline.modified.map(|m| m.to_string()).unwrap_or_else(|| "未知".to_string()),
                            snapshot_sha_short(&editor.baseline),
                            snapshot_sha_short(&RemoteTextSnapshot {
                                path: editor.path.clone(),
                                size: editor.content.len() as u64,
                                modified: None,
                                permissions: None,
                                uid: None,
                                gid: None,
                                sha256: {
                                    use sha2::{Digest, Sha256};
                                    Sha256::digest(editor.content.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
                                },
                            }),
                            if dirty { " · 已修改" } else { " · 未修改" }
                        ))
                        .font(font_mono(10.2))
                        .color(p.text_muted),
                    );
                    ui.label(RichText::new("保存会先复核远端大小/SHA-256；不静默覆盖。服务器不支持 POSIX 原子替换或基线变化时只保留草稿并可另存。").font(font_ui(10.6)).color(p.text_muted));
                    ui.add_space(4.0);
                    ui.add(
                        egui::TextEdit::multiline(&mut editor.content)
                            .font(egui::TextStyle::Monospace)
                            .code_editor()
                            .desired_rows(18)
.desired_width(ui.available_width()),
                    );
                    if let Some(error) = editor.error.clone() {
                        ui.add(egui::Label::new(RichText::new(sanitize_text(&error)).font(font_ui(11.0)).color(p.danger)).wrap_mode(egui::TextWrapMode::Wrap));
                    }
                    if let Some(notice) = editor.notice.clone() {
                        ui.add(egui::Label::new(RichText::new(sanitize_text(&notice)).font(font_ui(10.8)).color(p.warn)).wrap_mode(egui::TextWrapMode::Wrap));
                    }
                    if editor.saving {
                        ui.label(RichText::new("正在保存并复核远端…").font(font_ui(11.0)).color(p.warn));
                    }
});
sftp_actions(ui,p,|ui|{
if editor.saving { ui.disable(); }
save=primary_button(ui,p,"保存").clicked();
save_as=secondary_button(ui,p,"另存为…").clicked();
reload=secondary_button(ui,p,"重新加载").clicked();
close|=danger_button(ui,p,"关闭（丢弃草稿）").clicked();
});
                });
                if close {
                    self.restore_sftp_focus(&editor.host_id);
                } else if reload {
                    let host_id = editor.host_id.clone();
                    let path = editor.path.clone();
                    let error = editor.error.take();
                    self.real_ssh.editor = Some(editor);
                    if let Some(editor) = self.real_ssh.editor.as_mut() {
                        editor.error = error;
                    }
                    self.real_ops_open_editor(&host_id, &path, true);
                } else if save_as {
                    self.real_ssh.editor = Some(editor);
                    let suggested = self
                        .real_ssh
                        .editor
                        .as_ref()
                        .map(|e| format!("{}.saved", e.path))
                        .unwrap_or_default();
                    self.real_ops_open_save_as_dialog(suggested);
                } else {
                    self.real_ssh.editor = Some(editor);
                    if save {
                        let target = self
                            .real_ssh
                            .editor
                            .as_ref()
                            .map(|e| e.path.clone())
                            .unwrap_or_default();
                        if self.real_ops_send_save(&target) {
                            // saving flag set; dialog stays until outcome event
                        } else if let Some(editor) = self.real_ssh.editor.as_mut() {
                            editor.error = Some("无法保存：SSH 未连接或正在保存中。".to_string());
                        }
                    }
                }
            }
        }

        if let Some(mut save_as) = self.real_ssh.edit_save_as.take() {
            let mut cancel = false;
            let mut confirm = false;
            sftp_window("tp_real_editor_save_as", "另存为（远端）", p).show(ctx, |ui| {
                ui.set_width(560.0);
                cancel = dialog_title_bar(ui, p, "另存为（远端）");
                sftp_body(ui, |ui| {
                    ui.label(
                        RichText::new(format!(
                            "主机：{}",
                            self.real_transfer_host_label(&save_as.host_id)
                        ))
                        .font(font_ui(12.0)),
                    );
                    ui.label(
                        RichText::new("远端目标完整路径（已存在时不会静默覆盖）：")
                            .font(font_ui(11.0)),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut save_as.path)
                            .hint_text("新的远端完整路径，例如 /home/dev/另存.txt")
                            .desired_width(520.0),
                    );
                    if let Some(error) = save_as.error.clone() {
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
                let (dismiss, save) = dialog_footer(ui, p, "确认另存为", false);
                cancel |= dismiss;
                confirm = save;
            });
            if cancel {
                // return to editor, draft kept
            } else if confirm {
                let path = save_as.path.trim().to_string();
                if path.is_empty() {
                    save_as.error = Some("请输入远端目标完整路径。".to_string());
                    self.real_ssh.edit_save_as = Some(save_as);
                } else if self.real_ops_send_save(&path) {
                    // request sent, editor.saving=true; wait for outcome
                } else {
                    save_as.error = Some("无法另存：SSH 未连接或正在保存中。".to_string());
                    self.real_ssh.edit_save_as = Some(save_as);
                }
            } else {
                self.real_ssh.edit_save_as = Some(save_as);
            }
        }

        if let Some(mut conflict) = self.real_ssh.edit_conflict.take() {
            let mut action: Option<&'static str> = None;
            sftp_window("tp_real_editor_conflict", "保存冲突 / 服务端受限", p).show(ctx, |ui| {
                ui.set_width(600.0);
                let close = dialog_title_bar(ui, p, "保存冲突 / 服务端受限");
                sftp_body(ui, |ui| {
                    ui.label(
                        RichText::new(format!("主机：{}", conflict.host_label)).font(font_ui(12.0)),
                    );
                    ui.label(
                        RichText::new(format!("来源：{}", conflict.source_path))
                            .font(font_mono(11.0)),
                    );
                    ui.label(
                        RichText::new(format!("目标：{}", conflict.target_path))
                            .font(font_mono(11.0)),
                    );
                    ui.add(
                        egui::Label::new(
                            RichText::new(sanitize_text(&conflict.reason))
                                .font(font_ui(11.2))
                                .color(p.warn),
                        )
                        .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                    if let Some(current) = &conflict.current {
                        ui.label(
                            RichText::new(format!(
                                "当前远端快照：{} 字节 · sha256 {}",
                                current.size,
                                snapshot_sha_short(current)
                            ))
                            .font(font_mono(10.6))
                            .color(p.text_muted),
                        );
                    }
                    ui.label(
                        RichText::new(
                            "草稿仍保留在编辑器中；请选择 重载 / 另存 / 取消，绝不静默覆盖。",
                        )
                        .font(font_ui(10.8))
                        .color(p.text_muted),
                    );
                });
                sftp_actions(ui, p, |ui| {
                    if matches!(conflict.kind, SftpSaveConflictKind::TargetExists)
                        && conflict.current.is_some()
                        && danger_button(ui, p, "覆盖另存目标").clicked()
                    {
                        action = Some("overwrite_target");
                    }
                    if matches!(
                        conflict.kind,
                        SftpSaveConflictKind::SourceChanged
                            | SftpSaveConflictKind::SourceMissing
                            | SftpSaveConflictKind::SourceSymlink
                            | SftpSaveConflictKind::SourceNotRegular
                    ) && danger_button(ui, p, "重新加载远端（丢弃草稿）").clicked()
                    {
                        action = Some("reload");
                    }
                    if secondary_button(ui, p, "另存为…").clicked() {
                        action = Some("save_as");
                    }
                    if close || secondary_button(ui, p, "取消").clicked() {
                        action = Some("cancel");
                    }
                });
            });
            match action {
                None => {
                    // No button clicked this frame: keep the modal open.
                    self.real_ssh.edit_conflict = Some(conflict);
                }
                Some("cancel") => {
                    // Draft remains on the editor; conflict dialog is dismissed.
                    if let Some(token) = &conflict.confirmation {
                        self.confirm_gate.cancel(token);
                    }
                }
                Some("overwrite_target") => {
                    let binding = Self::sftp_overwrite_binding(&conflict);
                    let token = conflict.confirmation.clone();
                    let mut keep_conflict = false;
                    match (binding, token) {
                        (Some(binding), Some(token)) => {
                            match self.confirm_gate.validate(&token, &binding) {
                                Ok(()) => match self.submission_gate.begin(&binding) {
                                    SubmissionDecision::Started(operation_id) => {
                                        let expected = conflict.current.clone();
                                        let sent = expected.is_some_and(|expected| {
                                            self.real_ops_send_overwrite_save(
                                                &conflict.target_path,
                                                expected,
                                            )
                                        });
                                        if sent {
                                            if let Some(editor) = self.real_ssh.editor.as_mut() {
                                                editor.overwrite_operation = Some(operation_id);
                                            }
                                            self.confirm_gate.cancel(&token);
                                        } else {
                                            let _ = self.submission_gate.settle_failure(
                                                &operation_id,
                                                ErrorCategory::ConfigError,
                                            );
                                            self.confirm_gate.cancel(&token);
                                            conflict.confirmation = Self::sftp_overwrite_binding(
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
                                                "无法发送覆盖保存请求：SSH worker 不可用。"
                                                    .to_string(),
                                            );
                                            keep_conflict = true;
                                        }
                                    }
                                    _ => {
                                        self.confirm_gate.cancel(&token);
                                        conflict.confirmation = None;
                                        self.set_notice(
                                            NoticeKind::Warn,
                                            "该覆盖保存已提交或结果未确认，本次不会重复发送；请选择取消/另存为，或等待结果。"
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
                                        "覆盖保存确认已失效（目标、连接代际或远端版本变化），未发送请求；请重新保存。"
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
                                "覆盖确认令牌缺失或无效，未发送覆盖保存；请取消后重新保存。"
                                    .to_string(),
                            );
                            keep_conflict = true;
                        }
                    }
                    if keep_conflict {
                        self.real_ssh.edit_conflict = Some(conflict);
                    }
                }
                Some("reload") => {
                    if let Some(token) = &conflict.confirmation {
                        self.confirm_gate.cancel(token);
                    }
                    self.real_ops_open_editor(&conflict.host_id, &conflict.source_path, true);
                }
                Some("save_as") => {
                    if let Some(token) = &conflict.confirmation {
                        self.confirm_gate.cancel(token);
                    }
                    let suggested = if matches!(
                        conflict.kind,
                        SftpSaveConflictKind::TargetExists
                            | SftpSaveConflictKind::TargetChanged
                            | SftpSaveConflictKind::AtomicUnsupported
                    ) {
                        format!("{}.saved", conflict.target_path)
                    } else {
                        format!("{}.saved", conflict.source_path)
                    };
                    self.real_ops_open_save_as_dialog(suggested);
                }
                Some(_) => {}
            }
        }

        if let Some(mut dialog) = self.real_ssh.fs_dialog.take() {
            let host_current = self.active_workspace_host() == Some(dialog.host_id.as_str());
            let generation_current = self
                .real_ssh
                .workspaces
                .get(&dialog.host_id)
                .is_some_and(|ws| ws.generation == dialog.generation);
            if !host_current || !generation_current {
                if let Some(token) = &dialog.confirmation {
                    self.confirm_gate.cancel(token);
                }
                self.set_notice(
                    NoticeKind::Warn,
                    "主机或连接代际已切换；原操作确认已作废，未发送任何请求。".to_string(),
                );
                return;
            }
            let mut cancel = false;
            let mut confirm = false;
            let title = dialog.title();
            let pending = dialog.pending_request.is_some();
            sftp_window("tp_real_fs_dialog",title,p).show(ctx,|ui|{
ui.set_width(560.0);
if pending{ui.disable();}
cancel=dialog_title_bar(ui,p,title);
sftp_body(ui,|ui|{
                    ui.label(RichText::new(format!("主机：{}", dialog.host_label)).font(font_ui(12.2)));
                    match &dialog.kind {
                        FsDialogKind::Mkdir { parent } | FsDialogKind::CreateFile { parent } => {
                            ui.label(RichText::new(format!("远端父目录：{parent}")).font(font_mono(11.2)));
                            ui.label(RichText::new("新的远端完整路径（不覆盖已存在目标）：").font(font_ui(11.0)));
                            ui.add(
                                egui::TextEdit::singleline(&mut dialog.path_input)
                                    .hint_text("完整远端路径，例如 /home/dev/新目录")
                                    .desired_width(520.0),
                            );
                        }
                        FsDialogKind::Rename { from } => {
                            ui.label(RichText::new(format!("远端源：{from}")).font(font_mono(11.2)));
                            ui.label(RichText::new("新的远端完整路径（不覆盖已存在目标；目录不能移动到自身子目录）：").font(font_ui(11.0)));
                            ui.add(
                                egui::TextEdit::singleline(&mut dialog.path_input)
                                    .hint_text("新的远端完整路径")
                                    .desired_width(520.0),
                            );
                        }
                        FsDialogKind::Permissions { path } => {
                            ui.label(RichText::new(format!("远端路径：{path}")).font(font_mono(11.2)));
                            ui.label(RichText::new("八进制权限（不跟随符号链接；例如 644 或 755）：").font(font_ui(11.0)));
                            ui.add(
                                egui::TextEdit::singleline(&mut dialog.mode_input)
                                    .hint_text("八进制权限，例如 644")
                                    .desired_width(220.0),
                            );
                        }
                        FsDialogKind::DeletePreparing { path } => {
                            ui.label(
                                RichText::new(format!("待准备删除快照：{path}"))
                                    .font(font_mono(11.2)),
                            );
                            ui.label(
                                RichText::new("正在记录对象类型、属性与子树内容指纹；尚未发送删除请求…")
                                    .font(font_ui(11.0))
                                    .color(p.text_muted),
                            );
                        }
                        FsDialogKind::Delete {
                            paths,
                            is_dir,
                            expectations: _,
                        } => {
                            for path in paths {
                                ui.add(
                                    egui::Label::new(RichText::new(format!("待删除：{path}")).font(font_mono(11.2)))
                                        .wrap_mode(egui::TextWrapMode::Wrap),
                                );
                            }
                            if *is_dir {
                                ui.checkbox(
                                    &mut dialog.recursive,
                                    "递归删除目录内容（符号链接不跟随；链接本身仅解除链接）",
                                );
                            }
                            ui.label(RichText::new("删除不可恢复；请确认主机与路径。失败/跳过项会在任务清单列出。").font(font_ui(10.9)).color(p.warn));
                        }
                    }
                    if let Some(error) = dialog.error.clone() {
                        ui.add(egui::Label::new(RichText::new(sanitize_text(&error)).font(font_ui(11.0)).color(p.danger)).wrap_mode(egui::TextWrapMode::Wrap));
                    }
                    if pending {
                        ui.label(RichText::new("正在等待服务器结果…").font(font_ui(11.0)).color(p.warn));
                    }
});
                        let confirm_label: Option<&str> = match &dialog.kind {
                            FsDialogKind::Mkdir { .. } => Some("确认新建目录"),
                            FsDialogKind::CreateFile { .. } => Some("确认新建文件"),
                            FsDialogKind::Rename { .. } => Some("确认重命名"),
                            FsDialogKind::Permissions { .. } => Some("确认修改权限"),
                            FsDialogKind::DeletePreparing { .. } => None,
                            FsDialogKind::Delete { .. } => Some(if dialog.recursive {
                                "确认递归删除"
                            } else {
                                "确认删除"
                            }),
                        };
if let Some(label)=confirm_label{
let (dismiss,submit)=dialog_footer(ui,p,label,matches!(dialog.kind,FsDialogKind::Delete{..}));
cancel|=dismiss;confirm=submit;
}else{sftp_actions(ui,p,|ui|cancel|=secondary_button(ui,p,"取消").clicked());}
                });
            if cancel {
                // modal closed; draft editor if any untouched. Revoke only this
                // dialog's own confirmation token and OperationId.
                if let Some(token) = &dialog.confirmation {
                    self.confirm_gate.cancel(token);
                }
                if let Some(operation_id) = &dialog.operation_id {
                    let _ = self.submission_gate.cancel(operation_id);
                }
                self.restore_sftp_focus(&dialog.host_id);
                return;
            } else if confirm {
                let host_id = dialog.host_id.clone();
                let generation = dialog.generation;
                match dialog.kind.clone() {
                    FsDialogKind::Mkdir { parent } => {
                        let path = dialog.path_input.trim().to_string();
                        if path.is_empty() {
                            dialog.error = Some("请输入新的远端完整路径。".to_string());
                        } else {
                            let request_id = self.next_ssh_request_id();
                            let action = SftpFsAction::Mkdir { path: path.clone() };
                            if self.real_ops_send(&host_id, generation, request_id, action) {
                                dialog.pending_request = Some(request_id);
                                dialog.error = None;
                                // keep pending dialog for outcome handling
                                self.real_ssh.fs_dialog = Some(dialog);
                                return;
                            } else {
                                dialog.error =
                                    Some("无法发送请求：SSH worker 不可用。".to_string());
                            }
                            let _ = parent;
                        }
                    }
                    FsDialogKind::CreateFile { parent } => {
                        let path = dialog.path_input.trim().to_string();
                        if path.is_empty() {
                            dialog.error = Some("请输入新的远端完整路径。".to_string());
                        } else {
                            let request_id = self.next_ssh_request_id();
                            let action = SftpFsAction::CreateFile { path };
                            if self.real_ops_send(&host_id, generation, request_id, action) {
                                dialog.pending_request = Some(request_id);
                                dialog.error = None;
                                self.real_ssh.fs_dialog = Some(dialog);
                                return;
                            } else {
                                dialog.error =
                                    Some("无法发送请求：SSH worker 不可用。".to_string());
                            }
                            let _ = parent;
                        }
                    }
                    FsDialogKind::Rename { from } => {
                        let to = dialog.path_input.trim().to_string();
                        if to.is_empty() {
                            dialog.error = Some("请输入新的远端完整路径。".to_string());
                        } else if to == from {
                            dialog.error = Some("源路径和目标路径相同。".to_string());
                        } else {
                            let request_id = self.next_ssh_request_id();
                            let action = SftpFsAction::Rename { from, to };
                            if self.real_ops_send(&host_id, generation, request_id, action) {
                                dialog.pending_request = Some(request_id);
                                dialog.error = None;
                                self.real_ssh.fs_dialog = Some(dialog);
                                return;
                            } else {
                                dialog.error =
                                    Some("无法发送请求：SSH worker 不可用。".to_string());
                            }
                        }
                    }
                    FsDialogKind::Permissions { path } => {
                        let raw = dialog.mode_input.trim();
                        let mode = u32::from_str_radix(raw.trim_start_matches("0o"), 8);
                        match mode {
                            Ok(mode) if mode <= 0o7777 && !raw.is_empty() => {
                                let request_id = self.next_ssh_request_id();
                                let action = SftpFsAction::SetPermissions { path, mode };
                                if self.real_ops_send(&host_id, generation, request_id, action) {
                                    dialog.pending_request = Some(request_id);
                                    dialog.error = None;
                                    self.real_ssh.fs_dialog = Some(dialog);
                                    return;
                                } else {
                                    dialog.error =
                                        Some("无法发送请求：SSH worker 不可用。".to_string());
                                }
                            }
                            _ => {
                                dialog.error = Some(
                                    "请输入八进制权限（0o7777 以内），例如 644 或 755。"
                                        .to_string(),
                                )
                            }
                        }
                    }
                    FsDialogKind::DeletePreparing { .. } => {}
                    FsDialogKind::Delete {
                        paths,
                        expectations,
                        ..
                    } => {
                        let expected = if expectations.len() == 1
                            && expectations[0].path == paths[0]
                            && expectations[0].fingerprint.is_some()
                        {
                            Some(expectations[0].clone())
                        } else {
                            None
                        };
                        let binding = Self::sftp_delete_binding(&dialog);
                        if expected.is_none() || binding.is_none() {
                            if let Some(token) = dialog.confirmation.take() {
                                self.confirm_gate.cancel(&token);
                            }
                            dialog.error = Some(
                                "删除确认快照缺失或与目标不一致，已作废；请关闭后重新打开确认。"
                                    .to_string(),
                            );
                        } else if let Some(token) = dialog.confirmation.clone() {
                            let binding = binding.expect("checked above");
                            match self.confirm_gate.validate(&token, &binding) {
                                Err(_) => {
                                    if let Some(token) = dialog.confirmation.take() {
                                        self.confirm_gate.cancel(&token);
                                    }
                                    dialog.error = Some(
                                        "删除确认已失效（目标、连接代际或快照版本已变化），未发送删除请求；请取消后重新打开确认。"
                                            .to_string(),
                                    );
                                }
                                Ok(()) if !self.real_ops_connected(&host_id) => {
                                    dialog.error = Some("SSH 当前未连接，无法删除。".to_string());
                                }
                                Ok(()) => match self.submission_gate.begin(&binding) {
                                    SubmissionDecision::Started(operation_id) => {
                                        dialog.operation_id = Some(operation_id.clone());
                                        let task_id = self.next_ssh_request_id();
                                        let sent =
                                            self.real_ssh.worker.as_ref().is_some_and(|worker| {
                                                worker.send(SshCommand::SftpDeleteStart {
                                                    host_id: host_id.clone(),
                                                    generation,
                                                    task_id,
                                                    paths: paths.clone(),
                                                    recursive: dialog.recursive,
                                                    expected: expected.clone(),
                                                })
                                            });
                                        if sent {
                                            if let Some(token) = dialog.confirmation.take() {
                                                self.confirm_gate.cancel(&token);
                                            }
                                            if let Some(key) =
                                                OperationKey::request(&host_id, generation, task_id)
                                            {
                                                self.runtime.operation_ledger_mut().begin(
                                                    key,
                                                    BackgroundOperationKind::SftpDelete,
                                                    None,
                                                );
                                            }
                                            self.real_ssh.deletes.push(DeleteTaskUi {
                                                task_id,
                                                host_id: host_id.clone(),
                                                generation,
                                                recursive: dialog.recursive,
                                                done: 0,
                                                total: 0,
                                                current: String::new(),
                                                summary: None,
                                                submission_operation: Some(operation_id),
                                            });
                                            self.restore_sftp_focus(&host_id);
                                            return;
                                        } else {
                                            let _ = self.submission_gate.settle_failure(
                                                &operation_id,
                                                ErrorCategory::ConfigError,
                                            );
                                            dialog.operation_id = None;
                                            dialog.error = Some(
                                                "无法发送删除请求：SSH worker 不可用。".to_string(),
                                            );
                                        }
                                    }
                                    SubmissionDecision::AlreadyInFlight(_) => {
                                        dialog.error = Some(
                                            "该删除提交仍在进行中，本次不会重复发送；请等待任务结果。"
                                                .to_string(),
                                        );
                                    }
                                    SubmissionDecision::AlreadySucceeded(_) => {
                                        dialog.error = Some(
                                            "该删除提交已经成功，本次不会重复发送；请关闭此确认。"
                                                .to_string(),
                                        );
                                    }
                                    SubmissionDecision::OutcomeUnknown(_) => {
                                        dialog.error = Some(
                                            "该删除上次结果未知，请先核对远端目标；本次不会自动重发。"
                                                .to_string(),
                                        );
                                    }
                                },
                            }
                        } else {
                            dialog.error = Some(
                                "确认令牌缺失或已失效，未发送删除请求；请取消后重新打开确认。"
                                    .to_string(),
                            );
                        }
                    }
                }
            }
            self.real_ssh.fs_dialog = Some(dialog);
        }
    }
}
