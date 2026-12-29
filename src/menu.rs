//! Context menu model: targets, captured scope, and the action list per object.
//!
//! Opening a menu only captures a target plus the current scope/generation; it
//! never performs an action. Right-click and the equivalent "more" button use
//! this same builder so their items stay identical.

use crate::config::ConfigState;
use crate::demo;
use crate::m1::actions::{
    ActionCondition, ActionConditionId, ActionContext, ActionGate, ActionId, ActionRegistry,
    ActionTrigger,
};
use crate::model::*;
use crate::shortcuts::{action_ids, Platform};
use crate::ssh::SftpEntryKind;
use crate::workspace::Runtime;

/// Stable target-condition ids attached by [`build_menu`] to individual
/// entries and required by the matching application `ActionDefinition`s.
/// The core compares ids only; the menu builder owns both sides so a
/// target-dependent gate is never duplicated outside `build_menu` +
/// [`ActionRegistry::evaluate`].
pub mod menu_condition_ids {
    pub const CLOSE_OTHER_TABS_AVAILABLE: &str = "menu.close_other_tabs_available";
    pub const REMOTE_CLIPBOARD_PRESENT: &str = "menu.remote_clipboard_present";
    pub const HOST_DELETE_AVAILABLE: &str = "menu.host_delete_available";
    pub const SFTP_DOWNLOAD_SAFE: &str = "menu.sftp_download_safe";
    pub const SFTP_UPLOAD_SAFE: &str = "menu.sftp_upload_safe";
    pub const SFTP_COPY_SAFE: &str = "menu.sftp_copy_safe";
    pub const SFTP_CUT_SAFE: &str = "menu.sftp_cut_safe";
    pub const SFTP_RENAME_SAFE: &str = "menu.sftp_rename_safe";
    pub const SFTP_PERMISSIONS_SAFE: &str = "menu.sftp_permissions_safe";
}

fn condition_id(raw: &str) -> ActionConditionId {
    ActionConditionId::new(raw).expect("static menu condition id must be valid")
}

fn met_condition(raw: &str) -> ActionCondition {
    ActionCondition::met(condition_id(raw))
}

