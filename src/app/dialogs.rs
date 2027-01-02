//! Modal dialogs: host and database forms, groups, move, confirm, rename, preview.

use super::widgets::*;
use super::{DeleteConfirmOutcome, NoticeKind, TermPierApp};
use crate::config::{is_valid_host_address, ConfigTarget, GroupDeleteScope, HostDeleteScope};
use crate::demo;
use crate::m1::errors::{
    sanitize_text, ConfirmBinding, ConfirmToken, ConfirmationError, ErrorCategory, OperationState,
    SubmissionDecision,
};
use crate::m1::ids::{ConnectionGeneration, OperationId};
use crate::model::*;
use crate::theme::*;
use egui::{
    Align, Align2, CornerRadius, Frame, Id, Layout, Margin, Order, Pos2, Rect, RichText,
    ScrollArea, Sense, Stroke, TextWrapMode, Ui, UiBuilder, Vec2,
};

#[derive(Clone, Debug)]
pub(super) enum Dialog {
    SshHost(SshDialog),
    DbConfig(DbDialog),
    GroupName(GroupDialog),
    Move(MoveDialog),
    Confirm(ConfirmDialog),
    RenameTerminal(RenameDialog),
    FilePreview(PreviewDialog),
}

#[derive(Clone, Debug)]
pub(super) struct SshDialog {
    editing: Option<String>,
    /// Snapshot of the edited host when the dialog was opened (None for a new host).
    original: Option<ConfigTarget>,
    name: String,
    address: String,
    /// An invalid legacy address was masked in the form and must be re-entered.
    legacy_host_hidden: bool,
    port: String,
    username: String,
    env: EnvTag,
    group_id: Option<String>,
    auth_method: AuthMethod,
    identity_file: String,
    credential_ref: String,
    favorite: bool,
    notes: String,
    proxy_jump: String,
    initial_directory: String,
    /// Empty means inherit the global keepalive; otherwise 0..=3600 seconds.
    keepalive_secs: String,
    /// Empty pair means the default terminal size; both must be set together.
    terminal_cols: String,
    terminal_rows: String,
    /// Stable tag references are carried through an edit unchanged; the
    /// separate tag editor modal is the tag-assignment UI.
    tags: Vec<TagId>,
    error: Option<String>,
}

#[derive(Clone, Debug)]
pub(super) struct DbDialog {
    editing: Option<String>,
    /// Snapshot of the edited connection when the dialog was opened (None for new).
    original: Option<ConfigTarget>,
    name: String,
    engine: DbEngine,
    host: String,
    /// An invalid legacy host was masked in the form and must be re-entered.
    legacy_host_hidden: bool,
    port: String,
    username: String,
    database: String,
    group_id: Option<String>,
    error: Option<String>,
}

#[derive(Clone, Debug)]
pub(super) struct GroupDialog {
    kind: GroupKind,
    editing: Option<String>,
    /// Snapshot of the renamed group when the dialog was opened (None for new).
    original: Option<ConfigTarget>,
    parent_id: Option<String>,
    name: String,
    error: Option<String>,
}

#[derive(Clone, Debug)]
pub(super) enum MoveItem {
    Group { kind: GroupKind, id: String },
    SshHost { id: String },
    DbConfig { id: String },
}

#[derive(Clone, Debug)]
pub(super) struct MoveDialog {
    target: MoveItem,
    /// Snapshot of the moved object when the dialog was opened.
    original: ConfigTarget,
    destination: Option<String>,
    error: Option<String>,
}

#[derive(Clone, Debug)]
pub(super) enum ConfirmAction {
    DeleteGroup {
        kind: GroupKind,
        id: String,
        /// Everything the user was shown when this confirmation was created.
        scope: GroupDeleteScope,
    },
    DeleteSshHost {
        id: String,
        /// The host snapshot and open-workspace usage list shown to the user.
        scope: HostDeleteScope,
    },
}

#[derive(Clone, Debug)]
pub(super) struct ConfirmDialog {
    title: String,
    lines: Vec<String>,
    confirm_label: String,
    action: ConfirmAction,
    error: Option<String>,
    /// One-shot dangerous-confirmation token bound to target/generation/version.
    confirmation: ConfirmToken,
    /// OperationId of the latest real delete attempt made from this dialog.
    operation_id: Option<OperationId>,
}

#[derive(Clone, Debug)]
pub(super) struct RenameDialog {
    host_id: String,
    terminal_id: String,
    name: String,
    error: Option<String>,
}

#[derive(Clone, Debug)]
pub(super) struct PreviewDialog {
    host_id: String,
    path: String,
    content: Option<String>,
}

impl TermPierApp {
    /// Cancel the pending confirmation token and only its own OperationId when a
    /// dialog is dismissed. Other operations in the gate are untouched.
    pub(super) fn revoke_pending_confirmation(&mut self) {
        let (token, operation_id) = match self.dialog.as_ref() {
            Some(Dialog::Confirm(dialog)) => {
                (dialog.confirmation.clone(), dialog.operation_id.clone())
            }
            _ => return,
        };
        self.confirm_gate.cancel(&token);
        if let Some(operation_id) = operation_id {
            let _ = self.submission_gate.cancel(&operation_id);
        }
    }

    /// Binding of the currently open dangerous confirmation, if any.
    pub fn pending_confirmation_binding(&self) -> Option<ConfirmBinding> {
        match self.dialog.as_ref()? {
            Dialog::Confirm(dialog) => Some(dialog.confirmation.binding().clone()),
            _ => None,
        }
    }

    /// Number of currently open confirmation tokens (for dismissal tests).
    pub fn active_confirmation_count(&self) -> usize {
        self.confirm_gate.active_count()
    }

    /// OperationId of the latest delete attempt in the open confirmation dialog.
    pub fn pending_confirmation_operation_id(&self) -> Option<OperationId> {
        match self.dialog.as_ref()? {
            Dialog::Confirm(dialog) => dialog.operation_id.clone(),
            _ => None,
        }
    }

    /// Submission state for a binding (None when it was never started).
    pub fn submission_state_for(&self, binding: &ConfirmBinding) -> Option<OperationState> {
        self.submission_gate.state_for(binding)
    }

    /// Focus return target of the currently open confirmation, if any.
    pub fn dialog_focus_return(&self) -> Option<Id> {
        self.dialog_focus_return
    }

    /// Stable egui id of the per-group manage button that opens the group menu.
    pub(super) fn delete_group_opener_id(kind: GroupKind, id: &str) -> Id {
        match kind {
            GroupKind::Ssh => Id::new(("tp_ssh_group_more", "sidebar", id)),
            GroupKind::Database => Id::new(("tp_db_group_more", "sidebar", id)),
        }
    }

    /// Stable binding for deleting one group: target is group kind + id, and
    /// the version is the committed configuration snapshot revision. Local
    /// configuration has no connection generation; FIRST is the fixed local
    /// generation placeholder until a dedicated local-storage generation exists.
    fn delete_group_confirmation_binding(&self, kind: GroupKind, id: &str) -> ConfirmBinding {
        let version = u64::try_from(self.config.revision()).unwrap_or(0);
        ConfirmBinding::new(
            "config.delete_group",
            format!("group:{}:{}", kind.as_db_str(), id),
            ConnectionGeneration::FIRST,
            version,
        )
    }

    /// Stable egui id of the per-host manage button that opens the host menu.
    pub(super) fn delete_host_opener_id(host_id: &str) -> Id {
        Id::new(("tp_ssh_host_more", "sidebar", host_id))
    }

    /// Binds a host-delete confirmation to the exact host id, committed config
    /// revision and local generation placeholder. Local configuration has no
    /// connection generation (the in-use check handles live workspaces), so
    /// FIRST is the fixed local generation, exactly like group deletion.
    fn delete_host_confirmation_binding(&self, id: &str) -> ConfirmBinding {
        let version = u64::try_from(self.config.revision()).unwrap_or(0);
        ConfirmBinding::new(
            "config.delete_ssh_host",
            format!("host:{id}"),
            ConnectionGeneration::FIRST,
            version,
        )
    }

    // ------------------------------------------------------------- open helpers

