//! M1-05A 数据保护基础：已关闭 SQLite 文件的校验备份、受保护恢复与迁移前置。
//!
//! 本模块不扫描或读取真实用户数据；所有操作只针对调用方给出的路径。它不依赖
//! `store::Store` 的内部状态，可以在迁移前后独立使用：
//!
//! 1. [`inspect_database`] / [`check_schema_support`]：确认 SQLite 完整性与
//!    schema 版本（当前支持 v1、v2、v3、v4、v5）。
//! 2. [`backup_sqlite_file`]：在数据库文件已关闭的前提下做逐字节副本，同时写
//!    入包含源文件名、SHA-256、大小和 schema 版本的可复核收据。
//! 3. [`verify_backup`] / [`restore_backup`]：恢复前同时校验收据哈希与 SQLite
//!    完整性；有效原库默认受保护，只有显式传入
//!    [`OverwritePermission::ExplicitlyAllowed`] 才能覆盖；高于支持版本的
//!    schema 永远拒绝覆盖。
//! 4. [`prepare_migration_backup`] / [`verify_migration_precondition`]：为
//!    v1/v2/v3/v4→v5 迁移建立“先备份、再迁移”的前置，并绑定到备份时的确切字节。
//!
//! 典型迁移流程：
//!
//! ```text
//! prepare_migration_backup(db, backup_dir) → BackupCreated { receipt, .. }
//! verify_migration_precondition(backup_dir, &receipt, db)?   // 迁移前
//! ...现有 Store 执行迁移（本模块不修改 store.rs）...
//! // 失败或需要回滚时：
//! restore_backup(backup_dir, &receipt, db, OverwritePermission::ExplicitlyAllowed)?
//! ```
//!
//! 关闭约定：调用方必须先关闭所有 SQLite 连接（例如 drop `Store`）。本模块
//! 会拒绝存在非空 `-wal`/`-journal`/`-shm` 旁车文件的源库，并在恢复前拒绝
//! 任何残留旁车文件；这是文件级的关闭提示，无法从进程内绝对证明“没有其他
//! 进程打开”，也不是锁管理。复制前后会重新计算源文件、副本的 SHA-256，发现
//! 变化即放弃该次备份。恢复目标旁已有 `-wal`/`-journal`/`-shm` 时一律拒绝，
//! 避免旧日志在替换主文件后被 SQLite 重放。

use rusqlite::{Connection, ErrorCode, OpenFlags};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// 本模块接受的最低 schema 版本（`PRAGMA user_version`）。
pub const MIN_SUPPORTED_SCHEMA_VERSION: i64 = 1;
/// 本模块接受的最高 schema 版本，当前与 `store::SCHEMA_VERSION`（5）一致。
pub const MAX_SUPPORTED_SCHEMA_VERSION: i64 = 5;
/// 当前写出的备份收据格式版本。
pub const BACKUP_RECEIPT_VERSION: u32 = 1;
/// 备份收据旁车文件后缀；完整文件名为 `<backup_file_name>.receipt.json`。
pub const BACKUP_RECEIPT_SUFFIX: &str = ".receipt.json";
/// SQLite 3 数据库文件头（100 字节头的前 16 字节）。
pub const SQLITE_HEADER: &[u8; 16] = b"SQLite format 3\0";

const COPY_BUFFER_BYTES: usize = 64 * 1024;
const UNIQUE_NAME_ATTEMPTS: u32 = 1_000;

/// 当前支持的 TermPier SQLite schema 版本。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(i64)]
pub enum SchemaVersion {
    V1 = 1,
    V2 = 2,
    V3 = 3,
    V4 = 4,
    V5 = 5,
}

impl SchemaVersion {
    /// 当前程序支持的最新 schema 版本。
    pub const CURRENT: Self = Self::V5;
    /// 从旧到新的全部受支持版本。
    pub const ALL: [Self; 5] = [Self::V1, Self::V2, Self::V3, Self::V4, Self::V5];

    /// 对应 `PRAGMA user_version` 的整数值。
    pub const fn number(self) -> i64 {
        self as i64
    }

    /// 仅把 1、2、3、4、5 映射为受支持版本，其余返回 `None`。
    pub const fn from_number(version: i64) -> Option<Self> {
        match version {
            1 => Some(Self::V1),
            2 => Some(Self::V2),
            3 => Some(Self::V3),
            4 => Some(Self::V4),
            5 => Some(Self::V5),
            _ => None,
        }
    }
}

/// 对一个 schema 版本号的分类结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemaSupport {
    /// v1～v5：可由当前程序处理。
    Supported(SchemaVersion),
    /// 高于当前程序支持的最高版本：必须拒绝打开、备份或覆盖。
    TooNew { found: i64, max_supported: i64 },
    /// 低于 v1（例如没有版本号的全新/未知数据库）：不支持。
    UnsupportedOld { found: i64, min_supported: i64 },
}

impl SchemaSupport {
    /// 是否为受支持版本。
    pub fn is_supported(self) -> bool {
        matches!(self, Self::Supported(_))
    }

    /// 受支持时返回强类型版本号。
    pub fn supported(self) -> Option<SchemaVersion> {
        match self {
            Self::Supported(version) => Some(version),
            _ => None,
        }
    }
}

/// 纯函数：把 `PRAGMA user_version` 的值分类为 v1～v5、过新或过旧。
pub fn schema_support(version: i64) -> SchemaSupport {
    if version < MIN_SUPPORTED_SCHEMA_VERSION {
        SchemaSupport::UnsupportedOld {
            found: version,
            min_supported: MIN_SUPPORTED_SCHEMA_VERSION,
        }
    } else if version > MAX_SUPPORTED_SCHEMA_VERSION {
        SchemaSupport::TooNew {
            found: version,
            max_supported: MAX_SUPPORTED_SCHEMA_VERSION,
        }
    } else {
        match SchemaVersion::from_number(version) {
            Some(version) => SchemaSupport::Supported(version),
            None => SchemaSupport::UnsupportedOld {
                found: version,
                min_supported: MIN_SUPPORTED_SCHEMA_VERSION,
            },
        }
    }
}

/// 对真实 SQLite 文件的只读检查结果（完整性检查通过时才会返回）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DatabaseInspection {
    /// `PRAGMA user_version` 的原始值。
    pub schema_version: i64,
    /// 按本模块支持的 v1～v5 范围分类。
    pub support: SchemaSupport,
}

impl DatabaseInspection {
    /// 受支持时返回强类型版本号。
    pub fn supported_version(&self) -> Option<SchemaVersion> {
        self.support.supported()
    }
}