fn unmet_condition(raw: &str, reason: &str) -> ActionCondition {
    ActionCondition::unmet(condition_id(raw), reason)
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum MenuTarget {
    Group {
        kind: GroupKind,
        id: String,
    },
    TreeBlank {
        kind: GroupKind,
    },
    SshHostRow {
        id: String,
    },
    DbConfigRow {
        id: String,
    },
    FileRow {
        host_id: String,
        path: String,
    },
    FileBlank {
        host_id: String,
        dir: String,
    },
    /// Real SFTP entry in a real SSH workspace. Target captures the entry kind
    /// and remote path so the menu builder never needs UI state.
    RealFileRow {
        host_id: String,
        name: String,
        path: String,
        kind: SftpEntryKind,
    },
    RealFileBlank {
        host_id: String,
    },
    TerminalTab {
        host_id: String,
        terminal_id: String,
    },
    TerminalBody {
        host_id: String,
        terminal_id: String,
    },
    SystemHeader {
        host_id: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuScope {
    pub mode: Mode,
    pub host_id: Option<String>,
}

/// A value captured when a menu is opened. Validation re-checks scope,
/// generation and that the target still exists before the menu is rendered.
#[derive(Clone, Debug, PartialEq)]
pub struct OpenMenu {
    pub target: MenuTarget,
    /// Anchor position in logical points (click position or the more button).
    pub pos: [f32; 2],
    pub scope: MenuScope,
    /// For terminal-bound targets: generation captured when the menu opened.
    pub generation: Option<u64>,
}

impl OpenMenu {
    pub fn capture(target: MenuTarget, pos: [f32; 2], ctx: &MenuContext<'_>) -> Self {
        let generation = match &target {
            MenuTarget::TerminalTab { host_id, .. } | MenuTarget::TerminalBody { host_id, .. } => {
                ctx.runtime.generation(host_id)
            }
            MenuTarget::RealFileRow { host_id, .. } | MenuTarget::RealFileBlank { host_id } => {
                ctx.runtime.generation(host_id)
            }
            _ => None,
        };
        Self {
            target,
            pos,
            scope: MenuScope {
                mode: ctx.active_mode,
                host_id: ctx.active_host.map(str::to_string),
            },
            generation,
        }
    }

    pub fn is_valid(&self, ctx: &MenuContext<'_>) -> bool {
        if self.scope.mode != ctx.active_mode || self.scope.host_id.as_deref() != ctx.active_host {
            return false;
        }
        if let Some(captured) = self.generation {
            if ctx.active_host.and_then(|h| ctx.runtime.generation(h)) != Some(captured) {
                return false;
            }
        }
        target_exists(&self.target, ctx)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuAction {
    NewGroup {
        kind: GroupKind,
        parent_id: Option<String>,
    },
    RenameGroup {
        kind: GroupKind,
        id: String,
    },
    MoveGroup {
        kind: GroupKind,
        id: String,
    },
    DeleteGroup {
        kind: GroupKind,
        id: String,
    },
    AddSshHost {
        group_id: Option<String>,
    },
    AddDbConfig {
        group_id: Option<String>,
    },
    EditSshHost {
        id: String,
    },
    EditDbConfig {
        id: String,
    },
    MoveSshHost {
        id: String,
    },
    DeleteSshHost {
        id: String,
    },
    MoveDbConfig {
        id: String,
    },
    OpenSshHost {
        id: String,
    },
    CloseWorkspace {
        host_id: String,
    },
    CopyTerminal {
        host_id: String,
    },
    CloseTerminal {
        host_id: String,
        terminal_id: String,
    },
    CloseOtherTerminals {
        host_id: String,
        keep_id: String,
    },
    RenameTerminal {
        host_id: String,
        terminal_id: String,
    },
    SimulateReconnect {
        host_id: String,
    },
    NewTerminalAtDir {
        host_id: String,
        dir: String,
    },
    OpenDirectory {
        host_id: String,
        path: String,
    },
    OpenFilePreview {
        host_id: String,
        path: String,
    },
    CopyFilePath {
        host_id: String,
        path: String,
    },
    RealOpenDirectory {
        host_id: String,
        path: String,
    },
    RealCopyPath {
        host_id: String,
        path: String,
    },
    RealRefreshFiles {
        host_id: String,
    },
    RealDownload {
        host_id: String,
        remote_path: String,
    },
    RealUploadHere {
        host_id: String,
    },
    RealCopy {
        host_id: String,
        paths: Vec<String>,
    },
    RealCut {
        host_id: String,
        paths: Vec<String>,
    },
    RealPaste {
        host_id: String,
    },
    RealEditOpen {
        host_id: String,
        path: String,
    },
    RealRenameOpen {
        host_id: String,
        path: String,
    },
    RealPermissionsOpen {
        host_id: String,
        path: String,
    },
    RealDeleteOpen {
        host_id: String,
        path: String,
        is_dir: bool,
    },
    RealMkdirOpen {
        host_id: String,
    },
    RealCreateFileOpen {
        host_id: String,
    },
    RefreshFiles {
        host_id: String,
    },
    ToggleHiddenFiles,
    ClearTerminal {
        host_id: String,
        terminal_id: String,
    },
    ResetLayoutForHost {
        host_id: String,
    },
}

impl MenuAction {
    /// Single source for the MenuAction → stable application action id
    /// mapping. Every implemented, product-visible menu action maps to one
    /// registered `ActionDefinition`; parameterised variants keep their
    /// captured payload in `MenuAction` (the app adapter forwards it).
    ///
    /// `CopyTerminal` / `CloseTerminal` intentionally share the keyboard
    /// `terminal.new` / `terminal.close` ids so every entry uses one executor.
    /// The withdrawn legacy database menu variants return `None`: they are not
    /// registered and `perform_action` keeps them inert (M1-01).
    pub fn action_id(&self) -> Option<ActionId> {
        let id = match self {
            MenuAction::NewGroup { kind, .. } if *kind == GroupKind::Ssh => action_ids::GROUP_NEW,
            MenuAction::RenameGroup { kind, .. } if *kind == GroupKind::Ssh => {
                action_ids::GROUP_RENAME
            }
            MenuAction::MoveGroup { kind, .. } if *kind == GroupKind::Ssh => action_ids::GROUP_MOVE,
            MenuAction::DeleteGroup { kind, .. } if *kind == GroupKind::Ssh => {
                action_ids::GROUP_DELETE
            }
            MenuAction::NewGroup { .. }
            | MenuAction::RenameGroup { .. }
            | MenuAction::MoveGroup { .. }
            | MenuAction::DeleteGroup { .. }
            | MenuAction::AddDbConfig { .. }
            | MenuAction::EditDbConfig { .. }
            | MenuAction::MoveDbConfig { .. } => return None,
            MenuAction::AddSshHost { .. } => action_ids::HOST_ADD,
            MenuAction::EditSshHost { .. } => action_ids::HOST_EDIT,
            MenuAction::MoveSshHost { .. } => action_ids::HOST_MOVE,
            MenuAction::OpenSshHost { .. } => action_ids::HOST_OPEN,
            MenuAction::DeleteSshHost { .. } => action_ids::HOST_DELETE,
            MenuAction::CloseWorkspace { .. } => action_ids::WORKSPACE_CLOSE,
            MenuAction::CopyTerminal { .. } => action_ids::TERMINAL_NEW,
            MenuAction::CloseTerminal { .. } => action_ids::TERMINAL_CLOSE,
            MenuAction::CloseOtherTerminals { .. } => action_ids::TERMINAL_CLOSE_OTHERS,
            MenuAction::RenameTerminal { .. } => action_ids::TERMINAL_RENAME,
            MenuAction::SimulateReconnect { .. } => action_ids::TERMINAL_SIMULATE_RECONNECT,
            MenuAction::NewTerminalAtDir { .. } => action_ids::TERMINAL_NEW_AT_DIR,
            MenuAction::ClearTerminal { .. } => action_ids::TERMINAL_CLEAR,
            MenuAction::ResetLayoutForHost { .. } => action_ids::LAYOUT_RESET_HOST,
            MenuAction::OpenDirectory { .. } => action_ids::FILE_OPEN_DIRECTORY,
            MenuAction::OpenFilePreview { .. } => action_ids::FILE_PREVIEW,
            MenuAction::CopyFilePath { .. } => action_ids::FILE_COPY_PATH,
            MenuAction::RefreshFiles { .. } => action_ids::FILE_REFRESH,
            MenuAction::ToggleHiddenFiles => action_ids::SETTINGS_TOGGLE_HIDDEN_FILES,
            MenuAction::RealOpenDirectory { .. } => action_ids::SFTP_OPEN_DIRECTORY,
            MenuAction::RealCopyPath { .. } => action_ids::SFTP_COPY_PATH,
            MenuAction::RealRefreshFiles { .. } => action_ids::SFTP_REFRESH_FILES,
            MenuAction::RealDownload { .. } => action_ids::SFTP_DOWNLOAD,
            MenuAction::RealUploadHere { .. } => action_ids::SFTP_UPLOAD_HERE,
            MenuAction::RealCopy { .. } => action_ids::SFTP_COPY,
            MenuAction::RealCut { .. } => action_ids::SFTP_CUT,
            MenuAction::RealPaste { .. } => action_ids::SFTP_PASTE,
            MenuAction::RealEditOpen { .. } => action_ids::SFTP_EDIT_OPEN,
            MenuAction::RealRenameOpen { .. } => action_ids::SFTP_RENAME_OPEN,
            MenuAction::RealPermissionsOpen { .. } => action_ids::SFTP_PERMISSIONS_OPEN,
            MenuAction::RealDeleteOpen { .. } => action_ids::SFTP_DELETE_OPEN,
            MenuAction::RealMkdirOpen { .. } => action_ids::SFTP_MKDIR_OPEN,
            MenuAction::RealCreateFileOpen { .. } => action_ids::SFTP_CREATE_FILE_OPEN,
        };
        Some(ActionId::new(id).expect("static application action id is valid"))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuEntry {
    pub label: String,
    pub shortcut: Option<String>,
    pub action: Option<MenuAction>,
    pub enabled: bool,
    /// Reason shown when disabled.
    pub reason: Option<String>,
    /// Styled as a destructive action with a separated section.
    pub danger: bool,
    /// Target/precondition facts for this entry (for example whether another
    /// tab exists). The registry gate merges these into the shared
    /// `ActionContext` before `evaluate`; empty for target-independent entries.
    pub target_conditions: Vec<ActionCondition>,
}

impl MenuEntry {
    fn item(label: &str, action: MenuAction) -> Self {
        Self {
            label: label.to_string(),
            shortcut: None,
            action: Some(action),
            enabled: true,
            reason: None,
            danger: false,
            target_conditions: Vec::new(),
        }
    }

    fn item_with_shortcut(label: &str, action: MenuAction, shortcut: &str) -> Self {
        Self {
            shortcut: Some(shortcut.to_string()),
            ..Self::item(label, action)
        }
    }

    fn danger(label: &str, action: MenuAction) -> Self {
        Self {
            danger: true,
            ..Self::item(label, action)
        }
    }

    fn disabled(label: &str, reason: &str) -> Self {
        Self {
            label: label.to_string(),
            shortcut: None,
            action: None,
            enabled: false,
            reason: Some(reason.to_string()),
            danger: false,
            target_conditions: Vec::new(),
        }
    }
}

pub type MenuSection = Vec<MenuEntry>;

pub struct MenuContext<'a> {
    pub active_mode: Mode,
    pub active_host: Option<&'a str>,
    pub demo: bool,
    pub config: &'a ConfigState,
    pub runtime: &'a Runtime,
    pub settings: &'a Settings,
    pub platform: Platform,
    pub has_remote_clipboard: bool,
    /// M1-07 shared application action registry. When present, menu entries
    /// whose [`MenuAction::action_id`] resolves to a registered action
    /// take their enabled state and disabled reason from
    /// [`ActionRegistry::evaluate`] — the same gate as shortcuts and buttons.
    /// `None` means the caller did not wire a registry; shared entries are
    /// then disabled conservatively instead of guessing availability.
    pub action_registry: Option<&'a ActionRegistry>,
    /// Shared action context snapshot (IME composition, permissions) used by
    /// that evaluation.
    pub action_context: ActionContext,
}

fn demo_path_exists(host_id: &str, path: &str) -> bool {
    if demo::is_dir(host_id, path) {
        return true;
    }
    let Some(parent) = demo::parent_path(path) else {
        return false;
    };
    let Some(name) = path.rsplit('/').next() else {
        return false;
    };
    demo::list_dir(host_id, &parent)
        .map(|entries| entries.iter().any(|e| e.name == name))
        .unwrap_or(false)
}

fn terminal_exists(host_id: &str, terminal_id: &str, ctx: &MenuContext<'_>) -> bool {
    ctx.runtime
        .workspace(host_id)
        .map(|ws| ws.terminal(terminal_id).is_some())
        .unwrap_or(false)
}

pub fn target_exists(target: &MenuTarget, ctx: &MenuContext<'_>) -> bool {
    let active_demo_host = |host_id: &str| {
        ctx.demo && ctx.active_host == Some(host_id) && ctx.runtime.workspace(host_id).is_some()
    };
    match target {
        // M1-01：数据库已退出 1.0 产品界面。旧数据库分组/连接仍保留在配置里，
        // 但数据库分组、数据库空白区与数据库连接行不再产生任何可打开的菜单
        // 或可执行操作（即使上下文仍是旧的 Database 模式）。
        MenuTarget::Group {
            kind: GroupKind::Database,
            ..
        }
        | MenuTarget::TreeBlank {
            kind: GroupKind::Database,
        }
        | MenuTarget::DbConfigRow { .. } => false,
        MenuTarget::Group { kind, id } => ctx
            .config
            .group(id)
            .map(|g| g.kind == *kind)
            .unwrap_or(false),
        MenuTarget::TreeBlank { kind } => kind.mode() == ctx.active_mode,
        MenuTarget::SshHostRow { id } => ctx.config.host(id).is_some(),
        MenuTarget::TerminalTab {
            host_id,
            terminal_id,
        }
        | MenuTarget::TerminalBody {
            host_id,
            terminal_id,
        } => active_demo_host(host_id) && terminal_exists(host_id, terminal_id, ctx),
        MenuTarget::FileRow { host_id, path } => {
            active_demo_host(host_id)
                && ctx
                    .runtime
                    .workspace(host_id)
                    .map(|ws| ws.file_dir.as_str() != "")
                    .unwrap_or(false)
                && path.starts_with('/')
                && demo_path_exists(host_id, path)
        }
        MenuTarget::FileBlank { host_id, dir } => {
            active_demo_host(host_id)
                && ctx
                    .runtime
                    .workspace(host_id)
                    .map(|ws| ws.file_dir == *dir)
                    .unwrap_or(false)
                && demo::is_dir(host_id, dir)
        }
        MenuTarget::SystemHeader { host_id } => active_demo_host(host_id),
        MenuTarget::RealFileRow { host_id, path, .. } => {
            !ctx.demo && ctx.runtime.workspace(host_id).is_some() && path.starts_with('/')
        }
        MenuTarget::RealFileBlank { host_id } => {
            !ctx.demo && ctx.runtime.workspace(host_id).is_some()
        }
    }
}

/// Builds the menu for a target. Returns an empty list when the target is no
/// longer valid, which the UI treats as a closed menu.
pub fn build_menu(target: &MenuTarget, ctx: &MenuContext<'_>) -> Vec<MenuSection> {
    if !target_exists(target, ctx) {
        return Vec::new();
    }
    let copy_shortcut = match ctx.platform {
        Platform::WindowsLinux => "Ctrl+Shift+T",
        Platform::MacOs => "⌘T",
    };
    let close_shortcut = match ctx.platform {
        Platform::WindowsLinux => "Ctrl+Shift+W",
        Platform::MacOs => "⌘W",
    };
    let mut sections: Vec<MenuSection> = Vec::new();

    match target {
        MenuTarget::Group { kind, id } => {
            sections.push(vec![
                MenuEntry::item(
                    "新建子组…",
                    MenuAction::NewGroup {
                        kind: *kind,
                        parent_id: Some(id.clone()),
                    },
                ),
                match kind {
                    GroupKind::Ssh => MenuEntry::item(
                        "在此组新建 SSH 主机…",
                        MenuAction::AddSshHost {
                            group_id: Some(id.clone()),
                        },
                    ),
                    GroupKind::Database => MenuEntry::item(
                        "在此组新建数据库连接…",
                        MenuAction::AddDbConfig {
                            group_id: Some(id.clone()),
                        },
                    ),
                },
            ]);
            sections.push(vec![
                MenuEntry::item(
                    "重命名分组…",
                    MenuAction::RenameGroup {
                        kind: *kind,
                        id: id.clone(),
                    },
                ),
                MenuEntry::item(
                    "移至分组…",
                    MenuAction::MoveGroup {
                        kind: *kind,
                        id: id.clone(),
                    },
                ),
            ]);
            sections.push(vec![MenuEntry::danger(
                "删除分组…",
                MenuAction::DeleteGroup {
                    kind: *kind,
                    id: id.clone(),
                },
            )]);
        }
        MenuTarget::TreeBlank { kind } => {
            sections.push(match kind {
                GroupKind::Ssh => vec![
                    MenuEntry::item(
                        "新建分组…",
                        MenuAction::NewGroup {
                            kind: *kind,
                            parent_id: None,
                        },
                    ),
                    MenuEntry::item("添加 SSH 主机…", MenuAction::AddSshHost { group_id: None }),
                ],
                GroupKind::Database => vec![
                    MenuEntry::item(
                        "新建分组…",
                        MenuAction::NewGroup {
                            kind: *kind,
                            parent_id: None,
                        },
                    ),
                    MenuEntry::item(
                        "添加数据库连接…",
                        MenuAction::AddDbConfig { group_id: None },
                    ),
                ],
            });
        }
        MenuTarget::SshHostRow { id } => {
            let is_demo_host = ctx.demo && demo::host_info(id).is_some();
            sections.push(vec![
                MenuEntry::item(
                    if is_demo_host {
                        "打开演示工作区"
                    } else {
                        "查看主机配置"
                    },
                    MenuAction::OpenSshHost { id: id.clone() },
                ),
                MenuEntry::item("编辑主机配置…", MenuAction::EditSshHost { id: id.clone() }),
                MenuEntry::item("移至分组…", MenuAction::MoveSshHost { id: id.clone() }),
            ]);
            // Closes only the real SSH workspace opened for this captured
            // host id (if any); other hosts and the config record stay.
            sections.push(vec![MenuEntry::item(
                "关闭工作区",
                MenuAction::CloseWorkspace {
                    host_id: id.clone(),
                },
            )]);
            // Always present; the host-delete condition (demo host vs real host)
            // is attached by attach_target_conditions and decided by
            // ActionRegistry::evaluate, not by this local branch.
            sections.push(vec![MenuEntry::danger(
                "删除主机配置…",
                MenuAction::DeleteSshHost { id: id.clone() },
            )]);
        }
        MenuTarget::DbConfigRow { id } => {
            sections.push(vec![
                MenuEntry::item("编辑连接配置…", MenuAction::EditDbConfig { id: id.clone() }),
                MenuEntry::item("移至分组…", MenuAction::MoveDbConfig { id: id.clone() }),
            ]);
            sections.push(vec![MenuEntry::disabled(
                "连接（后续批次接入）",
                "B06 仅接通本地 SQLite：请在数据库详情页手动连接 SQLite 文件；其他引擎在 B07/B08 接入",
            )]);
        }
        MenuTarget::FileRow { host_id, path } => {
            if demo::is_dir(host_id, path) {
                sections.push(vec![
                    MenuEntry::item(
                        "打开目录",
                        MenuAction::OpenDirectory {
                            host_id: host_id.clone(),
                            path: path.clone(),
                        },
                    ),
                    MenuEntry::item(
                        "在此目录新开终端",
                        MenuAction::NewTerminalAtDir {
                            host_id: host_id.clone(),
                            dir: path.clone(),
                        },
                    ),
                    MenuEntry::item(
                        "复制路径",
                        MenuAction::CopyFilePath {
                            host_id: host_id.clone(),
                            path: path.clone(),
                        },
                    ),
                ]);
            } else {
                sections.push(vec![
                    MenuEntry::item(
                        "只读预览（演示）",
                        MenuAction::OpenFilePreview {
                            host_id: host_id.clone(),
                            path: path.clone(),
                        },
                    ),
                    MenuEntry::item(
                        "复制路径",
                        MenuAction::CopyFilePath {
                            host_id: host_id.clone(),
                            path: path.clone(),
                        },
                    ),
                ]);
            }
        }
        MenuTarget::FileBlank { host_id, dir } => {
            sections.push(vec![
                MenuEntry::item(
                    "在此目录新开终端",
                    MenuAction::NewTerminalAtDir {
                        host_id: host_id.clone(),
                        dir: dir.clone(),
                    },
                ),
                MenuEntry::item(
                    "刷新文件列表",
                    MenuAction::RefreshFiles {
                        host_id: host_id.clone(),
                    },
                ),
                MenuEntry::item(
                    if ctx.settings.show_hidden_files {
                        "不显示隐藏文件"
                    } else {
                        "显示隐藏文件"
                    },
                    MenuAction::ToggleHiddenFiles,
                ),
            ]);
        }
        MenuTarget::RealFileRow {
            host_id,
            name,
            path,
            kind,
        } => {
            let _ = name;
            match kind {
                SftpEntryKind::Directory => {
                    sections.push(vec![
                        MenuEntry::item(
                            "打开目录",
                            MenuAction::RealOpenDirectory {
                                host_id: host_id.clone(),
                                path: path.clone(),
                            },
                        ),
                        MenuEntry::item(
                            "下载…",
                            MenuAction::RealDownload {
                                host_id: host_id.clone(),
                                remote_path: path.clone(),
                            },
                        ),
                        MenuEntry::item(
                            "上传 / 覆盖…",
                            MenuAction::RealUploadHere {
                                host_id: host_id.clone(),
                            },
                        ),
                        MenuEntry::item(
                            "复制（远端）",
                            MenuAction::RealCopy {
                                host_id: host_id.clone(),
                                paths: vec![path.clone()],
                            },
                        ),
                        MenuEntry::item(
                            "剪切（远端）",
                            MenuAction::RealCut {
                                host_id: host_id.clone(),
                                paths: vec![path.clone()],
                            },
                        ),
                        MenuEntry::item(
                            "复制路径",
                            MenuAction::RealCopyPath {
                                host_id: host_id.clone(),
                                path: path.clone(),
                            },
                        ),
                        MenuEntry::item(
                            "重命名 / 移动…",
                            MenuAction::RealRenameOpen {
                                host_id: host_id.clone(),
                                path: path.clone(),
                            },
                        ),
                        MenuEntry::item(
                            "权限 / 删除…",
                            MenuAction::RealPermissionsOpen {
                                host_id: host_id.clone(),
                                path: path.clone(),
                            },
                        ),
                        MenuEntry::item(
                            "递归删除…",
                            MenuAction::RealDeleteOpen {
                                host_id: host_id.clone(),
                                path: path.clone(),
                                is_dir: true,
                            },
                        ),
                    ]);
                }
                SftpEntryKind::Symlink => {
                    sections.push(vec![
                        MenuEntry::disabled(
                            "打开符号链接",
                            "符号链接不跟随：这里只显示链接本身，不读取链接目标，也不执行写操作",
                        ),
                        // Same MenuActions as directory/file rows: the symlink
                        // condition is attached by attach_target_conditions and
                        // disabled through ActionRegistry::evaluate, not here.
                        MenuEntry::item(
                            "下载…",
                            MenuAction::RealDownload {
                                host_id: host_id.clone(),
                                remote_path: path.clone(),
                            },
                        ),
                        MenuEntry::item(
                            "上传 / 覆盖…",
                            MenuAction::RealUploadHere {
                                host_id: host_id.clone(),
                            },
                        ),
                        MenuEntry::item(
                            "复制（远端）",
                            MenuAction::RealCopy {
                                host_id: host_id.clone(),
                                paths: vec![path.clone()],
                            },
                        ),
                        MenuEntry::item(
                            "剪切（远端）",
                            MenuAction::RealCut {
                                host_id: host_id.clone(),
                                paths: vec![path.clone()],
                            },
                        ),
                        MenuEntry::item(
                            "复制路径",
                            MenuAction::RealCopyPath {
                                host_id: host_id.clone(),
                                path: path.clone(),
                            },
                        ),
                        MenuEntry::item(
                            "重命名 / 移动…",
                            MenuAction::RealRenameOpen {
                                host_id: host_id.clone(),
                                path: path.clone(),
                            },
                        ),
                        MenuEntry::item(
                            "权限 / 删除…",
                            MenuAction::RealPermissionsOpen {
                                host_id: host_id.clone(),
                                path: path.clone(),
                            },
                        ),
                    ]);
                }
                _ => {
                    sections.push(vec![
                        MenuEntry::item(
                            "打开 / 预览文件",
                            MenuAction::RealEditOpen {
                                host_id: host_id.clone(),
                                path: path.clone(),
                            },
                        ),
                        MenuEntry::item(
                            "下载…",
                            MenuAction::RealDownload {
                                host_id: host_id.clone(),
                                remote_path: path.clone(),
                            },
                        ),
                        MenuEntry::item(
                            "上传 / 覆盖…",
                            MenuAction::RealUploadHere {
                                host_id: host_id.clone(),
                            },
                        ),
                        MenuEntry::item(
                            "复制（远端）",
                            MenuAction::RealCopy {
                                host_id: host_id.clone(),
                                paths: vec![path.clone()],
                            },
                        ),
                        MenuEntry::item(
                            "剪切（远端）",
                            MenuAction::RealCut {
                                host_id: host_id.clone(),
                                paths: vec![path.clone()],
                            },
                        ),
                        MenuEntry::item(
                            "复制路径",
                            MenuAction::RealCopyPath {
                                host_id: host_id.clone(),
                                path: path.clone(),
                            },
                        ),
                        MenuEntry::item(
                            "重命名 / 移动…",
                            MenuAction::RealRenameOpen {
                                host_id: host_id.clone(),
                                path: path.clone(),
                            },
                        ),
                        MenuEntry::item(
                            "权限 / 删除…",
                            MenuAction::RealPermissionsOpen {
                                host_id: host_id.clone(),
                                path: path.clone(),
                            },
                        ),
                        MenuEntry::item(
                            "删除…",
                            MenuAction::RealDeleteOpen {
                                host_id: host_id.clone(),
                                path: path.clone(),
                                is_dir: false,
                            },
                        ),
                        MenuEntry::disabled(
                            "版本比较 / 三方合并",
                            "当前版本不提供文本比较、三方合并与版本控制。",
                        ),
                    ]);
                }
            }
        }
        MenuTarget::RealFileBlank { host_id } => {
            sections.push(vec![
                MenuEntry::item(
                    "刷新文件列表",
                    MenuAction::RealRefreshFiles {
                        host_id: host_id.clone(),
                    },
                ),
                MenuEntry::item(
                    if ctx.settings.show_hidden_files {
                        "不显示隐藏文件"
                    } else {
                        "显示隐藏文件"
                    },
                    MenuAction::ToggleHiddenFiles,
                ),
            ]);
            sections.push(vec![
                MenuEntry::item(
                    "上传文件…",
                    MenuAction::RealUploadHere {
                        host_id: host_id.clone(),
                    },
                ),
                MenuEntry::item(
                    "上传目录…",
                    MenuAction::RealUploadHere {
                        host_id: host_id.clone(),
                    },
                ),
                // Clipboard emptiness is a target condition attached below;
                // ActionRegistry::evaluate decides whether this entry is enabled.
                MenuEntry::item(
                    "粘贴到此处",
                    MenuAction::RealPaste {
                        host_id: host_id.clone(),
                    },
                ),
            ]);
            sections.push(vec![
                MenuEntry::item(
                    "新建目录…",
                    MenuAction::RealMkdirOpen {
                        host_id: host_id.clone(),
                    },
                ),
                MenuEntry::item(
                    "新建文件…",
                    MenuAction::RealCreateFileOpen {
                        host_id: host_id.clone(),
                    },
                ),
            ]);
        }
        MenuTarget::TerminalTab {
            host_id,
            terminal_id,
        } => {
            sections.push(vec![
                MenuEntry::item_with_shortcut(
                    "复制终端",
                    MenuAction::CopyTerminal {
                        host_id: host_id.clone(),
                    },
                    copy_shortcut,
                ),
                MenuEntry::item(
                    "重命名页签…",
                    MenuAction::RenameTerminal {
                        host_id: host_id.clone(),
                        terminal_id: terminal_id.clone(),
                    },
                ),
            ]);
            let close_section = vec![
                MenuEntry::item_with_shortcut(
                    "关闭当前页",
                    MenuAction::CloseTerminal {
                        host_id: host_id.clone(),
                        terminal_id: terminal_id.clone(),
                    },
                    close_shortcut,
                ),
                // "no other tabs" is a target condition attached below; the
                // registry gate decides whether this entry is enabled.
                MenuEntry::item(
                    "关闭其他页签",
                    MenuAction::CloseOtherTerminals {
                        host_id: host_id.clone(),
                        keep_id: terminal_id.clone(),
                    },
                ),
            ];
            sections.push(close_section);
        }
        MenuTarget::TerminalBody {
            host_id,
            terminal_id,
        } => {
            sections.push(vec![
                MenuEntry::disabled(
                    "复制文本",
                    "演示终端不支持文本选择；真实终端聚焦时按 Ctrl+Shift+C 复制所选文本",
                ),
                MenuEntry::disabled(
                    "粘贴",
                    "演示终端不接受粘贴；真实终端聚焦时按 Ctrl+Shift+V 粘贴剪贴板内容",
                ),
                MenuEntry::disabled("查找", "终端查找当前未实现"),
                MenuEntry::item(
                    "清屏",
                    MenuAction::ClearTerminal {
                        host_id: host_id.clone(),
                        terminal_id: terminal_id.clone(),
                    },
                ),
            ]);
            sections.push(vec![
                MenuEntry::item_with_shortcut(
                    "复制终端",
                    MenuAction::CopyTerminal {
                        host_id: host_id.clone(),
                    },
                    copy_shortcut,
                ),
                MenuEntry::item(
                    "重命名页签…",
                    MenuAction::RenameTerminal {
                        host_id: host_id.clone(),
                        terminal_id: terminal_id.clone(),
                    },
                ),
                MenuEntry::item(
                    "模拟重连（演示）",
                    MenuAction::SimulateReconnect {
                        host_id: host_id.clone(),
                    },
                ),
            ]);
            sections.push(vec![MenuEntry::item(
                "恢复此主机默认布局",
                MenuAction::ResetLayoutForHost {
                    host_id: host_id.clone(),
                },
            )]);
        }
        MenuTarget::SystemHeader { host_id } => {
            sections.push(vec![MenuEntry::item(
                "恢复此主机默认布局",
                MenuAction::ResetLayoutForHost {
                    host_id: host_id.clone(),
                },
            )]);
        }
    }

    attach_target_conditions(&mut sections, target, ctx);
    apply_registered_action_gates(&mut sections, ctx);
    sections
}

/// Apply the M1-07 registry gate to every menu entry whose [`MenuAction`] maps
/// to a registered application action (`MenuAction::action_id`). Permission,
/// confirmation, IME, trigger-support and unknown-action decisions come only
/// from [`ActionRegistry::evaluate`]. Target-dependent availability (for
/// example "no other tabs", "remote clipboard empty" or a symlink-only
/// restriction) is supplied as `MenuEntry::target_conditions` and required by
/// the matching `ActionDefinition`; the same evaluate call decides that gate.
/// Only menu-level target existence (an invalid target yields no menu at all)
/// and genuinely unimplemented placeholders stay outside the registry.
/// An entry stopped by the registry gate is made inert (no action) and carries
/// the user-facing reason, matching the existing menu contract.
/// Attach the target facts required by the registered menu actions. The menu
/// target and runtime state (directory/file/symlink, demo vs real host, other
/// tabs, remote clipboard) are read here once as condition facts; this function
/// never sets `enabled`. The following registry gate merges them into
/// `ActionContext` and lets `ActionRegistry::evaluate` decide availability.
fn attach_target_conditions(
    sections: &mut [MenuSection],
    target: &MenuTarget,
    ctx: &MenuContext<'_>,
) {
    for entry in sections.iter_mut().flatten() {
        let Some(action) = entry.action.as_ref() else {
            continue;
        };
        if let Some(condition) = action_target_condition(action, target, ctx) {
            entry.target_conditions.push(condition);
        }
    }
}

/// Returns the target condition fact (if any) required by this action for this
/// captured target. Shared by `build_menu` and the click-time dispatch context
/// rebuild so the enabled evaluation and the executed dispatch see the same
/// fact.
fn action_target_condition(
    action: &MenuAction,
    target: &MenuTarget,
    ctx: &MenuContext<'_>,
) -> Option<ActionCondition> {
    let condition = match action {
        MenuAction::CloseOtherTerminals { host_id, .. } => {
            let term_count = ctx
                .runtime
                .workspace(host_id)
                .map(|ws| ws.terminals.len())
                .unwrap_or(0);
            if term_count > 1 {
                met_condition(menu_condition_ids::CLOSE_OTHER_TABS_AVAILABLE)
            } else {
                unmet_condition(
                    menu_condition_ids::CLOSE_OTHER_TABS_AVAILABLE,
                    "没有其他页签",
                )
            }
        }
        MenuAction::RealPaste { .. } => {
            if ctx.has_remote_clipboard {
                met_condition(menu_condition_ids::REMOTE_CLIPBOARD_PRESENT)
            } else {
                unmet_condition(
                    menu_condition_ids::REMOTE_CLIPBOARD_PRESENT,
                    "远端剪贴板为空：先在文件菜单中复制或剪切条目",
                )
            }
        }
        MenuAction::DeleteSshHost { id } => {
            let is_demo_host = ctx.demo && demo::host_info(id).is_some();
            if is_demo_host {
                unmet_condition(
                    menu_condition_ids::HOST_DELETE_AVAILABLE,
                    "演示主机配置不可删除",
                )
            } else {
                met_condition(menu_condition_ids::HOST_DELETE_AVAILABLE)
            }
        }
        MenuAction::RealDownload { .. } => sftp_condition(
            target,
            menu_condition_ids::SFTP_DOWNLOAD_SAFE,
            "符号链接不跟随：请直接打开目标文件下载，不读取链接目标",
        ),
        MenuAction::RealUploadHere { .. } => sftp_condition(
            target,
            menu_condition_ids::SFTP_UPLOAD_SAFE,
            "符号链接不跟随：不能用上传覆盖链接目标",
        ),
        MenuAction::RealCopy { .. } => sftp_condition(
            target,
            menu_condition_ids::SFTP_COPY_SAFE,
            "符号链接不跟随：不能复制或解引用链接目标",
        ),
        MenuAction::RealCut { .. } => sftp_condition(
            target,
            menu_condition_ids::SFTP_CUT_SAFE,
            "符号链接不跟随：不能剪切或解引用链接目标",
        ),
        MenuAction::RealRenameOpen { .. } => sftp_condition(
            target,
            menu_condition_ids::SFTP_RENAME_SAFE,
            "符号链接不跟随：不对链接本身重命名或移动",
        ),
        MenuAction::RealPermissionsOpen { .. } => sftp_condition(
            target,
            menu_condition_ids::SFTP_PERMISSIONS_SAFE,
            "符号链接不跟随：不改链接目标权限；删除链接请在确认框操作",
        ),
        _ => return None,
    };
    Some(condition)
}

/// Rebuild the target facts for one menu action at click time, using the same
/// rule as `build_menu`'s entries. The menu adapter calls this with the target
/// captured in `OpenMenu` so dispatch uses the identical `ActionContext`.
pub fn target_conditions_for_action(
    action: &MenuAction,
    target: &MenuTarget,
    ctx: &MenuContext<'_>,
) -> Vec<ActionCondition> {
    action_target_condition(action, target, ctx)
        .into_iter()
        .collect()
}

/// SFTP operations are available for real directory/file targets; a symlink
/// row only carries the condition-failed facts (never followed or written).
fn sftp_condition(target: &MenuTarget, condition: &str, reason: &str) -> ActionCondition {
    if matches!(
        target,
        MenuTarget::RealFileRow {
            kind: SftpEntryKind::Symlink,
            ..
        }
    ) {
        unmet_condition(condition, reason)
    } else {
        met_condition(condition)
    }
}

fn apply_registered_action_gates(sections: &mut [MenuSection], ctx: &MenuContext<'_>) {
    for entry in sections.iter_mut().flatten() {
        let Some(action) = entry.action.as_ref() else {
            continue;
        };
        let Some(action_id) = action.action_id() else {
            continue;
        };
        let Some(registry) = ctx.action_registry else {
            disable_registered_entry(
                entry,
                "动作注册表未接入，无法判定该菜单动作是否可用".to_string(),
            );
            continue;
        };
        let mut entry_context = ctx.action_context.clone();
        for condition in &entry.target_conditions {
            entry_context = entry_context.with_condition(condition.clone());
        }
        let evaluation = registry.evaluate(&action_id, ActionTrigger::Menu, &entry_context);
        match evaluation.gate {
            ActionGate::Ready => {}
            ActionGate::ConfirmationRequired => disable_registered_entry(
                entry,
                "该动作需要确认，但确认对话框尚未接入；本次不可执行".to_string(),
            ),
            ActionGate::UnknownAction => {
                disable_registered_entry(entry, "该动作尚未注册，不能从菜单执行".to_string())
            }
            ActionGate::TriggerNotSupported { .. } => {
                disable_registered_entry(entry, "该动作不支持菜单入口".to_string())
            }
            ActionGate::ImeComposing => {
                disable_registered_entry(entry, "输入法组词中，暂不触发动作".to_string())
            }
            ActionGate::PermissionDenied { missing } => {
                let missing = missing
                    .iter()
                    .map(|permission| permission.as_str())
                    .collect::<Vec<_>>()
                    .join("、");
                disable_registered_entry(entry, format!("权限不足：缺少 {missing}"));
            }
            ActionGate::Unavailable { reason } => disable_registered_entry(entry, reason),
        }
    }
}

fn disable_registered_entry(entry: &mut MenuEntry, reason: String) {
    entry.enabled = false;
    entry.action = None;
    entry.reason = Some(reason);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::*;
    use crate::workspace::{Runtime, WorkspaceSeed};

    fn fixture() -> (ConfigState, Runtime, Settings) {
        let mut config = ConfigState::default();
        let ssh_group = config.add_group(GroupKind::Ssh, "测试环境", None).unwrap();
        let db_group = config
            .add_group(GroupKind::Database, "业务库", None)
            .unwrap();
        let host_id = DEMO_HOST_A_ID.to_string();
        let mut host = config
            .add_ssh_host(SshHostDraft {
                name: DEMO_HOST_A_NAME.into(),
                address: DEMO_HOST_A_ADDRESS.into(),
                port: 22,
                username: DEMO_HOST_A_USER.into(),
                env: EnvTag::Test,
                group_id: Some(ssh_group.id.clone()),
            })
            .unwrap();
        // Use the demo host id so demo file lookups and runtime workspace line up.
        config.ssh_hosts.clear();
        host.id = host_id.clone();
        host.group_id = Some(ssh_group.id);
        config.ssh_hosts.push(host);
        config
            .add_db_config(DbConfigDraft {
                name: "orders".into(),
                engine: DbEngine::PostgreSql,
                host: "db.internal".into(),
                port: Some(5432),
                username: "app".into(),
                database: "orders".into(),
                group_id: Some(db_group.id),
            })
            .unwrap();
        let mut runtime = Runtime::new();
        runtime.ensure_demo_workspace(DEMO_HOST_B_ID);
        runtime.open_workspace(WorkspaceSeed {
            host_id,
            home_dir: "/srv/orders".into(),
            username: "dev".into(),
            hostname: "api-01".into(),
            banner: demo::banner(DEMO_HOST_A_ID),
        });
        (config, runtime, Settings::default())
    }

    fn ctx<'a>(
        config: &'a ConfigState,
        runtime: &'a Runtime,
        settings: &'a Settings,
        mode: Mode,
        host: Option<&'a str>,
    ) -> MenuContext<'a> {
        MenuContext {
            active_mode: mode,
            active_host: host,
            demo: true,
            config,
            runtime,
            settings,
            platform: Platform::WindowsLinux,
            has_remote_clipboard: false,
            action_registry: None,
            action_context: ActionContext::default(),
        }
    }

    fn labels(sections: &[MenuSection]) -> Vec<&str> {
        sections
            .iter()
            .flatten()
            .map(|e| e.label.as_str())
            .collect()
    }

    fn actions(sections: &[MenuSection]) -> Vec<&MenuAction> {
        sections
            .iter()
            .flatten()
            .filter_map(|e| e.action.as_ref())
            .collect()
    }

    #[test]
    fn menus_differ_by_target_and_match_objects() {
        let (config, runtime, settings) = fixture();
        let c = ctx(
            &config,
            &runtime,
            &settings,
            Mode::Ssh,
            Some(DEMO_HOST_A_ID),
        );
        let ssh_group = config.groups_of(GroupKind::Ssh)[0];
        let group_menu = build_menu(
            &MenuTarget::Group {
                kind: GroupKind::Ssh,
                id: ssh_group.id.clone(),
            },
            &c,
        );
        let gl = labels(&group_menu);
        assert!(gl.contains(&"新建子组…"));
        assert!(gl.contains(&"重命名分组…"));
        assert!(gl.contains(&"移至分组…"));
        assert!(gl.contains(&"删除分组…"));
        assert!(gl.contains(&"在此组新建 SSH 主机…"));
        assert!(
            gl.iter().all(|l| !l.contains("数据库")),
            "SSH group menu must not offer database add"
        );

        // M1-01：数据库入口已退出 1.0 产品界面。数据库分组、数据库空白区与
        // 数据库连接行不再有菜单；旧 Database 模式上下文下同样为空。
        let c_db = ctx(&config, &runtime, &settings, Mode::Database, None);
        let db_group = config.groups_of(GroupKind::Database)[0].clone();
        let db_config_id = config.db_configs[0].id.clone();
        let db_targets = [
            MenuTarget::Group {
                kind: GroupKind::Database,
                id: db_group.id,
            },
            MenuTarget::TreeBlank {
                kind: GroupKind::Database,
            },
            MenuTarget::DbConfigRow { id: db_config_id },
        ];
        for target in &db_targets {
            assert!(
                !target_exists(target, &c_db),
                "database target must be withdrawn: {target:?}"
            );
            assert!(build_menu(target, &c_db).is_empty());
            assert!(build_menu(target, &c).is_empty());
        }
        let ssh_blank_menu = build_menu(
            &MenuTarget::TreeBlank {
                kind: GroupKind::Ssh,
            },
            &c,
        );
        let ssh_blank = labels(&ssh_blank_menu);
        assert!(ssh_blank.contains(&"新建分组…"));
        assert!(ssh_blank.contains(&"添加 SSH 主机…"));
        assert!(ssh_blank.iter().all(|l| !l.contains("数据库")));

        let file_menu = build_menu(
            &MenuTarget::FileRow {
                host_id: DEMO_HOST_A_ID.into(),
                path: "/srv/orders/app.toml".into(),
            },
            &c,
        );
        let fl = labels(&file_menu);
        assert!(fl.contains(&"只读预览（演示）"));
        assert!(fl.contains(&"复制路径"));
        // M1-T20：演示文件菜单不再列旧 B04 占位；SFTP 下载/上传/删除等入口只在真实主机菜单提供。
        assert_eq!(
            fl.len(),
            2,
            "demo file row keeps only real preview/copy actions: {fl:?}"
        );
        assert!(fl.iter().all(|l| !l.contains("B0") && !l.contains("接入")));
        assert!(fl
            .iter()
            .all(|l| !l.contains("删除") && !l.contains("上传") && !l.contains("下载")));
        // Paste must not be offered on a file row.
        assert!(fl.iter().all(|l| !l.contains("粘贴")));

        let dir_menu = build_menu(
            &MenuTarget::FileRow {
                host_id: DEMO_HOST_A_ID.into(),
                path: "/srv/orders/config".into(),
            },
            &c,
        );
        let dl = labels(&dir_menu);
        assert!(dl.contains(&"在此目录新开终端"));
        assert!(dl.contains(&"打开目录"));

        let file_blank = build_menu(
            &MenuTarget::FileBlank {
                host_id: DEMO_HOST_A_ID.into(),
                dir: "/srv/orders".into(),
            },
            &c,
        );
        let fbl = labels(&file_blank);
        assert!(fbl.contains(&"在此目录新开终端"));
        assert!(fbl.contains(&"显示隐藏文件"));
        assert_eq!(
            fbl.len(),
            3,
            "demo blank menu keeps only real demo actions: {fbl:?}"
        );
        assert!(fbl.iter().all(|l| !l.contains("B0") && !l.contains("接入")));
        assert!(fbl
            .iter()
            .all(|l| !l.contains("上传") && !l.contains("新建")));

        let ws = runtime.workspace(DEMO_HOST_A_ID).unwrap();
        let term_id = ws.terminals[0].id.clone();
        let tab_menu = build_menu(
            &MenuTarget::TerminalTab {
                host_id: DEMO_HOST_A_ID.into(),
                terminal_id: term_id.clone(),
            },
            &c,
        );
        let tl = labels(&tab_menu);
        assert!(tl.contains(&"复制终端"));
        assert!(tl.contains(&"重命名页签…"));
        assert!(tl.contains(&"关闭当前页"));
        // Only one terminal exists, so "关闭其他页签" is shown but disabled.
        assert!(tl.iter().any(|l| l.starts_with("关闭其他页签")));

        let body_menu = build_menu(
            &MenuTarget::TerminalBody {
                host_id: DEMO_HOST_A_ID.into(),
                terminal_id: term_id.clone(),
            },
            &c,
        );
        let body_l = labels(&body_menu);
        assert!(body_l.contains(&"清屏"));
        assert!(body_l.contains(&"复制终端"));
        assert!(body_l.contains(&"模拟重连（演示）"));
        let paste = body_menu
            .iter()
            .flatten()
            .find(|e| e.label.starts_with("粘贴"))
            .unwrap();
        assert!(!paste.enabled && paste.action.is_none());
    }

    #[test]
    fn database_menus_are_withdrawn_but_old_db_config_data_stays_in_memory() {
        let (config, runtime, settings) = fixture();
        let before = config.clone();
        let db_group = config.groups_of(GroupKind::Database)[0].clone();
        let db = config.db_configs[0].clone();
        let ssh = ctx(
            &config,
            &runtime,
            &settings,
            Mode::Ssh,
            Some(DEMO_HOST_A_ID),
        );
        let c_db = ctx(&config, &runtime, &settings, Mode::Database, None);
        let targets = [
            MenuTarget::Group {
                kind: GroupKind::Database,
                id: db_group.id.clone(),
            },
            MenuTarget::TreeBlank {
                kind: GroupKind::Database,
            },
            MenuTarget::DbConfigRow { id: db.id.clone() },
        ];
        for target in &targets {
            for c in [&ssh, &c_db] {
                assert!(
                    !target_exists(target, c),
                    "database target must not resolve: {target:?}"
                );
                assert!(build_menu(target, c).is_empty());
                let captured = OpenMenu::capture(target.clone(), [12.0, 34.0], c);
                assert!(!captured.is_valid(c));
            }
        }
        // The retained SSH menu surface is intact and never mixes database actions.
        let ssh_home_menu = build_menu(
            &MenuTarget::TreeBlank {
                kind: GroupKind::Ssh,
            },
            &ssh,
        );
        let ssh_home = labels(&ssh_home_menu);
        assert!(ssh_home.contains(&"新建分组…"));
        assert!(ssh_home.contains(&"添加 SSH 主机…"));
        assert!(ssh_home.iter().all(|l| !l.contains("数据库")));
        let ssh_group = config.groups_of(GroupKind::Ssh)[0].clone();
        let ssh_group_menu = build_menu(
            &MenuTarget::Group {
                kind: GroupKind::Ssh,
                id: ssh_group.id.clone(),
            },
            &ssh,
        );
        let database_actions = actions(&ssh_group_menu)
            .into_iter()
            .filter(|a| {
                matches!(
                    **a,
                    MenuAction::AddDbConfig { .. }
                        | MenuAction::EditDbConfig { .. }
                        | MenuAction::MoveDbConfig { .. }
                )
            })
            .count();
        assert_eq!(database_actions, 0);
        // Building/filtering menus is read-only: the old database config remains
        // in memory, including its group and connection fields.
        assert_eq!(config, before);
        assert_eq!(config.db_configs.len(), 1);
        assert_eq!(config.db_configs[0], db);
        assert_eq!(config.group(&db_group.id), Some(&db_group));
    }

    #[test]
    fn right_click_only_captures_and_never_mutates_state() {
        let (config, runtime, settings) = fixture();
        let c = ctx(
            &config,
            &runtime,
            &settings,
            Mode::Ssh,
            Some(DEMO_HOST_A_ID),
        );
        let ws_before = runtime.workspace(DEMO_HOST_A_ID).unwrap().clone();
        let config_before = config.clone();
        let term_id = runtime.workspace(DEMO_HOST_A_ID).unwrap().terminals[0]
            .id
            .clone();
        let targets = vec![
            MenuTarget::Group {
                kind: GroupKind::Ssh,
                id: config.groups_of(GroupKind::Ssh)[0].id.clone(),
            },
            MenuTarget::TreeBlank {
                kind: GroupKind::Ssh,
            },
            MenuTarget::FileRow {
                host_id: DEMO_HOST_A_ID.into(),
                path: "/srv/orders/app.toml".into(),
            },
            MenuTarget::FileBlank {
                host_id: DEMO_HOST_A_ID.into(),
                dir: "/srv/orders".into(),
            },
            MenuTarget::TerminalTab {
                host_id: DEMO_HOST_A_ID.into(),
                terminal_id: term_id.clone(),
            },
            MenuTarget::TerminalBody {
                host_id: DEMO_HOST_A_ID.into(),
                terminal_id: term_id,
            },
        ];
        for target in targets {
            let opened = OpenMenu::capture(target.clone(), [100.0, 100.0], &c);
            assert!(
                opened.is_valid(&c),
                "captured menu should be valid for {target:?}"
            );
            let sections = build_menu(&opened.target, &c);
            assert!(!sections.is_empty());
            // Nothing is executed by capturing or by building the menu descriptions.
            let _ = actions(&sections);
        }
        assert_eq!(config, config_before);
        assert_eq!(runtime.workspace(DEMO_HOST_A_ID).unwrap(), &ws_before);
        // Disabled entries carry no action, so clicking them cannot execute anything.
        for target in [
            MenuTarget::TerminalBody {
                host_id: DEMO_HOST_A_ID.into(),
                terminal_id: ws_before.terminals[0].id.clone(),
            },
            MenuTarget::FileRow {
                host_id: DEMO_HOST_A_ID.into(),
                path: "/srv/orders/app.toml".into(),
            },
        ] {
            for entry in build_menu(&target, &c).iter().flatten() {
                if !entry.enabled {
                    assert!(
                        entry.action.is_none(),
                        "disabled entry {} must not have an action",
                        entry.label
                    );
                    assert!(entry.reason.is_some());
                } else {
                    assert!(entry.action.is_some());
                }
            }
        }
    }

    #[test]
    fn invalid_targets_or_scope_changes_invalidate_the_captured_menu() {
        let (config, runtime, settings) = fixture();
        let c_ssh = ctx(
            &config,
            &runtime,
            &settings,
            Mode::Ssh,
            Some(DEMO_HOST_A_ID),
        );
        let term_id = runtime.workspace(DEMO_HOST_A_ID).unwrap().terminals[0]
            .id
            .clone();
        let target = MenuTarget::TerminalBody {
            host_id: DEMO_HOST_A_ID.into(),
            terminal_id: term_id.clone(),
        };
        let opened = OpenMenu::capture(target.clone(), [10.0, 20.0], &c_ssh);
        assert!(opened.is_valid(&c_ssh));

        // Switching the active host to B invalidates the A menu even though the target still exists.
        let c_b = ctx(
            &config,
            &runtime,
            &settings,
            Mode::Ssh,
            Some(DEMO_HOST_B_ID),
        );
        assert!(!opened.is_valid(&c_b));
        // Switching to the database module also invalidates it.
        let c_db = ctx(
            &config,
            &runtime,
            &settings,
            Mode::Database,
            Some(DEMO_HOST_A_ID),
        );
        assert!(!opened.is_valid(&c_db));
        // A nonexistent target is never valid.
        let stale_target = MenuTarget::TerminalTab {
            host_id: DEMO_HOST_A_ID.into(),
            terminal_id: "term-missing".into(),
        };
        let stale = OpenMenu::capture(stale_target, [0.0, 0.0], &c_ssh);
        assert!(!stale.is_valid(&c_ssh));
        assert!(build_menu(&stale.target, &c_ssh).is_empty());

        // Removing a group or terminal invalidates a menu captured earlier.
        let group_id = config.groups_of(GroupKind::Ssh)[0].id.clone();
        let group_menu = OpenMenu::capture(
            MenuTarget::Group {
                kind: GroupKind::Ssh,
                id: group_id.clone(),
            },
            [0.0, 0.0],
            &c_ssh,
        );
        let mut changed = config.clone();
        changed.delete_group(GroupKind::Ssh, &group_id).unwrap();
        let c_changed = ctx(
            &changed,
            &runtime,
            &settings,
            Mode::Ssh,
            Some(DEMO_HOST_A_ID),
        );
        assert!(!group_menu.is_valid(&c_changed));

        // A reconnect bumps the generation and invalidates terminal menus opened in the old generation.
        let mut runtime2 = runtime.clone();
        let gen_menu = OpenMenu::capture(
            target.clone(),
            [0.0, 0.0],
            &ctx(
                &config,
                &runtime2,
                &settings,
                Mode::Ssh,
                Some(DEMO_HOST_A_ID),
            ),
        );
        runtime2.simulate_reconnect(DEMO_HOST_A_ID);
        let c_after = ctx(
            &config,
            &runtime2,
            &settings,
            Mode::Ssh,
            Some(DEMO_HOST_A_ID),
        );
        assert!(
            target_exists(&target, &c_after),
            "terminal still exists after reconnect"
        );
        assert!(
            !gen_menu.is_valid(&c_after),
            "old-generation menu must be invalid"
        );

        // Closing the terminal invalidates its tab/body menu.
        let mut runtime3 = runtime.clone();
        let menu_before_close = OpenMenu::capture(
            target.clone(),
            [0.0, 0.0],
            &ctx(
                &config,
                &runtime3,
                &settings,
                Mode::Ssh,
                Some(DEMO_HOST_A_ID),
            ),
        );
        runtime3.close_terminal(DEMO_HOST_A_ID, &term_id);
        let c_closed = ctx(
            &config,
            &runtime3,
            &settings,
            Mode::Ssh,
            Some(DEMO_HOST_A_ID),
        );
        assert!(!menu_before_close.is_valid(&c_closed));
        assert!(build_menu(&target, &c_closed).is_empty());
    }

    #[test]
    fn platform_shortcut_hints_in_menus_follow_the_platform() {
        let (config, runtime, settings) = fixture();
        let term_id = runtime.workspace(DEMO_HOST_A_ID).unwrap().terminals[0]
            .id
            .clone();
        let mut c = ctx(
            &config,
            &runtime,
            &settings,
            Mode::Ssh,
            Some(DEMO_HOST_A_ID),
        );
        let target = MenuTarget::TerminalBody {
            host_id: DEMO_HOST_A_ID.into(),
            terminal_id: term_id,
        };
        let win_menu = build_menu(&target, &c);
        let win_copy = win_menu
            .iter()
            .flatten()
            .find(|e| e.label == "复制终端")
            .unwrap();
        assert_eq!(win_copy.shortcut.as_deref(), Some("Ctrl+Shift+T"));
        c.platform = Platform::MacOs;
        let mac_menu = build_menu(&target, &c);
        let mac_copy = mac_menu
            .iter()
            .flatten()
            .find(|e| e.label == "复制终端")
            .unwrap();
        assert_eq!(mac_copy.shortcut.as_deref(), Some("⌘T"));
    }
}
