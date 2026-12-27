//! M1-08: unified error classification, redaction, dangerous confirmation and
//! interaction safety models.
//!
//! This module is the single, UI-independent mapping point for:
//!
//! * the 14 stable error categories (stable code, summary, actionable next step
//!   and a default-redacted technical detail);
//! * text and JSON redaction for configuration, export, errors and logs;
//! * secret scanning used to prove those surfaces contain no secret material;
//! * one-shot confirmation tokens bound to action/target/generation/version;
//! * duplicate-submission protection and OperationId-scoped cancellation;
//! * dialog focus restoration and button validation (no fake buttons, dangerous
//!   actions never become the default focus);
//! * privacy defaults and credential fallback policy.
//!
//! Everything here is a pure model. It never performs I/O, opens network
//! connections or sends telemetry. Integration with concrete UI and storage is
//! deliberately left to callers, which must route through these helpers instead
//! of building a parallel error/redaction system.

use crate::m1::ids::{ConnectionGeneration, OperationId};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::fmt;

/// Marker left in text after a secret value has been removed.
pub const REDACTED: &str = "[REDACTED]";
/// Marker left in place of a PEM/OpenSSH/PGP private key block.
pub const REDACTED_PRIVATE_KEY: &str = "[REDACTED_PRIVATE_KEY]";
/// Marker left in place of a connection URI with credentials.
pub const REDACTED_CONNECTION_STRING: &str = "[REDACTED_CONNECTION_STRING]";

// ---------------------------------------------------------------------------
// Error classification
// ---------------------------------------------------------------------------

/// The complete M1 error taxonomy. Serialized values are stable machine codes
/// and must not be renamed or reused for a different meaning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCategory {
    ConfigError,
    RouteFailure,
    HostIdentityChanged,
    AuthenticationFailed,
    PermissionDenied,
    ChannelRejected,
    PathNotFound,
    TargetConflict,
    Timeout,
    UserCancelled,
    ConnectionInterrupted,
    ServerFailure,
    UnsupportedCapability,
    OutcomeUnknown,
}

/// Human-facing and machine-facing defaults for one error category.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ErrorInfo {
    /// Stable machine code (same value as the serialized enum).
    pub code: &'static str,
    /// Short Chinese category title.
    pub title: &'static str,
    /// Stable one-line summary of what happened.
    pub summary: &'static str,
    /// Concrete, actionable next step. Never just "未知错误".
    pub next_step: &'static str,
    /// Safe default technical detail shown when the caller has no extra detail.
    pub default_detail: &'static str,
}

impl ErrorCategory {
    /// The full taxonomy in requirement order.
    pub const ALL: [ErrorCategory; 14] = [
        ErrorCategory::ConfigError,
        ErrorCategory::RouteFailure,
        ErrorCategory::HostIdentityChanged,
        ErrorCategory::AuthenticationFailed,
        ErrorCategory::PermissionDenied,
        ErrorCategory::ChannelRejected,
        ErrorCategory::PathNotFound,
        ErrorCategory::TargetConflict,
        ErrorCategory::Timeout,
        ErrorCategory::UserCancelled,
        ErrorCategory::ConnectionInterrupted,
        ErrorCategory::ServerFailure,
        ErrorCategory::UnsupportedCapability,
        ErrorCategory::OutcomeUnknown,
    ];

    /// All categories in requirement order.
    pub fn all() -> &'static [ErrorCategory] {
        &Self::ALL
    }

    /// Stable mapping from category to code, title, summary, next step and
    /// default redacted technical detail.
    pub fn info(self) -> ErrorInfo {
        match self {
            ErrorCategory::ConfigError => ErrorInfo {
                code: "config_error",
                title: "配置错误",
                summary: "配置无效或不完整，操作未执行。",
                next_step: "请修正标出的配置项后重试；配置无效时不会保存或发起连接。",
                default_detail: "配置校验未通过；未保存或执行任何更改。",
            },
            ErrorCategory::RouteFailure => ErrorInfo {
                code: "route_failure",
                title: "路由失败",
                summary: "无法通过所选路由到达目标。",
                next_step: "请检查跳板机、路由规则和目标地址，改用直连或修正路由后重试。",
                default_detail: "路由建立失败；目标地址和凭据已隐藏。",
            },
            ErrorCategory::HostIdentityChanged => ErrorInfo {
                code: "host_identity_changed",
                title: "主机身份变化",
                summary: "服务器主机身份与已信任记录不一致，连接已停止。",
                next_step: "请通过独立渠道核对主机指纹；确认身份前不要接受新指纹或重试。",
                default_detail: "主机密钥与已信任记录不一致；原信任记录保持不变。",
            },
            ErrorCategory::AuthenticationFailed => ErrorInfo {
                code: "authentication_failed",
                title: "认证失败",
                summary: "服务器拒绝了本次身份认证。",
                next_step: "请核对用户名、认证方式和凭据后重新输入；一次性验证码或口令不会保存。",
                default_detail: "认证被拒绝；密码、口令、验证码与密钥内容已隐藏。",
            },
            ErrorCategory::PermissionDenied => ErrorInfo {
                code: "permission_denied",
                title: "权限不足",
                summary: "当前账户无权执行该操作。",
                next_step: "请确认账号权限或联系管理员授权，不要改用其他身份绕过限制。",
                default_detail: "服务端返回权限不足；受限资源与凭据已隐藏。",
            },
            ErrorCategory::ChannelRejected => ErrorInfo {
                code: "channel_rejected",
                title: "通道拒绝",
                summary: "服务器拒绝了新的通道或会话请求。",
                next_step:
                    "请检查服务器会话或通道上限及策略，关闭不用的会话后重试；原连接不会被关闭。",
                default_detail: "通道或会话请求被拒绝；已有连接保持不变。",
            },
            ErrorCategory::PathNotFound => ErrorInfo {
                code: "path_not_found",
                title: "路径不存在",
                summary: "目标路径不存在或已被移动。",
                next_step: "请确认当前目录与文件名，刷新后重试；不要假定写入已经成功。",
                default_detail: "未找到指定路径；未执行写入。",
            },
            ErrorCategory::TargetConflict => ErrorInfo {
                code: "target_conflict",
                title: "目标冲突",
                summary: "目标已被其他修改或版本已变化，本次操作未写入。",
                next_step: "请重新读取目标并核对差异后再决定是否保存或覆盖，不要重复提交旧草稿。",
                default_detail: "目标版本或归属已变化；本次写入已拒绝。",
            },
            ErrorCategory::Timeout => ErrorInfo {
                code: "timeout",
                title: "超时",
                summary: "操作在限定时间内未完成，结果可能尚未确定。",
                next_step: "请先检查目标状态或连接后再重试；涉及写入时先核对结果，不要重复提交。",
                default_detail: "等待结果超时；写入是否生效尚未确认。",
            },
            ErrorCategory::UserCancelled => ErrorInfo {
                code: "user_cancelled",
                title: "用户取消",
                summary: "操作已按用户请求取消。",
                next_step: "如需继续，请重新发起；取消只停止当前这一个操作，其他任务不受影响。",
                default_detail: "用户取消当前操作；未确认的写入不会自动重试。",
            },
            ErrorCategory::ConnectionInterrupted => ErrorInfo {
                code: "connection_interrupted",
                title: "连接中断",
                summary: "连接在操作过程中中断，尚未确认操作结果。",
                next_step:
                    "请检查网络和服务端状态，重连后先核对结果再继续；不要自动重放已发出的写入。",
                default_detail: "连接中断；旧代际回调将被丢弃。",
            },
            ErrorCategory::ServerFailure => ErrorInfo {
                code: "server_failure",
                title: "服务端失败",
                summary: "服务器处理请求时返回失败。",
                next_step: "请查看服务器日志或稍后重试；涉及写入时先核对实际状态。",
                default_detail: "服务端返回失败；敏感请求内容已隐藏。",
            },
            ErrorCategory::UnsupportedCapability => ErrorInfo {
                code: "unsupported_capability",
                title: "能力不支持",
                summary: "当前服务器、协议或版本不支持所需能力。",
                next_step:
                    "请改用受支持的方式，或升级服务器、协议或版本后重试；不会用模拟结果代替。",
                default_detail: "所需能力不受支持；未执行操作。",
            },
            ErrorCategory::OutcomeUnknown => ErrorInfo {
                code: "outcome_unknown",
                title: "结果未知",
                summary: "请求已发出但未收到回执，无法确认操作是否生效。",
                next_step: "请先到目标处核对实际状态；确认前不要重复提交，应用不会自动重发。",
                default_detail: "写入回执丢失；是否生效尚未确认，禁止自动重发。",
            },
        }
    }

    /// Stable machine code.
    pub fn code(self) -> &'static str {
        self.info().code
    }

    /// Short Chinese category title.
    pub fn title(self) -> &'static str {
        self.info().title
    }

    /// Stable summary.
    pub fn summary(self) -> &'static str {
        self.info().summary
    }

    /// Actionable next step.
    pub fn next_step(self) -> &'static str {
        self.info().next_step
    }

    /// Safe default technical detail for the category.
    pub fn default_detail(self) -> &'static str {
        self.info().default_detail
    }

    /// Resolve a stable machine code back to its category.
    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|category| category.code() == code)
    }

    /// Whether a failed request in this category may already have taken effect.
    ///
    /// These categories must be treated as "结果未知" for writes and must never
    /// be retried automatically. All other categories are definite,
    /// non-applied failures and may be retried only after a new explicit user
    /// submission.
    pub fn may_have_applied(self) -> bool {
        matches!(
            self,
            ErrorCategory::Timeout
                | ErrorCategory::ConnectionInterrupted
                | ErrorCategory::ServerFailure
                | ErrorCategory::OutcomeUnknown
        )
    }
}

