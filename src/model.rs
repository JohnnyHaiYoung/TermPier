//! Core, UI-independent data model for TermPier B01.
//!
//! These types are the shared vocabulary between the desktop layer, the
//! workspace runtime and local configuration storage. They contain no
//! credentials: B01 only stores non-sensitive connection metadata.

use crate::m1::ids::{IdError, MAX_ID_LEN};
use serde::{Deserialize, Deserializer, Serialize};
use std::borrow::Borrow;
use std::fmt;
use std::ops::Deref;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Product name used in window titles and copy.
pub const APP_NAME: &str = "TermPier";
pub const APP_NAME_ZH: &str = "栈港";

/// Top-level modules. SSH is the default entry, database is independent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Ssh,
    Database,
}

/// Configuration groups exist separately for SSH and for databases.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupKind {
    Ssh,
    Database,
}

impl GroupKind {
    pub const ALL: [GroupKind; 2] = [GroupKind::Ssh, GroupKind::Database];

    pub fn mode(self) -> Mode {
        match self {
            GroupKind::Ssh => Mode::Ssh,
            GroupKind::Database => Mode::Database,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            GroupKind::Ssh => "SSH",
            GroupKind::Database => "数据库",
        }
    }

    pub fn as_db_str(self) -> &'static str {
        match self {
            GroupKind::Ssh => "ssh",
            GroupKind::Database => "database",
        }
    }

    pub fn from_db_str(value: &str) -> Option<Self> {
        match value {
            "ssh" => Some(GroupKind::Ssh),
            "database" => Some(GroupKind::Database),
            _ => None,
        }
    }
}

/// Environment marker. It lives on the connection itself, never on the group,
/// so moving a connection between groups cannot silently drop a production warning.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum EnvTag {
    #[default]
    Unmarked,
    Dev,
    Test,
    Staging,
    Production,
}

impl EnvTag {
    pub const ALL: [EnvTag; 5] = [
        EnvTag::Unmarked,
        EnvTag::Dev,
        EnvTag::Test,
        EnvTag::Staging,
        EnvTag::Production,
    ];

    pub fn label(self) -> &'static str {
        match self {
            EnvTag::Unmarked => "未标记",
            EnvTag::Dev => "开发",
            EnvTag::Test => "测试",
            EnvTag::Staging => "预发布",
            EnvTag::Production => "生产",
        }
    }

    pub fn is_production(self) -> bool {
        matches!(self, EnvTag::Production)
    }

    pub fn as_db_str(self) -> &'static str {
        match self {
            EnvTag::Unmarked => "unmarked",
            EnvTag::Dev => "dev",
            EnvTag::Test => "test",
            EnvTag::Staging => "staging",
            EnvTag::Production => "production",
        }
    }

    pub fn from_db_str(value: &str) -> Option<Self> {
        match value {
            "unmarked" => Some(EnvTag::Unmarked),
            "dev" => Some(EnvTag::Dev),
            "test" => Some(EnvTag::Test),
            "staging" => Some(EnvTag::Staging),
            "production" => Some(EnvTag::Production),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    pub id: String,
    pub kind: GroupKind,
    pub parent_id: Option<String>,
    pub name: String,
}

/// Non-sensitive SSH authentication method preference (B03).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AuthMethod {
    #[default]
    Password,
    PublicKey,
    Agent,
    KeyboardInteractive,
}

impl AuthMethod {
    pub const ALL: [AuthMethod; 4] = [
        AuthMethod::Password,
        AuthMethod::PublicKey,
        AuthMethod::Agent,
        AuthMethod::KeyboardInteractive,
    ];
    pub fn label(self) -> &'static str {
        match self {
            AuthMethod::Password => "密码",
            AuthMethod::PublicKey => "公钥文件",
            AuthMethod::Agent => "系统 SSH Agent",
            AuthMethod::KeyboardInteractive => "键盘交互（多轮）",
        }
    }
    pub fn db_str(self) -> &'static str {
        match self {
            AuthMethod::Password => "password",
            AuthMethod::PublicKey => "public_key",
            AuthMethod::Agent => "agent",
            AuthMethod::KeyboardInteractive => "keyboard_interactive",
        }
    }
    pub fn from_db_str(s: &str) -> Option<Self> {
        match s {
            "password" => Some(AuthMethod::Password),
            "public_key" => Some(AuthMethod::PublicKey),
            "agent" => Some(AuthMethod::Agent),
            "keyboard_interactive" => Some(AuthMethod::KeyboardInteractive),
            _ => None,
        }
    }
}

