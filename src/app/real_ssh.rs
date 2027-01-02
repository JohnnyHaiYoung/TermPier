//! App-side state and minimal UI for real SSH workspaces (B02).
//! Network ownership stays in crate::ssh worker; this module keeps only
//! projection state: parsers, statuses, open intents and small login prompts.

use super::icons::{paint_icon, UiIcon, ICON_STROKE};
use super::real_monitor::{HostMonitorUi, MonitorUiConfig, ProcessSignalDialogUi};
use super::real_ops::{
    DeleteTaskUi, EditConflictUi, EditorLoadingUi, EditorUi, FsDialogUi, SaveAsUi,
};
use super::real_sftp::SftpUiState;
use super::real_transfer::{
    RemoteClipboardUi, TransferConflictUi, TransferDialogUi, TransferTaskUi,
};
use super::widgets::{
    box_button, danger_button, dialog_footer_with_status, dialog_frame, dialog_title_bar,
    ic_button, ic_button_sized, primary_button, record_rect, secondary_button, text_width,
    truncate_to_width, DIALOG_FOOTER_GAP, DIALOG_FOOTER_HEIGHT, DIALOG_FOOTER_PAD_X,
    DIALOG_FOOTER_PAD_Y,
};
use super::*;
use crate::credentials::{
    credential_ref, unavailable_fallback_notice, unavailable_notice, CredentialCommand,
    CredentialResult, CredentialWorker,
};
use crate::host_tools::{self, ImportPreview};
use crate::m1::errors::{
    sanitize_text, ConfirmBinding, ConfirmToken, ErrorCategory, OperationState, SubmissionDecision,
};
use crate::m1::ids::{ChannelId, ConnectionGeneration, OperationId, WorkspaceId};
use crate::m1::task_ownership::{
    BackgroundOperation, BackgroundOperationKind, OperationCancelOutcome, OperationKey,
};
use crate::ssh::{ProxyRoute, RequestId, SshCommand, SshEvent, SshStatus, SshWorker};
use crate::theme::{font_bold, font_mono, font_ui, Palette};
use egui::{
    pos2, Align, Align2, Color32, Id, Layout, Margin, RichText, ScrollArea, Sense, Stroke, Ui,
    UiBuilder, Vec2,
};
use std::collections::{HashMap, HashSet};
use std::num::NonZeroU16;
use zeroize::{Zeroize, Zeroizing};

#[derive(Clone, Debug)]
pub(super) struct PendingOpen {
    pub cols: u32,
    pub rows: u32,
}

#[derive(Clone, Debug)]
pub(super) struct OpenFailure {
    pub reason: String,
}

#[derive(Clone, Debug)]
pub(super) struct RealWorkspace {
    pub config_host_id: String,
    pub display_name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub generation: u64,
    pub status: SshStatus,
    pub route_step: Option<String>,
    pub terminal_requests: HashMap<String, RequestId>,
    pub pending_opens: HashMap<RequestId, PendingOpen>,
    pub read_only: HashSet<String>,
    pub connecting_request: Option<RequestId>,
    pub open_failure: Option<OpenFailure>,
    pub last_sizes: HashMap<String, (u32, u32)>,
    pub last_resize_sent: HashMap<String, Instant>,
    pub scrollback: HashMap<String, usize>,
}

#[derive(Clone)]
pub(super) struct CredentialForgetUi {
    pub host_id: String,
    pub host_label: String,
    pub host_address: String,
    pub credential_ref: String,
    pub config_revision: u64,
    pub error: Option<String>,
    pub confirmation: Option<ConfirmToken>,
}

#[derive(Clone)]
pub(super) struct PendingCredentialDeleteUi {
    /// Owning real workspace id (an original host id or `host#independent-N`).
    /// Closing that exact workspace/generation releases this wait; closing a
    /// sibling workspace that shares the same config host never touches it.
    pub workspace_id: String,
    /// Connection generation captured when the delete command was sent.
    pub generation: u64,
    /// Config host id echoed by `CredentialResult::Deleted` and used to clear
    /// the config credential reference only for this exact target.
    pub config_host_id: String,
    pub credential_ref: String,
    pub operation_id: OperationId,
    /// Numeric request id of the CredentialCommand::Delete whose result may
    /// settle this exact pending record.
    pub request_id: u64,
}

/// Independent confirmation for an old credential reference left behind after
/// saving a new reference for a switched authentication method. Saving the new
/// credential never implies consent to delete the old one.
#[derive(Clone)]
pub(super) struct OldCredentialDeleteUi {
    pub workspace_id: String,
    pub config_host_id: String,
    pub host_label: String,
    pub host_address: String,
    pub old_credential_ref: String,
    pub new_credential_ref: String,
    pub generation: u64,
    pub config_revision: u64,
    pub error: Option<String>,
    pub confirmation: Option<ConfirmToken>,
}

pub(super) struct AuthPromptUi {
    route: Option<ProxyRoute>,
    pub workspace_id: String,
    pub config_host_id: String,
    pub display_name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    pub method: AuthMethod,
    pub identity_file: String,
    pub save_secret: bool,
    pub error: Option<String>,
    pub reconnect: bool,
    pub focus_first: bool,
    pub loading: bool,
    pub saved_reference: Option<String>,
    /// Numeric request id of the in-flight CredentialCommand::Load, if any.
    /// A result is applied only when this matches the captured identity.
    pub credential_request: Option<u64>,
}

#[derive(Clone, Debug)]
pub(super) struct HostKeyPromptUi {
    pub workspace_id: String,
    pub generation: u64,
    pub prompt_id: u64,
    pub host: String,
    pub port: u16,
    pub algorithm: String,
    pub fingerprint: String,
    pub changed: bool,
    pub previous: Vec<String>,
    /// One-shot confirmation token for accepting this exact host-key prompt.
    pub confirmation: Option<ConfirmToken>,
}

impl Drop for AuthPromptUi {
    fn drop(&mut self) {
        // Cancelled/abandoned prompts also wipe their in-memory password buffer.
        self.password.zeroize();
    }
}

#[derive(Clone)]
pub(super) struct KeyboardPromptUi {
    local_jump_credential: bool,
    pub host_id: String,
    pub generation: u64,
    pub prompt_id: u64,
    pub name: String,
    pub instructions: String,
    pub prompts: Vec<(String, bool)>,
    pub answers: Vec<String>,
    pub focus_first: bool,
}

impl Drop for KeyboardPromptUi {
    fn drop(&mut self) {
        for answer in &mut self.answers {
            answer.zeroize();
        }
    }
}

pub(super) struct TagEditorUi {
    pub host_id: String,
    pub text: String,
}

pub(super) struct ImportUi {
    pub text: String,
    pub preview: Option<ImportPreview>,
    pub error: Option<String>,
}

pub(super) struct ExportUi {
    pub path: String,
    pub ack: bool,
    pub error: Option<String>,
}

/// T21-B: the left rail is a real group filter, not merely a collapsible tree.
/// `All` / `Ungrouped` are always available; `Group(id)` matches the stable
/// config group id (direct membership only, like H5 `h.group === s.group`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum HostGroupFilter {
    #[default]
    All,
    Ungrouped,
    Group(String),
}

/// GATE-UI-H5-PRE: connection-status filter. Only a real `SshStatus::Connected`
/// workspace counts as connected; connecting/interrupted/failed/closed states
/// are all classified as not connected (the UI explains this in its tooltip).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HostStatusFilter {
    #[default]
    All,
    Connected,
    Disconnected,
}

impl HostStatusFilter {
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "全部状态",
            Self::Connected => "已连接",
            Self::Disconnected => "未连接",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Connected => "connected",
            Self::Disconnected => "disconnected",
        }
    }
}

/// One row of real egui geometry for the 7-column H5 server grid.
/// `host_id` is the stable config id; `row_rect.height()` is the fixed row height.
#[derive(Clone, Debug)]
pub(super) struct SshOverviewRowGeometry {
    pub host_id: String,
    pub host_name: String,
    pub selected: bool,
    pub cells: [egui::Rect; 7],
    pub row_rect: egui::Rect,
}

/// Actual cell rectangles from the last rendered server overview. Read-only
/// diagnostics for geometry tests; cleared whenever the overview is not shown.
#[derive(Clone, Debug)]
pub(super) struct SshOverviewGeometry {
    pub header: [egui::Rect; 7],
    pub header_rect: egui::Rect,
    pub rows: Vec<SshOverviewRowGeometry>,
}

/// GATE-UI-H5-PRE: the row More/right-click action menu is rendered by ssh.rs
/// because it must superset the legacy host menu (favorite/tag/forget) without
/// widening the shared menu model outside this task's write scope.
#[derive(Clone, Debug)]
pub(super) struct SshHostMenuUi {
    pub host_id: String,
    pub pos: [f32; 2],
    /// egui pass that opened the menu; the opening click must not be treated as
    /// an outside click in the same frame.
    pub opened_pass: u64,
}

pub(super) struct RealSshUi {
    pub worker: Option<SshWorker>,
    pub workspaces: HashMap<String, RealWorkspace>,
    pub screens: HashMap<String, vt100::Parser>,
    pub auth_prompt: Option<AuthPromptUi>,
    pub hostkey_prompt: Option<HostKeyPromptUi>,
    pub ki_prompt: Option<KeyboardPromptUi>,
    pub focus: Option<(String, String)>,
    next_request_id: RequestId,
    pub next_independent: u32,
    pub cred_worker: Option<CredentialWorker>,
    pub cred_status: Option<Result<(), String>>,
    pub cred_probed: bool,
    pub host_search: String,
    pub host_favorites_only: bool,
    pub host_tag_filter: String,
    pub host_group_filter: HostGroupFilter,
    pub host_status_filter: HostStatusFilter,
    pub ssh_overview_geometry: Option<SshOverviewGeometry>,
    pub ssh_host_menu: Option<SshHostMenuUi>,
    pub tag_editor: Option<TagEditorUi>,
    pub import_dialog: Option<ImportUi>,
    pub export_dialog: Option<ExportUi>,
    pub sftp: HashMap<String, SftpUiState>,
    pub remote_clipboard: Option<RemoteClipboardUi>,
    pub transfer_dialog: Option<TransferDialogUi>,
    pub transfer_conflicts: Vec<TransferConflictUi>,
    pub transfers: Vec<TransferTaskUi>,
    pub editor: Option<EditorUi>,
    pub editor_loading: Option<EditorLoadingUi>,
    pub edit_conflict: Option<EditConflictUi>,
    pub edit_save_as: Option<SaveAsUi>,
    pub fs_dialog: Option<FsDialogUi>,
    pub deletes: Vec<DeleteTaskUi>,
    pub monitor_hosts: HashMap<String, HostMonitorUi>,
    pub monitor_configs: HashMap<String, MonitorUiConfig>,
    pub monitor_signal_dialog: Option<ProcessSignalDialogUi>,
    pub credential_forget: Option<CredentialForgetUi>,
    pub old_credential_delete: Option<OldCredentialDeleteUi>,
    pub pending_credential_deletes: Vec<PendingCredentialDeleteUi>,
    /// Highest generation already used for a host workspace. Reopening the
    /// same host after a close starts above this watermark, so delayed events
    /// from the closed connection can never match the reopened workspace.
    pub retired_generations: HashMap<String, u64>,
}

impl Default for RealSshUi {
    fn default() -> Self {
        Self {
            worker: None,
            workspaces: HashMap::new(),
            screens: HashMap::new(),
            auth_prompt: None,
            hostkey_prompt: None,
            ki_prompt: None,
            focus: None,
            next_request_id: 1,
            next_independent: 0,
            cred_worker: None,
            cred_status: None,
            cred_probed: false,
            host_search: String::new(),
            host_favorites_only: false,
            host_tag_filter: String::new(),
            host_group_filter: HostGroupFilter::All,
            host_status_filter: HostStatusFilter::All,
            ssh_overview_geometry: None,
            ssh_host_menu: None,
            tag_editor: None,
            import_dialog: None,
            export_dialog: None,
            sftp: HashMap::new(),
            remote_clipboard: None,
            transfer_dialog: None,
            transfer_conflicts: Vec::new(),
            transfers: Vec::new(),
            editor: None,
            editor_loading: None,
            edit_conflict: None,
            edit_save_as: None,
            fs_dialog: None,
            deletes: Vec::new(),
            monitor_hosts: HashMap::new(),
            monitor_configs: HashMap::new(),
            monitor_signal_dialog: None,
            credential_forget: None,
            old_credential_delete: None,
            pending_credential_deletes: Vec::new(),
            retired_generations: HashMap::new(),
        }
    }
}

impl RealSshUi {
    pub(super) fn contains(&self, host_id: &str) -> bool {
        self.workspaces.contains_key(host_id)
    }
    pub(super) fn has_modal(&self) -> bool {
        self.auth_prompt.is_some()
            || self.hostkey_prompt.is_some()
            || self.ki_prompt.is_some()
            || self.tag_editor.is_some()
            || self.import_dialog.is_some()
            || self.export_dialog.is_some()
            || self.transfer_dialog.is_some()
            || !self.transfer_conflicts.is_empty()
            || self.editor.is_some()
            || self.editor_loading.is_some()
            || self.edit_conflict.is_some()
            || self.edit_save_as.is_some()
            || self.fs_dialog.is_some()
            || self.monitor_signal_dialog.is_some()
            || self.credential_forget.is_some()
            || self.old_credential_delete.is_some()
    }
    fn has_active_work(&self) -> bool {
        self.workspaces.values().any(|ws| {
            matches!(
                ws.status,
                SshStatus::Connecting
                    | SshStatus::VerifyingHostKey
                    | SshStatus::Authenticating
                    | SshStatus::Connected
                    | SshStatus::Interrupted { .. }
            )
        }) || !self.screens.is_empty() && self.worker.is_some()
    }
}

fn new_parser(rows: u32, cols: u32) -> vt100::Parser {
    let rows = NonZeroU16::new(rows.clamp(1, u16::MAX as u32) as u16).unwrap_or(NonZeroU16::MIN);
    let cols = NonZeroU16::new(cols.clamp(1, u16::MAX as u32) as u16).unwrap_or(NonZeroU16::MIN);
    vt100::Parser::new(rows, cols, 4000)
}

pub(super) fn status_text(status: &SshStatus) -> String {
    match status {
        SshStatus::Connecting => "连接中…".to_string(),
        SshStatus::VerifyingHostKey => "等待主机密钥确认…".to_string(),
        SshStatus::Authenticating => "正在认证…".to_string(),
        SshStatus::Connected => "已连接".to_string(),
        SshStatus::Closed => "连接已关闭".to_string(),
        SshStatus::Interrupted { reason } => format!("已中断：{reason}"),
        SshStatus::Failed { reason, .. } => format!("连接失败：{reason}"),
    }
}

#[allow(dead_code)]
fn status_color(p: &Palette, status: &SshStatus) -> Color32 {
    match status {
        SshStatus::Connected => p.ok,
        SshStatus::Failed { .. } | SshStatus::Interrupted { .. } => p.danger,
        _ => p.warn,
    }
}

/// Encodes egui text/special-key events into bytes for a remote PTY.
fn encode_terminal_events(events: &[egui::Event]) -> Vec<u8> {
    let mut out = Vec::new();
    for event in events {
        match event {
            egui::Event::Text(text) => {
                if !text.is_empty() {
                    out.extend_from_slice(text.as_bytes());
                }
            }
            egui::Event::Ime(egui::ImeEvent::Commit(text)) => {
                if !text.is_empty() {
                    out.extend_from_slice(text.as_bytes());
                }
            }
            egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => {
                if modifiers.ctrl && !modifiers.alt && !modifiers.mac_cmd {
                    if !modifiers.shift {
                        let ctrl = match key {
                            egui::Key::A => Some(0x01),
                            egui::Key::B => Some(0x02),
                            egui::Key::D => Some(0x04),
                            egui::Key::E => Some(0x05),
                            egui::Key::G => Some(0x07),
                            egui::Key::H => Some(0x08),
                            egui::Key::K => Some(0x0b),
                            egui::Key::L => Some(0x0c),
                            egui::Key::N => Some(0x0e),
                            egui::Key::O => Some(0x0f),
                            egui::Key::P => Some(0x10),
                            egui::Key::R => Some(0x12),
                            egui::Key::U => Some(0x15),
                            egui::Key::X => Some(0x18),
                            egui::Key::Y => Some(0x19),
                            egui::Key::Z => Some(0x1a),
                            _ => None,
                        };
                        if let Some(ctrl) = ctrl {
                            out.push(ctrl);
                        }
                    }
                    continue;
                }
                match key {
                    egui::Key::Enter => out.extend_from_slice(b"\r"),
                    egui::Key::Backspace => out.push(0x7f),
                    egui::Key::Tab => out.push(b'\t'),
                    egui::Key::Escape => out.push(0x1b),
                    egui::Key::ArrowUp => out.extend_from_slice(b"\x1b[A"),
                    egui::Key::ArrowDown => out.extend_from_slice(b"\x1b[B"),
                    egui::Key::ArrowRight => out.extend_from_slice(b"\x1b[C"),
                    egui::Key::ArrowLeft => out.extend_from_slice(b"\x1b[D"),
                    egui::Key::Home => out.extend_from_slice(b"\x1b[H"),
                    egui::Key::End => out.extend_from_slice(b"\x1b[F"),
                    egui::Key::Delete => out.extend_from_slice(b"\x1b[3~"),
                    egui::Key::Insert => out.extend_from_slice(b"\x1b[2~"),
                    egui::Key::PageUp => out.extend_from_slice(b"\x1b[5~"),
                    egui::Key::PageDown => out.extend_from_slice(b"\x1b[6~"),
                    _ => {}
                }
            }
            _ => {}
        }
    }
    out
}

fn ansi_index(p: &Palette, idx: u8) -> Color32 {
    if idx < 16 {
        return p.terminal_ansi()[idx as usize];
    }
    if idx < 232 {
        let i = idx as u32 - 16;
        let steps = [0u8, 95, 135, 175, 215, 255];
        let r = steps[((i / 36) % 6) as usize];
        let g = steps[((i / 6) % 6) as usize];
        let b = steps[(i % 6) as usize];
        return Color32::from_rgb(r, g, b);
    }
    let v = 8u8.saturating_add((idx - 232).saturating_mul(10));
    Color32::from_rgb(v, v, v)
}

fn vt_color(p: &Palette, color: vt100::Color, default: Color32, bold: bool) -> Color32 {
    match color {
        vt100::Color::Default => default,
        vt100::Color::Idx(idx) => {
            if bold && idx < 8 {
                ansi_index(p, idx + 8)
            } else {
                ansi_index(p, idx)
            }
        }
        vt100::Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
    }
}

impl TermPierApp {
    fn real_ssh_apply_host_prefs(&self, config_host_id: &str, prompt: &mut AuthPromptUi) {
        if let Some(host) = self.config.host(config_host_id) {
            prompt.method = host.auth_method;
            prompt.identity_file = host.identity_file.clone().unwrap_or_default();
        }
    }

    /// Bind a host-key acceptance decision to target, connection generation and
    /// the worker prompt id (the prompt-version). Fingerprint/algorithm/changed
    /// are part of the target, so any change invalidates the confirmation.
    fn host_key_confirmation_binding(prompt: &HostKeyPromptUi) -> Option<ConfirmBinding> {
        let generation = ConnectionGeneration::new(prompt.generation).ok()?;
        Some(ConfirmBinding::new(
            "ssh.host_key.accept",
            format!(
                "hostkey:{}:{}:{}:{}:{}:{}",
                prompt.workspace_id,
                prompt.host,
                prompt.port,
                prompt.algorithm,
                prompt.fingerprint,
                prompt.changed
            ),
            generation,
            prompt.prompt_id,
        ))
    }

    /// Binding of the currently open host-key prompt, when it carries a token.
    pub fn pending_host_key_binding(&self) -> Option<ConfirmBinding> {
        let prompt = self.real_ssh.hostkey_prompt.as_ref()?;
        Self::host_key_confirmation_binding(prompt)
    }

    /// SubmissionGate state for an accepted host-key binding.
    pub fn host_key_submission_state(&self, binding: &ConfirmBinding) -> Option<OperationState> {
        self.submission_gate.state_for(binding)
    }

    fn cancel_pending_hostkey_confirmation(&mut self) {
        let token = self
            .real_ssh
            .hostkey_prompt
            .as_ref()
            .and_then(|prompt| prompt.confirmation.clone());
        if let Some(token) = token {
            self.confirm_gate.cancel(&token);
        }
    }