impl fmt::Display for ErrorCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

// ---------------------------------------------------------------------------
// Redaction and secret scanning
// ---------------------------------------------------------------------------

/// The four surfaces that must share one redaction layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RedactionTarget {
    /// Configuration persisted to disk or shown in an editor.
    Config,
    /// An explicit user export (never includes credential fields).
    Export,
    /// User-facing error text or structured error payloads.
    Error,
    /// Local log lines or structured log records.
    Log,
}

impl RedactionTarget {
    /// Config and export remove sensitive object fields entirely. Error and
    /// log payloads keep the field name and replace its value with a marker.
    pub fn removes_fields(self) -> bool {
        matches!(self, RedactionTarget::Config | RedactionTarget::Export)
    }
}

/// The kind of secret material found by the scanner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecretKind {
    PrivateKey,
    ConnectionString,
    AuthorizationHeader,
    CredentialAssignment,
    BearerToken,
    ApiToken,
}

/// Result of scanning/redacting one piece of text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretScan {
    findings: Vec<SecretKind>,
    sanitized_text: String,
}

impl SecretScan {
    /// Kinds of secret material that were removed. Empty means clean.
    pub fn findings(&self) -> &[SecretKind] {
        &self.findings
    }

    /// True when no supported secret pattern was found.
    pub fn is_clean(&self) -> bool {
        self.findings.is_empty()
    }

    /// The redacted text.
    pub fn sanitized_text(&self) -> &str {
        &self.sanitized_text
    }

    /// Consume the scan and return only the redacted text.
    pub fn into_sanitized_text(self) -> String {
        self.sanitized_text
    }
}

/// Redact secrets from text using the shared M1 redaction mapping.
///
/// Supported shapes include PEM/OpenSSH/PGP private key blocks, PuTTY
/// user-key blocks, connection URIs with userinfo, bare user:password@host
/// forms, Authorization/Proxy-Authorization and Cookie headers,
/// password/passphrase/secret/token/api-key assignments (including JSON, query
/// strings, DSN fields, command-line flags, sshpass -p and Chinese labels),
/// standalone Bearer tokens and common API token shapes.
pub fn sanitize_text(input: &str) -> String {
    scan_for_secrets(input).into_sanitized_text()
}

/// True when the text still contains a supported secret shape.
pub fn contains_secret_material(input: &str) -> bool {
    !scan_for_secrets(input).is_clean()
}

/// Scan text, return the detected kinds and the redacted text in one pass.
///
/// The sanitizer is idempotent: scanning already-sanitized text reports clean
/// and returns it unchanged. Secret redaction is intentionally conservative:
/// treating a harmless field as sensitive is preferred over leaking a secret.
pub fn scan_for_secrets(input: &str) -> SecretScan {
    let mut text = input.to_string();
    let mut findings: Vec<SecretKind> = Vec::new();
    let passes: [(SecretKind, fn(&str, usize) -> Option<RedactMatch>); 9] = [
        (SecretKind::PrivateKey, find_private_key),
        (SecretKind::PrivateKey, find_putty_private_key),
        (SecretKind::ConnectionString, find_connection_uri),
        (SecretKind::ConnectionString, find_bare_userinfo),
        (SecretKind::AuthorizationHeader, find_authorization_header),
        (SecretKind::CredentialAssignment, find_assignment),
        (SecretKind::CredentialAssignment, find_sshpass_password),
        (SecretKind::BearerToken, find_bearer_token),
        (SecretKind::ApiToken, find_known_token),
    ];
    for (kind, finder) in passes {
        let (next, changed) = apply_finder(&text, finder);
        if changed {
            text = next;
            if !findings.contains(&kind) {
                findings.push(kind);
            }
        }
    }
    SecretScan {
        findings,
        sanitized_text: text,
    }
}

/// Redact plain text for a specific surface. All four surfaces use the same
/// redaction rules; structured JSON has additional field handling in
/// sanitize_json_value / sanitize_json_text.
pub fn sanitize_for(target: RedactionTarget, input: &str) -> String {
    match target {
        RedactionTarget::Config
        | RedactionTarget::Export
        | RedactionTarget::Error
        | RedactionTarget::Log => sanitize_text(input),
    }
}

/// Redact a JSON value for a specific surface.
///
/// * Object keys classified as sensitive are removed for Config/Export and
///   replaced with a marker string for Error/Log.
/// * Every non-sensitive string is still passed through sanitize_text, which
///   catches password-bearing connection strings and assignments embedded in
///   otherwise harmless fields.
/// * The input value is never mutated.
pub fn sanitize_json_value(target: RedactionTarget, value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut output = Map::new();
            for (key, child) in map {
                if is_sensitive_key_name(key) {
                    if target.removes_fields() {
                        continue;
                    }
                    output.insert(key.clone(), Value::String(REDACTED.to_string()));
                } else {
                    output.insert(key.clone(), sanitize_json_value(target, child));
                }
            }
            Value::Object(output)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| sanitize_json_value(target, item))
                .collect(),
        ),
        Value::String(text) => Value::String(sanitize_for(target, text)),
        Value::Null | Value::Bool(_) | Value::Number(_) => value.clone(),
    }
}

/// Redact a JSON document for a specific surface. Invalid JSON is treated as
/// plain text and still passed through the text redactor.
pub fn sanitize_json_text(target: RedactionTarget, json: &str) -> String {
    match serde_json::from_str::<Value>(json) {
        Ok(value) => {
            let sanitized = sanitize_json_value(target, &value);
            serde_json::to_string(&sanitized).unwrap_or_else(|_| sanitize_for(target, json))
        }
        Err(_) => sanitize_for(target, json),
    }
}

const CHINESE_SECRET_LABELS: &[&str] = &[
    "私钥口令",
    "密码",
    "口令",
    "私钥",
    "密钥",
    "令牌",
    "验证码",
    "凭据",
];

fn normalize_key(raw: &str) -> String {
    raw.bytes()
        .filter(|byte| byte.is_ascii_alphanumeric())
        .map(|byte| byte.to_ascii_lowercase() as char)
        .collect()
}

fn is_sensitive_key_name(raw: &str) -> bool {
    if CHINESE_SECRET_LABELS
        .iter()
        .any(|label| raw.contains(label))
    {
        return true;
    }
    let key = normalize_key(raw);
    if key.is_empty() {
        return false;
    }
    if matches!(
        key.as_str(),
        "pwd"
            | "pass"
            | "passwd"
            | "passcode"
            | "password"
            | "passphrase"
            | "secret"
            | "token"
            | "auth"
            | "otp"
            | "authorization"
            | "proxyauthorization"
            | "cookie"
            | "setcookie"
            | "credential"
            | "credentials"
            | "privatekey"
            | "apikey"
            | "accesskey"
            | "clientsecret"
            | "bearer"
    ) {
        return true;
    }
    const FRAGMENTS: &[&str] = &[
        "password",
        "passwd",
        "passphrase",
        "secret",
        "privatekey",
        "apikey",
        "accesskey",
        "authkey",
        "secretkey",
        "clientkey",
        "sessionkey",
    ];
    if FRAGMENTS.iter().any(|fragment| key.contains(fragment)) {
        return true;
    }
    key.ends_with("token")
        || key.ends_with("pass")
        || key.ends_with("pwd")
        || key.ends_with("credential")
        || key.ends_with("credentials")
        || key.ends_with("cookie")
        || key.ends_with("authorization")
}

fn is_header_key_name(normalized: &str) -> bool {
    matches!(
        normalized,
        "authorization" | "proxyauthorization" | "cookie" | "setcookie"
    )
}

const REDACTED_QUOTED: &str = "\"[REDACTED]\"";
const REDACTED_QUOTED_SINGLE: &str = "'[REDACTED]'";

struct RedactMatch {
    start: usize,
    end: usize,
    replacement: &'static str,
}

