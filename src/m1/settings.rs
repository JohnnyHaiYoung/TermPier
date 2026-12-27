//! M1-06: ten-section settings draft and the fixed save pipeline.
//!
//! The module is UI-independent. It keeps the effective settings (`baseline`),
//! a complete ten-section draft, transient UI state, located validation
//! errors, and an injected persistence/runtime callback boundary.
//!
//! The save order is fixed and fails fast at the first stage:
//!
//! ```text
//! structural validation -> cross-field validation -> shortcut conflict
//! -> persistence transaction -> apply runtime -> emit saved event
//! ```
//!
//! A failed validation keeps the whole draft untouched and returns issues
//! with a section and field path. A failed persistence callback skips runtime
//! application. If runtime application fails, both persistence and runtime are
//! compensated and no `saved` event is emitted; the draft stays dirty for a
//! retry. Successful saves update the baseline only after runtime application.
//! The legacy [`Settings`] model is reused through lossless conversions for
//! the five fields it owns today; the remaining sections extend the same
//! snapshot for the full ten-category draft.

use crate::model::{Settings, ThemeSetting};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};

/// Values offered for the terminal history limit (SET-02, in lines).
pub const SCROLLBACK_LINE_CHOICES: [u32; 4] = [1_000, 5_000, 10_000, 50_000];
/// Maximum number of custom highlight rules (SET-03).
pub const HIGHLIGHT_RULES_MAX: usize = 16;
/// Maximum number of keywords in one custom highlight rule (SET-03).
pub const HIGHLIGHT_KEYWORDS_PER_RULE_MAX: usize = 24;
/// Maximum number of bindings for one action (SET-05).
pub const SHORTCUT_BINDINGS_PER_ACTION_MAX: usize = 4;
/// Maximum automatic reconnect attempts.
pub const RECONNECT_ATTEMPTS_MAX: u8 = 10;
/// Lowest accepted monitor sampling interval.
pub const MONITOR_SAMPLE_INTERVAL_MIN_MS: u32 = 500;
/// Highest accepted monitor sampling interval.
pub const MONITOR_SAMPLE_INTERVAL_MAX_MS: u32 = 30_000;
/// Lowest global transfer concurrency.
pub const TRANSFER_CONCURRENCY_MIN: u8 = 1;
/// Highest global transfer concurrency.
pub const TRANSFER_CONCURRENCY_MAX: u8 = 8;
/// Upper keepalive bound, matching `Settings::sanitized`.
pub const KEEPALIVE_MAX_SECS: u32 = 3_600;
/// Upper app-lock idle timeout.
pub const APP_LOCK_TIMEOUT_MAX_MINUTES: u16 = 480;
/// Upper recent-connection history size.
pub const RECENT_HISTORY_LIMIT_MAX: u16 = 100;
/// Lowest UI scale percentage.
pub const UI_SCALE_MIN_PERCENT: u16 = 80;
/// Highest UI scale percentage.
pub const UI_SCALE_MAX_PERCENT: u16 = 150;

const SCHEME_NAME_MAX_CHARS: usize = 64;
const HIGHLIGHT_NAME_MAX_CHARS: usize = 64;
const HIGHLIGHT_KEYWORD_MAX_CHARS: usize = 64;
const ACTION_ID_MAX_CHARS: usize = 128;
const SHORTCUT_KEYS_MAX_CHARS: usize = 128;
const PATH_MAX_CHARS: usize = 1024;

/// The ten settings categories, in display order (SET-01).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingsSection {
    Appearance,
    Terminal,
    ColorsHighlight,
    Connection,
    Ssh,
    LocalTerminal,
    Shortcuts,
    Security,
    Data,
    About,
}

impl SettingsSection {
    /// All ten categories in the fixed display order.
    pub const ALL: [SettingsSection; 10] = [
        SettingsSection::Appearance,
        SettingsSection::Terminal,
        SettingsSection::ColorsHighlight,
        SettingsSection::Connection,
        SettingsSection::Ssh,
        SettingsSection::LocalTerminal,
        SettingsSection::Shortcuts,
        SettingsSection::Security,
        SettingsSection::Data,
        SettingsSection::About,
    ];

    /// Zero-based position in [`SettingsSection::ALL`].
    pub const fn index(self) -> usize {
        match self {
            SettingsSection::Appearance => 0,
            SettingsSection::Terminal => 1,
            SettingsSection::ColorsHighlight => 2,
            SettingsSection::Connection => 3,
            SettingsSection::Ssh => 4,
            SettingsSection::LocalTerminal => 5,
            SettingsSection::Shortcuts => 6,
            SettingsSection::Security => 7,
            SettingsSection::Data => 8,
            SettingsSection::About => 9,
        }
    }

    /// Stable machine-readable identifier used in serialized data and field paths.
    pub const fn slug(self) -> &'static str {
        match self {
            SettingsSection::Appearance => "appearance",
            SettingsSection::Terminal => "terminal",
            SettingsSection::ColorsHighlight => "colors_highlight",
            SettingsSection::Connection => "connection",
            SettingsSection::Ssh => "ssh",
            SettingsSection::LocalTerminal => "local_terminal",
            SettingsSection::Shortcuts => "shortcuts",
            SettingsSection::Security => "security",
            SettingsSection::Data => "data",
            SettingsSection::About => "about",
        }
    }

    /// User-facing category name.
    pub const fn label(self) -> &'static str {
        match self {
            SettingsSection::Appearance => "外观",
            SettingsSection::Terminal => "终端",
            SettingsSection::ColorsHighlight => "配色与高亮",
            SettingsSection::Connection => "连接",
            SettingsSection::Ssh => "SSH",
            SettingsSection::LocalTerminal => "本地终端",
            SettingsSection::Shortcuts => "快捷键",
            SettingsSection::Security => "安全",
            SettingsSection::Data => "数据",
            SettingsSection::About => "关于",
        }
    }

    /// Parses a stable slug back to a category.
    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug {
            "appearance" => Some(SettingsSection::Appearance),
            "terminal" => Some(SettingsSection::Terminal),
            "colors_highlight" => Some(SettingsSection::ColorsHighlight),
            "connection" => Some(SettingsSection::Connection),
            "ssh" => Some(SettingsSection::Ssh),
            "local_terminal" => Some(SettingsSection::LocalTerminal),
            "shortcuts" => Some(SettingsSection::Shortcuts),
            "security" => Some(SettingsSection::Security),
            "data" => Some(SettingsSection::Data),
            "about" => Some(SettingsSection::About),
            _ => None,
        }
    }
}

impl fmt::Display for SettingsSection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Appearance section. `theme` is the existing `model::Settings.theme` field.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceSettings {
    pub theme: ThemeSetting,
    pub ui_scale_percent: u16,
    pub reduce_motion: bool,
}

impl Default for AppearanceSettings {
    fn default() -> Self {
        Self {
            theme: ThemeSetting::System,
            ui_scale_percent: 100,
            reduce_motion: false,
        }
    }
}

/// Terminal section. `font_size` mirrors `model::Settings.terminal_font_size`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TerminalSettings {
    pub font_size: u16,
    /// History scrollback in lines; one of [`SCROLLBACK_LINE_CHOICES`].
    pub scrollback_lines: u32,
}

impl Default for TerminalSettings {
    fn default() -> Self {
        Self {
            font_size: 14,
            scrollback_lines: 10_000,
        }
    }
}

