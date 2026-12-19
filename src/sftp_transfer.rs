//! B04b SFTP transfer/remote-clipboard worker core.
//!
//! Runs inside the existing authenticated SSH connection using the SAME
//! RawSftpSession as directory browsing. All local IO is async (tokio::fs) so
//! the single worker runtime thread stays responsive to terminal commands.
//! Every uploaded/downloaded file is written to a marked temporary sibling,
//! hash/size verified, then atomically renamed into place.

use crate::ssh::{map_sftp_client_error, sftp_list_directory, SftpEntryKind, SshEvent};
use russh_sftp::client::error::Error as SftpClientError;
use russh_sftp::client::rawsession::RawSftpSession;
use russh_sftp::protocol::{FileAttributes, OpenFlags, SftpHandle, StatusCode};
use sha2::{Digest, Sha256};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, Notify};

const CHUNK_SIZE: usize = 32 * 1024;
const MAX_RECURSION_DEPTH: usize = 32;
const MAX_PLANNED_FILES: usize = 10_000;
const CONFLICT_TIMEOUT: Duration = Duration::from_secs(120);
const PROGRESS_INTERVAL: Duration = Duration::from_millis(90);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SftpTransferKind {
    /// Single local file or local directory recursively uploaded into remote_dir.
    Upload {
        local_path: String,
        remote_dir: String,
    },
    /// Single remote file or remote directory recursively downloaded into local_dir.
    Download {
        remote_path: String,
        local_dir: String,
    },
    /// Remote files/directories copied into dest_dir on the same workspace.
    RemoteCopy {
        sources: Vec<String>,
        dest_dir: String,
    },
    /// Remote cut: RENAME when possible, otherwise verified copy then delete source.
    RemoteCut {
        sources: Vec<String>,
        dest_dir: String,
    },
}

impl SftpTransferKind {
    pub fn label(&self) -> &'static str {
        match self {
            SftpTransferKind::Upload { .. } => "上传",
            SftpTransferKind::Download { .. } => "下载",
            SftpTransferKind::RemoteCopy { .. } => "远端复制",
            SftpTransferKind::RemoteCut { .. } => "远端剪切",
        }
    }
    pub fn is_upload(&self) -> bool {
        matches!(self, SftpTransferKind::Upload { .. })
    }
    pub fn is_download(&self) -> bool {
        matches!(self, SftpTransferKind::Download { .. })
    }
    pub fn is_remote(&self) -> bool {
        matches!(
            self,
            SftpTransferKind::RemoteCopy { .. } | SftpTransferKind::RemoteCut { .. }
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SftpConflictResolution {
    Overwrite,
    Rename,
    Skip,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SftpTransferPhase {
    Running,
    Paused,
    Verifying,
    WaitingConflict,
}

#[derive(Clone, Debug, Default)]
pub struct SftpTransferSummary {
    pub transferred: usize,
    pub bytes: u64,
    pub skipped: usize,
    pub failures: Vec<String>,
    pub warnings: Vec<String>,
    pub final_paths: Vec<String>,
    pub message: String,
}

#[derive(Clone, Debug)]
pub enum SftpTransferResult {
    Completed(SftpTransferSummary),
    Failed(SftpTransferSummary),
    Cancelled(SftpTransferSummary),
}

pub(crate) struct TransferControl {
    cancel: AtomicBool,
    paused: AtomicBool,
    notify: Notify,
}

impl TransferControl {
    pub(crate) fn new() -> Self {
        Self {
            cancel: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            notify: Notify::new(),
        }
    }
    pub(crate) fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }
    pub(crate) fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::SeqCst);
        if !paused {
            self.notify.notify_one();
        } else {
            self.notify.notify_waiters();
        }
    }
    fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }
    fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }
    async fn wait_resumed(&self) -> bool {
        loop {
            if self.is_cancelled() {
                return false;
            }
            if !self.is_paused() {
                return true;
            }
            self.notify.notified().await;
        }
    }
}

enum TxErr {
    Cancelled,
    Failed(String),
}

type TxResult<T> = Result<T, TxErr>;

fn failed(message: impl Into<String>) -> TxErr {
    TxErr::Failed(message.into())
}

fn sftp_failed(err: SftpClientError) -> TxErr {
    TxErr::Failed(map_sftp_client_error(&err).1)
}

fn is_sftp_eof(err: &SftpClientError) -> bool {
    matches!(err, SftpClientError::Status(status) if status.status_code == StatusCode::Eof)
}

struct TransferCtx {
    session: Arc<RawSftpSession>,
    events: mpsc::Sender<SshEvent>,
    conflicts: mpsc::UnboundedReceiver<SftpConflictResolution>,
    control: Arc<TransferControl>,
    host_id: String,
    generation: u64,
    transfer_id: u64,
    bytes_done: u64,
    total_bytes: u64,
    started: Instant,
    last_emit: Instant,
    phase: SftpTransferPhase,
    summary: SftpTransferSummary,
    temp_counter: u64,
}

impl TransferCtx {
    async fn emit_progress(&mut self, force: bool) {
        let now = Instant::now();
        if !force && now.duration_since(self.last_emit) < PROGRESS_INTERVAL {
            return;
        }
        self.last_emit = now;
        let elapsed = self.started.elapsed().as_secs_f64().max(0.001);
        let speed = (self.bytes_done as f64 / elapsed) as u64;
        let eta_secs = if self.total_bytes > self.bytes_done && speed > 0 {
            Some((self.total_bytes - self.bytes_done) / speed)
        } else {
            None
        };
        let _ = self
            .events
            .send(SshEvent::SftpTransferProgress {
                host_id: self.host_id.clone(),
                generation: self.generation,
                transfer_id: self.transfer_id,
                bytes_done: self.bytes_done,
                total_bytes: self.total_bytes,
                speed_bps: speed,
                eta_secs,
                phase: self.phase,
            })
            .await;
    }

    async fn checkpoint(&mut self) -> TxResult<()> {
        if self.control.is_cancelled() {
            return Err(TxErr::Cancelled);
        }
        if self.control.is_paused() {
            self.phase = SftpTransferPhase::Paused;
            self.emit_progress(true).await;
            if !self.control.wait_resumed().await {
                return Err(TxErr::Cancelled);
            }
            self.phase = SftpTransferPhase::Running;
            self.emit_progress(true).await;
        }
        if self.control.is_cancelled() {
            return Err(TxErr::Cancelled);
        }
        Ok(())
    }

    async fn set_phase(&mut self, phase: SftpTransferPhase) {
        self.phase = phase;
        self.emit_progress(true).await;
    }

    fn fail(&mut self, message: impl Into<String>) {
        self.summary.failures.push(message.into());
    }
    fn warn(&mut self, message: impl Into<String>) {
        self.summary.warnings.push(message.into());
    }
    fn skip(&mut self, message: Option<String>) {
        self.summary.skipped += 1;
        if let Some(m) = message {
            self.summary.warnings.push(m);
        }
    }
    fn final_path(&mut self, path: impl Into<String>) {
        let path = path.into();
        if self.summary.final_paths.len() < 2000 {
            self.summary.final_paths.push(path);
        }
    }
    fn next_temp(&mut self) -> u64 {
        self.temp_counter += 1;
        self.temp_counter
    }

    async fn ask_conflict(
        &mut self,
        name: &str,
        source_path: &str,
        target_path: &str,
        target_is_local: bool,
        size: Option<u64>,
    ) -> TxResult<SftpConflictResolution> {
        self.phase = SftpTransferPhase::WaitingConflict;
        self.emit_progress(true).await;
        let _ = self
            .events
            .send(SshEvent::SftpTransferConflict {
                host_id: self.host_id.clone(),
                generation: self.generation,
                transfer_id: self.transfer_id,
                name: name.to_string(),
                source_path: source_path.to_string(),
                target_path: target_path.to_string(),
                target_is_local,
                size,
            })
            .await;
        let control = Arc::clone(&self.control);
        let deadline = Instant::now() + CONFLICT_TIMEOUT;
        loop {
            if control.is_cancelled() {
                return Err(TxErr::Cancelled);
            }
            tokio::select! {
                decision = self.conflicts.recv() => {
                    if let Some(decision) = decision {
                        self.phase = SftpTransferPhase::Running;
                        self.emit_progress(true).await;
                        return Ok(decision);
                    }
                    return Err(failed("同名冲突决策通道已关闭，任务未继续"));
                }
                _ = tokio::time::sleep(Duration::from_millis(100)) => {
                    if Instant::now() >= deadline {
                        return Err(failed("等待同名冲突决定超时；目标未被覆盖"));
                    }
                }
            }
        }
    }
}

