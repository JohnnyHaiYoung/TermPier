//! Shared visual helpers for the egui desktop layer.
//!
//! GATE-UI-H5-PRE standard controls live here: 32px primary / box / danger
//! buttons, 32px frameless icon buttons, the 34x18 capsule switch, an H5-styled
//! ComboBox wrapper, and the shared dialog title-bar / footer helpers.
//! Every pre-GATE public helper is kept with its original signature.

use super::icons::{paint_icon, UiIcon, ICON_BOX, ICON_STROKE};
use crate::model::EnvTag;
use crate::theme::*;
use egui::{
    Align, Align2, Color32, Context, CornerRadius, FontId, Frame, Id, Layout, Margin, Pos2, Rect,
    Response, RichText, Sense, Stroke, StrokeKind, TextWrapMode, Ui, UiBuilder, Vec2,
};

/// Standard control height (H5 32px).
pub const CONTROL_HEIGHT: f32 = 32.0;
/// Standard control corner radius (H5 6px).
pub const CONTROL_RADIUS: u8 = 6;
/// Standard horizontal control padding (H5 0 12px).
pub const CONTROL_PAD_X: f32 = 12.0;
/// Standard button font size (H5 13px).
pub const CONTROL_FONT_SIZE: f32 = 13.0;
/// Default `ic` button box (H5 32x32; compact rows may use 24/28).
pub const ICON_BUTTON_SIZE: f32 = 32.0;
/// Switch track width (H5 capsule 34x18 per the gate spec).
pub const SWITCH_WIDTH: f32 = 34.0;
/// Switch track height.
pub const SWITCH_HEIGHT: f32 = 18.0;
/// Dialog footer horizontal padding (H5 20px).
pub const DIALOG_FOOTER_PAD_X: f32 = 20.0;
/// Dialog footer vertical padding (H5 12px).
pub const DIALOG_FOOTER_PAD_Y: f32 = 12.0;
/// Gap between the cancel and confirm buttons (H5 8px).
pub const DIALOG_FOOTER_GAP: f32 = 8.0;
/// Total footer row height: 12 + 32 + 12.
pub const DIALOG_FOOTER_HEIGHT: f32 = 56.0;
/// Total dialog title bar height: 15 + 32 + 12.
pub const DIALOG_TITLE_BAR_HEIGHT: f32 = 59.0;

/// One interaction rectangle recorded for the latest egui pass.
///
/// New standard controls (all text buttons, icon buttons, switches and
/// dropdowns) append an entry keyed by their accessible label. Tests that
/// cannot find an icon button from painted text can use recorded_rect or
/// recorded_rects instead of guessing coordinates.
#[derive(Clone, Debug, PartialEq)]
pub struct UiRectRecord {
    pub key: String,
    pub rect: Rect,
}

#[derive(Clone, Debug)]
struct UiRectLog {
    pass: u64,
    entries: Vec<UiRectRecord>,
}

const UI_RECT_LOG_ID: &str = "termpier.ui_rect_log.v1";

/// Record any widget rectangle in the per-frame test rect log (keyed by label).
pub fn record_rect(ui: &Ui, key: impl Into<String>, rect: Rect) {
    let ctx = ui.ctx();
    let pass = ctx.cumulative_pass_nr();
    let log_id = Id::new(UI_RECT_LOG_ID);
    ctx.data_mut(|data| {
        let mut log = data.get_temp::<UiRectLog>(log_id).unwrap_or(UiRectLog {
            pass,
            entries: Vec::new(),
        });
        if log.pass != pass {
            log.pass = pass;
            log.entries.clear();
        }
        log.entries.push(UiRectRecord {
            key: key.into(),
            rect,
        });
        data.insert_temp(log_id, log);
    });
}

/// Snapshot of every rectangle recorded during the latest egui pass.
pub fn ui_rects(ctx: &Context) -> Vec<UiRectRecord> {
    let log_id = Id::new(UI_RECT_LOG_ID);
    ctx.data(|data| {
        data.get_temp::<UiRectLog>(log_id)
            .map(|log| log.entries)
            .unwrap_or_default()
    })
}