    fn send_host_key_reject(&self, prompt: &HostKeyPromptUi) {
        if let Some(worker) = self.real_ssh.worker.as_ref() {
            let _ = worker.send(SshCommand::HostKeyDecision {
                host_id: prompt.workspace_id.clone(),
                generation: prompt.generation,
                prompt_id: prompt.prompt_id,
                accept: false,
            });
        }
    }

    fn real_ssh_finish_prompt_setup(&mut self, mut prompt: AuthPromptUi) {
        match ProxyRoute::resolve(&self.config, &prompt.config_host_id) {
            Ok(route) => prompt.route = Some(route),
            Err(reason) => {
                self.set_notice(NoticeKind::Warn, reason.to_owned());
                return;
            }
        }
        // A new prompt supersedes any previous one: abandon its pending
        // credential load before replacing the target.
        if let Some(old_prompt) = self.real_ssh.auth_prompt.take() {
            if let Some(request_id) = old_prompt.credential_request {
                self.abandon_credential_operation(
                    BackgroundOperationKind::CredentialLoad,
                    request_id,
                );
            }
        }
        self.real_ssh_ensure_cred_worker();
        let config_id = prompt.config_host_id.clone();
        let expected_ref =
            credential_ref(self.profile.dir_name(), &config_id, prompt.method.db_str());
        let saved_ref = self
            .config
            .host(&config_id)
            .and_then(|host| host.credential_ref.clone())
            .filter(|reference| reference == &expected_ref);
        if let Some(reference) = saved_ref {
            let can_save_kind =
                matches!(prompt.method, AuthMethod::Password | AuthMethod::PublicKey);
            let key_ready =
                prompt.method != AuthMethod::PublicKey || !prompt.identity_file.trim().is_empty();
            if can_save_kind && key_ready {
                match &self.real_ssh.cred_status {
                    Some(Err(reason)) => {
                        prompt.error = Some(unavailable_fallback_notice(&reason));
                        prompt.save_secret = false;
                    }
                    _ => {
                        let target_generation = self.credential_target_generation(&prompt);
                        let request_id = self.next_ssh_request_id();
                        let sent = self.real_ssh.cred_worker.as_ref().is_some_and(|worker| {
                            worker.send(CredentialCommand::Load {
                                request_id,
                                host_id: config_id,
                                reference: reference.clone(),
                            })
                        });
                        if sent {
                            if let Some(key) = OperationKey::request(
                                &prompt.workspace_id,
                                target_generation,
                                request_id,
                            ) {
                                self.runtime.operation_ledger_mut().begin(
                                    key,
                                    BackgroundOperationKind::CredentialLoad,
                                    None,
                                );
                            }
                            prompt.loading = true;
                            prompt.saved_reference = Some(reference);
                            prompt.credential_request = Some(request_id);
                            self.real_ssh.auth_prompt = Some(prompt);
                        } else {
                            prompt.error =
                                Some("无法发送凭据加载请求：后台凭据工作线程不可用。".to_string());
                            prompt.save_secret = false;
                            self.real_ssh.auth_prompt = Some(prompt);
                        }
                        return;
                    }
                }
            }
        }
        self.real_ssh.auth_prompt = Some(prompt);
    }

    pub(super) fn real_ssh_begin_auth_for_config(&mut self, host: &SshHostConfig) {
        let mut prompt = AuthPromptUi {
            route: None,
            workspace_id: host.id.clone(),
            config_host_id: host.id.clone(),
            display_name: host.name.clone(),
            host: host.address.clone(),
            port: host.port,
            username: host.username.clone(),
            password: String::new(),
            method: host.auth_method,
            identity_file: host.identity_file.clone().unwrap_or_default(),
            save_secret: false,
            error: None,
            reconnect: false,
            focus_first: true,
            loading: false,
            saved_reference: None,
            credential_request: None,
        };
        self.real_ssh_apply_host_prefs(&host.id, &mut prompt);
        self.real_ssh_finish_prompt_setup(prompt);
    }

    pub(super) fn real_ssh_begin_reconnect(&mut self, workspace_id: &str) {
        let Some(ws) = self.real_ssh.workspaces.get(workspace_id).cloned() else {
            return;
        };
        let mut prompt = AuthPromptUi {
            route: None,
            workspace_id: workspace_id.to_string(),
            config_host_id: ws.config_host_id.clone(),
            display_name: ws.display_name,
            host: ws.host,
            port: ws.port,
            username: ws.username,
            password: String::new(),
            method: AuthMethod::Password,
            identity_file: String::new(),
            save_secret: false,
            error: None,
            reconnect: true,
            focus_first: true,
            loading: false,
            saved_reference: None,
            credential_request: None,
        };
        self.real_ssh_apply_host_prefs(&ws.config_host_id, &mut prompt);
        self.real_ssh_finish_prompt_setup(prompt);
    }

    pub(super) fn real_ssh_begin_independent(&mut self, workspace_id: &str) {
        let Some(ws) = self.real_ssh.workspaces.get(workspace_id).cloned() else {
            return;
        };
        self.real_ssh.next_independent += 1;
        let number = self.real_ssh.next_independent;
        let new_workspace = format!("{}#independent-{}", ws.config_host_id, number);
        let display_name = format!("{} · 独立连接 {number}", ws.display_name);
        let mut prompt = AuthPromptUi {
            route: None,
            workspace_id: new_workspace,
            config_host_id: ws.config_host_id.clone(),
            display_name,
            host: ws.host,
            port: ws.port,
            username: ws.username,
            password: String::new(),
            method: AuthMethod::Password,
            identity_file: String::new(),
            save_secret: false,
            error: None,
            reconnect: false,
            focus_first: true,
            loading: false,
            saved_reference: None,
            credential_request: None,
        };
        self.real_ssh_apply_host_prefs(&ws.config_host_id, &mut prompt);
        self.real_ssh_finish_prompt_setup(prompt);
    }

    /// M1-T11: the generation a login prompt is targeting. A reconnect prompt
    /// will increment the existing workspace generation when submitted, so its
    /// credential load is recorded against that same next generation.
    fn credential_target_generation(&self, prompt: &AuthPromptUi) -> u64 {
        match self
            .real_ssh
            .workspaces
            .get(&prompt.workspace_id)
            .map(|ws| ws.generation)
        {
            Some(current) if prompt.reconnect => current.saturating_add(1).max(1),
            Some(current) => current,
            None => self
                .real_ssh
                .retired_generations
                .get(&prompt.workspace_id)
                .copied()
                .unwrap_or(0)
                .saturating_add(1)
                .max(1),
        }
    }

    /// The ledger record for one exact credential request (if it still exists).
    fn credential_operation(
        &self,
        kind: BackgroundOperationKind,
        request_id: u64,
    ) -> Option<BackgroundOperation> {
        let request_id = crate::m1::ids::RequestId::new(request_id).ok()?;
        self.runtime
            .operation_ledger()
            .operation_for_request(kind, request_id)
            .cloned()
    }

    /// Locally abandons one credential operation so a late worker result can
    /// no longer settle it or update any prompt/config target.
    fn abandon_credential_operation(&mut self, kind: BackgroundOperationKind, request_id: u64) {
        if let Some(operation) = self.credential_operation(kind, request_id) {
            if operation.is_active() {
                let _ = self
                    .runtime
                    .operation_ledger_mut()
                    .cancel(&operation.operation_id);
            }
        }
    }

    fn handle_credential_result(&mut self, ctx: &egui::Context, result: CredentialResult) {
        match result {
            CredentialResult::Probe { request_id, result } => {
                // The probe result is accepted only for the live request record
                // created when the probe command was sent.
                let Some(operation) =
                    self.credential_operation(BackgroundOperationKind::CredentialProbe, request_id)
                else {
                    return;
                };
                if !operation.is_active() {
                    return;
                }
                if !self
                    .runtime
                    .operation_ledger_mut()
                    .finish(&operation.operation_id, result.is_ok())
                {
                    return;
                }
                self.real_ssh.cred_status = Some(result.clone());
                if let Err(reason) = result {
                    if let Some(prompt) = self.real_ssh.auth_prompt.as_mut() {
                        if prompt.error.is_none() && !prompt.loading {
                            prompt.error = Some(format!(
                                "系统凭据库不可用：{reason}。仅本次使用仍可登录；其他入口照常可用。"
                            ));
                            prompt.save_secret = false;
                        }
                    }
                }
            }
            CredentialResult::Loaded {
                request_id,
                host_id,
                reference,
                result,
            } => {
                // A Load result is accepted only while its exact ledger record
                // exists and is active. A cancelled/superseded prompt or a
                // different target can never consume it.
                let Some(operation) =
                    self.credential_operation(BackgroundOperationKind::CredentialLoad, request_id)
                else {
                    return;
                };
                if !operation.is_active() {
                    if let Some(prompt) = self.real_ssh.auth_prompt.as_mut() {
                        if prompt.credential_request == Some(request_id) {
                            prompt.loading = false;
                            prompt.saved_reference = None;
                            prompt.credential_request = None;
                            prompt.error = Some(
                                "已保存凭据的加载已失效或被取消；请重试或取消后重新打开登录。"
                                    .to_string(),
                            );
                        }
                    }
                    return;
                }
                let matches_prompt = self.real_ssh.auth_prompt.as_ref().is_some_and(|p| {
                    p.loading
                        && p.credential_request == Some(request_id)
                        && p.saved_reference.as_deref() == Some(reference.as_str())
                        && p.config_host_id == host_id
                });
                if !matches_prompt {
                    let _ = self
                        .runtime
                        .operation_ledger_mut()
                        .finish(&operation.operation_id, false);
                    return;
                }
                if !self
                    .runtime
                    .operation_ledger_mut()
                    .finish(&operation.operation_id, result.is_ok())
                {
                    return;
                }
                let Some(mut prompt) = self.real_ssh.auth_prompt.take() else {
                    return;
                };
                prompt.loading = false;
                prompt.saved_reference = None;
                prompt.credential_request = None;
                match result {
                    Ok(Some(secret)) => {
                        self.real_ssh_submit_auth(ctx, prompt, Some(secret));
                    }
                    Ok(None) => {
                        prompt.error = Some(
                            "未找到已保存的凭据（可能已被删除）；请重新输入，本次为仅本次使用。"
                                .to_string(),
                        );
                        self.real_ssh.auth_prompt = Some(prompt);
                    }
                    Err(reason) => {
                        self.real_ssh.cred_status = Some(Err(reason.clone()));
                        prompt.error = Some(unavailable_fallback_notice(&reason));
                        prompt.save_secret = false;
                        self.real_ssh.auth_prompt = Some(prompt);
                    }
                }
            }
            CredentialResult::Deleted {
                request_id,
                host_id,
                reference,
                result,
            } => {
                // Match the exact capture (request id plus config target and
                // reference) stored when the delete was sent. Ownership is the
                // pending record's workspace/generation, never the active tab.
                let pending_index =
                    self.real_ssh
                        .pending_credential_deletes
                        .iter()
                        .position(|pending| {
                            pending.request_id == request_id
                                && pending.config_host_id == host_id
                                && pending.credential_ref == reference
                        });
                let mismatched_pending =
                    self.real_ssh
                        .pending_credential_deletes
                        .iter()
                        .any(|pending| {
                            pending.request_id == request_id
                                && (pending.config_host_id != host_id
                                    || pending.credential_ref != reference)
                        });
                if mismatched_pending {
                    if let Some(operation) = self
                        .credential_operation(BackgroundOperationKind::CredentialDelete, request_id)
                    {
                        if operation.is_active() {
                            let _ = self
                                .runtime
                                .operation_ledger_mut()
                                .finish(&operation.operation_id, false);
                        }
                    }
                    return;
                }
                let operation = self
                    .credential_operation(BackgroundOperationKind::CredentialDelete, request_id);
                // A matching result that arrives after the owning workspace's
                // connection failed/cancelled/closed (ledger record inactive or
                // removed) must still settle the pending wait exactly once, as
                // an unknown outcome — never as a successful deletion.
                let inactive = match operation.as_ref() {
                    Some(operation) => !operation.is_active(),
                    None => true,
                };
                if inactive {
                    if let Some(index) = pending_index {
                        let pending = self.real_ssh.pending_credential_deletes.remove(index);
                        let _ = self
                            .submission_gate
                            .settle_failure(&pending.operation_id, ErrorCategory::OutcomeUnknown);
                        self.set_notice(
                            NoticeKind::Warn,
                            "连接已中断或凭据删除任务已失效：迟到的删除回执按结果未知处理，请核对系统凭据库；未将其视为删除成功。"
                                .to_string(),
                        );
                    }
                    return;
                }
                let Some(operation) = operation else {
                    return;
                };
                if !self
                    .runtime
                    .operation_ledger_mut()
                    .finish(&operation.operation_id, result.is_ok())
                {
                    return;
                }
                let pending_delete = pending_index
                    .map(|index| self.real_ssh.pending_credential_deletes.remove(index));
                if let Some(pending) = pending_delete {
                    if result.is_ok() {
                        let _ = self.submission_gate.settle_success(&pending.operation_id);
                    } else {
                        let _ = self
                            .submission_gate
                            .settle_failure(&pending.operation_id, ErrorCategory::ServerFailure);
                    }
                }
                match result {
                    Ok(()) => {
                        let mut cfg_err = None;
                        let should_clear = self.config.ssh_hosts.iter().any(|h| {
                            h.id == host_id
                                && h.credential_ref.as_deref() == Some(reference.as_str())
                        });
                        if should_clear {
                            let mut updated = self.config.clone();
                            if let Some(host) =
                                updated.ssh_hosts.iter_mut().find(|h| h.id == host_id)
                            {
                                host.credential_ref = None;
                            }
                            match self.store.save_config(&updated) {
                                Ok(new_config) => self.config = new_config,
                                Err(err) => cfg_err = Some(err.to_string()),
                            }
                        }
                        if let Some(err) = cfg_err {
                            self.set_notice(
                                NoticeKind::Warn,
                                format!("凭据已删除，但更新配置引用失败：{err}"),
                            );
                        } else {
                            self.set_notice(
                                NoticeKind::Success,
                                "已从系统凭据库删除保存的凭据。".to_string(),
                            );
                        }
                    }
                    Err(reason) => {
                        self.set_notice(
                            NoticeKind::Warn,
                            format!("删除系统凭据库中的凭据失败：{reason}。配置引用保持不变。"),
                        );
                    }
                }
            }
        }
    }

    /// Bind an old-credential deletion confirmation to the host/config target,
    /// old reference, current new reference, config revision and workspace
    /// generation. Saving the new credential never opens this token.
    fn old_credential_delete_binding(dialog: &OldCredentialDeleteUi) -> Option<ConfirmBinding> {
        let generation = ConnectionGeneration::new(dialog.config_revision.max(1)).ok()?;
        use sha2::{Digest, Sha256};
        let material = format!(
            "credentials.delete_old|{}|{}|{}|{}|{}|{}|{}",
            dialog.workspace_id,
            dialog.config_host_id,
            dialog.generation,
            dialog.old_credential_ref,
            dialog.new_credential_ref,
            dialog.config_revision,
            dialog.host_label
        );
        let digest = Sha256::digest(material.as_bytes());
        let mut first = [0u8; 8];
        first.copy_from_slice(&digest[..8]);
        let version = u64::from_be_bytes(first);
        Some(ConfirmBinding::new(
            "credentials.delete_old",
            format!(
                "credential.delete_old:{}:{}",
                dialog.config_host_id, dialog.old_credential_ref
            ),
            generation,
            version,
        ))
    }

    /// Binding of the current old-credential independent confirmation.
    pub fn pending_old_credential_binding(&self) -> Option<ConfirmBinding> {
        let dialog = self.real_ssh.old_credential_delete.as_ref()?;
        Self::old_credential_delete_binding(dialog)
    }

    /// SubmissionGate state for an old-credential deletion confirmation.
    pub fn old_credential_submission_state(
        &self,
        binding: &ConfirmBinding,
    ) -> Option<OperationState> {
        self.submission_gate.state_for(binding)
    }

    fn credential_forget_binding(
        host_id: &str,
        credential_ref: &str,
        revision: u64,
    ) -> Option<ConfirmBinding> {
        let generation = ConnectionGeneration::new(revision.max(1)).ok()?;
        use sha2::{Digest, Sha256};
        let material = format!("credentials.delete|{host_id}|{credential_ref}|{revision}");
        let digest = Sha256::digest(material.as_bytes());
        let mut first = [0u8; 8];
        first.copy_from_slice(&digest[..8]);
        let version = u64::from_be_bytes(first);
        Some(ConfirmBinding::new(
            "credentials.delete",
            format!("credential.delete:{host_id}:{credential_ref}"),
            generation,
            version,
        ))
    }

    /// Binding of the currently open "forget saved credential" confirmation.
    pub fn pending_credential_forget_binding(&self) -> Option<ConfirmBinding> {
        let dialog = self.real_ssh.credential_forget.as_ref()?;
        Self::credential_forget_binding(
            &dialog.host_id,
            &dialog.credential_ref,
            dialog.config_revision,
        )
    }

    /// SubmissionGate state for a saved-credential deletion.
    pub fn credential_forget_submission_state(
        &self,
        binding: &ConfirmBinding,
    ) -> Option<OperationState> {
        self.submission_gate.state_for(binding)
    }

    pub(super) fn real_ssh_forget_credential(&mut self, config_host_id: &str) {
        let Some(host) = self.config.host(config_host_id).cloned() else {
            return;
        };
        let Some(reference) = host.credential_ref.clone() else {
            return;
        };
        if let Some(old) = self.real_ssh.credential_forget.take() {
            if let Some(token) = &old.confirmation {
                self.confirm_gate.cancel(token);
            }
        }
        let mut dialog = CredentialForgetUi {
            host_id: host.id.clone(),
            host_label: host.name.clone(),
            host_address: host.address.clone(),
            credential_ref: reference,
            config_revision: self.config.revision() as u64,
            error: None,
            confirmation: None,
        };
        dialog.confirmation = Self::credential_forget_binding(
            &dialog.host_id,
            &dialog.credential_ref,
            dialog.config_revision,
        )
        .map(|binding| {
            self.confirm_gate.open(
                binding.action,
                binding.target,
                binding.generation,
                binding.version,
            )
        });
        self.real_ssh.credential_forget = Some(dialog);
    }

    fn real_ssh_persist_auth_prefs(
        &mut self,
        config_host_id: &str,
        method: AuthMethod,
        identity: Option<&str>,
    ) {
        let mut changed = false;
        if let Some(host) = self
            .config
            .ssh_hosts
            .iter_mut()
            .find(|h| h.id == config_host_id)
        {
            if host.auth_method != method {
                host.auth_method = method;
                changed = true;
            }
            if method == AuthMethod::PublicKey {
                let path = identity
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .map(str::to_string);
                if path.is_some() && host.identity_file != path {
                    host.identity_file = path;
                    changed = true;
                }
            }
        }
        if changed {
            match self.store.save_config(&self.config) {
                Ok(new_config) => self.config = new_config,
                Err(err) => self.set_notice(
                    NoticeKind::Warn,
                    format!("认证方式偏好保存失败（本次登录不受影响）：{err}"),
                ),
            }
        }
    }

    pub(super) fn ssh_host_visible(&self, host: &SshHostConfig) -> bool {
        let group_matches = match &self.real_ssh.host_group_filter {
            HostGroupFilter::All => true,
            HostGroupFilter::Ungrouped => host.group_id.is_none(),
            HostGroupFilter::Group(id) => host.group_id.as_deref() == Some(id.as_str()),
        };
        let connected = self.ssh_host_is_connected(&host.id);
        let status_matches = match self.real_ssh.host_status_filter {
            HostStatusFilter::All => true,
            HostStatusFilter::Connected => connected,
            HostStatusFilter::Disconnected => !connected,
        };
        if !group_matches || !status_matches {
            return false;
        }
        // Favorites + tag are the existing host_tools filters; query matching
        // is local and adds the free-form notes field required by the H5 search.
        if !host_tools::host_matches_filter(
            &self.config,
            host,
            "",
            self.real_ssh.host_favorites_only,
            Some(&self.real_ssh.host_tag_filter),
        ) {
            return false;
        }
        let query = self.real_ssh.host_search.trim().to_lowercase();
        if query.is_empty() {
            return true;
        }
        let tag_names = self.config.host_tag_names(host);
        let haystack = format!(
            "{} {} {} {} {} {}",
            host.name,
            host.address,
            host.username,
            host.env.label(),
            tag_names.join(" "),
            host.notes
        )
        .to_lowercase();
        query
            .split_whitespace()
            .all(|token| haystack.contains(token))
    }

