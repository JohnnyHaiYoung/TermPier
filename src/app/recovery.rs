//! M1-05B/T04：损坏本地配置库的产品启动恢复确认入口。
//!
//! 启动顺序：
//! 1. [`RecoveryApp::new`] 先走正常启动（[`TermPierApp`]）。
//! 2. 只有当启动失败是 SQLite 的“损坏/不是数据库”类错误，且 profile 目录下
//!    `m1-migration-backups` 中存在通过 [`verify_backup`] 的迁移备份时，才显示
//!    恢复提示；其他错误（高版本 schema、锁冲突、IO 等）和没有可验证备份的情况
//!    保持原来的启动失败行为。
//! 3. 提示出现时不会改动任何文件。用户点击“使用此备份恢复并启动”这一显式
//!    确认后，才调用 [`restore_corrupt_database`]：先按字节保留损坏原库并校验
//!    其 SHA-256，再用已校验备份替换并重新启动；取消、Esc 或关闭窗口不改动文件。
//!
//! `run()` 用本包装器创建原生窗口；旧的 `TermPierApp::new` 公开 API 保持原样。

use super::{NoticeKind, TermPierApp};
use crate::cli::RunConfig;
use crate::m1::data_protection::{
    load_receipt, restore_corrupt_database, verify_backup, BackupReceipt, SchemaVersion,
    VerifiedBackup, BACKUP_RECEIPT_SUFFIX,
};
use crate::m1::errors::sanitize_text;
use crate::store::{StoreError, MIGRATION_BACKUP_DIR_NAME};
use eframe::CreationContext;
use egui::Context;
use rusqlite::ErrorCode;
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

/// 一个已通过收据、SHA-256 与 SQLite 完整性校验的启动恢复候选备份。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryCandidate {
    /// 存放备份副本与收据的备份目录。
    pub backup_dir: PathBuf,
    /// 已通过结构校验的备份收据。
    pub receipt: BackupReceipt,
    /// 已实际读回并复核的备份副本。
    pub verified: VerifiedBackup,
}

impl RecoveryCandidate {
    /// 备份副本文件名（仅文件名）。
    pub fn backup_file_name(&self) -> &str {
        &self.receipt.backup_file_name
    }

    /// 备份的 schema 版本。
    pub fn schema_version(&self) -> SchemaVersion {
        self.verified.schema_version
    }

    /// 备份副本实际的 SHA-256。
    pub fn sha256(&self) -> &str {
        &self.verified.sha256
    }

    /// 备份创建时间（Unix 毫秒）。
    pub fn created_at_unix_ms(&self) -> u64 {
        self.receipt.created_at_unix_ms
    }
}

/// 启动恢复包装器的当前阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryPhase {
    /// 正常启动成功，内部正在运行原有的 [`TermPierApp`]。
    Running,
    /// 检测到损坏库且有可验证备份，等待用户显式确认；尚未改动文件。
    Prompt,
    /// 用户取消或关闭恢复提示；未恢复、未改动文件。
    Cancelled,
    /// 用户确认后恢复或重新启动失败；错误已显示在失败页。
    Failed,
}

fn migration_backup_dir(profile_dir: &Path) -> PathBuf {
    profile_dir.join(MIGRATION_BACKUP_DIR_NAME)
}

/// 是否为保守认定的 SQLite 损坏类启动错误。
///
/// 仅 SQLite 的 `SQLITE_CORRUPT`（数据库镜像损坏）与 `SQLITE_NOTADB`（不是
/// 数据库文件）被视为可尝试恢复的损坏；高版本 schema、锁冲突、IO 权限、
/// 配置数据校验错误等一律不算。
pub fn is_corruption_error(error: &StoreError) -> bool {
    match error {
        StoreError::Sqlite(source) => matches!(
            source.sqlite_error_code(),
            Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
        ),
        _ => false,
    }
}

/// 扫描迁移备份目录，返回最新的“可通过完整校验”的备份。
///
/// 只读取 `<name>.receipt.json` 收据；先 `load_receipt` 做结构与文件名安全
/// 校验，再 `verify_backup` 校验大小、SHA-256、SQLite 完整性与 schema 一致。
/// 损坏、被篡改、哈希不符或 schema 不符的收据/副本会被跳过，不会阻止较旧的
/// 有效备份成为候选。`expected_source_file_name` 若提供，则只接受收据记录的
/// 源文件名与其一致的备份（避免同目录中别的数据库备份被误用）。
pub fn latest_verified_backup(
    backup_dir: &Path,
    expected_source_file_name: Option<&str>,
) -> Option<RecoveryCandidate> {
    let entries = fs::read_dir(backup_dir).ok()?;
    let mut candidates = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let file_name = entry.file_name();
        let file_name = file_name.to_string_lossy();
        if !file_name.ends_with(BACKUP_RECEIPT_SUFFIX) {
            continue;
        }
        let Ok(receipt) = load_receipt(&path) else {
            continue;
        };
        if let Some(expected) = expected_source_file_name {
            if !receipt.source_file_name.eq_ignore_ascii_case(expected) {
                continue;
            }
        }
        let Ok(verified) = verify_backup(backup_dir, &receipt) else {
            continue;
        };
        candidates.push(RecoveryCandidate {
            backup_dir: backup_dir.to_path_buf(),
            receipt,
            verified,
        });
    }
    candidates.sort_by(|left, right| {
        right
            .receipt
            .created_at_unix_ms
            .cmp(&left.receipt.created_at_unix_ms)
            .then_with(|| {
                right
                    .receipt
                    .backup_file_name
                    .cmp(&left.receipt.backup_file_name)
            })
    });
    candidates.into_iter().next()
}