fn hex_digest(digest: &[u8]) -> String {
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn remote_join(dir: &str, name: &str) -> String {
    if dir == "/" {
        format!("/{name}")
    } else if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

fn remote_basename(path: &str) -> Result<String, String> {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("远端路径不能是根目录".to_string());
    }
    let name = trimmed.rsplit('/').next().unwrap_or(trimmed);
    if name.is_empty() || name == "." || name == ".." || name.contains('\0') {
        return Err(format!("非法远端名称：{path}"));
    }
    Ok(name.to_string())
}

fn safe_local_component(name: &str) -> Result<String, String> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
        || name.chars().any(|c| c.is_control())
        || name
            .chars()
            .any(|c| matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
        || name.ends_with('.')
        || name.ends_with(' ')
        || name.chars().count() > 200
    {
        return Err(format!("远端名称不适合作为本地文件名，已拒绝写入：{name}"));
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or(name)
        .trim_end()
        .to_ascii_uppercase();
    let reserved = matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if reserved {
        return Err(format!("远端名称是本地保留设备名，已拒绝写入：{name}"));
    }
    Ok(name.to_string())
}

fn is_remote_root_or_empty(path: &str) -> bool {
    let trimmed = path.trim();
    trimmed.is_empty() || !trimmed.starts_with('/')
}

async fn create_remote_temp_exclusive(
    session: &RawSftpSession,
    target: &str,
    transfer_id: u64,
) -> TxResult<(String, SftpHandle)> {
    let base = format!("{target}.termpier-part-{transfer_id}");
    let mut last_reason = String::new();
    for attempt in 1..=1000u32 {
        let candidate = if attempt == 1 {
            base.clone()
        } else {
            format!("{base}-{attempt}")
        };
        match session
            .open(
                candidate.clone(),
                OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE,
                FileAttributes::default(),
            )
            .await
        {
            Ok(result) => return Ok((candidate, result.handle)),
            Err(err) if matches!(&err, SftpClientError::Status(status) if status.status_code == StatusCode::Failure) =>
            {
                last_reason = map_sftp_client_error(&err).1;
                continue;
            }
            Err(err) => return Err(sftp_failed(err)),
        }
    }
    Err(failed(format!(
        "无法为 {target} 创建独占临时文件（重名候选耗尽或失败）：{last_reason}"
    )))
}

async fn create_local_temp_exclusive(
    parent: &Path,
    transfer_id: u64,
    counter: u64,
) -> TxResult<(PathBuf, tokio::fs::File)> {
    for attempt in 1..=1000u32 {
        let candidate = if attempt == 1 {
            parent.join(format!(".termpier-part-{transfer_id}-{counter}"))
        } else {
            parent.join(format!(".termpier-part-{transfer_id}-{counter}-{attempt}"))
        };
        match tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
            .await
        {
            Ok(file) => return Ok((candidate, file)),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(failed(format!(
                    "创建本地临时文件失败 {}：{err}",
                    candidate.display()
                )))
            }
        }
    }
    Err(failed(format!(
        "无法在 {} 创建独占本地临时文件（重名候选耗尽）",
        parent.display()
    )))
}

async fn cleanup_owned_remote_temp(
    session: &RawSftpSession,
    temp: &str,
    expected_size: u64,
    expected_sha: &str,
) {
    // Never delete a path unless its current regular-file content still matches
    // exactly what this task wrote. A replaced/altered temp is left untouched.
    if let Ok((size, sha)) = remote_hash_and_size(session, temp).await {
        if size == expected_size && sha == expected_sha {
            let _ = session.remove(temp).await;
        }
    }
}

async fn cleanup_owned_local_temp(temp: &Path, expected_size: u64, expected_sha: &str) {
    if let Ok((size, sha)) = local_hash_and_size(temp).await {
        if size == expected_size && sha == expected_sha {
            let _ = tokio::fs::remove_file(temp).await;
        }
    }
}

async fn remote_lstat(session: &RawSftpSession, path: &str) -> TxResult<Option<FileAttributes>> {
    match session.lstat(path.to_string()).await {
        Ok(attrs) => Ok(Some(attrs.attrs)),
        Err(SftpClientError::Status(status)) if status.status_code == StatusCode::NoSuchFile => {
            Ok(None)
        }
        Err(err) => Err(sftp_failed(err)),
    }
}

async fn remote_unique_path(
    session: &RawSftpSession,
    target: &str,
    is_dir: bool,
) -> TxResult<String> {
    let dir = target
        .rsplit_once('/')
        .map(|(dir, _)| if dir.is_empty() { "/" } else { dir })
        .unwrap_or("/");
    let name = remote_basename(target).map_err(failed)?;
    let (stem, ext) = if !is_dir {
        if let Some((stem, ext)) = name.rsplit_once('.') {
            if !stem.is_empty() {
                (stem.to_string(), Some(ext.to_string()))
            } else {
                (name.clone(), None)
            }
        } else {
            (name.clone(), None)
        }
    } else {
        (name.clone(), None)
    };
    for index in 1..=9999u32 {
        let candidate_name = match &ext {
            Some(ext) => format!("{stem} ({index}).{ext}"),
            None => format!("{stem} ({index})"),
        };
        let candidate = remote_join(dir, &candidate_name);
        if remote_lstat(session, &candidate).await?.is_none() {
            return Ok(candidate);
        }
    }
    Err(failed(format!("无法为 {target} 生成不冲突的改名路径")))
}

async fn ensure_remote_dir(session: &RawSftpSession, path: &str) -> TxResult<()> {
    match remote_lstat(session, path).await? {
        Some(attrs) if attrs.is_dir() => Ok(()),
        Some(_) => Err(failed(format!("远端目标已存在且不是目录：{path}"))),
        None => {
            session
                .mkdir(path.to_string(), FileAttributes::default())
                .await
                .map_err(sftp_failed)?;
            Ok(())
        }
    }
}

async fn remote_unique_backup_name(
    session: &RawSftpSession,
    target: &str,
    transfer_id: u64,
) -> TxResult<String> {
    let base = format!("{target}.termpier-old-{transfer_id}");
    for attempt in 1..=1000u32 {
        let candidate = if attempt == 1 {
            base.clone()
        } else {
            format!("{base}-{attempt}")
        };
        if remote_lstat(session, &candidate).await?.is_none() {
            return Ok(candidate);
        }
    }
    Err(failed(format!(
        "无法为被覆盖目标 {target} 生成独占备份名（多个候选已存在）"
    )))
}

async fn remote_replace_finalize(
    session: &RawSftpSession,
    temp: &str,
    target: &str,
    overwrite: bool,
    transfer_id: u64,
) -> TxResult<()> {
    if overwrite {
        // OpenSSH supports posix-rename@openssh.com; use it for a true atomic
        // replace where available.
        if session
            .posix_rename(temp.to_string(), target.to_string())
            .await
            .is_ok()
        {
            return Ok(());
        }
        let backup = remote_unique_backup_name(session, target, transfer_id).await?;
        let mut owned_backup: Option<String> = None;
        if remote_lstat(session, target).await?.is_some() {
            if let Err(err) = session.rename(target.to_string(), backup.clone()).await {
                return Err(failed(format!(
                    "备份被覆盖目标失败：{}",
                    map_sftp_client_error(&err).1
                )));
            }
            owned_backup = Some(backup);
        }
        match session.rename(temp.to_string(), target.to_string()).await {
            Ok(_) => {
                if let Some(backup) = owned_backup {
                    let _ = session.remove(backup).await;
                }
                Ok(())
            }
            Err(err) => {
                if let Some(backup) = owned_backup {
                    if let Err(restore_err) =
                        session.rename(backup.clone(), target.to_string()).await
                    {
                        return Err(failed(format!(
                            "重命名临时文件到目标失败，且恢复原目标失败：{}；原目标备份保留在 {backup}（{}）",
                            map_sftp_client_error(&err).1,
                            map_sftp_client_error(&restore_err).1
                        )));
                    }
                }
                Err(failed(format!(
                    "重命名临时文件到目标失败（已恢复原目标）：{}",
                    map_sftp_client_error(&err).1
                )))
            }
        }
    } else {
        session
            .rename(temp.to_string(), target.to_string())
            .await
            .map(|_| ())
            .map_err(|err| {
                failed(format!(
                    "重命名临时文件到目标失败：{}",
                    map_sftp_client_error(&err).1
                ))
            })
    }
}

async fn local_lstat(path: &Path) -> TxResult<Option<std::fs::Metadata>> {
    match tokio::fs::symlink_metadata(path).await {
        Ok(meta) => Ok(Some(meta)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(failed(format!(
            "读取本地路径失败 {}：{err}",
            path.display()
        ))),
    }
}

async fn local_unique_path(target: &Path, is_dir: bool) -> TxResult<PathBuf> {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "item".to_string());
    let (stem, ext) = if !is_dir {
        if let Some((stem, ext)) = name.rsplit_once('.') {
            if !stem.is_empty() {
                (stem.to_string(), Some(ext.to_string()))
            } else {
                (name.clone(), None)
            }
        } else {
            (name.clone(), None)
        }
    } else {
        (name.clone(), None)
    };
    for index in 1..=9999u32 {
        let candidate_name = match &ext {
            Some(ext) => format!("{stem} ({index}).{ext}"),
            None => format!("{stem} ({index})"),
        };
        let candidate = parent.join(candidate_name);
        if local_lstat(&candidate).await?.is_none() {
            return Ok(candidate);
        }
    }
    Err(failed(format!(
        "无法为本地目标 {} 生成不冲突的改名路径",
        target.display()
    )))
}

async fn local_unique_backup_path(target: &Path, transfer_id: u64) -> TxResult<PathBuf> {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let name = temp_counter_name(target);
    for attempt in 1..=1000u32 {
        let candidate = if attempt == 1 {
            parent.join(format!(".termpier-old-{transfer_id}-{name}"))
        } else {
            parent.join(format!(".termpier-old-{transfer_id}-{name}-{attempt}"))
        };
        if local_lstat(&candidate).await?.is_none() {
            return Ok(candidate);
        }
    }
    Err(failed(format!(
        "无法为本地被覆盖目标 {} 生成独占备份名（多个候选已存在）",
        target.display()
    )))
}

async fn local_replace_finalize(
    temp: &Path,
    target: &Path,
    overwrite: bool,
    transfer_id: u64,
) -> TxResult<()> {
    let target_exists = tokio::fs::symlink_metadata(target).await.is_ok();
    if overwrite && target_exists {
        let backup = local_unique_backup_path(target, transfer_id).await?;
        tokio::fs::rename(target, &backup)
            .await
            .map_err(|err| failed(format!("备份本地被覆盖目标失败：{err}")))?;
        // Only this successful rename makes the uniquely named backup ours.
        match tokio::fs::rename(temp, target).await {
            Ok(()) => {
                let _ = tokio::fs::remove_file(&backup).await;
                Ok(())
            }
            Err(err) => {
                if let Err(restore_err) = tokio::fs::rename(&backup, target).await {
                    return Err(failed(format!(
                        "本地临时文件落盘失败，且恢复原目标失败：{err}；原目标备份保留在 {}（{restore_err}）",
                        backup.display()
                    )));
                }
                Err(failed(format!(
                    "本地临时文件落盘失败（已恢复原目标）：{err}"
                )))
            }
        }
    } else {
        tokio::fs::rename(temp, target)
            .await
            .map_err(|err| failed(format!("本地临时文件原子落盘失败：{err}")))
    }
}

fn temp_counter_name(target: &Path) -> String {
    target
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "item".to_string())
}