    pub(super) fn open_ssh_host_dialog(
        &mut self,
        editing: Option<String>,
        group_id: Option<String>,
    ) {
        let dialog = match editing.as_deref().and_then(|id| self.config.host(id)) {
            Some(host) => {
                let hidden = !is_valid_host_address(&host.address);
                SshDialog {
                    editing: Some(host.id.clone()),
                    original: Some(ConfigTarget::SshHost(host.clone())),
                    name: host.name.clone(),
                    address: if hidden {
                        String::new()
                    } else {
                        host.address.clone()
                    },
                    legacy_host_hidden: hidden,
                    port: host.port.to_string(),
                    username: host.username.clone(),
                    env: host.env,
                    group_id: host.group_id.clone(),
                    auth_method: host.auth_method,
                    identity_file: host.identity_file.clone().unwrap_or_default(),
                    credential_ref: host.credential_ref.clone().unwrap_or_default(),
                    favorite: host.favorite,
                    notes: host.notes.clone(),
                    proxy_jump: host.proxy_jump.clone().unwrap_or_default(),
                    initial_directory: host.initial_directory.clone().unwrap_or_default(),
                    keepalive_secs: host
                        .connection_overrides
                        .keepalive_secs
                        .map(|v| v.to_string())
                        .unwrap_or_default(),
                    terminal_cols: host
                        .connection_overrides
                        .terminal_size
                        .map(|s| s.cols.to_string())
                        .unwrap_or_default(),
                    terminal_rows: host
                        .connection_overrides
                        .terminal_size
                        .map(|s| s.rows.to_string())
                        .unwrap_or_default(),
                    tags: host.tags.clone(),
                    error: None,
                }
            }
            None => SshDialog {
                editing: None,
                original: None,
                name: String::new(),
                address: String::new(),
                legacy_host_hidden: false,
                port: "22".to_string(),
                username: String::new(),
                env: EnvTag::Unmarked,
                group_id,
                auth_method: AuthMethod::default(),
                identity_file: String::new(),
                credential_ref: String::new(),
                favorite: false,
                notes: String::new(),
                proxy_jump: String::new(),
                initial_directory: String::new(),
                keepalive_secs: String::new(),
                terminal_cols: String::new(),
                terminal_rows: String::new(),
                tags: Vec::new(),
                error: None,
            },
        };
        self.start_dialog(Dialog::SshHost(dialog));
    }

    pub(super) fn open_db_dialog(&mut self, editing: Option<String>, group_id: Option<String>) {
        // M1-01：数据库入口已退出 1.0 产品界面；即使旧菜单动作在内存中残留，
        // 也不能打开数据库表单、编辑或新增数据库配置。
        if !super::DATABASE_ENTRY_ENABLED {
            return;
        }
        let dialog = match editing.as_deref().and_then(|id| self.config.db_config(id)) {
            Some(cfg) => {
                let hidden = !cfg.engine.is_file_based() && !is_valid_host_address(&cfg.host);
                DbDialog {
                    editing: Some(cfg.id.clone()),
                    original: Some(ConfigTarget::DbConfig(cfg.clone())),
                    name: cfg.name.clone(),
                    engine: cfg.engine,
                    host: if hidden {
                        String::new()
                    } else {
                        cfg.host.clone()
                    },
                    legacy_host_hidden: hidden,
                    port: cfg.port.map(|p| p.to_string()).unwrap_or_default(),
                    username: cfg.username.clone(),
                    database: cfg.database.clone(),
                    group_id: cfg.group_id.clone(),
                    error: None,
                }
            }
            None => DbDialog {
                editing: None,
                original: None,
                name: String::new(),
                engine: DbEngine::PostgreSql,
                host: String::new(),
                legacy_host_hidden: false,
                port: "5432".to_string(),
                username: String::new(),
                database: String::new(),
                group_id,
                error: None,
            },
        };
        self.start_dialog(Dialog::DbConfig(dialog));
    }

    pub(super) fn open_group_dialog(
        &mut self,
        kind: GroupKind,
        editing: Option<String>,
        parent_id: Option<String>,
    ) {
        // M1-01：数据库入口退出 1.0 产品界面后，数据库类型的对话框一律不再打开。
        if kind == GroupKind::Database && !super::DATABASE_ENTRY_ENABLED {
            return;
        }
        let dialog = match editing.as_deref().and_then(|id| self.config.group(id)) {
            Some(group) => GroupDialog {
                kind: group.kind,
                editing: Some(group.id.clone()),
                original: Some(ConfigTarget::Group(group.clone())),
                parent_id: group.parent_id.clone(),
                name: group.name.clone(),
                error: None,
            },
            None => GroupDialog {
                kind,
                editing: None,
                original: None,
                parent_id,
                name: String::new(),
                error: None,
            },
        };
        self.start_dialog(Dialog::GroupName(dialog));
    }

    pub(super) fn open_move_group_dialog(&mut self, kind: GroupKind, id: String) {
        // M1-01：数据库入口退出 1.0 产品界面后，数据库类型的对话框一律不再打开。
        if kind == GroupKind::Database && !super::DATABASE_ENTRY_ENABLED {
            return;
        }
        let Some(group) = self.config.group(&id).cloned() else {
            return;
        };
        self.start_dialog(Dialog::Move(MoveDialog {
            target: MoveItem::Group {
                kind,
                id: group.id.clone(),
            },
            original: ConfigTarget::Group(group.clone()),
            destination: group.parent_id.clone(),
            error: None,
        }));
    }

    pub(super) fn open_move_ssh_host_dialog(&mut self, id: String) {
        let Some(host) = self.config.host(&id).cloned() else {
            return;
        };
        self.start_dialog(Dialog::Move(MoveDialog {
            target: MoveItem::SshHost {
                id: host.id.clone(),
            },
            original: ConfigTarget::SshHost(host.clone()),
            destination: host.group_id.clone(),
            error: None,
        }));
    }

    pub(super) fn open_move_db_config_dialog(&mut self, id: String) {
        // M1-01：数据库连接不再提供移动/管理入口。
        if !super::DATABASE_ENTRY_ENABLED {
            return;
        }
        let Some(cfg) = self.config.db_config(&id).cloned() else {
            return;
        };
        self.start_dialog(Dialog::Move(MoveDialog {
            target: MoveItem::DbConfig { id: cfg.id.clone() },
            original: ConfigTarget::DbConfig(cfg.clone()),
            destination: cfg.group_id.clone(),
            error: None,
        }));
    }

    pub(super) fn open_delete_group_confirm(&mut self, kind: GroupKind, id: String) {
        // M1-01：数据库入口退出 1.0 产品界面后，数据库类型的对话框一律不再打开。
        if kind == GroupKind::Database && !super::DATABASE_ENTRY_ENABLED {
            return;
        }
        if let Some(dialog) = self.delete_group_confirm_dialog(kind, &id, None) {
            // The per-group manage button is the persistent opener for this
            // confirmation; focus restore returns to it on cancel/close.
            self.dialog_focus_return = Some(Self::delete_group_opener_id(kind, &id));
            self.start_dialog(Dialog::Confirm(dialog));
        }
    }

    /// Builds a delete confirmation entirely from one consistent snapshot. The
    /// dialog action carries the complete `GroupDeleteScope` (group row, path,
    /// destination label, direct subgroup IDs and direct member IDs), so a
    /// later confirm can be checked against the persisted state instead of
    /// relying on display counts.
    fn delete_group_confirm_dialog(
        &mut self,
        kind: GroupKind,
        id: &str,
        error: Option<String>,
    ) -> Option<ConfirmDialog> {
        let scope = self.config.delete_group_scope(kind, id)?;
        let mut lines = vec![
            format!("目标：{} 分组「{}」", scope.kind.label(), scope.path),
            format!("成员与子组将移至：{}", scope.destination_label),
        ];
        let subgroups = scope.subgroup_ids.len();
        let members = scope.member_ids.len();
        match scope.kind {
            GroupKind::Ssh => {
                lines.push(format!(
                    "直接影响：{subgroups} 个子组、{members} 个 SSH 主机配置"
                ));
            }
            GroupKind::Database => {
                lines.push(format!(
                    "直接影响：{subgroups} 个子组、{members} 个数据库连接配置"
                ));
            }
        }
        if !scope.conflicts.is_empty() {
            lines.push(format!(
                "无法直接删除：子组「{}」上移后会与目标层级的已有分组重名。请先重命名或移动这些子组；本次不会修改任何数据。",
                scope.conflicts.join("」、「")
            ));
        }
        lines.push("不会删除任何连接配置、后台工作区或终端页签；折叠只影响列表，移组不改变环境标记和连接身份。".to_string());
        let binding = self.delete_group_confirmation_binding(kind, &scope.group.id);
        let confirmation = self.confirm_gate.open(
            binding.action,
            binding.target,
            binding.generation,
            binding.version,
        );
        Some(ConfirmDialog {
            title: "删除分组".to_string(),
            lines,
            confirm_label: "删除分组".to_string(),
            action: ConfirmAction::DeleteGroup {
                kind,
                id: scope.group.id.clone(),
                scope,
            },
            error,
            confirmation,
            operation_id: None,
        })
    }