fn apply_finder<F>(input: &str, mut find: F) -> (String, bool)
where
    F: FnMut(&str, usize) -> Option<RedactMatch>,
{
    let mut output = String::with_capacity(input.len());
    let mut cursor = 0usize;
    let mut search = 0usize;
    let mut changed = false;
    while search < input.len() {
        let Some(found) = find(input, search) else {
            break;
        };
        let start = found.start.max(cursor).min(input.len());
        let end = found.end.max(start).min(input.len());
        output.push_str(&input[cursor..start]);
        output.push_str(found.replacement);
        if &input[start..end] != found.replacement {
            changed = true;
        }
        cursor = end;
        search = if end > search { end } else { search + 1 };
    }
    output.push_str(&input[cursor..]);
    (output, changed)
}

fn skip_hspace(bytes: &[u8], mut position: usize) -> usize {
    while position < bytes.len() && matches!(bytes[position], b' ' | b'\t') {
        position += 1;
    }
    position
}

fn is_chinese_colon_at(bytes: &[u8], position: usize) -> bool {
    bytes
        .get(position..)
        .is_some_and(|rest| rest.starts_with("：".as_bytes()))
}

fn quoted_span_end(bytes: &[u8], start: usize) -> Option<usize> {
    let quote = *bytes.get(start)?;
    if quote != b'"' && quote != b'\'' {
        return None;
    }
    let mut position = start + 1;
    while position < bytes.len() {
        if bytes[position] == b'\\' {
            position = (position + 2).min(bytes.len());
            continue;
        }
        if bytes[position] == quote {
            return Some(position + 1);
        }
        position += 1;
    }
    None
}

fn is_unquoted_value_delim(byte: u8) -> bool {
    byte.is_ascii_whitespace()
        || matches!(
            byte,
            b',' | b';' | b'&' | b')' | b']' | b'}' | b'"' | b'\'' | b'<' | b'>' | b'|'
        )
}

fn is_wide_value_delim_at(bytes: &[u8], position: usize) -> bool {
    const WIDE_DELIMS: &[&str] = &[
        "，", "。", "；", "：", "、", "）", "】", "》", "？", "！", "”", "’", "」", "』",
        "\u{3000}",
    ];
    WIDE_DELIMS.iter().any(|delimiter| {
        bytes
            .get(position..)
            .is_some_and(|rest| rest.starts_with(delimiter.as_bytes()))
    })
}

fn redact_value_at(bytes: &[u8], value_start: usize) -> Option<RedactMatch> {
    if value_start >= bytes.len() || matches!(bytes[value_start], b'\r' | b'\n') {
        return None;
    }
    if matches!(bytes[value_start], b'"' | b'\'') {
        let quote = bytes[value_start];
        let replacement = if quote == b'"' {
            REDACTED_QUOTED
        } else {
            REDACTED_QUOTED_SINGLE
        };
        if let Some(end) = quoted_span_end(bytes, value_start) {
            return Some(RedactMatch {
                start: value_start,
                end,
                replacement,
            });
        }
        let mut end = value_start + 1;
        while end < bytes.len() && !matches!(bytes[end], b'\r' | b'\n') {
            end += 1;
        }
        return Some(RedactMatch {
            start: value_start,
            end,
            replacement: REDACTED,
        });
    }
    if bytes[value_start..].starts_with(REDACTED.as_bytes()) {
        return Some(RedactMatch {
            start: value_start,
            end: value_start + REDACTED.len(),
            replacement: REDACTED,
        });
    }
    let mut end = value_start;
    while end < bytes.len()
        && !is_unquoted_value_delim(bytes[end])
        && !is_wide_value_delim_at(bytes, end)
    {
        end += 1;
    }
    if end == value_start {
        return None;
    }
    Some(RedactMatch {
        start: value_start,
        end,
        replacement: REDACTED,
    })
}

struct ParsedAsciiKey {
    normalized: String,
    end: usize,
    flag: bool,
}

fn parse_ascii_key(bytes: &[u8], index: usize) -> Option<ParsedAsciiKey> {
    if index >= bytes.len() {
        return None;
    }
    if index > 0 {
        let previous = bytes[index - 1];
        if previous.is_ascii_alphanumeric() || matches!(previous, b'_' | b'.' | b'-') {
            return None;
        }
    }
    let mut position = index;
    let mut dashes = 0u8;
    while position < bytes.len() && bytes[position] == b'-' && dashes < 2 {
        position += 1;
        dashes += 1;
    }
    if dashes > 0 && !(position < bytes.len() && bytes[position].is_ascii_alphabetic()) {
        return None;
    }
    let key_start = position;
    while position < bytes.len()
        && (bytes[position].is_ascii_alphanumeric()
            || matches!(bytes[position], b'_' | b'.' | b'-'))
    {
        position += 1;
    }
    if position == key_start {
        return None;
    }
    let normalized = normalize_key(std::str::from_utf8(&bytes[key_start..position]).ok()?);
    if normalized.is_empty() {
        return None;
    }
    Some(ParsedAsciiKey {
        normalized,
        end: position,
        flag: dashes > 0,
    })
}

fn find_assignment(input: &str, from: usize) -> Option<RedactMatch> {
    let bytes = input.as_bytes();
    let mut index = from;
    while index < bytes.len() {
        for label in CHINESE_SECRET_LABELS {
            if bytes[index..].starts_with(label.as_bytes()) {
                let mut position = skip_hspace(bytes, index + label.len());
                let has_delimiter = if position < bytes.len()
                    && (bytes[position] == b'=' || bytes[position] == b':')
                {
                    position += 1;
                    true
                } else if is_chinese_colon_at(bytes, position) {
                    position += 3;
                    true
                } else {
                    false
                };
                if has_delimiter {
                    position = skip_hspace(bytes, position);
                    if let Some(found) = redact_value_at(bytes, position) {
                        return Some(found);
                    }
                }
            }
        }
        if let Some(key) = parse_ascii_key(bytes, index) {
            if is_sensitive_key_name(&key.normalized) {
                let after_key = key.end;
                let mut position = skip_hspace(bytes, after_key);
                let had_space = position > after_key;
                let mut had_closing_quote = false;
                if !had_space && position < bytes.len() && matches!(bytes[position], b'"' | b'\'') {
                    // JSON style "password": ...: the quote directly after the key
                    // closes the key, while --passphrase 'value' starts a value.
                    had_closing_quote = true;
                    position += 1;
                    position = skip_hspace(bytes, position);
                }
                let mut value_start: Option<usize> = None;
                if position < bytes.len() && (bytes[position] == b'=' || bytes[position] == b':') {
                    position = skip_hspace(bytes, position + 1);
                    value_start = Some(position);
                } else if is_chinese_colon_at(bytes, position) {
                    position = skip_hspace(bytes, position + 3);
                    value_start = Some(position);
                } else if key.flag
                    && had_space
                    && !had_closing_quote
                    && position < bytes.len()
                    && !bytes[position].is_ascii_whitespace()
                {
                    // --password secret / --token secret style flags.
                    value_start = Some(position);
                }
                if let Some(value_start) = value_start {
                    if let Some(found) = redact_value_at(bytes, value_start) {
                        return Some(found);
                    }
                }
            }
        }
        index += 1;
    }
    None
}

fn is_uri_authority_end(byte: u8) -> bool {
    byte.is_ascii_whitespace()
        || matches!(
            byte,
            b'/' | b'?' | b'#' | b'"' | b'\'' | b'<' | b'>' | 0x60 | b')' | b',' | b';' | b'|'
        )
}

fn find_connection_uri(input: &str, from: usize) -> Option<RedactMatch> {
    let bytes = input.as_bytes();
    let mut index = from;
    while index + 3 <= bytes.len() {
        if &bytes[index..index + 3] == b"://" {
            let mut scheme_start = index;
            while scheme_start > 0
                && (bytes[scheme_start - 1].is_ascii_alphanumeric()
                    || matches!(bytes[scheme_start - 1], b'+' | b'-' | b'.'))
            {
                scheme_start -= 1;
            }
            if scheme_start < index && bytes[scheme_start].is_ascii_alphabetic() {
                let authority_start = index + 3;
                let mut authority_end = authority_start;
                while authority_end < bytes.len() && !is_uri_authority_end(bytes[authority_end]) {
                    authority_end += 1;
                }
                if bytes[authority_start..authority_end].contains(&b'@') {
                    let start = scheme_start.max(from);
                    if start <= index {
                        return Some(RedactMatch {
                            start,
                            end: authority_end,
                            replacement: REDACTED_CONNECTION_STRING,
                        });
                    }
                }
            }
            index += 3;
        } else {
            index += 1;
        }
    }
    None
}

fn is_bare_userinfo_delim(byte: u8) -> bool {
    byte.is_ascii_whitespace()
        || matches!(
            byte,
            b'"' | b'\''
                | 0x60
                | b'('
                | b')'
                | b'<'
                | b'>'
                | b','
                | b';'
                | b'['
                | b']'
                | b'{'
                | b'}'
        )
}

