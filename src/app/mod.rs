//! Desktop application shell: state, update loop, action routing and overlays.

mod chrome;
mod database;
mod database_workspace;
mod dialogs;
mod files;
pub mod icons;
mod overlays;
#[cfg(test)]
mod r2_tests;
mod real_monitor;
mod real_ops;
mod real_sftp;
mod real_ssh;
mod real_transfer;
pub mod recovery;
#[cfg(debug_assertions)]
mod selftest;
mod settings_ui;
mod ssh;
mod system;
mod terminal;
mod tree;
pub mod widgets;

use self::database_workspace::DatabaseUi;
use self::dialogs::*;
use self::real_ssh::RealSshUi;
use crate::cli::{self, CliAction, CliOptions, RunConfig};
use crate::config::{
    config_changes, ConfigError, ConfigState, ConfigTarget, GroupDeleteReport, GroupDeleteScope,
    HostDeleteReport, HostDeleteScope,
};
use crate::demo;
use crate::layout::{self, Side};
use crate::m1::actions::{
    ActionCondition, ActionConditionId, ActionContext, ActionDefinition, ActionId,
    ActionInvocation, ActionOutcome, ActionOutput, ActionRegistry, ActionResult, ActionResultKind,
    ActionTrigger, ActionTriggers, ShortcutChord,
};
use crate::m1::data_protection::DataProtectionError;
use crate::m1::errors::{
    sanitize_text, AppError, ConfirmationGate, ErrorCategory, ErrorPresentation, SubmissionGate,
};
use crate::m1::secret_audit::{sanitize_error_text, sanitize_log_text};
use crate::m1::settings::{
    RestoreDefaultsPrompt, SettingsDismissReason, SettingsDraft, SettingsSaveFailure,
    SettingsSavedEvent, SettingsSnapshot, ShortcutsSettings,
};
use crate::menu::{target_conditions_for_action, MenuAction, MenuContext, MenuTarget, OpenMenu};
use crate::model::*;
use crate::shortcuts::{
    self, action_ids, default_shortcut_settings, ClipboardEventKind, FocusRegion, Key, KeyInput,
    Platform, ShortcutAction,
};
use crate::store::{Profile, Store, StoreError};
use crate::theme::{self, FontInstall, Palette};
use crate::workspace::Runtime;
use eframe::CreationContext;
use egui::{Context, Rect};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// M1-01：数据库产品入口已退出 1.0 界面。旧数据库配置数据与 `Mode::Database`
/// 内部实现继续只读保留；任何一级导航、模式切换、树、菜单或快捷键都不得
/// 再进入数据库界面或修改数据库配置。
pub(super) const DATABASE_ENTRY_ENABLED: bool = false;

// The viewport and the toolbar share the same embedded, straight-alpha PNG.
static APP_ICON: LazyLock<Arc<egui::IconData>> = LazyLock::new(|| {
    Arc::new(
        eframe::icon_data::from_png_bytes(include_bytes!("../../assets/termpier.png"))
            .expect("invalid embedded TermPier icon"),
    )
});

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NoticeKind {
    Info,
    Success,
    Warn,
}

/// 设置窗口内“恢复默认设置”的瞬态结果提示。它既不是配置字段，也不进入
/// SettingsDraft；窗口取消/Esc/关闭或保存成功后统一清空。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum RestoreDefaultsFeedback {
    /// 已由真实 SettingsDraft 确认并写入草稿；只有 requires_save 时仍需保存。
    Restored { requires_save: bool },
    /// 确认令牌被确认前的编辑/保存等操作作废；未写入草稿。
    Stale {
        requested_at: u64,
        current_revision: u64,
    },
    /// 令牌不属于当前草稿（只可能在会话错配时出现）；未写入草稿。
    DifferentDraft,
}

#[derive(Clone, Debug)]
pub(super) struct Notice {
    pub text: String,
    pub kind: NoticeKind,
    pub expires_at: Instant,
    /// Classified error behind a warning notice, when one exists.
    pub error: Option<AppError>,
}

/// Map a real local-store error to the shared M1 error taxonomy. Store I/O and
/// SQLite failures have no dedicated local-storage category yet; they stay
/// generic operation failures and keep their sanitized detail for diagnosis.
pub fn classify_store_error(error: &StoreError) -> ErrorCategory {
    match error {
        StoreError::Conflict { .. } => ErrorCategory::TargetConflict,
        StoreError::SchemaTooNew(_) => ErrorCategory::UnsupportedCapability,
        StoreError::Data(_) | StoreError::Json(_) => ErrorCategory::ConfigError,
        StoreError::Sqlite(source) => match source {
            rusqlite::Error::SqliteFailure(code, _)
                if matches!(
                    code.code,
                    rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
                ) =>
            {
                ErrorCategory::TargetConflict
            }
            _ => ErrorCategory::ServerFailure,
        },
        StoreError::Io(source) => match source.kind() {
            std::io::ErrorKind::PermissionDenied => ErrorCategory::PermissionDenied,
            std::io::ErrorKind::NotFound => ErrorCategory::PathNotFound,
            _ => ErrorCategory::ServerFailure,
        },
    }
}

/// Build the unified, already-redacted error for a real StoreError.
pub fn app_error_from_store(error: &StoreError) -> AppError {
    AppError::new(classify_store_error(error), error.to_string())
}

/// Map data-protection failures to the M1 taxonomy without exposing file data.
pub fn classify_data_protection_error(error: &DataProtectionError) -> ErrorCategory {
    use DataProtectionError::*;
    match error {
        Io { .. } | Sqlite { .. } | UniqueNameExhausted { .. } => ErrorCategory::ServerFailure,
        NotSqlite { .. } | IntegrityCheckFailed { .. } => ErrorCategory::ConfigError,
        SchemaTooNew { .. } | SchemaUnsupported { .. } | TargetSchemaTooNew { .. } => {
            ErrorCategory::UnsupportedCapability
        }
        PostRestoreCheckFailed { .. } => ErrorCategory::OutcomeUnknown,
        DatabaseInUse { .. }
        | InvalidReceipt { .. }
        | InvalidBackup { .. }
        | BackupSizeMismatch { .. }
        | BackupHashMismatch { .. }
        | BackupSchemaMismatch { .. }
        | SourceChanged { .. }
        | TargetIsNotFile { .. }
        | TargetIsValidDatabase { .. }
        | TargetInUse { .. }
        | TargetChangedDuringRestore { .. }
        | BackupOverlapsTarget { .. }
        | MigrationPreconditionFailed { .. } => ErrorCategory::TargetConflict,
    }
}

/// Build the unified, already-redacted error for a data-protection failure.
pub fn app_error_from_data_protection(error: &DataProtectionError) -> AppError {
    AppError::new(classify_data_protection_error(error), error.to_string())
}

/// Map configuration validation errors to the M1 taxonomy.
pub fn classify_config_error(error: &ConfigError) -> ErrorCategory {
    match error {
        ConfigError::GroupNotFound
        | ConfigError::HostNotFound
        | ConfigError::DbConfigNotFound
        | ConfigError::HostInUse { .. }
        | ConfigError::GroupDeleteNameConflict { .. } => ErrorCategory::TargetConflict,
        _ => ErrorCategory::ConfigError,
    }
}

/// Build the unified, already-redacted error for a configuration error.
pub fn app_error_from_config(error: &ConfigError) -> AppError {
    AppError::new(classify_config_error(error), error.to_string())
}

/// Map a settings save failure (validation or runtime) to the shared taxonomy.
/// Persistence failures should prefer app_error_from_store when the actual
/// StoreError is still available, as the settings adapter does.
pub fn app_error_from_settings_failure(failure: &SettingsSaveFailure) -> AppError {
    let category = match failure {
        SettingsSaveFailure::Validation { .. } => ErrorCategory::ConfigError,
        SettingsSaveFailure::Persistence { .. } => ErrorCategory::ConfigError,
        SettingsSaveFailure::RuntimeApply { compensation, .. } => {
            if compensation.fully_succeeded() {
                ErrorCategory::UnsupportedCapability
            } else {
                ErrorCategory::OutcomeUnknown
            }
        }
    };
    AppError::new(category, failure.message())
}

#[derive(Clone, Debug)]
pub(super) struct DividerDrag {
    pub side: Side,
    pub start_width: f32,
    pub start_pointer_x: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SystemTab {
    Overview,
    Processes,
    Docker,
    Services,
}

pub struct TermPierApp {
    brand_mark: egui::TextureHandle,
    /// Retained egui context so entries that do not receive a `Ui` (the
    /// central context-menu opener) dispatch through the same registry gate.
    egui_ctx: Context,
    pub(super) config: ConfigState,
    real_ssh: RealSshUi,
    /// True when a conflict was detected but reading the fresh committed snapshot failed.
    /// While set, no configuration write is allowed until a refresh succeeds.
    config_requires_refresh: bool,
    pub(super) store: Store,
    pub(super) profile: Profile,
    pub(super) demo: bool,
    pub(super) platform: Platform,
    /// M1-07 application-level action registry and dispatch observability.
    actions: AppActionRuntime,
    /// Effective persisted shortcut bindings (M1-T16); loaded from the
    /// `app_shortcuts` settings key or materialized from registry defaults.
    shortcut_settings: ShortcutsSettings,
    pub(super) runtime: Runtime,
    pub(super) mode: Mode,
    pub(super) settings: Settings,
    /// 当前设置窗口的独立草稿会话。打开窗口时由有效配置新建，
    /// 取消/Esc/关闭或成功保存后释放；编辑它不会修改 `settings`。
    pub(super) settings_draft: Option<SettingsDraft>,
    /// 点击“恢复默认设置…”后尚未确认的令牌；确认前每次编辑都会让其失效。
    pub(super) restore_defaults_prompt: Option<RestoreDefaultsPrompt>,
    /// 最近一次恢复默认确认结果/失效提示，仅在当前设置窗口会话内显示。
    pub(super) restore_defaults_feedback: Option<RestoreDefaultsFeedback>,
    /// 最近一次设置保存失败的统一分类结果；成功、取消、关闭时清空。
    settings_error: Option<AppError>,
    /// 设置保存管线在完整成功后才发出的最近一次已保存事件。
    settings_saved_event: Option<SettingsSavedEvent>,
    pub(super) layouts: HashMap<String, LayoutPrefs>,
    pub(super) fonts: FontInstall,
    /// Selected configuration host in normal mode (or a non-demo config selected in demo mode).
    pub(super) selected_ssh_host: Option<String>,
    /// Active workspace host id (demo workspace or a connected real SSH host).
    pub(super) active_host: Option<String>,
    pub(super) selected_db: Option<String>,
    pub(super) database_ui: DatabaseUi,
    /// Temporary per-host focus mode. Never persisted.
    pub(super) focus_hosts: HashSet<String>,
    /// Temporary drawer opened by narrow-window interaction. Never persisted.
    pub(super) open_drawer: Option<Side>,
    pub(super) open_menu: Option<OpenMenu>,
    pub(super) menu_rect: Option<Rect>,
    pub(super) host_switcher_open: bool,
    pub(super) switcher_anchor: Option<[f32; 2]>,
    pub(super) switcher_rect: Option<Rect>,
    pub(super) switcher_button_rect: Option<Rect>,
    dialog: Option<Dialog>,
    /// 危险确认令牌（绑定 action/target/generation/version），随确认窗创建、
    /// 取消/关闭时撤销；真实执行前还要通过原 GroupDeleteScope 与存储事务校验。
    confirm_gate: ConfirmationGate,
    /// 真实删除提交的去重/结果状态机；每次 Started 才执行一次删除。
    submission_gate: SubmissionGate,
    /// 当前确认窗的焦点返回目标（打开它的分组“⋯”按钮）。
    dialog_focus_return: Option<egui::Id>,
    /// 下一帧开始时要恢复到的主界面焦点；由确认窗关闭路径设置。
    pending_focus_restore: Option<egui::Id>,
    pub(super) settings_open: bool,
    pub(super) notice: Option<Notice>,
    pub(super) collapsed_groups: HashSet<String>,
    pub(super) system_tab: SystemTab,
    pub(super) divider_drag: Option<DividerDrag>,
    pub(super) pending_focus_terminal: bool,
    pub(super) focus_dialog_first: bool,
    pub(super) ime_composing: bool,
    /// A commit arrived in this frame; an Enter delivered with it is candidate confirmation.
    pub(super) ime_commit_this_frame: bool,
    pub(super) last_focus_region: FocusRegion,
    pub(super) terminal_input_focused: bool,
    pub(super) measured_char_width: f32,
    pub(super) terminal_min_width: f32,
    pub(super) grid_cols: usize,
    pub(super) grid_rows: usize,
    pub(super) last_content_width: f32,
    /// Set when the user clicked a host/mode that changes the menu scope.
    pub(super) suppress_shortcuts_once: bool,
    /// Optional developer/self-test screenshot sink enabled by TERMPIER_SCREENSHOT_DIR.
    screenshot_dir: Option<PathBuf>,
    screenshot_counter: u32,
}

type InitResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Build the real startup banner through the shared log redactor. The data
/// directory is user-supplied and could contain a password-like path segment.
pub fn startup_banner(profile_label: &str, data_dir: &std::path::Path) -> String {
    sanitize_log_text(&format!(
        "TermPier | profile={profile_label} | data_dir={}",
        data_dir.display()
    ))
}

/// Entry point called from main. Parses CLI, opens the native window and runs
/// the desktop application. Startup does not touch the network.
pub fn run() -> eframe::Result<()> {
    let options: CliOptions = match cli::parse_env_args() {
        Ok(o) => o,
        Err(e) => {
            // The error may echo an unknown CLI argument; never write its raw
            // text (which could be password=..., a URI or an Authorization value).
            eprintln!("{}", sanitize_error_text(&e.to_string()));
            std::process::exit(2);
        }
    };
    match options.action {
        CliAction::Help => {
            print!("{}", sanitize_log_text(&cli::usage()));
            return Ok(());
        }
        CliAction::Version => {
            println!("{}", sanitize_log_text(&cli::version_text()));
            return Ok(());
        }
        CliAction::Run => {}
    }
    let run_config = RunConfig::from_options(&options);
    let (initial_width, initial_height) = initial_window_size();
    eprintln!(
        "{}",
        startup_banner(run_config.profile.label(), &run_config.profile_dir)
    );
    let viewport = egui::ViewportBuilder::default()
        .with_icon(Arc::clone(&APP_ICON))
        .with_inner_size([initial_width, initial_height])
        .with_min_inner_size([720.0, 440.0])
        .with_title("TermPier（栈港）");
    let native_options = eframe::NativeOptions {
        viewport,
        centered: true,
        ..Default::default()
    };
    eframe::run_native(
        "TermPier",
        native_options,
        Box::new(move |cc| Ok(Box::new(recovery::RecoveryApp::new(cc, run_config)?))),
    )
}

/// Initial logical window size. On Windows this fits the current work area so
/// a high-DPI small display still shows the whole window; elsewhere 1440x900
/// is requested and the window manager may clamp it.
fn initial_window_size() -> (f32, f32) {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::Foundation::RECT;
        use windows_sys::Win32::UI::HiDpi::{
            GetDpiForSystem, SetProcessDpiAwarenessContext,
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETWORKAREA};
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let mut work = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            let ok = SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                &mut work as *mut RECT as *mut core::ffi::c_void,
                0,
            );
            let dpi = GetDpiForSystem() as f32;
            if ok != 0 && dpi > 0.0 {
                let scale = dpi / 96.0;
                let available_w = (work.right - work.left) as f32 / scale;
                let available_h = (work.bottom - work.top) as f32 / scale;
                let width = (available_w - 12.0).clamp(720.0, 1440.0);
                // Leave room for the native title bar inside the work area.
                let height = (available_h - 44.0).clamp(440.0, 900.0);
                return (width, height);
            }
        }
    }
    (1440.0, 900.0)
}