/// All rectangles recorded under one label in the latest egui pass.
pub fn recorded_rects(ctx: &Context, key: &str) -> Vec<Rect> {
    ui_rects(ctx)
        .into_iter()
        .filter(|entry| entry.key == key)
        .map(|entry| entry.rect)
        .collect()
}

/// First rectangle recorded under one label in the latest egui pass.
pub fn recorded_rect(ctx: &Context, key: &str) -> Option<Rect> {
    recorded_rects(ctx, key).into_iter().next()
}

pub fn ink_on_accent(p: &Palette) -> Color32 {
    p.on_accent
}

pub fn text_width(ui: &Ui, text: &str, font: FontId) -> f32 {
    ui.fonts(|f| {
        f.layout_no_wrap(text.to_string(), font, Color32::WHITE)
            .size()
            .x
    })
}

pub fn truncate_to_width(ui: &Ui, text: &str, font: FontId, max_width: f32) -> String {
    if max_width <= 0.0 || text_width(ui, text, font.clone()) <= max_width {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut low = 0usize;
    let mut high = chars.len();
    while low < high {
        let mid = (low + high).div_ceil(2);
        let candidate: String = chars[..mid].iter().collect::<String>() + "…";
        if text_width(ui, &candidate, font.clone()) <= max_width {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    let mut out: String = chars[..low].iter().collect();
    out.push('…');
    out
}

pub fn format_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.1} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ButtonKind {
    Primary,
    Box,
    Danger,
    Selected,
    Toggle,
    Mini,
}

fn button_impl(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    icon: Option<UiIcon>,
    kind: ButtonKind,
    active: bool,
) -> Response {
    let enabled = ui.is_enabled();
    let height = if kind == ButtonKind::Mini {
        28.0
    } else {
        CONTROL_HEIGHT
    };
    let pad_x = if matches!(kind, ButtonKind::Toggle | ButtonKind::Mini) {
        8.0
    } else {
        CONTROL_PAD_X
    };
    let gap = 6.0;
    let font = match kind {
        ButtonKind::Primary | ButtonKind::Danger => font_bold(CONTROL_FONT_SIZE),
        ButtonKind::Mini => font_ui(12.0),
        _ => font_ui(CONTROL_FONT_SIZE),
    };
    let text_w = text_width(ui, label, font.clone());
    let icon_w = if icon.is_some() { ICON_BOX + gap } else { 0.0 };
    let width = pad_x * 2.0 + icon_w + text_w;
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), sense);
    let hovered = enabled && response.hovered();
    let pressed = enabled && response.is_pointer_button_down_on();
    let transparent = Color32::TRANSPARENT;
    let (fill, stroke, fg) = match kind {
        ButtonKind::Primary => {
            if !enabled {
                (p.soft, p.line, p.faint)
            } else if hovered || pressed {
                (p.accent_hover, p.accent_border, p.on_accent)
            } else {
                (p.accent, p.accent_border, p.on_accent)
            }
        }
        ButtonKind::Box => {
            if !enabled {
                (p.strip, p.line, p.faint)
            } else if pressed {
                (p.selected, p.line, p.text)
            } else if hovered {
                (p.hover, p.line, p.text)
            } else {
                (p.strip, p.line, p.text)
            }
        }
        ButtonKind::Danger => {
            if !enabled {
                (p.soft, p.line, p.faint)
            } else if hovered || pressed {
                (p.danger_hover, p.danger_hover, Color32::WHITE)
            } else {
                (p.danger_solid, p.danger_solid, Color32::WHITE)
            }
        }
        ButtonKind::Selected => {
            if !enabled {
                (p.soft, p.line, p.faint)
            } else if pressed {
                (p.selected, p.blue, p.blue)
            } else if hovered {
                (blend(p.selected, p.hover, 0.76), p.blue, p.text)
            } else {
                (p.selected, blend(p.blue, p.line, 0.36), p.blue)
            }
        }
        ButtonKind::Toggle => {
            if !enabled {
                (transparent, transparent, p.faint)
            } else if active {
                (p.selected, transparent, p.blue)
            } else if hovered {
                (p.hover, transparent, p.text)
            } else {
                (transparent, transparent, p.muted)
            }
        }
        ButtonKind::Mini => {
            if !enabled {
                (transparent, transparent, p.faint)
            } else if hovered {
                (p.selected, transparent, p.blue)
            } else {
                (transparent, transparent, p.blue)
            }
        }
    };
    let radius = CornerRadius::same(CONTROL_RADIUS);
    if fill != transparent {
        ui.painter().rect_filled(rect, radius, fill);
    }
    if stroke != transparent {
        ui.painter()
            .rect_stroke(rect, radius, Stroke::new(1.0, stroke), StrokeKind::Inside);
    }
    if enabled && response.has_focus() {
        ui.painter().rect_stroke(
            rect.shrink(1.5),
            CornerRadius::same(5),
            Stroke::new(2.0, p.focus),
            StrokeKind::Inside,
        );
    }
    let mut x = rect.left() + pad_x;
    if let Some(icon) = icon {
        let icon_rect = Rect::from_min_size(
            Pos2::new(x, rect.center().y - ICON_BOX * 0.5),
            Vec2::splat(ICON_BOX),
        );
        paint_icon(ui.painter(), icon_rect, icon, fg, ICON_STROKE);
        x += ICON_BOX + gap;
    }
    ui.painter().text(
        Pos2::new(x, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        fg,
    );
    record_rect(ui, label, rect);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    response
}

/// H5 `primary`: 32px high, 0 12px padding, 13px bold, radius 6, accent fill.
pub fn primary_button(ui: &mut Ui, p: &Palette, label: &str) -> Response {
    button_impl(ui, p, label, None, ButtonKind::Primary, false)
}

/// Primary button with a leading 16px vector icon.
pub fn primary_button_icon(ui: &mut Ui, p: &Palette, icon: UiIcon, label: &str) -> Response {
    button_impl(ui, p, label, Some(icon), ButtonKind::Primary, false)
}

/// H5 `box`: 32px high, strip fill, line border, radius 6, text color.
pub fn secondary_button(ui: &mut Ui, p: &Palette, label: &str) -> Response {
    button_impl(ui, p, label, None, ButtonKind::Box, false)
}

/// `box` button with a leading 16px vector icon.
pub fn secondary_button_icon(ui: &mut Ui, p: &Palette, icon: UiIcon, label: &str) -> Response {
    button_impl(ui, p, label, Some(icon), ButtonKind::Box, false)
}

/// Alias for [`secondary_button`] using the H5 class name.
pub fn box_button(ui: &mut Ui, p: &Palette, label: &str) -> Response {
    secondary_button(ui, p, label)
}

/// Alias for [`secondary_button_icon`] using the H5 class name.
pub fn box_button_icon(ui: &mut Ui, p: &Palette, icon: UiIcon, label: &str) -> Response {
    secondary_button_icon(ui, p, icon, label)
}

/// H5 `negative` danger submit: #b52d3e fill, #cc384a hover, white text.
pub fn danger_button(ui: &mut Ui, p: &Palette, label: &str) -> Response {
    button_impl(ui, p, label, None, ButtonKind::Danger, false)
}

/// H5 `.srv-connect`: selected fill, blue text, soft blue border, blue on hover.
pub fn selected_button(ui: &mut Ui, p: &Palette, label: &str) -> Response {
    button_impl(ui, p, label, None, ButtonKind::Selected, false)
}

/// Selected-style connect button with a leading 16px icon.
pub fn selected_button_icon(ui: &mut Ui, p: &Palette, icon: UiIcon, label: &str) -> Response {
    button_impl(ui, p, label, Some(icon), ButtonKind::Selected, false)
}

/// H5 `.toggle` used by the workspace layout group: 32px, 0 8px, icon + text,
/// selected fill + blue text when active, transparent otherwise.
pub fn toggle_button(
    ui: &mut Ui,
    p: &Palette,
    icon: UiIcon,
    label: &str,
    active: bool,
) -> Response {
    button_impl(ui, p, label, Some(icon), ButtonKind::Toggle, active)
}

/// Mini blue text action (H5 `.mini`): 28px high, 0 8px, no border.
pub fn mini_button(ui: &mut Ui, p: &Palette, label: &str) -> Response {
    button_impl(ui, p, label, None, ButtonKind::Mini, false)
}

/// Mini action with a leading icon.
pub fn mini_button_icon(ui: &mut Ui, p: &Palette, icon: UiIcon, label: &str) -> Response {
    button_impl(ui, p, label, Some(icon), ButtonKind::Mini, false)
}

fn ic_button_impl(
    ui: &mut Ui,
    p: &Palette,
    icon: UiIcon,
    label: &str,
    active: bool,
    enabled: bool,
    size: f32,
) -> Response {
    let enabled = enabled && ui.is_enabled();
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), sense);
    let hovered = enabled && response.hovered();
    let pressed = enabled && response.is_pointer_button_down_on();
    let transparent = Color32::TRANSPARENT;
    let fill = if !enabled {
        transparent
    } else if active || pressed {
        p.selected
    } else if hovered {
        p.hover
    } else {
        transparent
    };
    let radius = CornerRadius::same(CONTROL_RADIUS);
    if fill != transparent {
        ui.painter().rect_filled(rect, radius, fill);
    }
    if enabled && response.has_focus() {
        ui.painter().rect_stroke(
            rect.shrink(1.5),
            CornerRadius::same(5),
            Stroke::new(2.0, p.focus),
            StrokeKind::Inside,
        );
    }
    let color = if !enabled {
        p.faint
    } else if active {
        p.blue
    } else if hovered {
        p.text
    } else {
        p.muted
    };
    let icon_size = if size <= 24.0 { 14.0 } else { ICON_BOX };
    let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat(icon_size));
    paint_icon(ui.painter(), icon_rect, icon, color, ICON_STROKE);
    let response = if enabled {
        response.on_hover_text(label)
    } else {
        response
    };
    record_rect(ui, label, rect);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    response
}

