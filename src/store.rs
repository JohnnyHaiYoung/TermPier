//! Local SQLite persistence and versioned migrations.
//!
//! B01 stores only non-sensitive configuration: groups, connection metadata,
//! per-host layout preferences and settings. Credentials are never accepted by
//! this module. Normal and demo profiles live in separate directories and
//! separate database files.

use crate::config::ConfigState;
use crate::database::SavedQuery;
use crate::demo::{
    DEMO_GROUP_PROD_ID, DEMO_GROUP_TEST_ID, DEMO_HOST_A_ADDRESS, DEMO_HOST_A_ID, DEMO_HOST_A_NAME,
    DEMO_HOST_A_USER, DEMO_HOST_B_ADDRESS, DEMO_HOST_B_ID, DEMO_HOST_B_NAME, DEMO_HOST_B_USER,
};
use crate::m1::data_protection::{
    prepare_migration_backup, verify_migration_precondition, DataProtectionError,
    MigrationPreparation,
};
use crate::m1::secret_audit::sanitize_config_text;
use crate::m1::settings::ShortcutsSettings;
use crate::model::*;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const SCHEMA_VERSION: i64 = 5;
pub const DB_FILE_NAME: &str = "termpier.sqlite3";
/// Migration backups live next to the profile database, never inside the source file.
pub const MIGRATION_BACKUP_DIR_NAME: &str = "m1-migration-backups";
const SETTINGS_KEY: &str = "app_settings";
/// Complete shortcut bindings live under their own settings key; the legacy
/// `app_settings` JSON keeps its exact meaning for old profiles.
const SHORTCUT_SETTINGS_KEY: &str = "app_shortcuts";
const DEMO_SEEDED_KEY: &str = "demo_seeded";
const CONFIG_REVISION_KEY: &str = "config_revision";

/// Run profile. Determines both the data directory and first-run seeding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    Normal,
    Demo,
}

impl Profile {
    pub fn dir_name(self) -> &'static str {
        match self {
            Profile::Normal => "normal",
            Profile::Demo => "demo",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Profile::Normal => "正式配置",
            Profile::Demo => "演示模式",
        }
    }

    pub fn is_demo(self) -> bool {
        matches!(self, Profile::Demo)
    }
}

#[derive(Debug)]
pub enum StoreError {
    Sqlite(rusqlite::Error),
    Io(std::io::Error),
    Json(serde_json::Error),
    Data(String),
    SchemaTooNew(i64),
    /// Another instance changed the configuration after this Store loaded it.
    Conflict {
        expected: i64,
        actual: i64,
    },
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::Sqlite(e) => write!(f, "本地配置数据库错误：{e}"),
            StoreError::Io(e) => write!(f, "本地配置目录错误：{e}"),
            StoreError::Json(e) => write!(f, "配置文件内容无法解析：{e}"),
            StoreError::Data(s) => write!(f, "本地配置内容无效：{s}"),
            StoreError::SchemaTooNew(v) => {
                write!(
                    f,
                    "本地配置数据库版本 {v} 高于当前程序支持的版本 {SCHEMA_VERSION}"
                )
            }
            StoreError::Conflict { expected, actual } => write!(
                f,
                "配置已被另一个实例修改（本地版本 {expected}，存储版本 {actual}）；本次未覆盖对方更改"
            ),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        StoreError::Sqlite(e)
    }
}

impl From<std::io::Error> for StoreError {
    fn from(e: std::io::Error) -> Self {
        StoreError::Io(e)
    }
}

impl From<serde_json::Error> for StoreError {
    fn from(e: serde_json::Error) -> Self {
        StoreError::Json(e)
    }
}

pub type StoreResult<T> = Result<T, StoreError>;

/// Schema migration 1: the complete B01 local schema.
///
/// Foreign key triggers keep SSH and database groups in separate namespaces at
/// the storage layer as well as in pure configuration logic.
const MIGRATION_V1: &str = r#"
CREATE TABLE groups (
    id TEXT PRIMARY KEY NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('ssh', 'database')),
    parent_id TEXT REFERENCES groups(id) ON DELETE SET NULL,
    name TEXT NOT NULL,
    CHECK (parent_id IS NULL OR parent_id <> id)
);
CREATE INDEX idx_groups_kind_parent ON groups(kind, parent_id);

CREATE TRIGGER groups_parent_same_kind_ins
BEFORE INSERT ON groups
WHEN NEW.parent_id IS NOT NULL
 AND COALESCE((SELECT kind FROM groups WHERE id = NEW.parent_id), '') <> NEW.kind
BEGIN
    SELECT RAISE(ABORT, 'group parent kind mismatch');
END;

CREATE TRIGGER groups_parent_same_kind_upd
BEFORE UPDATE OF parent_id, kind ON groups
WHEN NEW.parent_id IS NOT NULL
 AND COALESCE((SELECT kind FROM groups WHERE id = NEW.parent_id), '') <> NEW.kind
BEGIN
    SELECT RAISE(ABORT, 'group parent kind mismatch');
END;

CREATE TABLE ssh_hosts (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    address TEXT NOT NULL,
    port INTEGER NOT NULL CHECK (port BETWEEN 1 AND 65535),
    username TEXT NOT NULL,
    env TEXT NOT NULL,
    group_id TEXT REFERENCES groups(id) ON DELETE SET NULL
);
CREATE INDEX idx_ssh_hosts_group ON ssh_hosts(group_id);

CREATE TRIGGER ssh_hosts_group_kind_ins
BEFORE INSERT ON ssh_hosts
WHEN NEW.group_id IS NOT NULL
 AND COALESCE((SELECT kind FROM groups WHERE id = NEW.group_id), '') <> 'ssh'
BEGIN
    SELECT RAISE(ABORT, 'ssh host group kind mismatch');
END;

CREATE TRIGGER ssh_hosts_group_kind_upd
BEFORE UPDATE OF group_id ON ssh_hosts
WHEN NEW.group_id IS NOT NULL
 AND COALESCE((SELECT kind FROM groups WHERE id = NEW.group_id), '') <> 'ssh'
BEGIN
    SELECT RAISE(ABORT, 'ssh host group kind mismatch');
END;

