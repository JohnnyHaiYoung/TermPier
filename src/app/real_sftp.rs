//! Real SFTP read-only directory browser UI state and left-panel rendering.
//! All network I/O stays in crate::ssh worker; this module only projects lists
//! and sends workspace/generation/request-scoped intents.

use super::icons::{paint_icon, UiIcon, ICON_STROKE};
use super::widgets::*;
use super::*;
use crate::m1::errors::sanitize_text;
use crate::m1::task_ownership::{BackgroundOperationKind, OperationKey};
use crate::menu::MenuTarget;
use crate::ssh::{RequestId, SftpEntry, SftpEntryKind, SftpErrorKind, SshCommand, SshStatus};
use crate::theme::{font_bold, font_mono, font_ui, Palette};
use egui::{pos2, Align, Align2, Layout, RichText, ScrollArea, Sense, Stroke, Ui, UiBuilder, Vec2};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SftpUiError {
    pub kind: SftpErrorKind,
    pub reason: String,
}

#[derive(Clone, Default)]
pub(super) struct SftpUiState {
    pub generation: u64,
    pub current_path: Option<String>,
    pub entries: Vec<SftpEntry>,
    pub loading: bool,
    pub error: Option<SftpUiError>,
    pub request_id: Option<RequestId>,
    pub truncated: bool,
    pub selected: Option<String>,
    pub activated: bool,
}

impl SftpUiState {
    pub(super) fn new(generation: u64) -> Self {
        Self {
            generation,
            ..Default::default()
        }
    }
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

fn format_mtime(secs: Option<u32>) -> String {
    let Some(secs) = secs else {
        return "—".to_string();
    };
    let days = i64::from(secs / 86_400);
    let rem = secs % 86_400;
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02} UTC",
        rem / 3_600,
        (rem % 3_600) / 60
    )
}

fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn kind_label(kind: SftpEntryKind) -> &'static str {
    match kind {
        SftpEntryKind::Directory => "目录",
        SftpEntryKind::File => "文件",
        SftpEntryKind::Symlink => "符号链接",
        SftpEntryKind::Other => "其他",
    }
}

fn join_remote_dir(base: &str, name: &str) -> Option<String> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\0') {
        return None;
    }
    if base == "/" {
        Some(format!("/{name}"))
    } else if base.ends_with('/') {
        Some(format!("{base}{name}"))
    } else {
        Some(format!("{base}/{name}"))
    }
}

fn parent_remote_dir(path: &str) -> Option<String> {
    if path == "/" || path.is_empty() {
        return None;
    }
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.rfind('/') {
        Some(0) => Some("/".to_string()),
        Some(index) => Some(trimmed[..index].to_string()),
        None => None,
    }
}

impl TermPierApp {
    pub(super) fn real_sftp_on_connected(&mut self, host_id: &str, generation: u64) {
        // Defense in depth: never rebuild SFTP projection state for a closed
        // or stale workspace generation (the caller already rejects it).
        if !self.real_workspace_generation_matches(host_id, generation) {
            return;
        }
        let state = self
            .real_ssh
            .sftp
            .entry(host_id.to_string())
            .or_insert_with(|| SftpUiState::new(generation));
        if state.generation != generation {
            *state = SftpUiState::new(generation);
        }
    }

    pub(super) fn real_sftp_on_unavailable(&mut self, host_id: &str, reason: String) {
        let Some(ws) = self.real_ssh.workspaces.get(host_id) else {
            return;
        };
        let generation = ws.generation;
        let state = self
            .real_ssh
            .sftp
            .entry(host_id.to_string())
            .or_insert_with(|| SftpUiState::new(generation));
        state.generation = generation;
        state.loading = false;
        state.request_id = None;
        state.error = Some(SftpUiError {
            kind: SftpErrorKind::Disconnected,
            reason,
        });
    }