/// Result of confirming a delete-group dialog against its captured scope.
pub(super) enum DeleteConfirmOutcome {
    Deleted(GroupDeleteReport),
    DeletedHost(HostDeleteReport),
    /// The persisted target, destination or affected IDs differ from what the
    /// user saw. Nothing was deleted; the dialog must be rebuilt.
    Stale,
    Rejected(String),
}

// ---------------------------------------------------------------------------
// M1-07 application action registry
// ---------------------------------------------------------------------------

/// One real dispatch observed through the application-level action registry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionDispatchRecord {
    pub action: ActionId,
    pub trigger: ActionTrigger,
    pub result: ActionResultKind,
}

/// Entry-specific captured input for one action dispatch. A keyboard shortcut
/// has none (it acts on the active workspace/focus); menu and button entries
/// carry the object they were rendered for.
#[derive(Clone, Debug)]
pub(super) enum ActionEntryTarget {
    Menu(MenuAction),
    /// Terminal tab-bar "+" button: duplicate a terminal in this host workspace.
    ButtonNewTerminal {
        host_id: String,
    },
    /// Empty terminal-area "＋ 新建终端" button.
    ButtonNewTerminalEmptyState {
        host_id: String,
    },
    /// Terminal tab "×" button: close this specific terminal.
    ButtonCloseTerminal {
        host_id: String,
        terminal_id: String,
    },
    /// Real SSH terminal "＋" / "打开新终端" / "重试打开新终端" buttons:
    /// duplicate a terminal on the captured host connection generation.
    ButtonRealNewTerminal {
        host_id: String,
        generation: u64,
    },
    /// Real SSH terminal tab "×" button: close this captured terminal on the
    /// captured host connection generation.
    ButtonRealCloseTerminal {
        host_id: String,
        terminal_id: String,
        generation: u64,
    },
    /// Real SSH workspace header "关闭工作区" button: close exactly this
    /// captured host/connection generation after releasing its owned work.
    ButtonRealCloseWorkspace {
        host_id: String,
        generation: u64,
    },
    /// Pointer entry (right-click or a ⋯ button) that opens the context menu
    /// for the explicitly captured object and position.
    ContextMenu {
        target: MenuTarget,
        pos: [f32; 2],
    },
}

/// Build an [`ActionId`] from one of the static application action ids.
pub(super) fn static_action_id(raw: &str) -> ActionId {
    ActionId::new(raw).expect("static application action id is valid")
}

/// Static metadata for one registered application action.
struct AppActionSpec {
    id: &'static str,
    label: &'static str,
    description: &'static str,
    /// Entry points wired through the registry. A trigger is added only
    /// after that real entry is migrated; unimplemented entries are never
    /// claimed here.
    triggers: ActionTriggers,
    windows_linux: &'static [&'static str],
    macos: &'static [&'static str],
}

/// The seven actions that have a real implementation today. `terminal.find`
/// is deliberately absent: Ctrl+Shift+F is still routed to its honest
/// "尚未实现" notice, but an action without a real executor must not be
/// registered or offered in a savable shortcut draft.
fn app_action_specs() -> [AppActionSpec; 8] {
    let shortcut = ActionTriggers::SHORTCUT;
    let shortcut_and_menu = ActionTriggers::SHORTCUT.union(ActionTriggers::MENU);
    let shortcut_and_button = ActionTriggers::SHORTCUT.union(ActionTriggers::BUTTON);
    let shortcut_menu_button = shortcut_and_menu.union(ActionTriggers::BUTTON);
    [
        AppActionSpec {
            id: action_ids::SETTINGS_OPEN,
            label: "打开设置",
            description: "打开设置窗口",
            triggers: shortcut_and_button,
            windows_linux: &["Ctrl+,"],
            macos: &["Meta+,"],
        },
        AppActionSpec {
            id: action_ids::TERMINAL_NEW,
            label: "同主机新终端（复制终端）",
            description: "在同一主机内新建独立终端页签，不复制输入或输出",
            triggers: shortcut_menu_button,
            windows_linux: &["Ctrl+Shift+T"],
            macos: &["Meta+T"],
        },
        AppActionSpec {
            id: action_ids::TERMINAL_CLOSE,
            label: "关闭当前页签",
            description: "关闭当前终端页签或当前普通编辑页",
            triggers: shortcut_menu_button,
            windows_linux: &["Ctrl+Shift+W", "Ctrl+W"],
            macos: &["Meta+W"],
        },
        AppActionSpec {
            id: action_ids::TERMINAL_COPY,
            label: "复制终端所选文本",
            description: "复制真实终端当前屏幕选中的文本",
            triggers: shortcut,
            windows_linux: &["Ctrl+Shift+C"],
            macos: &["Meta+C"],
        },
        AppActionSpec {
            id: action_ids::TERMINAL_PASTE,
            label: "粘贴终端文本（多行先预览）",
            description: "向终端粘贴文本；多行粘贴先预览",
            triggers: shortcut,
            windows_linux: &["Ctrl+Shift+V"],
            macos: &["Meta+V"],
        },
        AppActionSpec {
            id: action_ids::TERMINAL_INTERRUPT,
            label: "中断远端程序",
            description: "向当前终端发送中断（Ctrl+C）",
            triggers: shortcut,
            windows_linux: &["Ctrl+C"],
            macos: &["Ctrl+C"],
        },
        AppActionSpec {
            id: action_ids::CONTEXT_MENU_OPEN,
            label: "打开当前对象菜单",
            description: "打开当前焦点对象（终端、分组或空白区）的上下文菜单",
            triggers: shortcut_and_button,
            windows_linux: &["Shift+F10"],
            macos: &["Shift+F10"],
        },
        AppActionSpec {
            id: action_ids::WORKSPACE_CLOSE,
            label: "关闭工作区",
            description: "关闭该 SSH 工作区并取消其所属后台任务；其他工作区不受影响",
            triggers: ActionTriggers::BUTTON.union(ActionTriggers::MENU),
            windows_linux: &[],
            macos: &[],
        },
    ]
}

/// Every real menu-only action (already implemented by the existing menu
/// handlers) registered with the application registry. They are Menu-trigger
/// only, carry no default shortcuts and never claim shortcut/button entries.
fn menu_action_specs() -> [AppActionSpec; 34] {
    fn spec(id: &'static str, label: &'static str, description: &'static str) -> AppActionSpec {
        AppActionSpec {
            id,
            label,
            description,
            triggers: ActionTriggers::MENU,
            windows_linux: &[],
            macos: &[],
        }
    }
    [
        spec(action_ids::GROUP_NEW, "新建分组", "新建 SSH 分组"),
        spec(
            action_ids::GROUP_RENAME,
            "重命名分组",
            "重命名选中的 SSH 分组",
        ),
        spec(
            action_ids::GROUP_MOVE,
            "移至分组",
            "把 SSH 分组移动到另一个分组",
        ),
        spec(
            action_ids::GROUP_DELETE,
            "删除分组",
            "删除选中的 SSH 分组（带作用域与版本确认）",
        ),
        spec(action_ids::HOST_ADD, "添加 SSH 主机", "新建 SSH 主机配置"),
        spec(
            action_ids::HOST_EDIT,
            "编辑主机配置",
            "编辑选中的 SSH 主机配置",
        ),
        spec(
            action_ids::HOST_MOVE,
            "移动主机分组",
            "把 SSH 主机移动到另一个分组",
        ),
        spec(
            action_ids::HOST_OPEN,
            "打开主机",
            "打开选中的 SSH 主机工作区",
        ),
        spec(
            action_ids::HOST_DELETE,
            "删除主机配置",
            "删除选中的 SSH 主机配置（使用中的工作区会阻止删除）",
        ),
        spec(
            action_ids::TERMINAL_CLOSE_OTHERS,
            "关闭其他页签",
            "关闭同一主机内除当前页签外的其它终端页签",
        ),
        spec(
            action_ids::TERMINAL_RENAME,
            "重命名页签",
            "重命名当前终端页签",
        ),
        spec(
            action_ids::TERMINAL_SIMULATE_RECONNECT,
            "模拟重连",
            "演示工作区：推进连接代际并丢弃旧代际延迟事件",
        ),
        spec(
            action_ids::TERMINAL_NEW_AT_DIR,
            "在此目录新开终端",
            "在指定目录新建独立终端页签",
        ),
        spec(
            action_ids::TERMINAL_CLEAR,
            "清屏",
            "清空当前终端输出（仅界面显示）",
        ),
        spec(
            action_ids::LAYOUT_RESET_HOST,
            "恢复此主机默认布局",
            "重置该主机的左右布局分栏为默认值",
        ),
        spec(
            action_ids::FILE_OPEN_DIRECTORY,
            "打开目录",
            "进入演示文件目录",
        ),
        spec(action_ids::FILE_PREVIEW, "只读预览", "只读预览演示文件"),
        spec(action_ids::FILE_COPY_PATH, "复制路径", "复制演示文件路径"),
        spec(action_ids::FILE_REFRESH, "刷新文件列表", "刷新演示文件列表"),
        spec(
            action_ids::SETTINGS_TOGGLE_HIDDEN_FILES,
            "显示/隐藏点文件",
            "切换是否显示隐藏文件（保存设置）",
        ),
        spec(
            action_ids::SFTP_OPEN_DIRECTORY,
            "打开远程目录",
            "在真实 SFTP 面板打开远程目录",
        ),
        spec(
            action_ids::SFTP_COPY_PATH,
            "复制远程路径",
            "复制真实远程路径",
        ),
        spec(
            action_ids::SFTP_REFRESH_FILES,
            "刷新远程目录",
            "刷新真实 SFTP 文件列表",
        ),
        spec(action_ids::SFTP_DOWNLOAD, "下载…", "下载远端文件或目录"),
        spec(
            action_ids::SFTP_UPLOAD_HERE,
            "上传到此处",
            "上传本地文件到当前远端目录",
        ),
        spec(action_ids::SFTP_COPY, "复制", "复制远端条目到远端剪贴板"),
        spec(action_ids::SFTP_CUT, "剪切", "剪切远端条目到远端剪贴板"),
        spec(
            action_ids::SFTP_PASTE,
            "粘贴到此处",
            "把远端剪贴板内容粘贴到当前目录",
        ),
        spec(action_ids::SFTP_EDIT_OPEN, "编辑…", "打开远端文本编辑器"),
        spec(
            action_ids::SFTP_RENAME_OPEN,
            "重命名…",
            "打开远端重命名对话框",
        ),
        spec(
            action_ids::SFTP_PERMISSIONS_OPEN,
            "权限…",
            "打开远端权限对话框",
        ),
        spec(action_ids::SFTP_DELETE_OPEN, "删除…", "打开远端删除确认"),
        spec(
            action_ids::SFTP_MKDIR_OPEN,
            "新建目录…",
            "打开新建远端目录对话框",
        ),
        spec(
            action_ids::SFTP_CREATE_FILE_OPEN,
            "新建文件…",
            "打开新建远端文件对话框",
        ),
    ]
}

/// Target conditions required by registered menu actions. `build_menu` attaches
/// the matching facts for the captured target and the shared gate calls
/// `ActionRegistry::evaluate`; shortcuts/buttons do not attach menu target
/// facts, but these actions only support the Menu trigger so their
/// target-independent keyboard paths are unaffected.
fn menu_target_conditions(id: &str) -> &'static [&'static str] {
    use crate::menu::menu_condition_ids as c;
    match id {
        action_ids::TERMINAL_CLOSE_OTHERS => &[c::CLOSE_OTHER_TABS_AVAILABLE],
        action_ids::SFTP_PASTE => &[c::REMOTE_CLIPBOARD_PRESENT],
        action_ids::HOST_DELETE => &[c::HOST_DELETE_AVAILABLE],
        action_ids::SFTP_DOWNLOAD => &[c::SFTP_DOWNLOAD_SAFE],
        action_ids::SFTP_UPLOAD_HERE => &[c::SFTP_UPLOAD_SAFE],
        action_ids::SFTP_COPY => &[c::SFTP_COPY_SAFE],
        action_ids::SFTP_CUT => &[c::SFTP_CUT_SAFE],
        action_ids::SFTP_RENAME_OPEN => &[c::SFTP_RENAME_SAFE],
        action_ids::SFTP_PERMISSIONS_OPEN => &[c::SFTP_PERMISSIONS_SAFE],
        _ => &[],
    }
}

/// Shared executor plumbing for the application-level registry.
///
/// [`crate::m1::actions::ActionExecutor`] is `Fn(&ActionContext)` and cannot
/// borrow `TermPierApp`, so each registered executor is a command sink: it
/// counts the run and enqueues the action id. The application drains that
/// queue synchronously in the same dispatch call and runs the real UI-bound
/// implementation via `execute_registered_action`. An `Executed` outcome is
/// therefore only recorded when the real action ran.
struct AppActionRuntime {
    registry: ActionRegistry,
    queue: Arc<Mutex<Vec<ActionId>>>,
    executor_runs: Arc<Mutex<HashMap<ActionId, usize>>>,
    log: Vec<ActionDispatchRecord>,
}