#[derive(Clone, Debug)]
struct RemoteTargetVersion {
    size: u64,
    modified: Option<u32>,
    permissions: Option<u32>,
}

fn is_same_or_descendant_path(root: &str, path: &str) -> bool {
    if root == path {
        return true;
    }
    match path.strip_prefix(root) {
        Some(rest) => rest.starts_with('/'),
        None => false,
    }
}

struct RemoteResolved {
    path: String,
    overwrite: bool,
    expected: Option<RemoteTargetVersion>,
}

struct LocalResolved {
    path: PathBuf,
    overwrite: bool,
}

impl TransferCtx {
    async fn resolve_remote_target(
        &mut self,
        target: &str,
        expected_dir: bool,
        source_path: &str,
    ) -> TxResult<Option<RemoteResolved>> {
        let Some(attrs) = remote_lstat(self.session.as_ref(), target).await? else {
            return Ok(Some(RemoteResolved {
                path: target.to_string(),
                overwrite: false,
                expected: None,
            }));
        };
        if expected_dir && attrs.is_dir() {
            return Ok(Some(RemoteResolved {
                path: target.to_string(),
                overwrite: false,
                expected: None,
            }));
        }
        let name = remote_basename(target).unwrap_or_else(|_| target.to_string());
        let decision = self
            .ask_conflict(&name, source_path, target, false, attrs.size)
            .await?;
        match decision {
            SftpConflictResolution::Skip => {
                self.skip(Some(format!("已跳过同名目标：{target}")));
                Ok(None)
            }
            SftpConflictResolution::Rename => {
                let new_path =
                    remote_unique_path(self.session.as_ref(), target, expected_dir).await?;
                self.warn(format!("同名目标已改名为：{new_path}"));
                Ok(Some(RemoteResolved {
                    path: new_path,
                    overwrite: false,
                    expected: None,
                }))
            }
            SftpConflictResolution::Overwrite => {
                if expected_dir && !attrs.is_dir() {
                    return Err(failed(format!(
                        "目标已存在且不是目录，不能用目录覆盖：{target}"
                    )));
                }
                if !expected_dir && attrs.is_dir() {
                    return Err(failed(format!(
                        "目标已存在且是目录，不能用文件覆盖：{target}"
                    )));
                }
                Ok(Some(RemoteResolved {
                    path: target.to_string(),
                    overwrite: true,
                    expected: Some(RemoteTargetVersion {
                        size: attrs.size.unwrap_or(0),
                        modified: attrs.mtime,
                        permissions: attrs.permissions,
                    }),
                }))
            }
        }
    }

    async fn resolve_local_target(
        &mut self,
        target: &Path,
        expected_dir: bool,
        source_path: &str,
    ) -> TxResult<Option<LocalResolved>> {
        let Some(meta) = local_lstat(target).await? else {
            return Ok(Some(LocalResolved {
                path: target.to_path_buf(),
                overwrite: false,
            }));
        };
        if expected_dir && meta.is_dir() {
            return Ok(Some(LocalResolved {
                path: target.to_path_buf(),
                overwrite: false,
            }));
        }
        let name = target
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| target.display().to_string());
        let decision = self
            .ask_conflict(
                &name,
                source_path,
                &target.display().to_string(),
                true,
                Some(meta.len()),
            )
            .await?;
        match decision {
            SftpConflictResolution::Skip => {
                self.skip(Some(format!("同名冲突，已跳过：{}", target.display())));
                Ok(None)
            }
            SftpConflictResolution::Rename => {
                let new_path = local_unique_path(target, expected_dir).await?;
                self.warn(format!("同名冲突，已改名为：{}", new_path.display()));
                Ok(Some(LocalResolved {
                    path: new_path,
                    overwrite: false,
                }))
            }
            SftpConflictResolution::Overwrite => {
                if expected_dir && !meta.is_dir() {
                    return Err(failed(format!(
                        "本地目标已存在且不是目录，不能用目录覆盖：{}",
                        target.display()
                    )));
                }
                if !expected_dir && meta.is_dir() {
                    return Err(failed(format!(
                        "本地目标已存在且是目录，不能用文件覆盖：{}",
                        target.display()
                    )));
                }
                Ok(Some(LocalResolved {
                    path: target.to_path_buf(),
                    overwrite: true,
                }))
            }
        }
    }
}

async fn local_hash_and_size(path: &Path) -> TxResult<(u64, String)> {
    let mut file = tokio::fs::File::open(path)
        .await
        .map_err(|err| failed(format!("读取本地临时文件失败 {}：{err}", path.display())))?;
    let mut sha = Sha256::new();
    let mut offset = 0u64;
    let mut buf = vec![0u8; CHUNK_SIZE];
    loop {
        let n = file
            .read(&mut buf)
            .await
            .map_err(|err| failed(format!("读取本地临时文件失败：{err}")))?;
        if n == 0 {
            break;
        }
        sha.update(&buf[..n]);
        offset += n as u64;
    }
    Ok((offset, hex_digest(&sha.finalize())))
}

async fn remote_hash_and_size(session: &RawSftpSession, path: &str) -> TxResult<(u64, String)> {
    let handle = session
        .open(path.to_string(), OpenFlags::READ, FileAttributes::default())
        .await
        .map_err(sftp_failed)?
        .handle;
    let mut sha = Sha256::new();
    let mut offset = 0u64;
    loop {
        let result = session
            .read(handle.clone(), offset, CHUNK_SIZE as u32)
            .await;
        match result {
            Ok(data) => {
                if data.data.is_empty() {
                    break;
                }
                sha.update(&data.data);
                offset += data.data.len() as u64;
            }
            Err(err) if is_sftp_eof(&err) => break,
            Err(err) => {
                let _ = session.close(handle.clone()).await;
                return Err(sftp_failed(err));
            }
        }
    }
    session.close(handle).await.map_err(sftp_failed)?;
    Ok((offset, hex_digest(&sha.finalize())))
}

