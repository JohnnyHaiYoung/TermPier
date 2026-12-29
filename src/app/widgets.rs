//! Shared visual helpers for the egui desktop layer.

use crate::model::EnvTag;
use crate::theme::*;
use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Frame, Layout, Margin, Response, RichText, Sense,
    Stroke, TextWrapMode, Ui, Vec2,
};

pub fn ink_on_accent(p: &Palette) -> Color32 {
    if p.dark {
        Color32::from_rgb(8, 16, 28)
    } else {
        Color32::WHITE
    }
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

pub fn primary_button(ui: &mut Ui, p: &Palette, label: &str) -> Response {
    ui.add(
        egui::Button::new(
            RichText::new(label)
                .font(font_bold(13.0))
                .color(ink_on_accent(p)),
        )
        .fill(p.accent)
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(7))
        .min_size(Vec2::new(0.0, 32.0)),
    )
}

pub fn secondary_button(ui: &mut Ui, p: &Palette, label: &str) -> Response {
    ui.add(
        egui::Button::new(RichText::new(label).font(font_ui(13.0)).color(p.text))
            .fill(p.button)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(7))
            .min_size(Vec2::new(0.0, 32.0)),
    )
}

pub fn danger_button(ui: &mut Ui, p: &Palette, label: &str) -> Response {
    ui.add(
        egui::Button::new(
            RichText::new(label)
                .font(font_bold(13.0))
                .color(ink_on_accent(p)),
        )
        .fill(p.danger)
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(7))
        .min_size(Vec2::new(0.0, 32.0)),
    )
}

/// Separator and spacing between modal dialog body content and its action footer.
pub fn dialog_footer_divider(ui: &mut Ui, p: &Palette) {
    ui.add_space(8.0);
    let y = ui.cursor().top();
    ui.painter()
        .hline(ui.max_rect().x_range(), y, Stroke::new(1.0, p.border));
    ui.add_space(8.0);
}

/// Shared modal footer: a separator followed by a right-aligned action row.
/// Cancel is secondary and sits on the left; the confirming action is on the
/// right. Dangerous confirmations use the shared danger button style so both
/// buttons keep the same 32px height. Returns `(cancelled, confirmed)`.
pub fn dialog_footer(ui: &mut Ui, p: &Palette, confirm_label: &str, danger: bool) -> (bool, bool) {
    dialog_footer_divider(ui, p);
    let mut cancel = false;
    let mut confirm = false;
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let response = if danger {
                danger_button(ui, p, confirm_label)
            } else {
                primary_button(ui, p, confirm_label)
            };
            if response.clicked() {
                confirm = true;
            }
            if secondary_button(ui, p, "取消").clicked() {
                cancel = true;
            }
        });
    });
    (cancel, confirm)
}

/// Toolbar toggle with a clear active state and keyboard focus outline from egui.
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

pub fn more_button(ui: &mut Ui, p: &Palette) -> Response {
    ui.add(
        egui::Button::new(RichText::new("⋯").font(font_bold(15.0)).color(p.text_muted))
            .frame(false)
            .min_size(Vec2::new(26.0, 24.0)),
    )
    .on_hover_text("更多操作（与右键菜单等价）")
}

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