/// Frameless 32x32 icon button. `label` is both the hover tooltip and the
/// accessible widget_info name. Active buttons use the selected tint + blue
/// glyph; hover uses `hover`; disabled respects the surrounding `Ui`.
pub fn ic_button(ui: &mut Ui, p: &Palette, icon: UiIcon, label: &str, active: bool) -> Response {
    ic_button_sized(ui, p, icon, label, active, ICON_BUTTON_SIZE)
}

/// Icon button with a custom box size (24, 28 or 32 are the H5 compact sizes).
pub fn ic_button_sized(
    ui: &mut Ui,
    p: &Palette,
    icon: UiIcon,
    label: &str,
    active: bool,
    size: f32,
) -> Response {
    let enabled = ui.is_enabled();
    ic_button_impl(ui, p, icon, label, active, enabled, size)
}

/// Icon button with an explicit disabled flag in addition to the ambient `Ui`.
pub fn ic_button_enabled(
    ui: &mut Ui,
    p: &Palette,
    icon: UiIcon,
    label: &str,
    active: bool,
    enabled: bool,
) -> Response {
    ic_button_sized_enabled(ui, p, icon, label, active, ICON_BUTTON_SIZE, enabled)
}

/// Full-control icon button: explicit size and enabled flag.
pub fn ic_button_sized_enabled(
    ui: &mut Ui,
    p: &Palette,
    icon: UiIcon,
    label: &str,
    active: bool,
    size: f32,
    enabled: bool,
) -> Response {
    ic_button_impl(ui, p, icon, label, active, enabled, size)
}