/// The eleven display colors offered to highlight rules (SET-03).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HighlightColor {
    Red,
    Yellow,
    Green,
    Cyan,
    Blue,
    Magenta,
    Orange,
    Purple,
    White,
    Gray,
    Accent,
}

impl HighlightColor {
    pub const ALL: [HighlightColor; 11] = [
        HighlightColor::Red,
        HighlightColor::Yellow,
        HighlightColor::Green,
        HighlightColor::Cyan,
        HighlightColor::Blue,
        HighlightColor::Magenta,
        HighlightColor::Orange,
        HighlightColor::Purple,
        HighlightColor::White,
        HighlightColor::Gray,
        HighlightColor::Accent,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            HighlightColor::Red => "红色",
            HighlightColor::Yellow => "黄色",
            HighlightColor::Green => "绿色",
            HighlightColor::Cyan => "青色",
            HighlightColor::Blue => "蓝色",
            HighlightColor::Magenta => "品红",
            HighlightColor::Orange => "橙色",
            HighlightColor::Purple => "紫色",
            HighlightColor::White => "白色",
            HighlightColor::Gray => "灰色",
            HighlightColor::Accent => "强调色",
        }
    }
}

/// One custom literal-keyword highlight rule. Order in the vector is priority.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HighlightRule {
    pub name: String,
    pub keywords: Vec<String>,
    pub color: HighlightColor,
    pub enabled: bool,
}

impl Default for HighlightRule {
    fn default() -> Self {
        Self {
            name: String::new(),
            keywords: Vec::new(),
            color: HighlightColor::Yellow,
            enabled: true,
        }
    }
}

/// Colors and highlighting section.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ColorsHighlightSettings {
    pub dark_scheme: String,
    pub light_scheme: String,
    pub highlight_enabled: bool,
    pub custom_rules: Vec<HighlightRule>,
}

impl Default for ColorsHighlightSettings {
    fn default() -> Self {
        Self {
            dark_scheme: "default-dark".into(),
            light_scheme: "default-light".into(),
            highlight_enabled: true,
            custom_rules: Vec::new(),
        }
    }
}

/// Policy for launching external programs from the terminal (SET-04).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ExternalLaunchPolicy {
    #[default]
    Ask,
    Open,
    Ignore,
}

impl ExternalLaunchPolicy {
    pub const ALL: [ExternalLaunchPolicy; 3] = [
        ExternalLaunchPolicy::Ask,
        ExternalLaunchPolicy::Open,
        ExternalLaunchPolicy::Ignore,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            ExternalLaunchPolicy::Ask => "每次询问",
            ExternalLaunchPolicy::Open => "直接打开",
            ExternalLaunchPolicy::Ignore => "忽略",
        }
    }
}

/// Connection section. `keepalive_secs` mirrors `Settings.ssh_keepalive_secs`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConnectionSettings {
    pub keepalive_secs: u32,
    pub reconnect_on_disconnect: bool,
    pub reconnect_max_attempts: u8,
    pub independent_channel_identity: bool,
    pub external_launch_policy: ExternalLaunchPolicy,
}

impl Default for ConnectionSettings {
    fn default() -> Self {
        Self {
            keepalive_secs: 30,
            reconnect_on_disconnect: false,
            reconnect_max_attempts: 3,
            independent_channel_identity: true,
            external_launch_policy: ExternalLaunchPolicy::Ask,
        }
    }
}

/// SSH section. The hidden-files and recent-first flags mirror existing
/// `Settings` fields; transfer and monitor fields belong to the same snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SshSettings {
    pub show_hidden_files: bool,
    pub hosts_recent_first: bool,
    pub monitor_sample_interval_ms: u32,
    pub follow_directory: bool,
    pub capture_pwd_xedit: bool,
    pub transfer_concurrency: u8,
    pub per_connection_transfer_limit: u8,
    pub compress_upload_default: bool,
}

impl Default for SshSettings {
    fn default() -> Self {
        Self {
            show_hidden_files: false,
            hosts_recent_first: false,
            monitor_sample_interval_ms: 2_000,
            follow_directory: true,
            capture_pwd_xedit: false,
            transfer_concurrency: 4,
            per_connection_transfer_limit: 2,
            compress_upload_default: false,
        }
    }
}

/// Preferred local shell. The runtime must only offer shells that really
/// exist on the current platform; the core model keeps the names portable.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LocalShell {
    #[default]
    SystemDefault,
    #[serde(rename = "powershell")]
    PowerShell,
    CommandPrompt,
    Bash,
    Zsh,
    Fish,
    Custom(String),
}

impl LocalShell {
    pub fn label(&self) -> &str {
        match self {
            LocalShell::SystemDefault => "系统默认 Shell",
            LocalShell::PowerShell => "PowerShell",
            LocalShell::CommandPrompt => "命令提示符",
            LocalShell::Bash => "Bash",
            LocalShell::Zsh => "Zsh",
            LocalShell::Fish => "Fish",
            LocalShell::Custom(program) => program.as_str(),
        }
    }
}

/// Local terminal section. A non-empty default directory only affects new
/// sessions; an empty path means the user's home directory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalTerminalSettings {
    pub shell: LocalShell,
    pub default_directory: String,
    pub close_on_exit: bool,
}

impl Default for LocalTerminalSettings {
    fn default() -> Self {
        Self {
            shell: LocalShell::SystemDefault,
            default_directory: String::new(),
            close_on_exit: true,
        }
    }
}

/// One shortcut assignment in the settings snapshot. Full modifier / platform
/// legality is owned by the unified action registry (M1-07); this module
/// validates structure and global conflicts when the snapshot is saved.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShortcutBinding {
    pub action_id: String,
    pub keys: String,
    pub enabled: bool,
}

impl Default for ShortcutBinding {
    fn default() -> Self {
        Self {
            action_id: String::new(),
            keys: String::new(),
            enabled: true,
        }
    }
}

impl ShortcutBinding {
    pub fn enabled(action_id: impl Into<String>, keys: impl Into<String>) -> Self {
        Self {
            action_id: action_id.into(),
            keys: keys.into(),
            enabled: true,
        }
    }

    pub fn disabled(action_id: impl Into<String>, keys: impl Into<String>) -> Self {
        Self {
            action_id: action_id.into(),
            keys: keys.into(),
            enabled: false,
        }
    }
}

/// Shortcut section.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ShortcutsSettings {
    pub bindings: Vec<ShortcutBinding>,
}

/// Security section. App-lock fields belong to the eventual M6 runtime; they
/// are kept in the shared draft shape but must not be shown as working UI
/// until that runtime exists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SecuritySettings {
    pub app_lock_enabled: bool,
    pub app_lock_timeout_minutes: u16,
    pub redact_details_by_default: bool,
}

impl Default for SecuritySettings {
    fn default() -> Self {
        Self {
            app_lock_enabled: false,
            app_lock_timeout_minutes: 15,
            redact_details_by_default: true,
        }
    }
}

/// Data section.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DataSettings {
    pub recent_history_limit: u16,
    pub include_addresses_in_export: bool,
    pub include_notes_in_export: bool,
}

impl Default for DataSettings {
    fn default() -> Self {
        Self {
            recent_history_limit: 20,
            include_addresses_in_export: false,
            include_notes_in_export: false,
        }
    }
}

/// About section. Version/build/platform text itself is read-only metadata;
/// these flags only control which local details the about view expands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AboutSettings {
    pub show_build_details: bool,
    pub show_dependency_licenses: bool,
}