    pub(super) fn real_sftp_apply_directory(
        &mut self,
        host_id: &str,
        generation: u64,
        request_id: RequestId,
        path: String,
        entries: Vec<SftpEntry>,
        truncated: bool,
    ) {
        let Some(ws) = self.real_ssh.workspaces.get(host_id) else {
            return;
        };
        if ws.generation != generation {
            return;
        }
        let Some(state) = self.real_ssh.sftp.get_mut(host_id) else {
            return;
        };
        let accepted =
            state.generation == generation && state.request_id == Some(request_id) && state.loading;
        if !accepted {
            // Late response for an older directory request: never overwrite newer state.
            return;
        }
        state.current_path = Some(path);
        state.entries = entries;
        state.truncated = truncated;
        state.loading = false;
        state.request_id = None;
        state.error = None;
        if let Some(selected) = &state.selected {
            if !state.entries.iter().any(|entry| &entry.name == selected) {
                state.selected = None;
            }
        }
        // The accepted response settles exactly its owning SftpList operation.
        if let Some(key) = OperationKey::request(host_id, generation, request_id) {
            self.runtime.operation_ledger_mut().finish_request(
                &key,
                BackgroundOperationKind::SftpList,
                true,
            );
        }
    }

    pub(super) fn real_sftp_apply_error(
        &mut self,
        host_id: &str,
        generation: u64,
        request_id: RequestId,
        kind: SftpErrorKind,
        reason: String,
    ) {
        let Some(ws) = self.real_ssh.workspaces.get(host_id) else {
            return;
        };
        if ws.generation != generation {
            return;
        }
        let Some(state) = self.real_ssh.sftp.get_mut(host_id) else {
            return;
        };
        if state.generation != generation || state.request_id != Some(request_id) {
            return;
        }
        state.loading = false;
        state.request_id = None;
        state.truncated = false;
        state.error = Some(SftpUiError { kind, reason });
        if let Some(key) = OperationKey::request(host_id, generation, request_id) {
            self.runtime.operation_ledger_mut().finish_request(
                &key,
                BackgroundOperationKind::SftpList,
                false,
            );
        }
    }

    pub(super) fn real_sftp_on_disconnected(&mut self, host_id: &str, reason: &str) {
        let Some(state) = self.real_ssh.sftp.get_mut(host_id) else {
            return;
        };
        if state.generation == 0 {
            return;
        }
        state.loading = false;
        state.request_id = None;
        state.error = Some(SftpUiError {
            kind: SftpErrorKind::Disconnected,
            reason: format!("SSH 连接已断开，无法访问远程目录：{reason}"),
        });
    }

    pub(super) fn real_sftp_request(&mut self, host_id: &str, path: Option<String>) {
        let Some(ws) = self.real_ssh.workspaces.get(host_id) else {
            return;
        };
        if !matches!(ws.status, SshStatus::Connected) {
            if let Some(state) = self.real_ssh.sftp.get_mut(host_id) {
                state.loading = false;
                state.request_id = None;
                state.error = Some(SftpUiError {
                    kind: SftpErrorKind::Disconnected,
                    reason: "SSH 当前未连接；请先重连后再访问远程文件。".to_string(),
                });
            }
            return;
        }
        let generation = ws.generation;
        let request_id = self.next_ssh_request_id();
        // A newer listing supersedes the in-flight one: close its record as
        // failed so a late response cannot remain an active owned operation.
        let previous_request = self
            .real_ssh
            .sftp
            .get(host_id)
            .filter(|state| state.generation == generation)
            .and_then(|state| state.request_id);
        if let Some(previous) = previous_request {
            if let Some(key) = OperationKey::request(host_id, generation, previous) {
                self.runtime.operation_ledger_mut().finish_request(
                    &key,
                    BackgroundOperationKind::SftpList,
                    false,
                );
            }
        }
        let state = self
            .real_ssh
            .sftp
            .entry(host_id.to_string())
            .or_insert_with(|| SftpUiState::new(generation));
        if state.generation != generation {
            *state = SftpUiState::new(generation);
        }
        if let Some(target) = &path {
            state.current_path = Some(target.clone());
            state.entries.clear();
        }
        state.activated = true;
        state.selected = None;
        state.request_id = Some(request_id);
        state.loading = true;
        state.error = None;
        state.truncated = false;
        let sent = self.real_ssh.worker.as_ref().is_some_and(|worker| {
            worker.send(SshCommand::SftpList {
                host_id: host_id.to_string(),
                generation,
                request_id,
                path,
            })
        });
        if sent {
            if let Some(key) = OperationKey::request(host_id, generation, request_id) {
                self.runtime.operation_ledger_mut().begin(
                    key,
                    BackgroundOperationKind::SftpList,
                    None,
                );
            }
        }
    }