fn switch_impl(ui: &mut Ui, p: &Palette, label: &str, on: &mut bool, enabled: bool) -> Response {
    let enabled = enabled && ui.is_enabled();
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(SWITCH_WIDTH, SWITCH_HEIGHT), sense);
    if enabled && response.clicked() {
        *on = !*on;
    }
    let hovered = enabled && response.hovered();
    let radius = CornerRadius::same((SWITCH_HEIGHT * 0.5) as u8);
    let track = if !enabled {
        p.soft
    } else if *on {
        p.accent
    } else {
        p.soft
    };
    let border = if !enabled {
        p.line
    } else if *on {
        p.accent
    } else if hovered {
        p.faint
    } else {
        p.line
    };
    ui.painter().rect_filled(rect, radius, track);
    ui.painter()
        .rect_stroke(rect, radius, Stroke::new(1.0, border), StrokeKind::Inside);
    let knob_r = 7.0;
    let knob_x = if *on {
        rect.right() - 2.0 - knob_r
    } else {
        rect.left() + 2.0 + knob_r
    };
    let knob = if !enabled {
        p.faint
    } else if *on {
        Color32::WHITE
    } else {
        p.muted
    };
    ui.painter()
        .circle_filled(Pos2::new(knob_x, rect.center().y), knob_r, knob);
    if enabled && response.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(2.0),
            CornerRadius::same(11),
            Stroke::new(2.0, p.focus),
            StrokeKind::Outside,
        );
    }
    let on = *on;
    record_rect(ui, label, rect);
    response
        .widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, enabled, on, label));
    response
}