/// Complete configuration snapshot shared by the baseline and the draft.
/// Transient UI state is deliberately not part of this type.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SettingsSnapshot {
    pub appearance: AppearanceSettings,
    pub terminal: TerminalSettings,
    pub colors_highlight: ColorsHighlightSettings,
    pub connection: ConnectionSettings,
    pub ssh: SshSettings,
    pub local_terminal: LocalTerminalSettings,
    pub shortcuts: ShortcutsSettings,
    pub security: SecuritySettings,
    pub data: DataSettings,
    pub about: AboutSettings,
}

/// Owned value of one settings section, useful for section-scoped views and
/// validation without exposing mutable aliases into the whole snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SectionValues {
    Appearance(AppearanceSettings),
    Terminal(TerminalSettings),
    ColorsHighlight(ColorsHighlightSettings),
    Connection(ConnectionSettings),
    Ssh(SshSettings),
    LocalTerminal(LocalTerminalSettings),
    Shortcuts(ShortcutsSettings),
    Security(SecuritySettings),
    Data(DataSettings),
    About(AboutSettings),
}

impl SectionValues {
    pub fn section(&self) -> SettingsSection {
        match self {
            SectionValues::Appearance(_) => SettingsSection::Appearance,
            SectionValues::Terminal(_) => SettingsSection::Terminal,
            SectionValues::ColorsHighlight(_) => SettingsSection::ColorsHighlight,
            SectionValues::Connection(_) => SettingsSection::Connection,
            SectionValues::Ssh(_) => SettingsSection::Ssh,
            SectionValues::LocalTerminal(_) => SettingsSection::LocalTerminal,
            SectionValues::Shortcuts(_) => SettingsSection::Shortcuts,
            SectionValues::Security(_) => SettingsSection::Security,
            SectionValues::Data(_) => SettingsSection::Data,
            SectionValues::About(_) => SettingsSection::About,
        }
    }
}

impl SettingsSnapshot {
    /// Builds the full snapshot from the legacy settings model. The five
    /// legacy fields keep their exact values so validation can still locate an
    /// invalid caller-supplied value; other sections take their defaults.
    pub fn from_settings(settings: &Settings) -> Self {
        let mut snapshot = Self::default();
        snapshot.appearance.theme = settings.theme;
        snapshot.terminal.font_size = settings.terminal_font_size;
        snapshot.connection.keepalive_secs = settings.ssh_keepalive_secs;
        snapshot.ssh.show_hidden_files = settings.show_hidden_files;
        snapshot.ssh.hosts_recent_first = settings.hosts_recent_first;
        snapshot
    }

    /// Projects the full snapshot back to the existing persisted `Settings`
    /// model without clamping; callers save only after validation passes.
    pub fn to_settings(&self) -> Settings {
        Settings {
            theme: self.appearance.theme,
            terminal_font_size: self.terminal.font_size,
            show_hidden_files: self.ssh.show_hidden_files,
            ssh_keepalive_secs: self.connection.keepalive_secs,
            hosts_recent_first: self.ssh.hosts_recent_first,
        }
    }

    /// Returns an owned copy of one section.
    pub fn section(&self, section: SettingsSection) -> SectionValues {
        match section {
            SettingsSection::Appearance => SectionValues::Appearance(self.appearance.clone()),
            SettingsSection::Terminal => SectionValues::Terminal(self.terminal.clone()),
            SettingsSection::ColorsHighlight => {
                SectionValues::ColorsHighlight(self.colors_highlight.clone())
            }
            SettingsSection::Connection => SectionValues::Connection(self.connection.clone()),
            SettingsSection::Ssh => SectionValues::Ssh(self.ssh.clone()),
            SettingsSection::LocalTerminal => {
                SectionValues::LocalTerminal(self.local_terminal.clone())
            }
            SettingsSection::Shortcuts => SectionValues::Shortcuts(self.shortcuts.clone()),
            SettingsSection::Security => SectionValues::Security(self.security.clone()),
            SettingsSection::Data => SectionValues::Data(self.data.clone()),
            SettingsSection::About => SectionValues::About(self.about.clone()),
        }
    }

    fn replace_section(&mut self, values: SectionValues) {
        match values {
            SectionValues::Appearance(value) => self.appearance = value,
            SectionValues::Terminal(value) => self.terminal = value,
            SectionValues::ColorsHighlight(value) => self.colors_highlight = value,
            SectionValues::Connection(value) => self.connection = value,
            SectionValues::Ssh(value) => self.ssh = value,
            SectionValues::LocalTerminal(value) => self.local_terminal = value,
            SectionValues::Shortcuts(value) => self.shortcuts = value,
            SectionValues::Security(value) => self.security = value,
            SectionValues::Data(value) => self.data = value,
            SectionValues::About(value) => self.about = value,
        }
    }
}

impl From<&Settings> for SettingsSnapshot {
    fn from(settings: &Settings) -> Self {
        Self::from_settings(settings)
    }
}

impl From<&SettingsSnapshot> for SettingsSnapshot {
    fn from(snapshot: &SettingsSnapshot) -> Self {
        snapshot.clone()
    }
}

impl From<Settings> for SettingsSnapshot {
    fn from(settings: Settings) -> Self {
        Self::from_settings(&settings)
    }
}

/// Transient modal state. None of these fields is persisted or contributes to
/// dirty tracking: search, filter, preview text and popup scroll positions all
/// restart empty/default when a draft is reopened.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SettingsUiState {
    pub search_query: String,
    pub section_filter: Option<SettingsSection>,
    pub preview_text: String,
    pub scroll_offsets: BTreeMap<SettingsSection, f32>,
}

/// Stage at which a settings validation issue was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingsValidationStage {
    Structure,
    CrossField,
    ShortcutConflict,
}

impl SettingsValidationStage {
    pub const fn label(self) -> &'static str {
        match self {
            SettingsValidationStage::Structure => "结构校验",
            SettingsValidationStage::CrossField => "跨字段校验",
            SettingsValidationStage::ShortcutConflict => "快捷键冲突校验",
        }
    }
}

/// One located validation problem. `field` uses the serialized path, e.g.
/// `terminal.font_size` or `shortcuts.bindings[1].keys`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SettingsIssue {
    pub stage: SettingsValidationStage,
    pub section: SettingsSection,
    pub field: String,
    pub code: &'static str,
    pub message: String,
}

impl SettingsIssue {
    pub fn new(
        stage: SettingsValidationStage,
        section: SettingsSection,
        field: impl Into<String>,
        code: &'static str,
        message: impl Into<String>,
    ) -> Self {
        Self {
            stage,
            section,
            field: field.into(),
            code,
            message: message.into(),
        }
    }
}

/// Normalizes a shortcut chord for global conflict comparison. Modifier
/// ordering and letter case are made canonical; returns `None` when the text
/// cannot be parsed as modifiers plus exactly one printable ASCII key.
/// Example: `"shift+ctrl+p"` and `"Ctrl+Shift+P"` both become
/// `"Ctrl+Shift+p"`.
pub fn normalize_shortcut_chord(raw: &str) -> Option<String> {
    let parts: Vec<&str> = raw.split('+').map(str::trim).collect();
    if parts.is_empty() || parts.iter().any(|part| part.is_empty()) {
        return None;
    }
    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    let mut meta = false;
    let mut key: Option<String> = None;
    for part in parts {
        let lower = part.to_ascii_lowercase();
        match lower.as_str() {
            "ctrl" | "control" => ctrl = true,
            "alt" | "option" => alt = true,
            "shift" => shift = true,
            "meta" | "win" | "super" | "cmd" | "command" => meta = true,
            _ => {
                if !part.is_ascii()
                    || part.chars().count() > 16
                    || !part.chars().all(|c| c.is_ascii_graphic())
                    || key.is_some()
                {
                    return None;
                }
                key = Some(lower);
            }
        }
    }
    let key = key?;
    let mut normalized = String::new();
    if ctrl {
        normalized.push_str("Ctrl+");
    }
    if alt {
        normalized.push_str("Alt+");
    }
    if shift {
        normalized.push_str("Shift+");
    }
    if meta {
        normalized.push_str("Meta+");
    }
    normalized.push_str(&key);
    Some(normalized)
}