/// 针对一次真实启动错误寻找恢复候选。
///
/// 非损坏类错误、没有备份目录、没有可验证备份或备份源文件名不匹配时返回
/// `None`；此时调用方应保持原来的启动失败行为。
pub fn startup_recovery_candidate(
    run: &RunConfig,
    error: &StoreError,
) -> Option<RecoveryCandidate> {
    if !is_corruption_error(error) {
        return None;
    }
    let expected = run.db_path.file_name().and_then(|name| name.to_str());
    let backup_dir = migration_backup_dir(&run.profile_dir);
    latest_verified_backup(&backup_dir, expected)
}

struct RecoveryPrompt {
    candidate: RecoveryCandidate,
    startup_error: StoreError,
}

struct RecoveryFailure {
    message: String,
}

enum RecoveryState {
    Running(Box<TermPierApp>),
    Prompt(RecoveryPrompt),
    Cancelled,
    Failed(RecoveryFailure),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RecoveryUiAction {
    None,
    Confirm,
    Cancel,
    CloseFailure,
}

/// 由 `app::run` 的原生 closure 创建的真实启动入口。
///
/// 正常时直接运行原 [`TermPierApp`]；损坏库且有可验证备份时先显示确认页，
/// 用户确认后才调用 `restore_corrupt_database` 并重新进入正常应用。
pub struct RecoveryApp {
    run: RunConfig,
    state: RecoveryState,
}

impl RecoveryApp {
    /// 尝试正常启动；仅当启动失败为 SQLite 损坏类错误且存在可验证迁移备份时，
    /// 返回一个显示恢复确认页的包装器。其他错误按原样返回给 eframe。
    pub fn new(
        cc: &CreationContext<'_>,
        run: RunConfig,
    ) -> Result<Self, Box<dyn Error + Send + Sync>> {
        let ctx = cc.egui_ctx.clone();
        let state = match TermPierApp::new_with_egui_context(&ctx, run.clone()) {
            Ok(app) => RecoveryState::Running(Box::new(app)),
            Err(error) if is_corruption_error(&error) => {
                match startup_recovery_candidate(&run, &error) {
                    Some(candidate) => {
                        eprintln!(
                            "TermPier 启动检测到本地配置数据库损坏；找到可验证备份 {}，等待用户确认后恢复",
                            candidate.receipt.backup_file_name
                        );
                        RecoveryState::Prompt(RecoveryPrompt {
                            candidate,
                            startup_error: error,
                        })
                    }
                    None => return Err(Box::new(error)),
                }
            }
            Err(error) => return Err(Box::new(error)),
        };
        Ok(Self { run, state })
    }

    /// 当前启动恢复阶段。
    pub fn phase(&self) -> RecoveryPhase {
        match self.state {
            RecoveryState::Running(_) => RecoveryPhase::Running,
            RecoveryState::Prompt(_) => RecoveryPhase::Prompt,
            RecoveryState::Cancelled => RecoveryPhase::Cancelled,
            RecoveryState::Failed(_) => RecoveryPhase::Failed,
        }
    }

    /// 等待确认时返回已通过校验的候选备份；其他阶段为 `None`。
    pub fn pending_candidate(&self) -> Option<&RecoveryCandidate> {
        match &self.state {
            RecoveryState::Prompt(prompt) => Some(&prompt.candidate),
            _ => None,
        }
    }

    /// 等待确认时返回触发本次恢复提示的原始启动错误。
    pub fn startup_error(&self) -> Option<&StoreError> {
        match &self.state {
            RecoveryState::Prompt(prompt) => Some(&prompt.startup_error),
            _ => None,
        }
    }

    /// 失败页上的错误消息；其他阶段为 `None`。
    pub fn last_failure(&self) -> Option<&str> {
        match &self.state {
            RecoveryState::Failed(failure) => Some(&failure.message),
            _ => None,
        }
    }