/// 一份已写出备份的校验收据。
///
/// 收据只包含文件名（不包含目录，避免把用户路径带入导出或日志）以及足以
/// 复核副本完整性的 SHA-256 和字节数。收据本身随备份以 JSON 旁车文件保存。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupReceipt {
    /// 收据格式版本，当前为 [`BACKUP_RECEIPT_VERSION`]。
    pub receipt_version: u32,
    /// 备份时源数据库的文件名（仅文件名，不含目录）。
    pub source_file_name: String,
    /// 备份副本在备份目录中的文件名（仅文件名，不含目录）。
    pub backup_file_name: String,
    /// 备份时源文件的 SHA-256（64 位小写十六进制）。
    pub source_sha256: String,
    /// 备份副本的 SHA-256；与源哈希相同，因为副本是逐字节复制。
    pub backup_sha256: String,
    /// 备份副本的字节数。
    pub byte_len: u64,
    /// 备份时源数据库的 `PRAGMA user_version`（1、2、3、4 或 5）。
    pub schema_version: i64,
    /// 备份创建时间（Unix 毫秒，仅用于展示/审计，不参与校验）。
    pub created_at_unix_ms: u64,
}

impl BackupReceipt {
    /// 校验收据结构、文件名安全性、SHA-256 形状与受支持的 schema 版本。
    /// 返回收据声明的强类型 schema 版本。
    pub fn validate(&self) -> Result<SchemaVersion, DataProtectionError> {
        if self.receipt_version != BACKUP_RECEIPT_VERSION {
            return Err(DataProtectionError::InvalidReceipt {
                detail: format!(
                    "不支持的备份收据版本 {}（当前为 {BACKUP_RECEIPT_VERSION}）",
                    self.receipt_version
                ),
            });
        }
        validate_leaf_file_name("source_file_name", &self.source_file_name)?;
        validate_leaf_file_name("backup_file_name", &self.backup_file_name)?;
        validate_sha256_field("source_sha256", &self.source_sha256)?;
        validate_sha256_field("backup_sha256", &self.backup_sha256)?;
        if !self.source_sha256.eq_ignore_ascii_case(&self.backup_sha256) {
            return Err(DataProtectionError::InvalidReceipt {
                detail: "source_sha256 与 backup_sha256 不一致；本格式的备份必须是逐字节副本"
                    .to_string(),
            });
        }
        if self.byte_len == 0 {
            return Err(DataProtectionError::InvalidReceipt {
                detail: "byte_len 不能为 0".to_string(),
            });
        }
        SchemaVersion::from_number(self.schema_version).ok_or_else(|| {
            DataProtectionError::InvalidReceipt {
                detail: format!(
                    "备份收据的 schema 版本 {} 不受支持（仅支持 v1～v5）",
                    self.schema_version
                ),
            }
        })
    }

    /// 备份副本的路径：`<backup_dir>/<backup_file_name>`，并拒绝任何路径分隔。
    pub fn backup_path(&self, backup_dir: &Path) -> Result<PathBuf, DataProtectionError> {
        validate_leaf_file_name("backup_file_name", &self.backup_file_name)?;
        Ok(backup_dir.join(&self.backup_file_name))
    }

    /// 收据旁车文件的路径：`<backup_dir>/<backup_file_name>.receipt.json`。
    pub fn receipt_path(&self, backup_dir: &Path) -> Result<PathBuf, DataProtectionError> {
        validate_leaf_file_name("backup_file_name", &self.backup_file_name)?;
        Ok(backup_dir.join(format!(
            "{}{}",
            self.backup_file_name, BACKUP_RECEIPT_SUFFIX
        )))
    }
}

/// 已通过哈希与 SQLite 校验的备份副本。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedBackup {
    /// 实际复核过的备份副本路径。
    pub backup_path: PathBuf,
    /// 实际计算出的 SHA-256（等于收据中的哈希）。
    pub sha256: String,
    /// 实际读到的字节数（等于收据中的大小）。
    pub byte_len: u64,
    /// 实际 SQLite `user_version` 对应的受支持版本。
    pub schema_version: SchemaVersion,
}

/// 是否允许恢复覆盖一个仍然有效的现有 SQLite 数据库。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverwritePermission {
    /// 默认且安全的选择：有效原库受保护，缺失或损坏的目标才可写入。
    Protected,
    /// 仅当调用方已获得用户对覆盖有效原库的明确许可后传入；高版本 schema
    /// 即使传入该项也仍然拒绝覆盖。
    ExplicitlyAllowed,
}

/// 一次成功恢复的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreReport {
    /// 恢复目标路径。
    pub target: PathBuf,
    /// 写入目标的 SHA-256（应等于备份收据中的哈希）。
    pub sha256: String,
    /// 写入目标的字节数。
    pub byte_len: u64,
    /// 写入目标的 schema 版本。
    pub schema_version: SchemaVersion,
    /// 恢复前目标是否为有效 SQLite 数据库（因此需要显式许可）。
    pub replaced_valid_database: bool,
}

/// [`prepare_migration_backup`] 的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MigrationPreparation {
    /// 数据库已是当前 v5，没有待执行的版本迁移。
    AlreadyCurrent { schema_version: SchemaVersion },
    /// 已为待执行的 v1/v2/v3/v4→v5 迁移建立校验备份；调用方可继续迁移。
    BackupCreated {
        from: SchemaVersion,
        to: SchemaVersion,
        receipt: BackupReceipt,
    },
}

/// [`verify_migration_precondition`] 成功后的证明：备份与当前数据库逐字节绑定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationPrecondition {
    /// 当前数据库（也即备份时）的 schema 版本。
    pub schema_version: SchemaVersion,
    /// 是否存在待执行的升级到 v5 的迁移（v1/v2/v3/v4 为 true，v5 为 false）。
    pub migration_pending: bool,
    /// 已复核的备份副本。
    pub backup: VerifiedBackup,
}