    pub(super) fn real_sftp_refresh(&mut self, host_id: &str) {
        let current = self
            .real_ssh
            .sftp
            .get(host_id)
            .and_then(|state| state.current_path.clone());
        self.real_sftp_request(host_id, current);
    }

    pub(super) fn real_sftp_open_directory(&mut self, host_id: &str, path: String) {
        self.real_sftp_request(host_id, Some(path));
    }

    pub(super) fn real_sftp_parent(&mut self, host_id: &str) {
        let current = self
            .real_ssh
            .sftp
            .get(host_id)
            .and_then(|state| state.current_path.clone());
        if let Some(parent) = current.and_then(|path| parent_remote_dir(&path)) {
            self.real_sftp_request(host_id, Some(parent));
        }
    }

    pub(super) fn real_sftp_enter_entry(&mut self, host_id: &str, entry: &SftpEntry) {
        if entry.kind != SftpEntryKind::Directory {
            return;
        }
        let base = self
            .real_ssh
            .sftp
            .get(host_id)
            .and_then(|state| state.current_path.clone());
        if let Some(base) = base {
            if let Some(path) = join_remote_dir(&base, &entry.name) {
                self.real_sftp_request(host_id, Some(path));
            }
        }
    }

    pub(super) fn real_sftp_copy_path(&mut self, ctx: &egui::Context, path: &str) {
        ctx.copy_text(path.to_string());
        self.set_notice(NoticeKind::Success, format!("已复制远程路径：{path}"));
    }

    /// Drop a selected row that is no longer visible under the current
    /// hidden-files filter (toolbar, menu or global settings change).
    pub(super) fn real_sftp_reconcile_selection(&mut self) {
        let show_hidden = self.settings.show_hidden_files;
        for state in self.real_ssh.sftp.values_mut() {
            if let Some(selected) = state.selected.as_ref() {
                let still_visible = state.entries.iter().any(|entry| {
                    &entry.name == selected && (show_hidden || !entry.name.starts_with('.'))
                });
                if !still_visible {
                    state.selected = None;
                }
            }
        }
    }

    pub(super) fn real_sftp_copy_current_path(&mut self, ctx: &egui::Context, host_id: &str) {
        if let Some(path) = self
            .real_ssh
            .sftp
            .get(host_id)
            .and_then(|state| state.current_path.clone())
        {
            self.real_sftp_copy_path(ctx, &path);
        }
    }
}