/// Real clickable 34x18 capsule switch bound to a `bool` (no checkbox frame).
pub fn switch(ui: &mut Ui, p: &Palette, on: &mut bool) -> Response {
    let enabled = ui.is_enabled();
    switch_impl(ui, p, "开关", on, enabled)
}

/// Capsule switch with an accessible label (call it beside the visible row label).
pub fn switch_with_label(ui: &mut Ui, p: &Palette, label: &str, on: &mut bool) -> Response {
    let enabled = ui.is_enabled();
    switch_impl(ui, p, label, on, enabled)
}

/// Capsule switch with explicit enabled state.
pub fn switch_enabled(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    on: &mut bool,
    enabled: bool,
) -> Response {
    switch_impl(ui, p, label, on, enabled)
}

fn dropdown_impl<R>(
    ui: &mut Ui,
    p: &Palette,
    id_salt: impl std::hash::Hash,
    accessible_label: &str,
    selected_text: egui::WidgetText,
    width: f32,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<Option<R>> {
    let p = *p;
    let accessible_label = accessible_label.to_string();
    ui.scope(|ui| {
        ui.spacing_mut().button_padding = Vec2::new(10.0, 6.0);
        ui.spacing_mut().interact_size.y = CONTROL_HEIGHT;
        ui.spacing_mut().icon_width = 16.0;
        ui.spacing_mut().icon_spacing = 4.0;
        {
            let v = ui.visuals_mut();
            for w in [
                &mut v.widgets.inactive,
                &mut v.widgets.hovered,
                &mut v.widgets.open,
            ] {
                w.bg_fill = p.panel;
                w.weak_bg_fill = p.panel;
                w.bg_stroke = Stroke::new(1.0, p.line);
                w.corner_radius = CornerRadius::same(CONTROL_RADIUS);
                w.expansion = 0.0;
            }
            v.widgets.open.bg_stroke = Stroke::new(1.0, p.accent);
            v.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text);
            v.widgets.hovered.fg_stroke = Stroke::new(1.0, p.text);
            v.widgets.open.fg_stroke = Stroke::new(1.0, p.text);
        }
        let selected = selected_text.color(p.text);
        let out = egui::ComboBox::from_id_salt(id_salt)
            .width(width)
            .selected_text(selected)
            .icon(move |ui, rect, visuals, _open, _above| {
                let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat(16.0));
                paint_icon(
                    ui.painter(),
                    icon_rect,
                    UiIcon::ChevronDown,
                    visuals.fg_stroke.color,
                    ICON_STROKE,
                );
            })
            .show_ui(ui, add_contents);
        let enabled = ui.is_enabled();
        record_rect(ui, &accessible_label, out.response.rect);
        out.response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::ComboBox,
                enabled,
                accessible_label.clone(),
            )
        });
        out
    })
    .inner
}