fn find_bare_userinfo(input: &str, from: usize) -> Option<RedactMatch> {
    let bytes = input.as_bytes();
    let mut index = from;
    while index < bytes.len() {
        if bytes[index] == b'@' {
            let mut token_start = index;
            while token_start > 0 && !is_bare_userinfo_delim(bytes[token_start - 1]) {
                token_start -= 1;
            }
            let mut token_end = index + 1;
            while token_end < bytes.len() && !is_bare_userinfo_delim(bytes[token_end]) {
                token_end += 1;
            }
            if bytes[token_start..index].contains(&b':') {
                let start = token_start.max(from);
                if start <= index {
                    return Some(RedactMatch {
                        start,
                        end: token_end,
                        replacement: REDACTED_CONNECTION_STRING,
                    });
                }
            }
            index = token_end;
        } else {
            index += 1;
        }
    }
    None
}

fn find_authorization_header(input: &str, from: usize) -> Option<RedactMatch> {
    let bytes = input.as_bytes();
    let mut index = from;
    while index < bytes.len() {
        if let Some(key) = parse_ascii_key(bytes, index) {
            if is_header_key_name(&key.normalized) {
                let mut position = skip_hspace(bytes, key.end);
                if position < bytes.len() && matches!(bytes[position], b'"' | b'\'') {
                    position += 1;
                    position = skip_hspace(bytes, position);
                }
                if position < bytes.len() && (bytes[position] == b':' || bytes[position] == b'=') {
                    position = skip_hspace(bytes, position + 1);
                    if position < bytes.len() && !matches!(bytes[position], b'\r' | b'\n') {
                        if matches!(bytes[position], b'"' | b'\'') {
                            let quote = bytes[position];
                            let replacement = if quote == b'"' {
                                REDACTED_QUOTED
                            } else {
                                REDACTED_QUOTED_SINGLE
                            };
                            if let Some(end) = quoted_span_end(bytes, position) {
                                return Some(RedactMatch {
                                    start: position,
                                    end,
                                    replacement,
                                });
                            }
                        }
                        let mut end = position;
                        while end < bytes.len()
                            && !matches!(bytes[end], b'\r' | b'\n' | b'"' | b'\'' | b'\\')
                        {
                            // A backslash boundary also stops before a JSON-escaped
                            // newline in a serialized multiline log/error string, so
                            // redacted headers stay idempotent there.
                            end += 1;
                        }
                        while end > position && matches!(bytes[end - 1], b' ' | b'\t') {
                            end -= 1;
                        }
                        if end > position {
                            return Some(RedactMatch {
                                start: position,
                                end,
                                replacement: REDACTED,
                            });
                        }
                    }
                }
            }
        }
        index += 1;
    }
    None
}

fn find_bearer_token(input: &str, from: usize) -> Option<RedactMatch> {
    let bytes = input.as_bytes();
    let mut index = from;
    while index + 6 <= bytes.len() {
        let is_bearer = bytes[index..index + 6].eq_ignore_ascii_case(b"bearer");
        let boundary =
            index == 0 || !(bytes[index - 1].is_ascii_alphanumeric() || bytes[index - 1] == b'_');
        if is_bearer && boundary {
            let after = index + 6;
            if after < bytes.len() && matches!(bytes[after], b' ' | b'\t') {
                let start = skip_hspace(bytes, after);
                if start < bytes.len() && !matches!(bytes[start], b'\r' | b'\n') {
                    let mut end = start;
                    while end < bytes.len()
                        && !(bytes[end].is_ascii_whitespace()
                            || matches!(
                                bytes[end],
                                b'"' | b'\''
                                    | 0x60
                                    | b','
                                    | b';'
                                    | b')'
                                    | b'('
                                    | b'<'
                                    | b'>'
                                    | b'}'
                                    | b'['
                                    | b']'
                            ))
                    {
                        end += 1;
                    }
                    if end > start {
                        return Some(RedactMatch {
                            start,
                            end,
                            replacement: REDACTED,
                        });
                    }
                }
            }
        }
        index += 1;
    }
    None
}

fn is_token_chunk_delim(byte: u8) -> bool {
    byte.is_ascii_whitespace()
        || matches!(
            byte,
            b'"' | b'\''
                | 0x60
                | b','
                | b';'
                | b'('
                | b')'
                | b'['
                | b']'
                | b'{'
                | b'}'
                | b'<'
                | b'>'
        )
}

fn looks_like_api_token(chunk: &str) -> bool {
    let bytes = chunk.as_bytes();
    if bytes.len() < 16 {
        return false;
    }
    for prefix in [
        &b"ghp_"[..],
        &b"gho_"[..],
        &b"ghu_"[..],
        &b"ghs_"[..],
        &b"ghr_"[..],
        &b"github_pat_"[..],
    ] {
        if bytes.len() >= prefix.len() + 20
            && bytes.starts_with(prefix)
            && bytes[prefix.len()..]
                .iter()
                .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
        {
            return true;
        }
    }
    if bytes.len() >= 19
        && bytes.starts_with(b"sk-")
        && bytes[3..]
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return true;
    }
    for prefix in [&b"glpat-"[..], &b"npm_"[..], &b"hf_"[..]] {
        if bytes.len() >= prefix.len() + 20
            && bytes.starts_with(prefix)
            && bytes[prefix.len()..]
                .iter()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        {
            return true;
        }
    }
    for prefix in [
        &b"xoxb-"[..],
        &b"xoxp-"[..],
        &b"xoxa-"[..],
        &b"xoxr-"[..],
        &b"xoxs-"[..],
    ] {
        if bytes.len() >= prefix.len() + 10
            && bytes.starts_with(prefix)
            && bytes[prefix.len()..]
                .iter()
                .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'-')
        {
            return true;
        }
    }
    if bytes.len() == 20
        && (bytes.starts_with(b"AKIA") || bytes.starts_with(b"ASIA"))
        && bytes[4..]
            .iter()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
    {
        return true;
    }
    if bytes.len() >= 30
        && bytes.starts_with(b"AIza")
        && bytes[4..]
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return true;
    }
    for prefix in [
        &b"sk_live_"[..],
        &b"sk_test_"[..],
        &b"rk_live_"[..],
        &b"rk_test_"[..],
    ] {
        if bytes.len() >= prefix.len() + 16
            && bytes.starts_with(prefix)
            && bytes[prefix.len()..]
                .iter()
                .all(|byte| byte.is_ascii_alphanumeric())
        {
            return true;
        }
    }
    if bytes.len() >= 30
        && bytes.starts_with(b"eyJ")
        && bytes.iter().filter(|byte| **byte == b'.').count() == 2
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return true;
    }
    false
}

fn find_known_token(input: &str, from: usize) -> Option<RedactMatch> {
    let bytes = input.as_bytes();
    let mut index = from;
    while index < bytes.len() {
        if is_token_chunk_delim(bytes[index]) {
            index += 1;
            continue;
        }
        let start = index;
        while index < bytes.len() && !is_token_chunk_delim(bytes[index]) {
            index += 1;
        }
        if looks_like_api_token(&input[start..index]) {
            let replacement_start = start.max(from);
            if replacement_start < index {
                return Some(RedactMatch {
                    start: replacement_start,
                    end: index,
                    replacement: REDACTED,
                });
            }
        }
    }
    None
}

fn find_private_key(input: &str, from: usize) -> Option<RedactMatch> {
    let bytes = input.as_bytes();
    let begin_marker = b"-----BEGIN ";
    let end_marker = b"-----END ";
    let mut index = from;
    while index + begin_marker.len() <= bytes.len() {
        if &bytes[index..index + begin_marker.len()] == begin_marker {
            let header_end = bytes[index..]
                .iter()
                .position(|byte| *byte == b'\n')
                .map(|offset| index + offset)
                .unwrap_or(bytes.len());
            let header = &input[index..header_end];
            if header.to_ascii_uppercase().contains("PRIVATE KEY") {
                let after_header = if header_end < bytes.len() {
                    header_end + 1
                } else {
                    header_end
                };
                let mut end = bytes.len();
                let mut cursor = after_header;
                while cursor + end_marker.len() <= bytes.len() {
                    if &bytes[cursor..cursor + end_marker.len()] == end_marker {
                        end = bytes[cursor..]
                            .iter()
                            .position(|byte| *byte == b'\n')
                            .map(|offset| cursor + offset)
                            .unwrap_or(bytes.len());
                        break;
                    }
                    cursor += 1;
                }
                return Some(RedactMatch {
                    start: index,
                    end,
                    replacement: REDACTED_PRIVATE_KEY,
                });
            }
        }
        index += 1;
    }
    None
}