impl AppActionRuntime {
    fn new() -> Self {
        let queue: Arc<Mutex<Vec<ActionId>>> = Arc::new(Mutex::new(Vec::new()));
        let executor_runs: Arc<Mutex<HashMap<ActionId, usize>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let mut registry = ActionRegistry::new();
        for spec in app_action_specs().into_iter().chain(menu_action_specs()) {
            let conditions = menu_target_conditions(spec.id);
            let id = ActionId::new(spec.id).expect("application action id must be valid");
            let queued_id = id.clone();
            let counted_id = id.clone();
            let queue_sink = Arc::clone(&queue);
            let run_counter = Arc::clone(&executor_runs);
            let mut builder = ActionDefinition::builder(id, spec.label)
                .description(spec.description)
                .triggers(spec.triggers)
                .executor(move |_context| {
                    *run_counter
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .entry(counted_id.clone())
                        .or_insert(0) += 1;
                    queue_sink
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .push(queued_id.clone());
                    Ok(ActionOutput::new("dispatched to application executor"))
                });
            for raw in conditions {
                builder = builder.require_condition(
                    ActionConditionId::new(*raw).expect("static menu condition id is valid"),
                );
            }
            for text in spec.windows_linux {
                let chord = ShortcutChord::parse(text).expect("default shortcut must parse");
                builder = builder.default_shortcut(Platform::WindowsLinux, chord);
            }
            for text in spec.macos {
                let chord = ShortcutChord::parse(text).expect("default shortcut must parse");
                builder = builder.default_shortcut(Platform::MacOs, chord);
            }
            registry
                .register(builder.build())
                .expect("application action registration must succeed");
        }
        Self {
            registry,
            queue,
            executor_runs,
            log: Vec::new(),
        }
    }

    fn clear_queued(&self) {
        self.queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
    }

    fn drain_queued(&self) -> Vec<ActionId> {
        std::mem::take(
            &mut *self
                .queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        )
    }

    fn runs(&self, action: &ActionId) -> usize {
        self.executor_runs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(action)
            .copied()
            .unwrap_or(0)
    }
}

/// Default shortcut bindings for one platform, built from the same
/// application action registry the settings window edits. Fresh profiles
/// persist these; tests compare snapshot baselines against the same source.
pub fn default_application_shortcuts(platform: Platform) -> ShortcutsSettings {
    default_shortcut_settings(&AppActionRuntime::new().registry, platform)
}

/// Fresh default application registry (registration order preserved). Used by
/// pure menu-model tests that need to evaluate entries without building a
/// full `TermPierApp`.
pub fn default_application_action_registry() -> ActionRegistry {
    AppActionRuntime::new().registry
}

/// Focus class for user-added shortcut chords. Default chords keep the finer
/// platform rules via `route_key`; a newly bound chord is limited to where
/// its action makes sense: terminal copy/paste/interrupt require terminal
/// focus, the rest are available from any focus region.
fn shortcut_action_allowed_in_focus(action: ShortcutAction, focus: FocusRegion) -> bool {
    match action {
        ShortcutAction::CopyTerminalText
        | ShortcutAction::PasteTerminalText
        | ShortcutAction::Interrupt
        | ShortcutAction::Find => focus == FocusRegion::Terminal,
        ShortcutAction::NewTerminal
        | ShortcutAction::CloseTab
        | ShortcutAction::OpenSettings
        | ShortcutAction::ContextMenu => true,
    }
}

impl TermPierApp {
    pub fn new(cc: &CreationContext<'_>, run: RunConfig) -> InitResult<Self> {
        Self::new_with_egui_context(&cc.egui_ctx, run)
            .map_err(|error| -> Box<dyn std::error::Error + Send + Sync> { Box::new(error) })
    }