/// 数据保护 API 的错误。错误中只包含路径与结构性说明，不包含数据库内容。
#[derive(Debug)]
pub enum DataProtectionError {
    /// 文件系统操作失败。
    Io {
        action: &'static str,
        path: PathBuf,
        source: io::Error,
    },
    /// 文件不是 SQLite 数据库（文件头不符或 SQLite 报 NOTADB）。
    NotSqlite { path: PathBuf, detail: String },
    /// SQLite `PRAGMA integrity_check` 未返回 `ok`。
    IntegrityCheckFailed { path: PathBuf, detail: String },
    /// 其他 SQLite 错误（如连接被占用），不会被视为“可覆盖的损坏库”。
    Sqlite {
        path: PathBuf,
        source: rusqlite::Error,
    },
    /// schema 高于当前支持的最高版本（5）。
    SchemaTooNew { path: PathBuf, found: i64 },
    /// schema 低于最低支持版本（1），例如没有版本号的未知数据库。
    SchemaUnsupported { path: PathBuf, found: i64 },
    /// 备份源数据库旁存在非空的 SQLite 日志旁车文件，未满足关闭约定。
    DatabaseInUse { path: PathBuf, sidecar: PathBuf },
    /// 备份收据结构或文件名不安全/不可解析。
    InvalidReceipt { detail: String },
    /// 备份副本本身无效（如不是普通文件、旁有日志文件）。
    InvalidBackup { path: PathBuf, detail: String },
    /// 备份副本大小与收据不一致。
    BackupSizeMismatch {
        path: PathBuf,
        expected: u64,
        actual: u64,
    },
    /// 备份副本 SHA-256 与收据不一致（篡改或被替换）。
    BackupHashMismatch {
        path: PathBuf,
        expected: String,
        actual: String,
    },
    /// 备份副本通过哈希后，其 SQLite schema 版本仍与收据不符。
    BackupSchemaMismatch {
        path: PathBuf,
        expected: i64,
        actual: i64,
    },
    /// 备份期间源数据库发生变化，本次备份已放弃。
    SourceChanged { path: PathBuf },
    /// 无法为备份/临时文件找到未占用的文件名。
    UniqueNameExhausted { directory: PathBuf, prefix: String },
    /// 恢复目标存在但不是普通文件。
    TargetIsNotFile { path: PathBuf },
    /// 恢复目标仍是有效 SQLite 数据库，且调用方未提供显式覆盖许可。
    TargetIsValidDatabase { path: PathBuf, schema_version: i64 },
    /// 恢复目标的 schema 版本高于当前支持的最高版本：永不覆盖。
    TargetSchemaTooNew { path: PathBuf, found: i64 },
    /// 恢复目标旁存在 SQLite 日志旁车文件，拒绝覆盖以免旧日志重放。
    TargetInUse { path: PathBuf, sidecar: PathBuf },
    /// 恢复目标在检查之后、替换之前被改动；此次恢复已中止。
    TargetChangedDuringRestore { path: PathBuf },
    /// 恢复目标与备份副本或收据是同一文件。
    BackupOverlapsTarget { path: PathBuf },
    /// 替换后的目标未通过哈希或 SQLite 再校验。
    PostRestoreCheckFailed { path: PathBuf, detail: String },
    /// 迁移前备份前置条件不成立（备份与当前库内容或版本不匹配）。
    MigrationPreconditionFailed { detail: String },
}

impl fmt::Display for DataProtectionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io {
                action,
                path,
                source,
            } => write!(f, "无法{action}（{}）：{source}", path.display()),
            Self::NotSqlite { path, detail } => {
                write!(f, "不是有效的 SQLite 数据库（{}）：{detail}", path.display())
            }
            Self::IntegrityCheckFailed { path, detail } => {
                write!(f, "SQLite 完整性检查未通过（{}）：{detail}", path.display())
            }
            Self::Sqlite { path, source } => {
                write!(f, "SQLite 操作失败（{}）：{source}", path.display())
            }
            Self::SchemaTooNew { path, found } => write!(
                f,
                "SQLite schema 版本 {found} 高于当前支持的最高版本 {MAX_SUPPORTED_SCHEMA_VERSION}；已拒绝处理，未改动文件（{}）",
                path.display()
            ),
            Self::SchemaUnsupported { path, found } => write!(
                f,
                "不支持的 SQLite schema 版本 {found}（仅支持 v{MIN_SUPPORTED_SCHEMA_VERSION}～v{MAX_SUPPORTED_SCHEMA_VERSION}）（{}）",
                path.display()
            ),
            Self::DatabaseInUse { path, sidecar } => write!(
                f,
                "数据库未处于已关闭状态：{} 旁存在非空 SQLite 日志文件 {}；请先关闭连接并完成检查点",
                path.display(),
                sidecar.display()
            ),
            Self::InvalidReceipt { detail } => write!(f, "备份收据无效：{detail}"),
            Self::InvalidBackup { path, detail } => {
                write!(f, "备份副本无效（{}）：{detail}", path.display())
            }
            Self::BackupSizeMismatch {
                path,
                expected,
                actual,
            } => write!(
                f,
                "备份副本大小不符（{}）：收据为 {expected} 字节，实际为 {actual} 字节；拒绝恢复",
                path.display()
            ),
            Self::BackupHashMismatch {
                path,
                expected,
                actual,
            } => write!(
                f,
                "备份副本 SHA-256 不符（{}）：收据为 {expected}，实际为 {actual}；拒绝恢复",
                path.display()
            ),
            Self::BackupSchemaMismatch {
                path,
                expected,
                actual,
            } => write!(
                f,
                "备份副本 schema 版本与收据不符（{}）：收据为 v{expected}，实际为 v{actual}",
                path.display()
            ),
            Self::SourceChanged { path } => write!(
                f,
                "备份期间源数据库发生变化（{}）；本次备份已放弃",
                path.display()
            ),
            Self::UniqueNameExhausted { directory, prefix } => write!(
                f,
                "无法在 {} 为前缀 {prefix} 创建唯一文件（尝试次数已用尽）",
                directory.display()
            ),
            Self::TargetIsNotFile { path } => {
                write!(f, "恢复目标不是普通文件（{}）", path.display())
            }
            Self::TargetIsValidDatabase {
                path,
                schema_version,
            } => write!(
                f,
                "恢复目标仍是有效的 SQLite 数据库（schema v{schema_version}）；未提供显式覆盖许可，拒绝覆盖（{}）",
                path.display()
            ),
            Self::TargetSchemaTooNew { path, found } => write!(
                f,
                "恢复目标的 schema 版本 {found} 高于当前支持的最高版本 {MAX_SUPPORTED_SCHEMA_VERSION}；即使显式许可也拒绝覆盖（{}）",
                path.display()
            ),
            Self::TargetInUse { path, sidecar } => write!(
                f,
                "恢复目标旁存在 SQLite 日志文件 {}；请先关闭连接，拒绝覆盖（{}）",
                sidecar.display(),
                path.display()
            ),
            Self::TargetChangedDuringRestore { path } => write!(
                f,
                "恢复目标在检查后被改动（{}）；拒绝覆盖",
                path.display()
            ),
            Self::BackupOverlapsTarget { path } => write!(
                f,
                "恢复目标与备份副本或收据是同一文件（{}）；拒绝恢复",
                path.display()
            ),
            Self::PostRestoreCheckFailed { path, detail } => {
                write!(f, "恢复后校验失败（{}）：{detail}", path.display())
            }
            Self::MigrationPreconditionFailed { detail } => {
                write!(f, "迁移前备份前置校验失败：{detail}")
            }
        }
    }
}

impl std::error::Error for DataProtectionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Sqlite { source, .. } => Some(source),
            _ => None,
        }
    }
}

fn io_error(action: &'static str, path: &Path, source: io::Error) -> DataProtectionError {
    DataProtectionError::Io {
        action,
        path: path.to_path_buf(),
        source,
    }
}

fn unix_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