    fn cancel_recovery(&mut self, ctx: &Context) {
        if matches!(self.state, RecoveryState::Prompt(_)) {
            self.state = RecoveryState::Cancelled;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn confirm_recovery(&mut self, ctx: &Context) {
        let candidate = match &self.state {
            RecoveryState::Prompt(prompt) => prompt.candidate.clone(),
            _ => return,
        };
        match restore_corrupt_database(&candidate.backup_dir, &candidate.receipt, &self.run.db_path)
        {
            Ok(report) => {
                let mut app = match TermPierApp::new_with_egui_context(ctx, self.run.clone()) {
                    Ok(app) => app,
                    Err(error) => {
                        self.state = RecoveryState::Failed(RecoveryFailure {
                            message: format!(
                                "备份已恢复写入，但重新启动仍失败：{}",
                                sanitize_text(&error.to_string())
                            ),
                        });
                        return;
                    }
                };
                let preserved = report
                    .corrupt_copy
                    .as_ref()
                    .and_then(|path| path.file_name())
                    .map(|name| name.to_string_lossy().into_owned());
                let notice = match preserved {
                    Some(name) => {
                        format!("已从备份恢复本地配置；损坏原库保留为 {name}。")
                    }
                    None => "已从备份恢复本地配置。".to_string(),
                };
                app.set_notice(NoticeKind::Success, notice);
                self.state = RecoveryState::Running(Box::new(app));
                ctx.request_repaint();
            }
            Err(error) => {
                self.state = RecoveryState::Failed(RecoveryFailure {
                    message: format!("无法从备份恢复：{}", sanitize_text(&error.to_string())),
                });
                ctx.request_repaint();
            }
        }
    }
}

impl eframe::App for RecoveryApp {
    fn update(&mut self, ctx: &Context, frame: &mut eframe::Frame) {
        let action = match &mut self.state {
            RecoveryState::Running(app) => {
                app.update(ctx, frame);
                RecoveryUiAction::None
            }
            RecoveryState::Prompt(prompt) => show_recovery_prompt(ctx, prompt),
            RecoveryState::Failed(failure) => {
                if show_recovery_failure(ctx, failure) {
                    RecoveryUiAction::CloseFailure
                } else {
                    RecoveryUiAction::None
                }
            }
            RecoveryState::Cancelled => RecoveryUiAction::None,
        };
        match action {
            RecoveryUiAction::None => {}
            RecoveryUiAction::Confirm => self.confirm_recovery(ctx),
            RecoveryUiAction::Cancel => self.cancel_recovery(ctx),
            RecoveryUiAction::CloseFailure => {
                self.state = RecoveryState::Cancelled;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }
}

fn show_recovery_prompt(ctx: &Context, prompt: &RecoveryPrompt) -> RecoveryUiAction {
    let mut action = RecoveryUiAction::None;
    egui::CentralPanel::default().show(ctx, |ui| {
        ui.add_space(48.0);
        ui.vertical_centered(|ui| {
            ui.heading("本地配置数据库损坏");
            ui.add_space(8.0);
            ui.label(
                "TermPier 启动时无法打开本地配置数据库。已在迁移备份目录中找到一份通过 SHA-256 与 SQLite 完整性校验的备份。",
            );
        });
        ui.add_space(20.0);
        ui.group(|ui| {
            ui.label(format!(
                "备份文件：{}",
                prompt.candidate.receipt.backup_file_name
            ));
            ui.label(format!("备份 SHA-256：{}", prompt.candidate.verified.sha256));
            ui.label(format!(
                "备份 schema 版本：v{}",
                prompt.candidate.verified.schema_version.number()
            ));
            ui.label(format!(
                "启动错误：{}",
                sanitize_text(&prompt.startup_error.to_string())
            ));
            ui.add_space(8.0);
            ui.label(
                "确认恢复后，TermPier 会先把当前损坏的数据库按字节复制到备份目录并校验，再用上面的备份替换它，随后继续启动。",
            );
            ui.label("取消或关闭窗口不会修改任何文件。");
        });
        ui.add_space(20.0);
        ui.horizontal(|ui| {
            if ui.button("使用此备份恢复并启动").clicked() {
                action = RecoveryUiAction::Confirm;
            }
            if ui.button("取消并退出").clicked() {
                action = RecoveryUiAction::Cancel;
            }
        });
    });
    if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
        return RecoveryUiAction::Cancel;
    }
    action
}

fn show_recovery_failure(ctx: &Context, failure: &RecoveryFailure) -> bool {
    let mut close = false;
    egui::CentralPanel::default().show(ctx, |ui| {
        ui.add_space(48.0);
        ui.vertical_centered(|ui| {
            ui.heading("本地配置恢复未完成");
        });
        ui.add_space(16.0);
        ui.label(sanitize_text(failure.message.as_str()));
        ui.label("未完成的恢复不会自动重试。请关闭窗口，检查文件后重新启动。");
        ui.add_space(16.0);
        if ui.button("关闭").clicked() {
            close = true;
        }
    });
    if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
        close = true;
    }
    close
}