    pub(super) fn ssh_host_filter_active(&self) -> bool {
        !self.real_ssh.host_search.trim().is_empty()
            || self.real_ssh.host_favorites_only
            || !self.real_ssh.host_tag_filter.trim().is_empty()
            || self.real_ssh.host_group_filter != HostGroupFilter::All
            || self.real_ssh.host_status_filter != HostStatusFilter::All
    }

    /// Clear every server-list filter, including the group rail selection.
    pub fn clear_ssh_host_filters(&mut self) {
        self.real_ssh.host_search.clear();
        self.real_ssh.host_favorites_only = false;
        self.real_ssh.host_tag_filter.clear();
        self.real_ssh.host_group_filter = HostGroupFilter::All;
        self.real_ssh.host_status_filter = HostStatusFilter::All;
    }

    /// Stable, test/accessibility-friendly key for the current group filter:
    /// `all`, `ungrouped`, or `group:<stable group id>`.
    pub fn ssh_group_filter_key(&self) -> String {
        match &self.real_ssh.host_group_filter {
            HostGroupFilter::All => "all".to_string(),
            HostGroupFilter::Ungrouped => "ungrouped".to_string(),
            HostGroupFilter::Group(id) => format!("group:{id}"),
        }
    }

    pub fn ssh_status_filter_key(&self) -> &'static str {
        self.real_ssh.host_status_filter.key()
    }

    pub fn ssh_tag_filter(&self) -> Option<&str> {
        let tag = self.real_ssh.host_tag_filter.trim();
        if tag.is_empty() {
            None
        } else {
            Some(tag)
        }
    }

    pub fn ssh_host_filters_active(&self) -> bool {
        self.ssh_host_filter_active()
    }

    pub fn ssh_host_is_connected(&self, host_id: &str) -> bool {
        self.connected_workspace_id(host_id).is_some()
    }

    /// Prefer the original session, then a stable live independent session.
    pub(super) fn connected_workspace_id(&self, host_id: &str) -> Option<&str> {
        self.real_ssh
            .workspaces
            .iter()
            .filter(|(_, ws)| {
                ws.config_host_id == host_id && matches!(ws.status, SshStatus::Connected)
            })
            .map(|(id, _)| id.as_str())
            .min_by_key(|&id| (id != host_id, id))
    }

    /// Real egui cell rectangles (header + each rendered host row) recorded by
    /// the last overview render. Row tuple: (stable host id, name, selected,
    /// 7 cell slots, full row rect). Row height is `row_rect.height()`.
    pub fn ssh_overview_geometry(
        &self,
    ) -> Option<(
        [egui::Rect; 7],
        Vec<(String, String, bool, [egui::Rect; 7], egui::Rect)>,
        egui::Rect,
    )> {
        self.real_ssh.ssh_overview_geometry.as_ref().map(|g| {
            (
                g.header,
                g.rows
                    .iter()
                    .map(|row| {
                        (
                            row.host_id.clone(),
                            row.host_name.clone(),
                            row.selected,
                            row.cells,
                            row.row_rect,
                        )
                    })
                    .collect(),
                g.header_rect,
            )
        })
    }

    fn real_ssh_commit_config(&mut self, updated: ConfigState, context: &str) -> bool {
        match self.store.save_config(&updated) {
            Ok(new_config) => {
                self.config = new_config;
                true
            }
            Err(err) => {
                self.set_notice(NoticeKind::Warn, format!("{context}保存失败：{err}"));
                false
            }
        }
    }

    pub(super) fn real_ssh_toggle_favorite(&mut self, host_id: &str) {
        let mut updated = self.config.clone();
        let Some(host) = updated.ssh_hosts.iter_mut().find(|h| h.id == host_id) else {
            return;
        };
        host.favorite = !host.favorite;
        let favorite = host.favorite;
        if self.real_ssh_commit_config(updated, "收藏状态") {
            self.set_notice(
                NoticeKind::Info,
                if favorite {
                    "已收藏该主机（本地非敏感元数据）。"
                } else {
                    "已取消收藏该主机。"
                },
            );
        }
    }

    pub(super) fn real_ssh_open_tag_editor(&mut self, host_id: &str) {
        let Some(host) = self.config.host(host_id) else {
            return;
        };
        let text = self.config.host_tag_names(host).join(", ");
        let host_id = host.id.clone();
        self.real_ssh.tag_editor = Some(TagEditorUi { host_id, text });
    }

    pub(super) fn real_ssh_open_import(&mut self) {
        self.real_ssh.import_dialog = Some(ImportUi {
            text: String::new(),
            preview: None,
            error: None,
        });
    }

    pub(super) fn real_ssh_open_export(&mut self) {
        let parent = self
            .store
            .path()
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."));
        let path = parent.join("termpier-safe-export.json");
        self.real_ssh.export_dialog = Some(ExportUi {
            path: path.to_string_lossy().to_string(),
            ack: false,
            error: None,
        });
    }

    fn real_ssh_touch_last_used(&mut self, config_host_id: &str) {
        let now = host_tools::unix_now_secs();
        let mut updated = self.config.clone();
        if host_tools::mark_host_used(&mut updated, config_host_id, now) {
            // Keep the config snapshot in sync without interrupting a connection.
            if let Err(err) = self.store.save_config(&updated) {
                self.set_notice(NoticeKind::Warn, format!("最近使用时间保存失败：{err}"));
            } else if let Ok(new_config) = self.store.load_config() {
                self.config = new_config;
                // T18: a successful connect touches last_used_at, which advances
                // the config revision after CredentialSaved opened the old-credential
                // confirmation. That timestamp-only save is not a target/version
                // change, so refresh the pending dialog's revision and token. A real
                // peer/config change (e.g. added group) never passes through here and
                // still invalidates the confirmation.
                let target_matches =
                    self.real_ssh
                        .old_credential_delete
                        .as_ref()
                        .is_some_and(|dialog| {
                            dialog.config_host_id == config_host_id
                                && self
                                    .config
                                    .host(&dialog.config_host_id)
                                    .and_then(|host| host.credential_ref.as_deref())
                                    == Some(dialog.new_credential_ref.as_str())
                                && self
                                    .real_ssh
                                    .workspaces
                                    .get(&dialog.workspace_id)
                                    .is_some_and(|ws| ws.generation == dialog.generation)
                        });
                if target_matches {
                    if let Some(dialog) = self.real_ssh.old_credential_delete.as_mut() {
                        if let Some(old_token) = dialog.confirmation.take() {
                            self.confirm_gate.cancel(&old_token);
                        }
                        dialog.config_revision = self.config.revision() as u64;
                        dialog.confirmation =
                            Self::old_credential_delete_binding(dialog).map(|binding| {
                                self.confirm_gate.open(
                                    binding.action,
                                    binding.target,
                                    binding.generation,
                                    binding.version,
                                )
                            });
                    }
                }
            }
        }
    }

    pub(super) fn next_ssh_request_id(&mut self) -> RequestId {
        let id = self.real_ssh.next_request_id.max(1);
        self.real_ssh.next_request_id = id.wrapping_add(1).max(1);
        id
    }

    /// Initial cols/rows are computed from actual egui font metrics and the same
    /// layout rules the terminal panel will use, before request_pty is sent.
    fn real_ssh_initial_grid(&self, ctx: &egui::Context, workspace_id: &str) -> (u32, u32) {
        let font_size = f32::from(self.settings.terminal_font_size);
        let term_font = font_mono(font_size);
        let char_w = ctx.fonts(|f| f.glyph_width(&term_font, 'M')).max(1.0);
        let line_h = font_size * 1.48;
        let width = if self.last_content_width > 0.0 {
            self.last_content_width
        } else {
            ctx.screen_rect().width()
        };
        let plan = layout::compute_layout(
            width,
            self.layout_for(workspace_id),
            self.focus_hosts.contains(workspace_id),
            layout::terminal_min_width(char_w, 44.0),
        );
        let cols = (((plan.terminal_width - 30.0) / char_w).floor() as i64).max(20) as u32;
        let central_h = (ctx.screen_rect().height() - 48.0 - 28.0).max(120.0);
        let rows = ((((central_h - 36.0 - 24.0).max(60.0)) / line_h).floor() as i64).max(3) as u32;
        (cols, rows)
    }

    fn real_ssh_submit_auth(
        &mut self,
        ctx: &egui::Context,
        mut prompt: AuthPromptUi,
        saved_secret: Option<Zeroizing<String>>,
    ) {
        // Submitting the prompt supersedes any still-pending credential load:
        // a late result must never be applied to the connection attempt.
        if let Some(request_id) = prompt.credential_request.take() {
            self.abandon_credential_operation(BackgroundOperationKind::CredentialLoad, request_id);
        }
        let route = match ProxyRoute::resolve(&self.config, &prompt.config_host_id) {
            Ok(route)
                if route.matches_target(&prompt.host, prompt.port, &prompt.username)
                    && prompt
                        .route
                        .as_ref()
                        .is_some_and(|shown| shown.same_path(&route)) =>
            {
                route
            }
            Ok(_) => {
                self.set_notice(
                    NoticeKind::Warn,
                    "SSH 路径、账号或认证配置已变化，请从服务器列表重新连接。",
                );
                return;
            }
            Err(reason) => {
                self.set_notice(NoticeKind::Warn, reason.to_owned());
                return;
            }
        };
        let mut password = match saved_secret {
            Some(secret) => secret,
            None => Zeroizing::new(std::mem::take(&mut prompt.password)),
        };
        if matches!(
            prompt.method,
            AuthMethod::Agent | AuthMethod::KeyboardInteractive
        ) {
            password = Zeroizing::new(String::new());
        }
        let save_credential_ref = if prompt.save_secret
            && matches!(prompt.method, AuthMethod::Password | AuthMethod::PublicKey)
            && matches!(self.real_ssh.cred_status, Some(Ok(())))
        {
            Some(credential_ref(
                self.profile.dir_name(),
                &prompt.config_host_id,
                prompt.method.db_str(),
            ))
        } else {
            None
        };
        let identity_file =
            if prompt.method == AuthMethod::PublicKey && !prompt.identity_file.trim().is_empty() {
                Some(prompt.identity_file.trim().to_string())
            } else {
                None
            };
        self.real_ssh_persist_auth_prefs(
            &prompt.config_host_id,
            prompt.method,
            identity_file.as_deref(),
        );
        if self.real_ssh.worker.is_none() {
            self.real_ssh.worker = Some(SshWorker::spawn(self.store.path(), self.profile));
        }
        let (cols, rows) = self.real_ssh_initial_grid(ctx, &prompt.workspace_id);
        let request_id = self.next_ssh_request_id();
        let terminal_id = new_id("ssh-term");
        let reopened_generation = self
            .real_ssh
            .retired_generations
            .get(&prompt.workspace_id)
            .copied()
            .unwrap_or(0)
            .saturating_add(1)
            .max(1);
        let generation = if let Some(ws) = self.real_ssh.workspaces.get_mut(&prompt.workspace_id) {
            if prompt.reconnect {
                ws.generation = ws.generation.saturating_add(1).max(1);
            }
            ws.generation
        } else {
            reopened_generation
        };
        // Never reuse a generation that was already retired for this host, even
        // after closing and reopening the workspace in the same process.
        let watermark = self
            .real_ssh
            .retired_generations
            .entry(prompt.workspace_id.clone())
            .or_insert(0);
        *watermark = (*watermark).max(generation);
        let reconnect = prompt.reconnect;
        if let Some(ws) = self.real_ssh.workspaces.get_mut(&prompt.workspace_id) {
            ws.status = SshStatus::Connecting;
            ws.route_step = None;
            ws.open_failure = None;
            ws.pending_opens.clear();
            ws.connecting_request = Some(request_id);
            ws.pending_opens
                .insert(request_id, PendingOpen { cols, rows });
            if reconnect {
                for term_id in ws.terminal_requests.keys() {
                    ws.read_only.insert(term_id.clone());
                }
            }
        } else {
            let mut state = RealWorkspace {
                config_host_id: prompt.config_host_id.clone(),
                display_name: prompt.display_name.clone(),
                host: prompt.host.clone(),
                port: prompt.port,
                username: prompt.username.clone(),
                generation,
                status: SshStatus::Connecting,
                route_step: None,
                terminal_requests: HashMap::new(),
                pending_opens: HashMap::new(),
                read_only: HashSet::new(),
                connecting_request: Some(request_id),
                open_failure: None,
                last_sizes: HashMap::new(),
                last_resize_sent: HashMap::new(),
                scrollback: HashMap::new(),
            };
            state
                .pending_opens
                .insert(request_id, PendingOpen { cols, rows });
            self.real_ssh
                .workspaces
                .insert(prompt.workspace_id.clone(), state);
        }
        if self.runtime.workspace(&prompt.workspace_id).is_none() {
            self.runtime.add_remote_workspace(
                &prompt.workspace_id,
                "",
                &prompt.username,
                &prompt.display_name,
            );
        }
        if let Some(ws) = self.runtime.workspace_mut(&prompt.workspace_id) {
            ws.generation = generation;
            ws.username = prompt.username.clone();
            ws.hostname = prompt.display_name.clone();
        }
        // M1-T11: keep the target registry in step with the real reconnect and
        // invalidate old-generation task/ownership records for this workspace only.
        self.runtime
            .sync_real_generation(&prompt.workspace_id, generation);
        self.active_host = Some(prompt.workspace_id.clone());
        self.real_ops_on_active_host_changed(Some(&prompt.workspace_id));
        self.selected_ssh_host = None;
        self.mode = Mode::Ssh;
        self.real_ssh.focus = None;
        self.close_transient_overlays();
        let initial_channel = ChannelId::new(terminal_id.as_str()).ok();
        let sent = self.real_ssh.worker.as_ref().is_some_and(|worker| {
            worker.connect_via(
                SshCommand::Connect {
                    host_id: prompt.workspace_id.clone(),
                    generation,
                    host: prompt.host.clone(),
                    port: prompt.port,
                    username: prompt.username.clone(),
                    password,
                    auth_method: prompt.method,
                    identity_file: identity_file.clone(),
                    save_credential_ref,
                    keepalive_secs: self.settings.ssh_keepalive_secs,
                    initial_terminal_id: terminal_id,
                    request_id,
                    cols,
                    rows,
                },
                route,
            )
        });
        if sent {
            if let Some(key) = OperationKey::request(&prompt.workspace_id, generation, request_id) {
                let ledger = self.runtime.operation_ledger_mut();
                // The initial terminal request shares this numeric request id with
                // the connect command, so both ownerships are explicit and typed.
                ledger.begin(key.clone(), BackgroundOperationKind::Connect, None);
                ledger.begin(key, BackgroundOperationKind::OpenTerminal, initial_channel);
            }
        }
    }

    pub(super) fn poll_real_ssh(&mut self, ctx: &egui::Context) {
        let mut cred_results = Vec::new();
        if let Some(worker) = self.real_ssh.cred_worker.as_ref() {
            while let Some(result) = worker.try_recv() {
                cred_results.push(result);
            }
        }
        for result in cred_results {
            self.handle_credential_result(ctx, result);
        }
        let mut events = Vec::new();
        if let Some(worker) = self.real_ssh.worker.as_ref() {
            while let Some(event) = worker.try_recv() {
                events.push(event);
            }
        }
        for event in events {
            self.handle_real_ssh_event(ctx, event);
        }
        let waiting_creds = self.real_ssh.cred_worker.is_some()
            && (self.real_ssh.cred_status.is_none()
                || self
                    .real_ssh
                    .auth_prompt
                    .as_ref()
                    .is_some_and(|prompt| prompt.loading));
        if self.real_ssh.has_active_work() || waiting_creds {
            ctx.request_repaint_after(Duration::from_millis(35));
        }
    }

    fn real_ssh_ensure_cred_worker(&mut self) {
        if self.real_ssh.cred_worker.is_none() {
            self.real_ssh.cred_worker = Some(CredentialWorker::spawn());
        }
        if !self.real_ssh.cred_probed {
            let request_id = self.next_ssh_request_id();
            let sent = self
                .real_ssh
                .cred_worker
                .as_ref()
                .is_some_and(|worker| worker.send(CredentialCommand::Probe { request_id }));
            if sent {
                if let Some(key) = OperationKey::credential_probe(request_id) {
                    self.runtime.operation_ledger_mut().begin(
                        key,
                        BackgroundOperationKind::CredentialProbe,
                        None,
                    );
                }
            }
            self.real_ssh.cred_probed = true;
        }
    }

    pub(super) fn real_workspace_generation_matches(&self, host_id: &str, generation: u64) -> bool {
        self.real_ssh
            .workspaces
            .get(host_id)
            .is_some_and(|ws| ws.generation == generation)
    }

    /// M1-T11: fails every still-active ownership record of the exact captured
    /// workspace generation after a connection loss. Other workspaces, newer
    /// generations and other terminals are untouched.
    fn real_background_operations_failed(&mut self, host_id: &str, generation: u64) {
        if let Some(key) = OperationKey::generation(host_id, generation) {
            self.runtime
                .operation_ledger_mut()
                .fail_generation(&key.workspace_id, key.generation);
        }
    }

    /// M1-T11: cancels exactly the addressed real background operation.
    ///
    /// Only an [`OperationId`] leads here. Its record supplies the captured
    /// workspace, generation and worker correlation id. For the three kinds the
    /// worker can stop (`SftpTransfer`, `SftpDelete`, `MonitorLog`) the matching
    /// cancellation command is sent for that record only. Running kinds without
    /// a cancellation command return [`OperationCancelOutcome::NotCancellable`]
    /// without changing state; past-boundary and terminal records are reported
    /// without being rewritten. No active tab or display name is consulted.
    pub fn cancel_background_operation(
        &mut self,
        operation_id: &OperationId,
    ) -> OperationCancelOutcome {
        let Some(record) = self.runtime.operation_ledger().get(operation_id).cloned() else {
            return OperationCancelOutcome::NotFound;
        };
        let outcome = self.runtime.operation_ledger_mut().cancel(operation_id);
        if outcome == OperationCancelOutcome::Cancelled {
            let Some(request_id) = record.request_id else {
                return outcome;
            };
            if let Some(worker) = self.real_ssh.worker.as_ref() {
                let host_id = record.workspace_id.as_str().to_string();
                let generation = record.generation.get();
                let request = request_id.get();
                let _ = match record.kind {
                    BackgroundOperationKind::SftpTransfer => {
                        worker.send(SshCommand::SftpTransferCancel {
                            host_id,
                            generation,
                            transfer_id: request,
                        })
                    }
                    BackgroundOperationKind::SftpDelete => {
                        worker.send(SshCommand::SftpDeleteCancel {
                            host_id,
                            generation,
                            task_id: request,
                        })
                    }
                    BackgroundOperationKind::MonitorLog => {
                        worker.send(SshCommand::MonitorLogStop {
                            host_id,
                            generation,
                            log_id: request,
                        })
                    }
                    _ => false,
                };
            }
        }
        outcome
    }

    /// M1-T11: read-only view of the real background ownership ledger
    /// (diagnostics and integration tests; contains no secrets).
    pub fn background_operation_ledger(&self) -> &crate::m1::task_ownership::OperationLedger {
        self.runtime.operation_ledger()
    }

    /// M1-T11: read-only diagnostic of the SFTP projection state generation
    /// for one real workspace (None when no state exists). Used by ownership
    /// tests to prove late Connected events cannot rebuild closed state.
    pub fn background_sftp_generation(&self, host_id: &str) -> Option<u64> {
        self.real_ssh
            .sftp
            .get(host_id)
            .map(|state| state.generation)
    }

    /// M1-T11: request ids of credential deletions still awaiting a terminal
    /// result. Diagnostics for one-time gate/pending settlement tests.
    pub fn pending_credential_delete_request_ids(&self) -> Vec<u64> {
        self.real_ssh
            .pending_credential_deletes
            .iter()
            .map(|pending| pending.request_id)
            .collect()
    }

    /// M1-T11: deterministic event entry using the exact same handler as
    /// `poll_real_ssh`. Owned/late-event tests use it to prove that a stale
    /// generation or request id cannot update another or a reopened workspace.
    /// In the product, events reach this handler only from the SSH worker.
    pub fn apply_ssh_event(&mut self, ctx: &egui::Context, event: SshEvent) {
        self.handle_real_ssh_event(ctx, event);
    }

    /// M1-T11: deterministic credential-result entry using the same handler
    /// as `poll_real_ssh`. Ownership tests use it to prove that a stale or
    /// foreign worker result cannot settle a newer operation or update a
    /// different prompt/config target.
    pub fn apply_credential_result(&mut self, ctx: &egui::Context, result: CredentialResult) {
        self.handle_credential_result(ctx, result);
    }

    /// M1-T11: complete close lifecycle for one captured real workspace
    /// generation.
    ///
    /// Order: cancel this workspace's owned operations via their OperationIds
    /// (which sends transfer/delete/log cancels for the captured generation),
    /// ask the worker to disconnect only that workspace/generation, drop its UI
    /// projection (screens, SFTP, transfers, editor, monitor, prompts), then
    /// release its runtime records (pending events, target registration, task
    /// registry, ownership ledger). Another workspace or terminal is untouched.
    pub fn close_real_workspace_for_generation(&mut self, host_id: &str, generation: u64) -> bool {
        let Some(ws) = self.real_ssh.workspaces.get(host_id) else {
            return false;
        };
        if ws.generation != generation {
            return false;
        }
        // Retire this generation: a later reopen of the same host must never
        // reuse it, so late events from this closed connection have no target.
        let watermark = self
            .real_ssh
            .retired_generations
            .entry(host_id.to_string())
            .or_insert(0);
        *watermark = (*watermark).max(generation);
        let (Ok(wid), Ok(target_generation)) = (
            WorkspaceId::new(host_id),
            ConnectionGeneration::new(generation),
        ) else {
            return false;
        };
        let terminal_ids: Vec<String> = ws.terminal_requests.keys().cloned().collect();
        let display_name = ws.display_name.clone();
        let config_host_id = ws.config_host_id.clone();
        let active_ids: Vec<OperationId> = self
            .runtime
            .operation_ledger()
            .operations_for_generation(&wid, target_generation)
            .into_iter()
            .filter(|op| op.is_active())
            .map(|op| op.operation_id.clone())
            .collect();
        for operation_id in active_ids {
            self.cancel_background_operation(&operation_id);
        }
        if let Some(worker) = self.real_ssh.worker.as_ref() {
            let _ = worker.send(SshCommand::Disconnect {
                host_id: host_id.to_string(),
                generation,
            });
        }
        self.real_ssh.workspaces.remove(host_id);
        for terminal_id in terminal_ids {
            self.real_ssh.screens.remove(&terminal_id);
        }
        if self
            .real_ssh
            .auth_prompt
            .as_ref()
            .is_some_and(|prompt| prompt.workspace_id == host_id)
        {
            if let Some(prompt) = self.real_ssh.auth_prompt.take() {
                if let Some(request_id) = prompt.credential_request {
                    self.abandon_credential_operation(
                        BackgroundOperationKind::CredentialLoad,
                        request_id,
                    );
                }
            }
        }
        if self
            .real_ssh
            .hostkey_prompt
            .as_ref()
            .is_some_and(|prompt| prompt.workspace_id == host_id)
        {
            self.cancel_pending_hostkey_confirmation();
            self.real_ssh.hostkey_prompt = None;
        }
        if self
            .real_ssh
            .ki_prompt
            .as_ref()
            .is_some_and(|prompt| prompt.host_id == host_id)
        {
            self.real_ssh.ki_prompt = None;
        }
        if self
            .real_ssh
            .focus
            .as_ref()
            .is_some_and(|(host, _)| host == host_id)
        {
            self.real_ssh.focus = None;
        }
        self.real_ssh.sftp.remove(host_id);
        if self
            .real_ssh
            .remote_clipboard
            .as_ref()
            .is_some_and(|clipboard| clipboard.host_id == host_id)
        {
            self.real_ssh.remote_clipboard = None;
        }
        if self
            .real_ssh
            .transfer_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.host_id == host_id)
        {
            self.real_ssh.transfer_dialog = None;
        }
        let conflict_tokens: Vec<ConfirmToken> = self
            .real_ssh
            .transfer_conflicts
            .iter()
            .filter(|conflict| conflict.host_id == host_id)
            .filter_map(|conflict| conflict.confirmation.clone())
            .collect();
        for token in conflict_tokens {
            self.confirm_gate.cancel(&token);
        }
        self.real_ssh
            .transfer_conflicts
            .retain(|conflict| conflict.host_id != host_id);
        self.real_ssh
            .transfers
            .retain(|task| task.host_id != host_id);
        if self
            .real_ssh
            .editor
            .as_ref()
            .is_some_and(|editor| editor.host_id == host_id)
        {
            self.real_ssh.editor = None;
        }
        if self
            .real_ssh
            .editor_loading
            .as_ref()
            .is_some_and(|loading| loading.host_id == host_id)
        {
            self.real_ssh.editor_loading = None;
        }
        if self
            .real_ssh
            .edit_conflict
            .as_ref()
            .is_some_and(|conflict| conflict.host_id == host_id)
        {
            if let Some(conflict) = self.real_ssh.edit_conflict.take() {
                if let Some(token) = &conflict.confirmation {
                    self.confirm_gate.cancel(token);
                }
            }
        }
        if self
            .real_ssh
            .edit_save_as
            .as_ref()
            .is_some_and(|save_as| save_as.host_id == host_id)
        {
            self.real_ssh.edit_save_as = None;
        }
        if self
            .real_ssh
            .fs_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.host_id == host_id)
        {
            if let Some(dialog) = self.real_ssh.fs_dialog.take() {
                if let Some(token) = &dialog.confirmation {
                    self.confirm_gate.cancel(token);
                }
            }
        }
        self.real_ssh.deletes.retain(|task| task.host_id != host_id);
        // Confirmed credential deletions are owned by this host target; closing
        // the workspace abandons their waits (the OS delete may already have
        // happened, so the gate records OutcomeUnknown, never success).
        let mut index = 0;
        while index < self.real_ssh.pending_credential_deletes.len() {
            let pending = &self.real_ssh.pending_credential_deletes[index];
            if pending.workspace_id == host_id && pending.generation == generation {
                let pending = self.real_ssh.pending_credential_deletes.remove(index);
                let _ = self
                    .submission_gate
                    .settle_failure(&pending.operation_id, ErrorCategory::OutcomeUnknown);
            } else {
                index += 1;
            }
        }
        if self
            .real_ssh
            .credential_forget
            .as_ref()
            .is_some_and(|dialog| dialog.host_id == host_id)
        {
            if let Some(dialog) = self.real_ssh.credential_forget.take() {
                if let Some(token) = &dialog.confirmation {
                    self.confirm_gate.cancel(token);
                }
            }
        }
        if self
            .real_ssh
            .old_credential_delete
            .as_ref()
            .is_some_and(|dialog| dialog.workspace_id == host_id && dialog.generation == generation)
        {
            if let Some(dialog) = self.real_ssh.old_credential_delete.take() {
                if let Some(token) = &dialog.confirmation {
                    self.confirm_gate.cancel(token);
                }
            }
        }
        self.real_ssh.monitor_hosts.remove(host_id);
        self.real_ssh.monitor_configs.remove(host_id);
        if self
            .real_ssh
            .monitor_signal_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.host_id == host_id)
        {
            if let Some(dialog) = self.real_ssh.monitor_signal_dialog.take() {
                if let Some(token) = &dialog.confirmation {
                    self.confirm_gate.cancel(token);
                }
            }
        }
        self.runtime.close_workspace(host_id);
        if self.active_host.as_deref() == Some(host_id) {
            let next = self.runtime.workspace_ids().first().cloned();
            self.active_host = next;
            if self.active_host.is_none() {
                // No other live workspace remains: return to the owning config
                // host card (never onboarding / "no hosts") using the config id
                // resolved from the closed workspace, including independent ones.
                self.selected_ssh_host = Some(config_host_id);
            }
            self.pending_focus_terminal = false;
        }
        self.set_notice(
            NoticeKind::Info,
            format!("已关闭工作区「{display_name}」并释放其所属后台任务。"),
        );
        true
    }

    /// M1-T11: closes every real workspace through the owned close path.
    /// Called from the app exit hooks and idempotent: after the first call
    /// there are no real workspaces or owned operation records left to close.
    pub fn shutdown_real_background_work(&mut self) {
        let workspaces: Vec<(String, u64)> = self
            .real_ssh
            .workspaces
            .iter()
            .map(|(host_id, ws)| (host_id.clone(), ws.generation))
            .collect();
        for (host_id, generation) in workspaces {
            self.close_real_workspace_for_generation(&host_id, generation);
        }
        let leftover: Vec<WorkspaceId> = self
            .runtime
            .operation_ledger()
            .iter()
            .map(|op| op.workspace_id.clone())
            .collect();
        for workspace_id in leftover {
            self.runtime
                .operation_ledger_mut()
                .close_workspace(&workspace_id);
        }
    }

    fn handle_real_ssh_event(&mut self, _ctx: &egui::Context, event: SshEvent) {
        match event {
            SshEvent::RouteStep {
                host_id,
                generation,
                label,
            } => {
                if let Some(ws) = self
                    .real_ssh
                    .workspaces
                    .get_mut(&host_id)
                    .filter(|ws| ws.generation == generation)
                {
                    ws.route_step = Some(label);
                }
            }
            SshEvent::Status {
                host_id,
                generation,
                status,
            } => {
                // A status for a closed or unknown workspace generation must
                // have no side effects at all: no ledger settlement, no SFTP
                // state rebuild and no last-used config write.
                if !self.real_workspace_generation_matches(&host_id, generation) {
                    return;
                }
                if matches!(
                    status,
                    SshStatus::Closed | SshStatus::Failed { .. } | SshStatus::Interrupted { .. }
                ) {
                    if self
                        .real_ssh
                        .ki_prompt
                        .as_ref()
                        .is_some_and(|p| p.host_id == host_id && p.generation == generation)
                    {
                        self.real_ssh.ki_prompt = None;
                    }
                    if self
                        .real_ssh
                        .hostkey_prompt
                        .as_ref()
                        .is_some_and(|p| p.workspace_id == host_id && p.generation == generation)
                    {
                        self.cancel_pending_hostkey_confirmation();
                        self.real_ssh.hostkey_prompt = None;
                    }
                }
                let mut notice = None;
                if let Some(ws) = self.real_ssh.workspaces.get_mut(&host_id) {
                    if ws.generation != generation {
                        return;
                    }
                    ws.status = status.clone();
                    match &status {
                        SshStatus::Connected => {}
                        SshStatus::Failed { reason, .. } => {
                            notice = Some((NoticeKind::Warn, format!("SSH：{reason}")));
                            ws.connecting_request = None;
                            ws.pending_opens.clear();
                        }
                        SshStatus::Closed => {
                            for tid in ws.terminal_requests.keys() {
                                ws.read_only.insert(tid.clone());
                            }
                            ws.pending_opens.clear();
                            notice = Some((NoticeKind::Info, "SSH 连接已关闭。".to_string()));
                        }
                        SshStatus::Interrupted { reason } => {
                            for tid in ws.terminal_requests.keys() {
                                ws.read_only.insert(tid.clone());
                            }
                            notice = Some((NoticeKind::Warn, format!("SSH 已中断：{reason}")));
                        }
                        _ => {}
                    }
                }
                if matches!(status, SshStatus::Connected) {
                    if let Some(key) = OperationKey::generation(&host_id, generation) {
                        self.runtime.operation_ledger_mut().finish_request(
                            &key,
                            BackgroundOperationKind::Connect,
                            true,
                        );
                    }
                    self.real_sftp_on_connected(&host_id, generation);
                    if let Some(config_host_id) = self
                        .real_ssh
                        .workspaces
                        .get(&host_id)
                        .map(|ws| ws.config_host_id.clone())
                    {
                        self.real_ssh_touch_last_used(&config_host_id);
                    }
                } else if matches!(
                    status,
                    SshStatus::Interrupted { .. } | SshStatus::Failed { .. } | SshStatus::Closed
                ) {
                    // Connection lost: every still-active operation of this exact
                    // workspace generation is failed; other workspaces/generations
                    // stay untouched.
                    self.real_background_operations_failed(&host_id, generation);
                    if let Some(ws) = self.real_ssh.workspaces.get(&host_id) {
                        if ws.generation == generation {
                            let reason = super::real_ssh::status_text(&status);
                            self.real_sftp_on_unavailable(&host_id, reason.clone());
                            self.real_transfer_on_unavailable(&host_id, &reason);
                            self.real_ops_on_unavailable(&host_id, &reason);
                            self.real_monitor_on_unavailable(&host_id, &reason);
                        }
                    }
                }
                if let Some((kind, text)) = notice {
                    self.set_notice(kind, text);
                }
            }
            SshEvent::HostKeyPrompt {
                host_id,
                generation,
                prompt_id,
                host,
                port,
                algorithm,
                fingerprint,
                changed,
                previous,
            } => {
                if !self.real_workspace_generation_matches(&host_id, generation) {
                    return;
                }
                if let Some(ws) = self.real_ssh.workspaces.get_mut(&host_id) {
                    ws.status = SshStatus::VerifyingHostKey;
                }
                self.cancel_pending_hostkey_confirmation();
                let mut prompt = HostKeyPromptUi {
                    workspace_id: host_id,
                    generation,
                    prompt_id,
                    host,
                    port,
                    algorithm,
                    fingerprint,
                    changed,
                    previous,
                    confirmation: None,
                };
                prompt.confirmation = Self::host_key_confirmation_binding(&prompt).map(|binding| {
                    self.confirm_gate.open(
                        binding.action,
                        binding.target,
                        binding.generation,
                        binding.version,
                    )
                });
                self.real_ssh.hostkey_prompt = Some(prompt);
            }
            SshEvent::TerminalOpened {
                host_id,
                generation,
                terminal_id,
                request_id,
                initial: _,
            } => {
                if !self.real_workspace_generation_matches(&host_id, generation) {
                    return;
                }
                if let Some(key) = OperationKey::request(&host_id, generation, request_id) {
                    let channel = ChannelId::new(terminal_id.as_str()).ok();
                    let ledger = self.runtime.operation_ledger_mut();
                    ledger.finish_request(&key, BackgroundOperationKind::OpenTerminal, true);
                    // The opened terminal is now a long-lived owned channel.
                    ledger.begin(key, BackgroundOperationKind::TerminalStream, channel);
                }
                let pending = self.real_ssh.workspaces.get_mut(&host_id).and_then(|ws| {
                    if ws.connecting_request == Some(request_id) {
                        ws.connecting_request = None;
                    }
                    ws.pending_opens.remove(&request_id)
                });
                let (cols, rows) = pending
                    .as_ref()
                    .map(|p| (p.cols, p.rows))
                    .unwrap_or((80, 24));
                self.real_ssh
                    .screens
                    .entry(terminal_id.clone())
                    .or_insert_with(|| new_parser(rows, cols));
                self.runtime.add_remote_terminal(
                    &host_id,
                    &terminal_id,
                    cols as usize,
                    rows as usize,
                );
                if let Some(ws) = self.real_ssh.workspaces.get_mut(&host_id) {
                    ws.terminal_requests.insert(terminal_id.clone(), request_id);
                    ws.read_only.remove(&terminal_id);
                    ws.last_sizes.insert(terminal_id.clone(), (cols, rows));
                    ws.last_resize_sent.remove(&terminal_id);
                    ws.scrollback.remove(&terminal_id);
                    ws.open_failure = None;
                }
                self.real_ssh.focus = Some((host_id.clone(), terminal_id));
                self.pending_focus_terminal = true;
                self.active_host = Some(host_id.clone());
                self.real_ops_on_active_host_changed(Some(&host_id));
                self.selected_ssh_host = None;
                self.mode = Mode::Ssh;
            }
            SshEvent::TerminalOpenFailed {
                host_id,
                generation,
                terminal_id,
                request_id,
                kind,
                reason,
                initial,
            } => {
                if !self.real_workspace_generation_matches(&host_id, generation) {
                    return;
                }
                if let Some(key) = OperationKey::request(&host_id, generation, request_id) {
                    self.runtime.operation_ledger_mut().finish_request(
                        &key,
                        BackgroundOperationKind::OpenTerminal,
                        false,
                    );
                }
                if let Some(ws) = self.real_ssh.workspaces.get_mut(&host_id) {
                    ws.pending_opens.remove(&request_id);
                    if ws.connecting_request == Some(request_id) {
                        ws.connecting_request = None;
                    }
                    let _ = (kind, initial, terminal_id);
                    ws.open_failure = Some(OpenFailure {
                        reason: reason.clone(),
                    });
                }
                self.set_notice(NoticeKind::Warn, format!("无法打开终端：{reason}"));
            }
            SshEvent::Output {
                host_id,
                generation,
                terminal_id,
                request_id: _,
                data,
            } => {
                let matches = self.real_ssh.workspaces.get(&host_id).is_some_and(|ws| {
                    ws.generation == generation && !ws.read_only.contains(&terminal_id)
                });
                if !matches {
                    return;
                }
                if let Some(parser) = self.real_ssh.screens.get_mut(&terminal_id) {
                    parser.process(&data);
                } else {
                    let mut parser = new_parser(24, 80);
                    parser.process(&data);
                    self.real_ssh.screens.insert(terminal_id, parser);
                }
            }
            SshEvent::TerminalExited {
                host_id,
                generation,
                terminal_id,
                exit_code,
                reason,
                ..
            } => {
                if !self.real_workspace_generation_matches(&host_id, generation) {
                    return;
                }
                if let (Some(key), Ok(channel)) = (
                    OperationKey::generation(&host_id, generation),
                    ChannelId::new(terminal_id.as_str()),
                ) {
                    self.runtime.operation_ledger_mut().finish_channel(
                        &key.workspace_id,
                        &channel,
                        BackgroundOperationKind::TerminalStream,
                        true,
                    );
                }
                if let Some(ws) = self.real_ssh.workspaces.get_mut(&host_id) {
                    ws.read_only.insert(terminal_id.clone());
                }
                if self
                    .real_ssh
                    .focus
                    .as_ref()
                    .is_some_and(|(h, t)| h == &host_id && t == &terminal_id)
                {
                    self.real_ssh.focus = None;
                }
                let suffix = match (exit_code, reason) {
                    (Some(code), _) => format!("（退出码 {code}）"),
                    (None, Some(reason)) => format!("（{reason}）"),
                    _ => String::new(),
                };
                self.set_notice(
                    NoticeKind::Info,
                    format!("远端终端已结束{suffix}；该页签现在是只读历史，请手动重连。"),
                );
            }
            SshEvent::Disconnected {
                host_id,
                generation,
                reason,
            } => {
                if !self.real_workspace_generation_matches(&host_id, generation) {
                    return;
                }
                self.real_background_operations_failed(&host_id, generation);
                if let Some(ws) = self.real_ssh.workspaces.get_mut(&host_id) {
                    ws.status = SshStatus::Interrupted {
                        reason: reason.clone(),
                    };
                    for tid in ws.terminal_requests.keys() {
                        ws.read_only.insert(tid.clone());
                    }
                    ws.pending_opens.clear();
                    ws.connecting_request = None;
                }
                self.real_ssh.focus = None;
                self.real_sftp_on_disconnected(&host_id, &reason);
                self.real_transfer_on_unavailable(&host_id, &reason);
                self.real_ops_on_unavailable(&host_id, &reason);
                self.real_monitor_on_unavailable(&host_id, &reason);
                self.set_notice(NoticeKind::Warn, format!("SSH 已断开：{reason}"));
            }
            SshEvent::KeyboardInteractivePrompt {
                local_jump_credential,
                host_id,
                generation,
                prompt_id,
                name,
                instructions,
                prompts,
            } => {
                if !self.real_workspace_generation_matches(&host_id, generation) {
                    return;
                }
                if let Some(ws) = self.real_ssh.workspaces.get_mut(&host_id) {
                    ws.status = SshStatus::Authenticating;
                }
                self.real_ssh.ki_prompt = Some(KeyboardPromptUi {
                    local_jump_credential,
                    host_id,
                    generation,
                    prompt_id,
                    name,
                    instructions,
                    answers: vec![String::new(); prompts.len()],
                    prompts,
                    focus_first: true,
                });
            }
            SshEvent::CredentialSaved {
                host_id,
                generation,
                credential_ref,
            } => {
                if !self.real_workspace_generation_matches(&host_id, generation) {
                    return;
                }
                let config_id = self
                    .real_ssh
                    .workspaces
                    .get(&host_id)
                    .map(|ws| ws.config_host_id.clone())
                    .unwrap_or_else(|| host_id.clone());
                let old_reference = self
                    .config
                    .host(&config_id)
                    .and_then(|host| host.credential_ref.clone());
                if let Some(host) = self.config.ssh_hosts.iter_mut().find(|h| h.id == config_id) {
                    host.credential_ref = Some(credential_ref.clone());
                    match self.store.save_config(&self.config) {
                        Ok(new_config) => self.config = new_config,
                        Err(err) => {
                            self.set_notice(
                                NoticeKind::Warn,
                                format!("凭据已保存到系统凭据库，但保存凭据引用到配置失败：{err}"),
                            );
                            return;
                        }
                    }
                    self.set_notice(
                        NoticeKind::Success,
                        "已按你的选择把凭据保存到系统凭据库；配置中只记录凭据引用。".to_string(),
                    );
                    // T18: saving the new reference is NOT consent to delete an
                    // old, method-scoped entry. Keep the old credential untouched
                    // and ask for an independent explicit confirmation.
                    if let Some(old) = old_reference.filter(|old| old != &credential_ref) {
                        if let Some(old_dialog) = self.real_ssh.old_credential_delete.take() {
                            if let Some(token) = &old_dialog.confirmation {
                                self.confirm_gate.cancel(token);
                            }
                        }
                        if let Some((host_label, host_address)) = self
                            .config
                            .host(&config_id)
                            .map(|h| (h.name.clone(), h.address.clone()))
                        {
                            let mut dialog = OldCredentialDeleteUi {
                                workspace_id: host_id,
                                config_host_id: config_id,
                                host_label,
                                host_address,
                                old_credential_ref: old,
                                new_credential_ref: credential_ref.clone(),
                                generation,
                                config_revision: self.config.revision() as u64,
                                error: None,
                                confirmation: None,
                            };
                            dialog.confirmation =
                                Self::old_credential_delete_binding(&dialog).map(|binding| {
                                    self.confirm_gate.open(
                                        binding.action,
                                        binding.target,
                                        binding.generation,
                                        binding.version,
                                    )
                                });
                            self.real_ssh.old_credential_delete = Some(dialog);
                        }
                    }
                }
            }
            SshEvent::CredentialSaveFailed {
                host_id,
                generation,
                message,
            } => {
                if !self.real_workspace_generation_matches(&host_id, generation) {
                    return;
                }
                self.set_notice(NoticeKind::Warn, message);
            }
            SshEvent::SftpDirectory {
                host_id,
                generation,
                request_id,
                path,
                entries,
                truncated,
            } => {
                self.real_sftp_apply_directory(
                    &host_id, generation, request_id, path, entries, truncated,
                );
            }
            SshEvent::SftpError {
                host_id,
                generation,
                request_id,
                kind,
                reason,
            } => {
                self.real_sftp_apply_error(&host_id, generation, request_id, kind, reason);
            }
            event @ (SshEvent::SftpTransferQueued { .. }
            | SshEvent::SftpTransferStarted { .. }
            | SshEvent::SftpTransferProgress { .. }
            | SshEvent::SftpTransferConflict { .. }
            | SshEvent::SftpTransferFinished { .. }) => {
                self.real_transfer_on_event(event);
            }
            event @ (SshEvent::SftpFsOpFinished { .. }
            | SshEvent::SftpDeleteProgress { .. }
            | SshEvent::SftpDeleteFinished { .. }) => {
                self.real_ops_on_event(event);
            }
            event @ (SshEvent::MonitorFast { .. }
            | SshEvent::MonitorProcesses { .. }
            | SshEvent::MonitorSystem { .. }
            | SshEvent::MonitorContainers { .. }
            | SshEvent::MonitorDockerStats { .. }
            | SshEvent::MonitorSignalResult { .. }
            | SshEvent::MonitorLogData { .. }
            | SshEvent::MonitorLogFinished { .. }
            | SshEvent::MonitorRefreshFinished { .. }) => {
                self.real_monitor_on_event(event);
            }
        }
    }

    fn real_ssh_default_grid(&self, ctx: &egui::Context, host_id: &str) -> (u32, u32) {
        if let Some(ws) = self.runtime.workspace(host_id) {
            if let Some(term) = ws.active_terminal() {
                return (term.cols.max(20) as u32, term.rows.max(3) as u32);
            }
        }
        self.real_ssh_initial_grid(ctx, host_id)
    }

    pub(super) fn real_ssh_new_terminal(&mut self, ctx: &egui::Context, host_id: &str) {
        // Shortcut and non-button entries act on the current connection generation.
        let Some(generation) = self
            .real_ssh
            .workspaces
            .get(host_id)
            .map(|ws| ws.generation)
        else {
            return;
        };
        self.real_ssh_new_terminal_for_generation(ctx, host_id, generation);
    }

    /// Opens a new terminal on the captured host connection generation. The
    /// captured target is used verbatim (never the active tab); a generation
    /// mismatch means the button was rendered for an old connection and is
    /// rejected before touching the new connection's pending opens.
    pub(super) fn real_ssh_new_terminal_for_generation(
        &mut self,
        ctx: &egui::Context,
        host_id: &str,
        generation: u64,
    ) {
        let Some(ws) = self.real_ssh.workspaces.get(host_id) else {
            return;
        };
        if ws.generation != generation {
            return;
        }
        if !matches!(ws.status, SshStatus::Connected) {
            self.set_notice(
                NoticeKind::Info,
                "SSH 当前未连接，无法新建终端；请先重连。".to_string(),
            );
            return;
        }
        if !ws.pending_opens.is_empty() {
            self.set_notice(NoticeKind::Info, "正在打开新终端，请稍候…".to_string());
            return;
        }
        let (cols, rows) = self.real_ssh_default_grid(ctx, host_id);
        let request_id = self.next_ssh_request_id();
        let terminal_id = new_id("ssh-term");
        let Some(ws) = self.real_ssh.workspaces.get_mut(host_id) else {
            return;
        };
        if ws.generation != generation {
            return;
        }
        ws.open_failure = None;
        ws.pending_opens
            .insert(request_id, PendingOpen { cols, rows });
        // Keep the previous behavior: a missing worker leaves the pending open
        // recorded; the command uses the captured generation, not a later one.
        let terminal_channel = ChannelId::new(terminal_id.as_str()).ok();
        let sent = self.real_ssh.worker.as_ref().is_some_and(|worker| {
            worker.send(SshCommand::OpenTerminal {
                host_id: host_id.to_string(),
                generation,
                terminal_id: terminal_id.clone(),
                request_id,
                cols,
                rows,
            })
        });
        if sent {
            if let Some(key) = OperationKey::request(host_id, generation, request_id) {
                self.runtime.operation_ledger_mut().begin(
                    key,
                    BackgroundOperationKind::OpenTerminal,
                    terminal_channel,
                );
            }
        }
    }

    pub(super) fn real_ssh_close_terminal(&mut self, host_id: &str, terminal_id: &str) {
        let Some(generation) = self
            .real_ssh
            .workspaces
            .get(host_id)
            .map(|ws| ws.generation)
        else {
            return;
        };
        self.real_ssh_close_terminal_for_generation(host_id, terminal_id, generation);
    }

    /// Closes exactly the captured terminal on the captured host generation.
    /// A stale generation is rejected before sending the close command or
    /// removing any newer terminal state.
    pub(super) fn real_ssh_close_terminal_for_generation(
        &mut self,
        host_id: &str,
        terminal_id: &str,
        generation: u64,
    ) {
        let Some(ws) = self.real_ssh.workspaces.get(host_id) else {
            return;
        };
        if ws.generation != generation {
            return;
        }
        let request_id = ws.terminal_requests.get(terminal_id).copied().unwrap_or(1);
        if let Some(worker) = self.real_ssh.worker.as_ref() {
            let _ = worker.send(SshCommand::CloseTerminal {
                host_id: host_id.to_string(),
                generation,
                terminal_id: terminal_id.to_string(),
                request_id,
            });
        }
        self.runtime.close_terminal(host_id, terminal_id);
        self.real_ssh.screens.remove(terminal_id);
        if let Some(ws) = self.real_ssh.workspaces.get_mut(host_id) {
            ws.terminal_requests.remove(terminal_id);
            ws.read_only.remove(terminal_id);
            ws.last_sizes.remove(terminal_id);
            ws.last_resize_sent.remove(terminal_id);
            ws.scrollback.remove(terminal_id);
        }
        if self
            .real_ssh
            .focus
            .as_ref()
            .is_some_and(|(h, t)| h == host_id && t == terminal_id)
        {
            self.real_ssh.focus = None;
        }
        self.pending_focus_terminal = false;
    }

    /// Real SSH terminal buttons dispatch the registered terminal actions with
    /// the host, terminal id and connection generation captured while the
    /// button was rendered. The registry gate is shared; the action kernel
    /// rejects a stale generation instead of guessing from the active tab.
    fn dispatch_real_new_terminal_button(
        &mut self,
        host_id: &str,
        generation: u64,
        ctx: &egui::Context,
    ) {
        let action = super::static_action_id(crate::shortcuts::action_ids::TERMINAL_NEW);
        let target = super::ActionEntryTarget::ButtonRealNewTerminal {
            host_id: host_id.to_string(),
            generation,
        };
        self.dispatch_button_action(&action, Some(target), ctx);
    }

    fn dispatch_real_close_terminal_button(
        &mut self,
        host_id: &str,
        terminal_id: String,
        generation: u64,
        ctx: &egui::Context,
    ) {
        let action = super::static_action_id(crate::shortcuts::action_ids::TERMINAL_CLOSE);
        let target = super::ActionEntryTarget::ButtonRealCloseTerminal {
            host_id: host_id.to_string(),
            terminal_id,
            generation,
        };
        self.dispatch_button_action(&action, Some(target), ctx);
    }

    /// Registered close-workspace button dispatcher retained for the shared
    /// workspace.close action (the tab-bar entry now opens the host menu whose
    /// CloseWorkspace item runs the same generation-checked lifecycle).
    #[allow(dead_code)]
    fn dispatch_real_close_workspace_button(
        &mut self,
        host_id: &str,
        generation: u64,
        ctx: &egui::Context,
    ) {
        let action = super::static_action_id(crate::shortcuts::action_ids::WORKSPACE_CLOSE);
        let target = super::ActionEntryTarget::ButtonRealCloseWorkspace {
            host_id: host_id.to_string(),
            generation,
        };
        self.dispatch_button_action(&action, Some(target), ctx);
    }

    /// Action executor for the registered `workspace.close` button action.
    /// The captured host/generation is authoritative; a stale generation is
    /// rejected by `close_real_workspace_for_generation` without touching a
    /// newer connection or another workspace.
    pub(super) fn perform_close_real_workspace(
        &mut self,
        entry: Option<&super::ActionEntryTarget>,
    ) {
        match entry {
            Some(super::ActionEntryTarget::ButtonRealCloseWorkspace {
                host_id,
                generation,
            }) => {
                if !self.close_real_workspace_for_generation(host_id, *generation) {
                    self.set_notice(
                        NoticeKind::Info,
                        "该工作区连接代际已变化或已关闭，本次未关闭任何工作区。".to_string(),
                    );
                }
            }
            Some(super::ActionEntryTarget::Menu(crate::menu::MenuAction::CloseWorkspace {
                host_id,
            })) => {
                // The host-row menu captured this host id explicitly. Use the
                // host's currently open real workspace generation; no active
                // tab/host is consulted.
                let Some(generation) = self
                    .real_ssh
                    .workspaces
                    .get(host_id)
                    .map(|ws| ws.generation)
                else {
                    self.set_notice(
                        NoticeKind::Info,
                        "该主机当前没有打开的真实 SSH 工作区，无需关闭。".to_string(),
                    );
                    return;
                };
                if !self.close_real_workspace_for_generation(host_id, generation) {
                    self.set_notice(
                        NoticeKind::Info,
                        "该工作区已关闭或代际已变化，本次未关闭任何工作区。".to_string(),
                    );
                }
            }
            _ => {}
        }
    }

    pub(super) fn real_terminal_focused(&self) -> Option<(String, String)> {
        if let Some(active) = self.active_workspace_host() {
            if let Some((host, term)) = &self.real_ssh.focus {
                if host == active {
                    let connected = self
                        .real_ssh
                        .workspaces
                        .get(host)
                        .is_some_and(|ws| matches!(ws.status, SshStatus::Connected));
                    let read_only = self
                        .real_ssh
                        .workspaces
                        .get(host)
                        .is_some_and(|ws| ws.read_only.contains(term));
                    if connected && !read_only {
                        return Some((host.clone(), term.clone()));
                    }
                }
            }
        }
        None
    }

    pub(super) fn real_ssh_interrupt(&mut self) -> bool {
        let Some((host_id, term)) = self.terminal_input_focused_target() else {
            return false;
        };
        self.real_ssh_send_bytes(&host_id, &term, b"\x03".to_vec())
    }

    fn terminal_input_focused_target(&self) -> Option<(String, String)> {
        let active = self.active_workspace_host()?.to_string();
        let (host, term) = self.real_ssh.focus.as_ref()?;
        if host != &active {
            return None;
        }
        let ws = self.real_ssh.workspaces.get(host)?;
        if matches!(ws.status, SshStatus::Connected) && !ws.read_only.contains(term) {
            Some((host.clone(), term.clone()))
        } else {
            None
        }
    }

    fn real_ssh_send_bytes(&mut self, host_id: &str, terminal_id: &str, data: Vec<u8>) -> bool {
        let Some(ws) = self.real_ssh.workspaces.get(host_id) else {
            return false;
        };
        if data.is_empty()
            || !matches!(ws.status, SshStatus::Connected)
            || ws.read_only.contains(terminal_id)
        {
            return false;
        }
        let generation = ws.generation;
        let request_id = ws.terminal_requests.get(terminal_id).copied().unwrap_or(1);
        let Some(worker) = self.real_ssh.worker.as_ref() else {
            return false;
        };
        worker.send(SshCommand::Input {
            host_id: host_id.to_string(),
            generation,
            terminal_id: terminal_id.to_string(),
            request_id,
            data,
        })
    }

    /// Real (non-demo) terminal rendering reads `real_ssh.focus`, not the
    /// generic `pending_focus_terminal` flag. After a modal/background click
    /// cleared that focus, explicitly restore the original target workspace's
    /// active terminal input and let input events reach it again.
    pub(super) fn restore_real_terminal_focus_for(&mut self, host_id: &str) {
        let terminal_id = self
            .runtime
            .workspace(host_id)
            .and_then(|ws| ws.active_terminal.clone());
        if let Some(terminal_id) = terminal_id {
            if self
                .real_ssh
                .workspaces
                .get(host_id)
                .is_some_and(|ws| ws.terminal_requests.contains_key(&terminal_id))
            {
                self.real_ssh.focus = Some((host_id.to_string(), terminal_id));
                self.pending_focus_terminal = true;
                return;
            }
        }
        self.pending_focus_terminal = true;
    }

    /// Pasting is explicit (Ctrl+Shift+V / Cmd+V) and normalizes newlines to CR
    /// for the remote line discipline.
    pub(super) fn real_ssh_paste(&mut self, text: &str) -> bool {
        let Some((host, term)) = self.terminal_input_focused_target() else {
            return false;
        };
        let normalized = text.replace("\r\n", "\n").replace('\n', "\r");
        self.real_ssh_send_bytes(&host, &term, normalized.into_bytes())
    }

    pub(super) fn real_ssh_copy_screen(&mut self, ctx: &egui::Context) -> bool {
        let Some((host, term)) = self.terminal_input_focused_target() else {
            return false;
        };
        let _ = host;
        let Some(parser) = self.real_ssh.screens.get(&term) else {
            return false;
        };
        let text = parser.screen().contents();
        ctx.copy_text(text.clone());
        self.set_notice(
            NoticeKind::Success,
            format!("已复制当前真实终端屏幕内容（{} 字节）。", text.len()),
        );
        true
    }

    pub(super) fn dismiss_real_ssh_modal(&mut self) -> bool {
        if let Some(prompt) = self.real_ssh.hostkey_prompt.take() {
            if let Some(token) = &prompt.confirmation {
                self.confirm_gate.cancel(token);
            }
            if let Some(worker) = self.real_ssh.worker.as_ref() {
                let _ = worker.send(SshCommand::HostKeyDecision {
                    host_id: prompt.workspace_id,
                    generation: prompt.generation,
                    prompt_id: prompt.prompt_id,
                    accept: false,
                });
            }
            return true;
        }
        if let Some(prompt) = self.real_ssh.ki_prompt.take() {
            if let Some(worker) = self.real_ssh.worker.as_ref() {
                let _ = worker.send(SshCommand::KeyboardInteractiveRespond {
                    host_id: prompt.host_id.clone(),
                    generation: prompt.generation,
                    prompt_id: prompt.prompt_id,
                    responses: None,
                });
            }
            return true;
        }
        if let Some(prompt) = self.real_ssh.auth_prompt.take() {
            if let Some(request_id) = prompt.credential_request {
                self.abandon_credential_operation(
                    BackgroundOperationKind::CredentialLoad,
                    request_id,
                );
            }
            return true;
        }
        if let Some(dialog) = self.real_ssh.old_credential_delete.take() {
            if let Some(token) = &dialog.confirmation {
                self.confirm_gate.cancel(token);
            }
            self.restore_real_terminal_focus_for(&dialog.workspace_id);
            self.set_notice(
                NoticeKind::Info,
                "已保留旧凭据；未删除任何系统凭据库条目。".to_string(),
            );
            return true;
        }
        if let Some(dialog) = self.real_ssh.credential_forget.take() {
            if let Some(token) = &dialog.confirmation {
                self.confirm_gate.cancel(token);
            }
            return true;
        }
        if self.real_ssh.tag_editor.take().is_some()
            || self.real_ssh.import_dialog.take().is_some()
            || self.real_ssh.export_dialog.take().is_some()
        {
            return true;
        }
        if let Some(dialog) = self.real_ssh.transfer_dialog.take() {
            self.restore_sftp_focus(&dialog.host_id);
            return true;
        }
        if let Some(conflict) = self.real_ssh.transfer_conflicts.first().cloned() {
            if let Some(token) = &conflict.confirmation {
                self.confirm_gate.cancel(token);
            }
            self.real_ssh.transfer_conflicts.remove(0);
            let _ = self.real_transfer_decide(
                conflict.transfer_id,
                crate::sftp_transfer::SftpConflictResolution::Skip,
            );
            self.restore_sftp_focus(&conflict.host_id);
            return true;
        }
        if self.real_monitor_dismiss_signal_dialog() {
            return true;
        }
        if self.real_ops_dismiss_modal() {
            return true;
        }
        false
    }

    pub(super) fn show_real_ssh_overlays(&mut self, ctx: &egui::Context, p: &Palette) {
        // The application-level modal layer owns the single H5 scrim.
        // Real-SSH/workspace modals must not paint a second p.scrim on top.
        let old_credential_target_stale =
            self.real_ssh
                .old_credential_delete
                .as_ref()
                .is_some_and(|dialog| {
                    self.active_host.as_deref() != Some(dialog.workspace_id.as_str())
                });
        if old_credential_target_stale {
            if let Some(dialog) = self.real_ssh.old_credential_delete.take() {
                if let Some(token) = &dialog.confirmation {
                    self.confirm_gate.cancel(token);
                }
            }
            self.set_notice(
                NoticeKind::Warn,
                "当前主机已切换：旧凭据删除确认已失效，未删除任何凭据。".to_string(),
            );
            if let Some(active) = self.active_host.clone() {
                self.restore_real_terminal_focus_for(&active);
            } else {
                self.pending_focus_terminal = true;
            }
        }
        if let Some(mut dialog) = self.real_ssh.old_credential_delete.take() {
            let mut cancel = false;
            let mut confirm = false;
            let mut close_x = false;
            egui::Window::new("旧凭据仍保存在系统凭据库")
                .id(Id::new("tp_ssh_old_credential_delete_modal"))
                .order(egui::Order::Foreground)
                .collapsible(false)
                .resizable(false)
                .title_bar(false)
                .frame(dialog_frame(p))
                .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_width(642.0);
                    close_x = dialog_title_bar(ui, p, "旧凭据仍保存在系统凭据库");
                    ssh_dialog_body(ui, |ui| {
                        ui.label(
                            RichText::new(format!(
                                "主机：{}（{}）",
                                dialog.host_label, dialog.host_address
                            ))
                            .font(font_ui(12.2)),
                        );
                        ui.label(
                            RichText::new(format!("主机 ID：{}", dialog.config_host_id))
                                .font(font_mono(10.6))
                                .color(p.text_muted),
                        );
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!(
                                    "旧凭据引用：{}",
                                    dialog.old_credential_ref
                                ))
                                .font(font_mono(10.6)),
                            )
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!(
                                    "新保存凭据引用（不会被删除）：{}",
                                    dialog.new_credential_ref
                                ))
                                .font(font_mono(10.4))
                                .color(p.text_muted),
                            )
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("旧条目仍保留在系统凭据库；仅明确确认后才删除，不会读取或写入任何密码/密钥内容。")
                                .font(font_ui(11.0))
                                .color(p.warn),
                        );
                    });
                    let status = dialog.error.as_ref().map(|err| sanitize_text(err));
                    let (footer_cancel, footer_confirm) = dialog_footer_with_status(
                        ui,
                        p,
                        "确认删除旧凭据",
                        true,
                        status.as_deref().map(|text| (text, p.danger)),
                    );
                    cancel = footer_cancel;
                    confirm = footer_confirm;
                });
            if close_x {
                cancel = true;
            }
            if cancel {
                if let Some(token) = &dialog.confirmation {
                    self.confirm_gate.cancel(token);
                }
                self.restore_real_terminal_focus_for(&dialog.workspace_id);
                self.set_notice(
                    NoticeKind::Info,
                    "已保留旧凭据；未删除任何系统凭据库条目。".to_string(),
                );
            } else if confirm {
                // Re-read the latest persisted config at confirm time. Another
                // Store commit may have advanced the revision without this app
                // syncing its in-memory snapshot yet; such a stale confirmation
                // must fail closed and send no delete.
                let persisted = self.store.load_config().ok();
                let current_ok = self.active_host.as_deref() == Some(dialog.workspace_id.as_str())
                    && persisted.as_ref().is_some_and(|persisted| {
                        persisted.revision() as u64 == dialog.config_revision
                            && persisted
                                .host(&dialog.config_host_id)
                                .and_then(|host| host.credential_ref.as_deref())
                                == Some(dialog.new_credential_ref.as_str())
                    })
                    && self
                        .real_ssh
                        .workspaces
                        .get(&dialog.workspace_id)
                        .is_some_and(|ws| ws.generation == dialog.generation);
                let current_binding = if current_ok {
                    Self::old_credential_delete_binding(&dialog)
                } else {
                    None
                };
                let token = dialog.confirmation.clone();
                let mut keep_dialog = true;
                if let (Some(binding), Some(token)) = (current_binding, token) {
                    match self.confirm_gate.validate(&token, &binding) {
                        Ok(()) => match self.submission_gate.begin(&binding) {
                            SubmissionDecision::Started(operation_id) => {
                                self.real_ssh_ensure_cred_worker();
                                let request_id = self.next_ssh_request_id();
                                let sent =
                                    self.real_ssh.cred_worker.as_ref().is_some_and(|worker| {
                                        worker.send(CredentialCommand::Delete {
                                            request_id,
                                            host_id: dialog.config_host_id.clone(),
                                            reference: dialog.old_credential_ref.clone(),
                                        })
                                    });
                                if sent {
                                    if let Some(key) = OperationKey::request(
                                        &dialog.workspace_id,
                                        dialog.generation,
                                        request_id,
                                    ) {
                                        self.runtime.operation_ledger_mut().begin(
                                            key,
                                            BackgroundOperationKind::CredentialDelete,
                                            None,
                                        );
                                    }
                                    self.confirm_gate.cancel(&token);
                                    self.real_ssh.pending_credential_deletes.push(
                                        PendingCredentialDeleteUi {
                                            workspace_id: dialog.workspace_id.clone(),
                                            generation: dialog.generation,
                                            config_host_id: dialog.config_host_id.clone(),
                                            credential_ref: dialog.old_credential_ref.clone(),
                                            operation_id,
                                            request_id,
                                        },
                                    );
                                    self.set_notice(
                                        NoticeKind::Info,
                                        "正在后台删除旧凭据条目…".to_string(),
                                    );
                                    self.restore_real_terminal_focus_for(&dialog.workspace_id);
                                    keep_dialog = false;
                                } else {
                                    let _ = self
                                        .submission_gate
                                        .settle_failure(&operation_id, ErrorCategory::ConfigError);
                                    self.confirm_gate.cancel(&token);
                                    dialog.confirmation = Self::old_credential_delete_binding(
                                        &dialog,
                                    )
                                    .map(|binding| {
                                        self.confirm_gate.open(
                                            binding.action,
                                            binding.target,
                                            binding.generation,
                                            binding.version,
                                        )
                                    });
                                    dialog.error = Some("无法发送旧凭据删除请求：系统凭据服务不可用，未删除任何凭据。".to_string());
                                }
                            }
                            _ => {
                                self.confirm_gate.cancel(&token);
                                dialog.confirmation = None;
                                dialog.error = Some("该旧凭据删除已提交或结果未确认，本次不会重复发送；请关闭后查看通知。".to_string());
                            }
                        },
                        Err(_) => {
                            self.confirm_gate.cancel(&token);
                            dialog.confirmation = None;
                            dialog.error = Some("旧凭据删除确认已失效（主机、旧引用、新引用、配置版本或连接代际已变化），未删除任何凭据。".to_string());
                        }
                    }
                } else {
                    if let Some(token) = &dialog.confirmation {
                        self.confirm_gate.cancel(token);
                    }
                    dialog.confirmation = None;
                    dialog.error =
                        Some("旧凭据引用或当前配置已变化，确认无效；未删除任何凭据。".to_string());
                }
                if keep_dialog {
                    self.real_ssh.old_credential_delete = Some(dialog);
                }
            } else {
                self.real_ssh.old_credential_delete = Some(dialog);
            }
        }
        if let Some(mut dialog) = self.real_ssh.credential_forget.take() {
            let mut cancel = false;
            let mut confirm = false;
            let mut close_x = false;
            egui::Window::new("删除已保存的凭据？")
                .id(Id::new("tp_ssh_credential_forget_modal"))
                .order(egui::Order::Foreground)
                .collapsible(false)
                .resizable(false)
                .title_bar(false)
                .frame(dialog_frame(p))
                .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_width(602.0);
                    close_x = dialog_title_bar(ui, p, "删除已保存的凭据？");
                    ssh_dialog_body(ui, |ui| {
                        ui.label(
                            RichText::new(format!(
                                "主机：{}（{}）",
                                dialog.host_label, dialog.host_address
                            ))
                            .font(font_ui(12.2)),
                        );
                        ui.label(
                            RichText::new(format!("主机 ID：{}", dialog.host_id))
                                .font(font_mono(10.6))
                                .color(p.text_muted),
                        );
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!("凭据引用：{}", dialog.credential_ref))
                                    .font(font_mono(10.6)),
                            )
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("仅删除该系统凭据库条目及配置中的凭据引用；不会显示、读取或写入密码/密钥内容。")
                                .font(font_ui(11.0))
                                .color(p.warn),
                        );
                    });
                    let status = dialog.error.as_ref().map(|err| sanitize_text(err));
                    let (footer_cancel, footer_confirm) = dialog_footer_with_status(
                        ui,
                        p,
                        "确认删除已保存凭据",
                        true,
                        status.as_deref().map(|text| (text, p.danger)),
                    );
                    cancel = footer_cancel;
                    confirm = footer_confirm;
                });
            if close_x {
                cancel = true;
            }
            if cancel {
                if let Some(token) = &dialog.confirmation {
                    self.confirm_gate.cancel(token);
                }
            } else if confirm {
                let current_matches = self
                    .config
                    .host(&dialog.host_id)
                    .and_then(|host| host.credential_ref.as_deref())
                    == Some(dialog.credential_ref.as_str());
                let current_binding = if current_matches {
                    Self::credential_forget_binding(
                        &dialog.host_id,
                        &dialog.credential_ref,
                        self.config.revision() as u64,
                    )
                } else {
                    None
                };
                let token = dialog.confirmation.clone();
                let mut keep_dialog = true;
                if let (Some(binding), Some(token)) = (current_binding, token) {
                    match self.confirm_gate.validate(&token, &binding) {
                        Ok(()) => match self.submission_gate.begin(&binding) {
                            SubmissionDecision::Started(operation_id) => {
                                self.real_ssh_ensure_cred_worker();
                                let request_id = self.next_ssh_request_id();
                                let sent =
                                    self.real_ssh.cred_worker.as_ref().is_some_and(|worker| {
                                        worker.send(CredentialCommand::Delete {
                                            request_id,
                                            host_id: dialog.host_id.clone(),
                                            reference: dialog.credential_ref.clone(),
                                        })
                                    });
                                if sent {
                                    let target_generation = self
                                        .real_ssh
                                        .workspaces
                                        .get(&dialog.host_id)
                                        .map(|ws| ws.generation)
                                        .unwrap_or(1);
                                    if let Some(key) = OperationKey::request(
                                        &dialog.host_id,
                                        target_generation,
                                        request_id,
                                    ) {
                                        self.runtime.operation_ledger_mut().begin(
                                            key,
                                            BackgroundOperationKind::CredentialDelete,
                                            None,
                                        );
                                    }
                                    self.confirm_gate.cancel(&token);
                                    self.real_ssh.pending_credential_deletes.push(
                                        PendingCredentialDeleteUi {
                                            workspace_id: dialog.host_id.clone(),
                                            generation: target_generation,
                                            config_host_id: dialog.host_id.clone(),
                                            credential_ref: dialog.credential_ref.clone(),
                                            operation_id,
                                            request_id,
                                        },
                                    );
                                    self.set_notice(
                                        NoticeKind::Info,
                                        "正在后台删除系统凭据库中的凭据…".to_string(),
                                    );
                                    keep_dialog = false;
                                } else {
                                    let _ = self
                                        .submission_gate
                                        .settle_failure(&operation_id, ErrorCategory::ConfigError);
                                    self.confirm_gate.cancel(&token);
                                    dialog.confirmation = Self::credential_forget_binding(
                                        &dialog.host_id,
                                        &dialog.credential_ref,
                                        self.config.revision() as u64,
                                    )
                                    .map(|binding| {
                                        self.confirm_gate.open(
                                            binding.action,
                                            binding.target,
                                            binding.generation,
                                            binding.version,
                                        )
                                    });
                                    dialog.error = Some(
                                        "无法发送删除请求：系统凭据服务不可用，未删除任何凭据。"
                                            .to_string(),
                                    );
                                }
                            }
                            _ => {
                                self.confirm_gate.cancel(&token);
                                dialog.confirmation = None;
                                dialog.error = Some(
                                    "该删除请求已提交或结果未确认，本次不会重复发送；请取消后查看通知。"
                                        .to_string(),
                                );
                            }
                        },
                        Err(_) => {
                            self.confirm_gate.cancel(&token);
                            dialog.confirmation = None;
                            dialog.error = Some(
                                "删除确认已失效（主机、凭据引用或配置版本已变化），未删除任何凭据；请取消后重新打开确认。"
                                    .to_string(),
                            );
                        }
                    }
                } else {
                    if let Some(token) = &dialog.confirmation {
                        self.confirm_gate.cancel(token);
                    }
                    dialog.confirmation = None;
                    dialog.error = Some(
                        "已保存凭据引用已变化或确认令牌缺失，未删除任何凭据；请取消后刷新重试。"
                            .to_string(),
                    );
                }
                if keep_dialog {
                    self.real_ssh.credential_forget = Some(dialog);
                }
            } else {
                self.real_ssh.credential_forget = Some(dialog);
            }
        }
        if let Some(mut prompt) = self.real_ssh.auth_prompt.take() {
            let mut submit = false;
            let mut cancel = false;
            let cred_status = self.real_ssh.cred_status.clone();
            let previous_method = prompt.method;
            egui::Area::new(Id::new("tp_ssh_auth_modal"))
                .order(egui::Order::Foreground)
                .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    dialog_frame(p).show(ui, |ui| {
                        ui.set_width(532.0);
                        let close_x = dialog_title_bar(ui, p, "SSH 登录");
                        ssh_dialog_body(ui, |ui| {
                            if let Some(route)=prompt.route.as_ref() {
                                if !route.jumps().is_empty() {
                                    ui.label(RichText::new(route.description()).color(p.accent_text));
                                }
                            }
                            ui.label(
                                RichText::new(format!(
                                    "{}  ·  {}@{}:{}",
                                    prompt.display_name, prompt.username, prompt.host, prompt.port
                                ))
                                .font(font_ui(12.4))
                                .color(p.text_muted),
                            );
                            if prompt.loading {
                                ui.add_space(12.0);
                                ui.label(
                                    RichText::new("正在后台读取系统凭据库中已保存的凭据…")
                                        .font(font_ui(13.0))
                                        .color(p.text),
                                );
                            } else {
                                ui.add_space(8.0);
                                ui.label(
                                    RichText::new("认证方式")
                                        .font(font_ui(12.0))
                                        .color(p.text_muted),
                                );
                                ui.horizontal_wrapped(|ui| {
                                    for method in AuthMethod::ALL {
                                        ui.selectable_value(
                                            &mut prompt.method,
                                            method,
                                            method.label(),
                                        );
                                    }
                                });
                                ui.add_space(8.0);
                                let mut show_password = false;
                                match prompt.method {
                                    AuthMethod::Password => {
                                        ui.label(
                                            RichText::new("口令（仅本次使用）")
                                                .font(font_ui(12.2))
                                                .color(p.text_muted),
                                        );
                                        show_password = true;
                                    }
                                    AuthMethod::PublicKey => {
                                        ui.label(
                                            RichText::new("私钥文件路径（只保存路径，不保存私钥正文）")
                                                .font(font_ui(12.2))
                                                .color(p.text_muted),
                                        );
                                        let path_resp = ui.add(
                                            egui::TextEdit::singleline(&mut prompt.identity_file)
                                                .hint_text("例如 ~/.ssh/id_ed25519")
                                                .desired_width(f32::INFINITY),
                                        );
                                        if prompt.focus_first {
                                            path_resp.request_focus();
                                            prompt.focus_first = false;
                                        }
                                        ui.add_space(4.0);
                                        ui.label(
                                            RichText::new("私钥口令（未加密可留空，仅保存在内存）")
                                                .font(font_ui(12.2))
                                                .color(p.text_muted),
                                        );
                                        show_password = true;
                                    }
                                    AuthMethod::Agent => {
                                        ui.label(
                                            RichText::new("使用系统 SSH Agent 中已有身份签名；不导出私钥、不开启转发。")
                                                .font(font_ui(12.2))
                                                .color(p.text_muted),
                                        );
                                    }
                                    AuthMethod::KeyboardInteractive => {
                                        ui.label(
                                            RichText::new("连接后按服务器每一轮提示输入；每轮回复只保存在内存。")
                                                .font(font_ui(12.2))
                                                .color(p.text_muted),
                                        );
                                    }
                                }
                                if show_password {
                                    let hint = if prompt.method == AuthMethod::PublicKey {
                                        "输入私钥口令（可留空）"
                                    } else {
                                        "输入 SSH 口令"
                                    };
                                    let resp = ui.add(
                                        egui::TextEdit::singleline(&mut prompt.password)
                                            .password(true)
                                            .hint_text(hint)
                                            .desired_width(f32::INFINITY),
                                    );
                                    if prompt.focus_first && prompt.method == AuthMethod::Password {
                                        resp.request_focus();
                                        prompt.focus_first = false;
                                    }
                                }
                                ui.add_space(6.0);
                                let supports_save = matches!(
                                    prompt.method,
                                    AuthMethod::Password | AuthMethod::PublicKey
                                );
                                match &cred_status {
                                    Some(Ok(())) => {
                                        if supports_save {
                                            ui.checkbox(
                                                &mut prompt.save_secret,
                                                "认证成功后保存到系统凭据库（默认仅本次使用）",
                                            );
                                        }
                                    }
                                    Some(Err(reason)) => {
                                        prompt.save_secret = false;
                                        ui.label(
                                            RichText::new(format!(
                                                "⚠ {}",
                                                unavailable_notice(&reason)
                                            ))
                                            .font(font_ui(11.8))
                                            .color(p.warn),
                                        );
                                    }
                                    None => {
                                        prompt.save_secret = false;
                                        ui.label(
                                            RichText::new("正在后台检查系统凭据库可用性…")
                                                .font(font_ui(11.6))
                                                .color(p.text_faint),
                                        );
                                    }
                                }
                            }
                        });
                        if prompt.loading {
                            let (footer_cancel, _) =
                                ssh_dialog_footer_custom(ui, p, "取消", None, None);
                            if close_x || footer_cancel {
                                cancel = true;
                            }
                        } else {
                            let status = prompt.error.as_ref().map(|err| sanitize_text(err));
                            let (footer_cancel, footer_submit) = dialog_footer_with_status(
                                ui,
                                p,
                                "连接",
                                false,
                                status.as_deref().map(|text| (text, p.danger)),
                            );
                            if close_x || footer_cancel {
                                cancel = true;
                            }
                            if footer_submit {
                                submit = true;
                            }
                            if ui.input(|i| i.key_pressed(egui::Key::Enter))
                                && !self.ime_composing
                                && !self.ime_commit_this_frame
                            {
                                submit = true;
                            }
                        }
                    });
                });
            if prompt.method != previous_method {
                if let Some(request_id) = prompt.credential_request.take() {
                    self.abandon_credential_operation(
                        BackgroundOperationKind::CredentialLoad,
                        request_id,
                    );
                }
                prompt.password.zeroize();
                prompt.error = None;
                prompt.saved_reference = None;
                prompt.save_secret = false;
                prompt.loading = false;
            }
            if submit {
                if prompt.method == AuthMethod::PublicKey && prompt.identity_file.trim().is_empty()
                {
                    prompt.error = Some("请输入私钥文件路径。".to_string());
                    self.real_ssh.auth_prompt = Some(prompt);
                } else {
                    self.real_ssh_submit_auth(ctx, prompt, None);
                }
            } else if cancel {
                if let Some(request_id) = prompt.credential_request.take() {
                    self.abandon_credential_operation(
                        BackgroundOperationKind::CredentialLoad,
                        request_id,
                    );
                }
            } else {
                self.real_ssh.auth_prompt = Some(prompt);
            }
        }
        if let Some(mut prompt) = self.real_ssh.ki_prompt.take() {
            let mut submit = false;
            let mut cancel = false;
            egui::Area::new(Id::new("tp_ssh_ki_modal"))
                .order(egui::Order::Foreground)
                .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    dialog_frame(p).show(ui, |ui| {
                        ui.set_width(542.0);
                        let (title, action) = if prompt.local_jump_credential {
                            ("跳板机认证", "连接")
                        } else {
                            ("键盘交互认证", "发送本轮回复")
                        };
                        let close_x = dialog_title_bar(ui, p, title);
                        ssh_dialog_body(ui, |ui| {
                            if let Some(label) = self
                                .real_ssh
                                .workspaces
                                .get(&prompt.host_id)
                                .and_then(|ws| ws.route_step.as_deref())
                            {
                                ui.label(RichText::new(label).color(p.accent_text));
                            }
                            if !prompt.name.is_empty() {
                                ui.label(
                                    RichText::new(&prompt.name)
                                        .font(font_ui(13.0))
                                        .color(p.accent_text),
                                );
                            }
                            if !prompt.local_jump_credential && !prompt.instructions.is_empty() {
                                ui.label(
                                    RichText::new(&prompt.instructions)
                                        .font(font_ui(12.2))
                                        .color(p.text_muted),
                                );
                            }
                            ui.add_space(8.0);
                            for index in 0..prompt.prompts.len() {
                                let (text, echo) = &prompt.prompts[index];
                                ui.label(
                                    RichText::new(text).font(font_ui(12.2)).color(p.text_muted),
                                );
                                let answer = egui::TextEdit::singleline(&mut prompt.answers[index]);
                                let answer = if *echo { answer } else { answer.password(true) };
                                let resp = ui.add(answer.desired_width(f32::INFINITY));
                                if prompt.focus_first && index == 0 {
                                    resp.request_focus();
                                    prompt.focus_first = false;
                                }
                            }
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new("本轮回复仅保存在内存，不会写入配置或日志。")
                                    .font(font_ui(11.6))
                                    .color(p.text_faint),
                            );
                        });
                        let (footer_cancel, footer_submit) = ssh_dialog_footer_custom(
                            ui,
                            p,
                            "取消登录",
                            Some((action, false)),
                            None,
                        );
                        if close_x || footer_cancel {
                            cancel = true;
                        }
                        if footer_submit {
                            submit = true;
                        }
                        if ui.input(|i| i.key_pressed(egui::Key::Enter))
                            && !self.ime_composing
                            && !self.ime_commit_this_frame
                        {
                            submit = true;
                        }
                    });
                });
            if submit {
                let responses: Vec<zeroize::Zeroizing<String>> = prompt
                    .answers
                    .iter_mut()
                    .map(|answer| zeroize::Zeroizing::new(std::mem::take(answer)))
                    .collect();
                if let Some(worker) = self.real_ssh.worker.as_ref() {
                    let _ = worker.send(SshCommand::KeyboardInteractiveRespond {
                        host_id: prompt.host_id.clone(),
                        generation: prompt.generation,
                        prompt_id: prompt.prompt_id,
                        responses: Some(responses),
                    });
                }
            } else if cancel {
                if let Some(worker) = self.real_ssh.worker.as_ref() {
                    let _ = worker.send(SshCommand::KeyboardInteractiveRespond {
                        host_id: prompt.host_id.clone(),
                        generation: prompt.generation,
                        prompt_id: prompt.prompt_id,
                        responses: None,
                    });
                }
                self.set_notice(
                    NoticeKind::Info,
                    if prompt.local_jump_credential {
                        "已取消跳板机认证。"
                    } else {
                        "已取消键盘交互认证。"
                    }
                    .to_string(),
                );
            } else {
                self.real_ssh.ki_prompt = Some(prompt);
            }
        }
        if let Some(prompt) = self.real_ssh.hostkey_prompt.take() {
            let mut decision: Option<bool> = None;
            egui::Area::new(Id::new("tp_ssh_hostkey_modal"))
                .order(egui::Order::Foreground)
                .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    dialog_frame(p).show(ui, |ui| {
                        ui.set_width(542.0);
                        let close_x = dialog_title_bar(
                            ui,
                            p,
                            if prompt.changed {
                                "主机密钥已变化"
                            } else {
                                "首次连接：确认主机密钥"
                            },
                        );
                        ssh_dialog_body(ui, |ui| {
                            if let Some(label)=self.real_ssh.workspaces.get(&prompt.workspace_id).and_then(|ws|ws.route_step.as_deref()) {
                                ui.label(RichText::new(label).color(p.accent_text));
                            }
                            ui.label(
                                RichText::new(format!("{}:{}", prompt.host, prompt.port))
                                    .font(font_mono(13.0))
                                    .color(p.text),
                            );
                            ui.label(
                                RichText::new(format!("算法 {}", prompt.algorithm))
                                    .font(font_ui(12.4))
                                    .color(p.text_muted),
                            );
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(&prompt.fingerprint)
                                    .font(font_mono(13.0))
                                    .color(p.accent_text),
                            );
                            if prompt.changed {
                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new("指纹与本地信任记录不同，连接已停止。仅确认这是预期的密钥变化后才信任。")
                                        .font(font_ui(12.2))
                                        .color(p.danger),
                                );
                                for previous in &prompt.previous {
                                    ui.label(
                                        RichText::new(format!("已信任：{previous}"))
                                            .font(font_mono(11.2))
                                            .color(p.text_muted),
                                    );
                                }
                            } else {
                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new("接受后会把该指纹保存在本地 known_hosts 表中。")
                                        .font(font_ui(12.0))
                                        .color(p.text_muted),
                                );
                            }
                        });
                        let accept_label = if prompt.changed {
                            "信任新密钥并继续"
                        } else {
                            "接受并继续"
                        };
                        let (footer_reject, footer_accept) = ssh_dialog_footer_custom(
                            ui,
                            p,
                            "拒绝并取消连接",
                            Some((accept_label, false)),
                            None,
                        );
                        if footer_accept {
                            decision = Some(true);
                        }
                        if footer_reject || close_x {
                            decision = Some(false);
                        }
                    });
                });
            match decision {
                Some(true) => {
                    let binding = Self::host_key_confirmation_binding(&prompt);
                    let token = prompt.confirmation.clone();
                    match (binding, token) {
                        (Some(binding), Some(token)) => {
                            match self.confirm_gate.validate(&token, &binding) {
                                Ok(()) => match self.submission_gate.begin(&binding) {
                                    SubmissionDecision::Started(operation_id) => {
                                        let sent =
                                            self.real_ssh.worker.as_ref().is_some_and(|worker| {
                                                worker.send(SshCommand::HostKeyDecision {
                                                    host_id: prompt.workspace_id.clone(),
                                                    generation: prompt.generation,
                                                    prompt_id: prompt.prompt_id,
                                                    accept: true,
                                                })
                                            });
                                        if sent {
                                            let _ =
                                                self.submission_gate.settle_success(&operation_id);
                                            self.confirm_gate.cancel(&token);
                                        } else {
                                            let _ = self.submission_gate.settle_failure(
                                                &operation_id,
                                                ErrorCategory::ConfigError,
                                            );
                                            self.confirm_gate.cancel(&token);
                                            self.set_notice(
                                                NoticeKind::Warn,
                                                "无法提交主机密钥决定：SSH worker 不可用；未接受新密钥。"
                                                    .to_string(),
                                            );
                                        }
                                    }
                                    _ => {
                                        self.confirm_gate.cancel(&token);
                                        self.send_host_key_reject(&prompt);
                                        self.set_notice(
                                            NoticeKind::Warn,
                                            "该主机密钥确认已提交或失效，本次未重复接受；连接已安全取消，请重新连接。"
                                                .to_string(),
                                        );
                                    }
                                },
                                Err(_) => {
                                    self.confirm_gate.cancel(&token);
                                    self.send_host_key_reject(&prompt);
                                    self.set_notice(
                                        NoticeKind::Warn,
                                        "主机密钥确认已失效（目标、代际或提示版本变化），未接受任何新密钥；请重新连接。"
                                            .to_string(),
                                    );
                                }
                            }
                        }
                        _ => {
                            if let Some(token) = &prompt.confirmation {
                                self.confirm_gate.cancel(token);
                            }
                            self.send_host_key_reject(&prompt);
                            self.set_notice(
                                NoticeKind::Warn,
                                "主机密钥确认令牌缺失或无效，未接受新密钥；连接已取消。"
                                    .to_string(),
                            );
                        }
                    }
                }
                Some(false) => {
                    if let Some(token) = &prompt.confirmation {
                        self.confirm_gate.cancel(token);
                    }
                    self.send_host_key_reject(&prompt);
                    self.set_notice(
                        NoticeKind::Info,
                        "已拒绝该主机密钥，连接取消；信任记录未修改。".to_string(),
                    );
                }
                None => {
                    self.real_ssh.hostkey_prompt = Some(prompt);
                }
            }
        }
        if let Some(mut editor) = self.real_ssh.tag_editor.take() {
            let mut save = false;
            let mut cancel = false;
            egui::Area::new(Id::new("tp_ssh_tag_modal"))
                .order(egui::Order::Foreground)
                .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    dialog_frame(p).show(ui, |ui| {
                        ui.set_width(472.0);
                        let close_x = dialog_title_bar(ui, p, "编辑标签");
                        ssh_dialog_body(ui, |ui| {
                            ui.label(
                                RichText::new("逗号分隔的本地非敏感标签，仅用于搜索与筛选。")
                                    .font(font_ui(12.0))
                                    .color(p.text_muted),
                            );
                            ui.add_space(6.0);
                            ui.add(
                                egui::TextEdit::singleline(&mut editor.text)
                                    .hint_text("例如：生产, 华东")
                                    .desired_width(f32::INFINITY),
                            );
                        });
                        let (footer_cancel, footer_save) =
                            dialog_footer_with_status(ui, p, "保存标签", false, None);
                        if close_x || footer_cancel {
                            cancel = true;
                        }
                        if footer_save {
                            save = true;
                        }
                    });
                });
            if save {
                let tags = host_tools::normalize_tags(&editor.text);
                let host_id = editor.host_id.clone();
                let mut updated = self.config.clone();
                match updated.set_ssh_host_tag_names(&host_id, &tags) {
                    Ok(_) => {
                        if self.real_ssh_commit_config(updated, "标签") {
                            self.set_notice(NoticeKind::Success, "主机标签已保存。".to_string());
                        } else {
                            self.real_ssh.tag_editor = Some(editor);
                        }
                    }
                    Err(err) => {
                        self.set_notice(NoticeKind::Warn, format!("标签保存失败：{err}"));
                        self.real_ssh.tag_editor = Some(editor);
                    }
                }
            } else if !cancel {
                self.real_ssh.tag_editor = Some(editor);
            }
        }
        if let Some(mut dialog) = self.real_ssh.import_dialog.take() {
            let mut parse_clicked = false;
            let mut apply_clicked = false;
            let mut cancel = false;
            egui::Area::new(Id::new("tp_ssh_import_modal"))
                .order(egui::Order::Foreground)
                .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    dialog_frame(p).show(ui, |ui| {
                        ui.set_width(682.0);
                        let close_x =
                            dialog_title_bar(ui, p, "导入 SSH 配置（先预览，再确认）");
                        ssh_dialog_body(ui, |ui| {
                            ui.label(
                                RichText::new("仅解析 Host / HostName / Port / User / IdentityFile；不执行命令，不读取或保存私钥正文。通配/否定 Host、ProxyCommand/Include 等列入跳过项。")
                                    .font(font_ui(12.0))
                                    .color(p.text_muted),
                            );
                            ui.add_space(6.0);
                            ui.add(
                                egui::TextEdit::multiline(&mut dialog.text)
                                    .hint_text("把 ssh_config 文本粘贴到这里（不会自动读文件或执行命令）")
                                    .desired_rows(9)
                                    .desired_width(f32::INFINITY)
                                    .font(font_mono(12.0)),
                            );
                            let has_items = dialog
                                .preview
                                .as_ref()
                                .is_some_and(|preview| !preview.items.is_empty());
                            if has_items {
                                ui.add_space(6.0);
                                if box_button(ui, p, "解析预览").clicked() {
                                    parse_clicked = true;
                                }
                            }
                            if let Some(preview) = &dialog.preview {
                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new(format!(
                                        "解析结果：将导入 {} 项，跳过 {} 项",
                                        preview.items.len(),
                                        preview.skipped.len()
                                    ))
                                    .font(font_bold(12.5))
                                    .color(p.text),
                                );
                                ScrollArea::vertical().max_height(170.0).show(ui, |ui| {
                                    for item in &preview.items {
                                        ui.label(
                                            RichText::new(format!(
                                                "导入：{} → {}@{}:{}  {}",
                                                sanitize_text(&item.name),
                                                sanitize_text(&item.username),
                                                sanitize_text(&item.address),
                                                item.port,
                                                sanitize_text(
                                                    item.identity_file.as_deref().unwrap_or("")
                                                )
                                            ))
                                            .font(font_mono(11.6))
                                            .color(p.ok),
                                        );
                                    }
                                    for skip in &preview.skipped {
                                        ui.label(
                                            RichText::new(format!(
                                                "跳过{}：{} — {}",
                                                skip.line
                                                    .map(|line| format!("（第 {line} 行）"))
                                                    .unwrap_or_default(),
                                                sanitize_text(&skip.label),
                                                sanitize_text(&skip.reason)
                                            ))
                                            .font(font_ui(11.6))
                                            .color(p.warn),
                                        );
                                    }
                                });
                            }
                        });
                        let import_count = dialog.preview.as_ref().map(|preview| preview.items.len());
                        let confirm_is_apply = import_count.is_some_and(|count| count > 0);
                        let confirm_label = if confirm_is_apply {
                            format!("确认导入 {} 项", import_count.unwrap_or(0))
                        } else {
                            "解析预览".to_string()
                        };
                        let status = dialog.error.as_ref().map(|err| sanitize_text(err));
                        let (footer_cancel, footer_confirm) = dialog_footer_with_status(
                            ui,
                            p,
                            &confirm_label,
                            false,
                            status.as_deref().map(|text| (text, p.danger)),
                        );
                        if close_x || footer_cancel {
                            cancel = true;
                        }
                        if footer_confirm {
                            if confirm_is_apply {
                                apply_clicked = true;
                            } else {
                                parse_clicked = true;
                            }
                        }
                    });
                });
            let mut keep_dialog = true;
            if parse_clicked {
                let preview = host_tools::parse_ssh_config(&dialog.text, &self.config);
                if preview.items.is_empty() && preview.skipped.is_empty() {
                    dialog.error = Some("未解析到任何 Host 配置。".to_string());
                } else {
                    dialog.error = None;
                }
                dialog.preview = Some(preview);
            }
            if apply_clicked {
                if let Some(preview) = dialog.preview.as_ref() {
                    let mut updated = self.config.clone();
                    let report = host_tools::apply_import(&mut updated, preview);
                    if report.imported == 0 {
                        dialog.error = Some(format!(
                            "没有新导入的主机；{} 项被跳过（可能为重复项）。",
                            report.skipped.len()
                        ));
                    } else if self.real_ssh_commit_config(updated, "导入配置") {
                        self.set_notice(
                            NoticeKind::Success,
                            format!(
                                "已导入 {} 台 SSH 主机；跳过 {} 项（详见解析预览）。",
                                report.imported,
                                report.skipped.len()
                            ),
                        );
                        keep_dialog = false;
                    } else {
                        dialog.error = Some("导入配置保存失败，未改变现有配置。".to_string());
                    }
                }
            }
            if cancel {
                keep_dialog = false;
            }
            if keep_dialog {
                self.real_ssh.import_dialog = Some(dialog);
            }
        }
        if let Some(mut dialog) = self.real_ssh.export_dialog.take() {
            let mut confirm = false;
            let mut cancel = false;
            egui::Area::new(Id::new("tp_ssh_export_modal"))
                .order(egui::Order::Foreground)
                .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    dialog_frame(p).show(ui, |ui| {
                        ui.set_width(602.0);
                        let close_x = dialog_title_bar(ui, p, "导出安全配置");
                        ssh_dialog_body(ui, |ui| {
                            ui.label(
                                RichText::new("termpier-safe-export JSON（version 1）仅导出非敏感配置；不含密码、私钥正文、验证码或凭据引用。")
                                    .font(font_ui(12.2))
                                    .color(p.text_muted),
                            );
                            ui.label(
                                RichText::new("地址、用户名、主机名与私钥文件路径也可能敏感，请保存到受控位置。")
                                    .font(font_ui(12.2))
                                    .color(p.warn),
                            );
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new("导出文件路径")
                                    .font(font_ui(12.0))
                                    .color(p.text_muted),
                            );
                            ui.add(
                                egui::TextEdit::singleline(&mut dialog.path)
                                    .desired_width(f32::INFINITY),
                            );
                            ui.checkbox(
                                &mut dialog.ack,
                                "我已了解地址等元数据也可能敏感，确认导出到该文件",
                            );
                        });
                        let status = dialog.error.as_ref().map(|err| sanitize_text(err));
                        let (footer_cancel, footer_confirm) = dialog_footer_with_status(
                            ui,
                            p,
                            "确认导出到文件",
                            false,
                            status.as_deref().map(|text| (text, p.danger)),
                        );
                        if close_x || footer_cancel {
                            cancel = true;
                        }
                        if footer_confirm {
                            confirm = true;
                        }
                    });
                });
            let mut keep_dialog = true;
            if confirm {
                if !dialog.ack {
                    dialog.error =
                        Some("请先勾选确认：地址、用户名等元数据也可能敏感。".to_string());
                } else {
                    match host_tools::export_safe_config(&self.config) {
                        Ok(json) => match std::fs::write(&dialog.path, json) {
                            Ok(()) => {
                                self.set_notice(
                                    NoticeKind::Success,
                                    "安全导出已写入所选文件（不含凭据/密钥正文/凭据引用）。"
                                        .to_string(),
                                );
                                keep_dialog = false;
                            }
                            Err(err) => dialog.error = Some(format!("写入导出文件失败：{err}")),
                        },
                        Err(err) => dialog.error = Some(format!("生成导出内容失败：{err}")),
                    }
                }
            }
            if cancel {
                keep_dialog = false;
            }
            if keep_dialog {
                self.real_ssh.export_dialog = Some(dialog);
            }
        }
        self.show_real_transfer_modals(ctx, p);
        self.show_real_ops_modals(ctx, p);
        self.show_real_monitor_modals(ctx, p);
        self.show_ssh_host_actions_menu(ctx, p);
    }

    // ------------------------------------------------------- real SSH panels

    pub(super) fn real_files_panel(&mut self, ui: &mut Ui, p: &Palette, host_id: &str, rect: Rect) {
        self.real_sftp_files_panel(ui, p, host_id, rect);
    }

    pub(super) fn real_system_panel(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        host_id: &str,
        rect: Rect,
    ) {
        self.real_monitor_panel(ui, p, host_id, rect);
    }

    /// Minimal, functional real-terminal panel. It deliberately reuses the
    /// existing three-column layout, palette and typography rather than doing
    /// a UI redesign.
    pub(super) fn real_terminal_panel(&mut self, ui: &mut Ui, p: &Palette, host_id: &str) {
        let rect = ui.max_rect();
        ui.painter().rect_filled(rect, 0.0, p.terminal_bg);
        ui.painter().vline(
            rect.left() + 0.5,
            rect.y_range(),
            Stroke::new(1.0, p.terminal_border),
        );
        ui.painter().vline(
            rect.right() - 0.5,
            rect.y_range(),
            Stroke::new(1.0, p.terminal_border),
        );
        let Some(meta) = self.real_ssh.workspaces.get(host_id).cloned() else {
            return;
        };
        let Some(runtime_ws) = self.runtime.workspace(host_id).cloned() else {
            return;
        };
        let header_h = 44.0_f32;
        let header_rect = Rect::from_min_max(rect.min, pos2(rect.right(), rect.top() + header_h));
        record_rect(ui, "terminal.tabbar", header_rect);
        ui.painter().rect_filled(header_rect, 0.0, p.panel);
        ui.painter().hline(
            header_rect.x_range(),
            header_rect.bottom() - 0.5,
            Stroke::new(1.0, p.line),
        );
        let mut switch_to: Option<String> = None;
        let mut close_term: Option<(String, u64)> = None;
        let mut new_terminal: Option<u64> = None;
        let mut reconnect = false;
        let mut retry_open: Option<u64> = None;
        let mut independent = false;
        let mut menu_request: Option<(MenuTarget, [f32; 2])> = None;
        let active_size = runtime_ws
            .active_terminal()
            .map(|t| (t.cols, t.rows))
            .filter(|(cols, rows)| *cols > 0 && *rows > 0);
        let connected_header = matches!(meta.status, SshStatus::Connected);
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(header_rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.set_clip_rect(header_rect);
                ui.spacing_mut().item_spacing = Vec2::new(0.0, 0.0);
                for terminal in &runtime_ws.terminals {
                    let active =
                        runtime_ws.active_terminal.as_deref() == Some(terminal.id.as_str());
                    let title_font = if active {
                        font_bold(13.0)
                    } else {
                        font_ui(13.0)
                    };
                    let shown_title =
                        truncate_to_width(ui, &terminal.title, title_font.clone(), 180.0);
                    let title_w = text_width(ui, &shown_title, title_font.clone());
                    let tab_w = 82.0 + title_w;
                    let (tab_rect, _) =
                        ui.allocate_exact_size(Vec2::new(tab_w, header_h), Sense::hover());
                    let close_side = 25.0_f32;
                    let close_rect = Rect::from_min_size(
                        pos2(
                            tab_rect.right() - 1.0 - 5.0 - close_side,
                            tab_rect.top() + (header_h - close_side) * 0.5,
                        ),
                        Vec2::splat(close_side),
                    );
                    let main_rect = Rect::from_min_max(
                        tab_rect.min,
                        pos2(close_rect.left() - 1.0, tab_rect.bottom()),
                    );
                    let tab_resp = ui.interact(
                        main_rect,
                        Id::new(("tp_real_terminal_tab", host_id, terminal.id.as_str())),
                        Sense::click(),
                    );
                    if active {
                        ui.painter().rect_filled(tab_rect, 0.0, p.terminal_bg);
                    } else if tab_resp.hovered() {
                        ui.painter().rect_filled(tab_rect, 0.0, p.hover);
                    } else {
                        ui.painter().rect_filled(tab_rect, 0.0, p.panel);
                    }
                    ui.painter().vline(
                        tab_rect.right() - 0.5,
                        tab_rect.y_range(),
                        Stroke::new(1.0, p.soft),
                    );
                    if active {
                        let underline =
                            Rect::from_min_size(tab_rect.min, Vec2::new(tab_rect.width(), 2.0));
                        ui.painter().rect_filled(underline, 0.0, p.accent);
                        record_rect(
                            ui,
                            format!("terminal.tab.underline:{}", terminal.id),
                            underline,
                        );
                    }
                    let icon_rect = Rect::from_center_size(
                        pos2(tab_rect.left() + 16.0 + 8.0, tab_rect.center().y),
                        Vec2::splat(16.0),
                    );
                    paint_icon(
                        ui.painter(),
                        icon_rect,
                        UiIcon::Term,
                        if active { p.blue } else { p.muted },
                        ICON_STROKE,
                    );
                    ui.painter().text(
                        pos2(icon_rect.right() + 8.0, tab_rect.center().y),
                        Align2::LEFT_CENTER,
                        shown_title,
                        title_font,
                        if active { p.text } else { p.text_muted },
                    );
                    record_rect(ui, format!("terminal.tab:{}", terminal.id), tab_rect);
                    if active {
                        record_rect(ui, "terminal.tab.active", tab_rect);
                    } else {
                        record_rect(ui, "terminal.tab.inactive", tab_rect);
                    }
                    let close_label = format!("关闭 {}", terminal.title);
                    let mut close_clicked = false;
                    // Use an explicit child Ui for the 25px close slot without
                    // allocating in the tab-strip parent (the next tab/+ must
                    // stay at the real end of the previous tab).
                    let mut close_ui = ui.new_child(
                        UiBuilder::new()
                            .max_rect(close_rect)
                            .layout(Layout::left_to_right(Align::Center)),
                    );
                    let close = ic_button_sized(
                        &mut close_ui,
                        p,
                        UiIcon::X,
                        &close_label,
                        false,
                        close_side,
                    );
                    record_rect(
                        &close_ui,
                        format!("terminal.tab.close:{}", terminal.id),
                        close.rect,
                    );
                    if close.clicked() {
                        close_clicked = true;
                    }
                    if close_clicked {
                        close_term = Some((terminal.id.clone(), meta.generation));
                    } else if tab_resp.clicked() {
                        switch_to = Some(terminal.id.clone());
                    } else if tab_resp.secondary_clicked() {
                        let pos = tab_resp
                            .interact_pointer_pos()
                            .map(|pos| [pos.x, pos.y])
                            .unwrap_or([tab_rect.left(), tab_rect.bottom()]);
                        menu_request = Some((
                            MenuTarget::SshHostRow {
                                id: host_id.to_string(),
                            },
                            pos,
                        ));
                    }
                }
                if connected_header {
                    ui.add_space(3.0);
                    let plus = ic_button_sized(ui, p, UiIcon::Plus, "复制终端", false, 28.0);
                    record_rect(ui, "terminal.tab.new", plus.rect);
                    if plus.clicked() {
                        new_terminal = Some(meta.generation);
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 0.0);
                    ui.add_space(8.0);
                    let more = ic_button(ui, p, UiIcon::More, "终端标签菜单", false);
                    record_rect(ui, "terminal.tabs.menu", more.rect);
                    if more.clicked() {
                        menu_request = Some((
                            MenuTarget::SshHostRow {
                                id: host_id.to_string(),
                            },
                            [more.rect.left(), more.rect.bottom() + 2.0],
                        ));
                    }
                    if let Some((cols, rows)) = active_size {
                        let size = ui.label(
                            RichText::new(format!("{cols} × {rows}"))
                                .font(font_mono(12.0))
                                .color(p.faint),
                        );
                        record_rect(ui, "terminal.tabs.size", size.rect);
                    }
                    if matches!(
                        meta.status,
                        SshStatus::Interrupted { .. }
                            | SshStatus::Failed { .. }
                            | SshStatus::Closed
                    ) && box_button(ui, p, "重连 / 重新登录").clicked()
                    {
                        reconnect = true;
                    }
                });
            },
        );
        if let Some((target, pos)) = menu_request {
            self.open_menu(target, pos);
        }
        if let Some(term_id) = switch_to {
            if let Some(ws) = self.runtime.workspace_mut(host_id) {
                ws.active_terminal = Some(term_id.clone());
            }
            self.real_ssh.focus = Some((host_id.to_string(), term_id));
            self.terminal_input_focused = true;
        }
        if let Some((term_id, generation)) = close_term {
            self.dispatch_real_close_terminal_button(host_id, term_id, generation, ui.ctx());
            return;
        }
        if let Some(generation) = new_terminal {
            self.dispatch_real_new_terminal_button(host_id, generation, ui.ctx());
        }
        if reconnect {
            self.real_ssh_begin_reconnect(host_id);
            return;
        }
        // Failure/recovery banner below the header.
        let mut body_top = rect.top() + header_h;
        if let Some(failure) = meta.open_failure.as_ref() {
            let alert_rect = Rect::from_min_max(
                pos2(rect.left() + 1.0, body_top),
                pos2(rect.right() - 1.0, body_top + 62.0),
            );
            ui.painter().rect_filled(alert_rect, 0.0, p.danger_soft);
            ui.painter().hline(
                alert_rect.x_range(),
                alert_rect.bottom() - 0.5,
                Stroke::new(1.0, p.danger),
            );
            ui.scope_builder(
                UiBuilder::new()
                    .max_rect(alert_rect.shrink2(Vec2::new(12.0, 5.0)))
                    .layout(Layout::top_down(Align::Min)),
                |ui| {
                    ui.set_clip_rect(alert_rect);
                    ui.label(
                        RichText::new(format!("无法打开终端：{}", sanitize_text(&failure.reason)))
                            .font(font_ui(11.8))
                            .color(p.danger),
                    );
                    ui.horizontal(|ui| {
                        if matches!(meta.status, SshStatus::Connected)
                            && ui.button("重试打开新终端").clicked()
                        {
                            retry_open = Some(meta.generation);
                        }
                        if ui
                            .button("另开独立连接…")
                            .on_hover_text(
                                "将重新认证一次，建立新的 SSH 连接；原有连接与终端保持不变。",
                            )
                            .clicked()
                        {
                            independent = true;
                        }
                    });
                },
            );
            body_top = alert_rect.bottom();
            if let Some(generation) = retry_open {
                self.dispatch_real_new_terminal_button(host_id, generation, ui.ctx());
            }
            if independent {
                self.real_ssh_begin_independent(host_id);
                return;
            }
        }
        let body_rect = Rect::from_min_max(
            pos2(rect.left() + 1.0, body_top),
            pos2(rect.right() - 1.0, rect.bottom()),
        );
        let font_size = f32::from(self.settings.terminal_font_size);
        let term_font = font_mono(font_size);
        let line_h = font_size * 1.48;
        let char_w = ui.fonts(|f| f.glyph_width(&term_font, 'M')).max(1.0);
        self.measured_char_width = char_w;
        self.terminal_min_width = layout::terminal_min_width(char_w, 44.0);

        let active_term = runtime_ws
            .active_terminal
            .as_deref()
            .and_then(|id| runtime_ws.terminals.iter().find(|t| t.id == id))
            .cloned();
        let Some(term) = active_term else {
            // Empty state: connection progress, error, or reconnect entry.
            let mut start_reconnect = false;
            let mut retry_open_here: Option<u64> = None;
            let mut new_here: Option<u64> = None;
            ui.scope_builder(
                UiBuilder::new()
                    .max_rect(body_rect)
                    .layout(Layout::top_down(Align::Center)),
                |ui| {
                    ui.set_clip_rect(body_rect);
                    ui.add_space((body_rect.height() * 0.22).max(24.0));
                    let (title, color) = match &meta.status {
                        SshStatus::Connecting => {
                            ("正在连接 SSH 主机…".to_string(), p.terminal_text)
                        }
                        SshStatus::VerifyingHostKey => ("等待确认主机密钥…".to_string(), p.warn),
                        SshStatus::Authenticating => {
                            ("正在进行口令认证…".to_string(), p.terminal_text)
                        }
                        SshStatus::Connected => {
                            ("已连接，尚无终端页签".to_string(), p.terminal_text)
                        }
                        SshStatus::Interrupted { reason } => {
                            (format!("连接已中断：{reason}"), p.danger)
                        }
                        SshStatus::Failed { reason, .. } => {
                            (format!("连接失败：{reason}"), p.danger)
                        }
                        SshStatus::Closed => ("连接已关闭".to_string(), p.terminal_text),
                    };
                    ui.label(RichText::new(title).font(font_bold(16.0)).color(color));
                    if matches!(meta.status, SshStatus::Connected) {
                        ui.add_space(8.0);
                        if ui.button("打开新终端").clicked() {
                            new_here = Some(meta.generation);
                        }
                    }
                    if matches!(
                        meta.status,
                        SshStatus::Failed { .. }
                            | SshStatus::Interrupted { .. }
                            | SshStatus::Closed
                    ) {
                        ui.add_space(8.0);
                        if ui.button("重连 / 重新登录").clicked() {
                            start_reconnect = true;
                        }
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("重连会重新校验主机密钥并认证；旧输入不会自动重发。")
                                .font(font_ui(11.8))
                                .color(p.terminal_muted),
                        );
                    }
                    if meta.open_failure.is_some() {
                        ui.add_space(8.0);
                        if ui.button("重试打开新终端").clicked() {
                            retry_open_here = Some(meta.generation);
                        }
                    }
                },
            );
            if let Some(generation) = new_here.or(retry_open_here) {
                self.dispatch_real_new_terminal_button(host_id, generation, ui.ctx());
            }
            if start_reconnect {
                self.real_ssh_begin_reconnect(host_id);
            }
            return;
        };

        let term_id = term.id.clone();
        let read_only = meta.read_only.contains(&term_id);
        let connected = matches!(meta.status, SshStatus::Connected);
        let body_rect = if read_only {
            let banner_h = 24.0;
            let banner = Rect::from_min_max(
                body_rect.min,
                pos2(body_rect.right(), body_rect.top() + banner_h),
            );
            ui.painter().rect_filled(banner, 0.0, p.warn_soft);
            ui.painter().text(
                pos2(banner.left() + 10.0, banner.center().y),
                Align2::LEFT_CENTER,
                "此终端已断开，为只读历史；旧输入不会重发。请点击右上角“重连 / 重新登录”。",
                font_ui(11.4),
                p.warn,
            );
            let mut reconnect = false;
            // Clicking the banner itself is not required; header has the button.
            let _ = &mut reconnect;
            Rect::from_min_max(pos2(body_rect.left(), banner.bottom()), body_rect.max)
        } else {
            body_rect
        };
        let inner = body_rect.shrink2(Vec2::new(14.0, 12.0));
        let cols = ((inner.width() / char_w).floor() as i64).max(20) as usize;
        let rows = ((inner.height() / line_h).floor() as i64).max(3) as usize;
        // Persist the measured grid for status bar/menu state.
        if let Some(ws) = self.runtime.workspace_mut(host_id) {
            if let Some(t) = ws.terminal_mut(&term_id) {
                t.cols = cols;
                t.rows = rows;
            }
        }
        // Pointer press outside the terminal body removes keyboard focus.
        let any_pressed = ui.input(|i| i.pointer.any_pressed());
        let pointer_pos = ui.input(|i| i.pointer.interact_pos());
        if any_pressed && !pointer_pos.is_some_and(|pos| body_rect.contains(pos)) {
            self.real_ssh.focus = None;
        }
        let body_id = Id::new(("tp_real_term_body", host_id, term_id.as_str()));
        let body_resp = ui.interact(body_rect, body_id, Sense::click());
        if body_resp.clicked() && connected && !read_only {
            self.real_ssh.focus = Some((host_id.to_string(), term_id.clone()));
        }
        let focused = self.real_ssh.focus.as_ref() == Some(&(host_id.to_string(), term_id.clone()))
            && connected
            && !read_only
            && !self.real_ssh.has_modal();
        if focused {
            self.terminal_input_focused = true;
        }
        let (new_cols, new_rows) = (cols as u32, rows as u32);
        let mut resize_to_send: Option<(u32, u32)> = None;
        let now = Instant::now();
        let scroll_y = if body_resp.hovered() {
            ui.input(|i| i.raw_scroll_delta.y)
        } else {
            0.0
        };
        let mut scroll_offset = meta.scrollback.get(&term_id).copied().unwrap_or(0);
        let mut scroll_changed = false;
        {
            let parser = self
                .real_ssh
                .screens
                .entry(term_id.clone())
                .or_insert_with(|| new_parser(new_rows, new_cols));
            if scroll_y != 0.0 {
                let max_scroll = parser.screen().scrollback_len();
                let step = ((scroll_y.abs() / line_h).ceil() as usize).max(1);
                if scroll_y > 0.0 {
                    scroll_offset = (scroll_offset + step).min(max_scroll);
                } else {
                    scroll_offset = scroll_offset.saturating_sub(step);
                }
                parser.screen_mut().set_scrollback(scroll_offset);
                scroll_changed = true;
            }
            let size_changed = meta.last_sizes.get(&term_id).copied() != Some((new_cols, new_rows));
            if size_changed {
                parser.screen_mut().set_size(
                    NonZeroU16::new(new_rows as u16).unwrap_or(NonZeroU16::MIN),
                    NonZeroU16::new(new_cols as u16).unwrap_or(NonZeroU16::MIN),
                );
                // Coalesce resize storms: the parser tracks every measured frame,
                // but window-change is sent at most every 50 ms so rapid dragging
                // ends with a final consistent size instead of a flood.
                let can_send = meta
                    .last_resize_sent
                    .get(&term_id)
                    .is_none_or(|at| now.duration_since(*at) >= Duration::from_millis(50));
                if can_send {
                    resize_to_send = Some((new_cols, new_rows));
                }
            }
            let painter = ui.painter().with_clip_rect(body_rect);
            let screen = parser.screen();
            let (cursor_row, cursor_col) = screen.cursor_position();
            for row in 0..new_rows as u16 {
                for col in 0..new_cols as u16 {
                    let Some(cell) = screen.cell(row, col) else {
                        continue;
                    };
                    if cell.is_wide_continuation() {
                        continue;
                    }
                    let contents = cell.contents();
                    let mut fg = vt_color(p, cell.fgcolor(), p.terminal_text, cell.bold());
                    let mut bg = vt_color(p, cell.bgcolor(), p.terminal_bg, false);
                    if cell.inverse() {
                        std::mem::swap(&mut fg, &mut bg);
                    }
                    if cell.dim() {
                        fg = fg.gamma_multiply(0.65);
                    }
                    let cell_rect = Rect::from_min_size(
                        pos2(
                            inner.left() + f32::from(col) * char_w,
                            inner.top() + f32::from(row) * line_h,
                        ),
                        Vec2::new(char_w, line_h),
                    );
                    // OSC 52 (clipboard escape sequences) is intentionally not
                    // implemented: vt100 is a pure in-memory screen model and this
                    // renderer never writes to the OS clipboard from terminal bytes.
                    if bg != p.terminal_bg {
                        painter.rect_filled(cell_rect, 0.0, bg);
                    }
                    if !contents.is_empty() {
                        painter.text(
                            cell_rect.min,
                            Align2::LEFT_TOP,
                            contents,
                            term_font.clone(),
                            fg,
                        );
                    }
                    if cell.underline() {
                        painter.hline(
                            cell_rect.x_range(),
                            cell_rect.bottom() - 1.0,
                            Stroke::new(1.0, fg),
                        );
                    }
                }
            }
            if focused {
                let cursor_rect = Rect::from_min_size(
                    pos2(
                        inner.left() + f32::from(cursor_col) * char_w,
                        inner.top() + f32::from(cursor_row) * line_h,
                    ),
                    Vec2::new(char_w, line_h),
                );
                painter.rect_stroke(
                    cursor_rect,
                    0.0,
                    Stroke::new(1.0, p.terminal_prompt),
                    egui::StrokeKind::Inside,
                );
            }
        }
        if scroll_changed {
            if let Some(ws) = self.real_ssh.workspaces.get_mut(host_id) {
                ws.scrollback.insert(term_id.clone(), scroll_offset);
            }
        }
        if let Some((c, r)) = resize_to_send {
            if let Some(ws) = self.real_ssh.workspaces.get_mut(host_id) {
                ws.last_sizes.insert(term_id.clone(), (c, r));
                ws.last_resize_sent.insert(term_id.clone(), now);
            }
            if connected && !read_only {
                if let Some(ws) = self.real_ssh.workspaces.get(host_id) {
                    if let Some(worker) = self.real_ssh.worker.as_ref() {
                        let _ = worker.send(SshCommand::Resize {
                            host_id: host_id.to_string(),
                            generation: ws.generation,
                            terminal_id: term_id.clone(),
                            cols: c,
                            rows: r,
                        });
                    }
                }
            }
        }
        if focused {
            let events = ui.input(|i| i.events.clone());
            let bytes = encode_terminal_events(&events);
            if !bytes.is_empty() {
                let sent = self.real_ssh_send_bytes(host_id, &term_id, bytes);
                if sent {
                    if let Some(parser) = self.real_ssh.screens.get_mut(&term_id) {
                        parser.screen_mut().set_scrollback(0);
                    }
                    if let Some(ws) = self.real_ssh.workspaces.get_mut(host_id) {
                        ws.scrollback.insert(term_id.clone(), 0);
                    }
                }
            }
        }
    }
}