fn sidecar_path(database: &Path, suffix: &str) -> PathBuf {
    let mut raw = database.as_os_str().to_os_string();
    raw.push(suffix);
    PathBuf::from(raw)
}

fn nonempty_sidecar(database: &Path) -> Result<Option<PathBuf>, DataProtectionError> {
    for suffix in ["-wal", "-journal", "-shm"] {
        let sidecar = sidecar_path(database, suffix);
        match fs::metadata(&sidecar) {
            Ok(metadata) if metadata.len() > 0 => return Ok(Some(sidecar)),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(io_error("检查 SQLite 日志旁车文件", &sidecar, error));
            }
        }
    }
    Ok(None)
}

fn any_sidecar(database: &Path) -> Result<Option<PathBuf>, DataProtectionError> {
    for suffix in ["-wal", "-journal", "-shm"] {
        let sidecar = sidecar_path(database, suffix);
        match fs::metadata(&sidecar) {
            Ok(_) => return Ok(Some(sidecar)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(io_error(
                    "检查恢复目标的 SQLite 日志旁车文件",
                    &sidecar,
                    error,
                ));
            }
        }
    }
    Ok(None)
}

fn hex_encode(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(DIGITS[(byte >> 4) as usize] as char);
        output.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    output
}

fn digest_file(path: &Path, action: &'static str) -> Result<(String, u64), DataProtectionError> {
    let mut reader =
        BufReader::new(File::open(path).map_err(|error| io_error(action, path, error))?);
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; COPY_BUFFER_BYTES];
    let mut total = 0_u64;
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                hasher.update(&buffer[..read]);
                total += read as u64;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(io_error(action, path, error)),
        }
    }
    Ok((hex_encode(&hasher.finalize()), total))
}

fn copy_and_hash_into(
    source: &Path,
    destination_path: &Path,
    mut destination: File,
    read_action: &'static str,
    write_action: &'static str,
) -> Result<(String, u64), DataProtectionError> {
    let mut reader =
        BufReader::new(File::open(source).map_err(|error| io_error(read_action, source, error))?);
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; COPY_BUFFER_BYTES];
    let mut total = 0_u64;
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                hasher.update(&buffer[..read]);
                destination
                    .write_all(&buffer[..read])
                    .map_err(|error| io_error(write_action, destination_path, error))?;
                total += read as u64;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(io_error(read_action, source, error)),
        }
    }
    destination
        .flush()
        .map_err(|error| io_error(write_action, destination_path, error))?;
    destination
        .sync_all()
        .map_err(|error| io_error(write_action, destination_path, error))?;
    Ok((hex_encode(&hasher.finalize()), total))
}

fn create_unique_file(
    directory: &Path,
    prefix: &str,
    suffix: &str,
) -> Result<(PathBuf, File), DataProtectionError> {
    for attempt in 0..UNIQUE_NAME_ATTEMPTS {
        let name = if attempt == 0 {
            format!("{prefix}{suffix}")
        } else {
            format!("{prefix}-{attempt}{suffix}")
        };
        let candidate = directory.join(&name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(io_error("创建唯一备份/临时文件", &candidate, error));
            }
        }
    }
    Err(DataProtectionError::UniqueNameExhausted {
        directory: directory.to_path_buf(),
        prefix: prefix.to_string(),
    })
}

fn safe_backup_prefix(source_file_name: &str) -> String {
    let mut cleaned = String::with_capacity(source_file_name.len());
    for ch in source_file_name.chars() {
        if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
            cleaned.push('_');
        } else {
            cleaned.push(ch);
        }
    }
    let trimmed = cleaned.trim_end_matches(|ch: char| ch == ' ' || ch == '.' || ch == '_');
    if trimmed.is_empty() {
        "termpier".to_string()
    } else {
        trimmed.to_string()
    }
}

fn validate_sha256_field(field: &str, value: &str) -> Result<(), DataProtectionError> {
    if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(DataProtectionError::InvalidReceipt {
            detail: format!("{field} 不是 64 位十六进制 SHA-256"),
        });
    }
    Ok(())
}

fn validate_leaf_file_name(field: &str, name: &str) -> Result<(), DataProtectionError> {
    let rejected = name.is_empty()
        || name == "."
        || name == ".."
        || name.chars().any(|ch| matches!(ch, '/' | '\\' | '\0'));
    if rejected {
        return Err(DataProtectionError::InvalidReceipt {
            detail: format!("{field} 不是单纯的备份文件名：{name:?}"),
        });
    }
    let mut components = Path::new(name).components();
    let single_normal =
        matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none();
    if !single_normal {
        return Err(DataProtectionError::InvalidReceipt {
            detail: format!("{field} 必须是单个普通文件名：{name:?}"),
        });
    }
    Ok(())
}

fn paths_are_same_file(left: &Path, right: &Path) -> bool {
    match (fs::canonicalize(left), fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => left == right,
    }
}

enum SqliteProbe {
    Valid { schema_version: i64 },
    NotDatabase(String),
    IntegrityFailed(String),
}

fn read_sqlite_header(path: &Path) -> Result<[u8; 16], DataProtectionError> {
    let mut file = File::open(path).map_err(|error| io_error("打开 SQLite 文件头", path, error))?;
    let mut header = [0_u8; 16];
    let mut filled = 0;
    while filled < header.len() {
        match file.read(&mut header[filled..]) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(io_error("读取 SQLite 文件头", path, error)),
        }
    }
    Ok(header)
}

fn classify_probe_error(
    path: &Path,
    error: rusqlite::Error,
) -> Result<SqliteProbe, DataProtectionError> {
    match error.sqlite_error_code() {
        Some(ErrorCode::NotADatabase) => Ok(SqliteProbe::NotDatabase(error.to_string())),
        Some(ErrorCode::DatabaseCorrupt) => Ok(SqliteProbe::IntegrityFailed(error.to_string())),
        _ => Err(DataProtectionError::Sqlite {
            path: path.to_path_buf(),
            source: error,
        }),
    }
}

fn probe_sqlite(path: &Path) -> Result<SqliteProbe, DataProtectionError> {
    let header = read_sqlite_header(path)?;
    if &header != SQLITE_HEADER {
        return Ok(SqliteProbe::NotDatabase(
            "文件头不是 SQLite format 3".to_string(),
        ));
    }
    let connection = match Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) {
        Ok(connection) => connection,
        Err(error) => return classify_probe_error(path, error),
    };
    match connection.query_row("PRAGMA integrity_check", [], |row| row.get::<_, String>(0)) {
        Ok(result) if result == "ok" => {}
        Ok(result) => {
            return Ok(SqliteProbe::IntegrityFailed(format!(
                "PRAGMA integrity_check 返回 {result:?}"
            )));
        }
        Err(error) => return classify_probe_error(path, error),
    }
    match connection.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0)) {
        Ok(schema_version) => Ok(SqliteProbe::Valid { schema_version }),
        Err(error) => classify_probe_error(path, error),
    }
}