async fn upload_file(
    ctx: &mut TransferCtx,
    local: &Path,
    target: &str,
    overwrite: bool,
    size: u64,
) -> TxResult<()> {
    ctx.checkpoint().await?;
    let session = Arc::clone(&ctx.session);
    let (temp, handle) = create_remote_temp_exclusive(&session, target, ctx.transfer_id).await?;
    let mut sha = Sha256::new();
    let mut offset = 0u64;
    let mut file = match tokio::fs::File::open(local).await {
        Ok(f) => f,
        Err(err) => {
            let _ = session.close(handle.clone()).await;
            cleanup_owned_remote_temp(
                &session,
                &temp,
                offset,
                &hex_digest(&sha.clone().finalize()),
            )
            .await;
            return Err(failed(format!(
                "打开本地文件失败 {}：{err}",
                local.display()
            )));
        }
    };
    let mut buf = vec![0u8; CHUNK_SIZE];
    let mut abort: Option<TxErr> = None;
    loop {
        if let Err(err) = ctx.checkpoint().await {
            abort = Some(err);
            break;
        }
        let n = match file.read(&mut buf).await {
            Ok(n) => n,
            Err(err) => {
                abort = Some(failed(format!("读取本地文件失败：{err}")));
                break;
            }
        };
        if n == 0 {
            break;
        }
        if let Err(err) = session
            .write(handle.clone(), offset, buf[..n].to_vec())
            .await
        {
            abort = Some(sftp_failed(err));
            break;
        }
        sha.update(&buf[..n]);
        offset += n as u64;
        ctx.bytes_done += n as u64;
        ctx.emit_progress(false).await;
    }
    let close_result = session.close(handle).await;
    let partial_sha = hex_digest(&sha.clone().finalize());
    if let Some(err) = abort {
        cleanup_owned_remote_temp(&session, &temp, offset, &partial_sha).await;
        return Err(err);
    }
    if let Err(err) = close_result {
        cleanup_owned_remote_temp(&session, &temp, offset, &partial_sha).await;
        return Err(sftp_failed(err));
    }
    if offset != size {
        cleanup_owned_remote_temp(&session, &temp, offset, &partial_sha).await;
        return Err(failed(format!(
            "本地文件大小在传输期间变化（期望 {size} 字节，实际读取 {offset} 字节）；目标未替换"
        )));
    }
    ctx.set_phase(SftpTransferPhase::Verifying).await;
    let local_hex = hex_digest(&sha.finalize());
    let (remote_size, remote_hex) = match remote_hash_and_size(&session, &temp).await {
        Ok(v) => v,
        Err(err) => {
            cleanup_owned_remote_temp(&session, &temp, offset, &local_hex).await;
            return Err(err);
        }
    };
    if remote_size != offset || remote_hex != local_hex {
        cleanup_owned_remote_temp(&session, &temp, offset, &local_hex).await;
        return Err(failed(format!(
            "上传校验失败：本地 {offset} 字节 SHA-256 {local_hex}，远端临时文件 {remote_size} 字节 SHA-256 {remote_hex}；目标未替换"
        )));
    }
    if let Err(err) =
        remote_replace_finalize(&session, &temp, target, overwrite, ctx.transfer_id).await
    {
        cleanup_owned_remote_temp(&session, &temp, offset, &local_hex).await;
        return Err(err);
    }
    ctx.set_phase(SftpTransferPhase::Running).await;
    ctx.final_path(target.to_string());
    ctx.summary.transferred += 1;
    Ok(())
}

async fn download_file(
    ctx: &mut TransferCtx,
    source: &str,
    target: &Path,
    overwrite: bool,
    size: u64,
) -> TxResult<()> {
    ctx.checkpoint().await?;
    let session = Arc::clone(&ctx.session);
    let counter = ctx.next_temp();
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let handle = match session
        .open(
            source.to_string(),
            OpenFlags::READ,
            FileAttributes::default(),
        )
        .await
    {
        Ok(h) => h.handle,
        Err(err) => return Err(sftp_failed(err)),
    };
    let (temp, mut file) = match create_local_temp_exclusive(parent, ctx.transfer_id, counter).await
    {
        Ok(v) => v,
        Err(err) => {
            let _ = session.close(handle.clone()).await;
            return Err(err);
        }
    };
    let mut sha = Sha256::new();
    let mut offset = 0u64;
    let mut abort: Option<TxErr> = None;
    loop {
        if let Err(err) = ctx.checkpoint().await {
            abort = Some(err);
            break;
        }
        let data = match session
            .read(handle.clone(), offset, CHUNK_SIZE as u32)
            .await
        {
            Ok(data) => data.data.to_vec(),
            Err(err) if is_sftp_eof(&err) => break,
            Err(err) => {
                abort = Some(sftp_failed(err));
                break;
            }
        };
        if data.is_empty() {
            break;
        }
        if offset + data.len() as u64 > size {
            abort = Some(failed(format!(
                "远端文件在传输期间变长（原大小 {size} 字节）；目标未替换"
            )));
            break;
        }
        if let Err(err) = file.write_all(&data).await {
            abort = Some(failed(format!("写入本地临时文件失败：{err}")));
            break;
        }
        sha.update(&data);
        offset += data.len() as u64;
        ctx.bytes_done += data.len() as u64;
        ctx.emit_progress(false).await;
    }
    let close_result = session.close(handle).await;
    if let Err(err) = file.flush().await {
        if abort.is_none() {
            abort = Some(failed(format!("刷新本地临时文件失败：{err}")));
        }
    }
    let _ = file.sync_all().await;
    drop(file);
    let partial_sha = hex_digest(&sha.clone().finalize());
    if let Some(err) = abort {
        cleanup_owned_local_temp(&temp, offset, &partial_sha).await;
        return Err(err);
    }
    if let Err(err) = close_result {
        cleanup_owned_local_temp(&temp, offset, &partial_sha).await;
        return Err(sftp_failed(err));
    }
    if offset != size {
        cleanup_owned_local_temp(&temp, offset, &partial_sha).await;
        return Err(failed(format!(
            "远端文件提前结束（期望 {size} 字节，实际读取 {offset} 字节）；目标未创建"
        )));
    }
    ctx.set_phase(SftpTransferPhase::Verifying).await;
    let source_hex = hex_digest(&sha.finalize());
    let (local_size, local_hex) = match local_hash_and_size(&temp).await {
        Ok(v) => v,
        Err(err) => {
            return Err(err);
        }
    };
    if local_size != offset || local_hex != source_hex {
        cleanup_owned_local_temp(&temp, offset, &source_hex).await;
        return Err(failed(format!(
            "下载校验失败：远端 {offset} 字节 SHA-256 {source_hex}，本地临时文件 {local_size} 字节 SHA-256 {local_hex}；目标未替换"
        )));
    }
    let source_now = remote_lstat(&session, source).await?;
    if source_now
        .as_ref()
        .is_none_or(|attrs| attrs.is_symlink() || attrs.size.unwrap_or(0) != size)
    {
        cleanup_owned_local_temp(&temp, offset, &source_hex).await;
        return Err(failed("远端源文件在传输期间变化或变为符号链接；目标未替换"));
    }
    if local_lstat(target).await?.is_some() && !overwrite {
        cleanup_owned_local_temp(&temp, offset, &source_hex).await;
        return Err(failed(format!(
            "本地目标在传输期间出现，拒绝静默覆盖：{}；临时文件已清理，请重试",
            target.display()
        )));
    }
    if let Err(err) = local_replace_finalize(&temp, target, overwrite, ctx.transfer_id).await {
        cleanup_owned_local_temp(&temp, offset, &source_hex).await;
        return Err(err);
    }
    ctx.set_phase(SftpTransferPhase::Running).await;
    ctx.final_path(target.display().to_string());
    ctx.summary.transferred += 1;
    Ok(())
}

async fn copy_remote_file(
    ctx: &mut TransferCtx,
    source: &str,
    target: &str,
    overwrite: bool,
    size: u64,
    expected_target: Option<RemoteTargetVersion>,
) -> TxResult<()> {
    ctx.checkpoint().await?;
    let session = Arc::clone(&ctx.session);
    let source_handle = match session
        .open(
            source.to_string(),
            OpenFlags::READ,
            FileAttributes::default(),
        )
        .await
    {
        Ok(h) => h.handle,
        Err(err) => return Err(sftp_failed(err)),
    };
    let (temp, dest_handle) =
        match create_remote_temp_exclusive(&session, target, ctx.transfer_id).await {
            Ok(v) => v,
            Err(err) => {
                let _ = session.close(source_handle).await;
                return Err(err);
            }
        };
    let mut sha = Sha256::new();
    let mut offset = 0u64;
    let mut abort: Option<TxErr> = None;
    loop {
        if let Err(err) = ctx.checkpoint().await {
            abort = Some(err);
            break;
        }
        let data = match session
            .read(source_handle.clone(), offset, CHUNK_SIZE as u32)
            .await
        {
            Ok(data) => data.data.to_vec(),
            Err(err) if is_sftp_eof(&err) => break,
            Err(err) => {
                abort = Some(sftp_failed(err));
                break;
            }
        };
        if data.is_empty() {
            break;
        }
        if let Err(err) = session
            .write(dest_handle.clone(), offset, data.clone())
            .await
        {
            abort = Some(sftp_failed(err));
            break;
        }
        sha.update(&data);
        offset += data.len() as u64;
        ctx.bytes_done += data.len() as u64;
        ctx.emit_progress(false).await;
    }
    let src_close = session.close(source_handle).await;
    let dst_close = session.close(dest_handle).await;
    let partial_sha = hex_digest(&sha.clone().finalize());
    if let Some(err) = abort {
        cleanup_owned_remote_temp(&session, &temp, offset, &partial_sha).await;
        return Err(err);
    }
    if let Err(err) = src_close.or(dst_close) {
        cleanup_owned_remote_temp(&session, &temp, offset, &partial_sha).await;
        return Err(sftp_failed(err));
    }
    if offset != size {
        cleanup_owned_remote_temp(&session, &temp, offset, &partial_sha).await;
        return Err(failed(format!(
            "远端源文件大小在复制期间变化（期望 {size}，实际 {offset}）；目标未替换"
        )));
    }
    ctx.set_phase(SftpTransferPhase::Verifying).await;
    let source_hex = hex_digest(&sha.finalize());
    let (temp_size, temp_hex) = match remote_hash_and_size(&session, &temp).await {
        Ok(v) => v,
        Err(err) => {
            cleanup_owned_remote_temp(&session, &temp, offset, &source_hex).await;
            return Err(err);
        }
    };
    if temp_size != offset || temp_hex != source_hex {
        cleanup_owned_remote_temp(&session, &temp, offset, &source_hex).await;
        return Err(failed(format!(
            "远端复制校验失败：源 {offset} 字节 SHA-256 {source_hex}，目标临时文件 {temp_size} 字节 SHA-256 {temp_hex}；源文件保留，目标未替换"
        )));
    }
    if let Some(expected) = &expected_target {
        let now = remote_lstat(&session, target).await?;
        let changed = match &now {
            None => true,
            Some(attrs) => {
                attrs.size.unwrap_or(0) != expected.size
                    || attrs.mtime != expected.modified
                    || attrs.permissions != expected.permissions
            }
        };
        if changed {
            cleanup_owned_remote_temp(&session, &temp, offset, &source_hex).await;
            return Err(failed(format!(
                "覆盖确认后目标已变化（消失或大小/权限/修改时间与确认时不一致）；未覆盖，目标与源均保留：{target}"
            )));
        }
    }
    if let Err(err) =
        remote_replace_finalize(&session, &temp, target, overwrite, ctx.transfer_id).await
    {
        cleanup_owned_remote_temp(&session, &temp, offset, &source_hex).await;
        return Err(err);
    }
    ctx.set_phase(SftpTransferPhase::Running).await;
    ctx.final_path(target.to_string());
    ctx.summary.transferred += 1;
    Ok(())
}