impl TermPierApp {
    /// Read-only real SFTP browser in the existing left panel geometry.
    pub(super) fn real_sftp_files_panel(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        host_id: &str,
        rect: Rect,
    ) {
        ui.painter().rect_filled(rect, 0.0, p.panel);
        ui.painter()
            .vline(rect.right() - 0.5, rect.y_range(), Stroke::new(1.0, p.line));
        let Some((generation, status)) = self
            .real_ssh
            .workspaces
            .get(host_id)
            .map(|ws| (ws.generation, ws.status.clone()))
        else {
            return;
        };
        {
            let state = self
                .real_ssh
                .sftp
                .entry(host_id.to_string())
                .or_insert_with(|| SftpUiState::new(generation));
            if state.generation != generation {
                *state = SftpUiState::new(generation);
            }
        }
        let initial_needed = matches!(status, SshStatus::Connected)
            && self.real_ssh.sftp.get(host_id).is_some_and(|state| {
                state.generation == generation
                    && state.request_id.is_none()
                    && !state.loading
                    && state.error.is_none()
                    && state.activated
                    && state.current_path.is_none()
                    && state.entries.is_empty()
            });
        if initial_needed {
            self.real_sftp_request(host_id, None);
        }
        self.real_sftp_reconcile_selection();
        let state = self
            .real_ssh
            .sftp
            .get(host_id)
            .cloned()
            .unwrap_or_else(|| SftpUiState::new(generation));
        let show_hidden = self.settings.show_hidden_files;
        let connected = matches!(status, SshStatus::Connected);
        let browsing = state.activated;
        let mut enter_entry: Option<SftpEntry> = None;
        let mut select: Option<String> = None;
        let mut parent_clicked = false;
        let mut refresh_clicked = false;
        let mut copy_clicked = false;
        let mut retry_clicked = false;
        let mut activate_clicked = false;
        let mut menu_request: Option<(MenuTarget, [f32; 2])> = None;
        let mut clear_selection = false;
        let mut hidden_toggled = false;
        let visible_entries: Vec<SftpEntry> = state
            .entries
            .iter()
            .filter(|entry| show_hidden || !entry.name.starts_with('.'))
            .cloned()
            .collect();
        let hidden_count = state.entries.len().saturating_sub(visible_entries.len());

        ui.scope_builder(
            UiBuilder::new()
                .max_rect(rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(rect);

                // H5 pane head: 44px, padding 0 12 0 15, bottom line, folder
                // icon + title on the left and a 32px more ic at the right.
                let (header_rect, _) =
                    ui.allocate_exact_size(Vec2::new(rect.width(), 44.0), Sense::hover());
                record_rect(ui, "sftp.panehead", header_rect);
                ui.painter().rect_filled(header_rect, 0.0, p.panel);
                ui.painter().hline(
                    header_rect.x_range(),
                    header_rect.bottom() - 0.5,
                    Stroke::new(1.0, p.line),
                );
                let mut more_anchor: Option<[f32; 2]> = None;
                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(header_rect)
                        .layout(Layout::left_to_right(Align::Center)),
                    |ui| {
                        ui.set_clip_rect(header_rect);
                        ui.add_space(15.0);
                        let (icon_rect, _) =
                            ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                        paint_icon(ui.painter(), icon_rect, UiIcon::Folder, p.muted, ICON_STROKE);
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new("远程文件")
                                .font(font_bold(14.0))
                                .color(p.text),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.add_space(12.0);
                            let more = ic_button(ui, p, UiIcon::More, "更多", false);
                            if more.clicked() {
                                more_anchor = Some([more.rect.left(), more.rect.bottom() + 2.0]);
                            }
                        });
                    },
                );
                if let Some(anchor) = more_anchor {
                    let target = state
                        .selected
                        .as_ref()
                        .and_then(|selected| {
                            visible_entries.iter().find(|entry| &entry.name == selected)
                        })
                        .map(|entry| {
                            let path = state
                                .current_path
                                .as_deref()
                                .and_then(|base| join_remote_dir(base, &entry.name))
                                .unwrap_or_default();
                            MenuTarget::RealFileRow {
                                host_id: host_id.to_string(),
                                name: entry.name.clone(),
                                path,
                                kind: entry.kind,
                            }
                        })
                        .unwrap_or_else(|| MenuTarget::RealFileBlank {
                            host_id: host_id.to_string(),
                        });
                    menu_request = Some((target, anchor));
                }