/// Stable, opaque identifier for a reusable tag definition (M1-T06).
///
/// A tag's display name can be renamed at any time without changing this
/// token, so host references and filters survive renames. The token is a
/// validated non-empty string (no whitespace/control characters, <= 256 bytes)
/// and can never be derived from the mutable display name.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct TagId(String);

impl TagId {
    /// Creates a tag identifier from `value`, rejecting empty, padded,
    /// whitespace-containing or over-long tokens.
    pub fn new(value: impl Into<String>) -> Result<Self, IdError> {
        let value = value.into();
        if value.trim().is_empty() {
            return Err(IdError::Empty { kind: "tag" });
        }
        if value.len() > MAX_ID_LEN {
            return Err(IdError::TooLong { kind: "tag" });
        }
        if value.trim() != value {
            return Err(IdError::SurroundingWhitespace { kind: "tag" });
        }
        if value.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(IdError::InvalidCharacter { kind: "tag" });
        }
        Ok(Self(value))
    }

    /// Generates a fresh opaque tag identifier. It is stable once stored;
    /// only its uniqueness and validity are part of the contract.
    pub fn generate() -> Self {
        Self(new_id("tag"))
    }

    /// Borrows the token as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consumes the identifier and returns its owned token.
    pub fn into_string(self) -> String {
        self.0
    }
}

impl fmt::Display for TagId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Deref for TagId {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl AsRef<str> for TagId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Borrow<str> for TagId {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl PartialEq<str> for TagId {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl PartialEq<&str> for TagId {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

impl FromStr for TagId {
    type Err = IdError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s.to_string())
    }
}

impl TryFrom<String> for TagId {
    type Error = IdError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<TagId> for String {
    fn from(value: TagId) -> Self {
        value.0
    }
}

impl<'de> Deserialize<'de> for TagId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        TagId::new(raw).map_err(serde::de::Error::custom)
    }
}

/// A reusable non-sensitive tag definition. Hosts reference [`Tag::id`], not
/// the mutable display name, so renaming never breaks host assignments.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tag {
    pub id: TagId,
    pub name: String,
}

/// Terminal grid size for one server, in character cells. This is a
/// configuration value only: M1 never resizes or opens a terminal with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TerminalSize {
    pub cols: u16,
    pub rows: u16,
}

impl Default for TerminalSize {
    fn default() -> Self {
        Self { cols: 80, rows: 24 }
    }
}

/// Connection-level overrides for one server (M1-03). Every field is optional:
/// `None` inherits the application/default setting for that item. These are
/// preferences persisted for M2 to apply to future connections; M1 only
/// stores and round-trips them and never reports a connection success.
///
/// This type deliberately holds no credentials, passwords, passphrases or key
/// material. Keep all secrets in the operating-system credential store via a
/// `credential_ref` rather than adding fields here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ConnectionOverrides {
    /// Keepalive interval in seconds for this server. `None` inherits the
    /// global setting; `Some(0)` disables keepalive for this server.
    pub keepalive_secs: Option<u32>,
    /// Initial terminal size for this server; `None` uses the default size.
    pub terminal_size: Option<TerminalSize>,
}