    /// Shared startup used by the public `new` and by the startup recovery
    /// wrapper. Returns the typed store error so corrupt-database startup
    /// failures can be offered a verified recovery without guessing from text.
    pub(crate) fn new_with_egui_context(
        egui_ctx: &Context,
        run: RunConfig,
    ) -> Result<Self, StoreError> {
        let fonts = theme::install_fonts(egui_ctx);
        let store = Store::open(&run.db_path, run.profile)?;
        let config = store.load_config()?;
        let settings = store.load_settings().unwrap_or_default().sanitized();
        let saved_queries = store.load_saved_queries().unwrap_or_default();
        let layouts = store.load_layouts().unwrap_or_default();
        let mut runtime = Runtime::new();
        if run.demo {
            for host in &config.ssh_hosts {
                if demo::host_info(&host.id).is_some() {
                    runtime.ensure_demo_workspace(&host.id);
                }
            }
        }
        let active_host = if run.demo {
            config
                .ssh_hosts
                .iter()
                .find(|h| demo::host_info(&h.id).is_some())
                .map(|h| h.id.clone())
        } else {
            None
        };
        let selected_ssh_host = if active_host.is_some() {
            None
        } else {
            config.ssh_hosts.first().map(|h| h.id.clone())
        };
        let selected_db = config.db_configs.first().map(|c| c.id.clone());
        let measured_char_width = 8.1_f32;
        let terminal_min_width = layout::terminal_min_width(measured_char_width, 44.0);
        let pending_focus_terminal = active_host.is_some();
        let platform = Platform::current();
        let actions = AppActionRuntime::new();
        let default_shortcuts = default_shortcut_settings(&actions.registry, platform);
        // No saved key -> fresh/legacy profile uses the registry defaults.
        // A corrupt/unreadable shortcuts row must fall back to safe defaults in
        // memory, but unlike a normal fallback it gets an explicit warning notice
        // below; the original row is left untouched until the user saves again.
        let (shortcut_settings, shortcut_load_error) = match store.load_shortcut_settings() {
            Ok(Some(shortcuts)) => (shortcuts, None),
            Ok(None) => (default_shortcuts, None),
            Err(error) => (default_shortcuts, Some(error)),
        };
        let mut app = Self {
            brand_mark: egui_ctx.load_texture(
                "TermPier",
                egui::ColorImage::from_rgba_unmultiplied(
                    [APP_ICON.width as usize, APP_ICON.height as usize],
                    &APP_ICON.rgba,
                ),
                egui::TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear)),
            ),
            egui_ctx: egui_ctx.clone(),
            config,
            real_ssh: RealSshUi::default(),
            config_requires_refresh: false,
            store,
            profile: run.profile,
            demo: run.demo,
            platform,
            actions,
            shortcut_settings,
            runtime,
            mode: Mode::Ssh,
            settings,
            settings_draft: None,
            restore_defaults_prompt: None,
            restore_defaults_feedback: None,
            settings_error: None,
            settings_saved_event: None,
            layouts,
            fonts,
            selected_ssh_host,
            active_host,
            selected_db,
            database_ui: DatabaseUi::new(saved_queries),
            focus_hosts: HashSet::new(),
            open_drawer: None,
            open_menu: None,
            menu_rect: None,
            host_switcher_open: false,
            switcher_anchor: None,
            switcher_rect: None,
            switcher_button_rect: None,
            dialog: None,
            confirm_gate: ConfirmationGate::new(),
            submission_gate: SubmissionGate::new(),
            dialog_focus_return: None,
            pending_focus_restore: None,
            settings_open: false,
            notice: None,
            collapsed_groups: HashSet::new(),
            system_tab: SystemTab::Overview,
            divider_drag: None,
            pending_focus_terminal,
            focus_dialog_first: false,
            ime_composing: false,
            ime_commit_this_frame: false,
            last_focus_region: FocusRegion::Other,
            terminal_input_focused: false,
            measured_char_width,
            terminal_min_width,
            grid_cols: 80,
            grid_rows: 24,
            last_content_width: 1440.0,
            suppress_shortcuts_once: false,
            screenshot_dir: {
                let dir = std::env::var_os("TERMPIER_SCREENSHOT_DIR")
                    .filter(|value| !value.is_empty())
                    .map(PathBuf::from);
                if let Some(dir) = &dir {
                    let _ = std::fs::create_dir_all(dir);
                }
                dir
            },
            screenshot_counter: 0,
        };
        if let Some(error) = shortcut_load_error {
            app.notice = Some(Notice {
                text: "无法读取已保存的快捷键设置，本次启动已回退为默认快捷键（原记录未覆盖）；请在“设置”中核对并重新保存。"
                    .to_string(),
                kind: NoticeKind::Warn,
                expires_at: Instant::now() + Duration::from_millis(10_000),
                error: Some(app_error_from_store(&error)),
            });
        }
        #[cfg(debug_assertions)]
        let app = {
            let mut app = app;
            if let Ok(scenario) = std::env::var("TERMPIER_SELFTEST") {
                app.apply_selftest_scenario(&scenario);
            }
            app
        };
        Ok(app)
    }

    // ------------------------------------------------------------------ helpers

    pub(super) fn set_notice(&mut self, kind: NoticeKind, text: impl Into<String>) {
        // T17: every notice text goes through the shared M1 redaction layer
        // before storage; this also covers all existing set_notice call sites.
        let text = sanitize_text(&text.into());
        self.notice = Some(Notice {
            text,
            kind,
            expires_at: Instant::now() + Duration::from_millis(4800),
            error: None,
        });
    }

    /// Show a warning toast from a classified error: summary + next step only.
    /// Technical detail stays sanitized and collapsed inside the AppError.
    pub(super) fn set_app_error_notice(&mut self, error: AppError) {
        let text = sanitize_text(&format!("{} {}", error.summary(), error.next_step()));
        self.notice = Some(Notice {
            text,
            kind: NoticeKind::Warn,
            expires_at: Instant::now() + Duration::from_millis(4800),
            error: Some(error),
        });
    }

    /// Last unified settings error (none after success, cancel, Esc or close).
    pub fn last_settings_error(&self) -> Option<&AppError> {
        self.settings_error.as_ref()
    }

    /// UI-facing settings error presentation. Collapsed by default; the
    /// technical detail is always sanitized by AppError before it is exposed.
    pub fn settings_error_presentation(&self, expanded: bool) -> Option<ErrorPresentation> {
        self.settings_error
            .as_ref()
            .map(|error| error.presentation_with_detail(expanded))
    }

    /// Classified error behind the current toast, when present.
    pub fn last_notice_error(&self) -> Option<&AppError> {
        self.notice
            .as_ref()
            .and_then(|notice| notice.error.as_ref())
    }

    /// Current persisted configuration snapshot revision.
    pub fn config_revision(&self) -> i64 {
        self.config.revision()
    }

    /// Real egui focus state captured during the terminal render (used by the
    /// T18 focus-restoration evidence after closing the old-credential modal).
    pub fn terminal_input_has_focus(&self) -> bool {
        self.terminal_input_focused
    }

    /// Currently active real-host workspace id (test/read-only accessor).
    pub fn active_real_host_id(&self) -> Option<&str> {
        self.active_host.as_deref()
    }

    /// Re-read the committed configuration snapshot. Exposed so UI tests can
    /// verify that a refreshed target/version invalidates a pending confirmation.
    pub fn sync_config_from_store(&mut self) -> Result<(), AppError> {
        self.refresh_committed_config()
            .map(|_| ())
            .map_err(|message| AppError::new(ErrorCategory::ConfigError, message))
    }

    pub(super) fn menu_context(&self) -> MenuContext<'_> {
        let active_host = if self.mode == Mode::Ssh {
            self.active_host.as_deref()
        } else {
            None
        };
        MenuContext {
            active_mode: self.mode,
            active_host,
            demo: self.demo,
            config: &self.config,
            runtime: &self.runtime,
            settings: &self.settings,
            platform: self.platform,
            has_remote_clipboard: self.real_ssh.remote_clipboard.is_some(),
            action_registry: Some(&self.actions.registry),
            action_context: self.action_context(),
        }
    }

    /// Entry point for every pointer control that opens a context menu
    /// (right-click, the tree/terminal/file `⋯` buttons, and the keyboard
    /// shortcut kernel after its own registry dispatch). Dispatches the
    /// registered `context_menu.open` action with the captured target so the
    /// same availability/IME gate applies to all of them. The action executor
    /// calls `open_menu_captured` only after the registry allows it.
    pub(super) fn open_menu(&mut self, target: MenuTarget, pos: [f32; 2]) {
        if self.dialog.is_some() || self.settings_open {
            return;
        }
        let action = static_action_id(action_ids::CONTEXT_MENU_OPEN);
        let entry = ActionEntryTarget::ContextMenu { target, pos };
        let ctx = self.egui_ctx.clone();
        self.dispatch_button_action(&action, Some(entry), &ctx);
    }

    /// Raw menu capture, only reachable after the `context_menu.open` registry
    /// gate approved a shortcut or pointer entry.
    fn open_menu_captured(&mut self, target: MenuTarget, pos: [f32; 2]) {
        if self.dialog.is_some() || self.settings_open {
            return;
        }
        let menu = {
            let ctx = self.menu_context();
            OpenMenu::capture(target, pos, &ctx)
        };
        self.open_menu = Some(menu);
        self.menu_rect = None;
    }

    pub(super) fn close_menu(&mut self) {
        self.open_menu = None;
        self.menu_rect = None;
    }

    fn is_menu_valid(&self) -> bool {
        match &self.open_menu {
            Some(menu) => {
                let ctx = self.menu_context();
                menu.is_valid(&ctx)
            }
            None => false,
        }
    }

    pub(super) fn active_workspace_host(&self) -> Option<&str> {
        if self.mode == Mode::Ssh {
            self.active_host.as_deref().filter(|h| {
                self.runtime.workspace(h).is_some() && (self.demo || self.real_ssh.contains(h))
            })
        } else {
            None
        }
    }

    pub(super) fn layout_for(&self, host_id: &str) -> LayoutPrefs {
        self.layouts
            .get(host_id)
            .copied()
            .unwrap_or_default()
            .sanitized()
    }

    pub(super) fn set_layout_in_memory(&mut self, host_id: &str, prefs: LayoutPrefs) {
        self.layouts.insert(host_id.to_string(), prefs.sanitized());
    }

    pub(super) fn persist_layout(&mut self, host_id: &str) {
        let prefs = self.layout_for(host_id);
        if let Err(e) = self.store.save_layout(host_id, &prefs) {
            self.set_app_error_notice(app_error_from_store(&e));
        }
    }

    pub(super) fn reset_all_layouts(&mut self) {
        self.layouts.clear();
        if let Err(e) = self.store.clear_layouts() {
            self.set_app_error_notice(app_error_from_store(&e));
            return;
        }
        self.focus_hosts.clear();
        self.open_drawer = None;
        self.divider_drag = None;
        self.close_menu();
        self.set_notice(
            NoticeKind::Success,
            "已恢复所有主机的默认布局；连接、分组和设置未受影响。",
        );
    }

    pub(super) fn reset_layout_for_host(&mut self, host_id: &str) {
        self.layouts.remove(host_id);
        self.focus_hosts.remove(host_id);
        if self.active_host.as_deref() == Some(host_id) {
            self.open_drawer = None;
        }
        self.divider_drag = None;
        match self.store.save_layout(host_id, &LayoutPrefs::default()) {
            Ok(()) => self.set_notice(
                NoticeKind::Success,
                "已恢复此主机的默认布局：左侧 288、右侧 317，两侧展开。",
            ),
            Err(e) => self.set_app_error_notice(app_error_from_store(&e)),
        }
    }

    pub(super) fn save_settings(&mut self) {
        // Legacy debug-fixture helper only (selftest). Real product controls use
        // the unified SettingsDraft commit in settings_ui.rs; do not add new callers.
        if let Err(e) = self.store.save_settings(&self.settings) {
            self.set_app_error_notice(app_error_from_store(&e));
        }
    }

    fn close_transient_overlays(&mut self) {
        self.close_menu();
        self.host_switcher_open = false;
        self.switcher_rect = None;
        self.open_drawer = None;
        self.divider_drag = None;
    }

    pub(super) fn switch_mode(&mut self, mode: Mode) {
        if self.mode == mode {
            return;
        }
        // M1-01：数据库入口已退出 1.0 产品界面；内部 Mode::Database 代码保留，
        // 但不再允许经由任何 UI 或快捷键切换进入。
        if mode == Mode::Database && !DATABASE_ENTRY_ENABLED {
            return;
        }
        self.mode = mode;
        self.close_transient_overlays();
        if mode == Mode::Ssh {
            self.pending_focus_terminal = self.active_host.is_some();
        }
        self.system_tab = SystemTab::Overview;
        if mode != Mode::Ssh {
            self.real_monitor_sync_visibility(None, false, self.system_tab);
        }
    }

    /// Opens a host row: demo hosts restore their existing workspace state;
    /// any other host shows its saved configuration only (never connects).
    pub(super) fn open_ssh_host(&mut self, id: &str) {
        self.real_monitor_sync_visibility(None, false, self.system_tab);
        self.real_ops_on_active_host_changed(Some(id));
        let demo_workspace = self.demo && self.runtime.workspace(id).is_some();
        let real_workspace =
            !self.demo && self.real_ssh.contains(id) && self.runtime.workspace(id).is_some();
        if demo_workspace || real_workspace {
            self.active_host = Some(id.to_string());
            self.selected_ssh_host = None;
            self.pending_focus_terminal = demo_workspace;
            if !real_workspace {
                self.real_ssh.focus = None;
            }
        } else {
            self.active_host = None;
            self.selected_ssh_host = Some(id.to_string());
            self.pending_focus_terminal = false;
        }
        self.close_transient_overlays();
        self.system_tab = SystemTab::Overview;
    }

    pub(super) fn select_db(&mut self, id: &str) {
        self.selected_db = Some(id.to_string());
        self.close_transient_overlays();
    }

    // --------------------------------------------------------------- shortcuts

    fn update_ime_state(&mut self, ctx: &Context) {
        let events = ctx.input(|i| i.events.clone());
        let mut composing = self.ime_composing;
        let mut commit_this_frame = false;
        for ev in &events {
            if let egui::Event::Ime(ime) = ev {
                match ime {
                    egui::ImeEvent::Preedit(text) => composing = !text.is_empty(),
                    egui::ImeEvent::Commit(_) => {
                        composing = false;
                        commit_this_frame = true;
                    }
                    egui::ImeEvent::Disabled => composing = false,
                    egui::ImeEvent::Enabled => {}
                }
            }
        }
        self.ime_composing = composing;
        self.ime_commit_this_frame = commit_this_frame;
        if commit_this_frame {
            // On some platforms the Enter that confirms an IME candidate is delivered
            // in the same batch/frame as ImeEvent::Commit. It belongs to the IME, not
            // to the terminal: consume the pressed Enter before any widget sees it.
            // A later, independent Enter is still handled as an explicit submit.
            ctx.input_mut(|input| {
                input.events.retain(|ev| {
                    !matches!(
                        ev,
                        egui::Event::Key {
                            key: egui::Key::Enter,
                            pressed: true,
                            ..
                        }
                    )
                });
            });
        }
    }

    fn map_egui_key(key: egui::Key) -> Key {
        match key {
            egui::Key::A => Key::Char('a'),
            egui::Key::B => Key::Char('b'),
            egui::Key::C => Key::Char('c'),
            egui::Key::D => Key::Char('d'),
            egui::Key::E => Key::Char('e'),
            egui::Key::F => Key::Char('f'),
            egui::Key::G => Key::Char('g'),
            egui::Key::H => Key::Char('h'),
            egui::Key::I => Key::Char('i'),
            egui::Key::J => Key::Char('j'),
            egui::Key::K => Key::Char('k'),
            egui::Key::L => Key::Char('l'),
            egui::Key::M => Key::Char('m'),
            egui::Key::N => Key::Char('n'),
            egui::Key::O => Key::Char('o'),
            egui::Key::P => Key::Char('p'),
            egui::Key::Q => Key::Char('q'),
            egui::Key::R => Key::Char('r'),
            egui::Key::S => Key::Char('s'),
            egui::Key::T => Key::Char('t'),
            egui::Key::U => Key::Char('u'),
            egui::Key::V => Key::Char('v'),
            egui::Key::W => Key::Char('w'),
            egui::Key::X => Key::Char('x'),
            egui::Key::Y => Key::Char('y'),
            egui::Key::Z => Key::Char('z'),
            egui::Key::Num0 => Key::Char('0'),
            egui::Key::Num1 => Key::Char('1'),
            egui::Key::Num2 => Key::Char('2'),
            egui::Key::Num3 => Key::Char('3'),
            egui::Key::Num4 => Key::Char('4'),
            egui::Key::Num5 => Key::Char('5'),
            egui::Key::Num6 => Key::Char('6'),
            egui::Key::Num7 => Key::Char('7'),
            egui::Key::Num8 => Key::Char('8'),
            egui::Key::Num9 => Key::Char('9'),
            egui::Key::Comma => Key::Char(','),
            egui::Key::Period => Key::Char('.'),
            egui::Key::Slash => Key::Char('/'),
            egui::Key::Backslash => Key::Char('\\'),
            egui::Key::Semicolon => Key::Char(';'),
            egui::Key::Quote => Key::Char('\''),
            egui::Key::Minus => Key::Char('-'),
            egui::Key::Equals => Key::Char('='),
            egui::Key::Backtick => Key::Char('`'),
            egui::Key::OpenBracket => Key::Char('['),
            egui::Key::CloseBracket => Key::Char(']'),
            egui::Key::F1 => Key::Function(1),
            egui::Key::F2 => Key::Function(2),
            egui::Key::F3 => Key::Function(3),
            egui::Key::F4 => Key::Function(4),
            egui::Key::F5 => Key::Function(5),
            egui::Key::F6 => Key::Function(6),
            egui::Key::F7 => Key::Function(7),
            egui::Key::F8 => Key::Function(8),
            egui::Key::F9 => Key::Function(9),
            egui::Key::F10 => Key::F10,
            egui::Key::F11 => Key::Function(11),
            egui::Key::F12 => Key::Function(12),
            egui::Key::Escape => Key::Escape,
            egui::Key::Enter => Key::Enter,
            egui::Key::Tab => Key::Tab,
            egui::Key::Space => Key::Space,
            egui::Key::Backspace => Key::Backspace,
            egui::Key::Delete => Key::Delete,
            egui::Key::Insert => Key::Insert,
            egui::Key::Home => Key::Home,
            egui::Key::End => Key::End,
            egui::Key::PageUp => Key::PageUp,
            egui::Key::PageDown => Key::PageDown,
            egui::Key::ArrowUp => Key::ArrowUp,
            egui::Key::ArrowDown => Key::ArrowDown,
            egui::Key::ArrowLeft => Key::ArrowLeft,
            egui::Key::ArrowRight => Key::ArrowRight,
            _ => Key::Other,
        }
    }

    /// Resolve one key gesture through the effective saved shortcut bindings.
    ///
    /// * an input is only routed when an **enabled** saved binding matches its
    ///   chord and names a registered action (unbound/disabled actions never fire);
    /// * when the saved chord is also that action's platform default, the
    ///   legacy focus-aware `route_key` result decides (Ctrl+W still belongs to
    ///   the terminal in terminal focus; Ctrl+C in a text field is not an interrupt);
    /// * a user-added chord uses the action's focus class (see above).
    fn resolve_saved_shortcut(&self, input: KeyInput) -> Option<ShortcutAction> {
        if input.ime_composing {
            return None;
        }
        let default_action = shortcuts::route_key(input);
        let chord = input.chord()?;
        let mut bound: Option<ActionId> = None;
        for binding in &self.shortcut_settings.bindings {
            if !binding.enabled {
                continue;
            }
            let Ok(action_id) = ActionId::new(binding.action_id.trim()) else {
                continue;
            };
            let Ok(parsed) = ShortcutChord::parse(&binding.keys) else {
                continue;
            };
            if parsed != chord {
                continue;
            }
            match &bound {
                // Defensive: conflicting saved bindings must never guess an action.
                Some(existing) if existing != &action_id => return None,
                _ => bound = Some(action_id),
            }
        }
        let action_id = bound?;
        if !self.actions.registry.contains(&action_id) {
            return None;
        }
        let action = ShortcutAction::from_action_id(&action_id)?;
        if default_action == Some(action) {
            return Some(action);
        }
        let is_default_chord = self
            .actions
            .registry
            .default_shortcuts_for(&action_id, self.platform)
            .is_some_and(|defaults| defaults.contains(&chord));
        if is_default_chord {
            // A default chord the focus-aware platform route intentionally does
            // not map here (Ctrl+W in terminal, Ctrl+C in a text field, ...).
            return None;
        }
        shortcut_action_allowed_in_focus(action, input.focus).then_some(action)
    }

    fn handle_shortcuts(&mut self, ctx: &Context) {
        if self.suppress_shortcuts_once {
            self.suppress_shortcuts_once = false;
            return;
        }
        let focus = self.last_focus_region;
        // egui-winit turns terminal clipboard shortcuts into Event::Copy/Paste
        // (and removes the Key event). Route those native forms with the same
        // platform/focus rules, and consume them so egui cannot paste into the
        // B01 input or swallow the terminal interrupt chord.
        if focus == FocusRegion::Terminal {
            let modifiers = ctx.input(|i| i.modifiers);
            let mut native_actions: Vec<ShortcutAction> = Vec::new();
            let platform = self.platform;
            let ime_composing = self.ime_composing;
            let real_terminal_focused = self.real_terminal_focused().is_some();
            let mut real_paste_text: Option<String> = None;
            let mut unresolved_paste_notice = false;
            ctx.input_mut(|input| {
                let mut kept = Vec::with_capacity(input.events.len());
                for ev in input.events.drain(..) {
                    if real_terminal_focused {
                        if let egui::Event::Paste(text) = &ev {
                            real_paste_text = Some(text.clone());
                            continue;
                        }
                    }
                    let kind = match &ev {
                        egui::Event::Copy => Some(ClipboardEventKind::Copy),
                        egui::Event::Paste(_) => Some(ClipboardEventKind::Paste),
                        _ => None,
                    };
                    let Some(kind) = kind else {
                        kept.push(ev);
                        continue;
                    };
                    let key_input = KeyInput {
                        platform,
                        // egui-winit removes the key event for native clipboard
                        // gestures; synthesize the equivalent C/V chord so the
                        // saved-bindings resolver stays the single route.
                        key: match kind {
                            ClipboardEventKind::Copy | ClipboardEventKind::Cut => Key::Char('c'),
                            ClipboardEventKind::Paste => Key::Char('v'),
                        },
                        ctrl: modifiers.ctrl,
                        shift: modifiers.shift,
                        alt: modifiers.alt,
                        meta: modifiers.mac_cmd,
                        focus,
                        ime_composing,
                    };
                    match self.resolve_saved_shortcut(key_input) {
                        Some(action) => native_actions.push(action),
                        None if kind == ClipboardEventKind::Paste && !ime_composing => {
                            // Plain Ctrl+V is not bound to terminal.paste by default.
                            // Never let it insert clipboard content into the demo
                            // input; show the unbound-paste notice without running an
                            // unbound action.
                            unresolved_paste_notice = true;
                        }
                        None => {}
                    }
                }
                input.events = kept;
            });
            if let Some(text) = real_paste_text {
                self.real_ssh_paste(&text);
            }
            if unresolved_paste_notice {
                self.set_notice(
                    NoticeKind::Info,
                    "Ctrl+V 未绑定为终端粘贴；请使用 Ctrl+Shift+V，或在设置中为「粘贴终端文本」绑定快捷键。",
                );
            }
            for native in native_actions {
                self.apply_shortcut(native, ctx);
            }
        }
        let events = ctx.input(|i| i.events.clone());
        let mut action: Option<ShortcutAction> = None;
        for ev in &events {
            if let egui::Event::Key {
                key,
                pressed: true,
                repeat: false,
                modifiers,
                ..
            } = ev
            {
                let input = KeyInput {
                    platform: self.platform,
                    key: Self::map_egui_key(*key),
                    ctrl: modifiers.ctrl,
                    shift: modifiers.shift,
                    alt: modifiers.alt,
                    meta: modifiers.mac_cmd,
                    focus,
                    ime_composing: self.ime_composing,
                };
                if let Some(a) = self.resolve_saved_shortcut(input) {
                    action = Some(a);
                    break;
                }
                // Ctrl+Shift+F (terminal find) has no real implementation and
                // is never saved in shortcuts; keep its honest notice and never
                // route it through an executor.
                if shortcuts::route_key(input) == Some(ShortcutAction::Find) {
                    action = Some(ShortcutAction::Find);
                    break;
                }
            }
        }
        if let Some(action) = action {
            self.apply_shortcut(action, ctx);
        }
    }

    // ------------------------------------------------- M1-07 action dispatch

    /// Read-only view of the application-level M1-07 [`ActionRegistry`] used by
    /// the real shortcut entry and the mapped menu entries. Diagnostics and
    /// focused tests may call [`ActionRegistry::evaluate`]; entries must go
    /// through the application dispatch path so the queued command is actually
    /// executed.
    pub fn action_registry(&self) -> &ActionRegistry {
        &self.actions.registry
    }

    /// Recent dispatches that went through the application action registry
    /// (newest last, capped at 128 entries).
    pub fn action_dispatch_log(&self) -> &[ActionDispatchRecord] {
        &self.actions.log
    }

    /// How many times the registered executor of `action` has run. Unknown or
    /// IME-suppressed invocations never reach an executor.
    pub fn action_executor_runs(&self, action: &ActionId) -> usize {
        self.actions.runs(action)
    }

    /// Context facts every registered entry shares for one dispatch.
    /// Permissions are empty today because no registered action requires a
    /// capability; the future permission layer must fill this snapshot instead
    /// of branching inside an entry adapter.
    fn action_context(&self) -> ActionContext {
        ActionContext::new().with_ime_composing(self.ime_composing)
    }

    /// The one application dispatch path shared by shortcuts and the adapted
    /// menu entries. The registry decides every gate (unknown action, trigger
    /// support, IME, permission, availability, confirmation) and runs the
    /// registered executor; only an `Executed` outcome drains the command the
    /// executor queued and runs the real UI-bound implementation.
    fn dispatch_registered_action(
        &mut self,
        action: &ActionId,
        trigger: ActionTrigger,
        entry: Option<&ActionEntryTarget>,
        target_conditions: &[ActionCondition],
        ctx: &Context,
    ) -> ActionOutcome {
        // A registry executor enqueues the command. Drop anything a direct
        // diagnostic dispatch may have left queued so stale commands never run
        // on a later keyboard or menu entry.
        self.actions.clear_queued();
        let mut context = self.action_context();
        for condition in target_conditions {
            context = context.with_condition(condition.clone());
        }
        let invocation = ActionInvocation::new(action.clone(), trigger);
        let outcome = self.actions.registry.dispatch(&invocation, &context);
        let queued = self.actions.drain_queued();
        if matches!(outcome.result, ActionResult::Executed { .. }) {
            for queued_action in queued {
                self.execute_registered_action(&queued_action, entry, ctx);
            }
        }
        self.actions.log.push(ActionDispatchRecord {
            action: outcome.action.clone(),
            trigger,
            result: outcome.kind(),
        });
        const ACTION_LOG_LIMIT: usize = 128;
        if self.actions.log.len() > ACTION_LOG_LIMIT {
            self.actions.log.remove(0);
        }
        outcome
    }

    /// Dispatch a registered action from a real clickable control. Uses
    /// [`ActionTrigger::Button`] and the same registry gate + executor kernel
    /// as shortcuts (`entry == None`) and menu entries (captured target).
    pub(super) fn dispatch_button_action(
        &mut self,
        action: &ActionId,
        target: Option<ActionEntryTarget>,
        ctx: &Context,
    ) -> ActionOutcome {
        let outcome = self.dispatch_registered_action(
            action,
            ActionTrigger::Button,
            target.as_ref(),
            &[],
            ctx,
        );
        self.report_action_outcome(&outcome);
        outcome
    }

    /// Translate a registry outcome into user-facing feedback. The executor
    /// reports its own success notice; gates that stopped an action without
    /// running it are surfaced here instead of pretending it worked.
    fn report_action_outcome(&mut self, outcome: &ActionOutcome) {
        match &outcome.result {
            ActionResult::Failed { error } => {
                self.set_notice(NoticeKind::Warn, error.message().to_string());
            }
            ActionResult::Unavailable { reason } => {
                self.set_notice(NoticeKind::Info, reason.clone());
            }
            ActionResult::PermissionDenied { missing } => {
                let missing = missing
                    .iter()
                    .map(|permission| permission.as_str())
                    .collect::<Vec<_>>()
                    .join("、");
                self.set_notice(
                    NoticeKind::Warn,
                    format!("当前没有执行该动作的权限：缺少 {missing}"),
                );
            }
            ActionResult::ConfirmationRequired { prompt } => {
                // No registered application action requires confirmation yet;
                // never run the executor implicitly. A future confirmation
                // dialog adapter consumes the prompt token explicitly.
                self.set_notice(
                    NoticeKind::Info,
                    format!(
                        "「{}」需要确认，但确认对话框尚未接入；本次未执行。",
                        prompt.action_label
                    ),
                );
            }
            ActionResult::UnknownAction | ActionResult::TriggerNotSupported { .. } => {
                self.set_notice(NoticeKind::Info, "该动作没有通过当前入口注册的有效执行器。");
            }
            ActionResult::Executed { .. }
            | ActionResult::Cancelled
            | ActionResult::ConfirmationInvalid
            | ActionResult::SuppressedByIme => {}
        }
    }

    /// Run the real implementation behind one registered action id. This is
    /// the only body that mutates application state for an action; both the
    /// shortcut entry and the adapted menu entry reach it through
    /// `dispatch_registered_action`.
    fn execute_registered_action(
        &mut self,
        action: &ActionId,
        entry: Option<&ActionEntryTarget>,
        ctx: &Context,
    ) {
        match action.as_str() {
            action_ids::SETTINGS_OPEN => self.open_settings(),
            action_ids::TERMINAL_NEW => self.perform_new_terminal(entry, ctx),
            action_ids::TERMINAL_CLOSE => self.perform_close_tab(entry),
            action_ids::TERMINAL_COPY => self.perform_copy_terminal_text(ctx),
            action_ids::TERMINAL_PASTE => self.perform_paste_terminal_text(),
            action_ids::TERMINAL_INTERRUPT => self.perform_interrupt(),
            action_ids::CONTEXT_MENU_OPEN => self.perform_open_context_menu(entry, ctx),
            action_ids::WORKSPACE_CLOSE => self.perform_close_real_workspace(entry),
            _ => {
                // Menu-only registered actions carry their captured
                // `MenuAction` payload in `entry` and execute the existing
                // handler through the queued executor command. The payload
                // must map back to this exact action id, so a misrouted or
                // withdrawn MenuAction can never execute another handler.
                if let Some(ActionEntryTarget::Menu(menu_action)) = entry {
                    if menu_action.action_id().as_ref() == Some(action) {
                        self.perform_menu_only_action(menu_action.clone(), ctx);
                    }
                }
            }
        }
    }

    fn perform_new_terminal(&mut self, entry: Option<&ActionEntryTarget>, ctx: &Context) {
        // Menu and button entries carry the object they captured; the keyboard
        // shortcut (`entry == None`) acts on the active workspace host.
        match entry {
            Some(ActionEntryTarget::Menu(MenuAction::CopyTerminal { host_id })) => {
                if let Some(id) = self.runtime.copy_terminal(host_id) {
                    self.pending_focus_terminal = true;
                    self.set_notice(
                        NoticeKind::Success,
                        format!("已复制终端：在同一主机内新建独立页签（{id}）。"),
                    );
                }
                return;
            }
            Some(ActionEntryTarget::ButtonNewTerminal { host_id }) => {
                if let Some(new_id) = self.runtime.copy_terminal(host_id) {
                    self.pending_focus_terminal = true;
                    self.set_notice(
                        NoticeKind::Success,
                        format!("已复制终端：新建独立页签 {new_id}，未复制输入、输出或目录。"),
                    );
                }
                return;
            }
            Some(ActionEntryTarget::ButtonNewTerminalEmptyState { host_id }) => {
                if let Some(new_id) = self.runtime.copy_terminal(host_id) {
                    self.pending_focus_terminal = true;
                    self.set_notice(
                        NoticeKind::Success,
                        format!("已新建终端页签 {new_id}（同一主机工作区）。"),
                    );
                }
                return;
            }
            Some(ActionEntryTarget::ButtonRealNewTerminal {
                host_id,
                generation,
            }) => {
                // Captured host + connection generation: never guess from the
                // active tab, and reject a stale generation inside the kernel.
                self.real_ssh_new_terminal_for_generation(ctx, host_id, *generation);
                return;
            }
            _ => {}
        }
        if let Some(host) = self.active_workspace_host().map(str::to_string) {
            if self.real_ssh.contains(&host) {
                self.real_ssh_new_terminal(ctx, &host);
            } else if let Some(id) = self.runtime.copy_terminal(&host) {
                self.pending_focus_terminal = true;
                self.set_notice(NoticeKind::Success, format!("已复制终端：在同一主机内新建独立页签（{id} 为演示页，不会复制输入或输出）。"));
            }
        } else {
            self.set_notice(
                NoticeKind::Info,
                "当前没有已连接的 SSH 工作区；请先在主机卡片点击「连接…」。",
            );
        }
    }

    fn perform_close_tab(&mut self, entry: Option<&ActionEntryTarget>) {
        if let Some(ActionEntryTarget::ButtonRealCloseTerminal {
            host_id,
            terminal_id,
            generation,
        }) = entry
        {
            // Close exactly the captured real-SSH terminal; a stale connection
            // generation is rejected without touching the newer connection.
            self.real_ssh_close_terminal_for_generation(host_id, terminal_id, *generation);
            return;
        }
        // The adapted menu entry and the tab × button captured an explicit
        // tab; the keyboard shortcut (`entry == None`) closes the active one.
        let explicit_tab = match entry {
            Some(ActionEntryTarget::Menu(MenuAction::CloseTerminal {
                host_id,
                terminal_id,
            }))
            | Some(ActionEntryTarget::ButtonCloseTerminal {
                host_id,
                terminal_id,
            }) => Some((host_id, terminal_id)),
            _ => None,
        };
        if let Some((host_id, terminal_id)) = explicit_tab {
            let title = self
                .runtime
                .workspace(host_id)
                .and_then(|w| w.terminal(terminal_id))
                .map(|t| t.title.clone())
                .unwrap_or_else(|| "终端".to_string());
            if self.runtime.close_terminal(host_id, terminal_id) {
                self.pending_focus_terminal = true;
                self.set_notice(
                    NoticeKind::Info,
                    format!("已关闭页签「{title}」；其余页签与主机不受影响。"),
                );
            }
            return;
        }
        let target = self
            .active_workspace_host()
            .map(str::to_string)
            .and_then(|host| {
                self.runtime
                    .workspace(&host)
                    .and_then(|ws| ws.active_terminal.clone())
                    .map(|tid| (host, tid))
            });
        if let Some((host, tid)) = target {
            if self.real_ssh.contains(&host) {
                self.real_ssh_close_terminal(&host, &tid);
            } else if let Some(ws) = self.runtime.workspace(&host) {
                if let Some(title) = ws.terminal(&tid).map(|t| t.title.clone()) {
                    self.runtime.close_terminal(&host, &tid);
                    self.pending_focus_terminal = true;
                    self.set_notice(
                        NoticeKind::Info,
                        format!("已关闭当前页签「{title}」；其余页签和主机保持不变。"),
                    );
                }
            }
        }
    }

    fn perform_interrupt(&mut self) {
        if self.real_terminal_focused().is_some() {
            self.real_ssh_interrupt();
            return;
        }
        let host = self.active_workspace_host().map(str::to_string);
        if let Some(host) = host {
            if let Some(ws) = self.runtime.workspace_mut(&host) {
                if let Some(term) = ws.active_terminal_mut() {
                    term.input.clear();
                    term.lines.push(crate::workspace::TerminalLine::new(
                        crate::workspace::LineKind::System,
                        "^C",
                    ));
                    term.scroll_to_bottom = true;
                }
            }
            self.set_notice(
                NoticeKind::Info,
                "已向演示终端发送中断（^C）；不涉及任何真实进程。",
            );
        }
    }

    fn perform_copy_terminal_text(&mut self, ctx: &Context) {
        if self.real_ssh_copy_screen(ctx) {
            return;
        }
        self.set_notice(
            NoticeKind::Info,
            "当前没有可复制的终端文本；真实终端请先选中文本再按复制快捷键。",
        );
    }

    fn perform_paste_terminal_text(&mut self) {
        if self.real_terminal_focused().is_some() {
            self.set_notice(
                NoticeKind::Info,
                "已接收到粘贴事件；文本将写入当前远端终端。".to_string(),
            );
            return;
        }
        self.set_notice(
            NoticeKind::Info,
            "演示终端不支持粘贴；真实终端聚焦时可直接粘贴剪贴板内容。",
        );
    }

    fn perform_open_context_menu(&mut self, entry: Option<&ActionEntryTarget>, ctx: &Context) {
        // Pointer entries (right-click / ⋯ buttons) already captured their
        // exact object and anchor; make the menu appear for that capture.
        if let Some(ActionEntryTarget::ContextMenu { target, pos }) = entry {
            self.open_menu_captured(target.clone(), *pos);
            return;
        }
        if self.open_menu.is_none() {
            let pos = [ctx.screen_rect().center().x - 60.0, 140.0];
            let target = if self.mode == Mode::Ssh {
                match (
                    self.active_workspace_host(),
                    self.runtime
                        .workspace(self.active_workspace_host().unwrap_or(""))
                        .and_then(|w| w.active_terminal.clone()),
                ) {
                    (Some(host), Some(term)) => {
                        // Shift+F10 targets the focused terminal object:
                        // the body while the terminal input/body has focus,
                        // otherwise the active tab. Body menus also expose
                        // rename/close actions so tab operations stay reachable.
                        if self.last_focus_region == FocusRegion::Terminal {
                            Some(MenuTarget::TerminalBody {
                                host_id: host.to_string(),
                                terminal_id: term,
                            })
                        } else {
                            Some(MenuTarget::TerminalTab {
                                host_id: host.to_string(),
                                terminal_id: term,
                            })
                        }
                    }
                    _ => Some(MenuTarget::TreeBlank {
                        kind: GroupKind::Ssh,
                    }),
                }
            } else if DATABASE_ENTRY_ENABLED {
                Some(MenuTarget::TreeBlank {
                    kind: GroupKind::Database,
                })
            } else {
                None
            };
            if let Some(target) = target {
                self.open_menu_captured(target, pos);
            }
        }
    }

    fn apply_shortcut(&mut self, action: ShortcutAction, ctx: &Context) {
        let Some(action_id) = action.action_id() else {
            // Ctrl+Shift+F is still classified so the app can explain the
            // gap, but an action without a real implementation is not
            // registered and never appears in a savable shortcut draft.
            if action == ShortcutAction::Find {
                self.set_notice(
                    NoticeKind::Info,
                    "终端查找尚未实现，不影响当前会话输入输出。",
                );
            }
            return;
        };
        let outcome =
            self.dispatch_registered_action(&action_id, ActionTrigger::Shortcut, None, &[], ctx);
        self.report_action_outcome(&outcome);
    }

    /// Handles Escape for the highest open UI layer. Returns true only when an
    /// overlay or focus mode actually consumed it. Callers must remove that
    /// already-handled key event before terminal input processing; otherwise an
    /// Escape that closed a modal would also be sent to the remote PTY.
    fn handle_escape(&mut self) -> bool {
        if self.dismiss_real_ssh_modal() {
            return true;
        }
        if self.dismiss_database_modal() {
            return true;
        }
        // Priority: modal dialog, settings, context menu, host switcher, drawer, focus mode.
        if self.dialog.is_some() {
            self.revoke_pending_confirmation();
            self.schedule_dialog_focus_restore();
            self.dialog = None;
            self.focus_dialog_first = false;
            return true;
        }
        if self.settings_open {
            if self.handle_settings_overlay_escape() {
                return true;
            }
            self.dismiss_settings(SettingsDismissReason::Escape);
            return true;
        }
        if self.open_menu.is_some() {
            self.close_menu();
            return true;
        }
        if self.host_switcher_open {
            self.host_switcher_open = false;
            self.switcher_rect = None;
            return true;
        }
        if self.open_drawer.is_some() {
            self.open_drawer = None;
            return true;
        }
        if let Some(host) = self.active_host.clone() {
            return self.focus_hosts.remove(&host);
        }
        false
    }

    fn dismiss_on_pointer_press(&mut self, ctx: &Context) {
        let pressed = ctx.input(|i| i.pointer.any_pressed());
        if !pressed {
            return;
        }
        let Some(pos) = ctx.input(|i| i.pointer.interact_pos()) else {
            return;
        };
        let inside = |r: Option<Rect>| r.map(|r| r.contains(pos)).unwrap_or(false);
        if self.open_menu.is_some() && !inside(self.menu_rect) {
            self.close_menu();
        }
        if self.host_switcher_open
            && !inside(self.switcher_rect)
            && !inside(self.switcher_button_rect)
        {
            self.host_switcher_open = false;
            self.switcher_rect = None;
        }
    }

    // ------------------------------------------------------------ menu actions

    pub(super) fn perform_action(&mut self, action: MenuAction, ctx: &Context) {
        // The clicked entry was evaluated with target facts derived from the
        // open menu's captured target. Rebuild the same facts with the shared
        // helper before closing the menu and pass them into the registry
        // dispatch, so the gate and the executed action see one context.
        let menu_target = self.open_menu.as_ref().map(|menu| menu.target.clone());
        let target_conditions = menu_target
            .as_ref()
            .map(|target| {
                let menu_ctx = self.menu_context();
                target_conditions_for_action(&action, target, &menu_ctx)
            })
            .unwrap_or_default();
        self.close_menu();
        // Withdrawn database menu variants (M1-01) have no registered id and
        // stay inert even when an old in-memory MenuAction is dispatched.
        let Some(action_id) = action.action_id() else {
            return;
        };
        // Every real menu entry shares the registry gate and executor queue
        // with shortcuts/buttons. The captured MenuAction travels as entry
        // payload, so the legacy task functions never read an active-tab guess.
        let entry = ActionEntryTarget::Menu(action);
        let outcome = self.dispatch_registered_action(
            &action_id,
            ActionTrigger::Menu,
            Some(&entry),
            &target_conditions,
            ctx,
        );
        self.report_action_outcome(&outcome);
    }

    /// Executes one registered menu-only action. Reached only from the
    /// registry executor queue (`execute_registered_action`), so permission,
    /// confirmation, IME and known-action gates are the shared M1-07 ones.
    /// The dialog, confirmation-token and version-bound flows below are the
    /// same implementations the old direct match used.
    fn perform_menu_only_action(&mut self, action: MenuAction, ctx: &Context) {
        match action {
            MenuAction::CopyTerminal { .. } | MenuAction::CloseTerminal { .. } => {
                // These ids route to the shared terminal.new/close kernels in
                // `execute_registered_action`; the menu-only fallback never sees
                // them.
            }
            MenuAction::CloseWorkspace { .. } => {
                // Routed to the shared workspace.close kernel in
                // `execute_registered_action`; never reached here.
            }
            MenuAction::NewGroup { kind, parent_id } => {
                self.open_group_dialog(kind, None, parent_id);
            }
            MenuAction::RenameGroup { kind, id } => {
                if let Some(g) = self.config.group(&id).cloned() {
                    self.open_group_dialog(kind, Some(id), g.parent_id.clone());
                }
            }
            MenuAction::MoveGroup { kind, id } => {
                self.open_move_group_dialog(kind, id);
            }
            MenuAction::DeleteGroup { kind, id } => {
                // Record the group's persistent manage button as the pre-dialog
                // focus owner while the menu item still exists.
                let opener = Self::delete_group_opener_id(kind, &id);
                ctx.memory_mut(|memory| memory.request_focus(opener));
                self.open_delete_group_confirm(kind, id);
            }
            MenuAction::AddSshHost { group_id } => {
                self.open_ssh_host_dialog(None, group_id);
            }
            MenuAction::EditSshHost { id } => {
                let group = self.config.host(&id).and_then(|h| h.group_id.clone());
                self.open_ssh_host_dialog(Some(id), group);
            }
            // Withdrawn database menu variants have no registered id
            // (MenuAction::action_id is None) and can never reach the registry
            // executor. Kept inert here to preserve an exhaustive match.
            MenuAction::AddDbConfig { .. }
            | MenuAction::EditDbConfig { .. }
            | MenuAction::MoveDbConfig { .. } => {}
            MenuAction::MoveSshHost { id } => self.open_move_ssh_host_dialog(id),
            MenuAction::OpenSshHost { id } => {
                self.host_switcher_open = false;
                self.switcher_rect = None;
                self.open_ssh_host(&id);
            }
            MenuAction::DeleteSshHost { id } => {
                // Keep the host row manage button as the pre-dialog focus owner
                // while the menu item still exists; cancel/Esc returns to it.
                let opener = Self::delete_host_opener_id(&id);
                ctx.memory_mut(|memory| memory.request_focus(opener));
                self.open_delete_ssh_host_confirm(id);
            }
            MenuAction::CloseOtherTerminals { host_id, keep_id } => {
                if let Some(count) = self.runtime.close_other_terminals(&host_id, &keep_id) {
                    self.pending_focus_terminal = true;
                    if count > 0 {
                        self.set_notice(
                            NoticeKind::Info,
                            format!("已关闭其他 {count} 个页签；当前页签与主机保留。"),
                        );
                    }
                }
            }
            MenuAction::RenameTerminal {
                host_id,
                terminal_id,
            } => {
                self.open_rename_terminal_dialog(host_id, terminal_id);
            }
            MenuAction::SimulateReconnect { host_id } => {
                if let Some(gen) = self.runtime.simulate_reconnect(&host_id) {
                    let pending = self.runtime.pending_count();
                    self.set_notice(
                        NoticeKind::Info,
                        format!("已模拟重连：连接代际更新为 {gen}。旧代际的 {pending} 条延迟事件到达后会被丢弃，不重放输入。"),
                    );
                }
            }
            MenuAction::NewTerminalAtDir { host_id, dir } => {
                if let Some(id) = self.runtime.new_terminal_in_dir(&host_id, Some(&dir)) {
                    self.pending_focus_terminal = true;
                    self.set_notice(
                        NoticeKind::Success,
                        format!("已在演示目录 {dir} 新建独立终端页签（{id}）。"),
                    );
                }
            }
            MenuAction::OpenDirectory { host_id, path } => {
                if let Some(ws) = self.runtime.workspace_mut(&host_id) {
                    ws.file_dir = path;
                    ws.selected_file = None;
                    ws.file_scroll_y = 0.0;
                }
            }
            MenuAction::OpenFilePreview { host_id, path } => {
                self.open_preview_dialog(host_id, path);
            }
            MenuAction::CopyFilePath { host_id, path } => {
                let _ = host_id;
                ctx.copy_text(path.clone());
                self.set_notice(
                    NoticeKind::Success,
                    format!("已复制演示路径：{path}（未访问远端文件）。"),
                );
            }
            MenuAction::RefreshFiles { host_id } => {
                let _ = host_id;
                self.set_notice(
                    NoticeKind::Info,
                    "演示文件列表已刷新（模拟数据，不访问网络）。",
                );
            }
            MenuAction::ToggleHiddenFiles => {
                let target_hidden = !self.settings.show_hidden_files;
                if self.apply_single_setting_change(ctx, |snapshot| {
                    snapshot.ssh.show_hidden_files = target_hidden;
                }) {
                    self.real_sftp_reconcile_selection();
                    self.set_notice(
                        NoticeKind::Info,
                        if target_hidden {
                            "已显示隐藏文件（点文件）。"
                        } else {
                            "已隐藏点文件。"
                        },
                    );
                }
            }
            MenuAction::ClearTerminal {
                host_id,
                terminal_id,
            } => {
                if let Some(ws) = self.runtime.workspace_mut(&host_id) {
                    if let Some(term) = ws.terminal_mut(&terminal_id) {
                        term.lines.clear();
                        term.scroll_y = 0.0;
                        term.scroll_to_bottom = false;
                    }
                }
            }
            MenuAction::ResetLayoutForHost { host_id } => {
                self.reset_layout_for_host(&host_id);
            }
            MenuAction::RealOpenDirectory { host_id, path } => {
                self.real_sftp_open_directory(&host_id, path);
            }
            MenuAction::RealCopyPath { host_id: _, path } => {
                self.real_sftp_copy_path(ctx, &path);
            }
            MenuAction::RealRefreshFiles { host_id } => {
                self.real_sftp_refresh(&host_id);
            }
            MenuAction::RealDownload {
                host_id,
                remote_path,
            } => {
                self.real_transfer_open_download(&host_id, &remote_path);
            }
            MenuAction::RealUploadHere { host_id } => {
                let dir = self
                    .real_ssh
                    .sftp
                    .get(&host_id)
                    .and_then(|state| state.current_path.clone())
                    .unwrap_or_default();
                self.real_transfer_open_upload(&host_id, &dir);
            }
            MenuAction::RealCopy { host_id, paths } => {
                self.real_transfer_open_clipboard(&host_id, paths, false);
            }
            MenuAction::RealCut { host_id, paths } => {
                self.real_transfer_open_clipboard(&host_id, paths, true);
            }
            MenuAction::RealPaste { host_id } => {
                self.real_transfer_open_paste(&host_id);
            }
            MenuAction::RealEditOpen { host_id, path } => {
                self.real_ops_open_editor(&host_id, &path, false);
            }
            MenuAction::RealRenameOpen { host_id, path } => {
                self.real_ops_open_rename(&host_id, &path);
            }
            MenuAction::RealPermissionsOpen { host_id, path } => {
                self.real_ops_open_permissions(&host_id, &path);
            }
            MenuAction::RealDeleteOpen {
                host_id,
                path,
                is_dir,
            } => {
                self.real_ops_open_delete(&host_id, &path, is_dir);
            }
            MenuAction::RealMkdirOpen { host_id } => {
                self.real_ops_open_mkdir(&host_id);
            }
            MenuAction::RealCreateFileOpen { host_id } => {
                self.real_ops_open_create_file(&host_id);
            }
        }
    }

    // -------------------------------------------------------------- dialog ops

    /// Effective M1 settings snapshot: legacy Settings plus the saved
    /// shortcut bindings that drive the real shortcut route.
    pub fn effective_settings_snapshot(&self) -> SettingsSnapshot {
        let mut snapshot = SettingsSnapshot::from_settings(&self.settings);
        snapshot.shortcuts = self.shortcut_settings.clone();
        snapshot
    }

    /// Effective persisted shortcut bindings driving the real keyboard route.
    pub fn effective_shortcut_settings(&self) -> &ShortcutsSettings {
        &self.shortcut_settings
    }

    pub(super) fn open_settings(&mut self) {
        self.revoke_pending_confirmation();
        self.dialog_focus_return = None;
        self.dialog = None;
        self.close_menu();
        self.host_switcher_open = false;
        self.open_drawer = None;
        // 首次打开（或 selftest 直接置位后的补建）必须从有效设置建立全新
        // 草稿；如果窗口已经打开，保留用户正在编辑的同一份草稿。
        if !self.settings_open || self.settings_draft.is_none() {
            self.settings_error = None;
            self.restore_defaults_prompt = None;
            self.restore_defaults_feedback = None;
            self.settings_draft = Some(SettingsDraft::new(self.effective_settings_snapshot()));
        }
        self.settings_open = true;
    }

    pub(super) fn close_settings(&mut self) {
        // 关闭窗口/再次点击工具栏“设置”与 Esc 一样丢弃草稿，绝不隐式保存。
        self.dismiss_settings(SettingsDismissReason::CloseWindow);
    }

    /// Applies a mutation that creates a new object or is not bound to an
    /// existing target (kept for self-test setup and simple additions).
    pub(super) fn apply_config<R>(
        &mut self,
        mutate: impl FnMut(&mut ConfigState) -> Result<R, crate::config::ConfigError>,
    ) -> Result<R, String> {
        self.apply_config_checked(None, mutate)
    }

    /// Reads the latest committed snapshot and makes it the application's
    /// committed state (data **and** revision together). On failure leaves
    /// `self.config` untouched but blocks further writes until a later refresh
    /// succeeds, so old data can never be paired with a newer revision.
    fn refresh_committed_config(&mut self) -> Result<ConfigState, String> {
        match self.store.load_config() {
            Ok(fresh) => {
                self.config = fresh.clone();
                self.config_requires_refresh = false;
                Ok(fresh)
            }
            Err(e) => {
                self.config_requires_refresh = true;
                Err(format!("读取最新配置失败：{e}"))
            }
        }
    }

    /// Applies a configuration mutation using explicit snapshot revisions.
    ///
    /// `original` is the object snapshot captured when an edit/move dialog was
    /// opened. It is checked before any write and again after a revision
    /// conflict. If the object changed (or disappeared) in the meantime, the
    /// save is refused even when the local draft is unchanged.
    ///
    /// Every conflict reload is committed into `self.config` immediately
    /// (data plus the revision read in the same transaction). A failed refresh
    /// sets `config_requires_refresh` and blocks all writes until a later
    /// refresh succeeds. Unrelated concurrent additions are rebased and merged;
    /// target/ID overlap and retry exhaustion are rejected after the refresh.
    pub(super) fn apply_config_checked<R>(
        &mut self,
        original: Option<&ConfigTarget>,
        mut mutate: impl FnMut(&mut ConfigState) -> Result<R, crate::config::ConfigError>,
    ) -> Result<R, String> {
        const MAX_ATTEMPTS: usize = 6;
        if self.config_requires_refresh {
            if let Err(e) = self.refresh_committed_config() {
                let msg = format!(
                    "配置状态尚未与存储同步，已暂停保存：{e}。请解除占用后重试，刷新成功后才能继续保存。"
                );
                self.set_notice(NoticeKind::Warn, msg.clone());
                return Err(msg);
            }
        }
        let mut base = self.config.clone();
        let mut conflict_retries = 0usize;
        for attempt in 0..MAX_ATTEMPTS {
            if let Some(original) = original {
                if !original.still_matches(&base) {
                    if let Err(e) = self.refresh_committed_config() {
                        let msg = format!(
                            "目标配置可能已被另一个实例修改，但{e}。为防止覆盖，已暂停配置保存；请解除占用后重试，刷新成功后才能继续保存。"
                        );
                        self.set_notice(NoticeKind::Warn, msg.clone());
                        return Err(msg);
                    }
                    return Err(self.announce_stale_target());
                }
            }
            let mut next = base.clone();
            let value = match mutate(&mut next) {
                Ok(value) => value,
                Err(err) => {
                    if attempt > 0 {
                        // Previous conflict reloads already synced self.config
                        // to base; keep that committed state on a validation error.
                        self.config = base;
                        self.config_requires_refresh = false;
                    }
                    return Err(err.to_string());
                }
            };
            match self.store.save_config(&next) {
                Ok(saved) => {
                    // save_config returns the committed snapshot with revision + 1.
                    self.config = saved;
                    self.config_requires_refresh = false;
                    if conflict_retries > 0 {
                        self.set_notice(
                            NoticeKind::Success,
                            "检测到另一个实例的更改；已保留对方的数据并合并保存本次修改。",
                        );
                    }
                    return Ok(value);
                }
                Err(StoreError::Conflict { .. }) => {
                    conflict_retries += 1;
                    let fresh = match self.refresh_committed_config() {
                        Ok(fresh) => fresh,
                        Err(e) => {
                            let msg = format!(
                                "配置已被另一个实例修改，但{e}。为防止覆盖，已暂停配置保存；请解除占用后重试，刷新成功后才能继续保存。"
                            );
                            self.set_notice(NoticeKind::Warn, msg.clone());
                            return Err(msg);
                        }
                    };
                    // self.config is now a fresh committed snapshot (data + exact
                    // revision). A later failed write will not revert this sync.
                    if let Some(original) = original {
                        if !original.still_matches(&fresh) {
                            return Err(self.announce_stale_target());
                        }
                    } else {
                        let mine = config_changes(&base, &next);
                        let theirs = config_changes(&base, &fresh);
                        if mine.overlaps(&theirs) {
                            let msg = "配置已被另一个实例修改，本次未覆盖对方更改。请核对最新内容后重新提交。".to_string();
                            self.set_notice(NoticeKind::Warn, msg.clone());
                            return Err(msg);
                        }
                    }
                    if attempt + 1 == MAX_ATTEMPTS {
                        let msg = "配置保存冲突重试次数已达上限，本次未写入；界面已刷新为最新配置，请核对后重新提交。".to_string();
                        self.set_notice(NoticeKind::Warn, msg.clone());
                        return Err(msg);
                    }
                    base = fresh;
                }
                Err(err) => return Err(err.to_string()),
            }
        }
        if let Err(e) = self.refresh_committed_config() {
            return Err(format!(
                "配置保存冲突重试仍未成功，且{e}。已暂停配置保存，请重试刷新。"
            ));
        }
        Err("配置保存冲突重试次数已达上限，本次未写入；请核对最新内容后重新提交。".to_string())
    }

    fn announce_stale_target(&mut self) -> String {
        let msg = "目标配置已在另一个实例中被修改或删除，本次未保存，也未覆盖对方更改。界面已刷新为最新配置；你的草稿仍保留在表单中，请先取消并重新打开查看最新内容后再编辑。".to_string();
        self.set_notice(NoticeKind::Warn, msg.clone());
        msg
    }

    /// All currently open workspace ids from the demo/state runtime and the
    /// active real-SSH workspaces. This is the authoritative "in use" input
    /// for host-config deletion; it never guesses from active tabs or names.
    pub(super) fn open_workspace_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.runtime.workspace_ids().to_vec();
        ids.extend(self.real_ssh.workspaces.keys().cloned());
        ids.sort();
        ids.dedup();
        ids
    }

    /// Executes a delete-host confirmation only while the persisted host
    /// snapshot and its set of using workspaces still equal the captured
    /// scope. In-use workspaces are rejected by `ConfigState::delete_ssh_host`
    /// with the workspace list and never written; stale scopes rebuild the
    /// dialog instead of guessing. Group/tag definitions and known_hosts trust
    /// records are not part of ConfigState and remain untouched.
    pub(super) fn delete_ssh_host_confirmed(
        &mut self,
        expected: &HostDeleteScope,
    ) -> DeleteConfirmOutcome {
        const MAX_ATTEMPTS: usize = 6;
        let id = expected.host.id.clone();
        if self.config_requires_refresh {
            if let Err(e) = self.refresh_committed_config() {
                return DeleteConfirmOutcome::Rejected(format!(
                    "配置状态尚未与存储同步，已暂停保存：{e}。请解除占用后重试，刷新成功后才能继续保存。"
                ));
            }
        }
        let mut base = self.config.clone();
        for attempt in 0..MAX_ATTEMPTS {
            let open_workspace_ids = self.open_workspace_ids();
            if base
                .ssh_host_delete_scope(&id, &open_workspace_ids)
                .as_ref()
                != Some(expected)
            {
                return match self.refresh_committed_config() {
                    Ok(_) => DeleteConfirmOutcome::Stale,
                    Err(e) => {
                        let msg = format!(
                            "目标配置可能已被另一个实例或工作区状态改变，但{e}。为防止覆盖，已暂停配置保存；请解除占用后重试，刷新成功后才能继续保存。"
                        );
                        self.set_notice(NoticeKind::Warn, msg.clone());
                        DeleteConfirmOutcome::Rejected(msg)
                    }
                };
            }
            let mut next = base.clone();
            let report = match next.delete_ssh_host(&id, &open_workspace_ids) {
                Ok(report) => report,
                Err(err) => {
                    if attempt > 0 {
                        self.config = base;
                        self.config_requires_refresh = false;
                    }
                    return DeleteConfirmOutcome::Rejected(err.to_string());
                }
            };
            match self.store.save_config(&next) {
                Ok(saved) => {
                    self.config = saved;
                    self.config_requires_refresh = false;
                    if self.selected_ssh_host.as_deref() == Some(id.as_str()) {
                        self.selected_ssh_host =
                            self.config.ssh_hosts.first().map(|host| host.id.clone());
                    }
                    self.layouts.remove(&id);
                    self.focus_hosts.remove(&id);
                    return DeleteConfirmOutcome::DeletedHost(report);
                }
                Err(StoreError::Conflict { .. }) => {
                    let fresh = match self.refresh_committed_config() {
                        Ok(fresh) => fresh,
                        Err(e) => {
                            let msg = format!(
                                "配置已被另一个实例修改，但{e}。为防止覆盖，已暂停配置保存；请解除占用后重试，刷新成功后才能继续保存。"
                            );
                            self.set_notice(NoticeKind::Warn, msg.clone());
                            return DeleteConfirmOutcome::Rejected(msg);
                        }
                    };
                    let open_after_refresh = self.open_workspace_ids();
                    if fresh
                        .ssh_host_delete_scope(&id, &open_after_refresh)
                        .as_ref()
                        != Some(expected)
                    {
                        return DeleteConfirmOutcome::Stale;
                    }
                    if attempt + 1 == MAX_ATTEMPTS {
                        self.set_notice(
                            NoticeKind::Warn,
                            "删除确认重试次数已达上限，本次未删除；界面已刷新为最新配置，请重新核对后确认。"
                                .to_string(),
                        );
                        return DeleteConfirmOutcome::Stale;
                    }
                    base = fresh;
                }
                Err(err) => return DeleteConfirmOutcome::Rejected(err.to_string()),
            }
        }
        if let Err(e) = self.refresh_committed_config() {
            return DeleteConfirmOutcome::Rejected(format!(
                "删除确认重试仍未成功，且{e}。已暂停配置保存，请重试刷新。"
            ));
        }
        DeleteConfirmOutcome::Stale
    }

    /// Executes a delete-group confirmation only while the persisted group,
    /// its destination and its affected member/subgroup ID sets still equal
    /// the captured scope. Unrelated concurrent changes can be rebased; any
    /// change to the confirmed scope returns `Stale` without writing, and
    /// the caller rebuilds the dialog from the refreshed configuration.
    ///
    /// Conflict reloads are committed into `self.config` immediately. A
    /// failed reload blocks writes until a successful refresh; a busy write
    /// after a successful reload leaves the fresh snapshot in place.
    pub(super) fn delete_group_confirmed(
        &mut self,
        expected: &GroupDeleteScope,
    ) -> DeleteConfirmOutcome {
        const MAX_ATTEMPTS: usize = 6;
        let kind = expected.kind;
        let id = expected.group.id.clone();
        if self.config_requires_refresh {
            if let Err(e) = self.refresh_committed_config() {
                return DeleteConfirmOutcome::Rejected(format!(
                    "配置状态尚未与存储同步，已暂停保存：{e}。请解除占用后重试，刷新成功后才能继续保存。"
                ));
            }
        }
        let mut base = self.config.clone();
        for attempt in 0..MAX_ATTEMPTS {
            if base.delete_group_scope(kind, &id).as_ref() != Some(expected) {
                return match self.refresh_committed_config() {
                    Ok(_) => DeleteConfirmOutcome::Stale,
                    Err(e) => {
                        let msg = format!(
                            "目标配置可能已被另一个实例修改，但{e}。为防止覆盖，已暂停配置保存；请解除占用后重试，刷新成功后才能继续保存。"
                        );
                        self.set_notice(NoticeKind::Warn, msg.clone());
                        DeleteConfirmOutcome::Rejected(msg)
                    }
                };
            }
            let mut next = base.clone();
            let report = match next.delete_group(kind, &id) {
                Ok(report) => report,
                Err(err) => {
                    if attempt > 0 {
                        self.config = base;
                        self.config_requires_refresh = false;
                    }
                    return DeleteConfirmOutcome::Rejected(err.to_string());
                }
            };
            match self.store.save_config(&next) {
                Ok(saved) => {
                    self.config = saved;
                    self.config_requires_refresh = false;
                    return DeleteConfirmOutcome::Deleted(report);
                }
                Err(StoreError::Conflict { .. }) => {
                    let fresh = match self.refresh_committed_config() {
                        Ok(fresh) => fresh,
                        Err(e) => {
                            let msg = format!(
                                "配置已被另一个实例修改，但{e}。为防止覆盖，已暂停配置保存；请解除占用后重试，刷新成功后才能继续保存。"
                            );
                            self.set_notice(NoticeKind::Warn, msg.clone());
                            return DeleteConfirmOutcome::Rejected(msg);
                        }
                    };
                    if fresh.delete_group_scope(kind, &id).as_ref() != Some(expected) {
                        return DeleteConfirmOutcome::Stale;
                    }
                    if attempt + 1 == MAX_ATTEMPTS {
                        self.set_notice(
                            NoticeKind::Warn,
                            "删除确认重试次数已达上限，本次未删除；界面已刷新为最新配置，请重新核对后确认。"
                                .to_string(),
                        );
                        return DeleteConfirmOutcome::Stale;
                    }
                    base = fresh;
                }
                Err(err) => return DeleteConfirmOutcome::Rejected(err.to_string()),
            }
        }
        if let Err(e) = self.refresh_committed_config() {
            return DeleteConfirmOutcome::Rejected(format!(
                "删除确认重试仍未成功，且{e}。已暂停配置保存，请重试刷新。"
            ));
        }
        DeleteConfirmOutcome::Stale
    }

    /// Called when a modal dialog is opened so background shortcuts are skipped
    /// and a text field can claim focus.
    fn start_dialog(&mut self, dialog: Dialog) {
        self.revoke_pending_confirmation();
        if !matches!(dialog, Dialog::Confirm(_)) {
            self.dialog_focus_return = None;
        }
        self.dialog = Some(dialog);
        self.focus_dialog_first = true;
        self.close_menu();
        self.host_switcher_open = false;
        self.open_drawer = None;
        self.divider_drag = None;
        self.suppress_shortcuts_once = true;
    }

    /// Queue egui focus to return to the control that opened a confirmation.
    /// Applied at the start of the next update so the target widget exists.
    fn schedule_dialog_focus_restore(&mut self) {
        if let Some(focus_id) = self.dialog_focus_return.take() {
            self.pending_focus_restore = Some(focus_id);
        }
    }

    pub(super) fn close_dialog(&mut self) {
        self.revoke_pending_confirmation();
        self.schedule_dialog_focus_restore();
        self.dialog = None;
        self.focus_dialog_first = false;
        if let Some(host) = self.active_workspace_host().map(str::to_string) {
            let _ = host;
            self.pending_focus_terminal = true;
        }
    }

    // ---------------------------------------------------------------- main loop

    fn handle_screenshot_events(&mut self, ctx: &Context) {
        if self.screenshot_dir.is_none() {
            return;
        }
        let events = ctx.input(|i| i.events.clone());
        for event in events {
            if let egui::Event::Screenshot { image, .. } = event {
                if let Some(dir) = &self.screenshot_dir {
                    let path = dir.join(format!("shot-{:03}.png", self.screenshot_counter));
                    let size = image.size;
                    let saved = image::save_buffer(
                        &path,
                        image.as_raw(),
                        size[0] as u32,
                        size[1] as u32,
                        image::ColorType::Rgba8,
                    );
                    match saved {
                        Ok(()) => {
                            self.screenshot_counter += 1;
                            self.set_notice(
                                NoticeKind::Success,
                                format!("已保存界面截图：{}", path.display()),
                            );
                        }
                        Err(e) => {
                            self.set_notice(NoticeKind::Warn, format!("界面截图保存失败：{e}"));
                        }
                    }
                }
            }
        }
    }

    fn handle_due_events(&mut self) {
        let report = self.runtime.deliver_due(Instant::now());
        if report.stale > 0 || report.unknown > 0 {
            self.set_notice(
                NoticeKind::Info,
                format!(
                    "已隔离 {} 条旧代际或已关闭目标的延迟事件；有效结果只进入原工作区。",
                    report.stale + report.unknown
                ),
            );
        }
    }

    fn main_area(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let modal_open = self.dialog.is_some() || self.settings_open || self.real_ssh.has_modal();
        if modal_open {
            ui.disable();
        }
        // Keep the main content below the top bar; content width drives adaptive layout.
        self.last_content_width = ui.max_rect().width();
        match self.mode {
            Mode::Ssh => self.ssh_main(ui, p),
            // M1-01：数据库入口已退出 1.0 产品界面；即使内部残留 Database 模式，
            // 也回退到 SSH 主界面，绝不渲染数据库工作区。
            Mode::Database if DATABASE_ENTRY_ENABLED => self.database_main(ui, p),
            Mode::Database => self.ssh_main(ui, p),
        }
    }
}