/// Redact a PuTTY-User-Key-File block. The block ends at a blank line; when
/// no blank line is present (or newlines were escaped in a single-line log),
/// redact conservatively through the end of the text.
fn find_putty_private_key(input: &str, from: usize) -> Option<RedactMatch> {
    let bytes = input.as_bytes();
    let marker = b"PuTTY-User-Key-File-";
    let mut index = from;
    while index + marker.len() <= bytes.len() {
        if &bytes[index..index + marker.len()] == marker
            && bytes
                .get(index + marker.len())
                .is_some_and(|byte| byte.is_ascii_digit())
        {
            let mut end = bytes.len();
            let mut cursor = index;
            while let Some(relative) = bytes[cursor..].iter().position(|byte| *byte == b'\n') {
                let newline = cursor + relative;
                let next = newline + 1;
                if next >= bytes.len() {
                    break;
                }
                if bytes[next] == b'\n'
                    || (bytes[next] == b'\r' && next + 1 < bytes.len() && bytes[next + 1] == b'\n')
                {
                    end = next;
                    break;
                }
                cursor = next;
            }
            return Some(RedactMatch {
                start: index,
                end,
                replacement: REDACTED_PRIVATE_KEY,
            });
        }
        index += 1;
    }
    None
}

/// Redact the password argument of a command-line sshpass invocation such as
/// sshpass -p secret or sshpass -psecret. Only the password token is replaced;
/// the command and surrounding log context remain readable.
fn find_sshpass_password(input: &str, from: usize) -> Option<RedactMatch> {
    let bytes = input.as_bytes();
    let word = b"sshpass";
    let mut index = from;
    while index + word.len() <= bytes.len() {
        if bytes[index..index + word.len()].eq_ignore_ascii_case(word) {
            let boundary_before = index == 0
                || !(bytes[index - 1].is_ascii_alphanumeric()
                    || bytes[index - 1] == b'_'
                    || bytes[index - 1] == b'-');
            let after = index + word.len();
            let boundary_after = after >= bytes.len()
                || !(bytes[after].is_ascii_alphanumeric()
                    || bytes[after] == b'_'
                    || bytes[after] == b'-');
            if boundary_before && boundary_after {
                let position = skip_hspace(bytes, after);
                if position + 1 < bytes.len()
                    && bytes[position] == b'-'
                    && matches!(bytes[position + 1], b'p' | b'P')
                {
                    let mut value_start = position + 2;
                    if value_start < bytes.len() && matches!(bytes[value_start], b' ' | b'\t') {
                        value_start = skip_hspace(bytes, value_start);
                    }
                    if value_start < bytes.len() && !matches!(bytes[value_start], b'\r' | b'\n') {
                        if let Some(found) = redact_value_at(bytes, value_start) {
                            return Some(found);
                        }
                    }
                }
            }
        }
        index += 1;
    }
    None
}

// ---------------------------------------------------------------------------
// Classified error value and safe presentation
// ---------------------------------------------------------------------------

/// One classified error. Construction always applies the shared redaction layer
/// to the technical detail and operation id; the summary and next step are
/// fixed by the category so every surface shows the same guidance.
///
/// Serialization always contains the sanitized technical detail. The UI-facing
/// ErrorPresentation only exposes it when expanded. Deserialization re-applies
/// sanitization and restores the canonical summary/next step, so hand-edited or
/// older JSON cannot reintroduce secrets or parallel hint text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AppError {
    category: ErrorCategory,
    title: String,
    summary: String,
    next_step: String,
    technical_detail: String,
    detail_expanded: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    operation_id: Option<String>,
}

/// Alias kept for call sites that prefer the report-oriented name.
pub type ErrorReport = AppError;

#[derive(Deserialize)]
struct AppErrorWire {
    category: ErrorCategory,
    #[serde(default)]
    technical_detail: String,
    #[serde(default)]
    detail_expanded: bool,
    #[serde(default)]
    operation_id: Option<String>,
}

impl<'de> Deserialize<'de> for AppError {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let wire = AppErrorWire::deserialize(deserializer)?;
        let mut error = AppError::new(wire.category, wire.technical_detail);
        error.detail_expanded = wire.detail_expanded;
        if let Some(operation_id) = wire.operation_id {
            let operation_id = sanitize_text(&operation_id);
            if !operation_id.trim().is_empty() {
                error.operation_id = Some(operation_id);
            }
        }
        Ok(error)
    }
}

/// Safe, already redacted error information for presentation. technical_detail
/// is present only when the caller explicitly expands the detail section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorPresentation {
    pub category: ErrorCategory,
    pub title: String,
    pub summary: String,
    pub next_step: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub technical_detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation_id: Option<String>,
}

impl AppError {
    /// Build a classified error. Empty detail is replaced with the category's
    /// safe default detail; non-empty detail always passes through sanitize_text.
    pub fn new(category: ErrorCategory, technical_detail: impl Into<String>) -> Self {
        let raw_detail = technical_detail.into();
        let technical_detail = if raw_detail.trim().is_empty() {
            category.default_detail().to_string()
        } else {
            sanitize_text(&raw_detail)
        };
        Self {
            category,
            title: category.title().to_string(),
            summary: category.summary().to_string(),
            next_step: category.next_step().to_string(),
            technical_detail,
            detail_expanded: false,
            operation_id: None,
        }
    }

    /// Attach a related OperationId, redacting it defensively as well.
    pub fn with_operation_id(mut self, operation_id: impl Into<String>) -> Self {
        let value = sanitize_text(&operation_id.into());
        if !value.trim().is_empty() {
            self.operation_id = Some(value);
        }
        self
    }

    /// Expand or collapse the technical detail section for presentation.
    pub fn set_detail_expanded(&mut self, expanded: bool) {
        self.detail_expanded = expanded;
    }

    /// Category used for machine routing and stable mapping.
    pub fn category(&self) -> ErrorCategory {
        self.category
    }

    /// Short Chinese category title.
    pub fn title(&self) -> &str {
        &self.title
    }

    /// Stable summary of what happened.
    pub fn summary(&self) -> &str {
        &self.summary
    }

    /// Actionable next step.
    pub fn next_step(&self) -> &str {
        &self.next_step
    }

    /// Sanitized technical detail. Safe to log or serialize; still hidden from
    /// the default presentation until the user expands it.
    pub fn technical_detail(&self) -> &str {
        &self.technical_detail
    }

    /// Whether the detail section is currently expanded in presentation.
    pub fn detail_expanded(&self) -> bool {
        self.detail_expanded
    }

    /// Related OperationId when the error belongs to a specific operation.
    pub fn operation_id(&self) -> Option<&str> {
        self.operation_id.as_deref()
    }

    /// Presentation honoring the current expanded/collapsed state.
    pub fn presentation(&self) -> ErrorPresentation {
        self.presentation_with_detail(self.detail_expanded)
    }

    /// Presentation with an explicit expand choice (for example while the user
    /// toggles the detail section). The detail is always pre-sanitized.
    pub fn presentation_with_detail(&self, expanded: bool) -> ErrorPresentation {
        ErrorPresentation {
            category: self.category,
            title: self.title.clone(),
            summary: self.summary.clone(),
            next_step: self.next_step.clone(),
            technical_detail: if expanded {
                Some(self.technical_detail.clone())
            } else {
                None
            },
            operation_id: self.operation_id.clone(),
        }
    }
}

impl From<ErrorCategory> for AppError {
    fn from(category: ErrorCategory) -> Self {
        AppError::new(category, "")
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.summary, self.next_step)
    }
}

impl std::error::Error for AppError {}

// ---------------------------------------------------------------------------
// Dangerous confirmations
// ---------------------------------------------------------------------------

/// The immutable binding a dangerous confirmation was opened against.
///
/// action and target identify what is being confirmed; generation identifies
/// one concrete connection lifetime and version identifies the exact resource
/// revision (or a monotonically increasing local revision).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ConfirmBinding {
    pub action: String,
    pub target: String,
    pub generation: ConnectionGeneration,
    pub version: u64,
}

impl ConfirmBinding {
    pub fn new(
        action: impl Into<String>,
        target: impl Into<String>,
        generation: ConnectionGeneration,
        version: u64,
    ) -> Self {
        Self {
            action: action.into(),
            target: target.into(),
            generation,
            version,
        }
    }

    /// Returns the first bound field that differs from current, if any.
    pub fn changed_field(&self, current: &ConfirmBinding) -> Option<ConfirmField> {
        if self.action != current.action {
            Some(ConfirmField::Action)
        } else if self.target != current.target {
            Some(ConfirmField::Target)
        } else if self.generation != current.generation {
            Some(ConfirmField::Generation)
        } else if self.version != current.version {
            Some(ConfirmField::Version)
        } else {
            None
        }
    }
}

/// A bound field that can invalidate a confirmation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfirmField {
    Action,
    Target,
    Generation,
    Version,
}