                // Crumb row: padding 9/10/4, a small up glyph + real remote
                // path (mono 12 muted), and a 24px copy ic on the right.
                let (crumb_rect, _) =
                    ui.allocate_exact_size(Vec2::new(rect.width(), 32.0), Sense::hover());
                record_rect(ui, "sftp.crumb", crumb_rect);
                let copy_side = 24.0_f32;
                let copy_rect = Rect::from_min_size(
                    pos2(
                        crumb_rect.right() - 10.0 - copy_side,
                        crumb_rect.center().y - copy_side * 0.5,
                    ),
                    Vec2::splat(copy_side),
                );
                let path_text = match &state.current_path {
                    Some(path) => path.clone(),
                    None if state.loading || browsing => "正在读取…".to_string(),
                    None => "/".to_string(),
                };
                let content_rect = Rect::from_min_max(
                    pos2(crumb_rect.left() + 10.0, crumb_rect.top() + 9.0),
                    pos2(copy_rect.left() - 6.0, crumb_rect.bottom() - 4.0),
                );
                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(content_rect)
                        .layout(Layout::left_to_right(Align::Center)),
                    |ui| {
                        ui.set_clip_rect(content_rect);
                        let (up_icon, _) =
                            ui.allocate_exact_size(Vec2::splat(13.0), Sense::hover());
                        paint_icon(ui.painter(), up_icon, UiIcon::Up, p.faint, ICON_STROKE);
                        ui.add_space(4.0);
                        let shown = truncate_to_width(
                            ui,
                            &path_text,
                            font_mono(12.0),
                            (ui.available_width()).max(20.0),
                        );
                        ui.painter().text(
                            pos2(ui.cursor().left(), content_rect.center().y),
                            Align2::LEFT_CENTER,
                            shown,
                            font_mono(12.0),
                            p.text_muted,
                        );
                    },
                );
                let can_copy = connected && browsing && state.current_path.is_some();
                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(copy_rect)
                        .layout(Layout::left_to_right(Align::Center)),
                    |ui| {
                        if ic_button_sized_enabled(
                            ui,
                            p,
                            UiIcon::Copy,
                            "复制路径",
                            false,
                            copy_side,
                            can_copy,
                        )
                        .clicked()
                        {
                            copy_clicked = true;
                        }
                    },
                );

                // File tools: only real, icon-only actions (32px, gap 4, pad 10).
                ui.add_space(2.0);
                let can_parent = connected
                    && browsing
                    && state
                        .current_path
                        .as_deref()
                        .and_then(parent_remote_dir)
                        .is_some();
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 0.0);
                    ui.add_space(10.0);
                    if ic_button_enabled(ui, p, UiIcon::Up, "上一级", false, can_parent).clicked() {
                        parent_clicked = true;
                    }
                    if ic_button_enabled(
                        ui,
                        p,
                        UiIcon::Refresh,
                        "刷新",
                        false,
                        connected && browsing,
                    )
                    .clicked()
                    {
                        refresh_clicked = true;
                    }
                    let hidden_label = if show_hidden {
                        "隐藏点文件"
                    } else {
                        "显示隐藏文件"
                    };
                    if sftp_hidden_toggle(ui, p, show_hidden, hidden_label).clicked() {
                        let ctx = ui.ctx().clone();
                        if self.apply_single_setting_change(&ctx, |snapshot| {
                            snapshot.ssh.show_hidden_files = !show_hidden;
                        }) {
                            hidden_toggled = true;
                            self.set_notice(
                                NoticeKind::Info,
                                if show_hidden {
                                    "已隐藏点文件。"
                                } else {
                                    "已显示隐藏文件（点文件）。"
                                }
                                .to_string(),
                            );
                        }
                    }
                });
                ui.add_space(8.0);
                self.show_real_transfer_tasks(ui, p, host_id);
                self.show_real_ops_tasks(ui, p, host_id);

                let empty_state = connected && !browsing && state.error.is_none();
                if empty_state {
                    // H5 compact empty state: centred 28px folder, one sentence,
                    // and the real open button. No teaching card, no fake actions.
                    let top = ui.cursor().top();
                    let avail_h = (rect.bottom() - top - 4.0).max(110.0);
                    let content_h = 98.0;
                    let top_pad = ((avail_h - content_h) * 0.5).max(0.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(rect.width(), avail_h),
                        Layout::top_down(Align::Center),
                        |ui| {
                            ui.add_space(top_pad);
                            let (icon_rect, _) =
                                ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
                            paint_icon(
                                ui.painter(),
                                icon_rect,
                                UiIcon::Folder,
                                p.faint,
                                ICON_STROKE,
                            );
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new("尚未打开远程目录")
                                    .font(font_ui(13.0))
                                    .color(p.text_muted),
                            );
                            ui.add_space(12.0);
                            if box_button(ui, p, "打开 SFTP 浏览").clicked() {
                                activate_clicked = true;
                            }
                        },
                    );
                } else {
                    if state.loading {
                        ui.horizontal(|ui| {
                            ui.add_space(10.0);
                            ui.label(
                                RichText::new("正在通过 SFTP 读取目录…")
                                    .font(font_ui(12.0))
                                    .color(p.accent_text),
                            );
                        });
                    }
                    if state.truncated {
                        ui.horizontal_wrapped(|ui| {
                            ui.add_space(10.0);
                            ui.label(
                                RichText::new("仅显示前 4096 项，请进入子目录缩小范围。")
                                    .font(font_ui(12.0))
                                    .color(p.warn),
                            );
                        });
                    }
                    if let Some(error) = &state.error {
                        ui.add_space(2.0);
                        egui::Frame::new()
                            .fill(p.danger_soft)
                            .stroke(Stroke::new(1.0, p.danger))
                            .corner_radius(egui::CornerRadius::same(6))
                            .inner_margin(egui::Margin::symmetric(8, 6))
                            .show(ui, |ui| {
                                ui.set_width((ui.available_width() - 10.0).max(80.0));
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!(
                                            "⚠ {}",
                                            sanitize_text(&error.reason)
                                        ))
                                        .font(font_ui(12.0))
                                        .color(p.danger),
                                    )
                                    .wrap_mode(egui::TextWrapMode::Wrap),
                                );
                                if connected && box_button(ui, p, "重试读取当前目录").clicked()
                                {
                                    retry_clicked = true;
                                }
                            });
                        ui.add_space(2.0);
                    }
                    if !connected && state.error.is_none() {
                        ui.add_space(8.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.add_space(10.0);
                            ui.label(
                                RichText::new(format!(
                                    "等待 SSH 连接（{}）：不会另行登录。",
                                    super::real_ssh::status_text(&status)
                                ))
                                .font(font_ui(12.0))
                                .color(p.text_muted),
                            );
                        });
                    }
                    if state.current_path.is_some() {
                        let (head_rect, _) = ui.allocate_exact_size(
                            Vec2::new(rect.width(), 31.0),
                            Sense::hover(),
                        );
                        record_rect(ui, "sftp.filehead", head_rect);
                        ui.painter().rect_filled(head_rect, 0.0, p.strip);
                        ui.painter().hline(
                            head_rect.x_range(),
                            head_rect.top() + 0.5,
                            Stroke::new(1.0, p.soft),
                        );
                        ui.painter().hline(
                            head_rect.x_range(),
                            head_rect.bottom() - 0.5,
                            Stroke::new(1.0, p.soft),
                        );
                        ui.painter().text(
                            pos2(head_rect.left() + 14.0, head_rect.center().y),
                            Align2::LEFT_CENTER,
                            "名称 ↑",
                            font_ui(12.0),
                            p.faint,
                        );
                        ui.painter().text(
                            pos2(head_rect.right() - 14.0, head_rect.center().y),
                            Align2::RIGHT_CENTER,
                            "大小",
                            font_ui(12.0),
                            p.faint,
                        );
                    }
                    let list_top = ui.cursor().top();
                    let list_height = (rect.bottom() - list_top - 4.0).max(60.0);
                    ScrollArea::vertical()
                        .id_salt(("tp_real_sftp_files", host_id))
                        .auto_shrink([false, false])
                        .max_height(list_height)
                        .show(ui, |ui| {
                            ui.set_width((rect.width() - 4.0).max(80.0));
                            let viewport_start = ui.cursor().top();
                            if visible_entries.is_empty()
                                && !state.loading
                                && state.error.is_none()
                                && connected
                                && state.activated
                            {
                                ui.add_space(12.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.add_space(12.0);
                                    let text = if state.current_path.is_some() {
                                        if hidden_count > 0 && !show_hidden {
                                            format!(
                                                "此目录只有 {hidden_count} 个隐藏文件（当前不显示隐藏文件）。"
                                            )
                                        } else {
                                            "空目录".to_string()
                                        }
                                    } else {
                                        "等待读取 home 目录…".to_string()
                                    };
                                    ui.label(
                                        RichText::new(text)
                                            .font(font_ui(12.0))
                                            .color(p.text_muted),
                                    );
                                });
                            }
                            for entry in &visible_entries {
                                let width = ui.available_width().max(80.0);
                                let (row_rect, response) =
                                    ui.allocate_exact_size(Vec2::new(width, 33.0), Sense::click());
                                record_rect(ui, format!("sftp.row:{}", entry.name), row_rect);
                                let selected =
                                    state.selected.as_deref() == Some(entry.name.as_str());
                                if selected {
                                    ui.painter().rect_filled(row_rect, 0.0, p.selected);
                                    ui.painter().rect_filled(
                                        Rect::from_min_size(
                                            row_rect.min,
                                            Vec2::new(2.0, row_rect.height()),
                                        ),
                                        0.0,
                                        p.blue,
                                    );
                                } else if response.hovered() {
                                    ui.painter().rect_filled(row_rect, 0.0, p.hover);
                                }
                                let left = row_rect.left() + 12.0;
                                let icon_rect = Rect::from_center_size(
                                    pos2(left + 8.5, row_rect.center().y),
                                    Vec2::splat(17.0),
                                );
                                let icon_color = match entry.kind {
                                    SftpEntryKind::Symlink => p.warn,
                                    SftpEntryKind::Other => p.muted,
                                    _ if selected => p.blue,
                                    _ => p.muted,
                                };
                                paint_sftp_entry_icon(
                                    ui.painter(),
                                    icon_rect,
                                    entry.kind,
                                    icon_color,
                                );
                                let size_text = format_size(entry.size);
                                let size_font = font_mono(12.0);
                                let size_w = text_width(ui, &size_text, size_font.clone());
                                let name_left = left + 17.0 + 9.0;
                                let name_width = (row_rect.right()
                                    - 14.0
                                    - size_w
                                    - 12.0
                                    - name_left)
                                    .max(24.0);
                                let name_color = match entry.kind {
                                    SftpEntryKind::Symlink => p.warn,
                                    SftpEntryKind::Other => p.muted,
                                    _ => p.text,
                                };
                                let shown = truncate_to_width(
                                    ui,
                                    &entry.name,
                                    font_ui(13.0),
                                    name_width,
                                );
                                ui.painter().text(
                                    pos2(name_left, row_rect.center().y),
                                    Align2::LEFT_CENTER,
                                    shown,
                                    font_ui(13.0),
                                    name_color,
                                );
                                ui.painter().text(
                                    pos2(row_rect.right() - 14.0, row_rect.center().y),
                                    Align2::RIGHT_CENTER,
                                    size_text,
                                    size_font,
                                    if selected { p.muted } else { p.faint },
                                );
                                let mode_bits = entry.mode & 0o7777;
                                let tooltip = format!(
                                    "{}\n类型: {}\n大小: {} 字节 ({})\n权限: {} ({:04o})\n修改时间: {}{}",
                                    entry.name,
                                    kind_label(entry.kind),
                                    entry.size,
                                    format_size(entry.size),
                                    entry.permissions,
                                    mode_bits,
                                    format_mtime(entry.modified),
                                    if entry.kind == SftpEntryKind::Symlink {
                                        "\n符号链接仅显示，不跟随、不读取目标。"
                                    } else if entry.kind == SftpEntryKind::Directory {
                                        "\n单击进入目录（SFTP 只读浏览）。"
                                    } else {
                                        "\n只读浏览。"
                                    }
                                );
                                let response = response.on_hover_text(tooltip);
                                if response.clicked() {
                                    if entry.kind == SftpEntryKind::Directory {
                                        enter_entry = Some(entry.clone());
                                    } else {
                                        select = Some(entry.name.clone());
                                    }
                                }
                                if response.secondary_clicked() {
                                    let path = state
                                        .current_path
                                        .as_deref()
                                        .and_then(|base| join_remote_dir(base, &entry.name))
                                        .unwrap_or_default();
                                    let pos = ui
                                        .ctx()
                                        .input(|i| i.pointer.interact_pos())
                                        .map(|pos| [pos.x, pos.y])
                                        .unwrap_or([row_rect.left(), row_rect.bottom()]);
                                    menu_request = Some((
                                        MenuTarget::RealFileRow {
                                            host_id: host_id.to_string(),
                                            name: entry.name.clone(),
                                            path,
                                            kind: entry.kind,
                                        },
                                        pos,
                                    ));
                                }
                            }
                            if connected {
                                let used = (ui.cursor().top() - viewport_start).max(0.0);
                                let blank_height = (list_height - used).max(70.0);
                                let (_, blank) = ui.allocate_exact_size(
                                    Vec2::new(ui.available_width(), blank_height),
                                    Sense::click(),
                                );
                                if blank.clicked() {
                                    clear_selection = true;
                                }
                                if blank.secondary_clicked() {
                                    let pos = ui
                                        .ctx()
                                        .input(|i| i.pointer.interact_pos())
                                        .map(|pos| [pos.x, pos.y])
                                        .unwrap_or([rect.left() + 10.0, list_top]);
                                    menu_request = Some((
                                        MenuTarget::RealFileBlank {
                                            host_id: host_id.to_string(),
                                        },
                                        pos,
                                    ));
                                }
                            }
                        });
                }
            },
        );
        if hidden_toggled {
            self.real_sftp_reconcile_selection();
        }
        if activate_clicked {
            self.real_sftp_request(host_id, None);
        }
        if let Some(entry) = enter_entry {
            self.real_sftp_enter_entry(host_id, &entry);
        }
        if let Some(selected) = select {
            if let Some(state) = self.real_ssh.sftp.get_mut(host_id) {
                state.selected = Some(selected);
            }
        }
        if clear_selection {
            if let Some(state) = self.real_ssh.sftp.get_mut(host_id) {
                state.selected = None;
            }
        }
        if parent_clicked {
            self.real_sftp_parent(host_id);
        }
        if refresh_clicked || retry_clicked {
            self.real_sftp_refresh(host_id);
        }
        if copy_clicked {
            self.real_sftp_copy_current_path(ui.ctx(), host_id);
        }
        if let Some((target, pos)) = menu_request {
            self.open_menu(target, pos);
        }
    }
}