/// Structural validation (stage one). Every invalid field is reported with a
/// section, field path and stable code before later stages are attempted.
pub fn validate_structure(snapshot: &SettingsSnapshot) -> Vec<SettingsIssue> {
    let stage = SettingsValidationStage::Structure;
    let mut issues = Vec::new();

    // Appearance
    let scale = snapshot.appearance.ui_scale_percent;
    if !(UI_SCALE_MIN_PERCENT..=UI_SCALE_MAX_PERCENT).contains(&scale) {
        issues.push(SettingsIssue::new(
            stage,
            SettingsSection::Appearance,
            "appearance.ui_scale_percent",
            "appearance.ui_scale.range",
            format!(
                "界面缩放必须在 {UI_SCALE_MIN_PERCENT}–{UI_SCALE_MAX_PERCENT}% 之间（当前 {scale}）；请调整到有效范围。"
            ),
        ));
    }

    // Terminal
    let font_size = snapshot.terminal.font_size;
    if !(Settings::TERMINAL_FONT_MIN..=Settings::TERMINAL_FONT_MAX).contains(&font_size) {
        issues.push(SettingsIssue::new(
            stage,
            SettingsSection::Terminal,
            "terminal.font_size",
            "terminal.font_size.range",
            format!(
                "终端字号必须在 {}–{} pt 之间（当前 {font_size}）；请调整到有效范围。",
                Settings::TERMINAL_FONT_MIN,
                Settings::TERMINAL_FONT_MAX,
            ),
        ));
    }
    if !SCROLLBACK_LINE_CHOICES.contains(&snapshot.terminal.scrollback_lines) {
        issues.push(SettingsIssue::new(
            stage,
            SettingsSection::Terminal,
            "terminal.scrollback_lines",
            "terminal.scrollback_lines.choice",
            format!(
                "终端历史输出上限只能为 1000、5000、10000 或 50000 行（当前 {}）；请从选项中选择。",
                snapshot.terminal.scrollback_lines
            ),
        ));
    }

    // Colors and highlighting
    let colors = &snapshot.colors_highlight;
    for (field, value, label) in [
        (
            "colors_highlight.dark_scheme",
            colors.dark_scheme.as_str(),
            "深色终端配色方案",
        ),
        (
            "colors_highlight.light_scheme",
            colors.light_scheme.as_str(),
            "浅色终端配色方案",
        ),
    ] {
        if value.trim().is_empty()
            || value.chars().count() > SCHEME_NAME_MAX_CHARS
            || value.chars().any(|c| c.is_control())
        {
            issues.push(SettingsIssue::new(
                stage,
                SettingsSection::ColorsHighlight,
                field,
                "colors_highlight.scheme.invalid",
                format!(
                    "{label}名称必须是非空文本、不超过 {SCHEME_NAME_MAX_CHARS} 个字符且不含控制字符；请重新选择。"
                ),
            ));
        }
    }
    if colors.custom_rules.len() > HIGHLIGHT_RULES_MAX {
        issues.push(SettingsIssue::new(
            stage,
            SettingsSection::ColorsHighlight,
            "colors_highlight.custom_rules",
            "colors_highlight.rules.too_many",
            format!(
                "自定义高亮规则最多 {HIGHLIGHT_RULES_MAX} 条（当前 {} 条）；请删除多余规则。",
                colors.custom_rules.len()
            ),
        ));
    }
    for (index, rule) in colors.custom_rules.iter().enumerate() {
        if rule.name.trim().is_empty()
            || rule.name.chars().count() > HIGHLIGHT_NAME_MAX_CHARS
            || rule.name.chars().any(|c| c.is_control())
        {
            issues.push(SettingsIssue::new(
                stage,
                SettingsSection::ColorsHighlight,
                format!("colors_highlight.custom_rules[{index}].name"),
                "colors_highlight.rule_name.invalid",
                format!(
                    "第 {} 条自定义高亮规则缺少有效名称；名称须非空、不超过 {HIGHLIGHT_NAME_MAX_CHARS} 个字符且不含控制字符。",
                    index + 1
                ),
            ));
        }
        if rule.keywords.is_empty() || rule.keywords.len() > HIGHLIGHT_KEYWORDS_PER_RULE_MAX {
            issues.push(SettingsIssue::new(
                stage,
                SettingsSection::ColorsHighlight,
                format!("colors_highlight.custom_rules[{index}].keywords"),
                "colors_highlight.keywords.count",
                format!(
                    "第 {} 条自定义高亮规则必须包含 1–{HIGHLIGHT_KEYWORDS_PER_RULE_MAX} 个关键词（当前 {} 个）。",
                    index + 1,
                    rule.keywords.len()
                ),
            ));
        }
        for (keyword_index, keyword) in rule.keywords.iter().enumerate() {
            if keyword.trim().is_empty()
                || keyword.chars().count() > HIGHLIGHT_KEYWORD_MAX_CHARS
                || keyword.chars().any(|c| c.is_control())
            {
                issues.push(SettingsIssue::new(
                    stage,
                    SettingsSection::ColorsHighlight,
                    format!("colors_highlight.custom_rules[{index}].keywords[{keyword_index}]"),
                    "colors_highlight.keyword.invalid",
                    format!(
                        "第 {} 条第 {} 个关键词为空、超长或含控制字符；每个关键词须为 1–{HIGHLIGHT_KEYWORD_MAX_CHARS} 个可见字符。",
                        index + 1,
                        keyword_index + 1
                    ),
                ));
            }
        }
    }

    // Connection
    if snapshot.connection.keepalive_secs > KEEPALIVE_MAX_SECS {
        issues.push(SettingsIssue::new(
            stage,
            SettingsSection::Connection,
            "connection.keepalive_secs",
            "connection.keepalive.range",
            format!(
                "SSH 保活间隔必须在 0–{KEEPALIVE_MAX_SECS} 秒之间（当前 {} 秒）；请降低间隔或设为 0 关闭。",
                snapshot.connection.keepalive_secs
            ),
        ));
    }
    if snapshot.connection.reconnect_max_attempts > RECONNECT_ATTEMPTS_MAX {
        issues.push(SettingsIssue::new(
            stage,
            SettingsSection::Connection,
            "connection.reconnect_max_attempts",
            "connection.reconnect_attempts.range",
            format!(
                "自动重连次数必须在 0–{RECONNECT_ATTEMPTS_MAX} 之间（当前 {}）；请降低次数。",
                snapshot.connection.reconnect_max_attempts
            ),
        ));
    }

    // SSH
    let ssh = &snapshot.ssh;
    if !(MONITOR_SAMPLE_INTERVAL_MIN_MS..=MONITOR_SAMPLE_INTERVAL_MAX_MS)
        .contains(&ssh.monitor_sample_interval_ms)
    {
        issues.push(SettingsIssue::new(
            stage,
            SettingsSection::Ssh,
            "ssh.monitor_sample_interval_ms",
            "ssh.monitor_interval.range",
            format!(
                "监控采样间隔必须在 {MONITOR_SAMPLE_INTERVAL_MIN_MS}–{MONITOR_SAMPLE_INTERVAL_MAX_MS} ms 之间（当前 {} ms）；请调整。",
                ssh.monitor_sample_interval_ms
            ),
        ));
    }
    if !(TRANSFER_CONCURRENCY_MIN..=TRANSFER_CONCURRENCY_MAX).contains(&ssh.transfer_concurrency) {
        issues.push(SettingsIssue::new(
            stage,
            SettingsSection::Ssh,
            "ssh.transfer_concurrency",
            "ssh.transfer_concurrency.range",
            format!(
                "全局传输并发必须在 {TRANSFER_CONCURRENCY_MIN}–{TRANSFER_CONCURRENCY_MAX} 之间（当前 {}）；请调整。",
                ssh.transfer_concurrency
            ),
        ));
    }
    if !(TRANSFER_CONCURRENCY_MIN..=TRANSFER_CONCURRENCY_MAX)
        .contains(&ssh.per_connection_transfer_limit)
    {
        issues.push(SettingsIssue::new(
            stage,
            SettingsSection::Ssh,
            "ssh.per_connection_transfer_limit",
            "ssh.per_connection_limit.range",
            format!(
                "每连接传输上限必须在 {TRANSFER_CONCURRENCY_MIN}–{TRANSFER_CONCURRENCY_MAX} 之间（当前 {}）；请调整。",
                ssh.per_connection_transfer_limit
            ),
        ));
    }

    // Local terminal
    if let LocalShell::Custom(program) = &snapshot.local_terminal.shell {
        if program.trim().is_empty()
            || program.chars().count() > PATH_MAX_CHARS
            || program.contains('\0')
            || program.contains('\n')
            || program.contains('\r')
        {
            issues.push(SettingsIssue::new(
                stage,
                SettingsSection::LocalTerminal,
                "local_terminal.shell",
                "local_terminal.shell.invalid",
                format!(
                    "自定义 Shell 程序不能为空、不得超过 {PATH_MAX_CHARS} 个字符或包含换行/空字符；请填写实际可用的 Shell。"
                ),
            ));
        }
    }
    let directory = &snapshot.local_terminal.default_directory;
    if directory.chars().count() > PATH_MAX_CHARS
        || directory.contains('\0')
        || directory.contains('\n')
        || directory.contains('\r')
    {
        issues.push(SettingsIssue::new(
            stage,
            SettingsSection::LocalTerminal,
            "local_terminal.default_directory",
            "local_terminal.default_directory.invalid",
            format!(
                "本地终端默认目录不得超过 {PATH_MAX_CHARS} 个字符，且不能包含换行或空字符；请修改目录或留空使用主目录。"
            ),
        ));
    }

    // Shortcuts: structural limits and chord syntax. Cross-action conflicts are
    // a separate later stage.
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for (index, binding) in snapshot.shortcuts.bindings.iter().enumerate() {
        let action_id = binding.action_id.trim();
        if action_id.is_empty()
            || action_id.chars().count() > ACTION_ID_MAX_CHARS
            || action_id.chars().any(|c| c.is_control())
        {
            issues.push(SettingsIssue::new(
                stage,
                SettingsSection::Shortcuts,
                format!("shortcuts.bindings[{index}].action_id"),
                "shortcuts.action_id.invalid",
                format!(
                    "第 {} 条快捷键绑定缺少有效动作 ID；动作 ID 须非空、不超过 {ACTION_ID_MAX_CHARS} 个字符且不含控制字符。",
                    index + 1
                ),
            ));
        }
        let keys = &binding.keys;
        if keys.trim().is_empty()
            || keys.chars().count() > SHORTCUT_KEYS_MAX_CHARS
            || keys.chars().any(|c| c.is_control())
        {
            issues.push(SettingsIssue::new(
                stage,
                SettingsSection::Shortcuts,
                format!("shortcuts.bindings[{index}].keys"),
                "shortcuts.keys.invalid",
                format!(
                    "第 {} 条快捷键绑定缺少有效按键；按键须非空、不超过 {SHORTCUT_KEYS_MAX_CHARS} 个字符且不含控制字符。",
                    index + 1
                ),
            ));
        } else if normalize_shortcut_chord(keys).is_none() {
            issues.push(SettingsIssue::new(
                stage,
                SettingsSection::Shortcuts,
                format!("shortcuts.bindings[{index}].keys"),
                "shortcuts.keys.unparseable",
                format!(
                    "第 {} 条快捷键绑定无法解析（\"{keys}\"）；请改用类似 Ctrl+Shift+P 的单个按键加修饰键写法。",
                    index + 1
                ),
            ));
        }
        if !action_id.is_empty() {
            let count = counts.entry(action_id).or_insert(0);
            *count += 1;
            if *count > SHORTCUT_BINDINGS_PER_ACTION_MAX {
                issues.push(SettingsIssue::new(
                    stage,
                    SettingsSection::Shortcuts,
                    format!("shortcuts.bindings[{index}].action_id"),
                    "shortcuts.bindings.limit",
                    format!(
                        "动作 {action_id} 最多只能有 {SHORTCUT_BINDINGS_PER_ACTION_MAX} 个快捷键绑定（当前第 {} 个）；请删除多余绑定。",
                        *count
                    ),
                ));
            }
        }
    }

    // Security
    if snapshot.security.app_lock_timeout_minutes > APP_LOCK_TIMEOUT_MAX_MINUTES {
        issues.push(SettingsIssue::new(
            stage,
            SettingsSection::Security,
            "security.app_lock_timeout_minutes",
            "security.app_lock_timeout.range",
            format!(
                "应用锁空闲超时必须在 0–{APP_LOCK_TIMEOUT_MAX_MINUTES} 分钟之间（当前 {} 分钟）；请调整。",
                snapshot.security.app_lock_timeout_minutes
            ),
        ));
    }

    // Data
    if snapshot.data.recent_history_limit > RECENT_HISTORY_LIMIT_MAX {
        issues.push(SettingsIssue::new(
            stage,
            SettingsSection::Data,
            "data.recent_history_limit",
            "data.recent_history_limit.range",
            format!(
                "最近连接记录条数上限必须在 0–{RECENT_HISTORY_LIMIT_MAX} 之间（当前 {}）；请降低上限或设为 0 不保留记录。",
                snapshot.data.recent_history_limit
            ),
        ));
    }

    issues
}