/// A reusable, non-sensitive SSH host configuration.
/// Credentials (password / key / agent) are deliberately absent in B01.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshHostConfig {
    pub id: String,
    pub name: String,
    pub address: String,
    pub port: u16,
    pub username: String,
    pub env: EnvTag,
    pub group_id: Option<String>,
    /// Non-sensitive authentication preference (never contains a secret).
    #[serde(default)]
    pub auth_method: AuthMethod,
    /// Public-key file path/reference only; never the key body.
    #[serde(default)]
    pub identity_file: Option<String>,
    /// Reference into the OS credential store (never the credential itself).
    #[serde(default)]
    pub credential_ref: Option<String>,
    #[serde(default)]
    pub favorite: bool,
    /// Unix seconds of the last successful connection, for the local Recents view.
    #[serde(default)]
    pub last_used_at: Option<u64>,
    /// Stable tag references, never display names. A renamed tag keeps the
    /// same [`TagId`], so these references remain valid.
    #[serde(default)]
    pub tags: Vec<TagId>,
    /// Local free-form note. Never a credential store: do not put passwords,
    /// passphrases or private-key text here.
    #[serde(default)]
    pub notes: String,
    /// ProxyJump configuration string (for example `user@bastion:2222`)
    /// reserved for M2 routing. M1 only persists and round-trips it: no code
    /// path interprets it to open a route, and a saved value never means the
    /// jump host is reachable or that a connection succeeded.
    #[serde(default)]
    pub proxy_jump: Option<String>,
    /// Directory the remote shell/workspace should start in on the next
    /// connection. M1 stores it only; `None` means the account/server default.
    #[serde(default)]
    pub initial_directory: Option<String>,
    /// Optional connection-level overrides (keepalive, terminal size). M1
    /// persists them for M2 to apply; they contain no secret material.
    #[serde(default)]
    pub connection_overrides: ConnectionOverrides,
}

/// M1 persists [`SshHostConfig::proxy_jump`] as configuration only. Real
/// routing through a jump host belongs to M2; M1 exposes no code path that
/// uses the stored value and must not present it as a working connection.
pub const PROXY_JUMP_ROUTING_SUPPORTED: bool = false;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshHostDraft {
    pub name: String,
    pub address: String,
    pub port: u16,
    pub username: String,
    pub env: EnvTag,
    pub group_id: Option<String>,
}

/// Every editable non-sensitive SSH host field (M1-T06 full-field CRUD).
///
/// `SshHostDraft` is intentionally kept as the minimal legacy form used by
/// import/tests; this richer value is what the M1 edit dialog submits so
/// notes, ProxyJump, initial directory, connection overrides, tags and the
/// authentication preference can all be created and updated through one
/// validated `ConfigState` call. `last_used_at` stays runtime-managed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshHostDetails {
    pub name: String,
    pub address: String,
    pub port: u16,
    pub username: String,
    pub env: EnvTag,
    pub group_id: Option<String>,
    pub auth_method: AuthMethod,
    pub identity_file: Option<String>,
    pub credential_ref: Option<String>,
    pub favorite: bool,
    pub notes: String,
    pub proxy_jump: Option<String>,
    pub initial_directory: Option<String>,
    pub connection_overrides: ConnectionOverrides,
    pub tags: Vec<TagId>,
}

impl SshHostDetails {
    /// Captures every editable field of an existing host for re-saving.
    pub fn from_host(host: &SshHostConfig) -> Self {
        Self {
            name: host.name.clone(),
            address: host.address.clone(),
            port: host.port,
            username: host.username.clone(),
            env: host.env,
            group_id: host.group_id.clone(),
            auth_method: host.auth_method,
            identity_file: host.identity_file.clone(),
            credential_ref: host.credential_ref.clone(),
            favorite: host.favorite,
            notes: host.notes.clone(),
            proxy_jump: host.proxy_jump.clone(),
            initial_directory: host.initial_directory.clone(),
            connection_overrides: host.connection_overrides,
            tags: host.tags.clone(),
        }
    }
}

/// The seven database engines planned for 1.0. Engines only appear in the
/// "add database connection" form in B01; no driver is bundled or started.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DbEngine {
    #[serde(rename = "mysql")]
    MySql,
    #[serde(rename = "postgresql")]
    PostgreSql,
    #[serde(rename = "sql_server")]
    SqlServer,
    #[serde(rename = "oracle")]
    Oracle,
    #[serde(rename = "sqlite")]
    Sqlite,
    #[serde(rename = "mongodb")]
    MongoDb,
    #[serde(rename = "redis")]
    Redis,
}

