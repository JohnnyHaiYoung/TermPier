//! Settings modal content: appearance, terminal font size, layout restore,
//! hidden files and platform shortcut hints.

use super::widgets::*;
use super::{
    app_error_from_settings_failure, app_error_from_store, NoticeKind, RestoreDefaultsFeedback,
    TermPierApp,
};
use crate::m1::actions::{
    ActionTrigger, ShortcutChord, ShortcutViolation, MAX_SHORTCUTS_PER_ACTION,
};
use crate::m1::errors::AppError;
use crate::m1::settings::{
    RestoreDefaultsError, RestoreDefaultsScope, SettingsCallbacks, SettingsDismissReason,
    SettingsDraft, SettingsSaveFailure, SettingsSaveOutcome, SettingsSavedEvent, SettingsSnapshot,
    ShortcutBinding, ShortcutsSettings,
};
use crate::model::*;
use crate::shortcuts::{
    default_shortcut_settings, validate_application_shortcut_settings, FocusRegion, KeyInput,
    Platform,
};
use crate::store::Store;
use crate::theme::*;
use egui::{
    Align, Align2, Context, CornerRadius, Frame, Id, Layout, Margin, Order, Pos2, RichText,
    ScrollArea, Sense, Stroke, Ui, Vec2,
};

/// Bridges the unified `SettingsDraft` save pipeline to TermPier's real
/// persistence and runtime. The pipeline still owns ordering: validation →
/// persist transaction → apply runtime → emit saved, with both compensation
/// hooks called after a runtime failure.
struct SettingsSaveAdapter<'a> {
    store: &'a mut Store,
    effective: &'a mut Settings,
    shortcut_settings: &'a mut ShortcutsSettings,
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
        // Persist legacy settings and the complete shortcut bindings in one
        // SQLite transaction so the snapshot is stored as a unit.
        match self
            .store
            .save_settings_with_shortcuts(&next.to_settings(), &next.shortcuts)
        {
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
            .save_settings_with_shortcuts(&previous_settings, &previous.shortcuts)
            .map_err(|error| format!("回滚设置失败：{error}"))?;
        match self.store.load_settings() {
            Ok(actual) if actual == previous_settings => Ok(()),
            Ok(_) => Err("回滚后读回的设置与有效配置不一致".to_string()),
            Err(error) => Err(format!("回滚后无法确认设置：{error}")),
        }?;
        match self.store.load_shortcut_settings() {
            Ok(Some(actual)) if actual == previous.shortcuts => Ok(()),
            Ok(_) => Err("回滚后读回的快捷键绑定与有效配置不一致".to_string()),
            Err(error) => Err(format!("回滚后无法确认快捷键设置：{error}")),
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
        *self.shortcut_settings = next.shortcuts.clone();
        crate::theme::apply(self.ctx, candidate.theme);
        let mut replayed = SettingsSnapshot::from_settings(&candidate);
        replayed.shortcuts = next.shortcuts.clone();
        if replayed != *next {
            return Err(
                "当前运行时只接入主题、终端字号、隐藏文件、最近优先、SSH 保活间隔与快捷键绑定，无法完整应用草稿中的其他设置项。"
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
        *self.shortcut_settings = previous.shortcuts.clone();
        crate::theme::apply(self.ctx, previous_settings.theme);
        Ok(())
    }

    fn emit_saved(&mut self, event: &SettingsSavedEvent) {
        *self.saved_event = Some(event.clone());
    }
}

/// 一次统一设置保存尝试：保留核心 outcome 和已分类的 AppError，供窗口保存
/// 与设置窗外的单项设置开关共用。
struct SettingsDraftAttempt {
    outcome: SettingsSaveOutcome,
    error: Option<AppError>,
}

/// 只展示当前真正有控件的设置分类；未实现分类不得出现在导航。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SettingsPane {
    Appearance,
    Terminal,
    Layout,
    SshFiles,
    Shortcuts,
}

impl SettingsPane {
    const ALL: [Self; 5] = [
        Self::Appearance,
        Self::Terminal,
        Self::Layout,
        Self::SshFiles,
        Self::Shortcuts,
    ];

    const fn label(self) -> &'static str {
        match self {
            Self::Appearance => "外观",
            Self::Terminal => "终端",
            Self::Layout => "布局与窗口",
            Self::SshFiles => "SSH 与文件",
            Self::Shortcuts => "快捷键",
        }
    }

    const fn scroll_salt(self) -> &'static str {
        match self {
            Self::Appearance => "tp_settings_scroll_appearance",
            Self::Terminal => "tp_settings_scroll_terminal",
            Self::Layout => "tp_settings_scroll_layout",
            Self::SshFiles => "tp_settings_scroll_ssh_files",
            Self::Shortcuts => "tp_settings_scroll_shortcuts",
        }
    }
}

impl Default for SettingsPane {
    fn default() -> Self {
        Self::Appearance
    }
}

/// 胶囊点击后打开的绑定编辑弹层目标。索引指向 SettingsDraft 中完整的
/// shortcut bindings 向量；删除/切换分类/保存时关闭弹层，避免悬空索引。
#[derive(Clone, Debug)]
struct ShortcutBindingEditor {
    action_id: String,
    binding_index: usize,
}

/// 设置窗口的临时 UI 状态（仅 egui Context temp data，不持久化，也不进入
/// SettingsDraft）。离开设置窗口或开始新会话时清除。
#[derive(Clone, Debug, Default)]
struct SettingsWindowMemory {
    pane: SettingsPane,
    shortcut_capture: Option<String>,
    shortcut_error: Option<String>,
    binding_editor: Option<ShortcutBindingEditor>,
}

