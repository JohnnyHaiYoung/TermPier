//! Settings modal content: appearance, terminal font size, layout restore,
//! hidden files and platform shortcut hints.

use super::icons::{paint_icon_default, UiIcon, ICON_BOX};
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
    Align, Align2, Color32, Context, CornerRadius, Frame, Id, Layout, Margin, Order, Pos2, Rect,
    RichText, ScrollArea, Sense, Stroke, StrokeKind, Ui, Vec2,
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

    const fn icon(self) -> UiIcon {
        match self {
            Self::Appearance => UiIcon::Sun,
            Self::Terminal => UiIcon::Term,
            Self::Layout => UiIcon::PanelLeft,
            Self::SshFiles => UiIcon::Server,
            Self::Shortcuts => UiIcon::Code,
        }
    }

    const fn record_id(self) -> &'static str {
        match self {
            Self::Appearance => "appearance",
            Self::Terminal => "terminal",
            Self::Layout => "layout",
            Self::SshFiles => "ssh_files",
            Self::Shortcuts => "shortcuts",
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
    initial_enabled: bool,
    keys: String,
}

impl ShortcutBindingEditor {
    fn rollback(self, bindings: &mut [ShortcutBinding]) {
        if let Some(binding) = bindings.get_mut(self.binding_index) {
            if binding.action_id == self.action_id && binding.keys == self.keys {
                binding.enabled = self.initial_enabled;
            }
        }
    }
}

/// 设置窗口的临时 UI 状态（仅 egui Context temp data，不持久化，也不进入
/// SettingsDraft）。离开设置窗口或开始新会话时清除。
#[derive(Clone, Debug, Default)]
struct SettingsWindowMemory {
    pane: SettingsPane,
    shortcut_capture: Option<String>,
    shortcut_error: Option<String>,
    binding_editor: Option<ShortcutBindingEditor>,
    shortcut_search: String,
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
    pane: SettingsPane,
    selected: bool,
    width: f32,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 42.0), Sense::click());
    let fill = if selected {
        p.selected
    } else if response.hovered() {
        p.hover
    } else {
        Color32::TRANSPARENT
    };
    if fill != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
    }
    let icon_rect = Rect::from_min_size(
        Pos2::new(rect.left() + 11.0, rect.center().y - 8.5),
        Vec2::splat(17.0),
    );
    let icon_color = if selected { p.blue } else { p.faint };
    paint_icon_default(ui.painter(), icon_rect, pane.icon(), icon_color);
    let text_color = if selected { p.blue } else { p.muted };
    let font = if selected {
        font_bold(13.0)
    } else {
        font_ui(13.0)
    };
    ui.painter().text(
        Pos2::new(icon_rect.right() + 10.0, rect.center().y),
        Align2::LEFT_CENTER,
        pane.label(),
        font,
        text_color,
    );
    record_rect(ui, format!("gate.settings.nav.{}", pane.record_id()), rect);
    record_rect(
        ui,
        format!("gate.settings.nav.icon.{}", pane.record_id()),
        icon_rect,
    );
    record_rect(ui, pane.label(), rect);
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Button, true, selected, pane.label())
    });
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn settings_page_heading(ui: &mut Ui, p: &Palette, title: &str) {
    ui.add_space(1.0);
    ui.label(RichText::new(title).font(font_bold(20.0)).color(p.text));
    ui.add_space(16.0);
}