impl DbEngine {
    pub const ALL: [DbEngine; 7] = [
        DbEngine::MySql,
        DbEngine::PostgreSql,
        DbEngine::SqlServer,
        DbEngine::Oracle,
        DbEngine::Sqlite,
        DbEngine::MongoDb,
        DbEngine::Redis,
    ];

    pub fn label(self) -> &'static str {
        match self {
            DbEngine::MySql => "MySQL",
            DbEngine::PostgreSql => "PostgreSQL",
            DbEngine::SqlServer => "SQL Server",
            DbEngine::Oracle => "Oracle",
            DbEngine::Sqlite => "SQLite",
            DbEngine::MongoDb => "MongoDB",
            DbEngine::Redis => "Redis",
        }
    }

    /// Default TCP port. SQLite is file based and has no port.
    pub fn default_port(self) -> Option<u16> {
        match self {
            DbEngine::MySql => Some(3306),
            DbEngine::PostgreSql => Some(5432),
            DbEngine::SqlServer => Some(1433),
            DbEngine::Oracle => Some(1521),
            DbEngine::Sqlite => None,
            DbEngine::MongoDb => Some(27017),
            DbEngine::Redis => Some(6379),
        }
    }

    pub fn is_file_based(self) -> bool {
        matches!(self, DbEngine::Sqlite)
    }

    pub fn as_db_str(self) -> &'static str {
        match self {
            DbEngine::MySql => "mysql",
            DbEngine::PostgreSql => "postgresql",
            DbEngine::SqlServer => "sql_server",
            DbEngine::Oracle => "oracle",
            DbEngine::Sqlite => "sqlite",
            DbEngine::MongoDb => "mongodb",
            DbEngine::Redis => "redis",
        }
    }

    pub fn from_db_str(value: &str) -> Option<Self> {
        match value {
            "mysql" => Some(DbEngine::MySql),
            "postgresql" => Some(DbEngine::PostgreSql),
            "sql_server" => Some(DbEngine::SqlServer),
            "oracle" => Some(DbEngine::Oracle),
            "sqlite" => Some(DbEngine::Sqlite),
            "mongodb" => Some(DbEngine::MongoDb),
            "redis" => Some(DbEngine::Redis),
            _ => None,
        }
    }
}

/// A manually added, non-sensitive database connection description.
/// No password, token or connection string is stored in B01.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DbConfig {
    pub id: String,
    pub name: String,
    pub engine: DbEngine,
    /// TCP host for network engines; empty for SQLite.
    pub host: String,
    /// TCP port for network engines; None for SQLite.
    pub port: Option<u16>,
    pub username: String,
    /// Database name / service name for network engines; file path for SQLite.
    pub database: String,
    pub group_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DbConfigDraft {
    pub name: String,
    pub engine: DbEngine,
    pub host: String,
    pub port: Option<u16>,
    pub username: String,
    pub database: String,
    pub group_id: Option<String>,
}

/// Runtime status of a configured database connection. In B01 it is always
/// Disconnected: saving a form never pretends a connection test succeeded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DbConnectionStatus {
    Disconnected,
}

impl DbConnectionStatus {
    pub fn label(self) -> &'static str {
        match self {
            DbConnectionStatus::Disconnected => "未连接",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemeSetting {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeSetting {
    pub const ALL: [ThemeSetting; 3] = [
        ThemeSetting::System,
        ThemeSetting::Light,
        ThemeSetting::Dark,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ThemeSetting::System => "跟随系统",
            ThemeSetting::Light => "浅色",
            ThemeSetting::Dark => "深色",
        }
    }
}

/// Persistent application settings implemented in B01.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: ThemeSetting,
    /// Monospace font size used by the demo terminal, in logical points.
    pub terminal_font_size: u16,
    /// Whether dot-files are listed in the file panel.
    pub show_hidden_files: bool,
    /// SSH keepalive interval in seconds (0 = off). Only sends SSH keepalives;
    /// it never triggers a new login or authentication loop.
    pub ssh_keepalive_secs: u32,
    /// Whether the SSH host list sorts recently used hosts first (local view preference).
    pub hosts_recent_first: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeSetting::System,
            terminal_font_size: 14,
            show_hidden_files: false,
            ssh_keepalive_secs: 30,
            hosts_recent_first: false,
        }
    }
}