/// 只读检查一个 SQLite 文件的完整性与 schema 版本（不修改文件，不创建缺失文件）。
///
/// 完整性检查失败或不是 SQLite 文件时返回错误；对于有效的 SQLite 文件，
/// 即使 `user_version` 高于支持范围也返回 [`SchemaSupport::TooNew`]，便于调用方
/// 明确显示“版本过新”而不把它当成损坏库。
pub fn inspect_database(path: &Path) -> Result<DatabaseInspection, DataProtectionError> {
    let metadata = fs::metadata(path).map_err(|error| io_error("读取数据库元数据", path, error))?;
    if !metadata.is_file() {
        return Err(DataProtectionError::NotSqlite {
            path: path.to_path_buf(),
            detail: "路径不是普通文件".to_string(),
        });
    }
    match probe_sqlite(path)? {
        SqliteProbe::Valid { schema_version } => Ok(DatabaseInspection {
            schema_version,
            support: schema_support(schema_version),
        }),
        SqliteProbe::NotDatabase(detail) => Err(DataProtectionError::NotSqlite {
            path: path.to_path_buf(),
            detail,
        }),
        SqliteProbe::IntegrityFailed(detail) => Err(DataProtectionError::IntegrityCheckFailed {
            path: path.to_path_buf(),
            detail,
        }),
    }
}

/// 检查数据库是否为本模块支持的 v1～v5；过新或过旧返回明确错误。
pub fn check_schema_support(path: &Path) -> Result<SchemaVersion, DataProtectionError> {
    let inspection = inspect_database(path)?;
    match inspection.support {
        SchemaSupport::Supported(version) => Ok(version),
        SchemaSupport::TooNew { found, .. } => Err(DataProtectionError::SchemaTooNew {
            path: path.to_path_buf(),
            found,
        }),
        SchemaSupport::UnsupportedOld { found, .. } => {
            Err(DataProtectionError::SchemaUnsupported {
                path: path.to_path_buf(),
                found,
            })
        }
    }
}

/// 从收据旁车 JSON 文件读取并校验结构；不访问备份副本（副本由 [`verify_backup`] 复核）。
pub fn load_receipt(path: &Path) -> Result<BackupReceipt, DataProtectionError> {
    let text = fs::read_to_string(path).map_err(|error| io_error("读取备份收据", path, error))?;
    let receipt: BackupReceipt =
        serde_json::from_str(&text).map_err(|error| DataProtectionError::InvalidReceipt {
            detail: format!("无法解析备份收据 JSON：{error}"),
        })?;
    receipt.validate()?;
    Ok(receipt)
}

fn write_receipt_file(path: &Path, receipt: &BackupReceipt) -> Result<(), DataProtectionError> {
    let mut text = serde_json::to_string_pretty(receipt).map_err(|error| {
        DataProtectionError::InvalidReceipt {
            detail: format!("无法序列化备份收据：{error}"),
        }
    })?;
    text.push('\n');
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| io_error("写入备份收据", path, error))?;
    file.write_all(text.as_bytes())
        .map_err(|error| io_error("写入备份收据", path, error))?;
    file.flush()
        .map_err(|error| io_error("写入备份收据", path, error))?;
    file.sync_all()
        .map_err(|error| io_error("写入备份收据", path, error))?;
    Ok(())
}

/// 在数据库已关闭的前提下，把 SQLite 文件复制到 `backup_dir` 并写入校验收据。
///
/// - 只接受完整、受支持的 v1～v5 SQLite 文件；过新/过旧 schema 拒绝。
/// - 源旁存在非空 `-wal`/`-journal`/`-shm` 时拒绝（数据库可能未关闭或未完成
///   检查点，单独复制主文件可能丢数据）。
/// - 备份副本是源文件的逐字节副本；写入后复核副本哈希与 SQLite 完整性，并在
///   写入前后复核源哈希，源在备份期间变化则放弃本次备份并清理产物。
/// - 返回的收据同时保存为 `<backup_file_name>.receipt.json`；收据只含文件名，
///   不含目录。
pub fn backup_sqlite_file(
    source: &Path,
    backup_dir: &Path,
) -> Result<BackupReceipt, DataProtectionError> {
    let metadata =
        fs::metadata(source).map_err(|error| io_error("读取源数据库元数据", source, error))?;
    if !metadata.is_file() {
        return Err(DataProtectionError::NotSqlite {
            path: source.to_path_buf(),
            detail: "源路径不是普通文件".to_string(),
        });
    }
    let source_file_name = source
        .file_name()
        .ok_or_else(|| DataProtectionError::NotSqlite {
            path: source.to_path_buf(),
            detail: "源路径没有文件名".to_string(),
        })?
        .to_string_lossy()
        .into_owned();
    if let Some(sidecar) = nonempty_sidecar(source)? {
        return Err(DataProtectionError::DatabaseInUse {
            path: source.to_path_buf(),
            sidecar,
        });
    }
    let version = check_schema_support(source)?;
    let (source_hash_before, source_len_before) =
        digest_file(source, "读取源数据库以计算 SHA-256")?;
    fs::create_dir_all(backup_dir).map_err(|error| io_error("创建备份目录", backup_dir, error))?;
    let created_at_unix_ms = unix_millis();
    let prefix = format!(
        "{}.backup-{created_at_unix_ms}",
        safe_backup_prefix(&source_file_name)
    );
    let (backup_path, backup_file) = create_unique_file(backup_dir, &prefix, ".bak")?;
    let backup_file_name = backup_path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let receipt_sidecar = backup_dir.join(format!("{}{}", backup_file_name, BACKUP_RECEIPT_SUFFIX));

    let outcome = (|| -> Result<BackupReceipt, DataProtectionError> {
        let (copied_hash, copied_len) = copy_and_hash_into(
            source,
            &backup_path,
            backup_file,
            "读取源数据库以复制备份",
            "写入备份副本",
        )?;
        let (source_hash_after, source_len_after) = digest_file(source, "复核源数据库 SHA-256")?;
        let (backup_hash, backup_len) = digest_file(&backup_path, "复核备份副本 SHA-256")?;
        if source_hash_before != source_hash_after
            || source_len_before != source_len_after
            || source_hash_before != copied_hash
            || source_len_before != copied_len
            || copied_hash != backup_hash
            || copied_len != backup_len
        {
            return Err(DataProtectionError::SourceChanged {
                path: source.to_path_buf(),
            });
        }
        match probe_sqlite(&backup_path)? {
            SqliteProbe::Valid { schema_version } if schema_version == version.number() => {}
            SqliteProbe::Valid { schema_version } => {
                return Err(DataProtectionError::InvalidBackup {
                    path: backup_path.clone(),
                    detail: format!(
                        "备份的 schema 版本 {schema_version} 与源版本 {} 不一致",
                        version.number()
                    ),
                });
            }
            SqliteProbe::NotDatabase(detail) => {
                return Err(DataProtectionError::NotSqlite {
                    path: backup_path.clone(),
                    detail,
                });
            }
            SqliteProbe::IntegrityFailed(detail) => {
                return Err(DataProtectionError::IntegrityCheckFailed {
                    path: backup_path.clone(),
                    detail,
                });
            }
        }
        let receipt = BackupReceipt {
            receipt_version: BACKUP_RECEIPT_VERSION,
            source_file_name: source_file_name.clone(),
            backup_file_name: backup_file_name.clone(),
            source_sha256: source_hash_before.clone(),
            backup_sha256: backup_hash,
            byte_len: backup_len,
            schema_version: version.number(),
            created_at_unix_ms,
        };
        receipt.validate()?;
        write_receipt_file(&receipt_sidecar, &receipt)?;
        Ok(receipt)
    })();

    if outcome.is_err() {
        let _ = fs::remove_file(&backup_path);
        let _ = fs::remove_file(&receipt_sidecar);
    }
    outcome
}