CREATE TABLE db_configs (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    engine TEXT NOT NULL CHECK (engine IN ('mysql', 'postgresql', 'sql_server', 'oracle', 'sqlite', 'mongodb', 'redis')),
    host TEXT NOT NULL DEFAULT '',
    port INTEGER CHECK (port IS NULL OR (port BETWEEN 1 AND 65535)),
    username TEXT NOT NULL DEFAULT '',
    database TEXT NOT NULL DEFAULT '',
    group_id TEXT REFERENCES groups(id) ON DELETE SET NULL
);
CREATE INDEX idx_db_configs_group ON db_configs(group_id);

CREATE TRIGGER db_configs_group_kind_ins
BEFORE INSERT ON db_configs
WHEN NEW.group_id IS NOT NULL
 AND COALESCE((SELECT kind FROM groups WHERE id = NEW.group_id), '') <> 'database'
BEGIN
    SELECT RAISE(ABORT, 'db config group kind mismatch');
END;

CREATE TRIGGER db_configs_group_kind_upd
BEFORE UPDATE OF group_id ON db_configs
WHEN NEW.group_id IS NOT NULL
 AND COALESCE((SELECT kind FROM groups WHERE id = NEW.group_id), '') <> 'database'
BEGIN
    SELECT RAISE(ABORT, 'db config group kind mismatch');
END;

CREATE TABLE layouts (
    scope TEXT PRIMARY KEY NOT NULL,
    left_visible INTEGER NOT NULL CHECK (left_visible IN (0, 1)),
    right_visible INTEGER NOT NULL CHECK (right_visible IN (0, 1)),
    left_width REAL NOT NULL,
    right_width REAL NOT NULL
);

CREATE TABLE settings (
    key TEXT PRIMARY KEY NOT NULL,
    value TEXT NOT NULL
);
"#;

const MIGRATION_V2: &str = "
CREATE TABLE IF NOT EXISTS known_hosts (
    host TEXT NOT NULL,
    port INTEGER NOT NULL,
    algorithm TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    updated_at INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (host, port, algorithm)
);
";

/// B06 saved SQL library. Created lazily as an additive table without
/// bumping SCHEMA_VERSION.
const SAVED_QUERIES_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS saved_queries (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    connection_id TEXT,
    connection_name TEXT NOT NULL DEFAULT '',
    database TEXT NOT NULL DEFAULT '',
    schema_name TEXT NOT NULL DEFAULT 'main',
    sql TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL DEFAULT 0,
    updated_at_ms INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_saved_queries_name ON saved_queries(name);
"#;

const MIGRATION_V3: &str = "
ALTER TABLE ssh_hosts ADD COLUMN auth_method TEXT NOT NULL DEFAULT 'password';
ALTER TABLE ssh_hosts ADD COLUMN identity_file TEXT;
ALTER TABLE ssh_hosts ADD COLUMN credential_ref TEXT;
ALTER TABLE ssh_hosts ADD COLUMN favorite INTEGER NOT NULL DEFAULT 0;
ALTER TABLE ssh_hosts ADD COLUMN last_used_at INTEGER;
ALTER TABLE ssh_hosts ADD COLUMN tags TEXT NOT NULL DEFAULT '[]';
";

/// M1-03: non-sensitive per-server configuration added after the M1-05A
/// migration/backup gate. Existing rows keep their old values and receive
/// empty/default overrides; no credential column is added.
const MIGRATION_V4: &str = "
ALTER TABLE ssh_hosts ADD COLUMN notes TEXT NOT NULL DEFAULT '';
ALTER TABLE ssh_hosts ADD COLUMN proxy_jump TEXT;
ALTER TABLE ssh_hosts ADD COLUMN initial_directory TEXT;
ALTER TABLE ssh_hosts ADD COLUMN connection_overrides TEXT NOT NULL DEFAULT '{}';
";

/// M1-T06: turn the legacy JSON string-array `ssh_hosts.tags` column into
/// stable tag definitions plus host references. Existing names are migrated
/// once, de-duplicated case-insensitively, and each host keeps its original
/// tag order. The legacy column is then dropped; no host row is deleted.
const MIGRATION_V5: &str = r#"
CREATE TABLE tags (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    CHECK (length(trim(name)) > 0)
);
CREATE UNIQUE INDEX idx_tags_name_nocase ON tags(name COLLATE NOCASE);

CREATE TABLE ssh_host_tags (
    host_id TEXT NOT NULL REFERENCES ssh_hosts(id) ON DELETE CASCADE,
    tag_id TEXT NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
    position INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (host_id, tag_id)
);
CREATE INDEX idx_ssh_host_tags_tag ON ssh_host_tags(tag_id);

INSERT INTO tags (id, name)
SELECT 'tag-' || lower(hex(randomblob(12))), MIN(substr(trim(je.value), 1, 32))
FROM ssh_hosts h,
     json_each(CASE WHEN json_valid(h.tags) AND json_type(h.tags) = 'array' THEN h.tags ELSE '[]' END) AS je
WHERE je.type = 'text' AND trim(je.value) <> ''
GROUP BY substr(trim(je.value), 1, 32) COLLATE NOCASE;

INSERT OR IGNORE INTO ssh_host_tags (host_id, tag_id, position)
SELECT h.id, t.id, je.key
FROM ssh_hosts h,
     json_each(CASE WHEN json_valid(h.tags) AND json_type(h.tags) = 'array' THEN h.tags ELSE '[]' END) AS je
JOIN tags t ON t.name = substr(trim(je.value), 1, 32) COLLATE NOCASE
WHERE je.type = 'text' AND trim(je.value) <> ''
ORDER BY h.rowid, je.key;

ALTER TABLE ssh_hosts DROP COLUMN tags;
"#;

/// Ordered migrations. Version N is applied when PRAGMA user_version < N.
pub const MIGRATIONS: &[&str] = &[
    MIGRATION_V1,
    MIGRATION_V2,
    MIGRATION_V3,
    MIGRATION_V4,
    MIGRATION_V5,
];

/// Computes the isolated directory for a run profile below a base data root.
pub fn profile_dir(base_root: &Path, profile: Profile) -> PathBuf {
    base_root.join(profile.dir_name())
}

/// One trusted SSH host-key record (stored independently from ConfigState).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownHostKey {
    pub host: String,
    pub port: u16,
    pub algorithm: String,
    pub fingerprint: String,
}