const SETTINGS_WINDOW_MEMORY_ID: &str = "tp_settings_window_memory_v2";

fn settings_window_memory(ctx: &Context) -> SettingsWindowMemory {
    ctx.data_mut(|data| {
        data.get_temp::<SettingsWindowMemory>(Id::new(SETTINGS_WINDOW_MEMORY_ID))
            .unwrap_or_default()
    })
}

fn store_settings_window_memory(ctx: &Context, memory: &SettingsWindowMemory) {
    ctx.data_mut(|data| {
        data.insert_temp(Id::new(SETTINGS_WINDOW_MEMORY_ID), memory.clone());
    });
}

fn clear_settings_window_memory(ctx: &Context) {
    ctx.data_mut(|data| {
        data.remove::<SettingsWindowMemory>(Id::new(SETTINGS_WINDOW_MEMORY_ID));
    });
}

/// 可见错误里的已知 action_id 也替换为中文动作名，避免任何内部 ID 暴露。
fn humanize_action_ids(text: &str, actions: &[(String, String)]) -> String {
    let mut displayed = text.to_string();
    for (action_id, label) in actions {
        if !action_id.is_empty() {
            displayed = displayed.replace(action_id, &format!("「{label}」"));
        }
    }
    displayed
}

fn action_label(actions: &[(String, String)], action_id: &str) -> String {
    actions
        .iter()
        .find(|(id, _)| id == action_id)
        .map(|(_, label)| label.clone())
        .unwrap_or_else(|| "当前动作".to_string())
}