/// H5 settings-group: a following group gets a 1px line, 25px gap above it
/// and 22px padding before its 11px faint 600-weight eyebrow.
fn settings_group_heading(ui: &mut Ui, p: &Palette, title: &str, first: bool) {
    if !first {
        ui.add_space(24.0);
        let (line_rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
        ui.painter().hline(
            line_rect.x_range(),
            line_rect.center().y,
            Stroke::new(1.0, p.line),
        );
        ui.add_space(22.0);
    }
    ui.add(egui::Label::new(RichText::new(title).font(font_bold(11.5)).color(p.faint)).truncate());
    ui.add_space(3.0);
}

/// H5 setting-row: padded 8px left/right, 44px minimum height, left title
/// (13px 600) with at most one short muted description line, right control
/// vertically centered and aligned to the same right edge.
fn settings_row<R>(
    ui: &mut Ui,
    p: &Palette,
    title: &str,
    description: Option<&str>,
    add_control: impl FnOnce(&mut Ui) -> R,
) -> R {
    let row = ui.horizontal(|ui| {
        ui.set_min_height(44.0);
        ui.add_space(8.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(RichText::new(title).font(font_bold(13.0)).color(p.text));
            if let Some(description) = description {
                ui.add(
                    egui::Label::new(
                        RichText::new(description)
                            .font(font_ui(12.0))
                            .color(p.muted),
                    )
                    .truncate(),
                );
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(8.0);
            add_control(ui)
        })
        .inner
    });
    record_rect(ui, format!("gate.settings.row.{title}"), row.response.rect);
    row.inner
}

const H5_THEME_DARK_STRIP: Color32 = Color32::from_rgb(0x16, 0x1e, 0x29);
const H5_THEME_DARK_SIDE: Color32 = Color32::from_rgb(0x12, 0x19, 0x22);
const H5_THEME_DARK_BG: Color32 = Color32::from_rgb(0x0b, 0x10, 0x17);
const H5_THEME_DARK_TEXT: Color32 = Color32::from_rgb(0xb1, 0xbf, 0xd1);
const H5_THEME_LIGHT_STRIP: Color32 = Color32::from_rgb(0xf7, 0xf9, 0xfc);
const H5_THEME_LIGHT_SIDE: Color32 = Color32::from_rgb(0xff, 0xff, 0xff);
const H5_THEME_LIGHT_BG: Color32 = Color32::from_rgb(0xfc, 0xfd, 0xff);
const H5_THEME_LIGHT_TEXT: Color32 = Color32::from_rgb(0x41, 0x54, 0x70);

/// H5 theme-card: two-column 74px miniature preview card. Selected state
/// uses a blue border + 1px outer glow and a right-aligned blue check.
fn settings_theme_card(
    ui: &mut Ui,
    p: &Palette,
    setting: ThemeSetting,
    selected: bool,
    width: f32,
) -> egui::Response {
    let height = 118.0_f32;
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    let card_radius = CornerRadius::same(10);
    ui.painter().rect_filled(rect, card_radius, p.strip);
    ui.painter().rect_stroke(
        rect,
        card_radius,
        Stroke::new(1.0, if selected { p.blue } else { p.line }),
        StrokeKind::Inside,
    );
    if selected {
        ui.painter().rect_stroke(
            rect.expand(1.0),
            CornerRadius::same(11),
            Stroke::new(1.0, p.blue),
            StrokeKind::Outside,
        );
    }
    let preview = Rect::from_min_size(
        Pos2::new(rect.left() + 9.0, rect.top() + 9.0),
        Vec2::new((width - 18.0).max(20.0), 74.0),
    );
    let preview_key = match setting {
        ThemeSetting::Dark => "gate.settings.theme.preview.dark",
        ThemeSetting::Light => "gate.settings.theme.preview.light",
        ThemeSetting::System => "gate.settings.theme.preview.system",
    };
    record_rect(ui, preview_key, preview);
    let (strip, side, bg, ink) = match setting {
        ThemeSetting::Dark => (
            H5_THEME_DARK_STRIP,
            H5_THEME_DARK_SIDE,
            H5_THEME_DARK_BG,
            H5_THEME_DARK_TEXT,
        ),
        ThemeSetting::Light => (
            H5_THEME_LIGHT_STRIP,
            H5_THEME_LIGHT_SIDE,
            H5_THEME_LIGHT_BG,
            H5_THEME_LIGHT_TEXT,
        ),
        ThemeSetting::System => (
            H5_THEME_LIGHT_STRIP,
            H5_THEME_LIGHT_SIDE,
            H5_THEME_LIGHT_BG,
            H5_THEME_LIGHT_TEXT,
        ),
    };
    ui.painter().rect_filled(preview, CornerRadius::same(5), bg);
    let strip_rect = Rect::from_min_size(preview.min, Vec2::new(preview.width(), 15.0));
    ui.painter().rect_filled(
        strip_rect,
        CornerRadius {
            nw: 5,
            ne: 5,
            sw: 0,
            se: 0,
        },
        strip,
    );
    let side_width = 25.0_f32.min(preview.width());
    let side_rect = Rect::from_min_max(
        Pos2::new(preview.left(), strip_rect.bottom()),
        Pos2::new(preview.left() + side_width, preview.bottom()),
    );
    ui.painter().rect_filled(
        side_rect,
        CornerRadius {
            nw: 0,
            ne: 0,
            sw: 5,
            se: 0,
        },
        side,
    );
    let text_left = preview.left() + side_width + 9.0;
    let text_max_width = (preview.right() - 9.0 - text_left).max(8.0);
    ui.painter().rect_filled(
        Rect::from_min_size(
            Pos2::new(text_left, preview.top() + 30.0),
            Vec2::new((text_max_width * 0.52).max(8.0), 4.0),
        ),
        CornerRadius::same(2),
        ink,
    );
    ui.painter().rect_filled(
        Rect::from_min_size(
            Pos2::new(text_left, preview.top() + 41.0),
            Vec2::new((text_max_width * 0.34).max(6.0), 4.0),
        ),
        CornerRadius::same(2),
        ink,
    );
    let name_y = preview.bottom() + 9.0 + 8.0;
    ui.painter().text(
        Pos2::new(rect.left() + 9.0, name_y),
        Align2::LEFT_CENTER,
        setting.label(),
        font_ui(12.0),
        p.text,
    );
    if selected {
        let check_rect = Rect::from_min_size(
            Pos2::new(rect.right() - 9.0 - ICON_BOX, name_y - ICON_BOX * 0.5),
            Vec2::splat(ICON_BOX),
        );
        paint_icon_default(ui.painter(), check_rect, UiIcon::Check, p.blue);
    }
    let key = match setting {
        ThemeSetting::Dark => "gate.settings.theme.dark",
        ThemeSetting::Light => "gate.settings.theme.light",
        ThemeSetting::System => "gate.settings.theme.system",
    };
    record_rect(ui, key, rect);
    record_rect(ui, setting.label(), rect);
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::RadioButton,
            true,
            selected,
            setting.label(),
        )
    });
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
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
        if let Some(editor) = memory.binding_editor.take() {
            if let Some(draft) = self.settings_draft.as_mut() {
                editor.rollback(&mut draft.draft_mut().shortcuts.bindings);
            }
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
        let initial_hosts_recent_first = draft.draft().ssh.hosts_recent_first;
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
        let width = ui.available_width();
        let body_height = (screen.height() - 240.0).clamp(430.0, 600.0);
        let nav_width = 184.0_f32;
        let nav_inner_width = nav_width - 24.0;
        let nav_inner_height = body_height - 36.0;
        let main_width = width - nav_width;
        let main_inner_width = main_width - 64.0;
        let main_inner_height = body_height - 61.0;
        let window_origin = ui.cursor().min;
        let shell_rect = Rect::from_min_size(
            Pos2::new(window_origin.x, window_origin.y + DIALOG_TITLE_BAR_HEIGHT),
            Vec2::new(width, body_height),
        );

        ui.set_width(width);
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 0.0);
        record_rect(ui, "gate.settings.shell", shell_rect);

        let mut theme = initial_theme;
        let mut font_size = initial_font_size;
        let mut show_hidden = initial_show_hidden;
        let mut hosts_recent_first = initial_hosts_recent_first;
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
        let mut confirm_binding_editor = false;

        // ---------------------------------------------------------------- header
        // Keep the close button’s child cursor inside the full title bar.
        if ui.scope(|ui| dialog_title_bar(ui, p, "设置")).inner {
            close_reason = Some(SettingsDismissReason::CloseWindow);
        }

        // -------------------------------------------------- H5 two-column body
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;

            let nav = Frame::new()
                .fill(p.strip)
                .inner_margin(Margin::symmetric(12, 18))
                .show(ui, |ui| {
                    ui.vertical(|ui| {
                    ui.set_width(nav_inner_width);
                    ui.set_min_height(nav_inner_height);
                    ui.spacing_mut().item_spacing = Vec2::new(0.0, 10.0);
                    let nav_top = ui.cursor().top();
                    let nav_bottom = nav_top + nav_inner_height;
                    let (eyebrow, _) = ui.allocate_exact_size(
                        Vec2::new(nav_inner_width, 23.0),
                        Sense::hover(),
                    );
                    ui.painter().text(
                        Pos2::new(eyebrow.left() + 11.0, eyebrow.center().y),
                        Align2::LEFT_CENTER,
                        "TERMPIER 1.0",
                        font_bold(11.0),
                        p.faint,
                    );
                    record_rect(ui, "gate.settings.nav.eyebrow", eyebrow);
                    for pane in SettingsPane::ALL {
                        let selected = window_memory.pane == pane;
                        if settings_nav_button(ui, p, pane, selected, nav_inner_width)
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
            ui.painter().vline(
                nav.response.rect.right() - 0.5,
                nav.response.rect.y_range(),
                Stroke::new(1.0, p.line),
            );
            record_rect(ui, "gate.settings.nav", nav.response.rect);

            let main = Frame::new()
                .fill(p.panel)
                .inner_margin(Margin {
                    left: 32,
                    right: 32,
                    top: 27,
                    bottom: 34,
                })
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
                                    settings_group_heading(ui, p, "界面主题", true);
                                    let system_dark = ctx
                                        .system_theme()
                                        .map(|theme| theme == egui::Theme::Dark)
                                        .unwrap_or(p.dark);
                                    let resolved_theme = if theme == ThemeSetting::System {
                                        if system_dark {
                                            ThemeSetting::Dark
                                        } else {
                                            ThemeSetting::Light
                                        }
                                    } else {
                                        theme
                                    };
                                    let choices_width = content_width.min(660.0);
                                    let card_width = ((choices_width - 14.0) * 0.5).max(120.0);
                                    let (dark_clicked, light_clicked) = ui
                                        .horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 14.0;
                                            let dark = settings_theme_card(
                                                ui,
                                                p,
                                                ThemeSetting::Dark,
                                                resolved_theme == ThemeSetting::Dark,
                                                card_width,
                                            );
                                            let light = settings_theme_card(
                                                ui,
                                                p,
                                                ThemeSetting::Light,
                                                resolved_theme == ThemeSetting::Light,
                                                card_width,
                                            );
                                            (dark.clicked(), light.clicked())
                                        })
                                        .inner;
                                    if dark_clicked {
                                        theme = ThemeSetting::Dark;
                                    }
                                    if light_clicked {
                                        theme = ThemeSetting::Light;
                                    }
                                    ui.add_space(10.0);
                                    let mut follow_system = theme == ThemeSetting::System;
                                    let _ = settings_row(
                                        ui,
                                        p,
                                        "跟随系统外观",
                                        Some("随系统深浅自动切换；关闭后使用上方所选主题。"),
                                        |ui| {
                                            let was_follow = follow_system;
                                            let response = switch_with_label(
                                                ui,
                                                p,
                                                "跟随系统外观",
                                                &mut follow_system,
                                            );
                                            if follow_system != was_follow {
                                                theme = if follow_system {
                                                    ThemeSetting::System
                                                } else if system_dark {
                                                    ThemeSetting::Dark
                                                } else {
                                                    ThemeSetting::Light
                                                };
                                            }
                                            response
                                        },
                                    );
                                }
                                SettingsPane::Terminal => {
                                    settings_page_heading(ui, p, "终端");
                                    settings_group_heading(ui, p, "显示", true);
                                    let _ = settings_row(
                                        ui,
                                        p,
                                        "终端字号",
                                        Some("10–24 pt · 仅影响等宽终端文本"),
                                        |ui| {
                                            ui.spacing_mut().item_spacing.x = 6.0;
                                            let _ = ui.add_enabled_ui(
                                                font_size < Settings::TERMINAL_FONT_MAX,
                                                |ui| {
                                                    if secondary_button(ui, p, "＋").clicked() {
                                                        font_size = (font_size + 1)
                                                            .min(Settings::TERMINAL_FONT_MAX);
                                                    }
                                                },
                                            );
                                            ui.add_sized(
                                                Vec2::new(58.0, 32.0),
                                                egui::Label::new(
                                                    RichText::new(format!("{font_size} pt"))
                                                        .font(font_mono(12.6))
                                                        .color(p.text),
                                                ),
                                            );
                                            let _ = ui.add_enabled_ui(
                                                font_size > Settings::TERMINAL_FONT_MIN,
                                                |ui| {
                                                    if secondary_button(ui, p, "−").clicked() {
                                                        font_size = font_size
                                                            .saturating_sub(1)
                                                            .max(Settings::TERMINAL_FONT_MIN);
                                                    }
                                                },
                                            );
                                        },
                                    );
                                    ui.add_space(8.0);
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
                                    settings_group_heading(ui, p, "布局与恢复", true);
                                    let reset_layout = settings_row(
                                        ui,
                                        p,
                                        "布局偏好",
                                        Some("左右可见性与宽度按主机保存；恢复仅重置布局偏好。"),
                                        |ui| {
                                            secondary_button(ui, p, "恢复默认布局")
                                                .on_hover_text("重置所有主机的左右可见性与宽度为默认值；不删除连接、分组或设置")
                                                .clicked()
                                        },
                                    );
                                    if reset_layout {
                                        self.reset_all_layouts();
                                    }
                                }
                                SettingsPane::SshFiles => {
                                    settings_page_heading(ui, p, "SSH 与文件");
                                    settings_group_heading(ui, p, "文件", true);
                                    let _ = settings_row(
                                        ui,
                                        p,
                                        "显示隐藏文件（点文件）",
                                        Some("保存后影响演示文件与 SFTP 面板；不修改远端文件。"),
                                        |ui| {
                                            switch_with_label(
                                                ui,
                                                p,
                                                "显示隐藏文件（点文件）",
                                                &mut show_hidden,
                                            )
                                        },
                                    );
                                    let _ = settings_row(
                                        ui,
                                        p,
                                        "最近优先",
                                        Some("按最近使用时间排列主机列表。"),
                                        |ui| {
                                            switch_with_label(
                                                ui,
                                                p,
                                                "最近优先",
                                                &mut hosts_recent_first,
                                            )
                                        },
                                    );
                                    settings_group_heading(ui, p, "连接", false);
                                    let _ = settings_row(
                                        ui,
                                        p,
                                        "SSH 保活间隔",
                                        Some("0 关闭；只发送 keepalive，不重新登录或重放输入。"),
                                        |ui| {
                                            let response = ui.add(
                                                egui::DragValue::new(&mut keepalive)
                                                    .range(0..=3600)
                                                    .speed(5)
                                                    .suffix(" 秒"),
                                            );
                                            record_rect(
                                                ui,
                                                "gate.settings.ssh.keepalive",
                                                response.rect,
                                            );
                                            response
                                        },
                                    );
                                }
                                SettingsPane::Shortcuts => {
                                    settings_page_heading(ui, p, "快捷键");

                                    let (search_input, reset_clicked) = ui
                                        .horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 8.0;
                                            let search_width =
                                                (content_width - 108.0).max(140.0);
                                            let search_frame = Frame::new()
                                                .fill(p.panel)
                                                .stroke(Stroke::new(1.0, p.line))
                                                .corner_radius(CornerRadius::same(6))
                                                .inner_margin(Margin::symmetric(10, 4))
                                                .show(ui, |ui| {
                                                    ui.set_width(
                                                        (search_width - 20.0).max(60.0),
                                                    );
                                                    ui.spacing_mut().interact_size.y = 24.0;
                                                    ui.spacing_mut().item_spacing.x = 6.0;
                                                    let (icon_rect, _) = ui.allocate_exact_size(
                                                        Vec2::splat(ICON_BOX),
                                                        Sense::hover(),
                                                    );
                                                    paint_icon_default(
                                                        ui.painter(),
                                                        icon_rect,
                                                        UiIcon::Search,
                                                        p.faint,
                                                    );
                                                    record_rect(
                                                        ui,
                                                        "gate.settings.shortcut.search_icon",
                                                        icon_rect,
                                                    );
                                                    ui.add(
                                                        egui::TextEdit::singleline(
                                                            &mut window_memory.shortcut_search,
                                                        )
                                                        .hint_text(
                                                            RichText::new("按名称或按键搜索")
                                                                .font(font_ui(12.5))
                                                                .color(p.faint),
                                                        )
                                                        .font(font_ui(12.5))
                                                        .text_color(p.text)
                                                        .frame(false)
                                                        .desired_width(
                                                            ui.available_width().max(20.0),
                                                        )
                                                        .margin(Margin::symmetric(0, 0)),
                                                    )
                                                });
                                            let search_input = search_frame.inner;
                                            record_rect(
                                                ui,
                                                "gate.settings.shortcut.search",
                                                search_frame.response.rect,
                                            );
                                            record_rect(
                                                ui,
                                                "gate.settings.shortcut.search_input",
                                                search_input.rect,
                                            );
                                            let reset_clicked = ui
                                                .with_layout(
                                                    Layout::right_to_left(Align::Center),
                                                    |ui| {
                                                        ui.spacing_mut().item_spacing.x = 8.0;
                                                        secondary_button(ui, p, "恢复默认")
                                                            .clicked()
                                                    },
                                                )
                                                .inner;
                                            (search_input, reset_clicked)
                                        })
                                        .inner;
                                    if reset_clicked {
                                        request_restore_defaults = true;
                                    }
                                    if search_input.clicked()
                                        && window_memory.shortcut_capture.is_some()
                                    {
                                        window_memory.shortcut_capture = None;
                                        window_memory.shortcut_error = None;
                                    }
                                    if let Some(message) = &window_memory.shortcut_error {
                                        ui.add_space(8.0);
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
                                    ui.add_space(4.0);

                                    let query = window_memory.shortcut_search.trim().to_lowercase();
                                    let mut visible_actions = 0usize;
                                    ui.spacing_mut().item_spacing.y = 0.0;
                                    for (action_id, label) in &shortcut_actions {
                                        let indices: Vec<usize> = shortcut_bindings
                                            .iter()
                                            .enumerate()
                                            .filter(|(_, binding)| binding.action_id == *action_id)
                                            .map(|(index, _)| index)
                                            .collect();
                                        let matches_query = query.is_empty()
                                            || label.to_lowercase().contains(&query)
                                            || indices.iter().any(|index| {
                                                shortcut_bindings[*index]
                                                    .keys
                                                    .to_lowercase()
                                                    .contains(&query)
                                            });
                                        if !matches_query {
                                            continue;
                                        }
                                        visible_actions += 1;
                                        let capturing = window_memory.shortcut_capture.as_deref()
                                            == Some(action_id.as_str());
                                        let row = ui.horizontal(|ui| {
                                            ui.set_min_height(44.0);
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(label)
                                                        .font(font_ui(13.0))
                                                        .color(p.text),
                                                )
                                                .truncate(),
                                            );
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    ui.spacing_mut().item_spacing.x = 8.0;
                                                    if capturing {
                                                        let _ = ui
                                                            .add(
                                                                egui::Button::new(
                                                                    RichText::new(
                                                                        "按下新快捷键… Esc 取消",
                                                                    )
                                                                    .font(font_ui(11.2))
                                                                    .color(p.blue),
                                                                )
                                                                .fill(p.panel)
                                                                .stroke(Stroke::new(1.0, p.blue))
                                                                .corner_radius(CornerRadius::same(6))
                                                                .min_size(Vec2::new(0.0, 28.0)),
                                                            )
                                                            .on_hover_text(format!(
                                                                "正在为“{label}”捕获快捷键"
                                                            ));
                                                    } else {
                                                        let plus_label =
                                                            format!("为“{label}”添加快捷键");
                                                        let plus = ic_button(
                                                            ui,
                                                            p,
                                                            UiIcon::Plus,
                                                            &plus_label,
                                                            false,
                                                        );
                                                        record_rect(
                                                            ui,
                                                            format!(
                                                                "gate.settings.shortcut.add.{label}"
                                                            ),
                                                            plus.rect,
                                                        );
                                                        if plus.clicked() {
                                                            begin_capture = Some(action_id.clone());
                                                        }
                                                    }
                                                    if indices.is_empty() {
                                                        ui.label(
                                                            RichText::new("未设置")
                                                                .font(font_ui(11.0))
                                                                .color(p.faint),
                                                        );
                                                    }
                                                    for index in indices.iter().rev() {
                                                        let binding = &shortcut_bindings[*index];
                                                        let weak = !binding.enabled;
                                                        let remove_label = format!(
                                                            "删除绑定 {}",
                                                            binding.keys
                                                        );
                                                        // A manually sized 28px capsule avoids egui
                                                        // stretching a Frame to the row's 44px height.
                                                        let key_font = font_mono(12.0);
                                                        let key_text_width = text_width(
                                                            ui,
                                                            binding.keys.as_str(),
                                                            key_font.clone(),
                                                        );
                                                        let (pill_rect, _) = ui.allocate_exact_size(
                                                            Vec2::new(
                                                                8.0 + key_text_width + 2.0 + 22.0 + 8.0,
                                                                28.0,
                                                            ),
                                                            Sense::hover(),
                                                        );
                                                        ui.painter().rect_filled(
                                                            pill_rect,
                                                            CornerRadius::same(6),
                                                            if weak { p.bg } else { p.strip },
                                                        );
                                                        ui.painter().rect_stroke(
                                                            pill_rect,
                                                            CornerRadius::same(6),
                                                            Stroke::new(1.0, p.line),
                                                            StrokeKind::Inside,
                                                        );
                                                        let key_rect = Rect::from_min_size(
                                                            Pos2::new(
                                                                pill_rect.left() + 8.0,
                                                                pill_rect.top(),
                                                            ),
                                                            Vec2::new(
                                                                key_text_width,
                                                                pill_rect.height(),
                                                            ),
                                                        );
                                                        let key_response = ui
                                                            .interact(
                                                                key_rect,
                                                                ui.id().with((
                                                                    "gate.settings.shortcut.key",
                                                                    *index,
                                                                )),
                                                                Sense::click(),
                                                            )
                                                            .on_hover_cursor(
                                                                egui::CursorIcon::PointingHand,
                                                            );
                                                        ui.painter().text(
                                                            Pos2::new(
                                                                key_rect.left(),
                                                                key_rect.center().y,
                                                            ),
                                                            Align2::LEFT_CENTER,
                                                            binding.keys.as_str(),
                                                            key_font,
                                                            if weak { p.faint } else { p.text },
                                                        );
                                                        if key_response.clicked() {
                                                            open_binding_editor = Some(
                                                                ShortcutBindingEditor {
                                                                    action_id: action_id
                                                                        .clone(),
                                                                    binding_index: *index,
                                                                    initial_enabled: binding.enabled,
                                                                    keys: binding.keys.clone(),
                                                                },
                                                            );
                                                        }
                                                        let remove_rect = Rect::from_min_size(
                                                            Pos2::new(
                                                                pill_rect.right() - 8.0 - 22.0,
                                                                pill_rect.top() + 3.0,
                                                            ),
                                                            Vec2::splat(22.0),
                                                        );
                                                        let remove = ui
                                                            .interact(
                                                                remove_rect,
                                                                ui.id().with((
                                                                    "gate.settings.shortcut.remove",
                                                                    *index,
                                                                )),
                                                                Sense::click(),
                                                            )
                                                            .on_hover_text(&remove_label);
                                                        if remove.hovered() {
                                                            ui.painter().rect_filled(
                                                                remove_rect,
                                                                CornerRadius::same(6),
                                                                p.hover,
                                                            );
                                                        }
                                                        paint_icon_default(
                                                            ui.painter(),
                                                            Rect::from_center_size(
                                                                remove_rect.center(),
                                                                Vec2::splat(14.0),
                                                            ),
                                                            UiIcon::X,
                                                            if remove.hovered() {
                                                                p.text
                                                            } else {
                                                                p.muted
                                                            },
                                                        );
                                                        remove.widget_info(|| {
                                                            egui::WidgetInfo::labeled(
                                                                egui::WidgetType::Button,
                                                                true,
                                                                &remove_label,
                                                            )
                                                        });
                                                        record_rect(ui, &remove_label, remove_rect);
                                                        if remove.clicked() {
                                                            remove_shortcut_binding =
                                                                Some(*index);
                                                        }
                                                        record_rect(
                                                            ui,
                                                            format!(
                                                                "gate.settings.shortcut.pill.{label}.{}",
                                                                binding.keys
                                                            ),
                                                            pill_rect,
                                                        );
                                                    }
                                                },
                                            );
                                        });
                                        record_rect(
                                            ui,
                                            format!("gate.settings.shortcut.row.{label}"),
                                            row.response.rect,
                                        );
                                        ui.painter().hline(
                                            row.response.rect.x_range(),
                                            row.response.rect.bottom() - 0.5,
                                            Stroke::new(1.0, p.soft),
                                        );
                                    }
                                    if visible_actions == 0 {
                                        ui.add_space(16.0);
                                        ui.label(
                                            RichText::new("没有匹配的快捷键")
                                                .font(font_ui(12.5))
                                                .color(p.muted),
                                        );
                                    }
                                    ui.add_space(4.0);
                                }
                            }
                        });
                    });
                });
            record_rect(ui, "gate.settings.main", main.response.rect);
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
                .anchor(Align2::CENTER_CENTER, [0.0, -10.0])
                .movable(false)
                .show(&ctx, |ui| {
                    dialog_frame(p).show(ui, |ui| {
                        ui.set_width(420.0);
                        if dialog_title_bar(ui, p, "编辑快捷键绑定") {
                            close_binding_editor = true;
                        }
                        Frame::new()
                            .inner_margin(Margin {
                                left: 21,
                                right: 21,
                                top: 17,
                                bottom: 20,
                            })
                            .show(ui, |ui| {
                                ui.set_width(378.0);
                                ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
                                ui.label(
                                    RichText::new(format!("{label} · {}", binding.keys))
                                        .font(font_ui(13.0))
                                        .color(p.text),
                                );
                                ui.label(
                                    RichText::new(if binding.enabled {
                                        "当前：已启用"
                                    } else {
                                        "当前：已停用"
                                    })
                                    .font(font_ui(12.0))
                                    .color(if binding.enabled { p.green } else { p.muted }),
                                );
                                ui.add_space(4.0);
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
                                });
                            });
                        let (cancelled, confirmed) =
                            dialog_footer_with_status(ui, p, "完成", false, None);
                        close_binding_editor |= cancelled;
                        confirm_binding_editor = confirmed;
                    });
                });
        }
        if close_binding_editor {
            if let Some(editor) = window_memory.binding_editor.take() {
                editor.rollback(&mut shortcut_bindings);
            }
        } else if confirm_binding_editor {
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

        // This is the only place the window writes its controls back, and it
        // only writes the open draft. Persistence and runtime application are
        // reached exclusively by the explicit 保存 action below.
        let shortcut_changed = shortcut_bindings != initial_shortcut_bindings;
        let local_changed = theme != initial_theme
            || font_size != initial_font_size
            || show_hidden != initial_show_hidden
            || hosts_recent_first != initial_hosts_recent_first
            || keepalive != initial_keepalive
            || shortcut_changed;
        let has_unsaved_changes = self
            .settings_draft
            .as_ref()
            .is_some_and(SettingsDraft::dirty)
            || local_changed;

        // ---------------------------------- H5 fixed shared footer action bar
        let failure_status = error
            .as_ref()
            .map(|error| format!("保存失败：{}", error.summary()));
        let footer_status = if let Some(text) = failure_status.as_deref() {
            (text, p.red)
        } else if has_unsaved_changes {
            ("有未保存更改", p.amber)
        } else {
            ("更改将在保存后生效", p.faint)
        };
        let footer_y = ui.cursor().top();
        let footer_rect = Rect::from_min_size(
            Pos2::new(window_origin.x, footer_y),
            Vec2::new(width, DIALOG_FOOTER_HEIGHT),
        );
        let (cancelled, confirmed) =
            dialog_footer_with_status(ui, p, "保存", false, Some(footer_status));
        record_rect(ui, "gate.settings.footer", footer_rect);
        if cancelled {
            close_reason = Some(SettingsDismissReason::Cancel);
        }
        if confirmed {
            save = true;
        }

        let changed = local_changed;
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
                if hosts_recent_first != initial_hosts_recent_first {
                    editable.ssh.hosts_recent_first = hosts_recent_first;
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