impl ConfirmField {
    /// Human-facing field name.
    pub fn label(self) -> &'static str {
        match self {
            ConfirmField::Action => "操作",
            ConfirmField::Target => "目标",
            ConfirmField::Generation => "连接代际",
            ConfirmField::Version => "版本",
        }
    }
}

impl fmt::Display for ConfirmField {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Why a confirmation token could not be validated or consumed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmationError {
    /// The token did not come from this gate or its id/binding was altered.
    UnknownToken,
    /// A bound field changed; this call detected the change and revoked the
    /// token permanently.
    BindingChanged(ConfirmField),
    /// The token was already revoked by an earlier detected change.
    Invalidated(ConfirmField),
    /// The confirmation was already consumed and cannot execute twice.
    AlreadyUsed,
    /// The user cancelled this confirmation.
    Cancelled,
}

impl fmt::Display for ConfirmationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfirmationError::UnknownToken => f.write_str("确认令牌不存在或不属于当前确认窗口。"),
            ConfirmationError::BindingChanged(field) => {
                write!(
                    f,
                    "确认已失效：{}在确认打开后发生变化，请重新核对后再发起。",
                    field
                )
            }
            ConfirmationError::Invalidated(field) => {
                write!(f, "确认令牌已永久失效：{}曾在确认打开后发生变化。", field)
            }
            ConfirmationError::AlreadyUsed => f.write_str("该确认已经提交，不能再次执行。"),
            ConfirmationError::Cancelled => f.write_str("该确认已被用户取消。"),
        }
    }
}

impl std::error::Error for ConfirmationError {}

/// A one-shot dangerous-confirmation token. Fields are private so it can only
/// be created by ConfirmationGate; it deliberately does not implement
/// Serialize/Deserialize, preventing a serialized confirmation from being
/// forged or replayed after a restart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmToken {
    id: u64,
    binding: ConfirmBinding,
}

impl ConfirmToken {
    /// Opaque token id, useful for correlation and tests.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// The binding this token was opened against.
    pub fn binding(&self) -> &ConfirmBinding {
        &self.binding
    }
}

/// Proof that a confirmation was valid at consume time and has now been consumed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmationReceipt {
    token_id: u64,
    binding: ConfirmBinding,
}

impl ConfirmationReceipt {
    pub fn token_id(&self) -> u64 {
        self.token_id
    }

    pub fn binding(&self) -> &ConfirmBinding {
        &self.binding
    }
}

#[derive(Debug, Clone)]
enum TokenState {
    Open,
    Consumed,
    Cancelled,
    Stale(ConfirmField),
}

#[derive(Debug, Clone)]
struct TokenEntry {
    binding: ConfirmBinding,
    state: TokenState,
}

/// Owns open, consumed, cancelled and revoked confirmation tokens.
///
/// A token opened for an old target/generation/version becomes permanently
/// invalid as soon as a check observes any bound change. Reverting the value
/// later does not revive it. Consumption is one-shot, so a confirmation cannot
/// execute the same dangerous action twice.
#[derive(Debug, Default)]
pub struct ConfirmationGate {
    next_token_id: u64,
    tokens: HashMap<u64, TokenEntry>,
}

impl ConfirmationGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// Open a confirmation bound to the supplied action, target, generation and
    /// version. The caller must re-check against the current binding before
    /// consuming, and must call consume only once for the requested action.
    pub fn open(
        &mut self,
        action: impl Into<String>,
        target: impl Into<String>,
        generation: ConnectionGeneration,
        version: u64,
    ) -> ConfirmToken {
        self.next_token_id = self.next_token_id.wrapping_add(1);
        if self.next_token_id == 0 {
            self.next_token_id = 1;
        }
        let binding = ConfirmBinding::new(action, target, generation, version);
        let id = self.next_token_id;
        self.tokens.insert(
            id,
            TokenEntry {
                binding: binding.clone(),
                state: TokenState::Open,
            },
        );
        ConfirmToken { id, binding }
    }

    /// Validate a token against the current binding without consuming it.
    ///
    /// A mismatch revokes the token permanently and returns BindingChanged.
    /// Subsequent checks return Invalidated even if the values match the
    /// original binding again.
    pub fn validate(
        &mut self,
        token: &ConfirmToken,
        current: &ConfirmBinding,
    ) -> Result<(), ConfirmationError> {
        self.check(token, current)
    }

    fn check(
        &mut self,
        token: &ConfirmToken,
        current: &ConfirmBinding,
    ) -> Result<(), ConfirmationError> {
        let Some(entry) = self.tokens.get_mut(&token.id) else {
            return Err(ConfirmationError::UnknownToken);
        };
        if entry.binding != token.binding {
            return Err(ConfirmationError::UnknownToken);
        }
        match &entry.state {
            TokenState::Open => {
                if let Some(field) = entry.binding.changed_field(current) {
                    entry.state = TokenState::Stale(field);
                    Err(ConfirmationError::BindingChanged(field))
                } else {
                    Ok(())
                }
            }
            TokenState::Consumed => Err(ConfirmationError::AlreadyUsed),
            TokenState::Cancelled => Err(ConfirmationError::Cancelled),
            TokenState::Stale(field) => Err(ConfirmationError::Invalidated(*field)),
        }
    }

    /// Validate against the current binding and, only if still valid, consume
    /// the token. On any error nothing is executed and the token state is not
    /// turned into a success.
    pub fn consume(
        &mut self,
        token: &ConfirmToken,
        current: &ConfirmBinding,
    ) -> Result<ConfirmationReceipt, ConfirmationError> {
        self.check(token, current)?;
        let Some(entry) = self.tokens.get_mut(&token.id) else {
            return Err(ConfirmationError::UnknownToken);
        };
        entry.state = TokenState::Consumed;
        Ok(ConfirmationReceipt {
            token_id: token.id,
            binding: entry.binding.clone(),
        })
    }

    /// Cancel exactly this token. Returns true only when it was open. A
    /// cancelled token cannot be consumed and no other token is affected.
    pub fn cancel(&mut self, token: &ConfirmToken) -> bool {
        if let Some(entry) = self.tokens.get_mut(&token.id) {
            if entry.binding != token.binding {
                return false;
            }
            if matches!(entry.state, TokenState::Open) {
                entry.state = TokenState::Cancelled;
                return true;
            }
        }
        false
    }

    /// Whether the token is currently open (not consumed, cancelled or stale).
    pub fn is_open(&self, token: &ConfirmToken) -> bool {
        self.tokens.get(&token.id).is_some_and(|entry| {
            entry.binding == token.binding && matches!(entry.state, TokenState::Open)
        })
    }

    /// Number of currently open confirmations.
    pub fn active_count(&self) -> usize {
        self.tokens
            .values()
            .filter(|entry| matches!(entry.state, TokenState::Open))
            .count()
    }
}

// ---------------------------------------------------------------------------
// Operation ids, duplicate submission and cancel scope
// ---------------------------------------------------------------------------

// OperationId and ConnectionGeneration are the shared strong ids from
// crate::m1::ids; the safety model adds no parallel id types.

/// Public state snapshot of one operation tracked by SubmissionGate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperationState {
    /// The operation was accepted and has not settled.
    Running { past_cancel_boundary: bool },
    /// The operation is confirmed successful.
    Succeeded,
    /// The operation definitely failed without taking effect. A new explicit
    /// submission may be started for the same binding.
    Failed { category: ErrorCategory },
    /// A write may have taken effect; it must be reconciled before resubmitting.
    Unknown,
    /// The operation was cancelled before its irrevocable boundary.
    Cancelled,
}

impl OperationState {
    pub fn is_running(&self) -> bool {
        matches!(self, OperationState::Running { .. })
    }

    pub fn is_finished(&self) -> bool {
        !self.is_running()
    }
}

/// Result of trying to start a submission for a ConfirmBinding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubmissionDecision {
    /// A new OperationId was created; execute the save/action for this id once.
    Started(OperationId),
    /// An identical submission is already running; do not execute again.
    AlreadyInFlight(OperationId),
    /// The binding already succeeded; do not save or execute again.
    AlreadySucceeded(OperationId),
    /// The binding's last attempt has an unknown outcome; reconcile first.
    OutcomeUnknown(OperationId),
}

impl SubmissionDecision {
    /// The OperationId involved, whether newly started or already tracked.
    pub fn operation_id(&self) -> &OperationId {
        match self {
            SubmissionDecision::Started(id)
            | SubmissionDecision::AlreadyInFlight(id)
            | SubmissionDecision::AlreadySucceeded(id)
            | SubmissionDecision::OutcomeUnknown(id) => id,
        }
    }

    /// True only for a freshly started operation.
    pub fn is_started(&self) -> bool {
        matches!(self, SubmissionDecision::Started(_))
    }
}

/// Errors from settling or reconciling an OperationId.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationError {
    UnknownOperation,
    AlreadyFinished,
    NotAwaitingReconciliation,
}

