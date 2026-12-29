//! Overlay surfaces: host switcher dropdown, context menu, toast.

use super::widgets::*;
use super::{NoticeKind, TermPierApp};
use crate::m1::errors::sanitize_text;
use crate::menu::{build_menu, MenuAction, MenuTarget};
use crate::model::*;
use crate::theme::*;
use egui::{
    Align, Align2, Color32, CornerRadius, Frame, Id, Label, Layout, Margin, Order, Pos2, RichText,
    ScrollArea, Sense, Shadow, Stroke, TextWrapMode, Vec2,
};
use std::time::Instant;

impl TermPierApp {
    pub(super) fn show_host_switcher(&mut self, ctx: &egui::Context, p: &Palette) {
        if self.dialog.is_some() || self.settings_open {
            self.host_switcher_open = false;
            return;
        }
        if !self.host_switcher_open {
            self.switcher_rect = None;
            return;
        }
        let Some(anchor) = self.switcher_anchor else {
            self.host_switcher_open = false;
            return;
        };
        let screen = ctx.screen_rect();
        let width = 368.0_f32.min((screen.width() - 24.0).max(280.0));
        let x = anchor[0].min(screen.right() - width - 8.0).max(8.0);
        let max_y = (screen.bottom() - 400.0).max(56.0);
        let y = anchor[1].min(max_y);
        let shadow = Shadow {
            offset: [0, 10],
            blur: 30,
            spread: 0,
            color: Color32::from_black_alpha(if p.dark { 150 } else { 45 }),
        };
        let area = egui::Area::new(Id::new("tp_host_switcher"))
            .order(Order::Foreground)
            .fixed_pos(Pos2::new(x, y))
            .movable(false)
            .show(ctx, |ui| {
                Frame::new()
                    .fill(p.elevated)
                    .stroke(Stroke::new(1.0, p.border_strong))
                    .corner_radius(CornerRadius::same(12))
                    .shadow(shadow)
                    .inner_margin(Margin::same(0))
                    .show(ui, |ui| {
                        ui.set_width(width);
                        ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                        Frame::new()
                            .inner_margin(Margin { left: 14, right: 10, top: 12, bottom: 8 })
                            .show(ui, |ui| {
                                ui.set_width(width - 24.0);
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("SSH 主机与分组").font(font_bold(13.6)).color(p.text));
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        let more = more_button(ui, p);
                                        if more.clicked() {
                                            self.open_menu(
                                                MenuTarget::TreeBlank { kind: GroupKind::Ssh },
                                                [more.rect.left(), more.rect.bottom() + 2.0],
                                            );
                                        }
                                    });
                                });
                                ui.label(
                                    RichText::new("选择主机可恢复它原来的工作区；分组只属于 SSH。")
                                        .font(font_ui(11.0))
                                        .color(p.text_muted),
                                );
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    if primary_button(ui, p, "＋ 添加 SSH 主机").clicked() {
                                        self.open_ssh_host_dialog(None, None);
                                    }
                                    if secondary_button(ui, p, "新建分组").clicked() {
                                        self.open_group_dialog(GroupKind::Ssh, None, None);
                                    }
                                });
                            });
                        let y_line = ui.cursor().top();
                        let full = ui.max_rect();
                        ui.painter().hline(full.x_range(), y_line, Stroke::new(1.0, p.border));
                        ui.add_space(2.0);
                        let mut blank_secondary: Option<[f32; 2]> = None;
                        let _ = ScrollArea::vertical()
                            .id_salt("tp_switcher_tree_scroll")
                            .auto_shrink([false, false])
                            .max_height(344.0)
                            .show(ui, |ui| {
                                ui.add_space(4.0);
                                self.ui_ssh_tree(ui, p, "dropdown");
                                let (_, blank) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 56.0), Sense::click());
                                if blank.secondary_clicked() {
                                    let pos = ui.ctx().input(|i| i.pointer.interact_pos()).map(|pos| [pos.x, pos.y]).unwrap_or([blank.rect.left(), blank.rect.top()]);
                                    blank_secondary = Some(pos);
                                } else if blank.clicked() {
                                    self.close_menu();
                                }
                            });
                        if let Some(pos) = blank_secondary {
                            self.open_menu(MenuTarget::TreeBlank { kind: GroupKind::Ssh }, pos);
                        }
                        let y_line2 = ui.cursor().top();
                        ui.painter().hline(full.x_range(), y_line2, Stroke::new(1.0, p.border));
                        Frame::new()
                            .inner_margin(Margin { left: 14, right: 12, top: 8, bottom: 10 })
                            .show(ui, |ui| {
                                ui.set_width(width - 24.0);
                                ui.add(
                                    Label::new(
                                        RichText::new("单击分组折叠/展开；右键或 ⋯ 可新建子组、重命名、移动、删除。折叠和移组不会断开后台工作区。")
                                            .font(font_ui(10.6))
                                            .color(p.text_faint),
                                    )
                                    .wrap_mode(TextWrapMode::Wrap),
                                );
                            });
                    });
            });
        if self.host_switcher_open {
            self.switcher_rect = Some(area.response.rect);
        } else {
            self.switcher_rect = None;
        }
    }

    pub(super) fn show_open_menu(&mut self, ctx: &egui::Context, p: &Palette) {
        let Some(menu) = self.open_menu.clone() else {
            return;
        };
        if self.dialog.is_some() || self.settings_open {
            return;
        }
        let sections = {
            let menu_ctx = self.menu_context();
            build_menu(&menu.target, &menu_ctx)
        };
        if sections.is_empty() {
            self.close_menu();
            return;
        }
        let header = menu_header(&menu.target, &self.config, &self.runtime);
        let width = 286.0_f32;
        let mut est_h = 42.0_f32;
        for (si, section) in sections.iter().enumerate() {
            if si > 0 {
                est_h += 9.0;
            }
            for entry in section {
                est_h += if entry.enabled { 30.0 } else { 46.0 };
            }
        }
        est_h += 12.0;
        let screen = ctx.screen_rect();
        let x = menu.pos[0].min(screen.right() - width - 8.0).max(8.0);
        let mut y = menu.pos[1] + 4.0;
        if y + est_h > screen.bottom() - 34.0 {
            y = (menu.pos[1] - est_h - 6.0).max(52.0);
        } else {
            y = y.max(52.0);
        }
        let shadow = Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: Color32::from_black_alpha(if p.dark { 150 } else { 45 }),
        };
        let mut clicked_action: Option<MenuAction> = None;
        let area = egui::Area::new(Id::new("tp_context_menu"))
            .order(Order::Tooltip)
            .fixed_pos(Pos2::new(x, y))
            .movable(false)
            .show(ctx, |ui| {
                Frame::new()
                    .fill(p.elevated)
                    .stroke(Stroke::new(1.0, p.border_strong))
                    .corner_radius(CornerRadius::same(10))
                    .shadow(shadow)
                    .inner_margin(Margin::same(6))
                    .show(ui, |ui| {
                        ui.set_width(width);
                        ui.spacing_mut().item_spacing = Vec2::new(0.0, 0.0);
                        Frame::new()
                            .inner_margin(Margin {
                                left: 8,
                                right: 8,
                                top: 4,
                                bottom: 6,
                            })
                            .show(ui, |ui| {
                                ui.set_width(width - 8.0);
                                ui.add(
                                    Label::new(
                                        RichText::new(sanitize_text(&header))
                                            .font(font_ui(10.8))
                                            .color(p.text_faint),
                                    )
                                    .truncate(),
                                );
                            });
                        for (si, section) in sections.iter().enumerate() {
                            if si > 0 {
                                ui.add_space(4.0);
                                let (line, _) =
                                    ui.allocate_exact_size(Vec2::new(width, 1.0), Sense::hover());
                                ui.painter().rect_filled(line, 0.0, p.border);
                                ui.add_space(4.0);
                            }
                            for entry in section {
                                if entry.enabled {
                                    if flat_menu_row(
                                        ui,
                                        p,
                                        &sanitize_text(&entry.label),
                                        entry.shortcut.as_deref(),
                                        true,
                                        entry.danger,
                                    ) {
                                        clicked_action = entry.action.clone();
                                    }
                                } else {
                                    let _ = flat_menu_row(
                                        ui,
                                        p,
                                        &entry.label,
                                        None,
                                        false,
                                        entry.danger,
                                    );
                                    if let Some(reason) = &entry.reason {
                                        Frame::new()
                                            .inner_margin(Margin {
                                                left: 9,
                                                right: 8,
                                                top: 0,
                                                bottom: 5,
                                            })
                                            .show(ui, |ui| {
                                                ui.set_width(width - 22.0);
                                                ui.add(
                                                    Label::new(
                                                        RichText::new(sanitize_text(reason))
                                                            .font(font_ui(10.3))
                                                            .color(p.text_faint),
                                                    )
                                                    .wrap_mode(TextWrapMode::Wrap),
                                                );
                                            });
                                    }
                                }
                            }
                        }
                    });
            });
        self.menu_rect = Some(area.response.rect);
        if let Some(action) = clicked_action {
            self.perform_action(action, ctx);
        }
    }

    pub(super) fn show_toast(&mut self, ctx: &egui::Context, p: &Palette) {
        let Some(notice) = &self.notice else {
            return;
        };
        if Instant::now() >= notice.expires_at {
            self.notice = None;
            return;
        }
        let (dot, text_color) = match notice.kind {
            NoticeKind::Info => (p.accent, p.text),
            NoticeKind::Success => (p.ok, p.text),
            NoticeKind::Warn => (p.warn, p.text),
        };
        // Defense in depth at the direct-draw boundary: notices are sanitized
        // on set_notice, but the startup notice and any future direct assignment
        // bypass it, so toast rendering redacts again before RichText::new.
        let text = sanitize_text(&notice.text);
        let kind = notice.kind;
        let shadow = Shadow {
            offset: [0, 8],
            blur: 26,
            spread: 0,
            color: Color32::from_black_alpha(if p.dark { 160 } else { 50 }),
        };
        egui::Area::new(Id::new("tp_toast"))
            .order(Order::Tooltip)
            .anchor(Align2::CENTER_BOTTOM, [0.0, -42.0])
            .interactable(false)
            .show(ctx, |ui| {
                Frame::new()
                    .fill(p.elevated)
                    .stroke(Stroke::new(1.0, p.border_strong))
                    .corner_radius(CornerRadius::same(10))
                    .shadow(shadow)
                    .inner_margin(Margin::symmetric(14, 9))
                    .show(ui, |ui| {
                        ui.set_max_width(720.0);
                        ui.horizontal(|ui| {
                            let (circle, _) =
                                ui.allocate_exact_size(Vec2::splat(9.0), Sense::hover());
                            ui.painter().circle_filled(circle.center(), 4.0, dot);
                            ui.add(
                                Label::new(
                                    RichText::new(&text).font(font_ui(12.3)).color(text_color),
                                )
                                .wrap_mode(TextWrapMode::Wrap),
                            );
                        });
                    });
            });
        let _ = kind;
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
}

