//! B04c SFTP file operations and safe text editor backend.
//!
//! All operations use the SAME authenticated transport/SFTP subsystem as
//! browsing and transfers. Save-in-place is only attempted when the server
//! advertised posix-rename; otherwise the caller must Save As. Replaced files
//! are written to an exclusive sibling temp, verified and permission-preserved
//! before an atomic POSIX rename. Source bytes are never deleted first.

use crate::ssh::{map_sftp_client_error, sftp_list_directory, SftpEntryKind, SshEvent};
use russh_sftp::client::error::Error as SftpClientError;
use russh_sftp::client::rawsession::RawSftpSession;
use russh_sftp::protocol::{FileAttributes, OpenFlags, StatusCode};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::mpsc;

pub const MAX_EDIT_BYTES: usize = 2 * 1024 * 1024;
const CHUNK_SIZE: usize = 32 * 1024;
const MAX_DELETE_DEPTH: usize = 32;
const MAX_DELETE_ENTRIES: usize = 10_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteTextSnapshot {
    pub path: String,
    pub size: u64,
    pub modified: Option<u32>,
    pub permissions: Option<u32>,
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    pub sha256: String,
}

impl RemoteTextSnapshot {
    pub fn same_content(&self, other: &RemoteTextSnapshot) -> bool {
        self.size == other.size && self.sha256 == other.sha256
    }
}

#[derive(Clone, Debug)]
pub struct RemoteTextDocument {
    pub path: String,
    pub content: String,
    pub snapshot: RemoteTextSnapshot,
}

#[derive(Clone, Debug)]
pub struct SftpTextSaveRequest {
    /// The file that was opened and whose snapshot is the baseline.
    pub source_path: String,
    /// Same as source_path for Save; another path for Save As.
    pub target_path: String,
    pub content: String,
    pub baseline: RemoteTextSnapshot,
    /// Only applies to Save As to an already-existing target after the user
    /// explicitly confirmed overwriting it.
    pub overwrite_target: bool,
    /// Snapshot of the existing Save As target that the user confirmed.
    pub expected_target: Option<RemoteTextSnapshot>,
}

#[derive(Clone, Debug)]
pub enum SftpSaveConflictKind {
    SourceChanged,
    SourceMissing,
    SourceSymlink,
    SourceNotRegular,
    TargetExists,
    TargetChanged,
    TargetSymlink,
    TargetNotRegular,
    AtomicUnsupported,
}

#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug)]
pub enum SftpFsAction {
    Mkdir { path: String },
    CreateFile { path: String },
    Rename { from: String, to: String },
    SetPermissions { path: String, mode: u32 },
    OpenText { path: String },
    SaveText { request: SftpTextSaveRequest },
}

impl SftpFsAction {
    pub fn label(&self) -> &'static str {
        match self {
            SftpFsAction::Mkdir { .. } => "新建目录",
            SftpFsAction::CreateFile { .. } => "新建文件",
            SftpFsAction::Rename { .. } => "重命名/移动",
            SftpFsAction::SetPermissions { .. } => "修改权限",
            SftpFsAction::OpenText { .. } => "加载文本",
            SftpFsAction::SaveText { .. } => "保存文本",
        }
    }
}

#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug)]
pub enum SftpFsOutcome {
    Mkdir {
        path: String,
    },
    CreatedFile {
        path: String,
    },
    Renamed {
        from: String,
        to: String,
    },
    Permissions {
        path: String,
        mode: u32,
    },
    TextLoaded {
        document: RemoteTextDocument,
    },
    TextSaved {
        document: RemoteTextDocument,
        created: bool,
        replaced: bool,
        notice: String,
    },
    SaveConflict {
        target_path: String,
        kind: SftpSaveConflictKind,
        reason: String,
        current: Option<RemoteTextSnapshot>,
    },
    Error {
        operation: String,
        message: String,
    },
}

#[derive(Clone, Debug, Default)]
pub struct SftpDeleteSummary {
    pub deleted: Vec<String>,
    pub skipped: Vec<String>,
    pub failures: Vec<String>,
    pub cancelled: bool,
    pub message: String,
}

fn op_error(operation: &str, message: impl Into<String>) -> SftpFsOutcome {
    SftpFsOutcome::Error {
        operation: operation.to_string(),
        message: message.into(),
    }
}

fn map_err(err: SftpClientError) -> String {
    map_sftp_client_error(&err).1
}

fn is_eof(err: &SftpClientError) -> bool {
    matches!(err, SftpClientError::Status(s) if s.status_code == StatusCode::Eof)
}

