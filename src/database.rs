//! B06 database worker and pure SQLite helpers.
//!
//! Only local SQLite files are opened here. Query tabs each get their own
//! blocking SQLite connection on a worker thread so one tab's transaction,
//! cancellation or long query never mutates another tab's state.

use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, ErrorCode, OpenFlags};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

pub const DEFAULT_QUERY_TIMEOUT_MS: u64 = 5_000;
pub const DEFAULT_ROW_LIMIT: usize = 200;
pub const MAX_ROW_LIMIT: usize = 500;
pub const PAGE_SIZES: [usize; 4] = [50, 100, 200, 500];
pub const QUERY_HISTORY_LIMIT: usize = 50;
pub const SQLITE_SCHEMA_NAME: &str = "main";

#[derive(Clone, Debug, PartialEq)]
pub enum DbValue {
    Null,
    Integer(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl DbValue {
    pub fn from_value(v: SqlValue) -> Self {
        match v {
            SqlValue::Null => DbValue::Null,
            SqlValue::Integer(v) => DbValue::Integer(v),
            SqlValue::Real(v) => DbValue::Real(v),
            SqlValue::Text(v) => DbValue::Text(v),
            SqlValue::Blob(v) => DbValue::Blob(v),
        }
    }

    pub fn to_value(&self) -> SqlValue {
        match self {
            DbValue::Null => SqlValue::Null,
            DbValue::Integer(v) => SqlValue::Integer(*v),
            DbValue::Real(v) => SqlValue::Real(*v),
            DbValue::Text(v) => SqlValue::Text(v.clone()),
            DbValue::Blob(v) => SqlValue::Blob(v.clone()),
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, DbValue::Null)
    }

    /// Plain text used for editing and CSV values. NULL is represented by the
    /// separate Null variant, never conflated with an empty string.
    pub fn edit_text(&self) -> String {
        match self {
            DbValue::Null => String::new(),
            DbValue::Integer(v) => v.to_string(),
            DbValue::Real(v) => v.to_string(),
            DbValue::Text(v) => v.clone(),
            DbValue::Blob(v) => format!("0x{}", hex_bytes(v)),
        }
    }

    /// Grid display that keeps NULL, empty text, zero and BLOB distinct.
    pub fn grid_text(&self) -> String {
        match self {
            DbValue::Null => "NULL".to_string(),
            DbValue::Integer(v) => v.to_string(),
            DbValue::Real(v) => v.to_string(),
            DbValue::Text(v) if v.is_empty() => "\"\" (空字符串)".to_string(),
            DbValue::Text(v) => v.clone(),
            DbValue::Blob(v) => format!("BLOB {} bytes 0x{}", v.len(), hex_bytes(v)),
        }
    }

    pub fn from_edit_text(original: &DbValue, text: &str, set_null: bool) -> DbValue {
        if set_null {
            return DbValue::Null;
        }
        match original {
            DbValue::Integer(_) => text
                .trim()
                .parse::<i64>()
                .map(DbValue::Integer)
                .unwrap_or_else(|_| DbValue::Text(text.to_string())),
            DbValue::Real(_) => text
                .trim()
                .parse::<f64>()
                .map(DbValue::Real)
                .unwrap_or_else(|_| DbValue::Text(text.to_string())),
            DbValue::Blob(_) => text
                .trim()
                .strip_prefix("0x")
                .and_then(hex_decode)
                .map(DbValue::Blob)
                .unwrap_or_else(|| DbValue::Text(text.to_string())),
            _ => DbValue::Text(text.to_string()),
        }
    }
}

fn hex_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let bytes = s.as_bytes();
    for pair in bytes.chunks(2) {
        let hi = (pair[0] as char).to_digit(16)? as u8;
        let lo = (pair[1] as char).to_digit(16)? as u8;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DbColumn {
    pub name: String,
    pub base_name: Option<String>,
    pub editable: bool,
    pub hidden: bool,
}

impl DbColumn {
    pub fn read_only(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            base_name: None,
            editable: false,
            hidden: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowIdentity {
    Rowid { column_index: usize },
    PrimaryKey { column_indices: Vec<usize> },
}

#[derive(Clone, Debug, PartialEq)]
pub struct EditInfo {
    pub table: String,
    pub identity: RowIdentity,
}

#[derive(Clone, Debug)]
pub struct QueryResult {
    pub sql: String,
    pub columns: Vec<DbColumn>,
    pub rows: Vec<Vec<DbValue>>,
    pub offset: usize,
    pub row_limit: usize,
    pub has_more: bool,
    pub edit: Option<EditInfo>,
    pub read_only_reason: Option<String>,
    pub elapsed_ms: u64,
    pub statements_executed: usize,
    pub in_transaction: bool,
}

impl QueryResult {
    pub fn visible_column_indexes(&self) -> Vec<usize> {
        self.columns
            .iter()
            .enumerate()
            .filter(|(_, c)| !c.hidden)
            .map(|(i, _)| i)
            .collect()
    }
}

#[derive(Clone, Debug)]
pub enum QueryOutcome {
    Rows(QueryResult),
    Executed {
        statements: usize,
        affected_rows: usize,
        elapsed_ms: u64,
        in_transaction: bool,
    },
    Cancelled {
        elapsed_ms: u64,
        in_transaction: bool,
    },
    Timeout {
        elapsed_ms: u64,
        timeout_ms: u64,
        in_transaction: bool,
    },
    Failed {
        error: DbError,
        elapsed_ms: u64,
        in_transaction: bool,
    },
}

impl QueryOutcome {
    pub fn elapsed_ms(&self) -> u64 {
        match self {
            QueryOutcome::Rows(r) => r.elapsed_ms,
            QueryOutcome::Executed { elapsed_ms, .. }
            | QueryOutcome::Cancelled { elapsed_ms, .. }
            | QueryOutcome::Timeout { elapsed_ms, .. }
            | QueryOutcome::Failed { elapsed_ms, .. } => *elapsed_ms,
        }
    }
    pub fn in_transaction(&self) -> bool {
        match self {
            QueryOutcome::Rows(r) => r.in_transaction,
            QueryOutcome::Executed { in_transaction, .. }
            | QueryOutcome::Cancelled { in_transaction, .. }
            | QueryOutcome::Timeout { in_transaction, .. }
            | QueryOutcome::Failed { in_transaction, .. } => *in_transaction,
        }
    }
    pub fn is_success(&self) -> bool {
        matches!(self, QueryOutcome::Rows(_) | QueryOutcome::Executed { .. })
    }
    pub fn result(&self) -> Option<&QueryResult> {
        match self {
            QueryOutcome::Rows(r) => Some(r),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DbErrorKind {
    ReadOnly,
    PermissionDenied,
    Busy,
    Syntax,
    Sql,
    NotFound,
    Invalid,
    Io,
    Internal,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DbError {
    pub kind: DbErrorKind,
    pub message: String,
}

impl DbError {
    pub fn new(kind: DbErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
    pub fn label(&self) -> &'static str {
        match self.kind {
            DbErrorKind::ReadOnly => "未授权写入 / 只读连接",
            DbErrorKind::PermissionDenied => "权限不足",
            DbErrorKind::Busy => "数据库繁忙/锁定",
            DbErrorKind::Syntax => "SQL 语法错误",
            DbErrorKind::Sql => "SQL 执行错误",
            DbErrorKind::NotFound => "目标不存在",
            DbErrorKind::Invalid => "参数或行标识无效",
            DbErrorKind::Io => "本地 IO 错误",
            DbErrorKind::Internal => "内部错误",
        }
    }
}

fn map_rusqlite_error(err: rusqlite::Error) -> DbError {
    let lower = err.to_string().to_ascii_lowercase();
    match &err {
        rusqlite::Error::SqliteFailure(code, _) => {
            let kind = match code.code {
                ErrorCode::ReadOnly => DbErrorKind::ReadOnly,
                ErrorCode::PermissionDenied => DbErrorKind::PermissionDenied,
                ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked => DbErrorKind::Busy,
                ErrorCode::CannotOpen | ErrorCode::NotFound => DbErrorKind::NotFound,
                ErrorCode::SystemIoFailure | ErrorCode::DiskFull => DbErrorKind::Io,
                ErrorCode::OperationInterrupted => DbErrorKind::Internal,
                _ => {
                    if lower.contains("syntax error") || lower.contains("incomplete input") {
                        DbErrorKind::Syntax
                    } else {
                        DbErrorKind::Sql
                    }
                }
            };
            DbError::new(kind, err.to_string())
        }
        _ => DbError::new(DbErrorKind::Sql, err.to_string()),
    }
}

#[derive(Clone, Debug, Default)]
pub struct DbColumnInfo {
    pub name: String,
    pub decl_type: String,
    pub not_null: bool,
    pub primary_key: bool,
}

#[derive(Clone, Debug, Default)]
pub struct DbTableInfo {
    pub name: String,
    pub is_view: bool,
    pub columns: Vec<DbColumnInfo>,
    pub without_rowid: bool,
}

#[derive(Clone, Debug, Default)]
pub struct DbObjectTree {
    pub tables: Vec<DbTableInfo>,
}

#[derive(Clone, Debug)]
pub struct DbChange {
    pub column_index: usize,
    pub value: DbValue,
}

#[derive(Clone, Debug)]
pub struct DbEditRequest {
    pub table: String,
    pub identity: RowIdentity,
    pub columns: Vec<DbColumn>,
    pub original: Vec<DbValue>,
    pub changes: Vec<DbChange>,
}

#[derive(Clone, Debug)]
pub enum EditOutcome {
    Applied {
        fresh_row: Option<Vec<DbValue>>,
        auto_committed: bool,
        in_transaction: bool,
    },
    Conflict {
        message: String,
        in_transaction: bool,
    },
    Failed {
        error: DbError,
        in_transaction: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DbTxAction {
    Begin,
    Commit,
    Rollback,
}

impl DbTxAction {
    pub fn label(self) -> &'static str {
        match self {
            DbTxAction::Begin => "BEGIN",
            DbTxAction::Commit => "COMMIT",
            DbTxAction::Rollback => "ROLLBACK",
        }
    }
}

#[derive(Clone, Debug)]
pub enum TxOutcome {
    Begun {
        in_transaction: bool,
    },
    Committed {
        in_transaction: bool,
    },
    RolledBack {
        in_transaction: bool,
    },
    CommitUnknown {
        message: String,
    },
    Failed {
        error: DbError,
        in_transaction: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DbFault {
    None,
    /// Executes COMMIT, then deliberately drops/loses the response once.
    /// The worker does not retry; UI must ask the user to verify the target.
    LoseCommitResponseOnce,
}

#[derive(Clone, Debug)]
pub enum DbCommand {
    OpenSession {
        session_id: u64,
        path: String,
        read_only: bool,
    },
    CloseSession {
        session_id: u64,
    },
    ListObjects {
        session_id: u64,
        request_id: u64,
    },
    Execute {
        session_id: u64,
        request_id: u64,
        sql: String,
        offset_rows: usize,
        max_rows: usize,
        timeout_ms: u64,
    },
    LoadTable {
        session_id: u64,
        request_id: u64,
        table: String,
        offset_rows: usize,
        max_rows: usize,
        timeout_ms: u64,
    },
    Cancel {
        session_id: u64,
    },
    ApplyEdit {
        session_id: u64,
        request_id: u64,
        edit: DbEditRequest,
    },
    Begin {
        session_id: u64,
        request_id: u64,
    },
    Commit {
        session_id: u64,
        request_id: u64,
    },
    Rollback {
        session_id: u64,
        request_id: u64,
    },
    Status {
        session_id: u64,
        request_id: u64,
    },
    InjectFault {
        session_id: u64,
        fault: DbFault,
    },
}

#[derive(Clone, Debug)]
pub enum DbEvent {
    SessionOpened {
        session_id: u64,
        ok: bool,
        path: String,
        read_only: bool,
        error: Option<DbError>,
    },
    Objects {
        session_id: u64,
        request_id: u64,
        outcome: Result<DbObjectTree, DbError>,
    },
    QueryFinished {
        session_id: u64,
        request_id: u64,
        outcome: QueryOutcome,
    },
    EditFinished {
        session_id: u64,
        request_id: u64,
        outcome: EditOutcome,
    },
    TxFinished {
        session_id: u64,
        request_id: u64,
        action: DbTxAction,
        outcome: TxOutcome,
    },
    SessionStatus {
        session_id: u64,
        request_id: u64,
        in_transaction: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedQuery {
    pub id: String,
    pub name: String,
    pub connection_id: Option<String>,
    pub connection_name: String,
    pub database: String,
    pub schema: String,
    pub sql: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SqlStatementSpan {
    pub start_char: usize,
    pub end_char: usize,
    pub text: String,
}

fn sql_complete(text: &str) -> bool {
    match std::ffi::CString::new(text) {
        Ok(c) => unsafe { rusqlite::ffi::sqlite3_complete(c.as_ptr()) != 0 },
        Err(_) => false,
    }
}

/// Split with SQLite's own completeness rules (strings, comments and trigger
/// BEGIN...END bodies are respected). Character offsets refer to the original
/// editor text and are used for selection/current-statement behavior.
pub fn split_sql_statements(sql: &str) -> Vec<SqlStatementSpan> {
    let mut out = Vec::new();
    let mut stmt_start_byte = 0usize;
    for (idx, ch) in sql.char_indices() {
        if ch == ';' && sql_complete(&sql[stmt_start_byte..=idx]) {
            let raw = &sql[stmt_start_byte..=idx];
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                let leading = raw.len() - raw.trim_start().len();
                let trailing = raw.trim_end().len();
                let start_char = sql[..stmt_start_byte + leading].chars().count();
                let end_char = sql[..stmt_start_byte + trailing].chars().count();
                out.push(SqlStatementSpan {
                    start_char,
                    end_char,
                    text: trimmed.to_string(),
                });
            }
            stmt_start_byte = idx + ch.len_utf8();
        }
    }
    if stmt_start_byte < sql.len() {
        let raw = &sql[stmt_start_byte..];
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let leading = raw.len() - raw.trim_start().len();
            let trailing = raw.trim_end().len();
            let start_char = sql[..stmt_start_byte + leading].chars().count();
            let end_char = sql[stmt_start_byte..stmt_start_byte + trailing]
                .chars()
                .count()
                + sql[..stmt_start_byte].chars().count();
            out.push(SqlStatementSpan {
                start_char,
                end_char,
                text: trimmed.to_string(),
            });
        }
    }
    out
}

/// Returns the statement under or immediately after the cursor.
pub fn statement_at_cursor(sql: &str, cursor_char: usize) -> Option<String> {
    let spans = split_sql_statements(sql);
    if spans.is_empty() {
        return None;
    }
    for span in &spans {
        if cursor_char >= span.start_char && cursor_char <= span.end_char {
            return Some(span.text.clone());
        }
    }
    let after = spans
        .iter()
        .find(|s| s.start_char >= cursor_char)
        .map(|s| s.text.clone());
    after.or_else(|| spans.last().map(|s| s.text.clone()))
}

/// Selection wins when it contains non-whitespace text; otherwise use the
/// statement at the cursor. Character indices are clamped to the editor text.
pub fn sql_to_execute(sql: &str, selection: Option<(usize, usize)>) -> Option<String> {
    let chars: Vec<char> = sql.chars().collect();
    if let Some((a, b)) = selection {
        let (a, b) = (a.min(chars.len()), b.min(chars.len()));
        let (a, b) = if a <= b { (a, b) } else { (b, a) };
        if a < b {
            let selected: String = chars[a..b].iter().collect();
            if !selected.trim().is_empty() {
                return Some(selected);
            }
        }
    }
    statement_at_cursor(sql, selection.map(|(a, _)| a).unwrap_or(0))
}

pub fn csv_escape(value: &DbValue, safe_text: bool) -> String {
    if value.is_null() {
        return String::new();
    }
    let mut text = match value {
        DbValue::Null => String::new(),
        DbValue::Integer(v) => v.to_string(),
        DbValue::Real(v) => v.to_string(),
        DbValue::Text(v) => v.clone(),
        DbValue::Blob(v) => format!("0x{}", hex_bytes(v)),
    };
    if safe_text
        && matches!(value, DbValue::Text(_))
        && text
            .chars()
            .next()
            .is_some_and(|c| matches!(c, '=' | '+' | '-' | '@' | '\t' | '\r'))
    {
        text.insert(0, '\'');
    }
    let needs_quote = text.contains(',')
        || text.contains('"')
        || text.contains('\n')
        || text.contains('\r')
        || text.is_empty();
    if needs_quote {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text
    }
}

/// CSV for the current bounded result (hidden rowid columns are excluded).
/// An empty selected_rows slice means all rows.
pub fn export_csv(result: &QueryResult, selected_rows: &[usize], safe_text: bool) -> String {
    let cols: Vec<usize> = result.visible_column_indexes();
    let mut out = String::new();
    for (n, ci) in cols.iter().enumerate() {
        if n > 0 {
            out.push(',');
        }
        out.push_str(&csv_escape(
            &DbValue::Text(result.columns[*ci].name.clone()),
            false,
        ));
    }
    out.push_str("\r\n");
    let row_indices: Vec<usize> = if selected_rows.is_empty() {
        (0..result.rows.len()).collect()
    } else {
        let mut v: Vec<usize> = selected_rows
            .iter()
            .copied()
            .filter(|i| *i < result.rows.len())
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    };
    for ri in row_indices {
        let row = &result.rows[ri];
        for (n, ci) in cols.iter().enumerate() {
            if n > 0 {
                out.push(',');
            }
            if let Some(value) = row.get(*ci) {
                out.push_str(&csv_escape(value, safe_text));
            }
        }
        out.push_str("\r\n");
    }
    out
}

/// Atomic export: write a private temporary sibling then rename.
pub fn export_csv_to_file(
    path: &Path,
    result: &QueryResult,
    selected_rows: &[usize],
    safe_text: bool,
) -> Result<usize, DbError> {
    let csv = export_csv(result, selected_rows, safe_text);
    let rows = if selected_rows.is_empty() {
        result.rows.len()
    } else {
        selected_rows
            .iter()
            .copied()
            .filter(|i| *i < result.rows.len())
            .collect::<std::collections::BTreeSet<_>>()
            .len()
    };
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("termpier-export.csv");
    let tmp = parent.join(format!(
        ".{file_name}.tmp-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    if let Err(err) = std::fs::write(&tmp, csv.as_bytes()) {
        let _ = std::fs::remove_file(&tmp);
        return Err(DbError::new(
            DbErrorKind::Io,
            format!("写入 CSV 临时文件失败：{err}"),
        ));
    }
    if path.exists() {
        if let Err(err) = std::fs::remove_file(path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(DbError::new(
                DbErrorKind::Io,
                format!("替换已有 CSV 文件失败：{err}"),
            ));
        }
    }
    if let Err(err) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(DbError::new(
            DbErrorKind::Io,
            format!("发布 CSV 文件失败：{err}"),
        ));
    }
    Ok(rows)
}

pub fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn strip_leading_sql_comments(mut sql: &str) -> &str {
    loop {
        sql = sql.trim_start();
        if let Some(rest) = sql.strip_prefix("--") {
            sql = rest.split_once('\n').map(|(_, r)| r).unwrap_or("");
        } else if let Some(rest) = sql.strip_prefix("/*") {
            sql = rest.split_once("*/").map(|(_, r)| r).unwrap_or("");
        } else {
            return sql;
        }
    }
}

fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '$'
}

fn top_level_words(sql: &str) -> Vec<(String, usize, usize)> {
    let bytes = sql.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut depth = 0i32;
    while i < bytes.len() {
        let c = bytes[i] as char;
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if c == '-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        if c == '\'' || c == '"' || c == '\u{60}' || c == '[' {
            let close = if c == '[' { ']' } else { c };
            i += 1;
            while i < bytes.len() {
                if bytes[i] == close as u8 {
                    if close != ']' && i + 1 < bytes.len() && bytes[i + 1] == close as u8 {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if c == '(' {
            depth += 1;
            i += 1;
            continue;
        }
        if c == ')' {
            depth = (depth - 1).max(0);
            i += 1;
            continue;
        }
        if depth == 0 && (c.is_ascii_alphabetic() || c == '_') {
            let start = i;
            i += 1;
            while i < bytes.len() && is_word_char(bytes[i] as char) {
                i += 1;
            }
            out.push((sql[start..i].to_ascii_uppercase(), start, i));
            continue;
        }
        i += 1;
    }
    out
}

fn top_level_has_any(words: &[(String, usize, usize)], candidates: &[&str]) -> bool {
    words
        .iter()
        .any(|(w, _, _)| candidates.contains(&w.as_str()))
}

fn read_identifier(sql: &str, start_byte: usize) -> Option<(String, usize)> {
    let bytes = sql.as_bytes();
    let mut i = start_byte;
    while i < bytes.len() && (bytes[i] as char).is_ascii_whitespace() {
        i += 1;
    }
    if i >= bytes.len() {
        return None;
    }
    let c = bytes[i] as char;
    if c == '"' || c == '\u{60}' || c == '[' {
        let close = if c == '[' { ']' } else { c };
        let mut name = String::new();
        i += 1;
        while i < bytes.len() {
            if bytes[i] == close as u8 {
                if close != ']' && i + 1 < bytes.len() && bytes[i + 1] == close as u8 {
                    name.push(close);
                    i += 2;
                    continue;
                }
                i += 1;
                return Some((name, i));
            }
            let ch = sql[i..].chars().next()?;
            name.push(ch);
            i += ch.len_utf8();
        }
        None
    } else {
        let start = i;
        while i < bytes.len() {
            let ch = bytes[i] as char;
            if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '$' | '.') {
                i += 1;
            } else {
                break;
            }
        }
        if i == start {
            None
        } else {
            Some((sql[start..i].to_string(), i))
        }
    }
}

fn parse_table_from(sql: &str, words: &[(String, usize, usize)]) -> Option<String> {
    let from_pos = words.iter().find(|(w, _, _)| w == "FROM")?.1;
    let (first, pos) = read_identifier(sql, from_pos + 4)?;
    let mut table = first;
    let rest = &sql[pos..];
    let trimmed = rest.trim_start();
    let lead = rest.len() - trimmed.len();
    if trimmed.starts_with('.') {
        let (second, _) = read_identifier(sql, pos + lead + 1)?;
        table = second;
    }
    Some(table)
}

fn table_columns(conn: &Connection, table: &str) -> Result<Vec<DbColumnInfo>, DbError> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({})", quote_ident(table)))
        .map_err(map_rusqlite_error)?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(5)?,
            ))
        })
        .map_err(map_rusqlite_error)?;
    let mut cols = Vec::new();
    for row in rows {
        let (cid, name, decl_type, not_null, pk_order) = row.map_err(map_rusqlite_error)?;
        cols.push((
            cid,
            DbColumnInfo {
                name,
                decl_type,
                not_null: not_null != 0,
                primary_key: pk_order > 0,
            },
        ));
    }
    cols.sort_by_key(|(cid, _)| *cid);
    Ok(cols.into_iter().map(|(_, c)| c).collect())
}

fn table_object_info(conn: &Connection, name: &str, is_view: bool) -> Result<DbTableInfo, DbError> {
    let columns = table_columns(conn, name)?;
    let without_rowid = if is_view {
        false
    } else {
        conn.prepare(&format!("SELECT rowid FROM {} LIMIT 0", quote_ident(name)))
            .is_err()
    };
    Ok(DbTableInfo {
        name: name.to_string(),
        is_view,
        columns,
        without_rowid,
    })
}

struct QueryTimer {
    request_id: u64,
    done: Arc<AtomicBool>,
    timed_out: Arc<AtomicBool>,
    in_flight: Arc<Mutex<Option<u64>>>,
}

impl QueryTimer {
    fn start(
        conn: &Connection,
        in_flight: Arc<Mutex<Option<u64>>>,
        request_id: u64,
        timeout_ms: u64,
    ) -> Self {
        let done = Arc::new(AtomicBool::new(false));
        let timed_out = Arc::new(AtomicBool::new(false));
        {
            let mut guard = in_flight.lock().unwrap_or_else(|e| e.into_inner());
            *guard = Some(request_id);
        }
        if timeout_ms > 0 {
            let handle = conn.get_interrupt_handle();
            let done2 = Arc::clone(&done);
            let timed_out2 = Arc::clone(&timed_out);
            let in_flight2 = Arc::clone(&in_flight);
            let _ = std::thread::Builder::new()
                .name("termpier-db-timeout".into())
                .spawn(move || {
                    std::thread::sleep(Duration::from_millis(timeout_ms));
                    let guard = in_flight2.lock().unwrap_or_else(|e| e.into_inner());
                    if *guard == Some(request_id) && !done2.load(Ordering::SeqCst) {
                        timed_out2.store(true, Ordering::SeqCst);
                        handle.interrupt();
                    }
                });
        }
        Self {
            request_id,
            done,
            timed_out,
            in_flight,
        }
    }
}

impl Drop for QueryTimer {
    fn drop(&mut self) {
        self.done.store(true, Ordering::SeqCst);
        let mut guard = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
        if *guard == Some(self.request_id) {
            *guard = None;
        }
    }
}

struct RawRows {
    columns: Vec<String>,
    rows: Vec<Vec<DbValue>>,
    has_more: bool,
}

enum RawOutcome {
    Rows(RawRows),
    Executed { affected: usize },
    Cancelled,
    Timeout,
    Failed(DbError),
}

fn read_row(row: &rusqlite::Row<'_>, count: usize) -> rusqlite::Result<Vec<DbValue>> {
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let v = row.get_ref(i)?;
        out.push(match v {
            rusqlite::types::ValueRef::Null => DbValue::Null,
            rusqlite::types::ValueRef::Integer(v) => DbValue::Integer(v),
            rusqlite::types::ValueRef::Real(v) => DbValue::Real(v),
            rusqlite::types::ValueRef::Text(v) => {
                DbValue::Text(String::from_utf8_lossy(v).to_string())
            }
            rusqlite::types::ValueRef::Blob(v) => DbValue::Blob(v.to_vec()),
        });
    }
    Ok(out)
}

fn runtime_error(
    err: rusqlite::Error,
    cancel: &Arc<AtomicBool>,
    timed_out: &Arc<AtomicBool>,
) -> RawOutcome {
    if let rusqlite::Error::SqliteFailure(code, _) = &err {
        if code.code == ErrorCode::OperationInterrupted {
            if cancel.load(Ordering::SeqCst) {
                return RawOutcome::Cancelled;
            }
            if timed_out.load(Ordering::SeqCst) {
                return RawOutcome::Timeout;
            }
        }
    }
    RawOutcome::Failed(map_rusqlite_error(err))
}

fn run_one_statement(
    conn: &Connection,
    sql: &str,
    offset: usize,
    max_rows: usize,
    cancel: &Arc<AtomicBool>,
    timed_out: &Arc<AtomicBool>,
) -> RawOutcome {
    if cancel.load(Ordering::SeqCst) {
        return RawOutcome::Cancelled;
    }
    if timed_out.load(Ordering::SeqCst) {
        return RawOutcome::Timeout;
    }
    let mut stmt = match conn.prepare(sql) {
        Ok(stmt) => stmt,
        Err(err) => return runtime_error(err, cancel, timed_out),
    };
    let names: Vec<String> = stmt.column_names().iter().map(|s| s.to_string()).collect();
    if names.is_empty() {
        return match stmt.execute([]) {
            Ok(_) => RawOutcome::Executed {
                affected: conn.changes() as usize,
            },
            Err(err) => runtime_error(err, cancel, timed_out),
        };
    }
    let count = names.len();
    let mut rows = match stmt.query([]) {
        Ok(rows) => rows,
        Err(err) => return runtime_error(err, cancel, timed_out),
    };
    let mut out = Vec::new();
    let mut skipped = 0usize;
    let mut has_more = false;
    loop {
        if cancel.load(Ordering::SeqCst) {
            return RawOutcome::Cancelled;
        }
        if timed_out.load(Ordering::SeqCst) {
            return RawOutcome::Timeout;
        }
        match rows.next() {
            Ok(Some(row)) => {
                if skipped < offset {
                    skipped += 1;
                    continue;
                }
                if out.len() >= max_rows {
                    has_more = true;
                    break;
                }
                match read_row(row, count) {
                    Ok(vals) => out.push(vals),
                    Err(err) => return runtime_error(err, cancel, timed_out),
                }
            }
            Ok(None) => break,
            Err(err) => return runtime_error(err, cancel, timed_out),
        }
    }
    RawOutcome::Rows(RawRows {
        columns: names,
        rows: out,
        has_more,
    })
}

fn split_top_level_commas(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut depth = 0i32;
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c == '\'' || c == '"' || c == '\u{60}' || c == '[' {
            let close = if c == '[' { ']' } else { c };
            current.push(c);
            i += 1;
            while i < chars.len() {
                current.push(chars[i]);
                if chars[i] == close {
                    if close != ']' && i + 1 < chars.len() && chars[i + 1] == close {
                        current.push(chars[i + 1]);
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if c == '(' {
            depth += 1;
        } else if c == ')' {
            depth -= 1;
        }
        if c == ',' && depth == 0 {
            out.push(current.trim().to_string());
            current.clear();
        } else {
            current.push(c);
        }
        i += 1;
    }
    if !current.trim().is_empty() {
        out.push(current.trim().to_string());
    }
    out
}

fn parse_direct_column(
    expr: &str,
    table_cols: &[DbColumnInfo],
    has_rowid: bool,
) -> Option<(Option<String>, bool)> {
    // Returns (canonical base column or None for rowid pseudo, is_rowid_pseudo).
    let mut e = expr.trim().to_string();
    let upper = e.to_ascii_uppercase();
    if let Some(pos) = upper.rfind(" AS ") {
        e = e[..pos].trim().to_string();
    }
    // Strip a simple table qualifier: take the final dot-separated identifier.
    let last_dot = e.rfind('.');
    let ident = if let Some(pos) = last_dot {
        e[pos + 1..].trim()
    } else {
        e.as_str()
    };
    let quoted = ident.len() >= 2
        && ((ident.starts_with('"') && ident.ends_with('"'))
            || (ident.starts_with('\u{60}') && ident.ends_with('\u{60}'))
            || (ident.starts_with('[') && ident.ends_with(']')));
    let name = if quoted {
        ident[1..ident.len() - 1].to_string()
    } else {
        if ident.is_empty()
            || !ident
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
        {
            return None;
        }
        ident.to_string()
    };
    let lower = name.to_ascii_lowercase();
    if has_rowid
        && matches!(lower.as_str(), "rowid" | "_rowid_" | "oid")
        && !table_cols
            .iter()
            .any(|c| c.name.eq_ignore_ascii_case(&name))
    {
        return Some((None, true));
    }
    if let Some(col) = table_cols
        .iter()
        .find(|c| c.name.eq_ignore_ascii_case(&name))
    {
        return Some((Some(col.name.clone()), false));
    }
    None
}

fn build_query_columns(
    conn: &Connection,
    sql: &str,
    names: &[String],
) -> (Vec<DbColumn>, Option<EditInfo>, Option<String>) {
    let read_only = |reason: &str| {
        (
            names
                .iter()
                .map(|n| DbColumn::read_only(n.clone()))
                .collect::<Vec<_>>(),
            None,
            Some(reason.to_string()),
        )
    };
    let trimmed = strip_leading_sql_comments(sql);
    let starts_select: String = trimmed.chars().take(6).collect();
    if starts_select.len() < 6 || !starts_select.eq_ignore_ascii_case("SELECT") {
        return read_only("只有单表 SELECT 且含可靠唯一标识的结果可编辑；当前语句仅只读");
    }
    let words = top_level_words(sql);
    if top_level_has_any(
        &words,
        &[
            "JOIN",
            "UNION",
            "INTERSECT",
            "EXCEPT",
            "GROUP",
            "HAVING",
            "DISTINCT",
        ],
    ) {
        return read_only("联表/聚合/去重等结果没有可靠单行标识，仅只读");
    }
    let from_count = words.iter().filter(|(w, _, _)| w == "FROM").count();
    if from_count != 1 {
        return read_only("结果没有可靠唯一标识（需要单表 SELECT），仅只读");
    }
    let Some(table) = parse_table_from(sql, &words) else {
        return read_only("无法解析结果来源表，仅只读");
    };
    let kind: Option<String> = conn
        .query_row(
            "SELECT type FROM sqlite_master WHERE name = ?1 COLLATE NOCASE AND type IN ('table','view')",
            [table.as_str()],
            |row| row.get(0),
        )
        .ok();
    let Some(kind) = kind else {
        return read_only("结果来源不是当前数据库中的单表，仅只读");
    };
    if kind != "table" {
        return read_only("视图结果没有可靠唯一标识，仅只读");
    }
    let table_cols = match table_columns(conn, &table) {
        Ok(c) => c,
        Err(_) => return read_only("无法读取表元数据，仅只读"),
    };
    let has_rowid = conn
        .prepare(&format!(
            "SELECT rowid FROM {} LIMIT 0",
            quote_ident(&table)
        ))
        .is_ok();
    let pk_names: Vec<String> = table_cols
        .iter()
        .filter(|c| c.primary_key)
        .map(|c| c.name.clone())
        .collect();
    let select_word = words.iter().find(|(w, _, _)| w == "SELECT");
    let from_word = words.iter().find(|(w, _, _)| w == "FROM");
    let (Some((_, _, select_end)), Some((_, from_pos, _))) = (select_word, from_word) else {
        return read_only("无法解析 SELECT 列表，仅只读");
    };
    let select_text = sql[*select_end..*from_pos].trim();
    if select_text.contains(',') && select_text.contains('*') {
        return read_only("混合星号与表达式的查询结果缺少可靠列映射，仅只读");
    }
    let mut columns: Vec<DbColumn> = names
        .iter()
        .map(|n| DbColumn::read_only(n.clone()))
        .collect();
    let mut direct_indices: Vec<usize> = Vec::new();
    let mut rowid_index: Option<usize> = None;
    let star_all = select_text == "*"
        || (select_text.ends_with(".*")
            && !select_text.contains(',')
            && select_text[..select_text.len() - 2]
                .trim()
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '"'));
    if star_all {
        for (idx, col) in columns.iter_mut().enumerate() {
            if let Some(tc) = table_cols
                .iter()
                .find(|c| c.name.eq_ignore_ascii_case(&names[idx]))
            {
                col.base_name = Some(tc.name.clone());
                col.editable = !tc.primary_key;
                direct_indices.push(idx);
            } else {
                col.base_name = None;
                col.editable = false;
            }
        }
    } else {
        let items = split_top_level_commas(select_text);
        if items.len() == names.len() {
            for (idx, item) in items.iter().enumerate() {
                if let Some((base, is_rowid)) = parse_direct_column(item, &table_cols, has_rowid) {
                    if is_rowid {
                        columns[idx].base_name = None;
                        columns[idx].editable = false;
                        if rowid_index.is_none() {
                            rowid_index = Some(idx);
                        }
                    } else if let Some(base) = base {
                        let is_pk = table_cols
                            .iter()
                            .any(|c| c.primary_key && c.name.eq_ignore_ascii_case(&base));
                        columns[idx].base_name = Some(base);
                        columns[idx].editable = !is_pk;
                        direct_indices.push(idx);
                    }
                }
            }
        }
    }
    let mut identity = None;
    if !pk_names.is_empty() {
        let mut indices = Vec::new();
        for pk in &pk_names {
            let found = columns.iter().enumerate().find(|(i, c)| {
                c.base_name.as_deref() == Some(pk.as_str()) && direct_indices.contains(i)
            });
            if let Some((i, _)) = found {
                indices.push(i);
            }
        }
        if indices.len() == pk_names.len() {
            for i in &indices {
                columns[*i].editable = false;
            }
            identity = Some(RowIdentity::PrimaryKey {
                column_indices: indices,
            });
        }
    }
    if identity.is_none() {
        if let Some(idx) = rowid_index {
            identity = Some(RowIdentity::Rowid { column_index: idx });
        }
    }
    if identity.is_some() {
        (
            columns,
            identity.map(|identity| EditInfo {
                table: table.clone(),
                identity,
            }),
            None,
        )
    } else {
        (
            columns,
            None,
            Some("结果不含可靠唯一标识（需要主键列或直接选择 rowid），仅只读".to_string()),
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn execute_sql_script(
    conn: &Connection,
    sql: &str,
    request_id: u64,
    offset_rows: usize,
    max_rows: usize,
    timeout_ms: u64,
    cancel: &Arc<AtomicBool>,
    in_flight: Arc<Mutex<Option<u64>>>,
) -> QueryOutcome {
    let start = Instant::now();
    let statements = split_sql_statements(sql);
    if statements.is_empty() {
        return QueryOutcome::Failed {
            error: DbError::new(DbErrorKind::Invalid, "SQL 为空"),
            elapsed_ms: 0,
            in_transaction: !conn.is_autocommit(),
        };
    }
    let max_rows = if max_rows == 0 {
        DEFAULT_ROW_LIMIT
    } else {
        max_rows.min(MAX_ROW_LIMIT)
    };
    let offset_rows = offset_rows.min(1_000_000);
    let timer = QueryTimer::start(conn, in_flight, request_id, timeout_ms);
    let mut last_rows: Option<(RawRows, String)> = None;
    let mut affected_total = 0usize;
    let mut error: Option<DbError> = None;
    let mut cancelled = false;
    let mut timed_out = false;
    for statement in &statements {
        if cancel.load(Ordering::SeqCst) {
            cancelled = true;
            break;
        }
        if timer.timed_out.load(Ordering::SeqCst) {
            timed_out = true;
            break;
        }
        match run_one_statement(
            conn,
            &statement.text,
            offset_rows,
            max_rows,
            cancel,
            &timer.timed_out,
        ) {
            RawOutcome::Rows(raw) => {
                last_rows = Some((raw, statement.text.clone()));
            }
            RawOutcome::Executed { affected } => {
                affected_total = affected_total.saturating_add(affected);
            }
            RawOutcome::Cancelled => {
                cancelled = true;
                break;
            }
            RawOutcome::Timeout => {
                timed_out = true;
                break;
            }
            RawOutcome::Failed(err) => {
                error = Some(err);
                break;
            }
        }
    }
    let elapsed_ms = start.elapsed().as_millis() as u64;
    let in_transaction = !conn.is_autocommit();
    if let Some(err) = error {
        return QueryOutcome::Failed {
            error: err,
            elapsed_ms,
            in_transaction,
        };
    }
    if timed_out {
        return QueryOutcome::Timeout {
            elapsed_ms,
            timeout_ms,
            in_transaction,
        };
    }
    if cancelled {
        return QueryOutcome::Cancelled {
            elapsed_ms,
            in_transaction,
        };
    }
    if let Some((raw, last_sql)) = last_rows {
        let single = statements.len() == 1;
        let (columns, edit, reason) = if single {
            build_query_columns(conn, &last_sql, &raw.columns)
        } else {
            (
                raw.columns
                    .iter()
                    .map(|n| DbColumn::read_only(n.clone()))
                    .collect::<Vec<_>>(),
                None,
                Some("多语句执行的结果没有可靠单行标识，仅只读".to_string()),
            )
        };
        return QueryOutcome::Rows(QueryResult {
            sql: last_sql,
            columns,
            rows: raw.rows,
            offset: offset_rows,
            row_limit: max_rows,
            has_more: raw.has_more,
            edit,
            read_only_reason: reason,
            elapsed_ms,
            statements_executed: statements.len(),
            in_transaction,
        });
    }
    QueryOutcome::Executed {
        statements: statements.len(),
        affected_rows: affected_total,
        elapsed_ms,
        in_transaction,
    }
}

fn list_objects(conn: &Connection) -> Result<DbObjectTree, DbError> {
    let mut stmt = conn
        .prepare("SELECT name, type FROM sqlite_master WHERE type IN ('table','view') AND name NOT LIKE 'sqlite_%' ORDER BY name COLLATE NOCASE")
        .map_err(map_rusqlite_error)?;
    let rows = stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(map_rusqlite_error)?;
    let mut tables = Vec::new();
    for row in rows {
        let (name, kind) = row.map_err(map_rusqlite_error)?;
        let is_view = kind == "view";
        tables.push(table_object_info(conn, &name, is_view)?);
    }
    Ok(DbObjectTree { tables })
}

#[allow(clippy::too_many_arguments)]
fn execute_load_table(
    conn: &Connection,
    requested_table: &str,
    request_id: u64,
    offset_rows: usize,
    max_rows: usize,
    timeout_ms: u64,
    cancel: &Arc<AtomicBool>,
    in_flight: Arc<Mutex<Option<u64>>>,
) -> QueryOutcome {
    let start = Instant::now();
    let master: Option<(String, String)> = conn
        .query_row(
            "SELECT name, type FROM sqlite_master WHERE name = ?1 COLLATE NOCASE AND type IN ('table','view')",
            [requested_table],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .ok();
    let Some((table_name, kind)) = master else {
        return QueryOutcome::Failed {
            error: DbError::new(DbErrorKind::NotFound, "表或视图不存在"),
            elapsed_ms: 0,
            in_transaction: !conn.is_autocommit(),
        };
    };
    let is_view = kind == "view";
    let max_rows = if max_rows == 0 {
        DEFAULT_ROW_LIMIT
    } else {
        max_rows.min(MAX_ROW_LIMIT)
    };
    let offset_rows = offset_rows.min(1_000_000);
    let table_cols = match table_columns(conn, &table_name) {
        Ok(c) => c,
        Err(err) => {
            return QueryOutcome::Failed {
                error: err,
                elapsed_ms: start.elapsed().as_millis() as u64,
                in_transaction: !conn.is_autocommit(),
            }
        }
    };
    let has_rowid = !is_view
        && conn
            .prepare(&format!(
                "SELECT rowid FROM {} LIMIT 0",
                quote_ident(&table_name)
            ))
            .is_ok();
    let sql = if has_rowid {
        format!(
            "SELECT rowid AS \"__termpier_rowid\", * FROM {}",
            quote_ident(&table_name)
        )
    } else {
        format!("SELECT * FROM {}", quote_ident(&table_name))
    };
    let timer = QueryTimer::start(conn, in_flight, request_id, timeout_ms);
    let raw = run_one_statement(conn, &sql, offset_rows, max_rows, cancel, &timer.timed_out);
    let elapsed_ms = start.elapsed().as_millis() as u64;
    let in_transaction = !conn.is_autocommit();
    match raw {
        RawOutcome::Cancelled => QueryOutcome::Cancelled {
            elapsed_ms,
            in_transaction,
        },
        RawOutcome::Timeout => QueryOutcome::Timeout {
            elapsed_ms,
            timeout_ms,
            in_transaction,
        },
        RawOutcome::Failed(err) => QueryOutcome::Failed {
            error: err,
            elapsed_ms,
            in_transaction,
        },
        RawOutcome::Executed { .. } => QueryOutcome::Failed {
            error: DbError::new(DbErrorKind::Internal, "表数据查询意外返回非结果集"),
            elapsed_ms,
            in_transaction,
        },
        RawOutcome::Rows(raw) => {
            let names = raw.columns;
            let pk_names: Vec<String> = table_cols
                .iter()
                .filter(|c| c.primary_key)
                .map(|c| c.name.clone())
                .collect();
            let mut columns: Vec<DbColumn> = names
                .iter()
                .map(|n| DbColumn::read_only(n.clone()))
                .collect();
            let mut edit = None;
            let mut reason = None;
            if is_view {
                reason = Some("视图没有可靠唯一标识，仅只读".to_string());
            } else if has_rowid {
                for (i, col) in columns.iter_mut().enumerate() {
                    if i == 0 {
                        col.hidden = true;
                        col.editable = false;
                        col.base_name = None;
                    } else {
                        let base = table_cols
                            .get(i - 1)
                            .map(|c| c.name.clone())
                            .unwrap_or_else(|| names[i].clone());
                        let is_pk = table_cols
                            .iter()
                            .any(|c| c.primary_key && c.name.eq_ignore_ascii_case(&base));
                        col.base_name = Some(base);
                        col.editable = !is_pk;
                    }
                }
                edit = Some(EditInfo {
                    table: table_name.clone(),
                    identity: RowIdentity::Rowid { column_index: 0 },
                });
            } else {
                let mut direct = Vec::new();
                for (i, col) in columns.iter_mut().enumerate() {
                    if let Some(tc) = table_cols
                        .iter()
                        .find(|c| c.name.eq_ignore_ascii_case(&names[i]))
                    {
                        col.base_name = Some(tc.name.clone());
                        col.editable = !tc.primary_key;
                        direct.push(i);
                    }
                }
                let mut pk_indices = Vec::new();
                for pk in &pk_names {
                    if let Some((i, _)) = columns.iter().enumerate().find(|(i, c)| {
                        c.base_name.as_deref() == Some(pk.as_str()) && direct.contains(i)
                    }) {
                        pk_indices.push(i);
                    }
                }
                if !pk_names.is_empty() && pk_indices.len() == pk_names.len() {
                    for i in &pk_indices {
                        columns[*i].editable = false;
                    }
                    edit = Some(EditInfo {
                        table: table_name.clone(),
                        identity: RowIdentity::PrimaryKey {
                            column_indices: pk_indices,
                        },
                    });
                } else {
                    reason =
                        Some("该表没有 rowid 或可用主键，无法可靠定位单行，仅只读".to_string());
                }
            }
            QueryOutcome::Rows(QueryResult {
                sql,
                columns,
                rows: raw.rows,
                offset: offset_rows,
                row_limit: max_rows,
                has_more: raw.has_more,
                edit,
                read_only_reason: reason,
                elapsed_ms,
                statements_executed: 1,
                in_transaction,
            })
        }
    }
}

fn apply_edit(conn: &Connection, edit: &DbEditRequest) -> EditOutcome {
    let in_tx = || !conn.is_autocommit();
    if edit.table.trim().is_empty()
        || edit.columns.len() != edit.original.len()
        || edit.changes.is_empty()
        || edit.original.is_empty()
    {
        return EditOutcome::Failed {
            error: DbError::new(DbErrorKind::Invalid, "行编辑参数不完整"),
            in_transaction: in_tx(),
        };
    }
    let mut where_clauses: Vec<String> = Vec::new();
    let mut where_params: Vec<DbValue> = Vec::new();
    let mut rowid_index = None;
    match &edit.identity {
        RowIdentity::Rowid { column_index } => {
            let Some(v) = edit.original.get(*column_index) else {
                return EditOutcome::Failed {
                    error: DbError::new(DbErrorKind::Invalid, "rowid 标识列不存在"),
                    in_transaction: in_tx(),
                };
            };
            let DbValue::Integer(rowid) = v else {
                return EditOutcome::Failed {
                    error: DbError::new(DbErrorKind::Invalid, "rowid 标识不是整数"),
                    in_transaction: in_tx(),
                };
            };
            where_clauses.push("rowid = ?".to_string());
            where_params.push(DbValue::Integer(*rowid));
            rowid_index = Some(*column_index);
        }
        RowIdentity::PrimaryKey { column_indices } => {
            if column_indices.is_empty()
                || column_indices
                    .iter()
                    .any(|i| *i >= edit.columns.len() || edit.columns[*i].base_name.is_none())
            {
                return EditOutcome::Failed {
                    error: DbError::new(DbErrorKind::Invalid, "主键标识列无效"),
                    in_transaction: in_tx(),
                };
            }
            for i in column_indices {
                let base = edit.columns[*i].base_name.clone().unwrap_or_default();
                where_clauses.push(format!("{} IS ?", quote_ident(&base)));
                where_params.push(edit.original[*i].clone());
            }
        }
    }
    // Original-row condition: every base column must still equal the snapshot.
    for (idx, col) in edit.columns.iter().enumerate() {
        if idx == rowid_index.unwrap_or(usize::MAX) {
            continue;
        }
        let Some(base) = &col.base_name else { continue };
        let clause = format!("{} IS ?", quote_ident(base));
        if !where_clauses.contains(&clause) {
            where_clauses.push(clause);
            where_params.push(edit.original[idx].clone());
        }
    }
    let mut set_clauses = Vec::new();
    let mut set_params: Vec<DbValue> = Vec::new();
    let mut seen_cols = std::collections::BTreeSet::new();
    for change in &edit.changes {
        let Some(col) = edit.columns.get(change.column_index) else {
            return EditOutcome::Failed {
                error: DbError::new(DbErrorKind::Invalid, "修改列索引无效"),
                in_transaction: in_tx(),
            };
        };
        if !col.editable || col.base_name.is_none() {
            return EditOutcome::Failed {
                error: DbError::new(DbErrorKind::Invalid, "该列不是可编辑的基表列"),
                in_transaction: in_tx(),
            };
        }
        if let RowIdentity::PrimaryKey { column_indices } = &edit.identity {
            if column_indices.contains(&change.column_index) {
                return EditOutcome::Failed {
                    error: DbError::new(DbErrorKind::Invalid, "唯一标识列不能在此修改"),
                    in_transaction: in_tx(),
                };
            }
        }
        let base = col.base_name.clone().unwrap_or_default();
        if !seen_cols.insert(base.clone()) {
            continue;
        }
        set_clauses.push(format!("{} = ?", quote_ident(&base)));
        set_params.push(change.value.clone());
    }
    if set_clauses.is_empty() {
        return EditOutcome::Failed {
            error: DbError::new(DbErrorKind::Invalid, "没有可应用的修改"),
            in_transaction: in_tx(),
        };
    }
    let sql = format!(
        "UPDATE {} SET {} WHERE {}",
        quote_ident(&edit.table),
        set_clauses.join(", "),
        where_clauses.join(" AND ")
    );
    let auto_committed = conn.is_autocommit();
    if let Err(err) = conn.execute_batch("SAVEPOINT termpier_row_edit") {
        return EditOutcome::Failed {
            error: map_rusqlite_error(err),
            in_transaction: in_tx(),
        };
    }
    let mut all_params = set_params;
    all_params.extend(where_params);
    let result = conn.execute(
        &sql,
        rusqlite::params_from_iter(all_params.iter().map(|v| v.to_value())),
    );
    match result {
        Ok(0) => {
            let _ = conn.execute_batch("ROLLBACK TO termpier_row_edit; RELEASE termpier_row_edit");
            return EditOutcome::Conflict {
                message: "原行已变化（影响 0 行）：未覆盖任何数据，草稿已保留".to_string(),
                in_transaction: in_tx(),
            };
        }
        Ok(1) => {}
        Ok(n) => {
            let _ = conn.execute_batch("ROLLBACK TO termpier_row_edit; RELEASE termpier_row_edit");
            return EditOutcome::Failed {
                error: DbError::new(
                    DbErrorKind::Invalid,
                    format!("预期只更新 1 行但影响 {n} 行，已回滚本次编辑"),
                ),
                in_transaction: in_tx(),
            };
        }
        Err(err) => {
            let _ = conn.execute_batch("ROLLBACK TO termpier_row_edit; RELEASE termpier_row_edit");
            return EditOutcome::Failed {
                error: map_rusqlite_error(err),
                in_transaction: in_tx(),
            };
        }
    }
    if let Err(err) = conn.execute_batch("RELEASE termpier_row_edit") {
        return EditOutcome::Failed {
            error: map_rusqlite_error(err),
            in_transaction: in_tx(),
        };
    }
    // Re-read the row by its stable identity inside the same transaction so
    // trigger-modified values are visible without trusting the local draft.
    let mut exprs = Vec::new();
    for (idx, col) in edit.columns.iter().enumerate() {
        if let Some(base) = &col.base_name {
            exprs.push(quote_ident(base));
        } else if rowid_index == Some(idx) {
            exprs.push("rowid".to_string());
        } else {
            exprs.push("NULL".to_string());
        }
    }
    let fresh_sql = format!(
        "SELECT {} FROM {} WHERE {} LIMIT 1",
        exprs.join(", "),
        quote_ident(&edit.table),
        match &edit.identity {
            RowIdentity::Rowid { column_index } => {
                let rowid = match edit.original.get(*column_index) {
                    Some(DbValue::Integer(v)) => *v,
                    _ => 0,
                };
                format!("rowid = {rowid}")
            }
            RowIdentity::PrimaryKey { column_indices } => column_indices
                .iter()
                .map(|i| {
                    let name = edit.columns[*i]
                        .base_name
                        .clone()
                        .unwrap_or_else(|| "rowid".to_string());
                    let val = &edit.original[*i];
                    format!("{} IS {}", quote_ident(&name), sql_literal(val))
                })
                .collect::<Vec<_>>()
                .join(" AND "),
        }
    );
    let fresh_row = conn
        .query_row(&fresh_sql, [], |row| read_row(row, edit.columns.len()))
        .ok();
    EditOutcome::Applied {
        fresh_row,
        auto_committed,
        in_transaction: in_tx(),
    }
}

fn sql_literal(v: &DbValue) -> String {
    match v {
        DbValue::Null => "NULL".to_string(),
        DbValue::Integer(n) => n.to_string(),
        DbValue::Real(n) => n.to_string(),
        DbValue::Text(s) => format!("'{}'", s.replace('\'', "''")),
        DbValue::Blob(b) => format!("X'{}'", hex_bytes(b)),
    }
}

fn no_session_error(command: &DbCommand) -> Option<DbEvent> {
    let err = || {
        DbError::new(
            DbErrorKind::NotFound,
            "数据库会话不存在或已关闭，请重新连接",
        )
    };
    match command {
        DbCommand::ListObjects {
            session_id,
            request_id,
        } => Some(DbEvent::Objects {
            session_id: *session_id,
            request_id: *request_id,
            outcome: Err(err()),
        }),
        DbCommand::Execute {
            session_id,
            request_id,
            ..
        }
        | DbCommand::LoadTable {
            session_id,
            request_id,
            ..
        } => Some(DbEvent::QueryFinished {
            session_id: *session_id,
            request_id: *request_id,
            outcome: QueryOutcome::Failed {
                error: err(),
                elapsed_ms: 0,
                in_transaction: false,
            },
        }),
        DbCommand::ApplyEdit {
            session_id,
            request_id,
            ..
        } => Some(DbEvent::EditFinished {
            session_id: *session_id,
            request_id: *request_id,
            outcome: EditOutcome::Failed {
                error: err(),
                in_transaction: false,
            },
        }),
        DbCommand::Begin {
            session_id,
            request_id,
        }
        | DbCommand::Commit {
            session_id,
            request_id,
        }
        | DbCommand::Rollback {
            session_id,
            request_id,
        } => Some(DbEvent::TxFinished {
            session_id: *session_id,
            request_id: *request_id,
            action: match command {
                DbCommand::Begin { .. } => DbTxAction::Begin,
                DbCommand::Commit { .. } => DbTxAction::Commit,
                _ => DbTxAction::Rollback,
            },
            outcome: TxOutcome::Failed {
                error: err(),
                in_transaction: false,
            },
        }),
        DbCommand::Status {
            session_id,
            request_id,
        } => Some(DbEvent::SessionStatus {
            session_id: *session_id,
            request_id: *request_id,
            in_transaction: false,
        }),
        _ => None,
    }
}

struct SessionHandle {
    tx: mpsc::Sender<DbCommand>,
    cancel: Arc<AtomicBool>,
    interrupt: Arc<Mutex<Option<rusqlite::InterruptHandle>>>,
}

impl SessionHandle {
    fn interrupt(&self) {
        let guard = self.interrupt.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(handle) = guard.as_ref() {
            handle.interrupt();
        }
    }
}

fn tx_failed(err: DbError, conn: &Connection) -> TxOutcome {
    TxOutcome::Failed {
        error: err,
        in_transaction: !conn.is_autocommit(),
    }
}

#[allow(clippy::too_many_arguments)]
fn session_thread(
    session_id: u64,
    path: String,
    read_only: bool,
    rx: mpsc::Receiver<DbCommand>,
    tx: mpsc::Sender<DbEvent>,
    cancel: Arc<AtomicBool>,
    interrupt: Arc<Mutex<Option<rusqlite::InterruptHandle>>>,
    in_flight: Arc<Mutex<Option<u64>>>,
) {
    if path.trim().is_empty() {
        let _ = tx.send(DbEvent::SessionOpened {
            session_id,
            ok: false,
            path,
            read_only,
            error: Some(DbError::new(
                DbErrorKind::NotFound,
                "SQLite 文件路径为空；不会打开或创建数据库",
            )),
        });
        while let Ok(command) = rx.recv() {
            if matches!(command, DbCommand::CloseSession { .. }) {
                break;
            }
            if let Some(event) = no_session_error(&command) {
                let _ = tx.send(event);
            }
        }
        return;
    }
    let flags = if read_only {
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX
    } else {
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX
    };
    let opened = Connection::open_with_flags(&path, flags).and_then(|conn| {
        conn.busy_timeout(Duration::from_millis(1500))?;
        Ok(conn)
    });
    let conn = match opened {
        Ok(conn) => {
            {
                let mut slot = interrupt.lock().unwrap_or_else(|e| e.into_inner());
                *slot = Some(conn.get_interrupt_handle());
            }
            let _ = tx.send(DbEvent::SessionOpened {
                session_id,
                ok: true,
                path: path.clone(),
                read_only,
                error: None,
            });
            conn
        }
        Err(err) => {
            let mapped = map_rusqlite_error(err);
            let _ = tx.send(DbEvent::SessionOpened {
                session_id,
                ok: false,
                path,
                read_only,
                error: Some(mapped),
            });
            // Keep the command receiver alive until CloseSession / sender drop so
            // the UI never blocks on an event that cannot arrive.
            while let Ok(command) = rx.recv() {
                if matches!(command, DbCommand::CloseSession { .. }) {
                    break;
                }
                if let Some(event) = no_session_error(&command) {
                    let _ = tx.send(event);
                }
            }
            return;
        }
    };
    let mut fault = DbFault::None;
    while let Ok(command) = rx.recv() {
        match command {
            DbCommand::OpenSession {
                session_id: sid, ..
            } => {
                let _ = tx.send(DbEvent::SessionOpened {
                    session_id: sid,
                    ok: false,
                    path: String::new(),
                    read_only,
                    error: Some(DbError::new(DbErrorKind::Invalid, "会话已经打开")),
                });
            }
            DbCommand::CloseSession { session_id: sid } => {
                let _ = tx.send(DbEvent::SessionOpened {
                    session_id: sid,
                    ok: false,
                    path: String::new(),
                    read_only,
                    error: Some(DbError::new(DbErrorKind::NotFound, "会话已关闭")),
                });
                break;
            }
            DbCommand::ListObjects {
                session_id: sid,
                request_id,
            } => {
                let outcome = list_objects(&conn);
                let _ = tx.send(DbEvent::Objects {
                    session_id: sid,
                    request_id,
                    outcome,
                });
            }
            DbCommand::Execute {
                session_id: sid,
                request_id,
                sql,
                offset_rows,
                max_rows,
                timeout_ms,
            } => {
                let outcome = execute_sql_script(
                    &conn,
                    &sql,
                    request_id,
                    offset_rows,
                    max_rows,
                    timeout_ms,
                    &cancel,
                    Arc::clone(&in_flight),
                );
                let _ = tx.send(DbEvent::QueryFinished {
                    session_id: sid,
                    request_id,
                    outcome,
                });
            }
            DbCommand::LoadTable {
                session_id: sid,
                request_id,
                table,
                offset_rows,
                max_rows,
                timeout_ms,
            } => {
                let outcome = execute_load_table(
                    &conn,
                    &table,
                    request_id,
                    offset_rows,
                    max_rows,
                    timeout_ms,
                    &cancel,
                    Arc::clone(&in_flight),
                );
                let _ = tx.send(DbEvent::QueryFinished {
                    session_id: sid,
                    request_id,
                    outcome,
                });
            }
            DbCommand::Cancel { .. } => {}
            DbCommand::ApplyEdit {
                session_id: sid,
                request_id,
                edit,
            } => {
                let outcome = apply_edit(&conn, &edit);
                let _ = tx.send(DbEvent::EditFinished {
                    session_id: sid,
                    request_id,
                    outcome,
                });
            }
            DbCommand::Begin {
                session_id: sid,
                request_id,
            } => {
                let outcome = if !conn.is_autocommit() {
                    tx_failed(
                        DbError::new(
                            DbErrorKind::Invalid,
                            "已有未提交事务，请先 COMMIT 或 ROLLBACK",
                        ),
                        &conn,
                    )
                } else {
                    match conn.execute_batch("BEGIN") {
                        Ok(()) => TxOutcome::Begun {
                            in_transaction: !conn.is_autocommit(),
                        },
                        Err(err) => tx_failed(map_rusqlite_error(err), &conn),
                    }
                };
                let _ = tx.send(DbEvent::TxFinished {
                    session_id: sid,
                    request_id,
                    action: DbTxAction::Begin,
                    outcome,
                });
            }
            DbCommand::Commit {
                session_id: sid,
                request_id,
            } => {
                let outcome = if conn.is_autocommit() {
                    tx_failed(
                        DbError::new(DbErrorKind::Invalid, "当前没有未提交事务"),
                        &conn,
                    )
                } else if fault == DbFault::LoseCommitResponseOnce {
                    let result = conn.execute_batch("COMMIT");
                    fault = DbFault::None;
                    match result {
                        Ok(()) => TxOutcome::CommitUnknown {
                            message: "提交已发出但响应丢失：提交结果未知，请核对数据库实际状态；不会自动重发".to_string(),
                        },
                        Err(err) => tx_failed(map_rusqlite_error(err), &conn),
                    }
                } else {
                    match conn.execute_batch("COMMIT") {
                        Ok(()) => TxOutcome::Committed {
                            in_transaction: !conn.is_autocommit(),
                        },
                        Err(err) => tx_failed(map_rusqlite_error(err), &conn),
                    }
                };
                let _ = tx.send(DbEvent::TxFinished {
                    session_id: sid,
                    request_id,
                    action: DbTxAction::Commit,
                    outcome,
                });
            }
            DbCommand::Rollback {
                session_id: sid,
                request_id,
            } => {
                let outcome = if conn.is_autocommit() {
                    tx_failed(
                        DbError::new(DbErrorKind::Invalid, "当前没有未提交事务"),
                        &conn,
                    )
                } else {
                    match conn.execute_batch("ROLLBACK") {
                        Ok(()) => TxOutcome::RolledBack {
                            in_transaction: !conn.is_autocommit(),
                        },
                        Err(err) => tx_failed(map_rusqlite_error(err), &conn),
                    }
                };
                let _ = tx.send(DbEvent::TxFinished {
                    session_id: sid,
                    request_id,
                    action: DbTxAction::Rollback,
                    outcome,
                });
            }
            DbCommand::Status {
                session_id: sid,
                request_id,
            } => {
                let _ = tx.send(DbEvent::SessionStatus {
                    session_id: sid,
                    request_id,
                    in_transaction: !conn.is_autocommit(),
                });
            }
            DbCommand::InjectFault { fault: f, .. } => {
                fault = f;
            }
        }
    }
}

fn manager_loop(cmd_rx: mpsc::Receiver<DbCommand>, event_tx: mpsc::Sender<DbEvent>) {
    let mut sessions: HashMap<u64, SessionHandle> = HashMap::new();
    while let Ok(command) = cmd_rx.recv() {
        match command {
            DbCommand::OpenSession {
                session_id,
                path,
                read_only,
            } => {
                if sessions.contains_key(&session_id) {
                    let _ = event_tx.send(DbEvent::SessionOpened {
                        session_id,
                        ok: false,
                        path,
                        read_only,
                        error: Some(DbError::new(DbErrorKind::Invalid, "会话 ID 已存在")),
                    });
                    continue;
                }
                let (stx, srx) = mpsc::channel::<DbCommand>();
                let cancel = Arc::new(AtomicBool::new(false));
                let interrupt: Arc<Mutex<Option<rusqlite::InterruptHandle>>> =
                    Arc::new(Mutex::new(None));
                let in_flight: Arc<Mutex<Option<u64>>> = Arc::new(Mutex::new(None));
                let etx = event_tx.clone();
                let c = Arc::clone(&cancel);
                let intr = Arc::clone(&interrupt);
                let spawn = std::thread::Builder::new()
                    .name(format!("termpier-db-{session_id}"))
                    .spawn(move || {
                        session_thread(session_id, path, read_only, srx, etx, c, intr, in_flight);
                    });
                match spawn {
                    Ok(_) => {
                        sessions.insert(
                            session_id,
                            SessionHandle {
                                tx: stx,
                                cancel,
                                interrupt,
                            },
                        );
                    }
                    Err(err) => {
                        let _ = event_tx.send(DbEvent::SessionOpened {
                            session_id,
                            ok: false,
                            path: String::new(),
                            read_only,
                            error: Some(DbError::new(
                                DbErrorKind::Internal,
                                format!("无法启动数据库会话线程：{err}"),
                            )),
                        });
                    }
                }
            }
            DbCommand::CloseSession { session_id } => {
                if let Some(handle) = sessions.remove(&session_id) {
                    handle.cancel.store(true, Ordering::SeqCst);
                    handle.interrupt();
                    // Dropping handle.tx closes the session receiver; an in-flight
                    // statement sees cancel/interrupt and exits.
                    drop(handle);
                }
            }
            DbCommand::Cancel { session_id } => {
                if let Some(handle) = sessions.get(&session_id) {
                    handle.cancel.store(true, Ordering::SeqCst);
                    handle.interrupt();
                }
            }
            DbCommand::InjectFault { session_id, fault } => {
                if let Some(handle) = sessions.get(&session_id) {
                    let _ = handle.tx.send(DbCommand::InjectFault { session_id, fault });
                }
            }
            other => {
                let session_id = match &other {
                    DbCommand::ListObjects { session_id, .. }
                    | DbCommand::Execute { session_id, .. }
                    | DbCommand::LoadTable { session_id, .. }
                    | DbCommand::ApplyEdit { session_id, .. }
                    | DbCommand::Begin { session_id, .. }
                    | DbCommand::Commit { session_id, .. }
                    | DbCommand::Rollback { session_id, .. }
                    | DbCommand::Status { session_id, .. } => *session_id,
                    DbCommand::OpenSession { .. }
                    | DbCommand::CloseSession { .. }
                    | DbCommand::Cancel { .. }
                    | DbCommand::InjectFault { .. } => continue,
                };
                let Some(handle) = sessions.get(&session_id) else {
                    if let Some(event) = no_session_error(&other) {
                        let _ = event_tx.send(event);
                    }
                    continue;
                };
                if matches!(
                    other,
                    DbCommand::Execute { .. } | DbCommand::LoadTable { .. }
                ) {
                    handle.cancel.store(false, Ordering::SeqCst);
                }
                let _ = handle.tx.send(other);
            }
        }
    }
    // Dropping the manager's senders closes every session command channel.
    sessions.clear();
    let _ = &mut sessions;
}

/// Thread-safe worker owning independent SQLite sessions. One worker can be
/// held by the UI; each query tab gets its own session thread/connection.
pub struct DbWorker {
    cmd_tx: mpsc::Sender<DbCommand>,
    event_rx: mpsc::Receiver<DbEvent>,
}

impl DbWorker {
    pub fn spawn() -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<DbCommand>();
        let (event_tx, event_rx) = mpsc::channel::<DbEvent>();
        let _ = std::thread::Builder::new()
            .name("termpier-db-manager".into())
            .spawn(move || manager_loop(cmd_rx, event_tx));
        Self { cmd_tx, event_rx }
    }

    pub fn send(&self, command: DbCommand) -> bool {
        self.cmd_tx.send(command).is_ok()
    }

    pub fn try_recv(&self) -> Option<DbEvent> {
        self.event_rx.try_recv().ok()
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Option<DbEvent> {
        self.event_rx.recv_timeout(timeout).ok()
    }
}