impl fmt::Display for OperationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OperationError::UnknownOperation => f.write_str("找不到该 OperationId。"),
            OperationError::AlreadyFinished => f.write_str("该 OperationId 已经结束。"),
            OperationError::NotAwaitingReconciliation => {
                f.write_str("该 OperationId 不在等待核对的结果未知状态。")
            }
        }
    }
}

impl std::error::Error for OperationError {}

/// Result of cancel(id). Only the addressed OperationId can be affected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelOutcome {
    /// Cancelled before the irrevocable boundary; it will not execute.
    Cancelled,
    /// Past the irrevocable boundary; the operation is still running and the
    /// UI must wait for the real result instead of pretending it was undone.
    AwaitingResult,
    /// The operation had already succeeded, failed, become unknown or been
    /// cancelled earlier.
    AlreadyFinished,
    /// No operation with this id exists in this gate.
    UnknownOperation,
}

/// User's explicit reconciliation of an outcome-unknown write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnknownResolution {
    /// The user checked the target and confirmed the write took effect.
    ConfirmedApplied,
    /// The user checked the target and confirmed the write did not take effect.
    ConfirmedNotApplied,
}

#[derive(Debug, Clone)]
struct OperationRecord {
    state: OperationState,
}

/// Model-level duplicate-submission guard and cancel registry.
///
/// A ConfirmBinding (action + target + generation + version) identifies one
/// logical submission. Repeated begin calls while running or after success
/// return the existing OperationId and never create a second operation. Writes
/// that might have taken effect become Unknown and block resubmission until an
/// explicit reconciliation. cancel only changes the addressed OperationId.
#[derive(Debug, Default)]
pub struct SubmissionGate {
    by_binding: HashMap<ConfirmBinding, OperationId>,
    operations: HashMap<OperationId, OperationRecord>,
}

impl SubmissionGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// Attempt to start the submission for a binding. Callers must perform the
    /// actual save or action only when this returns Started(id).
    pub fn begin(&mut self, binding: &ConfirmBinding) -> SubmissionDecision {
        if let Some(existing_id) = self.by_binding.get(binding).cloned() {
            if let Some(record) = self.operations.get(&existing_id) {
                match &record.state {
                    OperationState::Running { .. } => {
                        return SubmissionDecision::AlreadyInFlight(existing_id);
                    }
                    OperationState::Succeeded => {
                        return SubmissionDecision::AlreadySucceeded(existing_id);
                    }
                    OperationState::Unknown => {
                        return SubmissionDecision::OutcomeUnknown(existing_id);
                    }
                    OperationState::Failed { .. } | OperationState::Cancelled => {}
                }
            }
        }
        let id = OperationId::generate();
        self.operations.insert(
            id.clone(),
            OperationRecord {
                state: OperationState::Running {
                    past_cancel_boundary: false,
                },
            },
        );
        self.by_binding.insert(binding.clone(), id.clone());
        SubmissionDecision::Started(id)
    }

    /// Mark the operation succeeded. Only a running operation can settle.
    pub fn settle_success(&mut self, id: &OperationId) -> Result<(), OperationError> {
        let record = self
            .operations
            .get_mut(id)
            .ok_or(OperationError::UnknownOperation)?;
        match record.state {
            OperationState::Running { .. } => {
                record.state = OperationState::Succeeded;
                Ok(())
            }
            _ => Err(OperationError::AlreadyFinished),
        }
    }

    /// Record a classified failure. A category whose request may have taken
    /// effect transitions to Unknown (never Failed) so it can never be
    /// retried automatically. Definite non-applied failures become Failed and
    /// allow a new explicit submission.
    pub fn settle_failure(
        &mut self,
        id: &OperationId,
        category: ErrorCategory,
    ) -> Result<(), OperationError> {
        let record = self
            .operations
            .get_mut(id)
            .ok_or(OperationError::UnknownOperation)?;
        match record.state {
            OperationState::Running { .. } => {
                record.state = if category.may_have_applied() {
                    OperationState::Unknown
                } else {
                    OperationState::Failed { category }
                };
                Ok(())
            }
            _ => Err(OperationError::AlreadyFinished),
        }
    }

    /// Record that this operation has crossed its irrevocable boundary (for
    /// example the server has accepted a write). From then on cancel returns
    /// AwaitingResult and the operation keeps running.
    pub fn mark_past_cancel_boundary(&mut self, id: &OperationId) -> Result<(), OperationError> {
        let record = self
            .operations
            .get_mut(id)
            .ok_or(OperationError::UnknownOperation)?;
        match &mut record.state {
            OperationState::Running {
                past_cancel_boundary,
            } => {
                *past_cancel_boundary = true;
                Ok(())
            }
            _ => Err(OperationError::AlreadyFinished),
        }
    }

    /// Cancel exactly the addressed OperationId. Other operations are not
    /// changed. Past the irrevocable boundary this reports AwaitingResult and
    /// leaves the operation running; it never fakes a rollback.
    pub fn cancel(&mut self, id: &OperationId) -> CancelOutcome {
        let Some(record) = self.operations.get_mut(id) else {
            return CancelOutcome::UnknownOperation;
        };
        let boundary = match &record.state {
            OperationState::Running {
                past_cancel_boundary,
            } => Some(*past_cancel_boundary),
            _ => None,
        };
        match boundary {
            None => CancelOutcome::AlreadyFinished,
            Some(true) => CancelOutcome::AwaitingResult,
            Some(false) => {
                record.state = OperationState::Cancelled;
                CancelOutcome::Cancelled
            }
        }
    }

    /// Explicitly reconcile an Unknown outcome after the user checked the real
    /// target. ConfirmedApplied becomes Succeeded; ConfirmedNotApplied becomes
    /// Failed, after which a new explicit submission may be started.
    pub fn resolve_unknown(
        &mut self,
        id: &OperationId,
        resolution: UnknownResolution,
    ) -> Result<(), OperationError> {
        let record = self
            .operations
            .get_mut(id)
            .ok_or(OperationError::UnknownOperation)?;
        if !matches!(record.state, OperationState::Unknown) {
            return Err(OperationError::NotAwaitingReconciliation);
        }
        record.state = match resolution {
            UnknownResolution::ConfirmedApplied => OperationState::Succeeded,
            UnknownResolution::ConfirmedNotApplied => OperationState::Failed {
                category: ErrorCategory::OutcomeUnknown,
            },
        };
        Ok(())
    }

    /// Current state for an OperationId.
    pub fn state(&self, id: &OperationId) -> Option<OperationState> {
        self.operations.get(id).map(|record| record.state.clone())
    }

    /// Current state for a binding, if it has been started before.
    pub fn state_for(&self, binding: &ConfirmBinding) -> Option<OperationState> {
        let id = self.by_binding.get(binding)?;
        self.operations.get(id).map(|record| record.state.clone())
    }

    /// OperationId currently associated with a binding.
    pub fn operation_id_for(&self, binding: &ConfirmBinding) -> Option<&OperationId> {
        self.by_binding.get(binding)
    }

    /// Whether the addressed OperationId is still running.
    pub fn is_running(&self, id: &OperationId) -> bool {
        self.state(id).is_some_and(|state| state.is_running())
    }
}

// ---------------------------------------------------------------------------
// Dialog buttons, focus and focus restoration
// ---------------------------------------------------------------------------

/// A visible or hidden button/action model.
///
/// A visible enabled button must have a non-empty action id. A visible disabled
/// button must carry a non-empty reason the user can read. Hidden buttons are
/// ignored by validation and focus selection. Dangerous buttons can execute,
/// but are never chosen as the initial focus.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ButtonModel {
    pub id: String,
    pub label: String,
    pub action: Option<String>,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
    pub dangerous: bool,
    pub visible: bool,
}

impl ButtonModel {
    /// A visible, enabled button backed by a real action id.
    pub fn enabled(
        id: impl Into<String>,
        label: impl Into<String>,
        action: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            action: Some(action.into()),
            enabled: true,
            disabled_reason: None,
            dangerous: false,
            visible: true,
        }
    }

    /// A visible, disabled button with an explicit user-facing reason.
    pub fn disabled(
        id: impl Into<String>,
        label: impl Into<String>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            action: None,
            enabled: false,
            disabled_reason: Some(reason.into()),
            dangerous: false,
            visible: true,
        }
    }

    pub fn dangerous(mut self) -> Self {
        self.dangerous = true;
        self
    }

    pub fn hidden(mut self) -> Self {
        self.visible = false;
        self
    }
}

/// Validation problems that would create a fake or unexplained button.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ButtonIssue {
    /// Visible button has an empty label.
    MissingLabel(usize),
    /// Visible enabled button has no real executable action.
    FakeButton(usize),
    /// Visible disabled button has no reason the user can read.
    DisabledWithoutReason(usize),
}