// ------------------------------------------------- real SSH modal H5 helpers

/// H5 modal body padding: 17px top, 21px sides, 20px bottom.
fn ssh_dialog_body<R>(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .inner_margin(Margin {
            left: 21,
            right: 21,
            top: 17,
            bottom: 20,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add_contents(ui)
        })
        .inner
}

/// H5 modal footer with the same geometry as widgets::dialog_footer_with_status,
/// but allowing a custom cancel label (e.g. host-key "拒绝并取消连接") and an
/// optional primary action (auth loading is cancel-only). Returns
/// (cancelled, confirmed).
fn ssh_dialog_footer_custom(
    ui: &mut Ui,
    p: &Palette,
    cancel_label: &str,
    confirm: Option<(&str, bool)>,
    status: Option<(&str, Color32)>,
) -> (bool, bool) {
    let width = ui.available_width();
    let (row_rect, _) =
        ui.allocate_exact_size(Vec2::new(width, DIALOG_FOOTER_HEIGHT), Sense::hover());
    ui.painter().hline(
        ui.max_rect().x_range(),
        row_rect.top() + 0.5,
        Stroke::new(1.0, p.line),
    );
    let inner = Rect::from_min_max(
        pos2(
            row_rect.left() + DIALOG_FOOTER_PAD_X,
            row_rect.top() + DIALOG_FOOTER_PAD_Y,
        ),
        pos2(
            row_rect.right() - DIALOG_FOOTER_PAD_X,
            row_rect.bottom() - DIALOG_FOOTER_PAD_Y,
        ),
    );
    if let Some((text, color)) = status {
        let max_w = (inner.width() - 140.0).max(1.0);
        let shown = truncate_to_width(ui, text, font_ui(12.0), max_w);
        ui.painter().text(
            pos2(inner.left(), inner.center().y),
            Align2::LEFT_CENTER,
            shown,
            font_ui(12.0),
            color,
        );
    }
    let mut cancel = false;
    let mut confirmed = false;
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::right_to_left(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = DIALOG_FOOTER_GAP;
            if let Some((label, danger)) = confirm {
                let r = if danger {
                    danger_button(ui, p, label)
                } else {
                    primary_button(ui, p, label)
                };
                if r.clicked() {
                    confirmed = true;
                }
            }
            if secondary_button(ui, p, cancel_label).clicked() {
                cancel = true;
            }
        },
    );
    (cancel, confirmed)
}
