//! Settings modal content: appearance, terminal font size, layout restore,
//! hidden files and platform shortcut hints.

use super::widgets::*;
use super::{
    app_error_from_settings_failure, app_error_from_store, NoticeKind, RestoreDefaultsFeedback,
    TermPierApp,
};
use crate::m1::errors::AppError;
use crate::m1::settings::{
    RestoreDefaultsError, RestoreDefaultsScope, SettingsCallbacks, SettingsDismissReason,
    SettingsDraft, SettingsSaveOutcome, SettingsSavedEvent, SettingsSnapshot,
};
use crate::model::*;
use crate::shortcuts::{shortcut_hints, Platform};
use crate::store::Store;
use crate::theme::*;
use egui::{
    Align, Context, CornerRadius, Frame, Layout, Margin, RichText, ScrollArea, Stroke, Ui, Vec2,
};

/// Bridges the unified `SettingsDraft` save pipeline to TermPier's real
/// persistence and runtime. The pipeline still owns ordering: validation →
/// persist transaction → apply runtime → emit saved, with both compensation
/// hooks called after a runtime failure.
struct SettingsSaveAdapter<'a> {
    store: &'a mut Store,
    effective: &'a mut Settings,
    ctx: &'a Context,
    saved_event: &'a mut Option<SettingsSavedEvent>,
    classified_error: &'a mut Option<AppError>,
}

impl SettingsCallbacks for SettingsSaveAdapter<'_> {
    fn persist_transaction(
        &mut self,
        _previous: &SettingsSnapshot,
        next: &SettingsSnapshot,
    ) -> Result<(), String> {
        match self.store.save_settings(&next.to_settings()) {
            Ok(()) => Ok(()),
            Err(error) => {
                // Keep the real StoreError classification while the pipeline's
                // callback boundary still carries a user-facing string.
                *self.classified_error = Some(app_error_from_store(&error));
                Err(format!("写入设置失败：{error}"))
            }
        }
    }

    fn rollback_persistence(
        &mut self,
        previous: &SettingsSnapshot,
        _failed_next: &SettingsSnapshot,
    ) -> Result<(), String> {
        let previous_settings = previous.to_settings();
        self.store
            .save_settings(&previous_settings)
            .map_err(|error| format!("回滚设置失败：{error}"))?;
        match self.store.load_settings() {
            Ok(actual) if actual == previous_settings => Ok(()),
            Ok(_) => Err("回滚后读回的设置与有效配置不一致".to_string()),
            Err(error) => Err(format!("回滚后无法确认设置：{error}")),
        }
    }

    fn apply_runtime(
        &mut self,
        _previous: &SettingsSnapshot,
        next: &SettingsSnapshot,
    ) -> Result<(), String> {
        let candidate = next.to_settings();
        // Adopt the fields the current runtime understands first. A full
        // snapshot that this runtime cannot represent must fail so the
        // pipeline's rollback/restore hooks put both worlds back to the
        // previous effective configuration.
        *self.effective = candidate.clone();
        crate::theme::apply(self.ctx, candidate.theme);
        if SettingsSnapshot::from_settings(&candidate) != *next {
            return Err(
                "当前运行时只接入主题、终端字号、隐藏文件、最近优先和 SSH 保活间隔，无法完整应用草稿中的其他设置项。"
                    .to_string(),
            );
        }
        Ok(())
    }

    fn restore_runtime(
        &mut self,
        previous: &SettingsSnapshot,
        _failed_next: &SettingsSnapshot,
    ) -> Result<(), String> {
        let previous_settings = previous.to_settings();
        *self.effective = previous_settings.clone();
        crate::theme::apply(self.ctx, previous_settings.theme);
        Ok(())
    }

    fn emit_saved(&mut self, event: &SettingsSavedEvent) {
        *self.saved_event = Some(event.clone());
    }
}

impl TermPierApp {
    fn ensure_settings_draft(&mut self) {
        if self.settings_draft.is_none() {
            self.settings_draft = Some(SettingsDraft::from_settings(&self.settings));
        }
    }