impl Settings {
    pub const TERMINAL_FONT_MIN: u16 = 10;
    pub const TERMINAL_FONT_MAX: u16 = 24;

    /// Clamp values loaded from an older or hand-edited file.
    pub fn sanitized(mut self) -> Self {
        self.terminal_font_size = self
            .terminal_font_size
            .clamp(Self::TERMINAL_FONT_MIN, Self::TERMINAL_FONT_MAX);
        self.ssh_keepalive_secs = self.ssh_keepalive_secs.min(3600);
        self
    }
}

pub const DEFAULT_LEFT_WIDTH: f32 = 256.0;
pub const DEFAULT_RIGHT_WIDTH: f32 = 280.0;
pub const MIN_LEFT_WIDTH: f32 = 200.0;
pub const MAX_LEFT_WIDTH: f32 = 440.0;
pub const MIN_RIGHT_WIDTH: f32 = 220.0;
pub const MAX_RIGHT_WIDTH: f32 = 440.0;

/// Per-host manual layout preferences. Adaptive drawer behaviour and focus
/// mode are intentionally *not* stored here: they are temporary presentation.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LayoutPrefs {
    pub left_visible: bool,
    pub right_visible: bool,
    pub left_width: f32,
    pub right_width: f32,
}

impl Default for LayoutPrefs {
    fn default() -> Self {
        Self {
            left_visible: true,
            right_visible: true,
            left_width: DEFAULT_LEFT_WIDTH,
            right_width: DEFAULT_RIGHT_WIDTH,
        }
    }
}

impl LayoutPrefs {
    pub fn sanitized(mut self) -> Self {
        self.left_width = if self.left_width.is_finite() {
            self.left_width.clamp(MIN_LEFT_WIDTH, MAX_LEFT_WIDTH)
        } else {
            DEFAULT_LEFT_WIDTH
        };
        self.right_width = if self.right_width.is_finite() {
            self.right_width.clamp(MIN_RIGHT_WIDTH, MAX_RIGHT_WIDTH)
        } else {
            DEFAULT_RIGHT_WIDTH
        };
        self
    }
}

/// Stable, opaque identifiers for groups, connections, workspaces and terminals.
/// Format is not part of the persisted contract; only uniqueness and stability are.
pub fn new_id(prefix: &str) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{:x}-{:x}-{:x}", nanos, std::process::id(), n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_prefs_are_sanitized() {
        let p = LayoutPrefs {
            left_visible: false,
            right_visible: true,
            left_width: f32::NAN,
            right_width: 9999.0,
        }
        .sanitized();
        assert!(!p.left_visible);
        assert_eq!(p.left_width, DEFAULT_LEFT_WIDTH);
        assert_eq!(p.right_width, MAX_RIGHT_WIDTH);
    }

    #[test]
    fn settings_sanitize_font_size() {
        let s = Settings {
            theme: ThemeSetting::Light,
            terminal_font_size: 99,
            show_hidden_files: true,
            ssh_keepalive_secs: 30,
            hosts_recent_first: false,
        }
        .sanitized();
        assert_eq!(s.terminal_font_size, Settings::TERMINAL_FONT_MAX);
    }

    #[test]
    fn engine_roundtrip_all_seven() {
        assert_eq!(DbEngine::ALL.len(), 7);
        for engine in DbEngine::ALL {
            assert_eq!(DbEngine::from_db_str(engine.as_db_str()), Some(engine));
        }
        assert_eq!(DbEngine::MySql.default_port(), Some(3306));
        assert_eq!(DbEngine::Sqlite.default_port(), None);
        assert!(DbEngine::Sqlite.is_file_based());
    }

    #[test]
    fn env_roundtrip() {
        for env in EnvTag::ALL {
            assert_eq!(EnvTag::from_db_str(env.as_db_str()), Some(env));
        }
        assert!(EnvTag::Production.is_production());
        assert!(!EnvTag::Test.is_production());
    }

    #[test]
    fn ids_are_unique() {
        let a = new_id("term");
        let b = new_id("term");
        assert_ne!(a, b);
        assert!(a.starts_with("term-"));
    }
}