fn reject_remote_subject(path: &str, recursive: bool) -> Result<(), String> {
    if path.is_empty() || path == "/" || path == "." || path == ".." {
        return Err("拒绝操作根目录/空路径/. 或 ..".to_string());
    }
    if path.contains('\0') {
        return Err("路径包含 NUL 字符".to_string());
    }
    if path.split('/').any(|part| part == "..") {
        return Err("路径包含 .. 分量；请使用列表中的绝对路径".to_string());
    }
    if !recursive && path.ends_with('/') {
        return Err("文件路径不能以 / 结尾".to_string());
    }
    Ok(())
}

fn is_regular(attrs: &FileAttributes) -> bool {
    let kind = attrs.permissions.unwrap_or(0) & 0o170000;
    kind == 0o100000
}

fn is_directory(attrs: &FileAttributes) -> bool {
    let kind = attrs.permissions.unwrap_or(0) & 0o170000;
    kind == 0o040000
}

fn is_symlink(attrs: &FileAttributes) -> bool {
    let kind = attrs.permissions.unwrap_or(0) & 0o170000;
    kind == 0o120000
}

fn mode_bits(attrs: &FileAttributes) -> Option<u32> {
    attrs.permissions.map(|p| p & 0o7777)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

async fn lstat_attrs(
    session: &RawSftpSession,
    path: &str,
) -> Result<FileAttributes, SftpClientError> {
    session.lstat(path).await.map(|result| result.attrs)
}

fn snapshot(path: &str, attrs: &FileAttributes, sha256: String) -> RemoteTextSnapshot {
    RemoteTextSnapshot {
        path: path.to_string(),
        size: attrs.size.unwrap_or(0),
        modified: attrs.mtime,
        permissions: attrs.permissions,
        uid: attrs.uid,
        gid: attrs.gid,
        sha256,
    }
}

async fn close_quietly(session: &RawSftpSession, handle: russh_sftp::protocol::SftpHandle) {
    let _ = session.close(handle).await;
}

async fn read_file_limited(
    session: &RawSftpSession,
    path: &str,
    limit: usize,
) -> Result<Vec<u8>, (String, bool)> {
    let handle = session
        .open(path, OpenFlags::READ, FileAttributes::default())
        .await
        .map(|result| result.handle)
        .map_err(|err| (map_err(err), false))?;
    let mut offset = 0u64;
    let mut data: Vec<u8> = Vec::new();
    loop {
        match session
            .read(handle.clone(), offset, CHUNK_SIZE as u32)
            .await
        {
            Ok(chunk) => {
                if chunk.data.is_empty() {
                    break;
                }
                if data.len().saturating_add(chunk.data.len()) > limit {
                    close_quietly(session, handle).await;
                    return Err((format!("文件超过文本编辑上限 {} 字节", limit), true));
                }
                data.extend_from_slice(&chunk.data);
                offset += chunk.data.len() as u64;
            }
            Err(err) if is_eof(&err) => break,
            Err(err) => {
                close_quietly(session, handle).await;
                return Err((map_err(err), false));
            }
        }
    }
    close_quietly(session, handle).await;
    Ok(data)
}

async fn hash_remote_file(
    session: &RawSftpSession,
    path: &str,
    limit: usize,
) -> Result<(u64, String), String> {
    let handle = session
        .open(path, OpenFlags::READ, FileAttributes::default())
        .await
        .map(|result| result.handle)
        .map_err(map_err)?;
    let mut offset = 0u64;
    let mut hasher = Sha256::new();
    loop {
        match session
            .read(handle.clone(), offset, CHUNK_SIZE as u32)
            .await
        {
            Ok(chunk) => {
                if chunk.data.is_empty() {
                    break;
                }
                if offset.saturating_add(chunk.data.len() as u64) > limit as u64 {
                    close_quietly(session, handle).await;
                    return Err(format!("文件超过文本编辑上限 {} 字节", limit));
                }
                hasher.update(&chunk.data);
                offset += chunk.data.len() as u64;
            }
            Err(err) if is_eof(&err) => break,
            Err(err) => {
                close_quietly(session, handle).await;
                return Err(map_err(err));
            }
        }
    }
    close_quietly(session, handle).await;
    Ok((offset, hex(&hasher.finalize())))
}

async fn snapshot_from_lstat(
    session: &RawSftpSession,
    path: &str,
    attrs: &FileAttributes,
) -> Result<RemoteTextSnapshot, String> {
    let (_, sha) = hash_remote_file(session, path, MAX_EDIT_BYTES).await?;
    Ok(snapshot(path, attrs, sha))
}

async fn open_text(session: &RawSftpSession, path: &str) -> SftpFsOutcome {
    let operation = "加载文本";
    if let Err(message) = reject_remote_subject(path, false) {
        return op_error(operation, message);
    }
    let before = match lstat_attrs(session, path).await {
        Ok(attrs) => attrs,
        Err(err) => return op_error(operation, format!("无法读取文件属性：{}", map_err(err))),
    };
    if is_symlink(&before) {
        return op_error(
            operation,
            "符号链接不跟随：不能编辑链接目标；请打开实际文件路径",
        );
    }
    if !is_regular(&before) {
        return op_error(
            operation,
            "只能打开普通文本文件（目录/设备/特殊文件不支持文本编辑）",
        );
    }
    if before.size.unwrap_or(0) > MAX_EDIT_BYTES as u64 {
        return op_error(
            operation,
            format!("文件超过 {} 字节文本编辑上限", MAX_EDIT_BYTES),
        );
    }
    let data = match read_file_limited(session, path, MAX_EDIT_BYTES).await {
        Ok(data) => data,
        Err((message, _)) => return op_error(operation, message),
    };
    let after = match lstat_attrs(session, path).await {
        Ok(attrs) => attrs,
        Err(err) => return op_error(operation, format!("读取后复核属性失败：{}", map_err(err))),
    };
    if is_symlink(&after) || !is_regular(&after) {
        return op_error(operation, "读取期间文件类型发生变化；未加载，请刷新后重试");
    }
    if after.size != before.size
        || after.mtime != before.mtime
        || after.size != Some(data.len() as u64)
    {
        return op_error(
            operation,
            "读取期间源文件发生变化；未加载草稿，请刷新后重试",
        );
    }
    if data.contains(&0) {
        return op_error(operation, "检测到 NUL 字节，疑似二进制文件；不支持文本编辑");
    }
    let content = match String::from_utf8(data) {
        Ok(text) => text,
        Err(_) => {
            return op_error(
                operation,
                "不是有效的 UTF-8 文本（二进制文件不支持文本编辑）",
            )
        }
    };
    let sha = hex(&Sha256::digest(content.as_bytes()));
    let document = RemoteTextDocument {
        path: path.to_string(),
        content,
        snapshot: snapshot(path, &after, sha),
    };
    SftpFsOutcome::TextLoaded { document }
}

fn edit_temp_path(target: &str, request_id: u64, nonce: u64) -> String {
    let (dir, name) = match target.rsplit_once('/') {
        Some((dir, name)) => (if dir.is_empty() { "/" } else { dir }, name),
        None => ("", target),
    };
    let temp_name = format!(".{name}.termpier-edit-{request_id}-{nonce}.tmp");
    if dir.is_empty() {
        temp_name
    } else if dir == "/" {
        format!("/{temp_name}")
    } else {
        format!("{dir}/{temp_name}")
    }
}

async fn write_temp_verified(
    session: &RawSftpSession,
    temp_path: &str,
    bytes: &[u8],
    mode: Option<u32>,
) -> Result<(), String> {
    if lstat_attrs(session, temp_path).await.is_ok() {
        return Err("临时文件已存在，拒绝覆盖".to_string());
    }
    let attrs = FileAttributes {
        permissions: Some(0o100000 | (mode.unwrap_or(0o644) & 0o7777)),
        ..Default::default()
    };
    let flags = OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::TRUNCATE;
    let handle = match session.open(temp_path, flags, attrs).await {
        Ok(result) => result.handle,
        Err(err) => return Err(format!("创建临时文件失败：{}", map_err(err))),
    };
    let mut failed: Option<String> = None;
    let mut offset = 0u64;
    for chunk in bytes.chunks(CHUNK_SIZE) {
        match session.write(handle.clone(), offset, chunk.to_vec()).await {
            Ok(_) => offset += chunk.len() as u64,
            Err(err) => {
                failed = Some(format!("写入临时文件失败：{}", map_err(err)));
                break;
            }
        }
    }
    if failed.is_none() {
        if let Err(err) = session.close(handle.clone()).await {
            failed = Some(format!("关闭临时文件失败：{}", map_err(err)));
        }
    } else {
        let _ = session.close(handle.clone()).await;
    }
    if let Some(message) = failed {
        let _ = session.remove(temp_path).await;
        return Err(message);
    }
    let verify = hash_remote_file(session, temp_path, MAX_EDIT_BYTES).await;
    match verify {
        Ok((size, sha)) if size == bytes.len() as u64 && sha == hex(&Sha256::digest(bytes)) => {}
        Ok(_) => {
            let _ = session.remove(temp_path).await;
            return Err("临时文件校验失败（大小/哈希不一致），未替换目标".to_string());
        }
        Err(err) => {
            let _ = session.remove(temp_path).await;
            return Err(format!("复核临时文件失败：{err}"));
        }
    }
    if let Some(mode) = mode {
        let attrs = FileAttributes {
            permissions: Some(0o100000 | (mode & 0o7777)),
            ..Default::default()
        };
        let _ = session.setstat(temp_path, attrs).await;
        // Verify temp permissions afterwards; if the server ignores setstat/open
        // attrs, fail closed rather than replace with wrong permissions.
        match lstat_attrs(session, temp_path).await {
            Ok(attrs) if mode_bits(&attrs) == Some(mode & 0o7777) => {}
            Ok(_) => {
                let _ = session.remove(temp_path).await;
                return Err("无法保留原文件权限；未替换目标，请另存为".to_string());
            }
            Err(err) => {
                let _ = session.remove(temp_path).await;
                return Err(format!("复核临时文件权限失败：{}", map_err(err)));
            }
        }
    }
    Ok(())
}

async fn save_text(
    session: &RawSftpSession,
    posix_rename: bool,
    request_id: u64,
    req: SftpTextSaveRequest,
) -> SftpFsOutcome {
    let operation = "保存文本";
    if let Err(message) = reject_remote_subject(&req.target_path, false) {
        return op_error(operation, message);
    }
    let content_bytes = req.content.as_bytes();
    if content_bytes.len() > MAX_EDIT_BYTES {
        return op_error(
            operation,
            format!("草稿超过 {} 字节上限，拒绝保存", MAX_EDIT_BYTES),
        );
    }
    let source_path = req.source_path.as_str();
    let target_path = req.target_path.as_str();
    let same_path = source_path == target_path;
    let new_sha = hex(&Sha256::digest(content_bytes));
    let current_target = match lstat_attrs(session, target_path).await {
        Ok(attrs) => Some(attrs),
        Err(err) => match &err {
            SftpClientError::Status(status) if status.status_code == StatusCode::NoSuchFile => None,
            _ => return op_error(operation, format!("读取目标属性失败：{}", map_err(err))),
        },
    };
    let mut mode = req.baseline.permissions.map(|p| p & 0o7777);
    let mut replaced_existing = false;

    if same_path {
        let Some(attrs) = current_target else {
            return SftpFsOutcome::SaveConflict {
                target_path: target_path.to_string(),
                kind: SftpSaveConflictKind::SourceMissing,
                reason: "原文件已不存在（可能被移动或删除）；草稿已保留，可另存为新文件"
                    .to_string(),
                current: None,
            };
        };
        if is_symlink(&attrs) {
            return SftpFsOutcome::SaveConflict {
                target_path: target_path.to_string(),
                kind: SftpSaveConflictKind::SourceSymlink,
                reason: "目标路径已变成符号链接：拒绝跟随/覆盖；草稿已保留，请另存为新文件"
                    .to_string(),
                current: None,
            };
        }
        if !is_regular(&attrs) {
            return SftpFsOutcome::SaveConflict {
                target_path: target_path.to_string(),
                kind: SftpSaveConflictKind::SourceNotRegular,
                reason: "目标路径已不是普通文件；草稿已保留，请另存为新文件".to_string(),
                current: None,
            };
        }
        if attrs.size.unwrap_or(0) > MAX_EDIT_BYTES as u64 {
            return SftpFsOutcome::SaveConflict {
                target_path: target_path.to_string(),
                kind: SftpSaveConflictKind::SourceChanged,
                reason: "远端文件大小已变化，超出文本编辑上限；草稿已保留，请另存".to_string(),
                current: None,
            };
        }
        let current = match snapshot_from_lstat(session, target_path, &attrs).await {
            Ok(snapshot) => snapshot,
            Err(err) => return op_error(operation, format!("复核源文件时失败：{err}")),
        };
        if !current.same_content(&req.baseline) {
            return SftpFsOutcome::SaveConflict {
                target_path: target_path.to_string(),
                kind: SftpSaveConflictKind::SourceChanged,
                reason: "远端原文已变化（大小/内容哈希与打开时不一致）；未写入，草稿已保留"
                    .to_string(),
                current: Some(current),
            };
        }
        if !posix_rename {
            return SftpFsOutcome::SaveConflict {
                target_path: target_path.to_string(),
                kind: SftpSaveConflictKind::AtomicUnsupported,
                reason: "服务器未声明支持 POSIX 原子替换（posix-rename@openssh.com）；为保留原文件，拒绝先删后写。草稿已保留，请另存为新文件".to_string(),
                current: Some(current),
            };
        }
        mode = current.permissions.map(|p| p & 0o7777).or(mode);
        replaced_existing = true;
    } else {
        // Save As: never silently overwrite an existing target.
        if let Some(attrs) = &current_target {
            if is_symlink(attrs) {
                return SftpFsOutcome::SaveConflict {
                    target_path: target_path.to_string(),
                    kind: SftpSaveConflictKind::TargetSymlink,
                    reason: "另存目标路径是符号链接：拒绝跟随/覆盖，请换一个名称".to_string(),
                    current: None,
                };
            }
            if !is_regular(attrs) {
                return SftpFsOutcome::SaveConflict {
                    target_path: target_path.to_string(),
                    kind: SftpSaveConflictKind::TargetNotRegular,
                    reason: "另存目标不是普通文件；请换一个名称".to_string(),
                    current: None,
                };
            }
            if attrs.size.unwrap_or(0) > MAX_EDIT_BYTES as u64 {
                return SftpFsOutcome::SaveConflict {
                    target_path: target_path.to_string(),
                    kind: SftpSaveConflictKind::TargetExists,
                    reason: "另存目标已存在（大小超出文本编辑上限）；请换名或确认覆盖".to_string(),
                    current: None,
                };
            }
            let existing = match snapshot_from_lstat(session, target_path, attrs).await {
                Ok(snapshot) => snapshot,
                Err(err) => return op_error(operation, format!("复核另存目标失败：{err}")),
            };
            if !req.overwrite_target {
                return SftpFsOutcome::SaveConflict {
                    target_path: target_path.to_string(),
                    kind: SftpSaveConflictKind::TargetExists,
                    reason: "另存目标已存在；需明确确认覆盖或换名，未写入".to_string(),
                    current: Some(existing),
                };
            }
            let expected_matches = req
                .expected_target
                .as_ref()
                .is_some_and(|expected| expected.same_content(&existing));
            if !expected_matches {
                return SftpFsOutcome::SaveConflict {
                    target_path: target_path.to_string(),
                    kind: SftpSaveConflictKind::TargetChanged,
                    reason: "确认覆盖后目标又发生变化；未写入，请重新确认或换名".to_string(),
                    current: Some(existing),
                };
            }
            if !posix_rename {
                return SftpFsOutcome::SaveConflict {
                    target_path: target_path.to_string(),
                    kind: SftpSaveConflictKind::AtomicUnsupported,
                    reason: "服务器未声明支持 POSIX 原子替换；拒绝覆盖已有另存目标，请换一个不存在的名称".to_string(),
                    current: Some(existing),
                };
            }
            mode = existing.permissions.map(|p| p & 0o7777).or(mode);
            replaced_existing = true;
        }
    }

    if replaced_existing && !posix_rename {
        return SftpFsOutcome::SaveConflict {
            target_path: target_path.to_string(),
            kind: SftpSaveConflictKind::AtomicUnsupported,
            reason: "服务器不支持 POSIX 原子替换；未修改原目标，请另存为新文件".to_string(),
            current: None,
        };
    }
    // Ensure parent directory exists and is a directory before writing.
    if let Some((parent, _)) = target_path.rsplit_once('/') {
        let parent = if parent.is_empty() { "/" } else { parent };
        match lstat_attrs(session, parent).await {
            Ok(attrs) if is_directory(&attrs) => {}
            Ok(_) => return op_error(operation, "目标父路径不是目录"),
            Err(err) => return op_error(operation, format!("目标父目录不可用：{}", map_err(err))),
        }
    }
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let temp = edit_temp_path(target_path, request_id, nonce);
    if let Err(err) = write_temp_verified(session, &temp, content_bytes, mode).await {
        let _ = session.remove(&temp).await;
        return op_error(operation, err);
    }
    let finalize = if replaced_existing {
        session.posix_rename(&temp, target_path).await
    } else {
        // Another writer may have created the Save As target while we wrote
        // the temp. Never use overwrite-capable rename if it now exists.
        match lstat_attrs(session, target_path).await {
            Ok(_) => Err(SftpClientError::UnexpectedBehavior(
                "target appeared before save-as rename".to_string(),
            )),
            Err(err) if matches!(&err, SftpClientError::Status(status) if status.status_code == StatusCode::NoSuchFile) => {
                session.rename(&temp, target_path).await
            }
            Err(err) => Err(err),
        }
    };
    if let Err(err) = finalize {
        let _ = session.remove(&temp).await;
        if !replaced_existing {
            return SftpFsOutcome::SaveConflict {
                target_path: target_path.to_string(),
                kind: SftpSaveConflictKind::TargetChanged,
                reason:
                    "另存目标在写入期间被其他写入者创建/改变；未覆盖，草稿已保留，请重新确认或换名"
                        .to_string(),
                current: None,
            };
        }
        return op_error(
            operation,
            format!(
                "原子替换失败；原目标未被删除（临时文件已清理）：{}",
                map_err(err)
            ),
        );
    }
    let after = match lstat_attrs(session, target_path).await {
        Ok(attrs) => attrs,
        Err(err) => {
            return op_error(
                operation,
                format!(
                    "替换后复核属性失败：{}（请重新加载 Actual 远端文件）",
                    map_err(err)
                ),
            )
        }
    };
    let verified = match hash_remote_file(session, target_path, MAX_EDIT_BYTES).await {
        Ok((size, sha)) if size == content_bytes.len() as u64 && sha == new_sha => true,
        Ok(_) => false,
        Err(err) => return op_error(operation, format!("替换后复读校验失败：{err}")),
    };
    if !verified {
        return op_error(
            operation,
            "替换后复读内容与草稿不一致；请勿继续编辑，先重新加载远端核对",
        );
    }
    let mut new_snapshot = snapshot(target_path, &after, new_sha);
    if new_snapshot.permissions.is_none() {
        new_snapshot.permissions = mode;
    }
    let document = RemoteTextDocument {
        path: target_path.to_string(),
        content: req.content,
        snapshot: new_snapshot,
    };
    SftpFsOutcome::TextSaved {
        document,
        created: !replaced_existing,
        replaced: replaced_existing,
        notice: if replaced_existing {
            "已原子替换并复读校验；原文件内容已更新（保存前已核对基线，未先删除原件）".to_string()
        } else {
            "已另存为新文件并复读校验；原文件未修改".to_string()
        },
    }
}

fn parent_of(path: &str) -> &str {
    match path.rsplit_once('/') {
        Some((parent, _)) if !parent.is_empty() => parent,
        _ => "/",
    }
}

async fn mkdir(session: &RawSftpSession, path: &str) -> SftpFsOutcome {
    let operation = "新建目录";
    if let Err(message) = reject_remote_subject(path, true) {
        return op_error(operation, message);
    }
    match lstat_attrs(session, path).await {
        Ok(_) => return op_error(operation, "目标已存在，拒绝覆盖"),
        Err(err) if !matches!(&err, SftpClientError::Status(s) if s.status_code == StatusCode::NoSuchFile) =>
        {
            return op_error(operation, format!("检查目标失败：{}", map_err(err)));
        }
        _ => {}
    }
    match lstat_attrs(session, parent_of(path)).await {
        Ok(attrs) if is_directory(&attrs) => {}
        Ok(_) => return op_error(operation, "父路径不是目录"),
        Err(err) => return op_error(operation, format!("父目录不可用：{}", map_err(err))),
    }
    if let Err(err) = session.mkdir(path, FileAttributes::default()).await {
        return op_error(operation, format!("创建目录失败：{}", map_err(err)));
    }
    match lstat_attrs(session, path).await {
        Ok(attrs) if is_directory(&attrs) => SftpFsOutcome::Mkdir {
            path: path.to_string(),
        },
        Ok(_) => op_error(operation, "创建后复核发现不是目录"),
        Err(err) => op_error(operation, format!("创建后复核失败：{}", map_err(err))),
    }
}

async fn create_file(session: &RawSftpSession, path: &str) -> SftpFsOutcome {
    let operation = "新建文件";
    if let Err(message) = reject_remote_subject(path, false) {
        return op_error(operation, message);
    }
    match lstat_attrs(session, path).await {
        Ok(_) => return op_error(operation, "目标已存在，拒绝覆盖"),
        Err(err) if !matches!(&err, SftpClientError::Status(s) if s.status_code == StatusCode::NoSuchFile) =>
        {
            return op_error(operation, format!("检查目标失败：{}", map_err(err)));
        }
        _ => {}
    }
    match lstat_attrs(session, parent_of(path)).await {
        Ok(attrs) if is_directory(&attrs) => {}
        Ok(_) => return op_error(operation, "父路径不是目录"),
        Err(err) => return op_error(operation, format!("父目录不可用：{}", map_err(err))),
    }
    let flags = OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE;
    let attrs = FileAttributes {
        permissions: Some(0o100644),
        ..Default::default()
    };
    let handle = match session.open(path, flags, attrs).await {
        Ok(result) => result.handle,
        Err(err) => return op_error(operation, format!("新建文件失败：{}", map_err(err))),
    };
    if let Err(err) = session.close(handle).await {
        return op_error(operation, format!("关闭新文件失败：{}", map_err(err)));
    }
    match lstat_attrs(session, path).await {
        Ok(attrs) if is_regular(&attrs) => SftpFsOutcome::CreatedFile {
            path: path.to_string(),
        },
        Ok(_) => op_error(operation, "创建后复核发现不是普通文件"),
        Err(err) => op_error(operation, format!("创建后复核失败：{}", map_err(err))),
    }
}

async fn rename(session: &RawSftpSession, from: &str, to: &str) -> SftpFsOutcome {
    let operation = "重命名/移动";
    for (label, path) in [("源", from), ("目标", to)] {
        if let Err(message) = reject_remote_subject(path, false) {
            return op_error(operation, format!("{label}路径无效：{message}"));
        }
    }
    if from == to {
        return op_error(operation, "源路径和目标路径相同");
    }
    let attrs = match lstat_attrs(session, from).await {
        Ok(attrs) => attrs,
        Err(err) => return op_error(operation, format!("读取源属性失败：{}", map_err(err))),
    };
    if is_symlink(&attrs) {
        return op_error(operation, "符号链接不跟随：不支持重命名/移动链接本身");
    }
    if is_directory(&attrs) && to.starts_with(&format!("{from}/")) {
        return op_error(
            operation,
            "不能把目录移动到它自身或子目录（会递归到源自身）",
        );
    }
    match lstat_attrs(session, to).await {
        Ok(_) => return op_error(operation, "目标已存在，拒绝覆盖；请使用其他名称"),
        Err(err) if !matches!(&err, SftpClientError::Status(s) if s.status_code == StatusCode::NoSuchFile) =>
        {
            return op_error(operation, format!("检查目标失败：{}", map_err(err)));
        }
        _ => {}
    }
    match lstat_attrs(session, parent_of(to)).await {
        Ok(parent) if is_directory(&parent) => {}
        Ok(_) => return op_error(operation, "目标父路径不是目录"),
        Err(err) => return op_error(operation, format!("目标父目录不可用：{}", map_err(err))),
    }
    if let Err(err) = session.rename(from, to).await {
        return op_error(operation, format!("改名/移动失败：{}", map_err(err)));
    }
    match (
        lstat_attrs(session, from).await,
        lstat_attrs(session, to).await,
    ) {
        (Err(err), Ok(_)) if matches!(&err, SftpClientError::Status(s) if s.status_code == StatusCode::NoSuchFile) => {
            SftpFsOutcome::Renamed {
                from: from.to_string(),
                to: to.to_string(),
            }
        }
        (Ok(_), Ok(_)) => op_error(operation, "重命名后复核：源路径仍存在，结果不一致"),
        (Err(_), Ok(_)) => op_error(operation, "重命名后复核：无法确认源已不存在"),
        (_, Err(err)) => op_error(operation, format!("重命名后复核目标失败：{}", map_err(err))),
    }
}

async fn set_permissions(session: &RawSftpSession, path: &str, mode: u32) -> SftpFsOutcome {
    let operation = "修改权限";
    if let Err(message) = reject_remote_subject(path, false) {
        return op_error(operation, message);
    }
    if mode > 0o7777 {
        return op_error(operation, "权限值超出 0o7777 范围；请输入例如 644 或 755");
    }
    let attrs = match lstat_attrs(session, path).await {
        Ok(attrs) => attrs,
        Err(err) => return op_error(operation, format!("读取属性失败：{}", map_err(err))),
    };
    if is_symlink(&attrs) {
        return op_error(operation, "符号链接不跟随：不能对链接目标改权限");
    }
    let new_attrs = FileAttributes {
        permissions: Some(mode),
        ..Default::default()
    };
    if let Err(err) = session.setstat(path, new_attrs).await {
        return op_error(operation, format!("服务器拒绝修改权限：{}", map_err(err)));
    }
    match lstat_attrs(session, path).await {
        Ok(after) if mode_bits(&after) == Some(mode) => SftpFsOutcome::Permissions {
            path: path.to_string(),
            mode,
        },
        Ok(after) => op_error(
            operation,
            format!(
                "权限复核不一致：期望 {:04o}，服务器返回 {:?}",
                mode,
                mode_bits(&after)
            ),
        ),
        Err(err) => op_error(operation, format!("权限修改后复核失败：{}", map_err(err))),
    }
}

pub(crate) async fn execute_action(
    session: Arc<RawSftpSession>,
    posix_rename: bool,
    request_id: u64,
    action: SftpFsAction,
) -> SftpFsOutcome {
    match action {
        SftpFsAction::Mkdir { path } => mkdir(session.as_ref(), &path).await,
        SftpFsAction::CreateFile { path } => create_file(session.as_ref(), &path).await,
        SftpFsAction::Rename { from, to } => rename(session.as_ref(), &from, &to).await,
        SftpFsAction::SetPermissions { path, mode } => {
            set_permissions(session.as_ref(), &path, mode).await
        }
        SftpFsAction::OpenText { path } => open_text(session.as_ref(), &path).await,
        SftpFsAction::SaveText { request } => {
            save_text(session.as_ref(), posix_rename, request_id, request).await
        }
    }
}

fn join_remote(parent: &str, name: &str) -> String {
    if parent.ends_with('/') {
        format!("{parent}{name}")
    } else {
        format!("{parent}/{name}")
    }
}

#[allow(clippy::too_many_arguments)]
async fn collect_delete_plan(
    session: &Arc<RawSftpSession>,
    path: &str,
    recursive: bool,
    depth: usize,
    cancel: &AtomicBool,
    plan: &mut Vec<(String, bool)>,
    skipped: &mut Vec<String>,
    failures: &mut Vec<String>,
) {
    if cancel.load(Ordering::SeqCst) {
        return;
    }
    if depth > MAX_DELETE_DEPTH || plan.len() > MAX_DELETE_ENTRIES {
        failures.push(format!("{path}：目录层级/条目超过删除上限，未递归删除"));
        return;
    }
    let attrs = match lstat_attrs(session, path).await {
        Ok(attrs) => attrs,
        Err(err) => {
            failures.push(format!("{path}：{}", map_err(err)));
            return;
        }
    };
    if is_symlink(&attrs) {
        // Unlink the link node itself; never follow it or touch its target.
        plan.push((path.to_string(), false));
        return;
    }
    if is_directory(&attrs) {
        if !recursive {
            plan.push((path.to_string(), true));
            return;
        }
        let (resolved, entries, truncated) =
            match sftp_list_directory(session.clone(), Some(path.to_string())).await {
                Ok(result) => result,
                Err((_, reason)) => {
                    failures.push(format!("{path}：读取目录失败：{reason}"));
                    return;
                }
            };
        if truncated {
            failures.push(format!(
                "{resolved}：目录条目超过 {}，拒绝不完整递归删除（未删除该目录）",
                crate::ssh::SFTP_MAX_ENTRIES
            ));
            return;
        }
        for entry in entries {
            if entry.name == "." || entry.name == ".." {
                continue;
            }
            let child = join_remote(&resolved, &entry.name);
            match entry.kind {
                SftpEntryKind::Symlink => {
                    // Unlink the link entry itself, never follow its target.
                    plan.push((child, false));
                }
                _ => {
                    Box::pin(collect_delete_plan(
                        session,
                        &child,
                        true,
                        depth + 1,
                        cancel,
                        plan,
                        skipped,
                        failures,
                    ))
                    .await
                }
            }
            if cancel.load(Ordering::SeqCst) {
                return;
            }
        }
        // Only append the directory after its children so reverse-safe
        // bottom-up removal is possible; if children failed, rmdir will fail
        // and be included in the failure list.
        plan.push((resolved, true));
    } else if is_regular(&attrs) {
        plan.push((path.to_string(), false));
    } else {
        skipped.push(format!("{path}：特殊文件类型不删除"));
    }
}

/// Recursive/single delete worker. Does not follow symlinks: links encountered
/// as entries are skipped and listed; a link selected directly is also skipped.
/// Cancellation is checked between entries and returns partial success/failure
/// lists; already-deleted entries stay reported truthfully.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn execute_delete(
    session: Arc<RawSftpSession>,
    paths: Vec<String>,
    recursive: bool,
    cancel: Arc<AtomicBool>,
    host_id: &str,
    generation: u64,
    task_id: u64,
    event_tx: mpsc::Sender<SshEvent>,
) -> SftpDeleteSummary {
    let mut summary = SftpDeleteSummary::default();
    if paths.is_empty() {
        summary.message = "未选择要删除的条目".to_string();
        summary.failures.push("未选择要删除的条目".to_string());
        return summary;
    }
    let mut plan: Vec<(String, bool)> = Vec::new();
    let mut skipped = Vec::new();
    let mut failures = Vec::new();
    for path in &paths {
        if let Err(message) = reject_remote_subject(path, recursive) {
            failures.push(message);
            continue;
        }
        collect_delete_plan(
            &session,
            path,
            recursive,
            0,
            &cancel,
            &mut plan,
            &mut skipped,
            &mut failures,
        )
        .await;
    }
    let total = plan.len() as u64;
    let mut done = 0u64;
    let _ = event_tx
        .send(SshEvent::SftpDeleteProgress {
            host_id: host_id.to_string(),
            generation,
            task_id,
            done,
            total,
            current: String::new(),
        })
        .await;
    for (path, is_dir) in &plan {
        if cancel.load(Ordering::SeqCst) {
            summary.cancelled = true;
            break;
        }
        let result = if *is_dir {
            session.rmdir(path.as_str()).await.map(|_| ())
        } else {
            session.remove(path.as_str()).await.map(|_| ())
        };
        match result {
            Ok(()) => summary.deleted.push(path.clone()),
            Err(err) => failures.push(format!("{path}：{}", map_err(err))),
        }
        done += 1;
        let _ = event_tx
            .send(SshEvent::SftpDeleteProgress {
                host_id: host_id.to_string(),
                generation,
                task_id,
                done,
                total,
                current: path.clone(),
            })
            .await;
    }
    if cancel.load(Ordering::SeqCst) || summary.cancelled {
        summary.cancelled = true;
    }
    summary.skipped = skipped;
    summary.failures.extend(failures);
    summary.message = if summary.cancelled {
        format!(
            "删除已取消：已删除 {} 项，失败 {} 项，跳过 {} 项；已成功项见清单",
            summary.deleted.len(),
            summary.failures.len(),
            summary.skipped.len()
        )
    } else if summary.failures.is_empty() && summary.skipped.is_empty() {
        format!("已删除 {} 项", summary.deleted.len())
    } else {
        format!(
            "删除完成但有 {} 失败/{} 跳过：成功 {} 项，详见清单",
            summary.failures.len(),
            summary.skipped.len(),
            summary.deleted.len()
        )
    };
    summary
}