#[derive(Clone, Debug)]
enum UploadOp {
    Dir(String),
    File {
        local: PathBuf,
        remote: String,
        overwrite: bool,
        size: u64,
    },
}

#[derive(Clone, Debug)]
enum DownloadOp {
    Dir(PathBuf),
    File {
        remote: String,
        local: PathBuf,
        overwrite: bool,
        size: u64,
    },
}

#[derive(Clone, Debug)]
enum RemoteCopyOp {
    Dir(String),
    File {
        source: String,
        target: String,
        overwrite: bool,
        size: u64,
        expected_target: Option<RemoteTargetVersion>,
    },
}

fn plan_upload_entry<'a>(
    ctx: &'a mut TransferCtx,
    local: PathBuf,
    remote_parent: String,
    depth: usize,
    top: bool,
    ops: &'a mut Vec<UploadOp>,
    total: &'a mut u64,
) -> Pin<Box<dyn Future<Output = TxResult<()>> + Send + 'a>> {
    Box::pin(async move {
        ctx.checkpoint().await?;
        if depth > MAX_RECURSION_DEPTH {
            ctx.fail(format!("本地目录递归层级超过上限：{}", local.display()));
            return Ok(());
        }
        let meta = match tokio::fs::symlink_metadata(&local).await {
            Ok(meta) => meta,
            Err(err) => {
                let message = format!("读取本地路径失败 {}：{err}", local.display());
                if top {
                    return Err(failed(message));
                }
                ctx.fail(message);
                return Ok(());
            }
        };
        if meta.file_type().is_symlink() {
            if top {
                return Err(failed(format!(
                    "符号链接不跟随，未传输：{}",
                    local.display()
                )));
            }
            ctx.skip(Some(format!(
                "符号链接不跟随，已跳过本地链接：{}",
                local.display()
            )));
            return Ok(());
        }
        let name = local
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        if name.is_empty() || name == "." || name == ".." || name.contains('\0') {
            let message = format!("本地条目名称不能安全映射到远端：{}", local.display());
            if top {
                return Err(failed(message));
            }
            ctx.fail(message);
            return Ok(());
        }
        let remote_base = remote_join(&remote_parent, &name);
        let source_display = local.display().to_string();
        if meta.is_dir() {
            let Some(resolved) = ctx
                .resolve_remote_target(&remote_base, true, &source_display)
                .await?
            else {
                return Ok(());
            };
            ops.push(UploadOp::Dir(resolved.path.clone()));
            let mut children = Vec::new();
            match tokio::fs::read_dir(&local).await {
                Ok(mut rd) => loop {
                    match rd.next_entry().await {
                        Ok(Some(entry)) => children.push(entry.path()),
                        Ok(None) => break,
                        Err(err) => {
                            ctx.fail(format!("读取本地目录失败 {}：{err}", local.display()));
                            break;
                        }
                    }
                },
                Err(err) => {
                    ctx.fail(format!("读取本地目录失败 {}：{err}", local.display()));
                    return Ok(());
                }
            }
            children.sort();
            for child in children {
                plan_upload_entry(
                    ctx,
                    child,
                    resolved.path.clone(),
                    depth + 1,
                    false,
                    ops,
                    total,
                )
                .await?;
            }
        } else if meta.is_file() {
            let Some(resolved) = ctx
                .resolve_remote_target(&remote_base, false, &source_display)
                .await?
            else {
                return Ok(());
            };
            let file_count = ops
                .iter()
                .filter(|op| matches!(op, UploadOp::File { .. }))
                .count();
            if file_count >= MAX_PLANNED_FILES {
                ctx.fail(format!(
                    "单次传输文件数超过上限 {MAX_PLANNED_FILES}，剩余条目已跳过"
                ));
                return Ok(());
            }
            let size = meta.len();
            *total = total.saturating_add(size);
            ops.push(UploadOp::File {
                local,
                remote: resolved.path,
                overwrite: resolved.overwrite,
                size,
            });
        } else {
            ctx.skip(Some(format!(
                "不支持的本地条目类型，已跳过：{}",
                local.display()
            )));
        }
        Ok(())
    })
}

fn plan_download_entry<'a>(
    ctx: &'a mut TransferCtx,
    remote: String,
    local_parent: PathBuf,
    depth: usize,
    top: bool,
    ops: &'a mut Vec<DownloadOp>,
    total: &'a mut u64,
) -> Pin<Box<dyn Future<Output = TxResult<()>> + Send + 'a>> {
    Box::pin(async move {
        ctx.checkpoint().await?;
        if depth > MAX_RECURSION_DEPTH {
            ctx.fail(format!("远端目录递归层级超过上限：{remote}"));
            return Ok(());
        }
        let attrs = match remote_lstat(ctx.session.as_ref(), &remote).await {
            Ok(Some(attrs)) => attrs,
            Ok(None) => {
                let message = format!("远端源不存在：{remote}");
                if top {
                    return Err(failed(message));
                }
                ctx.fail(message);
                return Ok(());
            }
            Err(TxErr::Cancelled) => return Err(TxErr::Cancelled),
            Err(TxErr::Failed(message)) => {
                if top {
                    return Err(failed(message));
                }
                ctx.fail(message);
                return Ok(());
            }
        };
        if attrs.is_symlink() {
            if top {
                return Err(failed(format!("符号链接不跟随，未下载：{remote}")));
            }
            ctx.skip(Some(format!("符号链接不跟随，已跳过远端链接：{remote}")));
            return Ok(());
        }
        let name = match remote_basename(&remote) {
            Ok(name) => name,
            Err(message) => {
                if top {
                    return Err(failed(message));
                }
                ctx.fail(message);
                return Ok(());
            }
        };
        let local_name = match safe_local_component(&name) {
            Ok(name) => name,
            Err(message) => {
                ctx.fail(message);
                return Ok(());
            }
        };
        let local_base = local_parent.join(local_name);
        let source_display = remote.clone();
        if attrs.is_dir() {
            let Some(resolved) = ctx
                .resolve_local_target(&local_base, true, &source_display)
                .await?
            else {
                return Ok(());
            };
            ops.push(DownloadOp::Dir(resolved.path.clone()));
            let (_, mut entries, truncated) =
                match sftp_list_directory(Arc::clone(&ctx.session), Some(remote.clone())).await {
                    Ok(v) => v,
                    Err((_, message)) => {
                        ctx.fail(message);
                        return Ok(());
                    }
                };
            if truncated {
                ctx.fail(format!(
                    "远端目录条目超过 4096 上限，拒绝不完整递归下载：{remote}"
                ));
                return Ok(());
            }
            entries.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
            for entry in entries {
                if entry.kind == SftpEntryKind::Symlink {
                    ctx.skip(Some(format!(
                        "符号链接不跟随，已跳过远端链接：{}",
                        remote_join(&remote, &entry.name)
                    )));
                    continue;
                }
                if entry.kind == SftpEntryKind::Other {
                    ctx.skip(Some(format!(
                        "不支持的远端条目类型，已跳过：{}",
                        remote_join(&remote, &entry.name)
                    )));
                    continue;
                }
                let child_remote = remote_join(&remote, &entry.name);
                plan_download_entry(
                    ctx,
                    child_remote,
                    resolved.path.clone(),
                    depth + 1,
                    false,
                    ops,
                    total,
                )
                .await?;
            }
        } else if attrs.is_regular() {
            let Some(resolved) = ctx
                .resolve_local_target(&local_base, false, &source_display)
                .await?
            else {
                return Ok(());
            };
            let file_count = ops
                .iter()
                .filter(|op| matches!(op, DownloadOp::File { .. }))
                .count();
            if file_count >= MAX_PLANNED_FILES {
                ctx.fail(format!(
                    "单次传输文件数超过上限 {MAX_PLANNED_FILES}，剩余条目已跳过"
                ));
                return Ok(());
            }
            let size = attrs.size.unwrap_or(0);
            *total = total.saturating_add(size);
            ops.push(DownloadOp::File {
                remote,
                local: resolved.path,
                overwrite: resolved.overwrite,
                size,
            });
        } else {
            ctx.skip(Some(format!("不支持的远端条目类型，已跳过：{remote}")));
        }
        Ok(())
    })
}