impl eframe::App for TermPierApp {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        if let Some(focus_id) = self.pending_focus_restore.take() {
            ctx.memory_mut(|memory| memory.request_focus(focus_id));
        }
        self.terminal_input_focused = false;
        self.ime_commit_this_frame = false;
        self.update_ime_state(ctx);
        self.poll_real_ssh(ctx);
        self.poll_database();
        self.dismiss_on_pointer_press(ctx);
        if !self.ime_composing && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            if self.handle_escape() {
                // An Escape that closed a UI layer belongs to that layer only.
                // Remove the already-handled press before the terminal reads this
                // frame's events, so focus restoration cannot leak ESC (0x1b) to
                // the remote PTY. Leave unhandled Esc untouched for the terminal.
                ctx.input_mut(|input| {
                    input.events.retain(|event| {
                        !matches!(
                            event,
                            egui::Event::Key {
                                key: egui::Key::Escape,
                                pressed: true,
                                ..
                            }
                        )
                    });
                });
            }
        }

        if self.screenshot_dir.is_some() {
            if ctx.input(|i| i.key_pressed(egui::Key::F12)) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
            }
            self.handle_screenshot_events(ctx);
        }
        let palette = theme::apply(ctx, self.settings.theme);
        self.handle_due_events();
        if self.runtime.pending_count() > 0 {
            ctx.request_repaint_after(Duration::from_millis(80));
        }
        if self.database_ui.has_pending() {
            ctx.request_repaint_after(Duration::from_millis(60));
        }

        let modal_open = self.dialog.is_some()
            || self.settings_open
            || self.real_ssh.has_modal()
            || self.database_ui.has_modal();
        if !modal_open {
            self.handle_shortcuts(ctx);
        }
        if let Some(notice) = &self.notice {
            if Instant::now() >= notice.expires_at {
                self.notice = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(120));
            }
        }

        let top_frame = egui::Frame::NONE.fill(palette.panel);
        egui::TopBottomPanel::top("tp_top_bar")
            .exact_height(56.0)
            .frame(top_frame)
            .show(ctx, |ui| {
                // Real-SSH modals (including the old-credential confirmation)
                // must block the host switcher/top-bar controls as well as the
                // disabled central area, so a pending confirmation cannot be
                // redirected to a different host behind the modal.
                if self.real_ssh.has_modal() || self.database_ui.has_modal() {
                    ui.disable();
                }
                self.top_bar(ui, &palette);
            });

        let status_frame = egui::Frame::NONE.fill(palette.strip);
        egui::TopBottomPanel::bottom("tp_status_bar")
            .exact_height(31.0)
            .frame(status_frame)
            .show(ctx, |ui| {
                if self.real_ssh.has_modal() || self.database_ui.has_modal() {
                    ui.disable();
                }
                self.status_bar(ui, &palette);
            });

        let central_frame = egui::Frame::NONE.fill(palette.bg);
        egui::CentralPanel::default()
            .frame(central_frame)
            .show(ctx, |ui| {
                self.main_area(ui, &palette);
            });

        // Overlays, lowest to highest: host switcher (foreground area), drawer,
        // context menu (tooltip), modal dialog/settings, toast.
        let modal_open = self.dialog.is_some()
            || self.settings_open
            || self.real_ssh.has_modal()
            || self.database_ui.has_modal();
        if !modal_open && self.host_switcher_open {
            self.show_host_switcher(ctx, &palette);
        }
        if !modal_open {
            self.show_drawer_overlay(ctx, &palette);
        }
        if !modal_open && self.open_menu.is_some() {
            if !self.is_menu_valid() {
                self.close_menu();
            } else {
                self.show_open_menu(ctx, &palette);
            }
        }
        if modal_open {
            self.show_modal(ctx, &palette);
        }
        self.show_real_ssh_overlays(ctx, &palette);
        self.show_database_modals(ctx, &palette);
        self.show_toast(ctx, &palette);

        let focused = ctx.memory(|m| m.focused());
        self.last_focus_region = if self.terminal_input_focused {
            FocusRegion::Terminal
        } else if focused.is_some() {
            FocusRegion::TextInput
        } else {
            FocusRegion::Other
        };
    }

    /// M1-T11: eframe exit hook. Cancels and releases only the real
    /// workspace generations that this app owns, then lets the worker drop.
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.shutdown_real_background_work();
    }
}