/// Cross-field validation (stage two). It is only reached when structural
/// validation passed.
pub fn validate_cross_field(snapshot: &SettingsSnapshot) -> Vec<SettingsIssue> {
    let stage = SettingsValidationStage::CrossField;
    let mut issues = Vec::new();

    let connection = &snapshot.connection;
    if connection.reconnect_on_disconnect && connection.reconnect_max_attempts == 0 {
        issues.push(SettingsIssue::new(
            stage,
            SettingsSection::Connection,
            "connection.reconnect_max_attempts",
            "connection.reconnect.requires_attempts",
            format!(
                "已开启意外断线重连，但重连次数为 0；请将次数设为 1–{RECONNECT_ATTEMPTS_MAX}，或关闭自动重连。"
            ),
        ));
    }

    let ssh = &snapshot.ssh;
    if ssh.per_connection_transfer_limit > ssh.transfer_concurrency {
        issues.push(SettingsIssue::new(
            stage,
            SettingsSection::Ssh,
            "ssh.per_connection_transfer_limit",
            "ssh.per_connection_limit.exceeds_concurrency",
            format!(
                "每连接传输上限 {} 不能大于全局传输并发 {}；请降低每连接上限或提高全局并发（{TRANSFER_CONCURRENCY_MIN}–{TRANSFER_CONCURRENCY_MAX}）。",
                ssh.per_connection_transfer_limit, ssh.transfer_concurrency
            ),
        ));
    }

    let security = &snapshot.security;
    if security.app_lock_enabled && security.app_lock_timeout_minutes == 0 {
        issues.push(SettingsIssue::new(
            stage,
            SettingsSection::Security,
            "security.app_lock_timeout_minutes",
            "security.app_lock.requires_timeout",
            format!(
                "已启用应用锁，但空闲超时为 0 分钟；请设置为 1–{APP_LOCK_TIMEOUT_MAX_MINUTES} 分钟，或关闭应用锁。"
            ),
        ));
    }

    issues
}