fn plan_remote_copy_entry<'a>(
    ctx: &'a mut TransferCtx,
    source: String,
    dest_dir: String,
    depth: usize,
    ops: &'a mut Vec<RemoteCopyOp>,
    total: &'a mut u64,
    complete: &'a mut bool,
) -> Pin<Box<dyn Future<Output = TxResult<()>> + Send + 'a>> {
    Box::pin(async move {
        ctx.checkpoint().await?;
        if depth > MAX_RECURSION_DEPTH {
            ctx.fail(format!("远端目录递归层级超过上限：{source}"));
            *complete = false;
            return Ok(());
        }
        let attrs = match remote_lstat(ctx.session.as_ref(), &source).await {
            Ok(Some(attrs)) => attrs,
            Ok(None) => {
                ctx.fail(format!("远端源不存在：{source}"));
                *complete = false;
                return Ok(());
            }
            Err(err) => return Err(err),
        };
        if attrs.is_symlink() {
            ctx.skip(Some(format!("符号链接不跟随，已跳过远端链接：{source}")));
            *complete = false;
            return Ok(());
        }
        let name = match remote_basename(&source) {
            Ok(name) => name,
            Err(message) => {
                ctx.fail(message);
                *complete = false;
                return Ok(());
            }
        };
        let base_target = remote_join(&dest_dir, &name);
        if attrs.is_dir() {
            let Some(resolved) = ctx
                .resolve_remote_target(&base_target, true, &source)
                .await?
            else {
                *complete = false;
                return Ok(());
            };
            if is_same_or_descendant_path(&source, &resolved.path) {
                ctx.fail(format!(
                    "不能把目录复制/移动到自身或其子目录内：{source} -> {0}；已跳过该目录",
                    resolved.path
                ));
                *complete = false;
                return Ok(());
            }
            ops.push(RemoteCopyOp::Dir(resolved.path.clone()));
            let (_, mut entries, truncated) =
                match sftp_list_directory(Arc::clone(&ctx.session), Some(source.clone())).await {
                    Ok(v) => v,
                    Err((_, message)) => {
                        ctx.fail(message);
                        *complete = false;
                        return Ok(());
                    }
                };
            if truncated {
                ctx.fail(format!(
                    "远端目录条目超过 4096 上限，拒绝不完整递归复制：{source}"
                ));
                *complete = false;
                return Ok(());
            }
            entries.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
            for entry in entries {
                let child_source = remote_join(&source, &entry.name);
                if entry.kind == SftpEntryKind::Other {
                    ctx.skip(Some(format!(
                        "不支持的远端条目类型，已跳过：{child_source}"
                    )));
                    *complete = false;
                    continue;
                }
                plan_remote_copy_entry(
                    ctx,
                    child_source,
                    resolved.path.clone(),
                    depth + 1,
                    ops,
                    total,
                    complete,
                )
                .await?;
            }
        } else if attrs.is_regular() {
            let Some(resolved) = ctx
                .resolve_remote_target(&base_target, false, &source)
                .await?
            else {
                *complete = false;
                return Ok(());
            };
            if resolved.path == source {
                ctx.skip(Some(format!("源与粘贴目标相同，已跳过：{source}")));
                *complete = false;
                return Ok(());
            }
            let file_count = ops
                .iter()
                .filter(|op| matches!(op, RemoteCopyOp::File { .. }))
                .count();
            if file_count >= MAX_PLANNED_FILES {
                ctx.fail(format!(
                    "单次传输文件数超过上限 {MAX_PLANNED_FILES}，剩余条目已跳过"
                ));
                *complete = false;
                return Ok(());
            }
            let size = attrs.size.unwrap_or(0);
            *total = total.saturating_add(size);
            ops.push(RemoteCopyOp::File {
                source,
                target: resolved.path,
                overwrite: resolved.overwrite,
                size,
                expected_target: resolved.expected,
            });
        } else {
            ctx.skip(Some(format!("不支持的远端条目类型，已跳过：{source}")));
            *complete = false;
        }
        Ok(())
    })
}

async fn execute_upload_ops(ctx: &mut TransferCtx, ops: &[UploadOp]) -> TxResult<bool> {
    let mut all_ok = true;
    for op in ops {
        ctx.checkpoint().await?;
        match op {
            UploadOp::Dir(path) => {
                if let Err(TxErr::Failed(message)) =
                    ensure_remote_dir(ctx.session.as_ref(), path).await
                {
                    ctx.fail(message);
                    all_ok = false;
                } else {
                    ctx.final_path(path.clone());
                }
            }
            UploadOp::File {
                local,
                remote,
                overwrite,
                size,
            } => match upload_file(ctx, local, remote, *overwrite, *size).await {
                Ok(()) => {}
                Err(TxErr::Cancelled) => return Err(TxErr::Cancelled),
                Err(TxErr::Failed(message)) => {
                    ctx.fail(message);
                    all_ok = false;
                }
            },
        }
    }
    Ok(all_ok)
}

async fn execute_download_ops(ctx: &mut TransferCtx, ops: &[DownloadOp]) -> TxResult<bool> {
    let mut all_ok = true;
    for op in ops {
        ctx.checkpoint().await?;
        match op {
            DownloadOp::Dir(path) => {
                if let Err(err) = tokio::fs::create_dir_all(path).await {
                    ctx.fail(format!("创建本地目录失败 {}：{err}", path.display()));
                    all_ok = false;
                } else {
                    ctx.final_path(path.display().to_string());
                }
            }
            DownloadOp::File {
                remote,
                local,
                overwrite,
                size,
            } => match download_file(ctx, remote, local, *overwrite, *size).await {
                Ok(()) => {}
                Err(TxErr::Cancelled) => return Err(TxErr::Cancelled),
                Err(TxErr::Failed(message)) => {
                    ctx.fail(message);
                    all_ok = false;
                }
            },
        }
    }
    Ok(all_ok)
}