/// Apply the shared Text/Config redaction to all user-controlled configuration
/// strings before they are written to SQLite. The caller's ConfigState is not
/// mutated; save_config returns the sanitized snapshot that was persisted.
fn sanitized_config_for_storage(config: &ConfigState) -> ConfigState {
    let mut sanitized = config.clone();
    for group in &mut sanitized.groups {
        group.name = sanitize_config_text(&group.name);
    }
    for tag in &mut sanitized.tags {
        tag.name = sanitize_config_text(&tag.name);
    }
    for host in &mut sanitized.ssh_hosts {
        host.name = sanitize_config_text(&host.name);
        host.address = sanitize_config_text(&host.address);
        host.username = sanitize_config_text(&host.username);
        if let Some(value) = &mut host.identity_file {
            *value = sanitize_config_text(value);
        }
        if let Some(value) = &mut host.credential_ref {
            *value = sanitize_config_text(value);
        }
        host.notes = sanitize_config_text(&host.notes);
        if let Some(value) = &mut host.proxy_jump {
            *value = sanitize_config_text(value);
        }
        if let Some(value) = &mut host.initial_directory {
            *value = sanitize_config_text(value);
        }
    }
    for db in &mut sanitized.db_configs {
        db.name = sanitize_config_text(&db.name);
        db.host = sanitize_config_text(&db.host);
        db.username = sanitize_config_text(&db.username);
        db.database = sanitize_config_text(&db.database);
    }
    sanitized
}

pub struct Store {
    conn: Connection,
    profile: Profile,
    path: PathBuf,
}