    /// Rebuilds a stale confirmation from the freshly loaded configuration,
    /// preserving the dialog but never keeping the old action executable.
    fn refresh_stale_delete_confirm(&mut self, kind: GroupKind, id: &str) -> Option<ConfirmDialog> {
        let refreshed = self.delete_group_confirm_dialog(
            kind,
            id,
            Some("另一个实例已修改此分组、去向或受影响的成员/子组；已刷新为最新内容，本次没有删除。请核对后重新确认。".to_string()),
        )?;
        self.set_notice(
            NoticeKind::Warn,
            "删除确认已过期：配置已被另一个实例修改。已刷新为最新内容，请重新确认。",
        );
        Some(refreshed)
    }

    pub(super) fn open_delete_ssh_host_confirm(&mut self, id: String) {
        if let Some(dialog) = self.delete_ssh_host_confirm_dialog(&id, None) {
            self.dialog_focus_return = Some(Self::delete_host_opener_id(&id));
            self.start_dialog(Dialog::Confirm(dialog));
        }
    }

    /// Builds a host-delete confirmation from one consistent snapshot: the
    /// exact host row, committed config revision and the current list of open
    /// workspaces using this host (demo runtime plus real SSH workspaces).
    fn delete_ssh_host_confirm_dialog(
        &mut self,
        id: &str,
        error: Option<String>,
    ) -> Option<ConfirmDialog> {
        let open_workspace_ids = self.open_workspace_ids();
        let scope = self.config.ssh_host_delete_scope(id, &open_workspace_ids)?;
        let host = &scope.host;
        let mut lines = vec![
            format!("目标：SSH 主机「{}」", host.name),
            format!(
                "连接：{}@{}:{}",
                host.username,
                crate::config::display_host_address(&host.address),
                host.port
            ),
        ];
        if scope.using_workspaces.is_empty() {
            lines.push("当前没有打开的工作区在使用此配置，可以删除。".to_string());
        } else {
            lines.push(format!(
                "仍在使用此配置的工作区：{}",
                scope.using_workspaces.join("、")
            ));
            lines.push("确认后会拒绝删除；请先关闭或断开这些工作区。".to_string());
        }
        lines.push(
            "删除只移除这一条主机配置；不会删除分组、标签定义、布局或 known_hosts 主机信任记录。"
                .to_string(),
        );
        let binding = self.delete_host_confirmation_binding(&scope.host.id);
        let confirmation = self.confirm_gate.open(
            binding.action,
            binding.target,
            binding.generation,
            binding.version,
        );
        Some(ConfirmDialog {
            title: "删除主机配置".to_string(),
            lines,
            confirm_label: "删除主机配置".to_string(),
            action: ConfirmAction::DeleteSshHost {
                id: scope.host.id.clone(),
                scope,
            },
            error,
            confirmation,
            operation_id: None,
        })
    }

    /// Rebuilds a stale host-delete confirmation from fresh state, invalidating
    /// the old action/token. Returns None when the host has disappeared.
    fn refresh_stale_delete_host_confirm(
        &mut self,
        id: &str,
        error: String,
    ) -> Option<ConfirmDialog> {
        let refreshed = self.delete_ssh_host_confirm_dialog(id, Some(error))?;
        self.set_notice(
            NoticeKind::Warn,
            "删除确认已过期：主机配置、版本或使用中的工作区已变化。已刷新为最新内容，请重新确认。",
        );
        Some(refreshed)
    }

    pub(super) fn open_rename_terminal_dialog(&mut self, host_id: String, terminal_id: String) {
        let Some(title) = self
            .runtime
            .workspace(&host_id)
            .and_then(|ws| ws.terminal(&terminal_id))
            .map(|t| t.title.clone())
        else {
            return;
        };
        self.start_dialog(Dialog::RenameTerminal(RenameDialog {
            host_id,
            terminal_id,
            name: title,
            error: None,
        }));
    }

    pub(super) fn open_preview_dialog(&mut self, host_id: String, path: String) {
        let content = demo::file_content(&host_id, &path).map(str::to_string);
        self.start_dialog(Dialog::FilePreview(PreviewDialog {
            host_id,
            path,
            content,
        }));
    }

    // ------------------------------------------------------------------ modal

    pub(super) fn show_modal(&mut self, ctx: &egui::Context, p: &Palette) {
        let scrim = ctx.layer_painter(egui::LayerId::new(Order::Middle, Id::new("tp_modal_scrim")));
        scrim.rect_filled(ctx.screen_rect(), 0.0, p.scrim);
        if self.dialog.is_some() {
            self.show_dialog_modal(ctx, p);
        } else if self.settings_open {
            egui::Area::new(Id::new("tp_settings_modal"))
                .order(Order::Foreground)
                .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
                .movable(false)
                .show(ctx, |ui| {
                    let frame = dialog_frame(p);
                    let width = (ctx.screen_rect().width() * 0.92).clamp(560.0, 920.0);
                    let response = frame.show(ui, |ui| {
                        ui.set_width(width - frame.total_margin().sum().x);
                        self.settings_ui(ui, p);
                    });
                    record_rect(ui, "gate.settings.window", response.response.rect);
                });
        }
    }