impl Drop for TermPierApp {
    fn drop(&mut self) {
        // Also covers exits that do not pass through eframe::App::on_exit
        // (tests, startup recovery wrapper). The shutdown path is idempotent.
        self.shutdown_real_background_work();
    }
}

#[cfg(test)]
mod m1_db_exit_tests {
    use super::*;
    use crate::cli::{CliOptions, RunConfig};
    use crate::model::{DbConfigDraft, DbEngine};

    #[test]
    fn database_mode_actions_and_dialogs_are_inert_and_old_config_stays_in_memory() {
        let dir = tempfile::tempdir().unwrap();
        let run = RunConfig::from_options(&CliOptions {
            demo: false,
            data_dir: Some(dir.path().into()),
            ..Default::default()
        });
        let mut store = Store::open(&run.db_path, run.profile).unwrap();
        let mut config = store.load_config().unwrap();
        let group = config
            .add_group(GroupKind::Database, "旧数据库分组", None)
            .unwrap();
        let db = config
            .add_db_config(DbConfigDraft {
                name: "旧订单库".into(),
                engine: DbEngine::PostgreSql,
                host: "db.internal".into(),
                port: Some(5432),
                username: "app".into(),
                database: "orders".into(),
                group_id: Some(group.id.clone()),
            })
            .unwrap();
        let saved = store.save_config(&config).unwrap();
        drop(store);

        let ctx = egui::Context::default();
        let mut app = TermPierApp::new(
            &eframe::CreationContext::_new_kittest(ctx.clone()),
            run.clone(),
        )
        .unwrap();
        let before = app.config.clone();

        // 内存中的旧数据库配置加载后仍完整保留（只读保留，不清理）。
        assert_eq!(app.mode, Mode::Ssh);
        assert_eq!(app.config, saved);
        assert_eq!(app.config.db_configs, vec![db.clone()]);
        assert!(app.config.group(&group.id).is_some());

        // 模式切换入口拒绝 Mode::Database。
        app.switch_mode(Mode::Database);
        assert_eq!(app.mode, Mode::Ssh);

        // 即使旧的数据库菜单动作在内存中残留，也不能执行或打开对话框。
        app.perform_action(MenuAction::AddDbConfig { group_id: None }, &ctx);
        assert!(app.dialog.is_none());
        app.perform_action(MenuAction::EditDbConfig { id: db.id.clone() }, &ctx);
        assert!(app.dialog.is_none());
        app.perform_action(MenuAction::MoveDbConfig { id: db.id.clone() }, &ctx);
        assert!(app.dialog.is_none());
        app.perform_action(
            MenuAction::NewGroup {
                kind: GroupKind::Database,
                parent_id: None,
            },
            &ctx,
        );
        assert!(app.dialog.is_none());
        app.perform_action(
            MenuAction::RenameGroup {
                kind: GroupKind::Database,
                id: group.id.clone(),
            },
            &ctx,
        );
        assert!(app.dialog.is_none());
        app.perform_action(
            MenuAction::MoveGroup {
                kind: GroupKind::Database,
                id: group.id.clone(),
            },
            &ctx,
        );
        assert!(app.dialog.is_none());
        app.perform_action(
            MenuAction::DeleteGroup {
                kind: GroupKind::Database,
                id: group.id.clone(),
            },
            &ctx,
        );
        assert!(app.dialog.is_none());

        // 旧的数据库对话框打开函数也不能被直接触发。
        app.open_db_dialog(None, None);
        assert!(app.dialog.is_none());
        app.open_db_dialog(Some(db.id.clone()), None);
        assert!(app.dialog.is_none());
        app.open_move_db_config_dialog(db.id.clone());
        assert!(app.dialog.is_none());
        app.open_group_dialog(GroupKind::Database, None, None);
        assert!(app.dialog.is_none());
        app.open_move_group_dialog(GroupKind::Database, group.id.clone());
        assert!(app.dialog.is_none());
        app.open_delete_group_confirm(GroupKind::Database, group.id.clone());
        assert!(app.dialog.is_none());

        // 真实 SSH 入口仍然正常：SSH 分组对话框可以打开。
        app.open_group_dialog(GroupKind::Ssh, None, None);
        assert!(app.dialog.is_some());
        app.close_dialog();
        assert!(app.dialog.is_none());

        assert_eq!(app.config, before);
        assert_eq!(app.config.db_configs.len(), 1);
        assert!(app.config.db_configs.iter().any(|c| c.id == db.id));
        // 磁盘上的旧配置同样没有被清空。
        let reloaded = Store::open(&run.db_path, run.profile)
            .unwrap()
            .load_config()
            .unwrap();
        assert_eq!(reloaded, before);
        assert_eq!(reloaded.db_configs, vec![db]);
    }
}