fn menu_header(
    target: &MenuTarget,
    config: &crate::config::ConfigState,
    runtime: &crate::workspace::Runtime,
) -> String {
    match target {
        MenuTarget::Group { kind, id } => {
            format!("{} 分组 · {}", kind.label(), config.group_path(id))
        }
        MenuTarget::TreeBlank { kind } => format!("{} 连接与分组", kind.label()),
        MenuTarget::SshHostRow { id } => match config.host(id) {
            Some(h) => format!("SSH 主机 · {}（{}）", h.name, h.env.label()),
            None => "SSH 主机".to_string(),
        },
        MenuTarget::DbConfigRow { id } => match config.db_config(id) {
            Some(c) => format!("数据库连接 · {}（{}）", c.name, c.engine.label()),
            None => "数据库连接".to_string(),
        },
        MenuTarget::FileRow { host_id, path } => {
            let name = path.rsplit('/').next().unwrap_or(path);
            let host = config
                .host(host_id)
                .map(|h| h.name.as_str())
                .unwrap_or("演示主机");
            format!("文件 · {name} @ {host}（演示）")
        }
        MenuTarget::FileBlank { host_id, dir } => {
            let host = config
                .host(host_id)
                .map(|h| h.name.as_str())
                .unwrap_or("演示主机");
            format!("文件空白区 · {host}:{dir}")
        }
        MenuTarget::TerminalTab {
            host_id,
            terminal_id,
        } => {
            let title = runtime
                .workspace(host_id)
                .and_then(|w| w.terminal(terminal_id))
                .map(|t| t.title.clone())
                .unwrap_or_else(|| "终端".into());
            format!("终端页签 · {title}")
        }
        MenuTarget::TerminalBody {
            host_id,
            terminal_id,
        } => {
            let title = runtime
                .workspace(host_id)
                .and_then(|w| w.terminal(terminal_id))
                .map(|t| t.title.clone())
                .unwrap_or_else(|| "终端".into());
            format!("终端正文 · {title}（演示终端）")
        }
        MenuTarget::SystemHeader { host_id } => {
            let host = config
                .host(host_id)
                .map(|h| h.name.as_str())
                .unwrap_or("演示主机");
            format!("系统信息 · {host}（模拟数据）")
        }
        MenuTarget::RealFileRow { host_id, name, .. } => {
            let host = config
                .host(host_id)
                .map(|h| h.name.as_str())
                .unwrap_or("远程工作区");
            format!("SFTP 条目 · {name} @ {host}（只读）")
        }
        MenuTarget::RealFileBlank { host_id } => {
            let host = config
                .host(host_id)
                .map(|h| h.name.as_str())
                .unwrap_or("远程工作区");
            format!("SFTP 目录空白区 · {host}（只读）")
        }
    }
}