impl fmt::Display for ButtonIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ButtonIssue::MissingLabel(index) => write!(f, "第 {index} 个可见按钮缺少标签。"),
            ButtonIssue::FakeButton(index) => {
                write!(f, "第 {index} 个可见按钮没有真实动作，不能显示为可用。")
            }
            ButtonIssue::DisabledWithoutReason(index) => {
                write!(f, "第 {index} 个可见按钮被禁用但没有说明原因。")
            }
        }
    }
}

impl std::error::Error for ButtonIssue {}

fn non_blank(value: Option<&str>) -> bool {
    value.is_some_and(|text| !text.trim().is_empty())
}

/// Validate all visible buttons. Hidden buttons are ignored. Every visible
/// button must either execute a real action or be disabled with a clear reason.
pub fn validate_visible_buttons(buttons: &[ButtonModel]) -> Vec<ButtonIssue> {
    let mut issues = Vec::new();
    for (index, button) in buttons.iter().enumerate() {
        if !button.visible {
            continue;
        }
        if button.label.trim().is_empty() {
            issues.push(ButtonIssue::MissingLabel(index));
        }
        if button.enabled {
            if !non_blank(button.action.as_deref()) {
                issues.push(ButtonIssue::FakeButton(index));
            }
        } else if !non_blank(button.disabled_reason.as_deref()) {
            issues.push(ButtonIssue::DisabledWithoutReason(index));
        }
    }
    issues
}

/// What selecting/cancelling a dialog button produced in the model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DialogOutcome {
    /// Esc/cancel: no action or write is produced.
    Cancelled,
    /// A real action id; the caller is responsible for executing it once.
    Action(String),
    /// The button is disabled; the string is the user-facing reason.
    Blocked(String),
    /// No visible button with that id exists.
    Unavailable,
}

/// A modal dialog's buttons. Opening is performed through FocusModel so initial
/// focus selection and restoration are always paired.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DialogModel {
    pub title: String,
    pub buttons: Vec<ButtonModel>,
}

impl DialogModel {
    pub fn new(title: impl Into<String>, buttons: Vec<ButtonModel>) -> Self {
        Self {
            title: title.into(),
            buttons,
        }
    }

    /// Validate that no visible fake or unexplained button is exposed.
    pub fn validate(&self) -> Result<(), Vec<ButtonIssue>> {
        let issues = validate_visible_buttons(&self.buttons);
        if issues.is_empty() {
            Ok(())
        } else {
            Err(issues)
        }
    }

    /// Initial safe focus: the first visible, enabled, non-dangerous button
    /// with a real action. Returns None when no safe button exists; dangerous
    /// buttons are never returned.
    pub fn initial_focus(&self) -> Option<&str> {
        self.buttons
            .iter()
            .find(|button| {
                button.visible
                    && button.enabled
                    && !button.dangerous
                    && !button.id.trim().is_empty()
                    && non_blank(button.action.as_deref())
            })
            .map(|button| button.id.as_str())
    }

    /// Esc/cancel: close the dialog, restore the previous focus, and produce no
    /// action or write.
    pub fn cancel(&self, focus: &mut FocusModel) -> DialogOutcome {
        focus.close_dialog();
        DialogOutcome::Cancelled
    }

    /// Explicitly activate a visible button. Disabled buttons return Blocked
    /// with their reason and leave the dialog open. An enabled button with a
    /// real action closes the dialog, restores focus and returns the action id
    /// for the caller to execute exactly once.
    pub fn activate(&self, button_id: &str, focus: &mut FocusModel) -> DialogOutcome {
        if focus.dialog_depth() == 0 {
            return DialogOutcome::Unavailable;
        }
        let Some(button) = self
            .buttons
            .iter()
            .find(|button| button.visible && button.id == button_id)
        else {
            return DialogOutcome::Unavailable;
        };
        if !button.enabled {
            return DialogOutcome::Blocked(
                button
                    .disabled_reason
                    .clone()
                    .filter(|reason| !reason.trim().is_empty())
                    .unwrap_or_else(|| "按钮已禁用。".to_string()),
            );
        }
        match button.action.as_deref().map(str::trim) {
            Some(action) if !action.is_empty() => {
                focus.close_dialog();
                DialogOutcome::Action(action.to_string())
            }
            _ => DialogOutcome::Blocked("按钮没有可执行动作。".to_string()),
        }
    }
}

/// Focus state that records the previously focused widget for each open dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FocusModel {
    current: String,
    stack: Vec<String>,
}

impl FocusModel {
    pub fn new(initial: impl Into<String>) -> Self {
        Self {
            current: initial.into(),
            stack: Vec::new(),
        }
    }

    pub fn current(&self) -> &str {
        &self.current
    }

    /// Move focus explicitly (tab, click, keyboard navigation).
    pub fn focus(&mut self, target: impl Into<String>) {
        self.current = target.into();
    }

    /// Validate and open a dialog. The previous focus is saved, then focus
    /// moves to the safe initial button or a dialog container id when no safe
    /// button exists. Dangerous buttons are never the initial focus.
    pub fn open_dialog(&mut self, dialog: &DialogModel) -> Result<(), Vec<ButtonIssue>> {
        dialog.validate()?;
        let next = match dialog.initial_focus() {
            Some(id) => id.to_string(),
            None => {
                let title = dialog.title.trim();
                if title.is_empty() {
                    "dialog".to_string()
                } else {
                    format!("dialog:{title}")
                }
            }
        };
        let previous = std::mem::replace(&mut self.current, next);
        self.stack.push(previous);
        Ok(())
    }

    /// Close the topmost dialog and restore the focus captured when it opened.
    pub fn close_dialog(&mut self) -> bool {
        match self.stack.pop() {
            Some(previous) => {
                self.current = previous;
                true
            }
            None => false,
        }
    }

    /// Number of nested open dialogs.
    pub fn dialog_depth(&self) -> usize {
        self.stack.len()
    }
}

// ---------------------------------------------------------------------------
// Privacy defaults and credential fallback policy
// ---------------------------------------------------------------------------

/// Telemetry is off by default.
pub const DEFAULT_TELEMETRY_ENABLED: bool = false;
/// Login/account is not required by default (local-first product).
pub const DEFAULT_LOGIN_REQUIRED: bool = false;
/// No third-party data sharing by default.
pub const DEFAULT_THIRD_PARTY_DATA_SHARING: bool = false;

/// Local-first privacy defaults for M1. No component may enable any of these
/// without a later explicit, separately reviewed user choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivacyDefaults {
    pub telemetry_enabled: bool,
    pub login_required: bool,
    pub third_party_data_sharing: bool,
}

impl Default for PrivacyDefaults {
    fn default() -> Self {
        Self {
            telemetry_enabled: DEFAULT_TELEMETRY_ENABLED,
            login_required: DEFAULT_LOGIN_REQUIRED,
            third_party_data_sharing: DEFAULT_THIRD_PARTY_DATA_SHARING,
        }
    }
}

impl PrivacyDefaults {
    /// True only when telemetry, login and third-party sharing are all off.
    pub fn is_private_by_default(&self) -> bool {
        !self.telemetry_enabled && !self.login_required && !self.third_party_data_sharing
    }
}

/// Where a credential may be kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialRetention {
    /// Saved only in the OS credential store after successful authentication.
    SystemCredentialStore,
    /// Kept in memory for this session only; never written to disk.
    ThisSessionOnly,
}

/// Result of applying the credential fallback policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialSavePolicy {
    /// True only when an OS credential store is available and the user
    /// explicitly asked to save after successful authentication.
    pub persist_to_system_store: bool,
    pub retention: CredentialRetention,
    /// User-facing notice that states plainly whether this secret is saved.
    pub notice: String,
}

/// Decide whether a credential can be saved. When the OS credential store is
/// unavailable, even an explicit save request never falls back to plaintext
/// configuration; the notice must tell the user the credential is for this
/// session only and will not be saved.
pub fn credential_save_policy(
    system_store_available: bool,
    user_requested_save: bool,
) -> CredentialSavePolicy {
    if !system_store_available {
        CredentialSavePolicy {
            persist_to_system_store: false,
            retention: CredentialRetention::ThisSessionOnly,
            notice: "系统凭据库不可用：凭据仅本次使用，不会保存到磁盘或以明文保存。".to_string(),
        }
    } else if user_requested_save {
        CredentialSavePolicy {
            persist_to_system_store: true,
            retention: CredentialRetention::SystemCredentialStore,
            notice: "认证成功后将凭据保存到系统凭据库；不会写入配置、导出或日志。".to_string(),
        }
    } else {
        CredentialSavePolicy {
            persist_to_system_store: false,
            retention: CredentialRetention::ThisSessionOnly,
            notice: "仅本次使用：不会保存凭据，也不会写入配置、导出或日志。".to_string(),
        }
    }
}