#[cfg(test)]
mod m1_real_ssh_actions_tests {
    use super::real_ssh::RealWorkspace;
    use super::*;
    use crate::cli::{CliOptions, RunConfig};
    use crate::ssh::SshStatus;
    use std::collections::{HashMap, HashSet};

    fn test_app() -> (tempfile::TempDir, TermPierApp) {
        let dir = tempfile::tempdir().unwrap();
        let run = RunConfig::from_options(&CliOptions {
            demo: false,
            data_dir: Some(dir.path().into()),
            ..Default::default()
        });
        let ctx = egui::Context::default();
        let app = TermPierApp::new(&eframe::CreationContext::_new_kittest(ctx), run).unwrap();
        (dir, app)
    }

    fn add_real_host(app: &mut TermPierApp, host: &str, generation: u64, terminals: &[&str]) {
        app.real_ssh.workspaces.insert(
            host.to_string(),
            RealWorkspace {
                config_host_id: format!("cfg-{host}"),
                display_name: host.to_string(),
                host: "192.0.2.1".to_string(),
                port: 22,
                username: "dev".to_string(),
                generation,
                status: SshStatus::Connected,
                route_step: None,
                terminal_requests: HashMap::new(),
                pending_opens: HashMap::new(),
                read_only: HashSet::new(),
                connecting_request: None,
                open_failure: None,
                last_sizes: HashMap::new(),
                last_resize_sent: HashMap::new(),
                scrollback: HashMap::new(),
            },
        );
        app.runtime
            .add_remote_workspace(host, "/home/dev", "dev", host);
        if let Some(ws) = app.runtime.workspace_mut(host) {
            ws.generation = generation;
        }
        for (index, terminal) in terminals.iter().enumerate() {
            app.runtime
                .add_remote_terminal(host, terminal, 80, 24)
                .expect("remote terminal inserted");
            app.real_ssh
                .workspaces
                .get_mut(host)
                .unwrap()
                .terminal_requests
                .insert((*terminal).to_string(), 7 + index as u64);
            app.real_ssh.screens.insert(
                (*terminal).to_string(),
                vt100::Parser::new(
                    std::num::NonZeroU16::new(24).unwrap(),
                    std::num::NonZeroU16::new(80).unwrap(),
                    0,
                ),
            );
        }
    }