    /// 恢复默认确认与结果提示都只属于当前打开会话；离开设置窗口时清零。
    fn clear_restore_defaults_ui(&mut self) {
        self.restore_defaults_prompt = None;
        self.restore_defaults_feedback = None;
    }

    fn leave_settings_modal(&mut self) {
        self.settings_open = false;
        self.clear_restore_defaults_ui();
        if self.active_workspace_host().is_some() {
            self.pending_focus_terminal = true;
        }
    }

    /// 只向当前草稿请求 All 范围的确认令牌；不改草稿，不持久化，也不应用。
    fn request_restore_defaults_confirmation(&mut self) {
        let Some(draft) = self.settings_draft.as_ref() else {
            return;
        };
        self.restore_defaults_prompt =
            Some(draft.request_restore_defaults(RestoreDefaultsScope::All));
        self.restore_defaults_feedback = None;
    }

    fn cancel_restore_defaults_confirmation(&mut self) {
        self.restore_defaults_prompt = None;
    }

    /// 唯一确认入口：令牌交给 SettingsDraft 校验草稿身份与编辑修订。
    /// Ok 时仅由核心把 All 默认值写进草稿，并把 requires_save 反馈给 UI；
    /// 过期/错配时核心不写草稿，这里只显示可重新发起的失效提示。
    fn confirm_restore_defaults_confirmation(&mut self) {
        let Some(prompt) = self.restore_defaults_prompt.take() else {
            return;
        };
        let Some(draft) = self.settings_draft.as_mut() else {
            self.restore_defaults_feedback = Some(RestoreDefaultsFeedback::DifferentDraft);
            return;
        };
        match draft.confirm_restore_defaults(prompt) {
            Ok(outcome) => {
                // The draft changed as a unit; any old save error no longer
                // describes the current editable configuration.
                self.settings_error = None;
                self.restore_defaults_feedback = Some(RestoreDefaultsFeedback::Restored {
                    requires_save: outcome.requires_save,
                });
            }
            Err(RestoreDefaultsError::StaleConfirmation {
                requested_at,
                current_revision,
            }) => {
                self.restore_defaults_feedback = Some(RestoreDefaultsFeedback::Stale {
                    requested_at,
                    current_revision,
                });
            }
            Err(RestoreDefaultsError::DifferentDraft) => {
                self.restore_defaults_feedback = Some(RestoreDefaultsFeedback::DifferentDraft);
            }
        }
    }

    /// 丢弃当前设置草稿并关闭窗口。有效配置、持久化状态和运行时均不触碰。
    pub(super) fn dismiss_settings(&mut self, reason: SettingsDismissReason) {
        self.settings_error = None;
        if let Some(mut draft) = self.settings_draft.take() {
            match reason {
                SettingsDismissReason::Cancel => draft.cancel(),
                SettingsDismissReason::Escape => draft.escape(),
                SettingsDismissReason::CloseWindow => draft.close(),
            };
        }
        self.leave_settings_modal();
    }

    /// 唯一从设置窗口触发保存的入口：先让 `SettingsDraft` 完成统一校验和
    /// 固定顺序的保存管线，再根据真实 outcome 决定关闭窗口或保留草稿。
    pub(super) fn save_settings_draft(&mut self, ctx: &Context) {
        let Some(mut draft) = self.settings_draft.take() else {
            return;
        };
        // 点击“保存”明确以当前草稿为准：先收起仍在等待的恢复默认确认
        // 与旧提示，成功/无改动后 leave_settings_modal 还会再次统一清理。
        self.clear_restore_defaults_ui();
        let mut classified_error: Option<AppError> = None;
        let outcome = {
            let mut adapter = SettingsSaveAdapter {
                store: &mut self.store,
                effective: &mut self.settings,
                ctx,
                saved_event: &mut self.settings_saved_event,
                classified_error: &mut classified_error,
            };
            draft.save(&mut adapter)
        };
        match outcome {
            SettingsSaveOutcome::Saved(_) => {
                self.settings_error = None;
                self.leave_settings_modal();
                self.set_notice(NoticeKind::Success, "设置已保存并应用。");
            }
            SettingsSaveOutcome::NoChanges => {
                self.settings_error = None;
                self.leave_settings_modal();
                self.set_notice(NoticeKind::Info, "没有需要保存的更改。");
            }
            SettingsSaveOutcome::Failed(failure) => {
                // Keep the complete draft, located issues and failure visible.
                // No success notice and no saved event are produced in this arm.
                // Also clear any older success toast so it cannot be mistaken
                // for a result of this failed attempt.
                self.settings_error = Some(
                    classified_error.unwrap_or_else(|| app_error_from_settings_failure(&failure)),
                );
                self.notice = None;
                self.settings_draft = Some(draft);
            }
        }
    }