/// H5-styled compact dropdown (real `egui::ComboBox`): 32px, panel fill, 1px
/// line border, radius 6, 10px left padding and a vector chevron-down.
pub fn dropdown<R>(
    ui: &mut Ui,
    p: &Palette,
    id_salt: impl std::hash::Hash,
    selected_text: impl Into<egui::WidgetText>,
    width: f32,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<Option<R>> {
    let selected = selected_text.into();
    let label = selected.text().to_string();
    dropdown_impl(ui, p, id_salt, &label, selected, width, add_contents)
}

/// Dropdown with a separate accessible name (useful for filter combos).
pub fn dropdown_with_label<R>(
    ui: &mut Ui,
    p: &Palette,
    id_salt: impl std::hash::Hash,
    accessible_label: &str,
    selected_text: impl Into<egui::WidgetText>,
    width: f32,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<Option<R>> {
    dropdown_impl(
        ui,
        p,
        id_salt,
        accessible_label,
        selected_text.into(),
        width,
        add_contents,
    )
}

/// Separator and spacing between modal dialog body content and its action footer.
/// Kept for older callers; new dialogs should use [`dialog_footer`] directly.
pub fn dialog_footer_divider(ui: &mut Ui, p: &Palette) {
    ui.add_space(8.0);
    let y = ui.cursor().top();
    ui.painter()
        .hline(ui.max_rect().x_range(), y, Stroke::new(1.0, p.border));
    ui.add_space(8.0);
}

/// Shared H5 dialog footer: top divider, `12px 20px` padding, 8px gap,
/// right-aligned cancel (box) and confirm (primary/danger), both 32px high.
/// Returns `(cancelled, confirmed)`. Kept signature-compatible.
pub fn dialog_footer(ui: &mut Ui, p: &Palette, confirm_label: &str, danger: bool) -> (bool, bool) {
    dialog_footer_with_status(ui, p, confirm_label, danger, None)
}

/// Dialog footer with an optional left-side hint (12px colored text).
pub fn dialog_footer_with_status(
    ui: &mut Ui,
    p: &Palette,
    confirm_label: &str,
    danger: bool,
    status: Option<(&str, Color32)>,
) -> (bool, bool) {
    let width = ui.available_width();
    let (row_rect, _) =
        ui.allocate_exact_size(Vec2::new(width, DIALOG_FOOTER_HEIGHT), Sense::hover());
    ui.painter().hline(
        ui.max_rect().x_range(),
        row_rect.top() + 0.5,
        Stroke::new(1.0, p.line),
    );
    let inner = Rect::from_min_max(
        Pos2::new(
            row_rect.left() + DIALOG_FOOTER_PAD_X,
            row_rect.top() + DIALOG_FOOTER_PAD_Y,
        ),
        Pos2::new(
            row_rect.right() - DIALOG_FOOTER_PAD_X,
            row_rect.bottom() - DIALOG_FOOTER_PAD_Y,
        ),
    );
    if let Some((text, color)) = status {
        let max_w = (inner.width() - 140.0).max(1.0);
        let shown = truncate_to_width(ui, text, font_ui(12.0), max_w);
        ui.painter().text(
            Pos2::new(inner.left(), inner.center().y),
            Align2::LEFT_CENTER,
            shown,
            font_ui(12.0),
            color,
        );
    }
    let mut cancel = false;
    let mut confirm = false;
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::right_to_left(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = DIALOG_FOOTER_GAP;
            let r = if danger {
                danger_button(ui, p, confirm_label)
            } else {
                primary_button(ui, p, confirm_label)
            };
            if r.clicked() {
                confirm = true;
            }
            if secondary_button(ui, p, "取消").clicked() {
                cancel = true;
            }
        },
    );
    (cancel, confirm)
}

/// H5 dialog frame: panel fill, 1px line border, 10px radius and H5 shade.
pub fn dialog_frame(p: &Palette) -> Frame {
    Frame::new()
        .fill(p.panel)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(10))
        .shadow(p.dialog_shadow)
        .inner_margin(Margin::same(0))
}