/// 32x32 frameless hidden-files toggle with a local vector eye icon (the shared
/// icon set has no eye glyph). Active uses the standard selected/blue state.
fn sftp_hidden_toggle(ui: &mut Ui, p: &Palette, active: bool, label: &str) -> egui::Response {
    let enabled = ui.is_enabled();
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(32.0), sense);
    let hovered = enabled && response.hovered();
    let pressed = enabled && response.is_pointer_button_down_on();
    let fill = if active || pressed {
        p.selected
    } else if hovered {
        p.hover
    } else {
        egui::Color32::TRANSPARENT
    };
    if fill != egui::Color32::TRANSPARENT {
        ui.painter()
            .rect_filled(rect, egui::CornerRadius::same(6), fill);
    }
    if enabled && response.has_focus() {
        ui.painter().rect_stroke(
            rect.shrink(1.5),
            egui::CornerRadius::same(5),
            Stroke::new(2.0, p.focus),
            egui::StrokeKind::Inside,
        );
    }
    let color = if active {
        p.blue
    } else if hovered {
        p.text
    } else {
        p.muted
    };
    paint_sftp_eye(ui.painter(), rect, color, active);
    record_rect(ui, label, rect);
    if active {
        record_rect(ui, "sftp.hidden.active", rect);
    } else {
        record_rect(ui, "sftp.hidden.inactive", rect);
    }
    let response = if enabled {
        response.on_hover_text(label)
    } else {
        response
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    response
}