    /// 当前生效设置：只由成功完成整个保存管线时更新，草稿编辑期间不变。
    pub fn effective_settings(&self) -> &Settings {
        &self.settings
    }

    /// 当前打开的设置草稿会话；窗口关闭/保存成功后为 `None`。
    pub fn settings_draft(&self) -> Option<&SettingsDraft> {
        self.settings_draft.as_ref()
    }

    /// 直接访问当前草稿，便于验证和受控编辑；不会触发持久化或运行时应用。
    pub fn settings_draft_mut(&mut self) -> Option<&mut SettingsDraft> {
        self.settings_draft.as_mut()
    }

    /// 最近一次在完整成功保存后由管线发出的已保存事件。
    pub fn last_settings_saved(&self) -> Option<&SettingsSavedEvent> {
        self.settings_saved_event.as_ref()
    }

    /// 设置窗口当前是否显示“恢复默认设置”的待确认条。
    pub fn restore_defaults_confirmation_pending(&self) -> bool {
        self.restore_defaults_prompt.is_some()
    }

    /// 设置窗口当前是否显示恢复默认的结果或失效提示。
    pub fn has_restore_defaults_feedback(&self) -> bool {
        self.restore_defaults_feedback.is_some()
    }
}

impl TermPierApp {
    pub(super) fn settings_ui(&mut self, ui: &mut Ui, p: &Palette) {
        self.ensure_settings_draft();
        let Some(draft) = self.settings_draft.as_ref() else {
            return;
        };
        let initial_theme = draft.draft().appearance.theme;
        let initial_font_size = draft.draft().terminal.font_size;
        let initial_show_hidden = draft.draft().ssh.show_hidden_files;
        let initial_keepalive = draft.draft().connection.keepalive_secs;
        // Clone the unified error so later mutable self access in this modal is
        // not blocked by a long-lived borrow. Display still goes through
        // AppError/ErrorPresentation; the raw string failure text is never shown.
        let error = self.settings_error.clone();
        // Copy transient restore-defaults UI state so the modal closures do not
        // hold a long-lived borrow of self while other controls run.
        let restore_prompt = self.restore_defaults_prompt;
        let restore_feedback = self.restore_defaults_feedback.clone();
        let width = 660.0_f32;
        ui.set_width(width);
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
        let mut theme = initial_theme;
        let mut font_size = initial_font_size;
        let mut show_hidden = initial_show_hidden;
        let mut keepalive = initial_keepalive;
        let mut close_reason: Option<SettingsDismissReason> = None;
        let mut save = false;
        let mut request_restore_defaults = false;
        let mut confirm_restore_defaults = false;
        let mut cancel_restore_defaults = false;

        ui.horizontal(|ui| {
            ui.label(RichText::new("设置").font(font_bold(22.0)).color(p.text));
            let _ = chip(ui, p, "设置草稿 · 保存后生效", p.accent_text, p.accent_soft);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if small_icon_button(ui, p, "关闭", "关闭设置（Esc，不保存草稿）").clicked()
                {
                    close_reason = Some(SettingsDismissReason::CloseWindow);
                }
            });
        });
        ui.label(
            RichText::new("外观、终端字号、隐藏文件、布局恢复与平台快捷键提示。上述设置字段的修改仅写入草稿，点击“保存”后统一校验、持久化并应用；“恢复默认设置…”只重置草稿并需再次保存，“恢复默认布局”是独立即时操作。其余设置项由对应功能批次补齐。")
                .font(font_ui(11.8))
                .color(p.text_muted),
        );
        ui.add_space(4.0);
        let divider_y = ui.cursor().top();
        ui.painter().hline(
            ui.max_rect().x_range(),
            divider_y,
            Stroke::new(1.0, p.border),
        );
        ui.add_space(4.0);

        let error_reserve = if error.is_some() { 190.0 } else { 0.0 };
        let scroll_h =
            (ui.ctx().screen_rect().height() - 265.0 - error_reserve).clamp(220.0, 590.0);
        ScrollArea::vertical()
            .id_salt("tp_settings_scroll")
            .auto_shrink([false, false])
            .max_height(scroll_h)
            .show(ui, |ui| {
                ui.set_width(width - 14.0);
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);

                // ---- Restore defaults (draft only) ----
                section_heading(ui, p, "默认设置");
                ui.horizontal_wrapped(|ui| {
                    let _ = ui.add_enabled_ui(restore_prompt.is_none(), |ui| {
                        if secondary_button(ui, p, "恢复默认设置…")
                            .on_hover_text("先弹出确认；确认后仅把全部设置项恢复为当前草稿的默认值，不会立即持久化或生效")
                            .clicked()
                        {
                            request_restore_defaults = true;
                        }
                    });
                    ui.label(
                        RichText::new("只重置当前设置草稿的全部设置项；确认后仍需点击“保存”才生效。不删除连接、分组或布局。")
                            .font(font_ui(11.2))
                            .color(p.text_faint),
                    );
                });
                if let Some(prompt) = restore_prompt {
                    ui.add_space(2.0);
                    Frame::new()
                        .fill(p.accent_soft)
                        .stroke(Stroke::new(1.0, p.accent))
                        .corner_radius(CornerRadius::same(7))
                        .inner_margin(Margin::symmetric(10, 8))
                        .show(ui, |ui| {
                            ui.set_width(width - 70.0);
                            ui.label(
                                RichText::new("恢复默认设置？")
                                    .font(font_bold(12.8))
                                    .color(p.text),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!(
                                        "确认后将当前草稿的全部设置项恢复为默认值（请求修订 {}）。确认只修改草稿，不会持久化或应用到有效配置；仍需点击“保存”才会生效。",
                                        prompt.requested_revision()
                                    ))
                                    .font(font_ui(11.5))
                                    .color(p.text_muted),
                                )
                                .wrap_mode(egui::TextWrapMode::Wrap),
                            );
                            ui.horizontal(|ui| {
                                if primary_button(ui, p, "确认恢复默认").clicked() {
                                    confirm_restore_defaults = true;
                                }
                                if secondary_button(ui, p, "取消恢复默认").clicked() {
                                    cancel_restore_defaults = true;
                                }
                            });
                        });
                } else if let Some(feedback) = &restore_feedback {
                    let (message, fill, stroke, ink) = match feedback {
                        RestoreDefaultsFeedback::Restored { requires_save: true } => (
                            "草稿已恢复为默认值，但仍需点击“保存”才会持久化并生效。"
                                .to_string(),
                            p.ok_soft,
                            p.ok,
                            p.ok,
                        ),
                        RestoreDefaultsFeedback::Restored { requires_save: false } => (
                            "草稿已恢复为默认值；当前生效配置已是默认设置，无需保存。"
                                .to_string(),
                            p.accent_soft,
                            p.accent,
                            p.accent_text,
                        ),
                        RestoreDefaultsFeedback::Stale {
                            requested_at,
                            current_revision,
                        } => (
                            format!(
                                "恢复默认确认已失效（确认时修订 {requested_at}，当前修订 {current_revision}）；未应用默认值，请重新点击“恢复默认设置…”发起确认。"
                            ),
                            p.warn_soft,
                            p.warn,
                            p.warn,
                        ),
                        RestoreDefaultsFeedback::DifferentDraft => (
                            "恢复默认确认不属于当前草稿；未应用默认值，请重新点击“恢复默认设置…”发起确认。"
                                .to_string(),
                            p.warn_soft,
                            p.warn,
                            p.warn,
                        ),
                    };
                    ui.add_space(2.0);
                    Frame::new()
                        .fill(fill)
                        .stroke(Stroke::new(1.0, stroke))
                        .corner_radius(CornerRadius::same(7))
                        .inner_margin(Margin::symmetric(10, 8))
                        .show(ui, |ui| {
                            ui.set_width(width - 70.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(message.as_str())
                                        .font(font_ui(11.8))
                                        .color(ink),
                                )
                                .wrap_mode(egui::TextWrapMode::Wrap),
                            );
                        });
                }
                ui.add_space(4.0);

                // ---- Appearance ----
                section_heading(ui, p, "外观");
                ui.horizontal(|ui| {
                    ui.add_sized(Vec2::new(150.0, 28.0), egui::Label::new(RichText::new("主题").font(font_ui(13.0)).color(p.text)));
                    for option in ThemeSetting::ALL {
                        let selected = theme == option;
                        let button = egui::Button::new(
                            RichText::new(option.label())
                                .font(if selected { font_bold(12.5) } else { font_ui(12.5) })
                                .color(if selected { p.accent_text } else { p.text_muted }),
                        )
                        .fill(if selected { p.accent_soft } else { p.button })
                        .stroke(if selected { Stroke::new(1.0, p.accent) } else { Stroke::new(1.0, p.border) })
                        .corner_radius(CornerRadius::same(6))
                        .min_size(Vec2::new(0.0, 28.0));
                        if ui.add(button).clicked() {
                            theme = option;
                        }
                    }
                });
                ui.horizontal(|ui| {
                    ui.add_space(150.0);
                    ui.label(RichText::new("跟随系统会响应操作系统的浅色 / 深色切换；主题在点击“保存”后生效。").font(font_ui(11.2)).color(p.text_faint));
                });
                ui.add_space(4.0);

                // ---- Terminal ----
                section_heading(ui, p, "终端");
                ui.horizontal(|ui| {
                    ui.add_sized(Vec2::new(150.0, 28.0), egui::Label::new(RichText::new("终端字号").font(font_ui(13.0)).color(p.text)));
                    if ui.add_enabled(font_size > Settings::TERMINAL_FONT_MIN, egui::Button::new("−").min_size(Vec2::new(30.0, 28.0))).clicked() {
                        font_size = font_size.saturating_sub(1).max(Settings::TERMINAL_FONT_MIN);
                    }
                    ui.add_sized(
                        Vec2::new(66.0, 28.0),
                        egui::Label::new(RichText::new(format!("{font_size} pt")).font(font_mono(12.6)).color(p.text)),
                    );
                    if ui.add_enabled(font_size < Settings::TERMINAL_FONT_MAX, egui::Button::new("＋").min_size(Vec2::new(30.0, 28.0))).clicked() {
                        font_size = (font_size + 1).min(Settings::TERMINAL_FONT_MAX);
                    }
                    ui.label(RichText::new("10–24 pt，默认 14；仅影响等宽终端文本").font(font_ui(11.0)).color(p.text_faint));
                });
                ui.horizontal(|ui| {
                    ui.add_space(150.0);
                    // An invalid draft value (for example one injected through
                    // a future editor) must not make the modal unusable before
                    // validation can show its located error. Keep the numeric
                    // value visible as entered, but clamp only this preview font.
                    let preview_font_size =
                        font_size.clamp(Settings::TERMINAL_FONT_MIN, Settings::TERMINAL_FONT_MAX);
                    Frame::new()
                        .fill(p.terminal_bg)
                        .stroke(Stroke::new(1.0, p.terminal_border))
                        .corner_radius(CornerRadius::same(7))
                        .inner_margin(Margin::symmetric(10, 7))
                        .show(ui, |ui| {
                            ui.set_width(456.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new("dev@api-01 /srv/orders $ echo 终端字号预览")
                                        .font(font_mono(f32::from(preview_font_size)))
                                        .color(p.terminal_text),
                                )
                                .wrap_mode(egui::TextWrapMode::Extend),
                            );
                        });
                });
                ui.horizontal(|ui| {
                    ui.add_space(150.0);
                    ui.label(RichText::new("上方预览跟随草稿字号；保存后再应用到终端（真实 PTY 行列同步随 B02 验证）。").font(font_ui(11.2)).color(p.text_faint));
                });
                ui.add_space(4.0);

                // ---- Layout ----
                section_heading(ui, p, "布局与窗口");
                ui.horizontal_wrapped(|ui| {
                    ui.add_sized(Vec2::new(150.0, 28.0), egui::Label::new(RichText::new("布局偏好").font(font_ui(13.0)).color(p.text)));
                    ui.label(
                        RichText::new("左右显示状态、宽度按主机独立保存。临时专注与窄窗抽屉不写入偏好。")
                            .font(font_ui(12.0))
                            .color(p.text_muted),
                    );
                });
                if let Some(host) = self.active_workspace_host().map(str::to_string) {
                    let prefs = self.layout_for(&host);
                    let host_name = self.config.host(&host).map(|h| h.name.clone()).unwrap_or_else(|| host.clone());
                    ui.horizontal(|ui| {
                        ui.add_space(150.0);
                        ui.label(
                            RichText::new(format!(
                                "当前主机 {host_name}：左侧 {} {:.0}px · 右侧 {} {:.0}px{}",
                                if prefs.left_visible { "展开" } else { "隐藏" },
                                prefs.left_width,
                                if prefs.right_visible { "展开" } else { "隐藏" },
                                prefs.right_width,
                                if self.focus_hosts.contains(&host) { " · 专注中（临时）" } else { "" }
                            ))
                            .font(font_ui(11.8))
                            .color(p.text_muted),
                        );
                    });
                }
                ui.horizontal(|ui| {
                    ui.add_space(150.0);
                    if secondary_button(ui, p, "恢复默认布局").on_hover_text("重置所有主机的左右可见性与宽度为默认值；不删除连接、分组或设置").clicked() {
                        self.reset_all_layouts();
                    }
                    ui.label(RichText::new("默认：两侧展开，左 256px / 右 280px；不删除连接与分组").font(font_ui(11.0)).color(p.text_faint));
                });
                ui.add_space(4.0);

                // ---- SSH & files ----
                section_heading(ui, p, "SSH 与文件");
                ui.horizontal(|ui| {
                    ui.add_sized(Vec2::new(150.0, 28.0), egui::Label::new(RichText::new("隐藏文件").font(font_ui(13.0)).color(p.text)));
                    let mut checked = show_hidden;
                    if ui.checkbox(&mut checked, RichText::new("显示隐藏文件（点文件）").font(font_ui(12.6)).color(p.text)).changed() {
                        show_hidden = checked;
                    }
                });
                ui.horizontal(|ui| {
                    ui.add_space(150.0);
                    ui.label(RichText::new("保存后影响演示文件列表与后续 SFTP 面板；不修改任何远端文件。").font(font_ui(11.2)).color(p.text_faint));
                });
                ui.horizontal(|ui| {
                    ui.add_sized(Vec2::new(150.0, 28.0), egui::Label::new(RichText::new("SSH 保活间隔").font(font_ui(13.0)).color(p.text)));
                    ui.add(
                        egui::DragValue::new(&mut keepalive)
                            .range(0..=3600)
                            .speed(5)
                            .suffix(" 秒"),
                    );
                    ui.label(RichText::new("0 = 关闭；默认 30 秒。只发送 SSH keepalive，不触发重新登录或重放输入。").font(font_ui(11.0)).color(p.text_faint));
                });
                ui.add_space(4.0);

                // ---- Shortcuts ----
                section_heading(ui, p, "快捷键");
                ui.horizontal(|ui| {
                    let platform_label = match self.platform {
                        Platform::WindowsLinux => "当前平台：Windows / Linux（按编译目标选择键位）",
                        Platform::MacOs => "当前平台：macOS（⌘ 与 ⌃ 分开）",
                    };
                    let _ = chip(ui, p, platform_label, p.accent_text, p.accent_soft);
                });
                ui.add_space(2.0);
                for hint in shortcut_hints(self.platform) {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(RichText::new(hint.label).font(font_ui(12.4)).color(p.text));
                            ui.label(RichText::new(hint.scope).font(font_ui(10.6)).color(p.text_faint));
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            kbd_chip(ui, p, hint.keys);
                        });
                    });
                    let y = ui.cursor().top() + 1.0;
                    ui.painter().hline(ui.max_rect().x_range(), y, Stroke::new(1.0, p.border));
                    ui.add_space(1.0);
                }
                ui.add_space(4.0);
                ui.add(
                    egui::Label::new(
                        RichText::new("B01 已实现设置、新终端、中断 Ctrl+C、关闭页签与菜单键的路由；真实远端中断、终端查找与文本复制/粘贴随 B02 接入。macOS 键位由单元测试覆盖，真实 macOS 运行待验。")
                            .font(font_ui(11.2))
                            .color(p.text_muted),
                    )
                    .wrap_mode(egui::TextWrapMode::Wrap),
                );
                ui.add_space(6.0);
                ui.label(RichText::new(format!("界面字体：{}", self.fonts.summary())).font(font_ui(10.8)).color(p.text_faint));
                ui.add_space(6.0);
            });

        if let Some(error) = &error {
            // Show the shared classification plus the sanitized technical
            // detail needed to locate the failed field. AppError already passed
            // the detail through the common redaction layer.
            let presentation = error.presentation_with_detail(true);
            ui.add_space(4.0);
            Frame::new()
                .fill(p.warn_soft)
                .stroke(Stroke::new(1.0, p.warn))
                .corner_radius(CornerRadius::same(7))
                .inner_margin(Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.set_width(width - 20.0);
                    ui.label(
                        RichText::new(format!("{}：{}", presentation.title, presentation.summary))
                            .font(font_bold(12.2))
                            .color(p.warn),
                    );
                    ui.label(
                        RichText::new(&presentation.next_step)
                            .font(font_ui(11.8))
                            .color(p.warn),
                    );
                    if let Some(detail) = &presentation.technical_detail {
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new("技术详情（已脱敏）")
                                .font(font_ui(10.8))
                                .color(p.text_muted),
                        );
                        ui.add(
                            egui::Label::new(
                                RichText::new(detail.as_str())
                                    .font(font_ui(11.5))
                                    .color(p.warn),
                            )
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                    }
                });
        }

        ui.add_space(4.0);
        let bottom_y = ui.cursor().top();
        ui.painter().hline(
            ui.max_rect().x_range(),
            bottom_y,
            Stroke::new(1.0, p.border),
        );
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    RichText::new("仅“保存”会提交当前设置草稿；取消、Esc 或关闭会丢弃草稿。")
                        .font(font_ui(11.0))
                        .color(p.text_faint),
                );
                ui.label(
                    RichText::new("设置保存在当前配置目录；正式与演示模式相互隔离。")
                        .font(font_ui(11.0))
                        .color(p.text_faint),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if primary_button(ui, p, "保存").clicked() {
                    save = true;
                }
                if secondary_button(ui, p, "取消").clicked() {
                    close_reason = Some(SettingsDismissReason::Cancel);
                }
            });
        });

        // This is the only place the window writes its controls back, and it
        // only writes the open draft. Persistence and runtime application are
        // reached exclusively by the explicit 保存 action below.
        let changed = theme != initial_theme
            || font_size != initial_font_size
            || show_hidden != initial_show_hidden
            || keepalive != initial_keepalive;
        if changed {
            if let Some(draft) = self.settings_draft.as_mut() {
                let editable = draft.draft_mut();
                if theme != initial_theme {
                    editable.appearance.theme = theme;
                }
                if font_size != initial_font_size {
                    editable.terminal.font_size = font_size;
                }
                if show_hidden != initial_show_hidden {
                    editable.ssh.show_hidden_files = show_hidden;
                }
                if keepalive != initial_keepalive {
                    editable.connection.keepalive_secs = keepalive;
                }
            }
            // A previous restore-defaults result no longer describes an
            // edited draft. Any pending confirmation token is intentionally
            // kept so SettingsDraft can reject it as stale if confirmed later.
            self.restore_defaults_feedback = None;
        }
        if confirm_restore_defaults {
            self.confirm_restore_defaults_confirmation();
        } else if cancel_restore_defaults {
            self.cancel_restore_defaults_confirmation();
        } else if request_restore_defaults {
            self.request_restore_defaults_confirmation();
        }
        if save {
            self.save_settings_draft(ui.ctx());
        } else if let Some(reason) = close_reason {
            self.dismiss_settings(reason);
        }
    }
}