/// Global shortcut conflict validation (stage three). Only enabled bindings
/// participate; chords are compared after case/modifier-order normalization.
pub fn validate_shortcut_conflicts(shortcuts: &ShortcutsSettings) -> Vec<SettingsIssue> {
    let stage = SettingsValidationStage::ShortcutConflict;
    let mut issues = Vec::new();
    let mut first_use: HashMap<String, (usize, String)> = HashMap::new();
    for (index, binding) in shortcuts.bindings.iter().enumerate() {
        if !binding.enabled {
            continue;
        }
        let Some(chord) = normalize_shortcut_chord(&binding.keys) else {
            // Invalid chord syntax is reported by structural validation; the
            // public stage function simply cannot compare an invalid chord.
            continue;
        };
        if let Some((first_index, first_action)) = first_use.get(&chord) {
            issues.push(SettingsIssue::new(
                stage,
                SettingsSection::Shortcuts,
                format!("shortcuts.bindings[{index}].keys"),
                "shortcuts.conflict",
                format!(
                    "快捷键 {chord} 与第 {} 条绑定（动作 {first_action}）冲突；请改用不同按键，或禁用其中一条。",
                    first_index + 1
                ),
            ));
        } else {
            first_use.insert(chord, (index, binding.action_id.trim().to_string()));
        }
    }
    issues
}

/// Runs the three validation stages in the fixed order and stops at the first
/// failing stage. An empty result means the snapshot may enter persistence.
pub fn validate_settings(snapshot: &SettingsSnapshot) -> Vec<SettingsIssue> {
    let structure = validate_structure(snapshot);
    if !structure.is_empty() {
        return structure;
    }
    let cross_field = validate_cross_field(snapshot);
    if !cross_field.is_empty() {
        return cross_field;
    }
    validate_shortcut_conflicts(&snapshot.shortcuts)
}

/// Compensation report for a failed runtime application.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsCompensation {
    pub persistence_rollback: Result<(), String>,
    pub runtime_restore: Result<(), String>,
}

impl SettingsCompensation {
    /// Both persistence rollback and runtime restoration succeeded.
    pub fn fully_succeeded(&self) -> bool {
        self.persistence_rollback.is_ok() && self.runtime_restore.is_ok()
    }
}

/// Why a save did not complete. Every variant keeps the draft in the draft
/// object; callers must not treat any of these as success.
#[derive(Clone, Debug, PartialEq)]
pub enum SettingsSaveFailure {
    Validation {
        stage: SettingsValidationStage,
        issues: Vec<SettingsIssue>,
    },
    Persistence {
        message: String,
    },
    RuntimeApply {
        message: String,
        compensation: SettingsCompensation,
    },
}

impl SettingsSaveFailure {
    /// User-facing explanation with a concrete next step. Runtime failures
    /// say explicitly that the save did not fully take effect and whether
    /// compensation completed.
    pub fn message(&self) -> String {
        match self {
            SettingsSaveFailure::Validation { issues, .. } => {
                let first = issues
                    .first()
                    .map(|issue| {
                        format!(
                            "{}（{} / {}）",
                            issue.message,
                            issue.section.label(),
                            issue.field
                        )
                    })
                    .unwrap_or_default();
                format!(
                    "保存未生效：{} 项校验未通过，草稿已完整保留；请修正后重试。首个问题：{first}",
                    issues.len()
                )
            }
            SettingsSaveFailure::Persistence { message } => format!(
                "保存未生效：持久化事务失败（{message}）；有效配置和草稿均已保留，请修复后重试。"
            ),
            SettingsSaveFailure::RuntimeApply {
                message,
                compensation,
            } => {
                if compensation.fully_succeeded() {
                    format!(
                        "保存未完整生效：运行时应用失败（{message}）；已回滚持久化并恢复运行时旧配置，草稿已保留；请修正后重试。"
                    )
                } else {
                    let persistence = match &compensation.persistence_rollback {
                        Ok(()) => "已回滚".to_string(),
                        Err(error) => format!("回滚失败：{error}"),
                    };
                    let runtime = match &compensation.runtime_restore {
                        Ok(()) => "已恢复".to_string(),
                        Err(error) => format!("恢复失败：{error}"),
                    };
                    format!(
                        "保存未完整生效：运行时应用失败（{message}）；补偿未完成（持久化{persistence}，运行时{runtime}），草稿已保留；请重启应用并核对已保存配置后再重试。"
                    )
                }
            }
        }
    }

    /// Returns the compensation report when runtime application failed.
    pub fn compensation(&self) -> Option<&SettingsCompensation> {
        match self {
            SettingsSaveFailure::RuntimeApply { compensation, .. } => Some(compensation),
            _ => None,
        }
    }
}

/// Result of one save attempt. A saved event is only produced after the whole
/// pipeline, including runtime application, succeeded.
#[derive(Clone, Debug, PartialEq)]
pub enum SettingsSaveOutcome {
    Saved(SettingsSavedEvent),
    NoChanges,
    Failed(SettingsSaveFailure),
}

impl SettingsSaveOutcome {
    pub fn is_saved(&self) -> bool {
        matches!(self, SettingsSaveOutcome::Saved(_))
    }

    pub fn failure(&self) -> Option<&SettingsSaveFailure> {
        match self {
            SettingsSaveOutcome::Failed(failure) => Some(failure),
            _ => None,
        }
    }

    pub fn message(&self) -> String {
        match self {
            SettingsSaveOutcome::Saved(_) => "设置已保存并应用。".to_string(),
            SettingsSaveOutcome::NoChanges => "没有需要保存的更改。".to_string(),
            SettingsSaveOutcome::Failed(failure) => failure.message(),
        }
    }
}

/// Event emitted exactly once after a successful save. `revision` is the
/// one-based successful-save counter of this draft session; the durable
/// revision number belongs to the persistence layer and may be added there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsSavedEvent {
    pub revision: u64,
    pub snapshot: SettingsSnapshot,
}

/// Injected persistence, runtime and event callbacks for the save pipeline.
///
/// `persist_transaction` must be all-or-nothing: `Ok` means the new snapshot is
/// durably stored, `Err` means nothing changed. `rollback_persistence` and
/// `restore_runtime` are the compensation hooks; the pipeline calls both after
/// a runtime-application failure even if the first compensation reports an
/// error. `emit_saved` must only be called by the pipeline after runtime
/// application succeeded.
pub trait SettingsCallbacks {
    fn persist_transaction(
        &mut self,
        previous: &SettingsSnapshot,
        next: &SettingsSnapshot,
    ) -> Result<(), String>;