    fn show_dialog_modal(&mut self, ctx: &egui::Context, p: &Palette) {
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let width = match &dialog {
            Dialog::SshHost(_) => 520.0,
            Dialog::DbConfig(_) => 560.0,
            Dialog::GroupName(_) => 440.0,
            Dialog::Move(_) => 460.0,
            Dialog::Confirm(_) => 500.0,
            Dialog::RenameTerminal(_) => 400.0,
            Dialog::FilePreview(_) => 720.0,
        };
        let screen_h = ctx.screen_rect().height();
        let mut close = false;
        let mut needs_focus = self.focus_dialog_first;
        self.focus_dialog_first = false;
        egui::Area::new(Id::new("tp_dialog_modal"))
            .order(Order::Foreground)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .movable(false)
            .show(ctx, |ui| {
                dialog_frame(p).show(ui, |ui| {
                    ui.set_width(width);
                    self.render_dialog(ui, p, &mut dialog, screen_h, &mut needs_focus, &mut close);
                });
            });
        if close {
            self.close_dialog();
        } else {
            self.dialog = Some(dialog);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_dialog(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        dialog: &mut Dialog,
        screen_h: f32,
        needs_focus: &mut bool,
        close: &mut bool,
    ) {
        match dialog {
            Dialog::SshHost(d) => self.render_ssh_dialog(ui, p, d, screen_h, needs_focus, close),
            Dialog::DbConfig(d) => self.render_db_dialog(ui, p, d, screen_h, needs_focus, close),
            Dialog::GroupName(d) => {
                self.render_group_dialog(ui, p, d, screen_h, needs_focus, close)
            }
            Dialog::Move(d) => self.render_move_dialog(ui, p, d, close),
            Dialog::Confirm(d) => self.render_confirm_dialog(ui, p, d, close),
            Dialog::RenameTerminal(d) => self.render_rename_dialog(ui, p, d, needs_focus, close),
            Dialog::FilePreview(d) => self.render_preview_dialog(ui, p, d, screen_h, close),
        }
    }

    fn render_ssh_dialog(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        d: &mut SshDialog,
        screen_h: f32,
        needs_focus: &mut bool,
        close: &mut bool,
    ) {
        let is_edit = d.editing.is_some();
        let close_x = dialog_title_bar(
            ui,
            p,
            if is_edit {
                "编辑 SSH 主机"
            } else {
                "添加 SSH 主机"
            },
        );
        let scroll_h = (screen_h - 300.0).clamp(180.0, 470.0);
        dialog_body(ui, |ui| {
            dialog_note(ui, p, "仅保存非敏感连接信息，不会连接或测试。");
            ScrollArea::vertical()
                .id_salt("tp_ssh_dialog_scroll")
                .auto_shrink([false, false])
                .max_height(scroll_h)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                form_label(ui, p, "名称");
                form_input(ui, p, &mut d.name, "例如：api-01", needs_focus);
                form_label(ui, p, "主机地址");
                form_input(ui, p, &mut d.address, "例如：192.0.2.10 或 api.internal", needs_focus);
                if d.legacy_host_hidden {
                    note_box(ui, p, "已保存的主机地址格式异常，原内容已遮蔽并清空。请重新填写纯主机名或 IP 后再保存；取消不会修改原配置。");
                }
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(300.0);
                        form_label(ui, p, "端口");
                        form_input(ui, p, &mut d.port, "22", needs_focus);
                    });
                    ui.add_space(10.0);
                    ui.vertical(|ui| {
                        form_label(ui, p, "登录用户");
                        form_input(ui, p, &mut d.username, "例如：dev", needs_focus);
                    });
                });
                form_label(ui, p, "环境标记（保存在连接本身，移组不改变）");
                env_selector(ui, p, &mut d.env);
                ui.add_space(4.0);
                form_label(ui, p, "所属分组");
                let options: Vec<(String, String)> = self
                    .config
                    .groups_of(GroupKind::Ssh)
                    .iter()
                    .map(|g| (g.id.clone(), self.config.group_path(&g.id)))
                    .collect();
                group_combo(ui, p, "tp_ssh_dialog_group", &options, &mut d.group_id);
                ui.add_space(6.0);
                form_label(ui, p, "认证方式（仅偏好，不含凭据）");
                auth_selector(ui, p, &mut d.auth_method);
                form_label(ui, p, "私钥文件路径（只存路径，不存私钥正文）");
                form_input(
                    ui,
                    p,
                    &mut d.identity_file,
                    "可选，例如：C:/Users/me/.ssh/id_ed25519",
                    needs_focus,
                );
                form_label(ui, p, "凭据引用（只存系统凭据库引用，不存凭据内容）");
                form_input(
                    ui,
                    p,
                    &mut d.credential_ref,
                    "可选，例如：keyring:termpier:normal:host-id:password",
                    needs_focus,
                );
                ui.add_space(4.0);
                ui.checkbox(&mut d.favorite, "收藏此主机");
                form_label(ui, p, "备注");
                ui.add(
                    egui::TextEdit::multiline(&mut d.notes)
                        .font(font_ui(13.0))
                        .text_color(p.text)
                        .background_color(p.input_bg)
                        .desired_rows(2)
                        .desired_width(f32::INFINITY)
                        .margin(Margin::symmetric(8, 7))
                        .hint_text(
                            RichText::new("本地备注（不要填写密码、私钥等秘密）")
                                .font(font_ui(12.2))
                                .color(p.text_faint),
                        ),
                );
                form_label(ui, p, "跳板机");
                let label = |h:&SshHostConfig| format!("{} · {}@{}:{}",h.name,h.username,h.address,h.port);
                let selected = if d.proxy_jump.is_empty() {
                    "不使用跳板机".to_string()
                } else if let Some(id)=d.proxy_jump.strip_prefix("id:") {
                    self.config.host(id).map(label).unwrap_or_else(|| "跳板机不可用，请重新选择".to_string())
                } else {
                    "已有跳板配置".to_string()
                };
                dropdown(ui,p,"tp_ssh_dialog_jump",RichText::new(selected).font(font_ui(12.6)), 440.0,|ui|{
                    ui.selectable_value(&mut d.proxy_jump,String::new(),"不使用跳板机");
                    for host in &self.config.ssh_hosts {
                        if d.editing.as_ref()==Some(&host.id) {continue;}
                        let route=crate::ssh::ProxyRoute::resolve(&self.config,&host.id);
                        let enabled=route.as_ref().is_ok_and(|r|!r.jumps().iter().any(|j|Some(&j.id)==d.editing.as_ref()));
                        ui.add_enabled_ui(enabled,|ui|{
                            ui.selectable_value(&mut d.proxy_jump,format!("id:{}",host.id),label(host));
                        });
                    }
                });
                if !d.proxy_jump.is_empty(){
                    match crate::ssh::ProxyRoute::preview(&self.config, &d.proxy_jump) {
                        Ok(path)=>ui.label(RichText::new(format!("{path} → 目标服务器")).font(font_ui(12.0)).color(p.text_muted)),
                        Err(reason)=>ui.label(RichText::new(reason).font(font_ui(12.0)).color(p.danger)),
                    };
                }
                form_label(ui, p, "初始目录（仅保存配置，连接时使用）");
                form_input(
                    ui,
                    p,
                    &mut d.initial_directory,
                    "可选，例如：/srv/app",
                    needs_focus,
                );
                form_label(ui, p, "连接级覆盖（留空 = 继承全局或默认值）");
                form_label(ui, p, "保活秒数覆盖（留空继承全局，0=关闭）");
                form_input(
                    ui,
                    p,
                    &mut d.keepalive_secs,
                    "可选，0–3600，例如：45",
                    needs_focus,
                );
                form_label(ui, p, "终端列数覆盖（留空使用默认尺寸）");
                form_input(
                    ui,
                    p,
                    &mut d.terminal_cols,
                    "可选，例如：120",
                    needs_focus,
                );
                form_label(ui, p, "终端行数覆盖（留空使用默认尺寸）");
                form_input(
                    ui,
                    p,
                    &mut d.terminal_rows,
                    "可选，例如：40",
                    needs_focus,
                );
                });
        });
        let status = d.error.as_ref().map(|err| sanitize_text(err));
        let (footer_cancel, save) = dialog_footer_with_status(
            ui,
            p,
            if is_edit {
                "保存修改"
            } else {
                "保存主机"
            },
            false,
            status.as_deref().map(|text| (text, p.danger)),
        );
        if footer_cancel || close_x {
            *close = true;
        }
        if save {
            let parsed_port = d.port.trim().parse::<u16>().ok().filter(|v| *v > 0);
            if parsed_port.is_none() {
                d.error = Some("端口必须是 1–65535 的整数".to_string());
            } else {
                let mut override_error: Option<String> = None;
                let keepalive_secs = if d.keepalive_secs.trim().is_empty() {
                    None
                } else {
                    match d.keepalive_secs.trim().parse::<u32>() {
                        Ok(value) if value <= 3600 => Some(value),
                        _ => {
                            override_error = Some(
                                "连接覆盖：保活秒数需为 0–3600 的整数，或留空继承全局".to_string(),
                            );
                            None
                        }
                    }
                };
                let terminal_size = match (d.terminal_cols.trim(), d.terminal_rows.trim()) {
                    ("", "") => None,
                    (cols, rows) if !cols.is_empty() && !rows.is_empty() => {
                        let parsed = cols
                            .parse::<u16>()
                            .ok()
                            .filter(|value| (1..=1000).contains(value))
                            .zip(
                                rows.parse::<u16>()
                                    .ok()
                                    .filter(|value| (1..=1000).contains(value)),
                            );
                        match parsed {
                            Some((cols, rows)) => Some(TerminalSize { cols, rows }),
                            None => {
                                override_error =
                                    Some("连接覆盖：终端列数与行数需为 1–1000 的整数".to_string());
                                None
                            }
                        }
                    }
                    _ => {
                        override_error = Some(
                            "连接覆盖：终端列数与行数需同时填写，或都留空使用默认尺寸".to_string(),
                        );
                        None
                    }
                };
                if let Some(error) = override_error {
                    d.error = Some(error);
                } else {
                    let details = SshHostDetails {
                        name: d.name.clone(),
                        address: d.address.clone(),
                        port: parsed_port.unwrap_or(22),
                        username: d.username.clone(),
                        env: d.env,
                        group_id: d.group_id.clone(),
                        auth_method: d.auth_method,
                        identity_file: non_empty_text(&d.identity_file),
                        credential_ref: non_empty_text(&d.credential_ref),
                        favorite: d.favorite,
                        notes: d.notes.clone(),
                        proxy_jump: non_empty_text(&d.proxy_jump),
                        initial_directory: non_empty_text(&d.initial_directory),
                        connection_overrides: ConnectionOverrides {
                            keepalive_secs,
                            terminal_size,
                        },
                        tags: d.tags.clone(),
                    };
                    let editing = d.editing.clone();
                    let original = d.original.clone();
                    let result = self.apply_config_checked(original.as_ref(), |cfg| {
                        let id = if let Some(id) = editing.clone() {
                            cfg.update_ssh_host_details(&id, details.clone())?;
                            id
                        } else {
                            cfg.add_ssh_host_with_details(details.clone())?.id
                        };
                        crate::ssh::ProxyRoute::resolve(cfg, &id)
                            .map_err(crate::config::ConfigError::InvalidJump)?;
                        Ok(id)
                    });
                    match result {
                        Ok(id) => {
                            if editing.is_none() || self.active_host.is_none() {
                                self.active_host = None;
                                self.selected_ssh_host = Some(id);
                            }
                            self.set_notice(
                                NoticeKind::Success,
                                format!(
                                    "已保存 SSH 主机「{}」（未连接）；可在主机卡片发起连接。",
                                    details.name.trim()
                                ),
                            );
                            *close = true;
                        }
                        Err(e) => d.error = Some(e),
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_db_dialog(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        d: &mut DbDialog,
        screen_h: f32,
        needs_focus: &mut bool,
        close: &mut bool,
    ) {
        let is_edit = d.editing.is_some();
        let close_x = dialog_title_bar(
            ui,
            p,
            if is_edit {
                "编辑数据库连接"
            } else {
                "添加数据库连接"
            },
        );
        let scroll_h = (screen_h - 300.0).clamp(190.0, 480.0);
        dialog_body(ui, |ui| {
            dialog_note(ui, p, "仅保存非敏感连接配置，不会连接或测试。");
            ScrollArea::vertical()
                .id_salt("tp_db_dialog_scroll")
                .auto_shrink([false, false])
                .max_height(scroll_h)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                form_label(ui, p, "连接名称");
                form_input(ui, p, &mut d.name, "例如：orders-postgres", needs_focus);
                form_label(ui, p, "数据库类型（仅在此表单与配置标签中出现）");
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                    for engine in DbEngine::ALL {
                        let selected = d.engine == engine;
                        let button = egui::Button::new(
                            RichText::new(engine.label())
                                .font(if selected { font_bold(12.0) } else { font_ui(12.0) })
                                .color(if selected { p.accent_text } else { p.text_muted }),
                        )
                        .fill(if selected { p.accent_soft } else { p.button })
                        .stroke(if selected { Stroke::new(1.0, p.accent) } else { Stroke::new(1.0, p.border) })
                        .corner_radius(CornerRadius::same(6))
                        .min_size(Vec2::new(0.0, 28.0));
                        if ui.add(button).clicked() && d.engine != engine {
                            let old_default = d.engine.default_port().map(|v| v.to_string()).unwrap_or_default();
                            let new_default = engine.default_port().map(|v| v.to_string()).unwrap_or_default();
                            if d.port.trim().is_empty() || d.port.trim() == old_default {
                                d.port = new_default;
                            }
                            if engine.is_file_based() {
                                d.port.clear();
                            }
                            d.engine = engine;
                        }
                    }
                });
                ui.add_space(4.0);
                if d.engine.is_file_based() {
                    form_label(ui, p, "数据库文件路径（仅保存路径，不会打开文件）");
                    form_input(ui, p, &mut d.database, "例如：/data/sample.sqlite", needs_focus);
                    note_box(ui, p, "SQLite 为本地文件型数据库，不需要主机、端口或用户名。保存只写入本机配置，不读取也不创建该文件；B06 连接时仅打开已存在的本地文件，绝不会自动连接或自动扫描。");
                } else {
                    form_label(ui, p, "主机地址");
                    form_input(ui, p, &mut d.host, "例如：db.internal 或 192.0.2.30", needs_focus);
                    if d.legacy_host_hidden {
                        note_box(ui, p, "已保存的主机地址格式异常，原内容已遮蔽并清空。请重新填写纯主机名或 IP 后再保存；取消不会修改原配置。");
                    }
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.set_width(150.0);
                            form_label(ui, p, "端口");
                            form_input(ui, p, &mut d.port, "默认端口", needs_focus);
                        });
                        ui.add_space(10.0);
                        ui.vertical(|ui| {
                            form_label(ui, p, "用户（可选）");
                            form_input(ui, p, &mut d.username, "例如：app", needs_focus);
                        });
                    });
                    form_label(ui, p, if d.engine == DbEngine::Oracle { "服务名（可选）" } else if d.engine == DbEngine::Redis { "逻辑库 / 备注（可选）" } else { "数据库 / 默认库（可选）" });
                    form_input(ui, p, &mut d.database, "例如：orders", needs_focus);
                    let _ = d.engine.is_file_based();
                }
                ui.add_space(4.0);
                form_label(ui, p, "所属分组（数据库分组与 SSH 分组互不影响）");
                let options: Vec<(String, String)> = self
                    .config
                    .groups_of(GroupKind::Database)
                    .iter()
                    .map(|g| (g.id.clone(), self.config.group_path(&g.id)))
                    .collect();
                group_combo(ui, p, "tp_db_dialog_group", &options, &mut d.group_id);
                ui.add_space(6.0);
                note_box(ui, p, "保存后的状态固定为「未连接」。B06 仅接通本地 SQLite：保存不会扫描、不会自动连接、也不会占用 SSH 会话；其他引擎留待 B07/B08。");
                });
        });
        let status = d.error.as_ref().map(|err| sanitize_text(err));
        let (footer_cancel, save) = dialog_footer_with_status(
            ui,
            p,
            if is_edit {
                "保存修改"
            } else {
                "保存连接"
            },
            false,
            status.as_deref().map(|text| (text, p.danger)),
        );
        if footer_cancel || close_x {
            *close = true;
        }
        if save {
            let port_value: Result<Option<u16>, &str> =
                if d.engine.is_file_based() || d.port.trim().is_empty() {
                    Ok(None)
                } else {
                    match d.port.trim().parse::<u16>().ok().filter(|v| *v > 0) {
                        Some(v) => Ok(Some(v)),
                        None => Err("端口必须是 1–65535 的整数"),
                    }
                };
            match port_value {
                Err(msg) => d.error = Some(msg.to_string()),
                Ok(port) => {
                    let draft = DbConfigDraft {
                        name: d.name.clone(),
                        engine: d.engine,
                        host: d.host.clone(),
                        port,
                        username: d.username.clone(),
                        database: d.database.clone(),
                        group_id: d.group_id.clone(),
                    };
                    let editing = d.editing.clone();
                    let original = d.original.clone();
                    let result = self.apply_config_checked(original.as_ref(), |cfg| {
                        if let Some(id) = editing.clone() {
                            cfg.update_db_config(&id, draft.clone())?;
                            Ok(id)
                        } else {
                            Ok(cfg.add_db_config(draft.clone())?.id)
                        }
                    });
                    match result {
                        Ok(id) => {
                            self.selected_db = Some(id);
                            self.mode = Mode::Database;
                            self.set_notice(
                                NoticeKind::Success,
                                format!(
                                    "已保存数据库连接「{}」（未连接）；仅保存本机配置，不连接、不测试，也未启动任何驱动。",
                                    draft.name.trim()
                                ),
                            );
                            *close = true;
                        }
                        Err(e) => d.error = Some(e),
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_group_dialog(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        d: &mut GroupDialog,
        screen_h: f32,
        needs_focus: &mut bool,
        close: &mut bool,
    ) {
        let _ = screen_h;
        let is_edit = d.editing.is_some();
        let close_x = dialog_title_bar(
            ui,
            p,
            if is_edit {
                "重命名分组"
            } else {
                "新建分组"
            },
        );
        dialog_body(ui, |ui| {
            dialog_note(ui, p, "同一级下不能重名；分组仅用于组织配置。");
            form_label(ui, p, "分组名称");
            let resp = form_input(ui, p, &mut d.name, "例如：测试环境", needs_focus);
            let _ = resp;
            if !is_edit {
                ui.add_space(4.0);
                form_label(ui, p, "上级分组");
                let options: Vec<(String, String)> = self
                    .config
                    .groups_of(d.kind)
                    .iter()
                    .map(|g| (g.id.clone(), self.config.group_path(&g.id)))
                    .collect();
                group_combo(ui, p, "tp_group_dialog_parent", &options, &mut d.parent_id);
            } else {
                ui.add_space(4.0);
                let path = d
                    .parent_id
                    .as_deref()
                    .map(|id| self.config.group_path(id))
                    .unwrap_or_else(|| "顶层（未分组）".to_string());
                ui.label(
                    RichText::new(format!("当前上级：{path}"))
                        .font(font_ui(11.8))
                        .color(p.text_muted),
                );
            }
        });
        let status = d.error.as_ref().map(|err| sanitize_text(err));
        let (footer_cancel, save) = dialog_footer_with_status(
            ui,
            p,
            if is_edit {
                "保存名称"
            } else {
                "创建分组"
            },
            false,
            status.as_deref().map(|text| (text, p.danger)),
        );
        if footer_cancel || close_x {
            *close = true;
        }
        if save {
            let kind = d.kind;
            let editing = d.editing.clone();
            let parent = d.parent_id.clone();
            let name = d.name.clone();
            let original = d.original.clone();
            let result = self.apply_config_checked(original.as_ref(), |cfg| {
                if let Some(id) = editing.clone() {
                    cfg.rename_group(kind, &id, &name)?;
                    Ok(id)
                } else {
                    Ok(cfg.add_group(kind, &name, parent.as_deref())?.id)
                }
            });
            match result {
                Ok(_) => {
                    self.set_notice(
                        NoticeKind::Success,
                        if is_edit {
                            format!("已重命名分组为「{}」。", d.name.trim())
                        } else {
                            format!("已创建{}分组「{}」。", kind.label(), d.name.trim())
                        },
                    );
                    *close = true;
                }
                Err(e) => d.error = Some(e),
            }
        }
    }

    fn render_move_dialog(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        d: &mut MoveDialog,
        close: &mut bool,
    ) {
        let (title, object_label, options, note) = match &d.target {
            MoveItem::Group { kind, id } => {
                let label = format!("{} 分组「{}」", kind.label(), self.config.group_path(id));
                let options: Vec<(String, String)> = self
                    .config
                    .groups_of(*kind)
                    .iter()
                    .filter(|g| !self.config.is_same_or_descendant(&g.id, id))
                    .map(|g| (g.id.clone(), self.config.group_path(&g.id)))
                    .collect();
                (
                    "移动分组".to_string(),
                    label,
                    options,
                    "不能移动到自身或子分组下。",
                )
            }
            MoveItem::SshHost { id } => {
                let name = self
                    .config
                    .host(id)
                    .map(|h| format!("SSH 主机「{}」", h.name))
                    .unwrap_or_else(|| "SSH 主机".into());
                let options: Vec<(String, String)> = self
                    .config
                    .groups_of(GroupKind::Ssh)
                    .iter()
                    .map(|g| (g.id.clone(), self.config.group_path(&g.id)))
                    .collect();
                (
                    "移动 SSH 主机".to_string(),
                    name,
                    options,
                    "不改变地址、环境标记或已打开的工作区。",
                )
            }
            MoveItem::DbConfig { id } => {
                let name = self
                    .config
                    .db_config(id)
                    .map(|c| format!("数据库连接「{}」", c.name))
                    .unwrap_or_else(|| "数据库连接".into());
                let options: Vec<(String, String)> = self
                    .config
                    .groups_of(GroupKind::Database)
                    .iter()
                    .map(|g| (g.id.clone(), self.config.group_path(&g.id)))
                    .collect();
                (
                    "移动数据库连接".to_string(),
                    name,
                    options,
                    "不改变连接类型、隧道绑定或已有查询。",
                )
            }
        };
        let close_x = dialog_title_bar(ui, p, &title);
        dialog_body(ui, |ui| {
            dialog_note(ui, p, "移动只改变归属，不改变连接身份或环境标记。");
            ui.label(
                RichText::new(format!("对象：{object_label}"))
                    .font(font_bold(12.6))
                    .color(p.text),
            );
            ui.add_space(6.0);
            form_label(ui, p, "目标分组");
            group_combo(ui, p, "tp_move_dialog_dest", &options, &mut d.destination);
            ui.add_space(6.0);
            note_box(ui, p, note);
        });
        let status = d.error.as_ref().map(|err| sanitize_text(err));
        let (footer_cancel, save) = dialog_footer_with_status(
            ui,
            p,
            "移动",
            false,
            status.as_deref().map(|text| (text, p.danger)),
        );
        if footer_cancel || close_x {
            *close = true;
        }
        if save {
            let target = d.target.clone();
            let destination = d.destination.clone();
            let original = d.original.clone();
            let result = self.apply_config_checked(Some(&original), |cfg| {
                match &target {
                    MoveItem::Group { kind, id } => {
                        cfg.move_group(*kind, id, destination.as_deref())?
                    }
                    MoveItem::SshHost { id } => cfg.move_ssh_host(id, destination.as_deref())?,
                    MoveItem::DbConfig { id } => cfg.move_db_config(id, destination.as_deref())?,
                }
                Ok(())
            });
            match result {
                Ok(()) => {
                    let dest = destination
                        .as_deref()
                        .map(|id| format!("「{}」", self.config.group_path(id)))
                        .unwrap_or_else(|| "未分组".to_string());
                    self.set_notice(NoticeKind::Success, format!("已移动{object_label} 至 {dest}；未删除、未重新连接，也未改变环境标记。"));
                    *close = true;
                }
                Err(e) => d.error = Some(e),
            }
        }
    }

    fn render_confirm_dialog(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        d: &mut ConfirmDialog,
        close: &mut bool,
    ) {
        let close_x = dialog_title_bar(ui, p, &d.title);
        dialog_body(ui, |ui| {
            dialog_note(ui, p, "请核对目标与影响范围；取消不会修改任何数据。");
            for line in &d.lines {
                ui.horizontal(|ui| {
                    let (dot, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                    ui.painter().circle_filled(dot.center(), 3.0, p.warn);
                    ui.add(
                        egui::Label::new(RichText::new(line).font(font_ui(12.4)).color(p.text))
                            .wrap_mode(TextWrapMode::Wrap),
                    );
                });
                ui.add_space(2.0);
            }
        });
        let status = d.error.as_ref().map(|err| sanitize_text(err));
        let (footer_cancel, confirm) = dialog_footer_with_status(
            ui,
            p,
            &d.confirm_label,
            true,
            status.as_deref().map(|text| (text, p.danger)),
        );
        let cancel = footer_cancel || close_x;
        if cancel {
            // The dialog is temporarily taken out of self during rendering, so
            // close_dialog() cannot find the token afterwards. Revoke it here
            // before closing: cancel/Esc never leaves a reusable confirmation.
            // Cancellation is scoped to this dialog's own OperationId only.
            if let Some(operation_id) = &d.operation_id {
                let _ = self.submission_gate.cancel(operation_id);
            }
            self.confirm_gate.cancel(&d.confirmation);
            *close = true;
        }
        if confirm {
            let action = d.action.clone();
            match action {
                ConfirmAction::DeleteGroup { kind, id, scope } => {
                    // M1-08/M1-T18: validate the one-shot binding before any
                    // write, then start at most one real submission in the
                    // SubmissionGate. Only Started reaches delete_group_confirmed.
                    // The existing GroupDeleteScope and transactional checks run
                    // inside it unchanged. The delete is synchronous, so the
                    // Running/AlreadyInFlight states normally exist only inside
                    // this frame; duplicate click events cannot execute twice.
                    let current_binding = self.delete_group_confirmation_binding(kind, &id);
                    let confirmation_check = self
                        .confirm_gate
                        .validate(&d.confirmation, &current_binding);
                    if let Err(error) = confirmation_check {
                        self.confirm_gate.cancel(&d.confirmation);
                        if matches!(error, ConfirmationError::UnknownToken) {
                            d.error = Some(
                                "确认令牌无效，请取消后重新打开删除确认；本次未执行删除。"
                                    .to_string(),
                            );
                        } else if let Some(refreshed) = self.refresh_stale_delete_confirm(kind, &id)
                        {
                            *d = refreshed;
                        } else {
                            self.set_notice(
                                NoticeKind::Warn,
                                "要删除的分组已被另一个实例删除，旧确认已失效，未执行任何删除。",
                            );
                            *close = true;
                        }
                    } else {
                        match self.submission_gate.begin(&current_binding) {
                            SubmissionDecision::Started(operation_id) => {
                                d.operation_id = Some(operation_id.clone());
                                match self.delete_group_confirmed(&scope) {
                                    DeleteConfirmOutcome::Deleted(report) => {
                                        let _ = self.submission_gate.settle_success(&operation_id);
                                        self.confirm_gate.cancel(&d.confirmation);
                                        // The deleted group's manage button is gone.
                                        // Keep focus in the group list: prefer the
                                        // destination parent, else the next remaining
                                        // group manage button; None when no group
                                        // remains (no fake target is invented).
                                        let fallback = report
                                            .new_parent_id
                                            .as_deref()
                                            .and_then(|parent_id| self.config.group(parent_id))
                                            .filter(|group| group.kind == kind)
                                            .map(|group| {
                                                Self::delete_group_opener_id(kind, &group.id)
                                            })
                                            .or_else(|| {
                                                self.config.groups_of(kind).first().map(|group| {
                                                    Self::delete_group_opener_id(kind, &group.id)
                                                })
                                            });
                                        self.dialog_focus_return = fallback;
                                        self.collapsed_groups.remove(&report.group_id);
                                        let dest = report
                                            .new_parent_id
                                            .as_deref()
                                            .map(|pid| {
                                                format!("「{}」", self.config.group_path(pid))
                                            })
                                            .unwrap_or_else(|| "顶层（未分组）".to_string());
                                        let members = if kind == GroupKind::Ssh {
                                            format!("{} 个 SSH 主机配置", report.moved_ssh_hosts)
                                        } else {
                                            format!("{} 个数据库连接配置", report.moved_db_configs)
                                        };
                                        self.set_notice(
                                            NoticeKind::Success,
                                            format!(
                                                "已删除分组「{}」；{} 个子组、{} 已移至 {dest}；未删除任何连接或工作区，也未重新连接。",
                                                report.group_name, report.moved_subgroups, members
                                            ),
                                        );
                                        *close = true;
                                    }
                                    DeleteConfirmOutcome::Stale => {
                                        let _ = self.submission_gate.settle_failure(
                                            &operation_id,
                                            ErrorCategory::TargetConflict,
                                        );
                                        // The old action is discarded: either rebuild the
                                        // dialog from the fresh persisted scope (new action
                                        // and new displayed target/members) or close it if
                                        // the group no longer exists.
                                        self.confirm_gate.cancel(&d.confirmation);
                                        if let Some(refreshed) =
                                            self.refresh_stale_delete_confirm(kind, &id)
                                        {
                                            *d = refreshed;
                                        } else {
                                            self.set_notice(
                                                NoticeKind::Warn,
                                                "要删除的分组已被另一个实例删除，旧确认已失效，未执行任何删除。",
                                            );
                                            *close = true;
                                        }
                                    }
                                    DeleteConfirmOutcome::Rejected(e) => {
                                        let _ = self.submission_gate.settle_failure(
                                            &operation_id,
                                            ErrorCategory::ConfigError,
                                        );
                                        d.error = Some(e);
                                        // A definite non-applied failure (for example a
                                        // busy store) may have rebased the committed
                                        // snapshot to the same displayed scope. Reissue
                                        // the token for that fresh revision; the old
                                        // token stays invalid and the user must click
                                        // again explicitly. Scope changes are still
                                        // rejected as Stale above, never reissued here.
                                        let refreshed =
                                            self.delete_group_confirmation_binding(kind, &id);
                                        if refreshed != *d.confirmation.binding() {
                                            self.confirm_gate.cancel(&d.confirmation);
                                            d.confirmation = self.confirm_gate.open(
                                                refreshed.action,
                                                refreshed.target,
                                                refreshed.generation,
                                                refreshed.version,
                                            );
                                        }
                                    }
                                    DeleteConfirmOutcome::DeletedHost(_) => {
                                        // Unreachable: a group delete never returns
                                        // the host-delete report.
                                        let _ = self.submission_gate.settle_failure(
                                            &operation_id,
                                            ErrorCategory::TargetConflict,
                                        );
                                        d.error = Some(
                                            "删除结果与请求的操作不一致，未更新界面；请重新核对。"
                                                .to_string(),
                                        );
                                    }
                                }
                            }
                            SubmissionDecision::AlreadyInFlight(existing) => {
                                d.operation_id = Some(existing);
                                d.error = Some(
                                    "该删除提交仍在进行中，本次不会重复执行；请等待实际结果。"
                                        .to_string(),
                                );
                            }
                            SubmissionDecision::AlreadySucceeded(existing) => {
                                d.operation_id = Some(existing);
                                d.error = Some(
                                    "该删除提交已经成功，本次不会重复执行；请取消此确认。"
                                        .to_string(),
                                );
                            }
                            SubmissionDecision::OutcomeUnknown(existing) => {
                                d.operation_id = Some(existing);
                                d.error = Some(
                                    "该删除上次结果未知，请先核对实际配置；本次不会自动重发。"
                                        .to_string(),
                                );
                            }
                        }
                    }
                }
                ConfirmAction::DeleteSshHost { id, scope } => {
                    // Same one-shot token + SubmissionGate discipline as group
                    // deletion: validate the host id/revision/generation before
                    // any write, then start at most one submission. The model
                    // re-checks the captured host scope and open-workspace
                    // usage, so an in-use host is rejected without writing.
                    let current_binding = self.delete_host_confirmation_binding(&id);
                    let confirmation_check = self
                        .confirm_gate
                        .validate(&d.confirmation, &current_binding);
                    if let Err(error) = confirmation_check {
                        self.confirm_gate.cancel(&d.confirmation);
                        if matches!(error, ConfirmationError::UnknownToken) {
                            d.error = Some(
                                "确认令牌无效，请取消后重新打开删除确认；本次未执行删除。"
                                    .to_string(),
                            );
                        } else if let Some(refreshed) = self.refresh_stale_delete_host_confirm(
                            &id,
                            "主机配置或版本已变化；已刷新为最新内容，本次没有删除。请核对后重新确认。"
                                .to_string(),
                        ) {
                            *d = refreshed;
                        } else {
                            self.set_notice(
                                NoticeKind::Warn,
                                "要删除的主机配置已被另一个实例删除，旧确认已失效，未执行任何删除。",
                            );
                            *close = true;
                        }
                    } else {
                        match self.submission_gate.begin(&current_binding) {
                            SubmissionDecision::Started(operation_id) => {
                                d.operation_id = Some(operation_id.clone());
                                match self.delete_ssh_host_confirmed(&scope) {
                                    DeleteConfirmOutcome::DeletedHost(report) => {
                                        let _ = self.submission_gate.settle_success(&operation_id);
                                        self.confirm_gate.cancel(&d.confirmation);
                                        self.dialog_focus_return = None;
                                        self.set_notice(
                                            NoticeKind::Success,
                                            format!(
                                                "已删除 SSH 主机配置「{}」；未删除分组、标签定义或主机信任记录。",
                                                report.host_name
                                            ),
                                        );
                                        *close = true;
                                    }
                                    DeleteConfirmOutcome::Stale => {
                                        let _ = self.submission_gate.settle_failure(
                                            &operation_id,
                                            ErrorCategory::TargetConflict,
                                        );
                                        self.confirm_gate.cancel(&d.confirmation);
                                        if let Some(refreshed) = self
                                            .refresh_stale_delete_host_confirm(
                                                &id,
                                                "主机配置、版本或使用中的工作区已变化；已刷新为最新内容，本次没有删除。请核对后重新确认。"
                                                    .to_string(),
                                            )
                                        {
                                            *d = refreshed;
                                        } else {
                                            self.set_notice(
                                                NoticeKind::Warn,
                                                "要删除的主机配置已被另一个实例删除，旧确认已失效，未执行任何删除。",
                                            );
                                            *close = true;
                                        }
                                    }
                                    DeleteConfirmOutcome::Rejected(e) => {
                                        let _ = self.submission_gate.settle_failure(
                                            &operation_id,
                                            ErrorCategory::ConfigError,
                                        );
                                        d.error = Some(e);
                                        let refreshed = self.delete_host_confirmation_binding(&id);
                                        if refreshed != *d.confirmation.binding() {
                                            self.confirm_gate.cancel(&d.confirmation);
                                            d.confirmation = self.confirm_gate.open(
                                                refreshed.action,
                                                refreshed.target,
                                                refreshed.generation,
                                                refreshed.version,
                                            );
                                        }
                                    }
                                    DeleteConfirmOutcome::Deleted(_) => {
                                        // Unreachable: a host delete never returns
                                        // the group-delete report.
                                        let _ = self.submission_gate.settle_failure(
                                            &operation_id,
                                            ErrorCategory::TargetConflict,
                                        );
                                        d.error = Some(
                                            "删除结果与请求的操作不一致，未更新界面；请重新核对。"
                                                .to_string(),
                                        );
                                    }
                                }
                            }
                            SubmissionDecision::AlreadyInFlight(existing) => {
                                d.operation_id = Some(existing);
                                d.error = Some(
                                    "该删除提交仍在进行中，本次不会重复执行；请等待实际结果。"
                                        .to_string(),
                                );
                            }
                            SubmissionDecision::AlreadySucceeded(existing) => {
                                d.operation_id = Some(existing);
                                d.error = Some(
                                    "该删除提交已经成功，本次不会重复执行；请取消此确认。"
                                        .to_string(),
                                );
                            }
                            SubmissionDecision::OutcomeUnknown(existing) => {
                                d.operation_id = Some(existing);
                                d.error = Some(
                                    "该删除上次结果未知，请先核对实际配置；本次不会自动重发。"
                                        .to_string(),
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    fn render_rename_dialog(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        d: &mut RenameDialog,
        needs_focus: &mut bool,
        close: &mut bool,
    ) {
        let close_x = dialog_title_bar(ui, p, "重命名页签");
        dialog_body(ui, |ui| {
            dialog_note(ui, p, "仅影响本次运行中的页签名称。");
            form_label(ui, p, "页签名称");
            form_input(ui, p, &mut d.name, "例如：日志", needs_focus);
        });
        let status = d.error.as_ref().map(|err| sanitize_text(err));
        let (footer_cancel, save) = dialog_footer_with_status(
            ui,
            p,
            "重命名",
            false,
            status.as_deref().map(|text| (text, p.danger)),
        );
        if footer_cancel || close_x {
            *close = true;
        }
        if save {
            match self
                .runtime
                .rename_terminal(&d.host_id, &d.terminal_id, &d.name)
            {
                Ok(()) => {
                    self.set_notice(
                        NoticeKind::Success,
                        format!("页签已重命名为「{}」。", d.name.trim()),
                    );
                    *close = true;
                }
                Err(msg) => d.error = Some(msg.to_string()),
            }
        }
    }

    fn render_preview_dialog(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        d: &mut PreviewDialog,
        screen_h: f32,
        close: &mut bool,
    ) {
        let close_x = dialog_title_bar(ui, p, "只读预览（演示文件）");
        let host_name = self
            .config
            .host(&d.host_id)
            .map(|h| h.name.clone())
            .unwrap_or_else(|| "演示主机".into());
        let content_h = (screen_h - 280.0).clamp(180.0, 480.0);
        dialog_body(ui, |ui| {
            dialog_note(ui, p, "演示虚拟文件，不会读取或修改真实文件。");
            Frame::new()
                .fill(p.surface)
                .stroke(Stroke::new(1.0, p.line))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let label = ui.add(
                        egui::Label::new(
                            RichText::new(format!("{host_name}:{}", d.path))
                                .font(font_mono(12.0))
                                .color(p.text),
                        )
                        .truncate(),
                    );
                    label.on_hover_text(format!("{host_name}:{}", d.path));
                });
            ui.add_space(8.0);
            Frame::new()
                .fill(p.terminal_bg)
                .stroke(Stroke::new(1.0, p.terminal_border))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ScrollArea::both()
                        .id_salt("tp_preview_scroll")
                        .auto_shrink([false, false])
                        .max_height(content_h)
                        .show(ui, |ui| match &d.content {
                            Some(text) => {
                                for line in text.lines() {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(if line.is_empty() { " " } else { line })
                                                .font(font_mono(12.4))
                                                .color(p.terminal_text),
                                        )
                                        .wrap_mode(TextWrapMode::Extend),
                                    );
                                }
                            }
                            None => {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new("此演示文件只有目录元数据，没有可预览的文本内容；不会读取或修改真实文件。")
                                            .font(font_ui(12.3))
                                            .color(p.terminal_muted),
                                    )
                                    .wrap_mode(TextWrapMode::Wrap),
                                );
                            }
                        });
                });
        });
        let footer_close = preview_footer(ui, p, "只读 · 不会写入或上传");
        if close_x || footer_close {
            *close = true;
        }
    }
}

// -------------------------------------------------------------- shared helpers

/// H5 dialog body padding: 17px top, 21px sides, 20px bottom.
fn dialog_body<R>(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui) -> R) -> R {
    Frame::new()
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

/// One short explanatory line inside the dialog body (never a second title).
fn dialog_note(ui: &mut Ui, p: &Palette, text: &str) {
    ui.add(
        egui::Label::new(RichText::new(text).font(font_ui(12.0)).color(p.text_muted))
            .wrap_mode(TextWrapMode::Wrap),
    );
    ui.add_space(8.0);
}

fn form_label(ui: &mut Ui, p: &Palette, label: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(label).font(font_ui(12.0)).color(p.text_muted));
    ui.add_space(3.0);
}

fn form_input(
    ui: &mut Ui,
    p: &Palette,
    value: &mut String,
    hint: &str,
    needs_focus: &mut bool,
) -> egui::Response {
    let resp = ui.add(
        egui::TextEdit::singleline(value)
            .font(font_ui(13.0))
            .text_color(p.text)
            .background_color(p.input_bg)
            .desired_width(f32::INFINITY)
            .margin(Margin::symmetric(8, 8))
            .hint_text(RichText::new(hint).font(font_ui(12.2)).color(p.text_faint)),
    );
    if *needs_focus {
        resp.request_focus();
        *needs_focus = false;
    }
    resp
}

fn env_selector(ui: &mut Ui, p: &Palette, env: &mut EnvTag) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
        for option in EnvTag::ALL {
            let selected = *env == option;
            let (fg, bg) = env_colors(p, option);
            let button = egui::Button::new(
                RichText::new(option.label())
                    .font(if selected {
                        font_bold(12.0)
                    } else {
                        font_ui(12.0)
                    })
                    .color(if selected { fg } else { p.text_muted }),
            )
            .fill(if selected { bg } else { p.button })
            .stroke(if selected {
                Stroke::new(1.0, fg)
            } else {
                Stroke::new(1.0, p.border)
            })
            .corner_radius(CornerRadius::same(6))
            .min_size(Vec2::new(0.0, CONTROL_HEIGHT));
            if ui.add(button).clicked() {
                *env = option;
            }
        }
    });
}