impl Store {
    /// Opens (creating if needed) the SQLite file and runs pending migrations.
    pub fn open(path: impl AsRef<Path>, profile: Profile) -> StoreResult<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let mut conn = Connection::open(&path)?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(Duration::from_secs(3))?;
        // M1-05A: never migrate an existing v1/v2/v3 database without a verified
        // closed-file backup first. Fresh databases (user_version 0) have no
        // existing data to protect, and newer schemas are refused by migrate().
        let current: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if current >= 1 && current < SCHEMA_VERSION {
            drop(conn);
            let backup_dir = path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join(MIGRATION_BACKUP_DIR_NAME);
            let preparation = prepare_migration_backup(&path, &backup_dir)
                .map_err(store_data_protection_error)?;
            if let MigrationPreparation::BackupCreated { receipt, .. } = preparation {
                verify_migration_precondition(&backup_dir, &receipt, &path)
                    .map_err(store_data_protection_error)?;
            }
            conn = Connection::open(&path)?;
            conn.pragma_update(None, "foreign_keys", "ON")?;
            conn.busy_timeout(Duration::from_secs(3))?;
        }
        migrate(&mut conn)?;
        conn.execute_batch(SAVED_QUERIES_SCHEMA)?;
        if profile == Profile::Demo {
            seed_demo_if_needed(&mut conn)?;
        }
        Ok(Self {
            conn,
            profile,
            path,
        })
    }

    /// Opens termpier.sqlite3 inside an already isolated profile directory.
    pub fn open_in_dir(dir: impl AsRef<Path>, profile: Profile) -> StoreResult<Self> {
        Self::open(dir.as_ref().join(DB_FILE_NAME), profile)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn profile(&self) -> Profile {
        self.profile
    }

    /// Current schema version (SQLite PRAGMA user_version).
    pub fn schema_version(&self) -> StoreResult<i64> {
        Ok(self
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))?)
    }

    /// Reads all groups and connection profiles into a snapshot that carries
    /// the exact revision read in the same transaction. This is a pure read:
    /// it never changes any state on the Store or on previously returned
    /// snapshots. Demo seeding happens once at open time; normal profiles
    /// never contain seeded rows.
    pub fn load_config(&self) -> StoreResult<ConfigState> {
        // One read transaction gives a consistent snapshot even while another
        // instance commits a save between our individual SELECT statements.
        let tx = self.conn.unchecked_transaction()?;
        let mut config = ConfigState::default();

        let mut stmt = tx.prepare("SELECT id, kind, parent_id, name FROM groups ORDER BY rowid")?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        for row in rows {
            let (id, kind, parent_id, name) = row?;
            let kind = GroupKind::from_db_str(&kind)
                .ok_or_else(|| StoreError::Data(format!("未知分组类型：{kind}")))?;
            config.groups.push(Group {
                id,
                kind,
                parent_id,
                name,
            });
        }

        // Tags are definitions with stable IDs; hosts reference them only by
        // ID through ssh_host_tags. Definition order and host assignment order
        // are both preserved.
        let mut stmt = tx.prepare("SELECT id, name FROM tags ORDER BY rowid")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (id, name) = row?;
            let id = TagId::new(id)
                .map_err(|error| StoreError::Data(format!("无效标签 ID：{error}")))?;
            config.tags.push(Tag { id, name });
        }

        let mut host_tags: HashMap<String, Vec<TagId>> = HashMap::new();
        let mut stmt = tx.prepare("SELECT host_id, tag_id FROM ssh_host_tags ORDER BY rowid")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (host_id, tag_id) = row?;
            let tag_id = TagId::new(tag_id)
                .map_err(|error| StoreError::Data(format!("无效标签 ID：{error}")))?;
            if !config.tags.iter().any(|tag| tag.id == tag_id) {
                return Err(StoreError::Data(format!(
                    "主机 {host_id} 引用了不存在的标签 {tag_id}"
                )));
            }
            host_tags.entry(host_id).or_default().push(tag_id);
        }

        let mut stmt = tx.prepare(
            "SELECT id, name, address, port, username, env, group_id, auth_method, identity_file, credential_ref, favorite, last_used_at, notes, proxy_jump, initial_directory, connection_overrides FROM ssh_hosts ORDER BY rowid",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, Option<String>>(8)?,
                row.get::<_, Option<String>>(9)?,
                row.get::<_, i64>(10)?,
                row.get::<_, Option<i64>>(11)?,
                row.get::<_, String>(12)?,
                row.get::<_, Option<String>>(13)?,
                row.get::<_, Option<String>>(14)?,
                row.get::<_, String>(15)?,
            ))
        })?;
        for row in rows {
            let (
                id,
                name,
                address,
                port,
                username,
                env,
                group_id,
                auth_method,
                identity_file,
                credential_ref,
                favorite,
                last_used_at,
                notes,
                proxy_jump,
                initial_directory,
                connection_overrides,
            ) = row?;
            let env = EnvTag::from_db_str(&env)
                .ok_or_else(|| StoreError::Data(format!("未知环境标记：{env}")))?;
            let port =
                u16::try_from(port).map_err(|_| StoreError::Data(format!("无效端口：{port}")))?;
            let connection_overrides: ConnectionOverrides =
                serde_json::from_str(&connection_overrides).unwrap_or_default();
            let tags = host_tags.remove(&id).unwrap_or_default();
            config.ssh_hosts.push(SshHostConfig {
                id,
                name,
                address,
                port,
                username,
                env,
                group_id,
                auth_method: AuthMethod::from_db_str(&auth_method).unwrap_or_default(),
                identity_file,
                credential_ref,
                favorite: favorite != 0,
                last_used_at: last_used_at.and_then(|v| u64::try_from(v).ok()),
                tags,
                notes,
                proxy_jump,
                initial_directory,
                connection_overrides,
            });
        }

        let mut stmt = tx.prepare(
            "SELECT id, name, engine, host, port, username, database, group_id FROM db_configs ORDER BY rowid",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<i64>>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, Option<String>>(7)?,
            ))
        })?;
        for row in rows {
            let (id, name, engine, host, port, username, database, group_id) = row?;
            let engine = DbEngine::from_db_str(&engine)
                .ok_or_else(|| StoreError::Data(format!("未知数据库引擎：{engine}")))?;
            let port = match port {
                Some(p) => {
                    Some(u16::try_from(p).map_err(|_| StoreError::Data(format!("无效端口：{p}")))?)
                }
                None => None,
            };
            config.db_configs.push(DbConfig {
                id,
                name,
                engine,
                host,
                port,
                username,
                database,
                group_id,
            });
        }

        let rev = read_config_revision(&tx)?;
        config.set_revision(rev);
        Ok(config)
    }

    /// Atomically replaces all configuration rows in one transaction using
    /// the revision carried by the supplied snapshot itself. Returns the new
    /// snapshot (same data, revision + 1) for the caller to commit in memory.
    /// Groups are inserted without parents first, then linked, so arbitrary
    /// vector order (for example after moves) never violates foreign keys.
    /// B06: saved SQL library (persists across restarts; opening never runs SQL).
    pub fn load_saved_queries(&self) -> StoreResult<Vec<SavedQuery>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, connection_id, connection_name, database, schema_name, sql, created_at_ms, updated_at_ms FROM saved_queries ORDER BY updated_at_ms DESC, rowid DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(SavedQuery {
                id: row.get(0)?,
                name: row.get(1)?,
                connection_id: row.get(2)?,
                connection_name: row.get(3)?,
                database: row.get(4)?,
                schema: row.get(5)?,
                sql: row.get(6)?,
                created_at_ms: row.get(7)?,
                updated_at_ms: row.get(8)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn upsert_saved_query(&mut self, query: &SavedQuery) -> StoreResult<()> {
        self.conn.execute(
            "INSERT INTO saved_queries (id, name, connection_id, connection_name, database, schema_name, sql, created_at_ms, updated_at_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) ON CONFLICT(id) DO UPDATE SET name=excluded.name, connection_id=excluded.connection_id, connection_name=excluded.connection_name, database=excluded.database, schema_name=excluded.schema_name, sql=excluded.sql, updated_at_ms=excluded.updated_at_ms",
            params![
                query.id,
                query.name,
                query.connection_id,
                query.connection_name,
                query.database,
                query.schema,
                query.sql,
                query.created_at_ms,
                query.updated_at_ms
            ],
        )?;
        Ok(())
    }

    pub fn delete_saved_query(&mut self, id: &str) -> StoreResult<()> {
        self.conn
            .execute("DELETE FROM saved_queries WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn save_config(&mut self, config: &ConfigState) -> StoreResult<ConfigState> {
        // Shared T17 redaction: every user-controlled text field (notes,
        // ProxyJump, names, paths, credentials refs, DB metadata) is sanitized
        // before it can reach SQLite. The caller snapshot is left untouched.
        let mut sanitized = sanitized_config_for_storage(config);
        // Reject dangling/duplicate tag references before touching the database
        // (the v5 foreign keys and composite primary key are the final guard).
        sanitized
            .validate_tags()
            .map_err(|error| StoreError::Data(format!("标签配置无效：{error}")))?;
        let expected = config.revision();
        // IMMEDIATE takes the write lock before reading the revision, so two
        // instances racing with the same snapshot cannot both succeed.
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let actual = read_config_revision(&tx)?;
        if actual != expected {
            return Err(StoreError::Conflict { expected, actual });
        }
        tx.execute("DELETE FROM ssh_host_tags", [])?;
        tx.execute("DELETE FROM ssh_hosts", [])?;
        tx.execute("DELETE FROM db_configs", [])?;
        tx.execute("DELETE FROM groups", [])?;
        tx.execute("DELETE FROM tags", [])?;
        for g in &sanitized.groups {
            tx.execute(
                "INSERT INTO groups (id, kind, parent_id, name) VALUES (?1, ?2, NULL, ?3)",
                params![g.id, g.kind.as_db_str(), g.name],
            )?;
        }
        for g in &sanitized.groups {
            if let Some(parent) = &g.parent_id {
                tx.execute(
                    "UPDATE groups SET parent_id = ?1 WHERE id = ?2",
                    params![parent, g.id],
                )?;
            }
        }
        for tag in &sanitized.tags {
            tx.execute(
                "INSERT INTO tags (id, name) VALUES (?1, ?2)",
                params![tag.id.as_str(), tag.name],
            )?;
        }
        for h in &sanitized.ssh_hosts {
            let overrides_json =
                serde_json::to_string(&h.connection_overrides).unwrap_or_else(|_| "{}".to_string());
            tx.execute(
                "INSERT INTO ssh_hosts (id, name, address, port, username, env, group_id, auth_method, identity_file, credential_ref, favorite, last_used_at, notes, proxy_jump, initial_directory, connection_overrides) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
                params![
                    h.id,
                    h.name,
                    h.address,
                    h.port as i64,
                    h.username,
                    h.env.as_db_str(),
                    h.group_id,
                    h.auth_method.db_str(),
                    h.identity_file,
                    h.credential_ref,
                    i64::from(h.favorite),
                    h.last_used_at.and_then(|v| i64::try_from(v).ok()),
                    h.notes,
                    h.proxy_jump,
                    h.initial_directory,
                    overrides_json
                ],
            )?;
        }
        for h in &sanitized.ssh_hosts {
            for (position, tag_id) in h.tags.iter().enumerate() {
                tx.execute(
                    "INSERT INTO ssh_host_tags (host_id, tag_id, position) VALUES (?1, ?2, ?3)",
                    params![h.id, tag_id.as_str(), position as i64],
                )?;
            }
        }
        for c in &sanitized.db_configs {
            tx.execute(
                "INSERT INTO db_configs (id, name, engine, host, port, username, database, group_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    c.id,
                    c.name,
                    c.engine.as_db_str(),
                    c.host,
                    c.port.map(|p| p as i64),
                    c.username,
                    c.database,
                    c.group_id
                ],
            )?;
        }
        write_config_revision(&tx, actual + 1)?;
        tx.commit()?;
        sanitized.set_revision(actual + 1);
        Ok(sanitized)
    }

    /// Trusted host-key records for an endpoint (all algorithms). This table is
    /// separate from ConfigState and never touched by save_config snapshots.
    pub fn known_host_keys(&self, host: &str, port: u16) -> StoreResult<Vec<KnownHostKey>> {
        Self::read_host_keys(&self.conn, host, port)
    }

    fn read_host_keys(conn: &Connection, host: &str, port: u16) -> StoreResult<Vec<KnownHostKey>> {
        let mut stmt = conn.prepare(
            "SELECT host, port, algorithm, fingerprint FROM known_hosts WHERE host = ?1 AND port = ?2 ORDER BY algorithm",
        )?;
        let rows = stmt.query_map(params![host, port as i64], |row| {
            Ok(KnownHostKey {
                host: row.get(0)?,
                port: u16::try_from(row.get::<_, i64>(1)?).unwrap_or(port),
                algorithm: row.get(2)?,
                fingerprint: row.get(3)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Records (or explicitly replaces, after user confirmation) the trusted
    /// key for one host/port/algorithm tuple.
    pub fn trust_host_key(
        &mut self,
        host: &str,
        port: u16,
        algorithm: &str,
        fingerprint: &str,
    ) -> StoreResult<()> {
        Self::write_host_key(&self.conn, host, port, algorithm, fingerprint)
    }

    /// An old prompt must not overwrite a concurrent trust decision for this endpoint.
    pub(crate) fn confirm_host_key(
        &mut self,
        host: &str,
        port: u16,
        algorithm: &str,
        fingerprint: &str,
        shown: &[KnownHostKey],
    ) -> StoreResult<bool> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = Self::read_host_keys(&tx, host, port)?;
        if current != shown {
            return Ok(current
                .iter()
                .any(|k| k.algorithm == algorithm && k.fingerprint == fingerprint));
        }
        Self::write_host_key(&tx, host, port, algorithm, fingerprint)?;
        tx.commit()?;
        Ok(true)
    }

    fn write_host_key(
        conn: &Connection,
        host: &str,
        port: u16,
        algorithm: &str,
        fingerprint: &str,
    ) -> StoreResult<()> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        conn.execute(
            "INSERT INTO known_hosts (host, port, algorithm, fingerprint, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(host, port, algorithm) DO UPDATE SET fingerprint = excluded.fingerprint, updated_at = excluded.updated_at",
            params![host, port as i64, algorithm, fingerprint, now],
        )?;
        Ok(())
    }

    pub fn load_layouts(&self) -> StoreResult<HashMap<String, LayoutPrefs>> {
        let mut map = HashMap::new();
        let mut stmt = self.conn.prepare(
            "SELECT scope, left_visible, right_visible, left_width, right_width FROM layouts",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, f64>(3)?,
                row.get::<_, f64>(4)?,
            ))
        })?;
        for row in rows {
            let (scope, left_visible, right_visible, left_width, right_width) = row?;
            let prefs = LayoutPrefs {
                left_visible: left_visible != 0,
                right_visible: right_visible != 0,
                left_width: left_width as f32,
                right_width: right_width as f32,
            }
            .sanitized();
            map.insert(scope, prefs);
        }
        Ok(map)
    }

    pub fn save_layout(&mut self, scope: &str, prefs: &LayoutPrefs) -> StoreResult<()> {
        let prefs = prefs.sanitized();
        self.conn.execute(
            "INSERT INTO layouts (scope, left_visible, right_visible, left_width, right_width) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(scope) DO UPDATE SET left_visible = excluded.left_visible, right_visible = excluded.right_visible,
                 left_width = excluded.left_width, right_width = excluded.right_width",
            params![
                scope,
                i64::from(prefs.left_visible),
                i64::from(prefs.right_visible),
                prefs.left_width as f64,
                prefs.right_width as f64
            ],
        )?;
        Ok(())
    }

    /// Removes all saved layout preferences. Connections, groups and settings
    /// are untouched. Used by "恢复布局".
    pub fn clear_layouts(&mut self) -> StoreResult<()> {
        self.conn.execute("DELETE FROM layouts", [])?;
        Ok(())
    }

    pub fn load_settings(&self) -> StoreResult<Settings> {
        let raw: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![SETTINGS_KEY],
                |row| row.get(0),
            )
            .ok();
        match raw {
            None => Ok(Settings::default()),
            Some(text) => {
                let settings: Settings = serde_json::from_str(&text)?;
                Ok(settings.sanitized())
            }
        }
    }

    pub fn save_settings(&mut self, settings: &Settings) -> StoreResult<()> {
        let sanitized = settings.clone().sanitized();
        let text = serde_json::to_string(&sanitized)?;
        self.conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![SETTINGS_KEY, text],
        )?;
        Ok(())
    }

    /// Loads the persisted M1 shortcut bindings. `Ok(None)` means no shortcut
    /// record has been written yet (fresh or legacy profiles use registry
    /// defaults); an explicitly saved empty binding list is `Ok(Some(empty))`.
    pub fn load_shortcut_settings(&self) -> StoreResult<Option<ShortcutsSettings>> {
        let raw = setting_text(&self.conn, SHORTCUT_SETTINGS_KEY)?;
        match raw {
            None => Ok(None),
            Some(text) => {
                let shortcuts: ShortcutsSettings = serde_json::from_str(&text)?;
                Ok(Some(shortcuts))
            }
        }
    }

    /// Persists only the shortcut bindings under their own key.
    pub fn save_shortcut_settings(&mut self, shortcuts: &ShortcutsSettings) -> StoreResult<()> {
        let text = serde_json::to_string(shortcuts)?;
        self.conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![SHORTCUT_SETTINGS_KEY, text],
        )?;
        Ok(())
    }

    /// Saves legacy settings and shortcut bindings in one SQLite transaction so
    /// the settings save pipeline never persists only one of the two.
    pub fn save_settings_with_shortcuts(
        &mut self,
        settings: &Settings,
        shortcuts: &ShortcutsSettings,
    ) -> StoreResult<()> {
        let sanitized = settings.clone().sanitized();
        let settings_text = serde_json::to_string(&sanitized)?;
        let shortcuts_text = serde_json::to_string(shortcuts)?;
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![SETTINGS_KEY, settings_text],
        )?;
        tx.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![SHORTCUT_SETTINGS_KEY, shortcuts_text],
        )?;
        tx.commit()?;
        Ok(())
    }

    #[cfg(test)]
    fn setting(&self, key: &str) -> Option<String> {
        self.conn
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .ok()
    }
}