fn settings_nav_button(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    selected: bool,
    width: f32,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 36.0), Sense::click());
    let fill = if selected {
        p.accent_soft
    } else if response.hovered() {
        p.button_hover
    } else {
        egui::Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
    let text_color = if selected {
        p.accent_text
    } else {
        p.text_muted
    };
    let font = if selected {
        font_bold(12.8)
    } else {
        font_ui(12.6)
    };
    ui.painter().text(
        Pos2::new(rect.left() + 12.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        text_color,
    );
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn settings_page_heading(ui: &mut Ui, p: &Palette, title: &str) {
    ui.add_space(2.0);
    ui.label(RichText::new(title).font(font_bold(20.0)).color(p.text));
    ui.add_space(4.0);
}

/// H5 紧凑行捕获后的即时校验。最终保存仍由 SettingsDraft 的通用校验与注册表
/// 校验兜底；这里只让明显非法/冲突/超上限的捕获不进入草稿，并给出中文定位。
fn captured_shortcut_binding(
    platform: Platform,
    action_id: &str,
    chord: ShortcutChord,
    actions: &[(String, String)],
    bindings: &[ShortcutBinding],
) -> Result<ShortcutBinding, String> {
    match chord.validate_for(platform) {
        Ok(()) => {}
        Err(ShortcutViolation::ModifierRequired) => {
            return Err("新快捷键不符合当前平台规则：普通键须含 Ctrl／Alt（macOS 可为 Command），F1–F12 可单独使用。".to_string());
        }
        Err(ShortcutViolation::UnsupportedCharacter(_)) => {
            return Err("新快捷键不符合当前平台规则：此字符不能用作快捷键。".to_string());
        }
        Err(ShortcutViolation::InvalidFunctionKey(_)) => {
            return Err("新快捷键不符合当前平台规则：仅支持 F1–F12。".to_string());
        }
    }
    let count = bindings
        .iter()
        .filter(|binding| binding.action_id == action_id)
        .count();
    if count >= MAX_SHORTCUTS_PER_ACTION {
        return Err(format!(
            "每个动作最多设置 {MAX_SHORTCUTS_PER_ACTION} 个快捷键，请先删除一个绑定。"
        ));
    }
    if let Some(existing) = bindings
        .iter()
        .find(|binding| binding.enabled && ShortcutChord::parse(&binding.keys).ok() == Some(chord))
    {
        let label = action_label(actions, &existing.action_id);
        return Err(format!(
            "{chord} 已分配给“{label}”；请换一个按键，或先删除/停用原绑定。"
        ));
    }
    Ok(ShortcutBinding::enabled(action_id, chord.to_string()))
}

impl TermPierApp {
    fn ensure_settings_draft(&mut self) {
        if self.settings_draft.is_none() {
            self.settings_draft = Some(SettingsDraft::new(self.effective_settings_snapshot()));
        }
    }

    /// 统一提交入口：设置窗口“保存”和设置窗外单项设置开关都走这里。
    /// 校验（通用快照 + 快捷键注册表）通过后才调用真正的 `SettingsDraft::save`；
    /// 持久化、运行时应用、回滚/恢复与已保存事件全部由核心管线执行。
    fn commit_settings_draft(
        &mut self,
        draft: &mut SettingsDraft,
        ctx: &Context,
    ) -> SettingsDraftAttempt {
        // The generic SettingsSnapshot validation runs first so its located,
        // redacted messages stay the single source of truth. Only when it
        // passes do we add application-level checks: every shortcut must name
        // a registered shortcut action and be platform-legal. No persistence
        // happens before these checks pass.
        if draft.validate() {
            let registry_issues = validate_application_shortcut_settings(
                self.action_registry(),
                self.platform,
                &draft.draft().shortcuts,
            );
            if !registry_issues.is_empty() {
                let failure = SettingsSaveFailure::Validation {
                    stage: registry_issues[0].stage,
                    issues: registry_issues,
                };
                let error = app_error_from_settings_failure(&failure);
                return SettingsDraftAttempt {
                    outcome: SettingsSaveOutcome::Failed(failure),
                    error: Some(error),
                };
            }
        }
        let mut classified_error: Option<AppError> = None;
        let outcome = {
            let mut adapter = SettingsSaveAdapter {
                store: &mut self.store,
                effective: &mut self.settings,
                shortcut_settings: &mut self.shortcut_settings,
                ctx,
                saved_event: &mut self.settings_saved_event,
                classified_error: &mut classified_error,
            };
            draft.save(&mut adapter)
        };
        let error = match &outcome {
            SettingsSaveOutcome::Failed(failure) => {
                Some(classified_error.unwrap_or_else(|| app_error_from_settings_failure(failure)))
            }
            SettingsSaveOutcome::Saved(_) | SettingsSaveOutcome::NoChanges => None,
        };
        SettingsDraftAttempt { outcome, error }
    }

    /// 真实开关在设置窗口之外触发的单项设置变更：从当前有效快照建立临时
    /// `SettingsDraft`，只改这一项后立即调用同一个 `commit_settings_draft`。
    /// 成功才更新有效设置/Store 并返回 true；失败时由统一管线完成补偿，
    /// 保留原状态、分类错误并显示警告 toast，返回 false 供调用方避免假成功提示。
    pub fn apply_single_setting_change(
        &mut self,
        ctx: &Context,
        change: impl FnOnce(&mut SettingsSnapshot),
    ) -> bool {
        // 设置窗口打开时这些控件不可操作；绝不让临时草稿绕过正在编辑的
        // 窗口草稿或替换其失败状态。
        if self.settings_open || self.settings_draft.is_some() {
            return false;
        }
        let mut draft = SettingsDraft::new(self.effective_settings_snapshot());
        change(draft.draft_mut());
        let SettingsDraftAttempt { outcome, error } = self.commit_settings_draft(&mut draft, ctx);
        match outcome {
            SettingsSaveOutcome::Saved(_) | SettingsSaveOutcome::NoChanges => {
                self.settings_error = None;
                true
            }
            SettingsSaveOutcome::Failed(_) => {
                let error = error.expect("failed settings commit must classify an AppError");
                self.settings_error = Some(error.clone());
                self.set_app_error_notice(error);
                false
            }
        }
    }

    /// 恢复默认确认与结果提示都只属于当前打开会话；离开设置窗口时清零。
    fn clear_restore_defaults_ui(&mut self) {
        self.restore_defaults_prompt = None;
        self.restore_defaults_feedback = None;
    }

    /// Escape 的局部优先层：快捷键捕获只取消捕获（不改绑定、不关设置）；
    /// 绑定编辑弹层只关闭弹层。其余情况返回 false，由 handle_escape 原路径
    /// 关闭整个设置窗口并丢弃草稿。
    pub(super) fn handle_settings_overlay_escape(&mut self) -> bool {
        let mut memory = settings_window_memory(&self.egui_ctx);
        if memory.shortcut_capture.take().is_some() {
            memory.shortcut_error = None;
            store_settings_window_memory(&self.egui_ctx, &memory);
            return true;
        }
        if memory.binding_editor.take().is_some() {
            store_settings_window_memory(&self.egui_ctx, &memory);
            return true;
        }
        false
    }

    fn leave_settings_modal(&mut self) {
        self.settings_open = false;
        clear_settings_window_memory(&self.egui_ctx);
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
        // "Restore defaults" means the registry's platform default shortcut
        // bindings, not an unbound shortcut list. Materialize them into the
        // draft only (saving is still required).
        let default_shortcuts = default_shortcut_settings(self.action_registry(), self.platform);
        let Some(draft) = self.settings_draft.as_mut() else {
            self.restore_defaults_feedback = Some(RestoreDefaultsFeedback::DifferentDraft);
            return;
        };
        match draft.confirm_restore_defaults(prompt) {
            Ok(outcome) => {
                let mut requires_save = outcome.requires_save;
                if draft.draft().shortcuts.bindings.is_empty() {
                    draft.draft_mut().shortcuts = default_shortcuts;
                    requires_save = draft.dirty();
                }
                // The draft changed as a unit; any old save error no longer
                // describes the current editable configuration.
                self.settings_error = None;
                self.restore_defaults_feedback =
                    Some(RestoreDefaultsFeedback::Restored { requires_save });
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

    /// 从设置窗口触发“保存”：让同一份 SettingsDraft 走统一提交管线，再根据
    /// 真实 outcome 决定关闭窗口还是保留草稿与分类错误。
    pub(super) fn save_settings_draft(&mut self, ctx: &Context) {
        let Some(mut draft) = self.settings_draft.take() else {
            return;
        };
        // 点击“保存”明确以当前草稿为准：先收起仍在等待的恢复默认确认
        // 与旧提示，成功/无改动后 leave_settings_modal 还会再次统一清理。
        self.clear_restore_defaults_ui();
        let SettingsDraftAttempt { outcome, error } = self.commit_settings_draft(&mut draft, ctx);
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
            SettingsSaveOutcome::Failed(_) => {
                // Keep the complete draft, located issues and failure visible.
                // No success notice and no saved event are produced in this arm.
                // Also clear any older success toast so it cannot be mistaken
                // for a result of this failed attempt.
                self.settings_error = error;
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
        let ctx = ui.ctx().clone();
        let mut window_memory = settings_window_memory(&ctx);

        let initial_theme = draft.draft().appearance.theme;
        let initial_font_size = draft.draft().terminal.font_size;
        let initial_show_hidden = draft.draft().ssh.show_hidden_files;
        let initial_keepalive = draft.draft().connection.keepalive_secs;
        let initial_shortcut_bindings = draft.draft().shortcuts.bindings.clone();
        let mut shortcut_bindings = initial_shortcut_bindings.clone();
        let shortcut_actions: Vec<(String, String)> = self
            .action_registry()
            .actions()
            .filter(|definition| definition.supports(ActionTrigger::Shortcut))
            .map(|definition| (definition.id().to_string(), definition.label().to_string()))
            .collect();

        // Clone modal-level state so the rendering closures never hold a
        // long-lived borrow of self or of the draft session.
        let error = self.settings_error.clone();
        let restore_prompt = self.restore_defaults_prompt;
        let restore_feedback = self.restore_defaults_feedback.clone();

        let screen = ctx.screen_rect();
        let width = (screen.width() - 80.0).clamp(660.0, 900.0);
        let body_height = (screen.height() - 260.0).clamp(300.0, 540.0);
        let nav_width = 184.0_f32;
        let nav_inner_width = nav_width - 20.0;
        let nav_inner_height = body_height - 28.0;
        let main_width = width - nav_width;
        let main_inner_width = main_width - 52.0;
        let main_inner_height = body_height - 28.0;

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
        let mut navigation_request: Option<SettingsPane> = None;
        let mut remove_shortcut_binding: Option<usize> = None;
        let mut open_binding_editor: Option<ShortcutBindingEditor> = None;
        let mut begin_capture: Option<String> = None;
        let mut toggle_editor_binding: Option<bool> = None;
        let mut delete_editor_binding = false;
        let mut close_binding_editor = false;

        // ---------------------------------------------------------------- header
        ui.horizontal(|ui| {
            ui.label(RichText::new("设置").font(font_bold(21.0)).color(p.text));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if small_icon_button(ui, p, "关闭", "关闭设置（Esc，不保存草稿）").clicked()
                {
                    close_reason = Some(SettingsDismissReason::CloseWindow);
                }
            });
        });
        ui.add_space(2.0);
        let divider_y = ui.cursor().top();
        ui.painter().hline(
            ui.max_rect().x_range(),
            divider_y,
            Stroke::new(1.0, p.border),
        );
        ui.add_space(2.0);

        // -------------------------------------------------- H5 two-column body
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;

            Frame::new()
                .fill(p.bg)
                .inner_margin(Margin::symmetric(10, 14))
                .show(ui, |ui| {
                    ui.vertical(|ui| {
                    ui.set_width(nav_inner_width);
                    ui.set_min_height(nav_inner_height);
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                    let nav_top = ui.cursor().top();
                    let nav_bottom = nav_top + nav_inner_height;
                    ui.label(
                        RichText::new("设置分类")
                            .font(font_bold(10.8))
                            .color(p.text_faint),
                    );
                    ui.add_space(2.0);
                    for pane in SettingsPane::ALL {
                        let selected = window_memory.pane == pane;
                        if settings_nav_button(ui, p, pane.label(), selected, nav_inner_width)
                            .clicked()
                            && !selected
                        {
                            navigation_request = Some(pane);
                        }
                    }
                    let after_nav = ui.cursor().top();
                    ui.add_space((nav_bottom - after_nav - 32.0).max(0.0));
                    let _ = ui.add_enabled_ui(restore_prompt.is_none(), |ui| {
                        if secondary_button(ui, p, "恢复默认设置…")
                            .on_hover_text("先弹出确认；确认后仅把全部设置项恢复为当前草稿的默认值，不会立即持久化或生效")
                            .clicked()
                        {
                            request_restore_defaults = true;
                        }
                    });
                    });
                });

            Frame::new()
                .fill(p.panel)
                .inner_margin(Margin::symmetric(26, 14))
                .show(ui, |ui| {
                    ui.vertical(|ui| {
                    ui.set_width(main_inner_width);
                    ui.set_min_height(main_inner_height);
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
                    let content_top = ui.cursor().top();
                    let banner_width = (main_inner_width - 20.0).max(200.0);

                    // Restore-default-settings confirmation/feedback stays fixed
                    // above the current category so a scrolled category never
                    // hides a pending or stale confirmation.
                    if restore_prompt.is_some() {
                        Frame::new()
                            .fill(p.accent_soft)
                            .stroke(Stroke::new(1.0, p.accent))
                            .corner_radius(CornerRadius::same(7))
                            .inner_margin(Margin::symmetric(10, 8))
                            .show(ui, |ui| {
                                ui.set_width(banner_width);
                                ui.label(
                                    RichText::new("恢复默认设置？")
                                        .font(font_bold(12.8))
                                        .color(p.text),
                                );
                                ui.add(
                                    egui::Label::new(
                                        RichText::new("确认后将当前全部设置恢复为默认值。只修改草稿，仍需点击“保存”才会生效。")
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
                            RestoreDefaultsFeedback::Stale { .. } => (
                                "恢复默认确认已失效；未应用默认值，请重新点击“恢复默认设置…”发起确认。"
                                    .to_string(),
                                p.warn_soft,
                                p.warn,
                                p.warn,
                            ),
                            RestoreDefaultsFeedback::DifferentDraft => (
                                "恢复默认确认已失效；未应用默认值，请重新点击“恢复默认设置…”发起确认。"
                                    .to_string(),
                                p.warn_soft,
                                p.warn,
                                p.warn,
                            ),
                        };
                        Frame::new()
                            .fill(fill)
                            .stroke(Stroke::new(1.0, stroke))
                            .corner_radius(CornerRadius::same(7))
                            .inner_margin(Margin::symmetric(10, 8))
                            .show(ui, |ui| {
                                ui.set_width(banner_width);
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

                    if let Some(error) = &error {
                        // Show the shared classification plus sanitized detail.
                        // Known shortcut action ids in core error text are
                        // displayed as their Chinese labels only.
                        let presentation = error.presentation_with_detail(true);
                        let displayed_detail = presentation
                            .technical_detail
                            .as_deref()
                            .map(|detail| humanize_action_ids(detail, &shortcut_actions));
                        Frame::new()
                            .fill(p.warn_soft)
                            .stroke(Stroke::new(1.0, p.warn))
                            .corner_radius(CornerRadius::same(7))
                            .inner_margin(Margin::symmetric(10, 8))
                            .show(ui, |ui| {
                                ui.set_width(banner_width);
                                ui.label(
                                    RichText::new(format!(
                                        "{}：{}",
                                        presentation.title, presentation.summary
                                    ))
                                    .font(font_bold(12.2))
                                    .color(p.warn),
                                );
                                ui.label(
                                    RichText::new(&presentation.next_step)
                                        .font(font_ui(11.8))
                                        .color(p.warn),
                                );
                                if let Some(detail) = &displayed_detail {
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

                    let used_height = (ui.cursor().top() - content_top).max(0.0);
                    let scroll_h = (main_inner_height - used_height).max(120.0);
                    ScrollArea::vertical()
                        .id_salt(window_memory.pane.scroll_salt())
                        .auto_shrink([false, false])
                        .max_height(scroll_h)
                        .show(ui, |ui| {
                            let content_width = (main_inner_width - 14.0).max(200.0);
                            ui.set_width(content_width);
                            ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);

                            match window_memory.pane {
                                SettingsPane::Appearance => {
                                    settings_page_heading(ui, p, "外观");
                                    section_heading(ui, p, "界面主题");
                                    ui.horizontal_wrapped(|ui| {
                                        for option in ThemeSetting::ALL {
                                            let selected = theme == option;
                                            let button = egui::Button::new(
                                                RichText::new(option.label())
                                                    .font(if selected {
                                                        font_bold(12.8)
                                                    } else {
                                                        font_ui(12.6)
                                                    })
                                                    .color(if selected {
                                                        p.accent_text
                                                    } else {
                                                        p.text_muted
                                                    }),
                                            )
                                            .fill(if selected {
                                                p.accent_soft
                                            } else {
                                                p.surface
                                            })
                                            .stroke(if selected {
                                                Stroke::new(1.0, p.accent)
                                            } else {
                                                Stroke::new(1.0, p.border)
                                            })
                                            .corner_radius(CornerRadius::same(7))
                                            .min_size(Vec2::new(128.0, 36.0));
                                            if ui.add(button).clicked() {
                                                theme = option;
                                            }
                                        }
                                    });
                                }
                                SettingsPane::Terminal => {
                                    settings_page_heading(ui, p, "终端");
                                    section_heading(ui, p, "显示");
                                    ui.horizontal(|ui| {
                                        ui.vertical(|ui| {
                                            ui.label(
                                                RichText::new("终端字号")
                                                    .font(font_bold(13.0))
                                                    .color(p.text),
                                            );
                                            ui.label(
                                                RichText::new("10–24 pt · 仅影响等宽终端文本")
                                                    .font(font_ui(11.2))
                                                    .color(p.text_faint),
                                            );
                                        });
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                if ui
                                                    .add_enabled(
                                                        font_size < Settings::TERMINAL_FONT_MAX,
                                                        egui::Button::new("＋")
                                                            .min_size(Vec2::new(34.0, 30.0)),
                                                    )
                                                    .clicked()
                                                {
                                                    font_size = (font_size + 1)
                                                        .min(Settings::TERMINAL_FONT_MAX);
                                                }
                                                ui.add_sized(
                                                    Vec2::new(62.0, 30.0),
                                                    egui::Label::new(
                                                        RichText::new(format!("{font_size} pt"))
                                                            .font(font_mono(12.6))
                                                            .color(p.text),
                                                    ),
                                                );
                                                if ui
                                                    .add_enabled(
                                                        font_size > Settings::TERMINAL_FONT_MIN,
                                                        egui::Button::new("−")
                                                            .min_size(Vec2::new(34.0, 30.0)),
                                                    )
                                                    .clicked()
                                                {
                                                    font_size = font_size
                                                        .saturating_sub(1)
                                                        .max(Settings::TERMINAL_FONT_MIN);
                                                }
                                            },
                                        );
                                    });
                                    ui.add_space(6.0);
                                    // Keep invalid draft numbers (e.g. injected
                                    // validation cases) out of the preview font
                                    // size so the modal remains usable and the
                                    // located error can be shown.
                                    let preview_font_size = font_size.clamp(
                                        Settings::TERMINAL_FONT_MIN,
                                        Settings::TERMINAL_FONT_MAX,
                                    );
                                    Frame::new()
                                        .fill(p.terminal_bg)
                                        .stroke(Stroke::new(1.0, p.terminal_border))
                                        .corner_radius(CornerRadius::same(7))
                                        .inner_margin(Margin::symmetric(10, 8))
                                        .show(ui, |ui| {
                                            ui.set_width(
                                                (content_width - 24.0).max(180.0),
                                            );
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(
                                                        "dev@api-01 /srv/orders $ echo 终端字号预览",
                                                    )
                                                    .font(font_mono(f32::from(preview_font_size)))
                                                    .color(p.terminal_text),
                                                )
                                                .wrap_mode(egui::TextWrapMode::Extend),
                                            );
                                        });
                                }
                                SettingsPane::Layout => {
                                    settings_page_heading(ui, p, "布局与窗口");
                                    section_heading(ui, p, "布局偏好");
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new("左右显示状态、宽度按主机独立保存。临时专注与窄窗抽屉不写入偏好。")
                                                .font(font_ui(12.0))
                                                .color(p.text_muted),
                                        )
                                        .wrap_mode(egui::TextWrapMode::Wrap),
                                    );
                                    if let Some(host) =
                                        self.active_workspace_host().map(str::to_string)
                                    {
                                        let prefs = self.layout_for(&host);
                                        let host_name = self
                                            .config
                                            .host(&host)
                                            .map(|h| h.name.clone())
                                            .unwrap_or_else(|| host.clone());
                                        ui.label(
                                            RichText::new(format!(
                                                "当前主机 {host_name}：左侧 {} {:.0}px · 右侧 {} {:.0}px{}",
                                                if prefs.left_visible { "展开" } else { "隐藏" },
                                                prefs.left_width,
                                                if prefs.right_visible { "展开" } else { "隐藏" },
                                                prefs.right_width,
                                                if self.focus_hosts.contains(&host) {
                                                    " · 专注中（临时）"
                                                } else {
                                                    ""
                                                }
                                            ))
                                            .font(font_ui(11.8))
                                            .color(p.text_muted),
                                        );
                                    }
                                    ui.add_space(4.0);
                                    if secondary_button(ui, p, "恢复默认布局")
                                        .on_hover_text("重置所有主机的左右可见性与宽度为默认值；不删除连接、分组或设置")
                                        .clicked()
                                    {
                                        self.reset_all_layouts();
                                    }
                                    ui.label(
                                        RichText::new("默认：两侧展开，左 256px / 右 280px；不删除连接与分组")
                                            .font(font_ui(11.0))
                                            .color(p.text_faint),
                                    );
                                }
                                SettingsPane::SshFiles => {
                                    settings_page_heading(ui, p, "SSH 与文件");
                                    section_heading(ui, p, "文件");
                                    let mut checked = show_hidden;
                                    if ui
                                        .checkbox(
                                            &mut checked,
                                            RichText::new("显示隐藏文件（点文件）")
                                                .font(font_ui(12.8))
                                                .color(p.text),
                                        )
                                        .changed()
                                    {
                                        show_hidden = checked;
                                    }
                                    ui.label(
                                        RichText::new("保存后影响演示文件列表与 SFTP 文件面板；不修改任何远端文件。")
                                            .font(font_ui(11.2))
                                            .color(p.text_faint),
                                    );
                                    ui.add_space(8.0);
                                    section_heading(ui, p, "连接");
                                    ui.horizontal(|ui| {
                                        ui.add_sized(
                                            Vec2::new(150.0, 28.0),
                                            egui::Label::new(
                                                RichText::new("SSH 保活间隔")
                                                    .font(font_bold(13.0))
                                                    .color(p.text),
                                            ),
                                        );
                                        ui.add(
                                            egui::DragValue::new(&mut keepalive)
                                                .range(0..=3600)
                                                .speed(5)
                                                .suffix(" 秒"),
                                        );
                                    });
                                    ui.label(
                                        RichText::new("0 = 关闭；默认 30 秒。只发送 SSH keepalive，不触发重新登录或重放输入。")
                                            .font(font_ui(11.2))
                                            .color(p.text_faint),
                                    );
                                }
                                SettingsPane::Shortcuts => {
                                    settings_page_heading(ui, p, "快捷键");
                                    let platform_label = match self.platform {
                                        Platform::WindowsLinux => {
                                            "当前平台：Windows / Linux。普通键须含 Ctrl／Alt（macOS 可为 Command），F1–F12 可单独使用；每个动作最多 4 个绑定。"
                                        }
                                        Platform::MacOs => {
                                            "当前平台：macOS。普通键须含 Ctrl／Alt／Command，F1–F12 可单独使用；每个动作最多 4 个绑定。"
                                        }
                                    };
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(platform_label)
                                                .font(font_ui(11.2))
                                                .color(p.text_muted),
                                        )
                                        .wrap_mode(egui::TextWrapMode::Wrap),
                                    );
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new("点击绑定键可启停或删除；点击 + 后按下新快捷键，Esc 取消。")
                                                .font(font_ui(11.2))
                                                .color(p.text_faint),
                                        )
                                        .wrap_mode(egui::TextWrapMode::Wrap),
                                    );
                                    if let Some(message) = &window_memory.shortcut_error {
                                        ui.add_space(2.0);
                                        Frame::new()
                                            .fill(p.warn_soft)
                                            .stroke(Stroke::new(1.0, p.warn))
                                            .corner_radius(CornerRadius::same(6))
                                            .inner_margin(Margin::symmetric(10, 7))
                                            .show(ui, |ui| {
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(message.as_str())
                                                            .font(font_ui(11.8))
                                                            .color(p.warn),
                                                    )
                                                    .wrap_mode(egui::TextWrapMode::Wrap),
                                                );
                                            });
                                    }
                                    ui.add_space(2.0);

                                    for (action_id, label) in &shortcut_actions {
                                        let indices: Vec<usize> = shortcut_bindings
                                            .iter()
                                            .enumerate()
                                            .filter(|(_, binding)| binding.action_id == *action_id)
                                            .map(|(index, _)| index)
                                            .collect();
                                        let capturing = window_memory.shortcut_capture.as_deref()
                                            == Some(action_id.as_str());
                                        ui.horizontal(|ui| {
                                            ui.set_min_height(42.0);
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(label)
                                                        .font(font_ui(12.8))
                                                        .color(p.text),
                                                )
                                                .truncate(),
                                            );
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    ui.spacing_mut().item_spacing.x = 5.0;
                                                    if capturing {
                                                        let _ = ui
                                                            .add(
                                                                egui::Button::new(
                                                                    RichText::new(
                                                                        "按下新快捷键… Esc 取消",
                                                                    )
                                                                    .font(font_ui(11.2))
                                                                    .color(p.accent_text),
                                                                )
                                                                .fill(p.accent_soft)
                                                                .stroke(Stroke::new(1.0, p.accent))
                                                                .corner_radius(CornerRadius::same(6))
                                                                .min_size(Vec2::new(0.0, 28.0)),
                                                            )
                                                            .on_hover_text(format!(
                                                                "正在为“{label}”捕获快捷键"
                                                            ));
                                                    } else {
                                                        let plus = ui
                                                            .add(
                                                                egui::Button::new(
                                                                    RichText::new("+")
                                                                        .font(font_ui(16.0))
                                                                        .color(p.text_muted),
                                                                )
                                                                .frame(false)
                                                                .min_size(Vec2::new(28.0, 28.0)),
                                                            )
                                                            .on_hover_text(format!(
                                                                "为“{label}”添加快捷键"
                                                            ));
                                                        if plus.clicked() {
                                                            begin_capture = Some(action_id.clone());
                                                        }
                                                    }
                                                    if indices.is_empty() {
                                                        ui.label(
                                                            RichText::new("未设置")
                                                                .font(font_ui(11.0))
                                                                .color(p.text_faint),
                                                        );
                                                    }
                                                    for index in indices.iter().rev() {
                                                        let binding = &shortcut_bindings[*index];
                                                        let weak = !binding.enabled;
                                                        Frame::new()
                                                            .fill(if weak { p.bg } else { p.surface })
                                                            .stroke(Stroke::new(1.0, p.border))
                                                            .corner_radius(CornerRadius::same(6))
                                                            .inner_margin(Margin::symmetric(7, 2))
                                                            .show(ui, |ui| {
                                                                ui.spacing_mut().item_spacing.x = 2.0;
                                                                // This frame inherits the row's right-to-left layout. Adding
                                                                // widgets directly (without a nested full-width layout) keeps
                                                                // the frame as wide as the key text plus the inline × only.
                                                                // In RTL the first widget is rightmost, so add × first and
                                                                // the key label next: visually it reads [key] [×].
                                                                let remove = ui
                                                                    .add(
                                                                        egui::Button::new(
                                                                            RichText::new("×")
                                                                                .font(font_ui(12.0))
                                                                                .color(p.text_faint),
                                                                        )
                                                                        .frame(false)
                                                                        .min_size(Vec2::new(18.0, 22.0)),
                                                                    )
                                                                    .on_hover_text(format!(
                                                                        "删除绑定 {}",
                                                                        binding.keys
                                                                    ));
                                                                if remove.clicked() {
                                                                    remove_shortcut_binding =
                                                                        Some(*index);
                                                                }
                                                                let key_response = ui.add(
                                                                    egui::Label::new(
                                                                        RichText::new(
                                                                            binding.keys.as_str(),
                                                                        )
                                                                        .font(font_mono(11.0))
                                                                        .color(if weak {
                                                                            p.text_faint
                                                                        } else {
                                                                            p.text
                                                                        }),
                                                                    )
                                                                    .sense(Sense::click()),
                                                                );
                                                                if key_response.clicked() {
                                                                    open_binding_editor = Some(
                                                                        ShortcutBindingEditor {
                                                                            action_id: action_id
                                                                                .clone(),
                                                                            binding_index: *index,
                                                                        },
                                                                    );
                                                                }
                                                            });
                                                    }
                                                },
                                            );
                                        });
                                        let y = ui.cursor().top() + 1.0;
                                        ui.painter().hline(
                                            ui.max_rect().x_range(),
                                            y,
                                            Stroke::new(1.0, p.border),
                                        );
                                        ui.add_space(1.0);
                                    }
                                    ui.add_space(4.0);
                                }
                            }
                        });
                    });
                });
        });

        // --------------------------------------------- transient UI state changes
        if let Some(pane) = navigation_request {
            if window_memory.pane != pane {
                window_memory.pane = pane;
                window_memory.shortcut_capture = None;
                window_memory.shortcut_error = None;
                window_memory.binding_editor = None;
            }
        }
        if let Some(index) = remove_shortcut_binding {
            if index < shortcut_bindings.len() {
                shortcut_bindings.remove(index);
                window_memory.shortcut_error = None;
                window_memory.shortcut_capture = None;
                window_memory.binding_editor = None;
            }
        }
        if let Some(editor) = open_binding_editor {
            window_memory.binding_editor = Some(editor);
            window_memory.shortcut_capture = None;
            window_memory.shortcut_error = None;
        }
        if let Some(action_id) = begin_capture {
            window_memory.binding_editor = None;
            window_memory.shortcut_capture = Some(action_id);
            window_memory.shortcut_error = None;
        }

        // --------------------------------------- binding editor floating layer
        let editor_valid = window_memory.binding_editor.as_ref().is_some_and(|editor| {
            shortcut_bindings
                .get(editor.binding_index)
                .is_some_and(|binding| binding.action_id == editor.action_id)
        });
        if !editor_valid {
            window_memory.binding_editor = None;
        }
        if let Some(editor) = window_memory.binding_editor.clone() {
            let binding = shortcut_bindings[editor.binding_index].clone();
            let label = action_label(&shortcut_actions, &editor.action_id);
            egui::Area::new(Id::new("tp_shortcut_binding_editor"))
                .order(Order::Tooltip)
                .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
                .movable(false)
                .show(&ctx, |ui| {
                    Frame::new()
                        .fill(p.elevated)
                        .stroke(Stroke::new(1.0, p.border_strong))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::same(16))
                        .show(ui, |ui| {
                            ui.set_width(340.0);
                            ui.label(
                                RichText::new("编辑快捷键绑定")
                                    .font(font_bold(15.0))
                                    .color(p.text),
                            );
                            ui.add_space(2.0);
                            ui.label(
                                RichText::new(format!("{label} · {}", binding.keys))
                                    .font(font_ui(12.5))
                                    .color(p.text),
                            );
                            ui.label(
                                RichText::new(if binding.enabled {
                                    "当前：已启用"
                                } else {
                                    "当前：已停用"
                                })
                                .font(font_ui(11.2))
                                .color(if binding.enabled { p.ok } else { p.text_faint }),
                            );
                            ui.add_space(8.0);
                            ui.horizontal(|ui| {
                                if secondary_button(
                                    ui,
                                    p,
                                    if binding.enabled {
                                        "停用绑定"
                                    } else {
                                        "启用绑定"
                                    },
                                )
                                .clicked()
                                {
                                    toggle_editor_binding = Some(!binding.enabled);
                                }
                                if secondary_button(ui, p, "删除绑定").clicked() {
                                    delete_editor_binding = true;
                                }
                                if primary_button(ui, p, "完成").clicked() {
                                    close_binding_editor = true;
                                }
                            });
                        });
                });
        }
        if close_binding_editor {
            window_memory.binding_editor = None;
        }
        if let Some(enabled) = toggle_editor_binding {
            if let Some(editor) = window_memory.binding_editor.as_ref() {
                if let Some(binding) = shortcut_bindings.get_mut(editor.binding_index) {
                    if binding.action_id == editor.action_id {
                        binding.enabled = enabled;
                    }
                }
            }
            window_memory.shortcut_error = None;
        }
        if delete_editor_binding {
            if let Some(editor) = window_memory.binding_editor.take() {
                if shortcut_bindings
                    .get(editor.binding_index)
                    .is_some_and(|binding| binding.action_id == editor.action_id)
                {
                    shortcut_bindings.remove(editor.binding_index);
                }
            }
            window_memory.shortcut_error = None;
        }

        // ------------------------------------------- H5 shortcut key capture
        if let Some(action_id) = window_memory.shortcut_capture.clone() {
            let events = ctx.input(|input| input.events.clone());
            for event in &events {
                let egui::Event::Key {
                    key,
                    pressed: true,
                    repeat: false,
                    modifiers,
                    ..
                } = event
                else {
                    continue;
                };
                if *key == egui::Key::Escape {
                    // Normally consumed by handle_escape before rendering; this
                    // local fallback keeps capture Esc non-destructive if an IME
                    // or direct caller delivered it here.
                    window_memory.shortcut_capture = None;
                    window_memory.shortcut_error = None;
                    break;
                }
                let input = KeyInput {
                    platform: self.platform,
                    key: Self::map_egui_key(*key),
                    ctrl: modifiers.ctrl,
                    shift: modifiers.shift,
                    alt: modifiers.alt,
                    meta: modifiers.mac_cmd,
                    focus: FocusRegion::Other,
                    ime_composing: self.ime_composing,
                };
                let Some(chord) = input.chord() else {
                    continue;
                };
                window_memory.shortcut_capture = None;
                match captured_shortcut_binding(
                    self.platform,
                    &action_id,
                    chord,
                    &shortcut_actions,
                    &shortcut_bindings,
                ) {
                    Ok(binding) => {
                        shortcut_bindings.push(binding);
                        window_memory.shortcut_error = None;
                    }
                    Err(message) => {
                        window_memory.shortcut_error = Some(message);
                    }
                }
                break;
            }
        }

        // ------------------------------------------- fixed footer action bar
        ui.add_space(2.0);
        let bottom_y = ui.cursor().top();
        ui.painter().hline(
            ui.max_rect().x_range(),
            bottom_y,
            Stroke::new(1.0, p.border),
        );
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("更改将在保存后生效")
                    .font(font_ui(11.2))
                    .color(p.text_faint),
            );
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
        let shortcut_changed = shortcut_bindings != initial_shortcut_bindings;
        let changed = theme != initial_theme
            || font_size != initial_font_size
            || show_hidden != initial_show_hidden
            || keepalive != initial_keepalive
            || shortcut_changed;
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
                if shortcut_changed {
                    editable.shortcuts.bindings = shortcut_bindings;
                }
            }
            // A previous restore-defaults result no longer describes an
            // edited draft. Any pending confirmation token is intentionally
            // kept so SettingsDraft can reject it as stale if confirmed later.
            self.restore_defaults_feedback = None;
        }

        if save
            || close_reason.is_some()
            || request_restore_defaults
            || confirm_restore_defaults
            || cancel_restore_defaults
        {
            window_memory.shortcut_capture = None;
            window_memory.shortcut_error = None;
            window_memory.binding_editor = None;
        }
        store_settings_window_memory(&ctx, &window_memory);

        if confirm_restore_defaults {
            self.confirm_restore_defaults_confirmation();
        } else if cancel_restore_defaults {
            self.cancel_restore_defaults_confirmation();
        } else if request_restore_defaults {
            self.request_restore_defaults_confirmation();
        }
        if save {
            self.save_settings_draft(&ctx);
        } else if let Some(reason) = close_reason {
            self.dismiss_settings(reason);
        }
    }
}