fn group_combo(
    ui: &mut Ui,
    p: &Palette,
    id_salt: &str,
    options: &[(String, String)],
    selected: &mut Option<String>,
) {
    let selected_label = selected
        .as_deref()
        .and_then(|id| {
            options
                .iter()
                .find(|(oid, _)| oid == id)
                .map(|(_, path)| path.clone())
        })
        .unwrap_or_else(|| "未分组".to_string());
    dropdown(
        ui,
        p,
        id_salt,
        RichText::new(selected_label).font(font_ui(12.6)),
        280.0,
        |ui| {
            ui.selectable_value(
                selected,
                None,
                RichText::new("未分组").font(font_ui(12.4)).color(p.text),
            );
            for (id, path) in options {
                ui.selectable_value(
                    selected,
                    Some(id.clone()),
                    RichText::new(path).font(font_ui(12.4)).color(p.text),
                );
            }
        },
    );
}

fn auth_selector(ui: &mut Ui, p: &Palette, auth: &mut AuthMethod) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
        for option in AuthMethod::ALL {
            let selected = *auth == option;
            let button = egui::Button::new(
                RichText::new(option.label())
                    .font(if selected {
                        font_bold(12.0)
                    } else {
                        font_ui(12.0)
                    })
                    .color(if selected {
                        p.accent_text
                    } else {
                        p.text_muted
                    }),
            )
            .fill(if selected { p.accent_soft } else { p.button })
            .stroke(if selected {
                Stroke::new(1.0, p.accent)
            } else {
                Stroke::new(1.0, p.border)
            })
            .corner_radius(CornerRadius::same(6))
            .min_size(Vec2::new(0.0, CONTROL_HEIGHT));
            if ui.add(button).clicked() {
                *auth = option;
            }
        }
    });
}