fn setting_text(conn: &Connection, key: &str) -> StoreResult<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT value FROM settings WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )
        .optional()?)
}

fn read_config_revision(conn: &Connection) -> StoreResult<i64> {
    match setting_text(conn, CONFIG_REVISION_KEY)? {
        None => Ok(0),
        Some(text) => text
            .trim()
            .parse::<i64>()
            .map_err(|_| StoreError::Data("配置版本不是有效整数".into())),
    }
}

fn write_config_revision(conn: &Connection, value: i64) -> StoreResult<()> {
    conn.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2)\n         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![CONFIG_REVISION_KEY, value.to_string()],
    )?;
    Ok(())
}

fn migrate(conn: &mut Connection) -> StoreResult<()> {
    let current: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if current > SCHEMA_VERSION {
        return Err(StoreError::SchemaTooNew(current));
    }
    for (index, sql) in MIGRATIONS.iter().enumerate() {
        let version = (index + 1) as i64;
        if current < version {
            let tx = conn.transaction()?;
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", version)?;
            tx.commit()?;
        }
    }
    Ok(())
}

fn store_data_protection_error(error: DataProtectionError) -> StoreError {
    match error {
        DataProtectionError::SchemaTooNew { found, .. } => StoreError::SchemaTooNew(found),
        other => StoreError::Data(format!("迁移前数据保护校验失败：{other}")),
    }
}