async fn execute_remote_copy_ops(ctx: &mut TransferCtx, ops: &[RemoteCopyOp]) -> TxResult<bool> {
    let mut all_ok = true;
    for op in ops {
        ctx.checkpoint().await?;
        match op {
            RemoteCopyOp::Dir(path) => {
                if let Err(TxErr::Failed(message)) =
                    ensure_remote_dir(ctx.session.as_ref(), path).await
                {
                    ctx.fail(message);
                    all_ok = false;
                } else {
                    ctx.final_path(path.clone());
                }
            }
            RemoteCopyOp::File {
                source,
                target,
                overwrite,
                size,
                expected_target,
            } => match copy_remote_file(
                ctx,
                source,
                target,
                *overwrite,
                *size,
                expected_target.clone(),
            )
            .await
            {
                Ok(()) => {}
                Err(TxErr::Cancelled) => return Err(TxErr::Cancelled),
                Err(TxErr::Failed(message)) => {
                    ctx.fail(message);
                    all_ok = false;
                }
            },
        }
    }
    Ok(all_ok)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SourceTreeKind {
    Dir,
    File,
    Symlink,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SourceTreeEntry {
    path: String,
    kind: SourceTreeKind,
    size: u64,
    modified: Option<u32>,
    permissions: Option<u32>,
    sha256: Option<String>,
}

fn source_tree_kind(attrs: &FileAttributes) -> SourceTreeKind {
    if attrs.is_symlink() {
        SourceTreeKind::Symlink
    } else if attrs.is_dir() {
        SourceTreeKind::Dir
    } else if attrs.is_regular() {
        SourceTreeKind::File
    } else {
        SourceTreeKind::Other
    }
}

/// Snapshot the source tree/version BEFORE the copy starts. Only this planned
/// set may ever be considered for source deletion; later rescans are used
/// solely to detect change and abort, never to expand the delete set.
async fn snapshot_source_tree(
    session: Arc<RawSftpSession>,
    root: &str,
) -> TxResult<Vec<SourceTreeEntry>> {
    let mut entries: Vec<SourceTreeEntry> = Vec::new();
    let mut stack = vec![(root.to_string(), 0usize)];
    while let Some((path, depth)) = stack.pop() {
        if depth > MAX_RECURSION_DEPTH {
            return Err(failed(format!("远端源目录过深，未删除源：{root}")));
        }
        let Some(attrs) = remote_lstat(session.as_ref(), &path).await? else {
            return Err(failed(format!("记录源版本时源已不存在：{path}")));
        };
        let kind = source_tree_kind(&attrs);
        if kind == SourceTreeKind::Symlink || kind == SourceTreeKind::Other {
            entries.push(SourceTreeEntry {
                path,
                kind,
                size: attrs.size.unwrap_or(0),
                modified: attrs.mtime,
                permissions: attrs.permissions,
                sha256: None,
            });
            continue;
        }
        if kind == SourceTreeKind::Dir {
            entries.push(SourceTreeEntry {
                path: path.clone(),
                kind,
                size: attrs.size.unwrap_or(0),
                modified: attrs.mtime,
                permissions: attrs.permissions,
                sha256: None,
            });
            let (resolved, entries_in_dir, truncated) =
                sftp_list_directory(Arc::clone(&session), Some(path.clone()))
                    .await
                    .map_err(|(_, message)| failed(message))?;
            if resolved != path {
                return Err(failed(format!(
                    "源目录解析路径与确认路径不一致（可能为别名/链接）：{path} -> {resolved}；未删除源"
                )));
            }
            if truncated {
                return Err(failed(format!("远端源目录条目超过上限，未删除源：{path}")));
            }
            for entry in entries_in_dir {
                if entry.name == "."
                    || entry.name == ".."
                    || entry.name.contains('/')
                    || entry.name.contains('\0')
                {
                    return Err(failed(format!(
                        "源目录返回了非法条目名（可能越出确认子树）：{path} / {:?}；未删除源",
                        entry.name
                    )));
                }
                stack.push((remote_join(&resolved, &entry.name), depth + 1));
            }
        } else {
            let (size, sha) = remote_hash_and_size(&session, &path).await?;
            let Some(after) = remote_lstat(session.as_ref(), &path).await? else {
                return Err(failed(format!("读取源哈希期间源消失：{path}")));
            };
            if source_tree_kind(&after) != SourceTreeKind::File
                || after.size.unwrap_or(0) != size
                || after.mtime != attrs.mtime
                || after.permissions != attrs.permissions
            {
                return Err(failed(format!(
                    "记录源版本期间源发生变化：{path}；未删除源"
                )));
            }
            entries.push(SourceTreeEntry {
                path,
                kind,
                size,
                modified: after.mtime,
                permissions: after.permissions,
                sha256: Some(sha),
            });
        }
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(entries)
}

async fn verify_source_tree(
    session: Arc<RawSftpSession>,
    root: &str,
    expected: &[SourceTreeEntry],
) -> Result<(), String> {
    let now = snapshot_source_tree(session, root)
        .await
        .map_err(|err| match err {
            TxErr::Failed(message) => message,
            TxErr::Cancelled => "取消".to_string(),
        })?;
    if now == expected {
        Ok(())
    } else {
        Err("源路径/类型/大小/内容哈希/权限/修改时间与复制开始时快照不一致（出现新增、删除、替换或元数据变化）".to_string())
    }
}

async fn delete_verified_source_tree(
    session: Arc<RawSftpSession>,
    root: &str,
    expected: &[SourceTreeEntry],
    ops: &[RemoteCopyOp],
    control: &TransferControl,
) -> TxResult<()> {
    let prefix = if root.ends_with('/') {
        root.to_string()
    } else {
        format!("{root}/")
    };
    if !expected.iter().any(|entry| entry.path == root) {
        return Err(failed(format!("源版本快照不含根对象，放弃删除源：{root}")));
    }
    if expected
        .iter()
        .any(|entry| entry.kind == SourceTreeKind::Symlink)
    {
        return Err(failed(format!("源树含符号链接，未删除任何源条目：{root}")));
    }
    if expected.iter().any(|entry| {
        entry.path != root && !entry.path.starts_with(&prefix) || entry.path.contains("\0")
    }) {
        return Err(failed(format!(
            "源版本快照含确认子树之外的路径，放弃删除源：{root}"
        )));
    }
    let target_of: std::collections::HashMap<&str, &str> = ops
        .iter()
        .filter_map(|op| match op {
            RemoteCopyOp::File { source, target, .. } => Some((source.as_str(), target.as_str())),
            RemoteCopyOp::Dir(_) => None,
        })
        .collect();
    let mut files: Vec<&SourceTreeEntry> = expected
        .iter()
        .filter(|entry| entry.kind == SourceTreeKind::File)
        .collect();
    let mut dirs: Vec<&SourceTreeEntry> = expected
        .iter()
        .filter(|entry| entry.kind == SourceTreeKind::Dir)
        .collect();
    files.sort_by(|a, b| a.path.cmp(&b.path));
    dirs.sort_by(|a, b| {
        b.path
            .matches('/')
            .count()
            .cmp(&a.path.matches('/').count())
            .then_with(|| b.path.cmp(&a.path))
    });
    let mut removed = 0usize;
    for entry in files {
        if control.is_cancelled() {
            return Err(TxErr::Cancelled);
        }
        let Some(attrs) = remote_lstat(session.as_ref(), &entry.path).await? else {
            return Err(failed(format!(
                "删除源前复核发现源文件已消失：{}；停止删除源（已删除 {removed} 项，其余保留）",
                entry.path
            )));
        };
        if source_tree_kind(&attrs) != SourceTreeKind::File
            || attrs.size.unwrap_or(0) != entry.size
            || attrs.mtime != entry.modified
            || attrs.permissions != entry.permissions
        {
            return Err(failed(format!(
                "删除源前复核发现源文件属性已变化：{}；停止删除源（已删除 {removed} 项，其余保留）",
                entry.path
            )));
        }
        let (current_size, current_sha) = remote_hash_and_size(&session, &entry.path)
            .await
            .map_err(|err| match err {
                TxErr::Failed(message) => failed(format!(
                    "删除源前复核内容失败：{}：{message}；停止删除源（已删除 {removed} 项）",
                    entry.path
                )),
                TxErr::Cancelled => TxErr::Cancelled,
            })?;
        if current_size != entry.size || entry.sha256.as_deref() != Some(current_sha.as_str()) {
            return Err(failed(format!(
                "删除源前复核发现源文件内容已变化：{}；停止删除源（已删除 {removed} 项，其余保留）",
                entry.path
            )));
        }
        if let Some(target) = target_of.get(entry.path.as_str()) {
            let (target_size, target_sha) = remote_hash_and_size(&session, target)
                .await
                .map_err(|err| match err {
                    TxErr::Failed(message) => failed(format!(
                        "删除源前复核目标失败：{message}；停止删除源（已删除 {removed} 项，其余保留）"
                    )),
                    TxErr::Cancelled => TxErr::Cancelled,
                })?;
            if target_size != entry.size || entry.sha256.as_deref() != Some(target_sha.as_str()) {
                return Err(failed(format!(
                    "删除源前复核发现目标内容已被改写：{target}；停止删除源（已删除 {removed} 项，其余保留）"
                )));
            }
        }
        session.remove(entry.path.clone()).await.map_err(|err| {
            failed(format!(
                "删除已校验复制的源文件失败 {}：{}；停止删除源（已删除 {removed} 项，其余保留）",
                entry.path,
                map_sftp_client_error(&err).1
            ))
        })?;
        removed += 1;
    }
    for entry in dirs {
        if control.is_cancelled() {
            return Err(TxErr::Cancelled);
        }
        let Some(attrs) = remote_lstat(session.as_ref(), &entry.path).await? else {
            return Err(failed(format!(
                "删除源目录前复核发现目录已消失：{}；停止删除源（已删除 {removed} 项）",
                entry.path
            )));
        };
        if source_tree_kind(&attrs) != SourceTreeKind::Dir {
            return Err(failed(format!(
                "删除源目录前复核发现对象已换型：{}；停止删除源（已删除 {removed} 项）",
                entry.path
            )));
        }
        session.rmdir(entry.path.clone()).await.map_err(|err| {
            failed(format!(
                "删除源目录失败（可能新增条目/非空，已保留剩余源）：{}：{}；已删除 {removed} 项",
                entry.path,
                map_sftp_client_error(&err).1
            ))
        })?;
        removed += 1;
    }
    Ok(())
}

async fn source_total(session: &Arc<RawSftpSession>, path: &str) -> u64 {
    match remote_lstat(session.as_ref(), path).await {
        Ok(Some(attrs)) if attrs.is_symlink() => 0,
        Ok(Some(attrs)) if attrs.is_regular() => attrs.size.unwrap_or(0),
        Ok(Some(attrs)) if attrs.is_dir() => {
            let mut total = 0u64;
            let mut stack = vec![(path.to_string(), 0usize)];
            while let Some((dir, depth)) = stack.pop() {
                if depth > MAX_RECURSION_DEPTH {
                    continue;
                }
                let Ok((_, entries, truncated)) =
                    sftp_list_directory(Arc::clone(session), Some(dir.clone())).await
                else {
                    continue;
                };
                if truncated {
                    continue;
                }
                for entry in entries {
                    match entry.kind {
                        SftpEntryKind::Directory => {
                            stack.push((remote_join(&dir, &entry.name), depth + 1))
                        }
                        SftpEntryKind::File => total = total.saturating_add(entry.size),
                        SftpEntryKind::Symlink | SftpEntryKind::Other => {}
                    }
                }
            }
            total
        }
        _ => 0,
    }
}

async fn run_transfer_kind(ctx: &mut TransferCtx, kind: SftpTransferKind) -> TxResult<()> {
    let cut = matches!(&kind, SftpTransferKind::RemoteCut { .. });
    match kind {
        SftpTransferKind::Upload {
            local_path,
            remote_dir,
        } => {
            if is_remote_root_or_empty(&remote_dir) {
                return Err(failed(format!("远端目标目录无效：{remote_dir}")));
            }
            match remote_lstat(ctx.session.as_ref(), &remote_dir).await? {
                Some(attrs) if attrs.is_dir() => {}
                Some(_) => return Err(failed(format!("远端目标不是目录：{remote_dir}"))),
                None => return Err(failed(format!("远端目标目录不存在：{remote_dir}"))),
            }
            let local = PathBuf::from(&local_path);
            let meta = tokio::fs::symlink_metadata(&local)
                .await
                .map_err(|err| failed(format!("读取本地路径失败 {}：{err}", local.display())))?;
            if meta.file_type().is_symlink() {
                return Err(failed(format!(
                    "符号链接不跟随，未上传：{}",
                    local.display()
                )));
            }
            let mut ops = Vec::new();
            let mut total = 0u64;
            plan_upload_entry(ctx, local, remote_dir, 0, true, &mut ops, &mut total).await?;
            ctx.total_bytes = total;
            ctx.emit_progress(true).await;
            let all_ok = execute_upload_ops(ctx, &ops).await?;
            if !all_ok {
                ctx.warn("部分条目失败或跳过，详见失败清单");
            }
            Ok(())
        }
        SftpTransferKind::Download {
            remote_path,
            local_dir,
        } => {
            let local_root = PathBuf::from(&local_dir);
            let meta = tokio::fs::symlink_metadata(&local_root)
                .await
                .map_err(|err| {
                    failed(format!(
                        "读取本地目标目录失败 {}：{err}",
                        local_root.display()
                    ))
                })?;
            if !meta.is_dir() {
                return Err(failed(format!("本地目标不是目录：{local_dir}")));
            }
            let mut ops = Vec::new();
            let mut total = 0u64;
            plan_download_entry(ctx, remote_path, local_root, 0, true, &mut ops, &mut total)
                .await?;
            ctx.total_bytes = total;
            ctx.emit_progress(true).await;
            let all_ok = execute_download_ops(ctx, &ops).await?;
            if !all_ok {
                ctx.warn("部分条目失败或跳过，详见失败清单");
            }
            Ok(())
        }
        SftpTransferKind::RemoteCopy { sources, dest_dir }
        | SftpTransferKind::RemoteCut { sources, dest_dir } => {
            if is_remote_root_or_empty(&dest_dir) {
                return Err(failed(format!("远端粘贴目标目录无效：{dest_dir}")));
            }
            match remote_lstat(ctx.session.as_ref(), &dest_dir).await? {
                Some(attrs) if attrs.is_dir() => {}
                Some(_) => return Err(failed(format!("远端粘贴目标不是目录：{dest_dir}"))),
                None => return Err(failed(format!("远端粘贴目标目录不存在：{dest_dir}"))),
            }
            if sources.is_empty() {
                return Err(failed("远端剪贴板为空".to_string()));
            }
            let mut total = 0u64;
            for source in &sources {
                total = total.saturating_add(source_total(&ctx.session, source).await);
            }
            ctx.total_bytes = total;
            ctx.emit_progress(true).await;
            for source in sources {
                ctx.checkpoint().await?;
                let Some(attrs) = remote_lstat(ctx.session.as_ref(), &source).await? else {
                    ctx.fail(format!("远端源不存在：{source}"));
                    continue;
                };
                if attrs.is_symlink() {
                    ctx.skip(Some(format!("符号链接不跟随，已跳过远端链接：{source}")));
                    continue;
                }
                let source_size = source_total(&ctx.session, &source).await;
                let name = match remote_basename(&source) {
                    Ok(name) => name,
                    Err(message) => {
                        ctx.fail(message);
                        continue;
                    }
                };
                let base_target = remote_join(&dest_dir, &name);
                let mut fast_renamed = false;
                if cut
                    && remote_lstat(ctx.session.as_ref(), &base_target)
                        .await?
                        .is_none()
                {
                    match ctx
                        .session
                        .rename(source.clone(), base_target.clone())
                        .await
                    {
                        Ok(_) => {
                            fast_renamed = true;
                            ctx.bytes_done = ctx.bytes_done.saturating_add(source_size);
                            ctx.final_path(base_target.clone());
                            ctx.summary.transferred += 1;
                            ctx.emit_progress(true).await;
                        }
                        Err(_) => {
                            // Likely cross-volume (EXDEV is reported as a generic
                            // SFTP failure): fall through to verified copy+delete.
                        }
                    }
                }
                if fast_renamed {
                    continue;
                }
                // R04-H2: record the exact source version BEFORE planning (and
                // before any conflict wait). This snapshot is the only possible
                // delete set; a file added during planning/conflict waits is
                // detected by the post-copy re-check and blocks deletion.
                let source_guard = if cut {
                    match snapshot_source_tree(Arc::clone(&ctx.session), &source).await {
                        Ok(guard) => Some(guard),
                        Err(TxErr::Failed(message)) => {
                            ctx.fail(format!(
                                "无法记录源版本，未删除源（原件保留，可核对）：{source}：{message}"
                            ));
                            None
                        }
                        Err(TxErr::Cancelled) => return Err(TxErr::Cancelled),
                    }
                } else {
                    None
                };
                let mut ops = Vec::new();
                let mut subset_total = 0u64;
                let mut complete = true;
                plan_remote_copy_entry(
                    ctx,
                    source.clone(),
                    dest_dir.clone(),
                    0,
                    &mut ops,
                    &mut subset_total,
                    &mut complete,
                )
                .await?;
                let all_ok = execute_remote_copy_ops(ctx, &ops).await?;
                ctx.checkpoint().await?;
                if cut {
                    if complete && all_ok {
                        if let Some(guard) = source_guard {
                            match verify_source_tree(Arc::clone(&ctx.session), &source, &guard)
                                .await
                            {
                                Ok(()) => {
                                    if let Err(err) = delete_verified_source_tree(
                                        Arc::clone(&ctx.session),
                                        &source,
                                        &guard,
                                        &ops,
                                        &ctx.control,
                                    )
                                    .await
                                    {
                                        match err {
                                            TxErr::Failed(message) => {
                                                ctx.fail(format!(
                                                    "{message}；未确认删除的源条目均保留以便核对"
                                                ));
                                            }
                                            TxErr::Cancelled => {
                                                return Err(TxErr::Cancelled);
                                            }
                                        }
                                    }
                                }
                                Err(reason) => {
                                    ctx.fail(format!(
                                        "复制后复核发现源已变化：{reason}；已停止删除源，全部源条目保留，已复制目标可核对：{source}"
                                    ));
                                }
                            }
                        } else {
                            ctx.fail(format!(
                                "未取得源版本快照，未删除源（原件保留以便核对）：{source}"
                            ));
                        }
                    } else {
                        ctx.warn(format!(
                            "复制未全部完成/校验，未删除源（保留原件以便核对）：{source}"
                        ));
                    }
                }
            }
            Ok(())
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn execute_transfer(
    session: Arc<RawSftpSession>,
    events: mpsc::Sender<SshEvent>,
    conflicts: mpsc::UnboundedReceiver<SftpConflictResolution>,
    control: Arc<TransferControl>,
    host_id: String,
    generation: u64,
    transfer_id: u64,
    kind: SftpTransferKind,
) {
    let kind_label = kind.label().to_string();
    let now = Instant::now();
    let mut ctx = TransferCtx {
        session,
        events: events.clone(),
        conflicts,
        control,
        host_id: host_id.clone(),
        generation,
        transfer_id,
        bytes_done: 0,
        total_bytes: 0,
        started: now,
        last_emit: now,
        phase: SftpTransferPhase::Running,
        summary: SftpTransferSummary::default(),
        temp_counter: 0,
    };
    let outcome: TxResult<()> = run_transfer_kind(&mut ctx, kind).await;
    if let Err(TxErr::Failed(message)) = &outcome {
        ctx.summary.failures.push(message.clone());
    }
    ctx.summary.bytes = ctx.bytes_done;
    let result = match outcome {
        Ok(()) => {
            if ctx.summary.failures.is_empty() {
                ctx.summary.message = format!(
                    "{}完成：传输 {} 个文件，{} 字节，跳过 {} 项",
                    kind_label, ctx.summary.transferred, ctx.summary.bytes, ctx.summary.skipped
                );
                SftpTransferResult::Completed(ctx.summary.clone())
            } else {
                ctx.summary.message = format!(
                    "{}完成但有 {} 项失败/跳过（传输 {} 个文件，{} 字节）；源文件未被静默覆盖",
                    kind_label,
                    ctx.summary.failures.len(),
                    ctx.summary.transferred,
                    ctx.summary.bytes
                );
                SftpTransferResult::Failed(ctx.summary.clone())
            }
        }
        Err(TxErr::Cancelled) => {
            ctx.summary.message = format!(
                "{}已取消：已传输 {} 个文件，{} 字节；未完成目标已清理或保留为临时标记",
                kind_label, ctx.summary.transferred, ctx.summary.bytes
            );
            SftpTransferResult::Cancelled(ctx.summary.clone())
        }
        Err(TxErr::Failed(_)) => {
            ctx.summary.message = format!(
                "{}失败：{}",
                kind_label,
                ctx.summary
                    .failures
                    .last()
                    .cloned()
                    .unwrap_or_else(|| "未知错误".to_string())
            );
            SftpTransferResult::Failed(ctx.summary.clone())
        }
    };
    let _ = events
        .send(SshEvent::SftpTransferFinished {
            host_id,
            generation,
            transfer_id,
            kind_label,
            result,
        })
        .await;
}