    #[test]
    fn real_ssh_button_targets_use_captured_host_terminal_and_generation() {
        let (_dir, mut app) = test_app();
        let ctx = app.egui_ctx.clone();
        app.active_host = Some("host-a".to_string());
        add_real_host(&mut app, "host-a", 11, &["a1"]);
        add_real_host(&mut app, "host-b", 22, &["b1", "b2"]);
        let new_action = static_action_id(action_ids::TERMINAL_NEW);
        let close_action = static_action_id(action_ids::TERMINAL_CLOSE);

        // Stale generation: the action is dispatched, but the kernel rejects it
        // before staging anything on the newer connection.
        let stale = app.dispatch_button_action(
            &new_action,
            Some(ActionEntryTarget::ButtonRealNewTerminal {
                host_id: "host-b".into(),
                generation: 21,
            }),
            &ctx,
        );
        assert_eq!(stale.kind(), ActionResultKind::Executed);
        assert!(app.real_ssh.workspaces["host-a"].pending_opens.is_empty());
        assert!(app.real_ssh.workspaces["host-b"].pending_opens.is_empty());
        assert_eq!(app.action_executor_runs(&new_action), 1);

        // Explicit target host-b wins although active_host is host-a: never
        // guess the target from the active tab.
        let out = app.dispatch_button_action(
            &new_action,
            Some(ActionEntryTarget::ButtonRealNewTerminal {
                host_id: "host-b".into(),
                generation: 22,
            }),
            &ctx,
        );
        assert_eq!(out.kind(), ActionResultKind::Executed);
        assert_eq!(app.real_ssh.workspaces["host-b"].pending_opens.len(), 1);
        assert!(app.real_ssh.workspaces["host-a"].pending_opens.is_empty());
        {
            let last = app.action_dispatch_log().last().unwrap();
            assert_eq!(last.action, new_action);
            assert_eq!(last.trigger, ActionTrigger::Button);
            assert_eq!(last.result, ActionResultKind::Executed);
        }

        // A different host's captured target does not inherit host-b's pending guard.
        app.dispatch_button_action(
            &new_action,
            Some(ActionEntryTarget::ButtonRealNewTerminal {
                host_id: "host-a".into(),
                generation: 11,
            }),
            &ctx,
        );
        assert_eq!(app.real_ssh.workspaces["host-a"].pending_opens.len(), 1);
        assert_eq!(app.action_executor_runs(&new_action), 3);

        // Close: a stale generation does not touch the terminal.
        app.real_ssh.focus = Some(("host-b".into(), "b1".into()));
        app.dispatch_button_action(
            &close_action,
            Some(ActionEntryTarget::ButtonRealCloseTerminal {
                host_id: "host-b".into(),
                terminal_id: "b1".into(),
                generation: 21,
            }),
            &ctx,
        );
        assert!(app
            .runtime
            .workspace("host-b")
            .unwrap()
            .terminal("b1")
            .is_some());
        assert!(app.real_ssh.workspaces["host-b"]
            .terminal_requests
            .contains_key("b1"));
        assert!(app.real_ssh.screens.contains_key("b1"));
        assert!(app.real_ssh.focus.is_some());
        assert_eq!(app.action_executor_runs(&close_action), 1);

        // Exact captured tab on captured host/generation closes only b1.
        let out = app.dispatch_button_action(
            &close_action,
            Some(ActionEntryTarget::ButtonRealCloseTerminal {
                host_id: "host-b".into(),
                terminal_id: "b1".into(),
                generation: 22,
            }),
            &ctx,
        );
        assert_eq!(out.kind(), ActionResultKind::Executed);
        assert!(app
            .runtime
            .workspace("host-b")
            .unwrap()
            .terminal("b1")
            .is_none());
        assert!(app
            .runtime
            .workspace("host-b")
            .unwrap()
            .terminal("b2")
            .is_some());
        assert!(app
            .runtime
            .workspace("host-a")
            .unwrap()
            .terminal("a1")
            .is_some());
        let rb = &app.real_ssh.workspaces["host-b"];
        assert!(!rb.terminal_requests.contains_key("b1"));
        assert!(rb.terminal_requests.contains_key("b2"));
        assert!(!app.real_ssh.screens.contains_key("b1"));
        assert!(app.real_ssh.screens.contains_key("b2"));
        assert!(app.real_ssh.focus.is_none());
        {
            let last = app.action_dispatch_log().last().unwrap();
            assert_eq!(last.action, close_action);
            assert_eq!(last.trigger, ActionTrigger::Button);
            assert_eq!(last.result, ActionResultKind::Executed);
        }
        assert_eq!(app.action_executor_runs(&close_action), 2);

        // "Not the active tab": active host is host-b while the close target is
        // the captured host-a terminal; only a1 is closed.
        app.active_host = Some("host-b".to_string());
        app.dispatch_button_action(
            &close_action,
            Some(ActionEntryTarget::ButtonRealCloseTerminal {
                host_id: "host-a".into(),
                terminal_id: "a1".into(),
                generation: 11,
            }),
            &ctx,
        );
        assert!(app
            .runtime
            .workspace("host-a")
            .unwrap()
            .terminal("a1")
            .is_none());
        assert!(app
            .runtime
            .workspace("host-b")
            .unwrap()
            .terminal("b2")
            .is_some());
        assert_eq!(app.action_executor_runs(&close_action), 3);
    }
}