/// Standard 32x32 frameless close X for dialogs.
pub fn dialog_close_button(ui: &mut Ui, p: &Palette) -> Response {
    ic_button(ui, p, UiIcon::X, "关闭", false)
}

/// H5 dialog title bar: 15/20/12/20 padding, 18px bold title, 32x32 X icon, 1px
/// bottom line. Returns true when the close icon was clicked.
///
/// Convention for `egui::Window` dialogs: build the window with
/// `.title_bar(false).frame(dialog_frame(p))`, call this helper first, then the
/// body, then [`dialog_footer`] (or [`dialog_footer_with_status`]).
pub fn dialog_title_bar(ui: &mut Ui, p: &Palette, title: &str) -> bool {
    let width = ui.available_width();
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(width, DIALOG_TITLE_BAR_HEIGHT), Sense::hover());
    ui.painter().text(
        Pos2::new(rect.left() + 20.0, rect.top() + 15.0 + 16.0),
        Align2::LEFT_CENTER,
        title,
        font_bold(18.0),
        p.text,
    );
    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        Stroke::new(1.0, p.line),
    );
    let close_rect = Rect::from_min_size(
        Pos2::new(rect.right() - 20.0 - 32.0, rect.top() + 15.0),
        Vec2::splat(32.0),
    );
    let mut close = false;
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(close_rect)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            if ic_button(ui, p, UiIcon::X, "关闭", false).clicked() {
                close = true;
            }
        },
    );
    close
}

/// Toolbar toggle with a clear active state and keyboard focus outline from egui.
/// Kept for older callers; new pages should use [`toggle_button`].
pub fn toggle_chip(ui: &mut Ui, p: &Palette, label: &str, active: bool, enabled: bool) -> Response {
    let text_color = if !enabled {
        p.text_faint
    } else if active {
        p.accent_text
    } else {
        p.text_muted
    };
    let fill = if active {
        p.accent_soft
    } else {
        Color32::TRANSPARENT
    };
    ui.add_enabled(
        enabled,
        egui::Button::new(
            RichText::new(label)
                .font(if active {
                    font_bold(12.6)
                } else {
                    font_ui(12.6)
                })
                .color(text_color),
        )
        .fill(fill)
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(6))
        .min_size(Vec2::new(0.0, 28.0)),
    )
}

/// Legacy `more` entry point kept for existing callers; now a 28px vector icon.
pub fn more_button(ui: &mut Ui, p: &Palette) -> Response {
    ic_button_sized(ui, p, UiIcon::More, "更多操作", false, 28.0)
}

/// Legacy text-labelled compact button kept for existing callers.
pub fn small_icon_button(ui: &mut Ui, p: &Palette, label: &str, tooltip: &str) -> Response {
    ui.add(
        egui::Button::new(RichText::new(label).font(font_ui(12.0)).color(p.text_muted))
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(5))
            .min_size(Vec2::new(28.0, 25.0)),
    )
    .on_hover_text(tooltip)
}

/// Size the background to the text, even within a full-height toolbar.
pub fn chip(ui: &mut Ui, _p: &Palette, text: &str, fg: Color32, bg: Color32) -> Response {
    let label = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font_ui(11.5), fg);
    let size = label.size() + Vec2::new(14.0, 6.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(5), bg);
    ui.painter()
        .galley(rect.min + Vec2::new(7.0, 3.0), label, fg);
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, ui.is_enabled(), text));
    response
}

pub fn demo_badge(ui: &mut Ui, p: &Palette) -> Response {
    chip(ui, p, "演示模式 · 未联网", p.demo, p.demo_soft).on_hover_text(
        "当前为显式 --demo 启动：虚构主机与模拟数据，使用独立 demo 配置目录；不会访问网络或执行真实命令。",
    )
}