fn paint_sftp_eye(painter: &egui::Painter, rect: Rect, color: egui::Color32, open: bool) {
    let c = rect.center();
    let half_w = 8.0;
    let h = 4.8;
    let mut top = Vec::new();
    let mut bottom = Vec::new();
    for i in 0..=14 {
        let t = -1.0 + 2.0 * (i as f32 / 14.0);
        let x = c.x + half_w * t;
        let dy = h * (1.0 - t * t);
        top.push(pos2(x, c.y - dy));
        bottom.push(pos2(x, c.y + dy));
    }
    let stroke = Stroke::new(1.75, color);
    painter.add(egui::Shape::line(top, stroke));
    painter.add(egui::Shape::line(bottom, stroke));
    painter.circle_stroke(c, 2.3, Stroke::new(1.6, color));
    if !open {
        painter.line_segment(
            [pos2(c.x - 6.5, c.y + 6.5), pos2(c.x + 6.5, c.y - 6.5)],
            stroke,
        );
    }
}

fn paint_sftp_entry_icon(
    painter: &egui::Painter,
    rect: Rect,
    kind: SftpEntryKind,
    color: egui::Color32,
) {
    if kind == SftpEntryKind::Directory {
        paint_icon(painter, rect, UiIcon::Folder, color, ICON_STROKE);
        return;
    }
    // Generic linear document icon for files, symlinks and other entries.
    let r = rect.shrink(2.0);
    let fold = 4.0;
    let stroke = Stroke::new(1.5, color);
    painter.add(egui::Shape::line(
        vec![
            pos2(r.left(), r.top()),
            pos2(r.right() - fold, r.top()),
            pos2(r.right(), r.top() + fold),
            pos2(r.right(), r.bottom()),
            pos2(r.left(), r.bottom()),
            pos2(r.left(), r.top()),
        ],
        stroke,
    ));
    painter.line_segment(
        [
            pos2(r.right() - fold, r.top()),
            pos2(r.right() - fold, r.top() + fold),
        ],
        Stroke::new(1.25, color),
    );
    painter.line_segment(
        [
            pos2(r.right() - fold, r.top() + fold),
            pos2(r.right(), r.top() + fold),
        ],
        Stroke::new(1.25, color),
    );
    painter.line_segment(
        [
            pos2(r.left() + 3.0, r.bottom() - 4.0),
            pos2(r.right() - 3.0, r.bottom() - 4.0),
        ],
        Stroke::new(1.25, color),
    );
    if kind == SftpEntryKind::Symlink {
        painter.line_segment(
            [
                pos2(r.left() + 3.0, r.top() + 5.0),
                pos2(r.right() - 5.0, r.top() + 5.0),
            ],
            Stroke::new(1.5, color),
        );
    }
}
