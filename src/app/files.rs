//! Left remote-files panel for explicit demo hosts (real hosts use `real_files_panel`).

use super::widgets::*;
use super::TermPierApp;
use crate::demo;
use crate::menu::MenuTarget;
use crate::theme::*;
use egui::{
    Align2, CornerRadius, Frame, Id, Layout, Margin, Rect, Response, RichText, ScrollArea, Sense,
    Stroke, Ui, Vec2,
};

fn tiny_button(ui: &mut Ui, p: &Palette, label: &str, enabled: bool) -> Response {
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(label).font(font_ui(11.5)).color(if enabled {
            p.text
        } else {
            p.text_faint
        }))
        .fill(p.button)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(5))
        .min_size(Vec2::new(0.0, 25.0)),
    )
}

impl TermPierApp {
    pub(super) fn files_panel(&mut self, ui: &mut Ui, p: &Palette, host_id: &str) {
        if self.real_ssh.contains(host_id) {
            let rect = ui.max_rect();
            self.real_files_panel(ui, p, host_id, rect);
            return;
        }
        let rect = ui.max_rect();
        ui.painter().rect_filled(rect, 0.0, p.panel);
        ui.painter().vline(
            rect.right() - 0.5,
            rect.y_range(),
            Stroke::new(1.0, p.border),
        );

        let Some(ws) = self.runtime.workspace(host_id) else {
            return;
        };
        let dir = ws.file_dir.clone();
        let selected = ws.selected_file.clone();
        let scroll_y = ws.file_scroll_y;
        let mut entries = demo::list_dir(host_id, &dir).unwrap_or_default();
        if !self.settings.show_hidden_files {
            entries.retain(|e| !e.is_hidden());
        }
        entries.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        let host_name = demo::host_info(host_id)
            .map(|i| i.name)
            .unwrap_or("演示主机");
        let show_hidden = self.settings.show_hidden_files;

        ui.add_space(10.0);
        // Header row: title + demo chip + more.
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.label(
                RichText::new("远程文件")
                    .font(font_bold(14.0))
                    .color(p.text),
            );
            let _ = chip(ui, p, "演示 · 只读", p.demo, p.demo_soft);
            ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(8.0);
                let more = more_button(ui, p);
                if more.clicked() {
                    self.open_menu(
                        MenuTarget::FileBlank {
                            host_id: host_id.to_string(),
                            dir: dir.clone(),
                        },
                        [more.rect.left(), more.rect.bottom() + 2.0],
                    );
                }
            });
        });
        ui.add_space(4.0);
        // Path bar.
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            let full_path = format!("{host_name}:{dir}");
            let avail = (rect.width() - 24.0).max(60.0);
            let shown = truncate_to_width(ui, &dir, font_mono(11.6), (avail - 20.0).max(30.0));
            Frame::new()
                .fill(p.input_bg)
                .stroke(Stroke::new(1.0, p.border))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::symmetric(8, 4))
                .show(ui, |ui| {
                    ui.set_width((avail - 18.0).max(30.0));
                    ui.add(
                        egui::Label::new(RichText::new(shown).font(font_mono(11.6)).color(p.text))
                            .truncate()
                            .wrap_mode(egui::TextWrapMode::Truncate),
                    )
                    .on_hover_text(format!("{full_path}\n演示虚拟文件系统，不代表真实远端路径"));
                });
        });
        ui.add_space(4.0);
        // Demo file actions stay read-only: upload/new are not offered for simulated files.
        Frame::new()
            .inner_margin(Margin::symmetric(12, 0))
            .show(ui, |ui| {
                ui.spacing_mut().button_padding = Vec2::new(5.0, 4.0);
                ui.spacing_mut().item_spacing = Vec2::splat(4.0);
                ui.horizontal_wrapped(|ui| {
                    let parent = demo::parent_path(&dir);
                    if tiny_button(ui, p, "上级", parent.is_some()).clicked() {
                        if let Some(parent) = parent {
                            if let Some(ws) = self.runtime.workspace_mut(host_id) {
                                ws.file_dir = parent;
                                ws.selected_file = None;
                                ws.file_scroll_y = 0.0;
                            }
                        }
                    }
                    if tiny_button(ui, p, "刷新", true)
                        .on_hover_text("刷新演示列表（不访问网络）")
                        .clicked()
                    {
                        self.set_notice(
                            super::NoticeKind::Info,
                            "演示文件列表已刷新（模拟数据，不访问网络）。",
                        );
                    }
                    let hide_label = if show_hidden {
                        "隐藏点文件"
                    } else {
                        "显示隐藏文件"
                    };
                    let target_hidden = !show_hidden;
                    if tiny_button(ui, p, hide_label, true)
                        .on_hover_text("点击后自动以设置草稿保存并应用；在设置中也可修改；仅影响演示文件列表，不修改远端文件")
                        .clicked()
                    {
                        let ctx = ui.ctx().clone();
                        if self.apply_single_setting_change(&ctx, |snapshot| {
                            snapshot.ssh.show_hidden_files = target_hidden;
                        }) {
                            self.set_notice(
                                super::NoticeKind::Info,
                                if target_hidden {
                                    "已显示隐藏文件（点文件）。"
                                } else {
                                    "已隐藏点文件。"
                                },
                            );
                        }
                    }
                    let copy = tiny_button(ui, p, "复制路径", true)
                        .on_hover_text("复制当前演示目录路径（不访问文件）");
                    if copy.clicked() {
                        ui.ctx().copy_text(dir.clone());
                        self.set_notice(
                            super::NoticeKind::Success,
                            format!("已复制演示路径：{dir}（未访问远端文件）。"),
                        );
                    }
                });
            });
        ui.add_space(5.0);
        let header_bottom = ui.cursor().top();
        ui.painter()
            .hline(rect.x_range(), header_bottom, Stroke::new(1.0, p.border));
        ui.add_space(2.0);

        let remaining = (rect.bottom() - ui.cursor().top() - 2.0).max(40.0);
        let scroll_id = ("tp_files_scroll", host_id, dir.clone());
        let mut row_rects: Vec<Rect> = Vec::new();
        let scroll_out = ScrollArea::vertical()
            .id_salt(scroll_id)
            .auto_shrink([false, false])
            .max_height(remaining)
            .vertical_scroll_offset(scroll_y)
            .show(ui, |ui| {
                ui.add_space(4.0);
                for entry in &entries {
                    row_rects.push(self.file_row(ui, p, host_id, &dir, entry, selected.as_deref()));
                }
                if entries.is_empty() {
                    ui.add_space(16.0);
                    ui.horizontal(|ui| {
                        ui.add_space(14.0);
                        ui.label(
                            RichText::new("此演示目录为空")
                                .font(font_ui(12.0))
                                .color(p.text_muted),
                        );
                    });
                }
            });
        if let Some(ws) = self.runtime.workspace_mut(host_id) {
            if ws.file_dir == dir {
                ws.file_scroll_y = scroll_out.state.offset.y;
            }
        }
        // Blank hit area: cover the remaining visible viewport below the rows
        // instead of allocating a fixed-height strip inside the scroll content.
        // It is registered only while the pointer is over blank space (not over
        // any row or the scrollbar), so it never steals row/more/scroll input.
        let viewport = scroll_out.inner_rect;
        let pointer = ui.ctx().input(|i| i.pointer.hover_pos());
        let over_viewport = pointer.is_some_and(|pos| viewport.contains(pos));
        let over_row = pointer.is_some_and(|pos| row_rects.iter().any(|r| r.contains(pos)));
        if over_viewport && !over_row {
            let blank_id = Id::new(("tp_files_blank", host_id, dir.as_str()));
            let blank_resp = ui.interact(viewport, blank_id, Sense::click());
            if blank_resp.secondary_clicked() {
                let pos = pointer
                    .map(|pos| [pos.x, pos.y])
                    .unwrap_or([viewport.left(), viewport.top()]);
                self.open_menu(
                    MenuTarget::FileBlank {
                        host_id: host_id.to_string(),
                        dir: dir.clone(),
                    },
                    pos,
                );
            } else if blank_resp.clicked() {
                if let Some(ws) = self.runtime.workspace_mut(host_id) {
                    if ws.file_dir == dir {
                        ws.selected_file = None;
                    }
                }
                self.close_menu();
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn file_row(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        host_id: &str,
        dir: &str,
        entry: &demo::DemoFile,
        selected: Option<&str>,
    ) -> Rect {
        let path = demo::join_path(dir, entry.name);
        let is_selected = selected == Some(path.as_str());
        let width = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 28.0), Sense::click());
        let id = ui.id().with(("file_row", entry.name));
        let _ = id;
        let hovered = resp.hovered();
        if is_selected {
            ui.painter().rect_filled(
                rect.shrink2(Vec2::new(4.0, 1.0)),
                CornerRadius::same(5),
                p.accent_soft,
            );
            let bar = Rect::from_min_size(
                rect.min + Vec2::new(4.0, 4.0),
                Vec2::new(2.0, rect.height() - 8.0),
            );
            ui.painter().rect_filled(bar, 0.0, p.accent);
        } else if hovered {
            ui.painter().rect_filled(
                rect.shrink2(Vec2::new(4.0, 1.0)),
                CornerRadius::same(5),
                p.button_hover,
            );
        }

        // The silhouettes distinguish files from directories without relying on color.
        let origin = egui::pos2(rect.left() + 12.0, rect.center().y - 8.0);
        let at = |x, y| origin + Vec2::new(x, y);
        if entry.is_dir {
            ui.painter()
                .rect_filled(Rect::from_min_max(at(0., 2.), at(7., 7.)), 1.5, p.accent);
            ui.painter()
                .rect_filled(Rect::from_min_max(at(0., 4.), at(16., 15.)), 2., p.accent);
        } else {
            let pen = Stroke::new(1.2, p.text_muted);
            ui.painter().add(egui::Shape::closed_line(
                vec![
                    at(2.5, 0.5),
                    at(9.5, 0.5),
                    at(13.5, 4.5),
                    at(13.5, 15.5),
                    at(2.5, 15.5),
                ],
                pen,
            ));
            ui.painter()
                .line_segment([at(5.5, 7.5), at(10.5, 7.5)], pen);
            ui.painter()
                .line_segment([at(5.5, 10.5), at(9.5, 10.5)], pen);
        }

        let more_rect = Rect::from_center_size(
            egui::pos2(rect.right() - 19.0, rect.center().y),
            Vec2::new(26.0, 22.0),
        );
        let more_resp = ui.interact(
            more_rect,
            ui.id().with(("file_more", entry.name)),
            Sense::click(),
        );
        let reserve_right = if hovered || is_selected { 34.0 } else { 58.0 };
        let name_max = (rect.width() - 44.0 - reserve_right).max(20.0);
        let name_font = font_ui(12.4);
        let shown = truncate_to_width(ui, entry.name, name_font.clone(), name_max);
        let name_color = if entry.is_hidden() {
            p.text_muted
        } else {
            p.text
        };
        ui.painter().text(
            egui::pos2(rect.left() + 36.0, rect.center().y),
            Align2::LEFT_CENTER,
            shown,
            name_font,
            name_color,
        );
        if hovered || is_selected {
            if more_resp.hovered() {
                ui.painter()
                    .rect_filled(more_rect, CornerRadius::same(4), p.button_hover);
            }
            ui.painter().text(
                more_rect.center(),
                Align2::CENTER_CENTER,
                "⋯",
                font_bold(14.0),
                p.text_muted,
            );
        } else {
            let info = if entry.is_dir {
                "目录".to_string()
            } else {
                format_size(entry.size)
            };
            ui.painter().text(
                egui::pos2(rect.right() - 10.0, rect.center().y),
                Align2::RIGHT_CENTER,
                info,
                font_ui(10.6),
                p.text_faint,
            );
        }
        if more_resp.clicked() {
            self.open_menu(
                MenuTarget::FileRow {
                    host_id: host_id.to_string(),
                    path: path.clone(),
                },
                [more_rect.left(), more_rect.bottom() + 2.0],
            );
            return rect;
        }

        if resp.secondary_clicked() {
            // Right-clicking an unselected row selects it first, then opens its menu.
            if let Some(ws) = self.runtime.workspace_mut(host_id) {
                if ws.file_dir == dir {
                    ws.selected_file = Some(path.clone());
                }
            }
            let pos = ui
                .ctx()
                .input(|i| i.pointer.interact_pos())
                .map(|pos| [pos.x, pos.y])
                .unwrap_or([rect.left() + 24.0, rect.center().y]);
            self.open_menu(
                MenuTarget::FileRow {
                    host_id: host_id.to_string(),
                    path: path.clone(),
                },
                pos,
            );
            return rect;
        }
        if resp.double_clicked() {
            if entry.is_dir {
                if let Some(ws) = self.runtime.workspace_mut(host_id) {
                    ws.file_dir = path.clone();
                    ws.selected_file = None;
                    ws.file_scroll_y = 0.0;
                }
            } else {
                self.open_preview_dialog(host_id.to_string(), path.clone());
            }
        } else if resp.clicked() {
            if let Some(ws) = self.runtime.workspace_mut(host_id) {
                if ws.file_dir == dir {
                    ws.selected_file = Some(path.clone());
                }
            }
        }
        if resp.hovered() {
            let tip = if entry.is_dir {
                format!(
                    "{}\n目录 · 修改于 {}（演示数据）\n双击打开 · 右键更多",
                    path, entry.modified
                )
            } else {
                format!(
                    "{}\n{} · 修改于 {}（演示数据）\n双击只读预览 · 右键更多",
                    path,
                    format_size(entry.size),
                    entry.modified
                )
            };
            let _ = resp.clone().on_hover_text(tip);
        }
        rect
    }
}