pub fn env_colors(p: &Palette, env: EnvTag) -> (Color32, Color32) {
    match env {
        EnvTag::Production => (p.danger, p.danger_soft),
        EnvTag::Test => (p.accent_text, p.accent_soft),
        EnvTag::Dev => (p.ok, p.ok_soft),
        EnvTag::Staging => (p.warn, p.warn_soft),
        EnvTag::Unmarked => (p.text_muted, p.surface2),
    }
}

pub fn env_chip(ui: &mut Ui, p: &Palette, env: EnvTag) -> Response {
    let (fg, bg) = env_colors(p, env);
    chip(ui, p, env.label(), fg, bg).on_hover_text(match env {
        EnvTag::Production => "生产环境：请核对目标后再操作（环境标记来自连接本身，移组不会改变）",
        _ => "环境标记保存在连接本身，移动分组不会改变",
    })
}

pub fn section_heading(ui: &mut Ui, p: &Palette, title: &str) {
    ui.add_space(2.0);
    ui.label(
        RichText::new(title)
            .font(font_bold(12.5))
            .color(p.text_muted),
    );
    ui.add_space(2.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, p.border);
    ui.add_space(4.0);
}

pub fn kbd_chip(ui: &mut Ui, p: &Palette, keys: &str) {
    Frame::new()
        .fill(p.surface2)
        .corner_radius(CornerRadius::same(5))
        .stroke(Stroke::new(1.0, p.border))
        .inner_margin(Margin::symmetric(7, 3))
        .show(ui, |ui| {
            ui.add(
                egui::Label::new(RichText::new(keys).font(font_mono(11.5)).color(p.text))
                    .wrap_mode(TextWrapMode::Extend),
            );
        });
}

/// Empty-state badge circle drawn with the accent tint.
pub fn paint_round_icon(ui: &Ui, center: egui::Pos2, radius: f32, p: &Palette, glyph: &str) {
    ui.painter().circle_filled(center, radius, p.accent_soft);
    ui.painter()
        .circle_stroke(center, radius, Stroke::new(1.0, p.accent_soft_strong));
    ui.painter().text(
        center,
        Align2::CENTER_CENTER,
        glyph,
        font_bold(radius * 0.85),
        p.accent_text,
    );
}

/// Draws a slim rounded progress bar across the available width.
pub fn metric_bar(ui: &mut Ui, p: &Palette, fraction: f32, color: Color32) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 6.0), Sense::hover());
    let radius = CornerRadius::same(3);
    ui.painter().rect_filled(rect, radius, p.surface2);
    let f = fraction.clamp(0.0, 1.0);
    if f > 0.0 {
        let filled = egui::Rect::from_min_size(
            rect.min,
            Vec2::new((rect.width() * f).max(3.0), rect.height()),
        );
        ui.painter().rect_filled(filled, radius, color);
    }
}

/// Allocates a full-width button row with a hover highlight and optional shortcut.
/// Returns Some(clicked) only when enabled and clicked.
pub fn flat_menu_row(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    shortcut: Option<&str>,
    enabled: bool,
    danger: bool,
) -> bool {
    let width = ui.available_width();
    let height = 28.0;
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), sense);
    if enabled && resp.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(5), p.button_hover);
    }
    let color = if !enabled {
        p.text_faint
    } else if danger {
        p.danger
    } else {
        p.text
    };
    ui.painter().text(
        egui::pos2(rect.left() + 9.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font_ui(13.0),
        color,
    );
    if let Some(sc) = shortcut {
        ui.painter().text(
            egui::pos2(rect.right() - 9.0, rect.center().y),
            Align2::RIGHT_CENTER,
            sc,
            font_ui(11.2),
            p.text_faint,
        );
    }
    let resp = if let Some(sc) = shortcut {
        resp.on_hover_text(sc)
    } else {
        resp
    };
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    enabled && resp.clicked()
}