    fn rollback_persistence(
        &mut self,
        previous: &SettingsSnapshot,
        failed_next: &SettingsSnapshot,
    ) -> Result<(), String>;

    fn apply_runtime(
        &mut self,
        previous: &SettingsSnapshot,
        next: &SettingsSnapshot,
    ) -> Result<(), String>;

    fn restore_runtime(
        &mut self,
        previous: &SettingsSnapshot,
        failed_next: &SettingsSnapshot,
    ) -> Result<(), String>;

    fn emit_saved(&mut self, event: &SettingsSavedEvent);
}

/// Confirmation token for restoring defaults. Only
/// [`SettingsDraft::request_restore_defaults`] can create it, and it is bound to
/// the draft and its edit revision. Any edit, save, dismissal or reset makes
/// an outstanding token stale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RestoreDefaultsPrompt {
    draft_id: u64,
    edit_revision: u64,
    scope: RestoreDefaultsScope,
}

impl RestoreDefaultsPrompt {
    pub fn scope(&self) -> RestoreDefaultsScope {
        self.scope
    }

    pub fn requested_revision(&self) -> u64 {
        self.edit_revision
    }
}

/// Scope of a restore-defaults operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RestoreDefaultsScope {
    /// Reset every section of the draft snapshot.
    All,
    /// Reset only one section of the draft snapshot.
    Section(SettingsSection),
}

/// Result of a confirmed restore-to-defaults. `requires_save` is true whenever
/// the draft now differs from the effective baseline; confirmation never saves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RestoreDefaultsOutcome {
    pub scope: RestoreDefaultsScope,
    pub changed: bool,
    pub requires_save: bool,
}

/// Rejection reasons for an invalid or stale restore-defaults confirmation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RestoreDefaultsError {
    DifferentDraft,
    StaleConfirmation {
        requested_at: u64,
        current_revision: u64,
    },
}

impl fmt::Display for RestoreDefaultsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RestoreDefaultsError::DifferentDraft => {
                f.write_str("恢复默认确认不属于当前设置草稿；请重新发起恢复默认并确认。")
            }
            RestoreDefaultsError::StaleConfirmation {
                requested_at,
                current_revision,
            } => write!(
                f,
                "恢复默认确认已过期（确认时修订 {requested_at}，当前修订 {current_revision}）；请重新发起并确认。"
            ),
        }
    }
}

impl std::error::Error for RestoreDefaultsError {}

/// Reasons a settings modal can be dismissed. Every reason discards the draft
/// and never touches the effective configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SettingsDismissReason {
    Cancel,
    Escape,
    CloseWindow,
}

/// Outcome of dismissing a settings draft.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettingsDismissOutcome {
    pub reason: SettingsDismissReason,
    pub had_unsaved_changes: bool,
}

static NEXT_DRAFT_ID: AtomicU64 = AtomicU64::new(1);

/// Complete settings draft state for one modal session.
///
/// `baseline` is the effective configuration (last successfully saved and
/// applied snapshot). `draft` is the full editable snapshot for all ten
/// categories. Editing `draft` never mutates `baseline`; only a successful
/// [`SettingsDraft::save`] advances the baseline.
#[derive(Clone, Debug)]
pub struct SettingsDraft {
    baseline: SettingsSnapshot,
    draft: SettingsSnapshot,
    ui: SettingsUiState,
    errors: Vec<SettingsIssue>,
    last_failure: Option<SettingsSaveFailure>,
    draft_id: u64,
    edit_revision: u64,
    save_revision: u64,
}

impl SettingsDraft {
    /// Starts a fresh draft from the effective configuration. Accepts
    /// `SettingsSnapshot`, `&SettingsSnapshot`, `Settings` or `&Settings`.
    pub fn new(effective: impl Into<SettingsSnapshot>) -> Self {
        let baseline = effective.into();
        Self {
            draft: baseline.clone(),
            baseline,
            ui: SettingsUiState::default(),
            errors: Vec::new(),
            last_failure: None,
            draft_id: NEXT_DRAFT_ID.fetch_add(1, Ordering::Relaxed),
            edit_revision: 0,
            save_revision: 0,
        }
    }

    /// Starts a fresh draft directly from the legacy `Settings` model.
    pub fn from_settings(settings: &Settings) -> Self {
        Self::new(SettingsSnapshot::from_settings(settings))
    }

    /// The effective configuration (last successfully saved snapshot).
    pub fn baseline(&self) -> &SettingsSnapshot {
        &self.baseline
    }

    /// Alias for [`SettingsDraft::baseline`] emphasizing that this is the live
    /// effective configuration.
    pub fn effective(&self) -> &SettingsSnapshot {
        &self.baseline
    }

    /// The complete editable draft snapshot.
    pub fn draft(&self) -> &SettingsSnapshot {
        &self.draft
    }

    /// Mutable access to the complete draft. Each call bumps the edit revision
    /// so outstanding restore-defaults confirmations become stale.
    pub fn draft_mut(&mut self) -> &mut SettingsSnapshot {
        self.bump_edit_revision();
        &mut self.draft
    }

    /// Replaces one typed section. Returns `false` when `values` belongs to a
    /// different section; a no-op replacement does not change the revision.
    pub fn set_section(&mut self, section: SettingsSection, values: SectionValues) -> bool {
        if values.section() != section {
            return false;
        }
        if self.draft.section(section) == values {
            return true;
        }
        self.draft.replace_section(values);
        self.bump_edit_revision();
        true
    }

    /// Returns an owned copy of one draft section.
    pub fn section(&self, section: SettingsSection) -> SectionValues {
        self.draft.section(section)
    }

    /// Returns an owned copy of one effective (baseline) section.
    pub fn baseline_section(&self, section: SettingsSection) -> SectionValues {
        self.baseline.section(section)
    }

    /// True when any configuration field differs from the effective baseline.
    /// Transient UI state never contributes to dirtiness.
    pub fn dirty(&self) -> bool {
        self.draft != self.baseline
    }

    /// Sections whose draft value differs from the baseline, in display order.
    pub fn dirty_sections(&self) -> Vec<SettingsSection> {
        SettingsSection::ALL
            .into_iter()
            .filter(|section| self.section_dirty(*section))
            .collect()
    }

    /// Whether one particular section differs from the effective baseline.
    pub fn section_dirty(&self, section: SettingsSection) -> bool {
        self.draft.section(section) != self.baseline.section(section)
    }

    /// Located validation errors from the last [`SettingsDraft::validate`] or
    /// failed save attempt. Cleared on a successful validation, dismissal or
    /// reset confirmation.
    pub fn errors(&self) -> &[SettingsIssue] {
        &self.errors
    }