/// 复核备份副本：收据结构 → 文件类型/无旁车日志 → 大小 → SHA-256 → SQLite
/// 完整性 → schema 与收据一致。任何一项不通过都拒绝返回可用备份。
pub fn verify_backup(
    backup_dir: &Path,
    receipt: &BackupReceipt,
) -> Result<VerifiedBackup, DataProtectionError> {
    let expected_schema = receipt.validate()?;
    let backup_path = receipt.backup_path(backup_dir)?;
    let metadata = fs::metadata(&backup_path)
        .map_err(|error| io_error("读取备份副本元数据", &backup_path, error))?;
    if !metadata.is_file() {
        return Err(DataProtectionError::InvalidBackup {
            path: backup_path,
            detail: "备份副本不是普通文件".to_string(),
        });
    }
    if let Some(sidecar) = nonempty_sidecar(&backup_path)? {
        return Err(DataProtectionError::InvalidBackup {
            path: backup_path,
            detail: format!("备份副本旁存在非空 SQLite 日志文件 {}", sidecar.display()),
        });
    }
    if metadata.len() != receipt.byte_len {
        return Err(DataProtectionError::BackupSizeMismatch {
            path: backup_path,
            expected: receipt.byte_len,
            actual: metadata.len(),
        });
    }
    let (actual_hash, actual_len) = digest_file(&backup_path, "读取备份副本以校验 SHA-256")?;
    if actual_len != receipt.byte_len {
        return Err(DataProtectionError::BackupSizeMismatch {
            path: backup_path,
            expected: receipt.byte_len,
            actual: actual_len,
        });
    }
    if !actual_hash.eq_ignore_ascii_case(&receipt.backup_sha256) {
        return Err(DataProtectionError::BackupHashMismatch {
            path: backup_path,
            expected: receipt.backup_sha256.clone(),
            actual: actual_hash,
        });
    }
    match probe_sqlite(&backup_path)? {
        SqliteProbe::NotDatabase(detail) => Err(DataProtectionError::NotSqlite {
            path: backup_path,
            detail,
        }),
        SqliteProbe::IntegrityFailed(detail) => Err(DataProtectionError::IntegrityCheckFailed {
            path: backup_path,
            detail,
        }),
        SqliteProbe::Valid { schema_version } => {
            if schema_version != expected_schema.number() {
                return Err(DataProtectionError::BackupSchemaMismatch {
                    path: backup_path,
                    expected: expected_schema.number(),
                    actual: schema_version,
                });
            }
            Ok(VerifiedBackup {
                backup_path,
                sha256: actual_hash,
                byte_len: actual_len,
                schema_version: expected_schema,
            })
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TargetState {
    Missing,
    Invalid {
        sha256: String,
        byte_len: u64,
    },
    Valid {
        schema_version: i64,
        sha256: String,
        byte_len: u64,
    },
}

fn classify_target(target: &Path) -> Result<TargetState, DataProtectionError> {
    let metadata = match fs::metadata(target) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(TargetState::Missing),
        Err(error) => return Err(io_error("读取恢复目标元数据", target, error)),
    };
    if !metadata.is_file() {
        return Err(DataProtectionError::TargetIsNotFile {
            path: target.to_path_buf(),
        });
    }
    match probe_sqlite(target)? {
        SqliteProbe::NotDatabase(_) | SqliteProbe::IntegrityFailed(_) => {
            let (sha256, byte_len) = digest_file(target, "读取损坏的恢复目标以记录指纹")?;
            Ok(TargetState::Invalid { sha256, byte_len })
        }
        SqliteProbe::Valid { schema_version } => {
            if schema_version > MAX_SUPPORTED_SCHEMA_VERSION {
                return Err(DataProtectionError::TargetSchemaTooNew {
                    path: target.to_path_buf(),
                    found: schema_version,
                });
            }
            let (sha256, byte_len) = digest_file(target, "读取恢复目标以记录指纹")?;
            Ok(TargetState::Valid {
                schema_version,
                sha256,
                byte_len,
            })
        }
    }
}

/// 把已校验的备份恢复到一个目标路径。
///
/// 顺序：复核备份（哈希 + SQLite）→ 目标重叠检查 → 目标旁车日志检查 → 目标
/// 状态判断 → 在目标同目录写并校验临时副本 → 再次确认目标未变化 → 原子改名
/// → 恢复后再校验哈希与 SQLite。
///
/// - 目标缺失或不是有效 SQLite 数据库（损坏/非 SQLite 文件）时可直接恢复。
/// - 目标仍是有效 SQLite 数据库时，[`OverwritePermission::Protected`] 返回
///   [`DataProtectionError::TargetIsValidDatabase`] 且不触碰目标；只有
///   [`OverwritePermission::ExplicitlyAllowed`] 才替换。
/// - 目标 schema 高于支持的最高版本时，即使显式许可也返回
///   [`DataProtectionError::TargetSchemaTooNew`]，绝不降级覆盖。
/// - 备份副本不满足收据校验时不会创建或改动目标。
pub fn restore_backup(
    backup_dir: &Path,
    receipt: &BackupReceipt,
    target: &Path,
    permission: OverwritePermission,
) -> Result<RestoreReport, DataProtectionError> {
    let verified = verify_backup(backup_dir, receipt)?;
    let target_file_name = target
        .file_name()
        .ok_or_else(|| DataProtectionError::TargetIsNotFile {
            path: target.to_path_buf(),
        })?
        .to_string_lossy()
        .into_owned();
    let receipt_file = receipt.receipt_path(backup_dir)?;
    if paths_are_same_file(target, &verified.backup_path)
        || paths_are_same_file(target, &receipt_file)
    {
        return Err(DataProtectionError::BackupOverlapsTarget {
            path: target.to_path_buf(),
        });
    }
    if let Some(sidecar) = any_sidecar(target)? {
        return Err(DataProtectionError::TargetInUse {
            path: target.to_path_buf(),
            sidecar,
        });
    }
    let before = classify_target(target)?;
    let replaced_valid_database = match &before {
        TargetState::Missing | TargetState::Invalid { .. } => false,
        TargetState::Valid { schema_version, .. } => {
            if permission == OverwritePermission::Protected {
                return Err(DataProtectionError::TargetIsValidDatabase {
                    path: target.to_path_buf(),
                    schema_version: *schema_version,
                });
            }
            true
        }
    };

    let parent = target.parent().unwrap_or_else(|| Path::new(""));
    if !parent.as_os_str().is_empty() {
        fs::create_dir_all(parent).map_err(|error| io_error("创建恢复目标目录", parent, error))?;
    }
    let parent_dir = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    let temp_prefix = format!(
        ".{target_file_name}.restore-{}-{}",
        unix_millis(),
        std::process::id()
    );
    let (temp_path, temp_file) = create_unique_file(parent_dir, &temp_prefix, ".partial")?;

    let copy_result = (|| -> Result<(String, u64), DataProtectionError> {
        let (copied_hash, copied_len) = copy_and_hash_into(
            &verified.backup_path,
            &temp_path,
            temp_file,
            "读取备份副本以恢复",
            "写入恢复临时文件",
        )?;
        if copied_len != receipt.byte_len {
            return Err(DataProtectionError::BackupSizeMismatch {
                path: verified.backup_path.clone(),
                expected: receipt.byte_len,
                actual: copied_len,
            });
        }
        if !copied_hash.eq_ignore_ascii_case(&receipt.backup_sha256) {
            return Err(DataProtectionError::BackupHashMismatch {
                path: verified.backup_path.clone(),
                expected: receipt.backup_sha256.clone(),
                actual: copied_hash,
            });
        }
        match probe_sqlite(&temp_path)? {
            SqliteProbe::Valid { schema_version } if schema_version == receipt.schema_version => {}
            SqliteProbe::Valid { schema_version } => {
                return Err(DataProtectionError::BackupSchemaMismatch {
                    path: temp_path.clone(),
                    expected: receipt.schema_version,
                    actual: schema_version,
                });
            }
            SqliteProbe::NotDatabase(detail) => {
                return Err(DataProtectionError::NotSqlite {
                    path: temp_path.clone(),
                    detail,
                });
            }
            SqliteProbe::IntegrityFailed(detail) => {
                return Err(DataProtectionError::IntegrityCheckFailed {
                    path: temp_path.clone(),
                    detail,
                });
            }
        }
        Ok((copied_hash, copied_len))
    })();
    let (copied_hash, copied_len) = match copy_result {
        Ok(values) => values,
        Err(error) => {
            let _ = fs::remove_file(&temp_path);
            return Err(error);
        }
    };

    if let Some(sidecar) = any_sidecar(target)? {
        let _ = fs::remove_file(&temp_path);
        return Err(DataProtectionError::TargetInUse {
            path: target.to_path_buf(),
            sidecar,
        });
    }
    match classify_target(target) {
        Ok(after) if after == before => {}
        Ok(_) => {
            let _ = fs::remove_file(&temp_path);
            return Err(DataProtectionError::TargetChangedDuringRestore {
                path: target.to_path_buf(),
            });
        }
        Err(error) => {
            let _ = fs::remove_file(&temp_path);
            return Err(error);
        }
    }
    if let Err(error) = fs::rename(&temp_path, target) {
        let _ = fs::remove_file(&temp_path);
        return Err(io_error("替换恢复目标文件", target, error));
    }

    let post_check = (|| -> Result<(), DataProtectionError> {
        let (target_hash, target_len) =
            digest_file(target, "恢复后校验目标 SHA-256").map_err(|error| {
                DataProtectionError::PostRestoreCheckFailed {
                    path: target.to_path_buf(),
                    detail: error.to_string(),
                }
            })?;
        if target_len != receipt.byte_len {
            return Err(DataProtectionError::PostRestoreCheckFailed {
                path: target.to_path_buf(),
                detail: format!("目标大小 {target_len} 与收据 {} 不符", receipt.byte_len),
            });
        }
        if !target_hash.eq_ignore_ascii_case(&receipt.backup_sha256) {
            return Err(DataProtectionError::PostRestoreCheckFailed {
                path: target.to_path_buf(),
                detail: format!(
                    "目标 SHA-256 {target_hash} 与收据 {} 不符",
                    receipt.backup_sha256
                ),
            });
        }
        match probe_sqlite(target) {
            Ok(SqliteProbe::Valid { schema_version })
                if schema_version == receipt.schema_version =>
            {
                Ok(())
            }
            Ok(SqliteProbe::Valid { schema_version }) => {
                Err(DataProtectionError::PostRestoreCheckFailed {
                    path: target.to_path_buf(),
                    detail: format!(
                        "目标 schema 版本 {schema_version} 与收据 {} 不符",
                        receipt.schema_version
                    ),
                })
            }
            Ok(SqliteProbe::NotDatabase(detail)) => {
                Err(DataProtectionError::PostRestoreCheckFailed {
                    path: target.to_path_buf(),
                    detail,
                })
            }
            Ok(SqliteProbe::IntegrityFailed(detail)) => {
                Err(DataProtectionError::PostRestoreCheckFailed {
                    path: target.to_path_buf(),
                    detail,
                })
            }
            Err(error) => Err(DataProtectionError::PostRestoreCheckFailed {
                path: target.to_path_buf(),
                detail: error.to_string(),
            }),
        }
    })();
    post_check?;

    Ok(RestoreReport {
        target: target.to_path_buf(),
        sha256: copied_hash,
        byte_len: copied_len,
        schema_version: verified.schema_version,
        replaced_valid_database,
    })
}

/// 迁移前备份前置：检查 schema 并在 v1/v2/v3/v4 时创建可恢复备份。
///
/// - v1/v2/v3/v4：创建并复核逐字节备份，返回 [`MigrationPreparation::BackupCreated`]。
/// - v5：返回 [`MigrationPreparation::AlreadyCurrent`]，不创建新备份。
/// - 过新/过旧或损坏：返回错误，不创建备份目录或备份文件。
///
/// 本函数只建立备份前置，不执行迁移；迁移仍由现有 `store::Store` 在事务中
/// 进行。迁移前应再调用 [`verify_migration_precondition`] 确认数据库仍是备份
/// 时的确切字节。
pub fn prepare_migration_backup(
    database: &Path,
    backup_dir: &Path,
) -> Result<MigrationPreparation, DataProtectionError> {
    let inspection = inspect_database(database)?;
    match inspection.support {
        SchemaSupport::Supported(SchemaVersion::V5) => Ok(MigrationPreparation::AlreadyCurrent {
            schema_version: SchemaVersion::V5,
        }),
        SchemaSupport::Supported(from) => {
            let receipt = backup_sqlite_file(database, backup_dir)?;
            if receipt.schema_version != from.number() {
                return Err(DataProtectionError::InvalidBackup {
                    path: backup_dir.join(&receipt.backup_file_name),
                    detail: format!(
                        "备份 schema 版本 {} 与当前源版本 {} 不一致",
                        receipt.schema_version,
                        from.number()
                    ),
                });
            }
            Ok(MigrationPreparation::BackupCreated {
                from,
                to: SchemaVersion::CURRENT,
                receipt,
            })
        }
        SchemaSupport::TooNew { found, .. } => Err(DataProtectionError::SchemaTooNew {
            path: database.to_path_buf(),
            found,
        }),
        SchemaSupport::UnsupportedOld { found, .. } => {
            Err(DataProtectionError::SchemaUnsupported {
                path: database.to_path_buf(),
                found,
            })
        }
    }
}

/// 迁移前的备份前置校验：确认备份有效且其收据与当前数据库的确切字节、
/// schema 版本一致。迁移开始前必须成功返回；迁移一旦改动了数据库，本校验
/// 将失败（备份只对备份时的状态有效）。
pub fn verify_migration_precondition(
    backup_dir: &Path,
    receipt: &BackupReceipt,
    database: &Path,
) -> Result<MigrationPrecondition, DataProtectionError> {
    let backup = verify_backup(backup_dir, receipt)?;
    let inspection = inspect_database(database)?;
    let current = match inspection.support {
        SchemaSupport::Supported(version) => version,
        SchemaSupport::TooNew { found, .. } => {
            return Err(DataProtectionError::SchemaTooNew {
                path: database.to_path_buf(),
                found,
            });
        }
        SchemaSupport::UnsupportedOld { found, .. } => {
            return Err(DataProtectionError::SchemaUnsupported {
                path: database.to_path_buf(),
                found,
            });
        }
    };
    if current.number() != receipt.schema_version || current != backup.schema_version {
        return Err(DataProtectionError::MigrationPreconditionFailed {
            detail: format!(
                "当前数据库 schema v{} 与备份收据 v{} 不一致；该备份不属于当前迁移前状态",
                current.number(),
                receipt.schema_version
            ),
        });
    }
    let (current_hash, _) = digest_file(database, "读取当前数据库以核对迁移前备份")?;
    if !current_hash.eq_ignore_ascii_case(&receipt.source_sha256) {
        return Err(DataProtectionError::MigrationPreconditionFailed {
            detail: "当前数据库内容在备份后已变化；不能用该备份作为本次迁移的前置保护".to_string(),
        });
    }
    Ok(MigrationPrecondition {
        schema_version: current,
        migration_pending: current != SchemaVersion::CURRENT,
        backup,
    })
}

/// Result of a guarded corrupt-database recovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorruptRecoveryReport {
    /// The verified restoration that replaced the corrupt target.
    pub restore: RestoreReport,
    /// Byte-for-byte copy of the corrupt original, retained in the backup dir.
    pub corrupt_copy: Option<PathBuf>,
    /// SHA-256 of that corrupt copy (equals the pre-recovery corrupt target).
    pub corrupt_copy_sha256: Option<String>,
    /// Byte length of that corrupt copy.
    pub corrupt_copy_byte_len: Option<u64>,
}

/// Guards the explicit "backup corrupt original, then restore" flow.
///
/// The backup receipt is verified before touching the target. If the target is
/// a damaged/invalid SQLite file it is first copied byte-for-byte into
/// backup_dir and its digest verified; only then does the verified backup
/// replace it. A valid database is never overwritten by this helper (use
/// restore_backup with explicit permission for that). Missing targets can be
/// restored without a corrupt-original copy.
pub fn restore_corrupt_database(
    backup_dir: &Path,
    receipt: &BackupReceipt,
    target: &Path,
) -> Result<CorruptRecoveryReport, DataProtectionError> {
    let _verified = verify_backup(backup_dir, receipt)?;
    let before = classify_target(target)?;
    let mut corrupt_copy = None;
    let mut corrupt_copy_sha256 = None;
    let mut corrupt_copy_byte_len = None;
    if let TargetState::Invalid { sha256, byte_len } = &before {
        let copy = copy_corrupt_target(target, backup_dir, sha256, *byte_len)?;
        corrupt_copy = Some(copy);
        corrupt_copy_sha256 = Some(sha256.clone());
        corrupt_copy_byte_len = Some(*byte_len);
    }
    let restore = restore_backup(backup_dir, receipt, target, OverwritePermission::Protected)?;
    Ok(CorruptRecoveryReport {
        restore,
        corrupt_copy,
        corrupt_copy_sha256,
        corrupt_copy_byte_len,
    })
}

fn copy_corrupt_target(
    target: &Path,
    backup_dir: &Path,
    expected_sha256: &str,
    expected_len: u64,
) -> Result<PathBuf, DataProtectionError> {
    fs::create_dir_all(backup_dir).map_err(|e| io_error("创建损坏原库备份目录", backup_dir, e))?;
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    for attempt in 0..UNIQUE_NAME_ATTEMPTS {
        let candidate = backup_dir.join(format!("corrupt-target-{timestamp}-{attempt}.sqlite3"));
        let mut output = match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(io_error("创建损坏原库备份", &candidate, error)),
        };
        let result = (|| -> Result<(), DataProtectionError> {
            let mut input =
                File::open(target).map_err(|e| io_error("读取损坏的恢复目标以备份", target, e))?;
            io::copy(&mut input, &mut output)
                .map_err(|e| io_error("复制损坏原库", &candidate, e))?;
            output
                .flush()
                .map_err(|e| io_error("刷新损坏原库备份", &candidate, e))?;
            output
                .sync_all()
                .map_err(|e| io_error("同步损坏原库备份", &candidate, e))?;
            let (actual_sha, actual_len) = digest_file(&candidate, "校验损坏原库备份的指纹")?;
            let after_len = fs::metadata(target)
                .map_err(|e| io_error("复核损坏原库大小", target, e))?
                .len();
            if actual_len != expected_len
                || after_len != expected_len
                || actual_sha != expected_sha256
            {
                return Err(DataProtectionError::SourceChanged {
                    path: target.to_path_buf(),
                });
            }
            Ok(())
        })();
        drop(output);
        if let Err(error) = result {
            let _ = fs::remove_file(&candidate);
            return Err(error);
        }
        return Ok(candidate);
    }
    Err(DataProtectionError::UniqueNameExhausted {
        directory: backup_dir.to_path_buf(),
        prefix: "corrupt-target-".to_string(),
    })
}