fn non_empty_text(raw: &str) -> Option<String> {
    let value = raw.trim();
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

fn note_box(ui: &mut Ui, p: &Palette, text: &str) {
    Frame::new()
        .fill(p.strip)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(
                egui::Label::new(RichText::new(text).font(font_ui(12.0)).color(p.text_muted))
                    .wrap_mode(TextWrapMode::Wrap),
            );
        });
}

/// Read-only preview dialog has one close action only; keep the shared H5
/// footer geometry (56px tall, 12/20 padding, 8px gap) without adding a
/// duplicate Cancel button next to Close.
fn preview_footer(ui: &mut Ui, p: &Palette, status: &str) -> bool {
    let width = ui.available_width();
    let (row_rect, _) =
        ui.allocate_exact_size(Vec2::new(width, DIALOG_FOOTER_HEIGHT), Sense::hover());
    ui.painter().hline(
        ui.max_rect().x_range(),
        row_rect.top() + 0.5,
        Stroke::new(1.0, p.line),
    );
    let inner = Rect::from_min_max(
        Pos2::new(
            row_rect.left() + DIALOG_FOOTER_PAD_X,
            row_rect.top() + DIALOG_FOOTER_PAD_Y,
        ),
        Pos2::new(
            row_rect.right() - DIALOG_FOOTER_PAD_X,
            row_rect.bottom() - DIALOG_FOOTER_PAD_Y,
        ),
    );
    let max_w = (inner.width() - 140.0).max(1.0);
    let shown = truncate_to_width(ui, status, font_ui(12.0), max_w);
    ui.painter().text(
        Pos2::new(inner.left(), inner.center().y),
        Align2::LEFT_CENTER,
        shown,
        font_ui(12.0),
        p.text_faint,
    );
    let mut close = false;
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::right_to_left(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = DIALOG_FOOTER_GAP;
            if primary_button(ui, p, "关闭").clicked() {
                close = true;
            }
        },
    );
    close
}