    /// Validation errors belonging to one section.
    pub fn errors_in(&self, section: SettingsSection) -> impl Iterator<Item = &SettingsIssue> + '_ {
        self.errors
            .iter()
            .filter(move |issue| issue.section == section)
    }

    /// Last failed save attempt, kept so UI can keep warning that the save did
    /// not fully take effect. Cleared by success, dismissal or confirmation.
    pub fn last_failure(&self) -> Option<&SettingsSaveFailure> {
        self.last_failure.as_ref()
    }

    /// Transient modal state (search, filter, preview text, scroll offsets).
    pub fn ui(&self) -> &SettingsUiState {
        &self.ui
    }

    /// Mutable transient state; never marks the draft dirty or reaches storage.
    pub fn ui_mut(&mut self) -> &mut SettingsUiState {
        &mut self.ui
    }

    /// Monotonic revision used to bind restore-defaults confirmations.
    pub fn edit_revision(&self) -> u64 {
        self.edit_revision
    }

    /// Number of successful saves in this draft session (event revisions).
    pub fn save_revision(&self) -> u64 {
        self.save_revision
    }

    fn bump_edit_revision(&mut self) {
        self.edit_revision = self.edit_revision.wrapping_add(1);
    }

    /// Runs the fixed validation order and caches located issues. Returns
    /// `true` when all three stages pass. This never persists or applies.
    pub fn validate(&mut self) -> bool {
        let issues = validate_settings(&self.draft);
        let valid = issues.is_empty();
        self.errors = issues;
        if valid
            && matches!(
                self.last_failure,
                Some(SettingsSaveFailure::Validation { .. })
            )
        {
            self.last_failure = None;
        }
        valid
    }

    /// Cancels editing: discards the draft, errors, last failure and transient
    /// UI state. The effective baseline is untouched and no callback runs.
    pub fn dismiss(&mut self, reason: SettingsDismissReason) -> SettingsDismissOutcome {
        let had_unsaved_changes = self.dirty();
        self.draft = self.baseline.clone();
        self.ui = SettingsUiState::default();
        self.errors.clear();
        self.last_failure = None;
        self.bump_edit_revision();
        SettingsDismissOutcome {
            reason,
            had_unsaved_changes,
        }
    }

    /// Cancel button / action. Equivalent to dismissing without saving.
    pub fn cancel(&mut self) -> SettingsDismissOutcome {
        self.dismiss(SettingsDismissReason::Cancel)
    }

    /// Esc key. Equivalent to dismissing without saving.
    pub fn escape(&mut self) -> SettingsDismissOutcome {
        self.dismiss(SettingsDismissReason::Escape)
    }

    /// Window close. Equivalent to dismissing without saving.
    pub fn close(&mut self) -> SettingsDismissOutcome {
        self.dismiss(SettingsDismissReason::CloseWindow)
    }

    /// Returns a fresh draft reopened from the current effective baseline,
    /// with transient UI state reset and no errors. Useful after dismissal.
    pub fn reopen(&self) -> Self {
        let mut next = Self::new(self.baseline.clone());
        next.save_revision = self.save_revision;
        next
    }

    /// First step of restoring defaults: produces a confirmation token bound
    /// to this draft and edit revision. It does not modify anything; the UI
    /// must ask the user to confirm and then pass the token back to
    /// [`SettingsDraft::confirm_restore_defaults`].
    pub fn request_restore_defaults(&self, scope: RestoreDefaultsScope) -> RestoreDefaultsPrompt {
        RestoreDefaultsPrompt {
            draft_id: self.draft_id,
            edit_revision: self.edit_revision,
            scope,
        }
    }

    /// Applies confirmed defaults to the draft only. Effective configuration and
    /// callbacks are untouched, so a later [`SettingsDraft::save`] is still
    /// required. A token becomes invalid after any edit, save, dismissal or
    /// another reset.
    pub fn confirm_restore_defaults(
        &mut self,
        prompt: RestoreDefaultsPrompt,
    ) -> Result<RestoreDefaultsOutcome, RestoreDefaultsError> {
        if prompt.draft_id != self.draft_id {
            return Err(RestoreDefaultsError::DifferentDraft);
        }
        if prompt.edit_revision != self.edit_revision {
            return Err(RestoreDefaultsError::StaleConfirmation {
                requested_at: prompt.edit_revision,
                current_revision: self.edit_revision,
            });
        }
        let before = self.draft.clone();
        match prompt.scope {
            RestoreDefaultsScope::All => {
                self.draft = SettingsSnapshot::default();
            }
            RestoreDefaultsScope::Section(section) => {
                let defaults = SettingsSnapshot::default().section(section);
                self.draft.replace_section(defaults);
            }
        }
        let changed = self.draft != before;
        self.errors.clear();
        self.last_failure = None;
        self.bump_edit_revision();
        let requires_save = self.dirty();
        Ok(RestoreDefaultsOutcome {
            scope: prompt.scope,
            changed,
            requires_save,
        })
    }

    /// Runs the fixed save pipeline with injected callbacks.
    ///
    /// Validation stages fail fast before any callback. Persistence failure
    /// never reaches runtime application. Runtime failure compensates both
    /// persistence and runtime and never emits a saved event. Only a fully
    /// successful run updates the baseline and emits `SettingsSavedEvent`.
    pub fn save<C: SettingsCallbacks + ?Sized>(
        &mut self,
        callbacks: &mut C,
    ) -> SettingsSaveOutcome {
        let issues = validate_settings(&self.draft);
        if !issues.is_empty() {
            let stage = issues[0].stage;
            self.errors = issues.clone();
            let failure = SettingsSaveFailure::Validation { stage, issues };
            self.last_failure = Some(failure.clone());
            return SettingsSaveOutcome::Failed(failure);
        }
        self.errors.clear();
        if !self.dirty() {
            self.last_failure = None;
            return SettingsSaveOutcome::NoChanges;
        }

        let previous = self.baseline.clone();
        let next = self.draft.clone();

        if let Err(message) = callbacks.persist_transaction(&previous, &next) {
            let failure = SettingsSaveFailure::Persistence { message };
            self.last_failure = Some(failure.clone());
            return SettingsSaveOutcome::Failed(failure);
        }

        if let Err(message) = callbacks.apply_runtime(&previous, &next) {
            // Both compensations are attempted even if the first one fails.
            let persistence_rollback = callbacks.rollback_persistence(&previous, &next);
            let runtime_restore = callbacks.restore_runtime(&previous, &next);
            let failure = SettingsSaveFailure::RuntimeApply {
                message,
                compensation: SettingsCompensation {
                    persistence_rollback,
                    runtime_restore,
                },
            };
            self.last_failure = Some(failure.clone());
            return SettingsSaveOutcome::Failed(failure);
        }

        // All side effects succeeded; commit the effective baseline, then
        // announce the saved event as the final pipeline step.
        self.baseline = next.clone();
        self.save_revision = self.save_revision.saturating_add(1);
        self.bump_edit_revision();
        self.errors.clear();
        self.last_failure = None;
        let event = SettingsSavedEvent {
            revision: self.save_revision,
            snapshot: next,
        };
        callbacks.emit_saved(&event);
        SettingsSaveOutcome::Saved(event)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcut_chords_normalize_without_changing_the_key() {
        assert_eq!(
            normalize_shortcut_chord("shift+ctrl+p").as_deref(),
            Some("Ctrl+Shift+p")
        );
        assert_eq!(
            normalize_shortcut_chord("Ctrl+Shift+P").as_deref(),
            Some("Ctrl+Shift+p")
        );
        assert_eq!(
            normalize_shortcut_chord("Ctrl + Alt + F1").as_deref(),
            Some("Ctrl+Alt+f1")
        );
        assert!(normalize_shortcut_chord("Ctrl+Shift").is_none());
        assert!(normalize_shortcut_chord("Ctrl++").is_none());
    }

    #[test]
    fn default_snapshot_maps_to_legacy_defaults() {
        assert_eq!(
            SettingsSnapshot::default().to_settings(),
            Settings::default()
        );
        assert_eq!(
            SettingsSnapshot::from_settings(&Settings::default()),
            SettingsSnapshot::default()
        );
        assert!(validate_settings(&SettingsSnapshot::default()).is_empty());
    }
}