fn seed_demo_if_needed(conn: &mut Connection) -> StoreResult<()> {
    let seeded: Option<String> = conn
        .query_row(
            "SELECT value FROM settings WHERE key = ?1",
            params![DEMO_SEEDED_KEY],
            |row| row.get(0),
        )
        .ok();
    if seeded.is_some() {
        return Ok(());
    }
    let tx = conn.transaction()?;
    tx.execute(
        "INSERT INTO groups (id, kind, parent_id, name) VALUES (?1, 'ssh', NULL, ?2)",
        params![DEMO_GROUP_TEST_ID, "测试环境"],
    )?;
    tx.execute(
        "INSERT INTO groups (id, kind, parent_id, name) VALUES (?1, 'ssh', NULL, ?2)",
        params![DEMO_GROUP_PROD_ID, "生产环境"],
    )?;
    tx.execute(
        "INSERT INTO ssh_hosts (id, name, address, port, username, env, group_id) VALUES (?1, ?2, ?3, 22, ?4, 'test', ?5)",
        params![DEMO_HOST_A_ID, DEMO_HOST_A_NAME, DEMO_HOST_A_ADDRESS, DEMO_HOST_A_USER, DEMO_GROUP_TEST_ID],
    )?;
    tx.execute(
        "INSERT INTO ssh_hosts (id, name, address, port, username, env, group_id) VALUES (?1, ?2, ?3, 22, ?4, 'production', ?5)",
        params![DEMO_HOST_B_ID, DEMO_HOST_B_NAME, DEMO_HOST_B_ADDRESS, DEMO_HOST_B_USER, DEMO_GROUP_PROD_ID],
    )?;
    tx.execute(
        "INSERT INTO settings (key, value) VALUES (?1, '1')",
        params![DEMO_SEEDED_KEY],
    )?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ConfigState;
    use tempfile::tempdir;

    fn normal_store() -> (tempfile::TempDir, Store) {
        let dir = tempdir().unwrap();
        let store = Store::open_in_dir(dir.path().join("normal"), Profile::Normal).unwrap();
        (dir, store)
    }

    #[test]
    fn fresh_normal_profile_is_empty_and_schema_is_versioned() {
        let (_dir, store) = normal_store();
        assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
        let config = store.load_config().unwrap();
        assert!(config.groups.is_empty());
        assert!(config.ssh_hosts.is_empty());
        assert!(config.db_configs.is_empty());
        assert!(store.load_layouts().unwrap().is_empty());
        assert_eq!(store.load_settings().unwrap(), Settings::default());
        // No demo marker is ever written to a normal profile.
        assert!(store.setting(DEMO_SEEDED_KEY).is_none());
        assert_eq!(store.profile(), Profile::Normal);
    }

    #[test]
    fn migrations_are_idempotent_and_data_survives_reopen() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("termpier.sqlite3");
        let mut config = ConfigState::default();
        {
            let mut store = Store::open(&path, Profile::Normal).unwrap();
            assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
            let g = config.add_group(GroupKind::Ssh, "测试环境", None).unwrap();
            config
                .add_group(GroupKind::Ssh, "订单", Some(&g.id))
                .unwrap();
            config
                .add_ssh_host(SshHostDraft {
                    name: "api-01".into(),
                    address: "192.0.2.10".into(),
                    port: 2222,
                    username: "dev".into(),
                    env: EnvTag::Test,
                    group_id: Some(g.id.clone()),
                })
                .unwrap();
            let db_group = config
                .add_group(GroupKind::Database, "测试环境", None)
                .unwrap();
            config
                .add_db_config(DbConfigDraft {
                    name: "orders-pg".into(),
                    engine: DbEngine::PostgreSql,
                    host: "db.internal".into(),
                    port: Some(5432),
                    username: "app".into(),
                    database: "orders".into(),
                    group_id: Some(db_group.id),
                })
                .unwrap();
            store.save_config(&config).unwrap();
            let prefs = LayoutPrefs {
                left_visible: false,
                right_visible: true,
                left_width: 310.0,
                right_width: 240.0,
            };
            store.save_layout("host-a", &prefs).unwrap();
            store
                .save_settings(&Settings {
                    theme: ThemeSetting::Dark,
                    terminal_font_size: 18,
                    show_hidden_files: true,
                    ssh_keepalive_secs: 30,
                    hosts_recent_first: false,
                })
                .unwrap();
        }
        // Reopen: migration must not run again and all data is restored.
        let mut store = Store::open(&path, Profile::Normal).unwrap();
        assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
        assert_eq!(store.load_config().unwrap(), config);
        assert_eq!(
            store.load_layouts().unwrap().get("host-a"),
            Some(&LayoutPrefs {
                left_visible: false,
                right_visible: true,
                left_width: 310.0,
                right_width: 240.0,
            })
        );
        let settings = store.load_settings().unwrap();
        assert_eq!(settings.theme, ThemeSetting::Dark);
        assert_eq!(settings.terminal_font_size, 18);
        assert!(settings.show_hidden_files);

        // Layout reset does not delete configuration or preferences.
        store.clear_layouts().unwrap();
        assert!(store.load_layouts().unwrap().is_empty());
        assert_eq!(store.load_config().unwrap(), config);
        assert_eq!(store.load_settings().unwrap().theme, ThemeSetting::Dark);
    }

    #[test]
    fn newer_schema_is_rejected_instead_of_corrupted() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("future.sqlite3");
        {
            let conn = Connection::open(&path).unwrap();
            conn.pragma_update(None, "user_version", 99).unwrap();
        }
        let err = Store::open(&path, Profile::Normal)
            .err()
            .expect("must refuse newer schema");
        assert!(matches!(err, StoreError::SchemaTooNew(99)));
    }

    #[test]
    fn demo_and_normal_profiles_are_fully_isolated() {
        let root = tempdir().unwrap();
        let normal_path = profile_dir(root.path(), Profile::Normal).join(DB_FILE_NAME);
        let demo_path = profile_dir(root.path(), Profile::Demo).join(DB_FILE_NAME);
        assert_ne!(normal_path, demo_path);

        let mut normal = Store::open(&normal_path, Profile::Normal).unwrap();
        let mut demo = Store::open(&demo_path, Profile::Demo).unwrap();

        let normal_config = normal.load_config().unwrap();
        assert!(normal_config.ssh_hosts.is_empty());
        assert!(normal_config.groups.is_empty());

        let demo_config = demo.load_config().unwrap();
        assert_eq!(demo_config.ssh_hosts.len(), 2);
        let ids: Vec<&str> = demo_config
            .ssh_hosts
            .iter()
            .map(|h| h.id.as_str())
            .collect();
        assert!(ids.contains(&DEMO_HOST_A_ID));
        assert!(ids.contains(&DEMO_HOST_B_ID));
        assert!(demo_config
            .ssh_hosts
            .iter()
            .all(|h| h.env == EnvTag::Test || h.env == EnvTag::Production));
        assert_eq!(demo_config.groups.len(), 2);
        assert!(demo_config.db_configs.is_empty());
        assert!(demo_config.groups.iter().all(|g| g.kind == GroupKind::Ssh));

        // A demo edit is not visible to the normal profile.
        let mut edited = demo_config.clone();
        edited.ssh_hosts[0].name = "renamed-in-demo".into();
        demo.save_config(&edited).unwrap();
        assert_eq!(normal.load_config().unwrap().ssh_hosts.len(), 0);
        // Reopen demo: seed does not duplicate rows and edit survives.
        drop(demo);
        let demo2 = Store::open(&demo_path, Profile::Demo).unwrap();
        let reloaded = demo2.load_config().unwrap();
        assert_eq!(reloaded.ssh_hosts.len(), 2);
        assert_eq!(reloaded.groups.len(), 2);
        assert_eq!(reloaded.ssh_hosts[0].name, "renamed-in-demo");

        // Normal writes stay out of demo data.
        let mut config = ConfigState::default();
        config
            .add_ssh_host(SshHostDraft {
                name: "real-config".into(),
                address: "192.0.2.50".into(),
                port: 22,
                username: "ops".into(),
                env: EnvTag::Dev,
                group_id: None,
            })
            .unwrap();
        normal.save_config(&config).unwrap();
        let demo_after = demo2.load_config().unwrap();
        assert!(demo_after.ssh_hosts.iter().all(|h| h.name != "real-config"));
        assert_eq!(normal.load_config().unwrap().ssh_hosts.len(), 1);
    }

    #[test]
    fn storage_triggers_reject_cross_kind_group_references() {
        let (_dir, mut store) = normal_store();
        let mut config = ConfigState::default();
        let ssh_group = config.add_group(GroupKind::Ssh, "ssh-only", None).unwrap();
        let db_group = config
            .add_group(GroupKind::Database, "db-only", None)
            .unwrap();
        let host = config
            .add_ssh_host(SshHostDraft {
                name: "api".into(),
                address: "192.0.2.1".into(),
                port: 22,
                username: "dev".into(),
                env: EnvTag::Test,
                group_id: None,
            })
            .unwrap();
        let mut bad = config.clone();
        bad.ssh_hosts[0].group_id = Some(db_group.id.clone());
        assert!(store.save_config(&bad).is_err());
        // The failed transaction leaves the previous configuration intact.
        store.save_config(&config).unwrap();
        assert_eq!(store.load_config().unwrap(), config);
        assert!(store.load_config().unwrap().host(&host.id).is_some());
        assert!(store.load_config().unwrap().group(&ssh_group.id).is_some());
    }

    #[test]
    fn concurrent_store_handles_conflict_instead_of_overwriting() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("normal").join("termpier.sqlite3");
        let mut a = Store::open(&path, Profile::Normal).unwrap();
        let mut b = Store::open(&path, Profile::Normal).unwrap();
        let mut ca = a.load_config().unwrap();
        let mut cb = b.load_config().unwrap();
        ca.add_group(GroupKind::Ssh, "a", None).unwrap();
        a.save_config(&ca).unwrap();
        cb.add_group(GroupKind::Database, "b", None).unwrap();
        assert!(matches!(
            b.save_config(&cb),
            Err(StoreError::Conflict {
                expected: 0,
                actual: 1
            })
        ));
        let after_conflict = b.load_config().unwrap();
        assert!(after_conflict.groups.iter().any(|g| g.name == "a"));
        assert!(!after_conflict.groups.iter().any(|g| g.name == "b"));
        // After reloading, a merged snapshot saves normally and both changes persist.
        let mut merged = b.load_config().unwrap();
        merged.add_group(GroupKind::Database, "b", None).unwrap();
        b.save_config(&merged).unwrap();
        let current = a.load_config().unwrap();
        assert!(current.groups.iter().any(|g| g.name == "a"));
        assert!(current.groups.iter().any(|g| g.name == "b"));
    }

    #[test]
    fn group_delete_snapshot_save_is_atomic_and_keeps_members() {
        let (_dir, mut store) = normal_store();
        let mut config = ConfigState::default();
        let root = config.add_group(GroupKind::Ssh, "根", None).unwrap();
        let mid = config
            .add_group(GroupKind::Ssh, "中间", Some(&root.id))
            .unwrap();
        let leaf = config
            .add_group(GroupKind::Ssh, "叶", Some(&mid.id))
            .unwrap();
        let host = config
            .add_ssh_host(SshHostDraft {
                name: "api".into(),
                address: "192.0.2.2".into(),
                port: 22,
                username: "dev".into(),
                env: EnvTag::Test,
                group_id: Some(mid.id.clone()),
            })
            .unwrap();
        let saved = store.save_config(&config).unwrap();
        assert_eq!(saved.revision(), 1);
        let mut next = saved.clone();
        let report = next.delete_group(GroupKind::Ssh, &mid.id).unwrap();
        assert_eq!(report.moved_ssh_hosts, 1);
        let saved_next = store.save_config(&next).unwrap();
        assert_eq!(saved_next.revision(), 2);
        let loaded = store.load_config().unwrap();
        assert_eq!(loaded, next);
        assert_eq!(loaded.revision(), saved_next.revision());
        assert_eq!(
            loaded.group(&leaf.id).unwrap().parent_id.as_deref(),
            Some(root.id.as_str())
        );
        assert_eq!(
            loaded.host(&host.id).unwrap().group_id.as_deref(),
            Some(root.id.as_str())
        );
    }

    #[test]
    fn load_config_is_pure_and_old_snapshots_keep_their_own_revision() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("normal").join("termpier.sqlite3");
        let mut a = Store::open(&path, Profile::Normal).unwrap();
        let mut b = Store::open(&path, Profile::Normal).unwrap();
        let old = a.load_config().unwrap();
        assert_eq!(old.revision(), 0);
        let mut peer = b.load_config().unwrap();
        peer.add_group(GroupKind::Database, "peer", None).unwrap();
        let saved_peer = b.save_config(&peer).unwrap();
        assert_eq!(saved_peer.revision(), 1);
        // Reading the newer snapshot through the same handle must not upgrade
        // the revision carried by the older snapshot.
        let fresh = a.load_config().unwrap();
        assert_eq!(fresh.revision(), 1);
        assert_eq!(old.revision(), 0);
        let mut stale = old.clone();
        stale.add_group(GroupKind::Ssh, "stale", None).unwrap();
        assert_eq!(stale.revision(), 0);
        assert!(matches!(
            a.save_config(&stale),
            Err(StoreError::Conflict {
                expected: 0,
                actual: 1
            })
        ));
        let current = Store::open(&path, Profile::Normal)
            .unwrap()
            .load_config()
            .unwrap();
        assert_eq!(current.revision(), 1);
        assert!(current.groups.iter().any(|g| g.name == "peer"));
        assert!(!current.groups.iter().any(|g| g.name == "stale"));
        // The explicitly carried revision is what succeeds after a fresh load.
        let mut next = fresh;
        next.add_group(GroupKind::Ssh, "next", None).unwrap();
        let saved_next = a.save_config(&next).unwrap();
        assert_eq!(saved_next.revision(), 2);
        // Old snapshots remain old after further reads and writes.
        assert_eq!(old.revision(), 0);
        assert_eq!(saved_peer.revision(), 1);
    }

    #[test]
    fn layout_widths_are_clamped_and_upserted() {
        let (_dir, mut store) = normal_store();
        store
            .save_layout(
                "h1",
                &LayoutPrefs {
                    left_width: 5.0,
                    right_width: 9000.0,
                    left_visible: true,
                    right_visible: false,
                },
            )
            .unwrap();
        store
            .save_layout(
                "h1",
                &LayoutPrefs {
                    left_width: 320.0,
                    right_width: 250.0,
                    left_visible: false,
                    right_visible: true,
                },
            )
            .unwrap();
        let map = store.load_layouts().unwrap();
        assert_eq!(map.len(), 1);
        let p = map.get("h1").unwrap();
        assert!(!p.left_visible && p.right_visible);
        assert_eq!(p.left_width, 320.0);
        assert_eq!(p.right_width, 250.0);
    }
}
