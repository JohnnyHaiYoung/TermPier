//! SSH module UI: three-column demo workspace, dividers, drawers, configuration page.

use super::widgets::*;
use super::TermPierApp;
use crate::config::display_host_address;
use crate::demo;
use crate::layout::{self, Side};
use crate::menu::MenuTarget;
use crate::model::*;
use crate::theme::*;
use egui::{
    Align, Color32, CornerRadius, CursorIcon, Id, Layout, Pos2, Rect, RichText, ScrollArea, Sense,
    Stroke, Ui, UiBuilder, Vec2,
};

impl TermPierApp {
    pub(super) fn ssh_main(&mut self, ui: &mut Ui, p: &Palette) {
        let workspace_host = self.active_host.clone().filter(|h| {
            self.runtime.workspace(h).is_some() && (self.demo || self.real_ssh.contains(h))
        });
        if let Some(host_id) = workspace_host {
            self.ssh_workspace(ui, p, &host_id);
        } else {
            self.ssh_config_page(ui, p);
        }
    }

    pub(super) fn toggle_focus(&mut self, host_id: &str) {
        if self.focus_hosts.contains(host_id) {
            self.focus_hosts.remove(host_id);
        } else {
            self.focus_hosts.insert(host_id.to_string());
        }
        self.open_drawer = None;
        self.close_menu();
    }

    /// Toolbar sidebar button. In focus mode it leaves focus first and then
    /// ensures the requested side is shown. In narrow mode it opens a temporary
    /// drawer without rewriting the user's manual visibility preference.
    pub(super) fn on_sidebar_button(&mut self, side: Side, ctx: &egui::Context) {
        let Some(host) = self.active_workspace_host().map(str::to_string) else {
            return;
        };
        let mut prefs = self.layout_for(&host);
        let focus = self.focus_hosts.contains(&host);
        if focus {
            self.focus_hosts.remove(&host);
            self.open_drawer = None;
            match side {
                Side::Left => prefs.left_visible = true,
                Side::Right => prefs.right_visible = true,
            }
            self.set_layout_in_memory(&host, prefs);
            self.persist_layout(&host);
            let plan = layout::compute_layout(
                self.last_content_width,
                prefs,
                false,
                self.terminal_min_width,
            );
            let adaptive = match side {
                Side::Left => plan.left_adaptive_hidden,
                Side::Right => plan.right_adaptive_hidden,
            };
            if adaptive {
                self.open_drawer = Some(side);
            }
            self.pending_focus_terminal = true;
            let _ = ctx;
            return;
        }
        let plan = layout::compute_layout(
            self.last_content_width,
            prefs,
            false,
            self.terminal_min_width,
        );
        let inline = match side {
            Side::Left => plan.left_inline,
            Side::Right => plan.right_inline,
        };
        let pref_visible = match side {
            Side::Left => prefs.left_visible,
            Side::Right => prefs.right_visible,
        };
        let adaptive_hidden = match side {
            Side::Left => plan.left_adaptive_hidden,
            Side::Right => plan.right_adaptive_hidden,
        };
        if inline {
            match side {
                Side::Left => prefs.left_visible = false,
                Side::Right => prefs.right_visible = false,
            }
            self.set_layout_in_memory(&host, prefs);
            self.persist_layout(&host);
            if self.open_drawer == Some(side) {
                self.open_drawer = None;
            }
        } else if adaptive_hidden {
            if self.open_drawer == Some(side) {
                self.open_drawer = None;
            } else {
                self.open_drawer = Some(side);
            }
        } else if !pref_visible {
            match side {
                Side::Left => prefs.left_visible = true,
                Side::Right => prefs.right_visible = true,
            }
            self.set_layout_in_memory(&host, prefs);
            self.persist_layout(&host);
            let new_plan = layout::compute_layout(
                self.last_content_width,
                prefs,
                false,
                self.terminal_min_width,
            );
            let new_adaptive = match side {
                Side::Left => new_plan.left_adaptive_hidden,
                Side::Right => new_plan.right_adaptive_hidden,
            };
            self.open_drawer = if new_adaptive {
                Some(side)
            } else if self.open_drawer == Some(side) {
                None
            } else {
                self.open_drawer
            };
        }
        self.pending_focus_terminal = true;
    }

    fn ssh_workspace(&mut self, ui: &mut Ui, p: &Palette, host_id: &str) {
        let area = ui.max_rect();
        let width = area.width();
        self.last_content_width = width;
        let prefs = self.layout_for(host_id);
        let focus = self.focus_hosts.contains(host_id);
        let plan = layout::compute_layout(width, prefs, focus, self.terminal_min_width);

        if let Some(side) = self.open_drawer {
            let still_possible = !plan.focus
                && match side {
                    Side::Left => plan.left_adaptive_hidden,
                    Side::Right => plan.right_adaptive_hidden,
                };
            if !still_possible {
                self.open_drawer = None;
            }
        }

        let (left_rect, term_rect, right_rect, left_div, right_div) =
            layout::inline_rects(area, &plan);
        let monitor_panel_visible = right_rect.is_some() || self.open_drawer == Some(Side::Right);
        self.real_monitor_sync_visibility(Some(host_id), monitor_panel_visible, self.system_tab);

        if let Some(rect) = left_rect {
            ui.scope_builder(
                UiBuilder::new()
                    .max_rect(rect)
                    .layout(Layout::top_down(Align::Min)),
                |ui| {
                    ui.set_clip_rect(rect);
                    self.files_panel(ui, p, host_id);
                },
            );
        }
        {
            let rect = term_rect;
            ui.scope_builder(
                UiBuilder::new()
                    .max_rect(rect)
                    .layout(Layout::top_down(Align::Min)),
                |ui| {
                    ui.set_clip_rect(rect);
                    self.terminal_panel(ui, p, host_id);
                },
            );
        }
        if let Some(rect) = right_rect {
            ui.scope_builder(
                UiBuilder::new()
                    .max_rect(rect)
                    .layout(Layout::top_down(Align::Min)),
                |ui| {
                    ui.set_clip_rect(rect);
                    self.system_panel(ui, p, host_id);
                },
            );
        }

        // Inline divider drag handles overlay the panel boundaries.
        if let Some(rect) = left_div {
            self.divider_ui(ui, p, host_id, Side::Left, rect, &plan, prefs);
        }
        if let Some(rect) = right_div {
            self.divider_ui(ui, p, host_id, Side::Right, rect, &plan, prefs);
        }

        // Persist once drag ends; cancel state if the divider is no longer shown.
        if self.divider_drag.is_some() {
            let released = ui.ctx().input(|i| i.pointer.any_released());
            let drag_valid = match self.divider_drag.as_ref().map(|d| d.side) {
                Some(Side::Left) => plan.left_inline,
                Some(Side::Right) => plan.right_inline,
                None => false,
            };
            if released || !drag_valid {
                self.persist_layout(host_id);
                self.divider_drag = None;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn divider_ui(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        host_id: &str,
        side: Side,
        rect: Rect,
        plan: &layout::LayoutPlan,
        prefs: LayoutPrefs,
    ) {
        let id = Id::new((
            "tp_divider",
            host_id,
            match side {
                Side::Left => "left",
                Side::Right => "right",
            },
        ));
        let response = ui.interact(rect, id, Sense::click_and_drag());
        let dragging = self
            .divider_drag
            .as_ref()
            .map(|d| d.side == side)
            .unwrap_or(false);
        if response.hovered() || dragging {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
        }
        if response.double_clicked() {
            let mut updated = prefs;
            let value = layout::default_width(side);
            match side {
                Side::Left => updated.left_width = value,
                Side::Right => updated.right_width = value,
            }
            self.set_layout_in_memory(host_id, updated);
            self.persist_layout(host_id);
            self.divider_drag = None;
            self.set_notice(
                super::NoticeKind::Success,
                format!(
                    "已双击恢复{}面板默认宽度 {:.0}（仅此主机）。",
                    side.label(),
                    value
                ),
            );
            return;
        }
        if response.drag_started() {
            let pointer_x = ui
                .ctx()
                .input(|i| i.pointer.interact_pos())
                .map(|pos| pos.x)
                .unwrap_or(rect.center().x);
            let start_width = match side {
                Side::Left => prefs.left_width,
                Side::Right => prefs.right_width,
            };
            self.divider_drag = Some(super::DividerDrag {
                side,
                start_width,
                start_pointer_x: pointer_x,
            });
        }
        if response.dragged() {
            let drag_info = self
                .divider_drag
                .as_ref()
                .filter(|d| d.side == side)
                .map(|d| (d.start_width, d.start_pointer_x));
            if let Some((start_width, start_pointer_x)) = drag_info {
                let pointer_x = ui
                    .ctx()
                    .input(|i| i.pointer.interact_pos())
                    .map(|pos| pos.x)
                    .unwrap_or(start_pointer_x);
                let delta = pointer_x - start_pointer_x;
                let new_width = layout::dragged_width(
                    side,
                    plan,
                    prefs,
                    start_width,
                    delta,
                    self.last_content_width,
                    self.terminal_min_width,
                );
                let mut updated = prefs;
                match side {
                    Side::Left => updated.left_width = new_width,
                    Side::Right => updated.right_width = new_width,
                }
                self.set_layout_in_memory(host_id, updated);
                ui.ctx().request_repaint();
            }
        }
        if response.hovered() || dragging {
            let line = Rect::from_center_size(rect.center(), Vec2::new(2.0, rect.height()));
            ui.painter().rect_filled(line, 0.0, p.accent);
        }
    }

    // ------------------------------------------------------------- drawer overlay

    pub(super) fn show_drawer_overlay(&mut self, ctx: &egui::Context, p: &Palette) {
        let Some(side) = self.open_drawer else {
            return;
        };
        let Some(host) = self.active_workspace_host().map(str::to_string) else {
            self.open_drawer = None;
            return;
        };
        let prefs = self.layout_for(&host);
        let screen = ctx.screen_rect();
        let content = Rect::from_min_max(
            Pos2::new(screen.left(), screen.top() + 48.0),
            Pos2::new(screen.right(), screen.bottom() - 28.0),
        );
        if content.width() <= 0.0 || content.height() <= 0.0 {
            return;
        }
        let plan = layout::compute_layout(
            content.width(),
            prefs,
            self.focus_hosts.contains(&host),
            self.terminal_min_width,
        );
        let available = match side {
            Side::Left => plan.left_adaptive_hidden,
            Side::Right => plan.right_adaptive_hidden,
        };
        if !available {
            self.open_drawer = None;
            return;
        }
        let width = layout::drawer_width(side, content.width(), prefs);
        let drawer_rect = match side {
            Side::Left => Rect::from_min_max(
                content.min,
                Pos2::new(content.left() + width, content.bottom()),
            ),
            Side::Right => Rect::from_min_max(
                Pos2::new(content.right() - width, content.top()),
                content.max,
            ),
        };

        let scrim_color = if p.dark {
            Color32::from_black_alpha(110)
        } else {
            Color32::from_black_alpha(70)
        };
        let backdrop = egui::Area::new(Id::new("tp_drawer_backdrop"))
            .order(egui::Order::Middle)
            .fixed_pos(content.min)
            .interactable(true)
            .show(ctx, |ui| {
                let (rect, resp) = ui.allocate_exact_size(content.size(), Sense::click());
                ui.painter().rect_filled(rect, 0.0, scrim_color);
                resp
            })
            .inner;
        if backdrop.clicked() {
            let pointer = ctx.input(|i| i.pointer.interact_pos());
            if pointer
                .map(|pos| !drawer_rect.contains(pos))
                .unwrap_or(true)
            {
                self.open_drawer = None;
                return;
            }
        }

        egui::Area::new(Id::new("tp_drawer_panel"))
            .order(egui::Order::Foreground)
            .fixed_pos(drawer_rect.min)
            .movable(false)
            .show(ctx, |ui| {
                ui.painter().rect_filled(drawer_rect, 0.0, p.panel);
                if side == Side::Left {
                    ui.painter().vline(
                        drawer_rect.right() - 0.5,
                        drawer_rect.y_range(),
                        Stroke::new(1.0, p.border_strong),
                    );
                } else {
                    ui.painter().vline(
                        drawer_rect.left() + 0.5,
                        drawer_rect.y_range(),
                        Stroke::new(1.0, p.border_strong),
                    );
                }
                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(drawer_rect)
                        .layout(Layout::top_down(Align::Min)),
                    |ui| {
                        ui.set_clip_rect(drawer_rect);
                        match side {
                            Side::Left => self.files_panel(ui, p, &host),
                            Side::Right => self.system_panel(ui, p, &host),
                        }
                    },
                );
            });
    }

    // ------------------------------------------------------- SSH configuration page

    fn ssh_config_page(&mut self, ui: &mut Ui, p: &Palette) {
        let area = ui.max_rect();
        let sidebar_w = (area.width() * 0.27).clamp(250.0, 320.0);
        let left_rect =
            Rect::from_min_max(area.min, Pos2::new(area.left() + sidebar_w, area.bottom()));
        let right_rect = Rect::from_min_max(Pos2::new(left_rect.right(), area.top()), area.max);

        ui.painter().rect_filled(left_rect, 0.0, p.panel);
        ui.painter().vline(
            left_rect.right() - 0.5,
            left_rect.y_range(),
            Stroke::new(1.0, p.border),
        );

        ui.scope_builder(
            UiBuilder::new()
                .max_rect(left_rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(left_rect);
                self.ssh_config_sidebar(ui, p);
            },
        );

        ui.scope_builder(
            UiBuilder::new()
                .max_rect(right_rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(right_rect);
                let selected = self
                    .selected_ssh_host
                    .clone()
                    .and_then(|id| self.config.host(&id).cloned());
                match selected {
                    Some(host) => self.ssh_host_card(ui, p, &host),
                    None => self.ssh_onboarding(ui, p),
                }
            },
        );
    }

    fn ssh_config_sidebar(&mut self, ui: &mut Ui, p: &Palette) {
        let rect = ui.max_rect();
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.label(
                RichText::new("SSH 主机")
                    .font(font_bold(14.0))
                    .color(p.text),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(10.0);
                let more = more_button(ui, p);
                if more.clicked() {
                    self.open_menu(
                        MenuTarget::TreeBlank {
                            kind: GroupKind::Ssh,
                        },
                        [more.rect.left(), more.rect.bottom() + 2.0],
                    );
                }
            });
        });
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.label(
                RichText::new("连接与分组 · 本机配置，不自动连接")
                    .font(font_ui(11.0))
                    .color(p.text_muted),
            );
        });
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.add_space(12.0);
            if primary_button(ui, p, "＋ 添加 SSH 主机").clicked() {
                self.open_ssh_host_dialog(None, None);
            }
            if secondary_button(ui, p, "新建分组").clicked() {
                self.open_group_dialog(GroupKind::Ssh, None, None);
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            let width = (ui.available_width() - 10.0).max(60.0);
            ui.add(
                egui::TextEdit::singleline(&mut self.real_ssh.host_search)
                    .hint_text("搜索主机名/地址/用户/标签")
                    .desired_width(width),
            );
        });
        ui.horizontal_wrapped(|ui| {
            ui.add_space(12.0);
            ui.checkbox(&mut self.real_ssh.host_favorites_only, "仅收藏");
            let mut recent = self.settings.hosts_recent_first;
            if ui
                .checkbox(&mut recent, "最近优先")
                .on_hover_text("点击后自动以设置草稿保存并应用；也可在设置中修改")
                .changed()
            {
                let ctx = ui.ctx().clone();
                if self.apply_single_setting_change(&ctx, |snapshot| {
                    snapshot.ssh.hosts_recent_first = recent;
                }) {
                    self.set_notice(
                        super::NoticeKind::Info,
                        if recent {
                            "已保存并应用：主机列表最近优先。"
                        } else {
                            "已保存并应用：主机列表恢复默认排序。"
                        },
                    );
                }
            }
            ui.add(
                egui::TextEdit::singleline(&mut self.real_ssh.host_tag_filter)
                    .hint_text("标签筛选")
                    .desired_width(74.0),
            );
        });
        ui.horizontal_wrapped(|ui| {
            ui.add_space(12.0);
            if secondary_button(ui, p, "导入 SSH 配置…").clicked() {
                self.real_ssh_open_import();
            }
            if secondary_button(ui, p, "导出安全配置…").clicked() {
                self.real_ssh_open_export();
            }
        });
        ui.add_space(8.0);
        let line_rect = Rect::from_min_max(
            Pos2::new(rect.left(), ui.cursor().top()),
            Pos2::new(rect.right(), ui.cursor().top() + 1.0),
        );
        ui.painter().rect_filled(line_rect, 0.0, p.border);
        ui.add_space(4.0);

        // Scrollable tree with a blank area below for blank-space context menu.
        let remaining_h = (rect.bottom() - ui.cursor().top()).max(80.0);
        let mut blank_secondary: Option<[f32; 2]> = None;
        let scroll = ScrollArea::vertical()
            .id_salt("tp_ssh_config_tree_scroll")
            .auto_shrink([false, false])
            .max_height(remaining_h)
            .show(ui, |ui| {
                ui.add_space(6.0);
                if self.config.ssh_hosts.is_empty()
                    && self.config.groups_of(GroupKind::Ssh).is_empty()
                {
                    ui.add_space(14.0);
                    ui.horizontal(|ui| {
                        ui.add_space(14.0);
                        ui.label(
                            RichText::new("还没有 SSH 配置")
                                .font(font_ui(12.2))
                                .color(p.text_muted),
                        );
                    });
                    ui.horizontal(|ui| {
                        ui.add_space(14.0);
                        ui.label(
                            RichText::new("点击上方按钮新建，不会联网。")
                                .font(font_ui(11.2))
                                .color(p.text_faint),
                        );
                    });
                    ui.add_space(10.0);
                }
                self.ui_ssh_tree(ui, p, "sidebar");
                let (_, blank) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 110.0), Sense::click());
                if blank.secondary_clicked() {
                    blank_secondary = Some([
                        ui.ctx()
                            .input(|i| i.pointer.interact_pos())
                            .map(|pos| pos.x)
                            .unwrap_or(blank.rect.left()),
                        ui.ctx()
                            .input(|i| i.pointer.interact_pos())
                            .map(|pos| pos.y)
                            .unwrap_or(blank.rect.top()),
                    ]);
                }
                if blank.clicked() {
                    self.close_menu();
                }
            });
        let _ = scroll;
        if let Some(pos) = blank_secondary {
            self.open_menu(
                MenuTarget::TreeBlank {
                    kind: GroupKind::Ssh,
                },
                pos,
            );
        }
    }

    fn ssh_onboarding(&mut self, ui: &mut Ui, p: &Palette) {
        let area = ui.max_rect();
        let content_w = (area.width() - 72.0).clamp(320.0, 760.0);
        let x = area.left() + ((area.width() - content_w) * 0.5).max(28.0);
        let top = area.top() + (area.height() * 0.10).clamp(26.0, 96.0);
        let inner = Rect::from_min_max(
            Pos2::new(x, top),
            Pos2::new(x + content_w, area.bottom() - 24.0),
        );
        ui.scope_builder(
            UiBuilder::new().max_rect(inner).layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(inner);
                ui.set_width(content_w);
                let _ = chip(ui, p, "B01 · 桌面与工作区", p.accent_text, p.accent_soft);
                ui.add_space(14.0);
                ui.label(RichText::new("连接你的第一台服务器").font(font_bold(29.0)).color(p.text));
                ui.add_space(8.0);
                ui.add(
                    egui::Label::new(
                        RichText::new("TermPier 把终端、文件和系统信息按服务器组织在同一个工作区。正常模式不会预置任何主机、分组或数据库连接，也不会在启动时访问网络。")
                            .font(font_ui(13.8))
                            .color(p.text_muted),
                    )
                    .wrap_mode(egui::TextWrapMode::Wrap),
                );
                ui.add_space(18.0);
                ui.horizontal(|ui| {
                    if primary_button(ui, p, "＋ 添加 SSH 主机").clicked() {
                        self.open_ssh_host_dialog(None, None);
                    }
                    if secondary_button(ui, p, "新建分组").clicked() {
                        self.open_group_dialog(GroupKind::Ssh, None, None);
                    }
                });
                ui.add_space(22.0);

                // Batch note card.
                egui::Frame::new()
                    .fill(p.surface)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(egui::Margin::same(18))
                    .show(ui, |ui| {
                        ui.set_width((content_w - 40.0).max(240.0));
                        ui.horizontal(|ui| {
                            let (dot, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                            ui.painter().circle_filled(dot.center(), 4.0, p.warn);
                            ui.label(RichText::new("本批次尚未接入真实 SSH 连接").font(font_bold(13.2)).color(p.text));
                        });
                        ui.add_space(4.0);
                        ui.add(
                            egui::Label::new(
                                RichText::new("保存的主机配置与分组会持久化到本机 SQLite。连接动作会明确提示将在 B02 接入，B01 不接收凭据、不发起网络请求。")
                                    .font(font_ui(12.4))
                                    .color(p.text_muted),
                            )
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("想预览三栏工作区？").font(font_ui(12.4)).color(p.text));
                            egui::Frame::new()
                                .fill(p.terminal_bg)
                                .corner_radius(CornerRadius::same(5))
                                .inner_margin(egui::Margin::symmetric(8, 3))
                                .show(ui, |ui| {
                                    ui.add(
                                        egui::Label::new(RichText::new("cargo run --locked -- --demo").font(font_mono(12.0)).color(p.terminal_text))
                                            .wrap_mode(egui::TextWrapMode::Extend),
                                    );
                                });
                        });
                        ui.add_space(4.0);
                        ui.add(
                            egui::Label::new(
                                RichText::new("演示模式使用独立配置目录，提供两台虚构主机与本地模拟终端；所有身份、文件、指标和输出均为明确的演示数据，不联网。")
                                    .font(font_ui(11.8))
                                    .color(p.text_faint),
                            )
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                    });
                ui.add_space(20.0);

                // Feature columns (honest about what is live in B01).
                ui.columns(3, |cols| {
                    let items = [
                        ("远程文件", "B04 接入真实 SFTP；演示模式提供只读样例文件。"),
                        ("终端", "B02 接入真实 SSH 与 PTY；B01 测试工作区与页签归属。"),
                        ("系统信息", "B05 接入真实采样；演示模式显示模拟指标。"),
                    ];
                    for (i, (title, desc)) in items.iter().enumerate() {
                        let ui = &mut cols[i];
                        egui::Frame::new()
                            .fill(p.panel)
                            .stroke(Stroke::new(1.0, p.border))
                            .corner_radius(CornerRadius::same(10))
                            .inner_margin(egui::Margin::same(12))
                            .show(ui, |ui| {
                                ui.set_min_height(76.0);
                                ui.label(RichText::new(*title).font(font_bold(12.5)).color(p.text));
                                ui.add_space(3.0);
                                ui.add(
                                    egui::Label::new(RichText::new(*desc).font(font_ui(11.2)).color(p.text_muted))
                                        .wrap_mode(egui::TextWrapMode::Wrap),
                                );
                            });
                    }
                });
            },
        );
    }

    fn ssh_host_card(&mut self, ui: &mut Ui, p: &Palette, host: &SshHostConfig) {
        let area = ui.max_rect();
        let width = (area.width() - 72.0).clamp(320.0, 720.0);
        let x = area.left() + ((area.width() - width) * 0.5).max(28.0);
        let top = area.top() + 32.0;
        let inner = Rect::from_min_max(
            Pos2::new(x, top),
            Pos2::new(x + width, area.bottom() - 24.0),
        );
        let group_path = host
            .group_id
            .as_deref()
            .map(|id| self.config.group_path(id))
            .unwrap_or_else(|| "未分组".to_string());
        let is_demo_host = self.demo && demo::host_info(&host.id).is_some();
        let real_status = if is_demo_host {
            None
        } else {
            self.real_ssh
                .workspaces
                .get(&host.id)
                .map(|ws| super::real_ssh::status_text(&ws.status))
        };
        ui.scope_builder(
            UiBuilder::new().max_rect(inner).layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(inner);
                ui.set_width(width);
                egui::Frame::new()
                    .fill(p.panel)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(CornerRadius::same(14))
                    .inner_margin(egui::Margin::same(24))
                    .show(ui, |ui| {
                        ui.set_width((width - 48.0).max(240.0));
                        ui.horizontal(|ui| {
                            paint_round_icon(ui, ui.cursor().min + Vec2::new(22.0, 22.0), 22.0, p, "S");
                            ui.add_space(40.0);
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(&host.name).font(font_bold(22.0)).color(p.text));
                                    env_chip(ui, p, host.env);
                                    chip(ui, p, "未连接", p.warn, p.warn_soft);
                                });
                                ui.add_space(2.0);
                                ui.label(
                                    RichText::new(format!(
                                "{}@{}:{}",
                                host.username,
                                display_host_address(&host.address),
                                host.port
                            ))
                                        .font(font_mono(13.0))
                                        .color(p.text_muted),
                                );
                            });
                        });
                        ui.add_space(18.0);
                        egui::Grid::new("tp_host_card_grid")
                            .num_columns(2)
                            .spacing(Vec2::new(18.0, 9.0))
                            .show(ui, |ui| {
                                ui.label(RichText::new("分组").font(font_ui(12.2)).color(p.text_muted));
                                ui.label(RichText::new(group_path.clone()).font(font_ui(12.8)).color(p.text));
                                ui.end_row();
                                ui.label(RichText::new("环境标记").font(font_ui(12.2)).color(p.text_muted));
                                ui.horizontal(|ui| {
                                    env_chip(ui, p, host.env);
                                    ui.label(RichText::new("环境保存在连接本身，移动分组不会改变").font(font_ui(11.6)).color(p.text_faint));
                                });
                                ui.end_row();
                                ui.label(RichText::new("连接状态").font(font_ui(12.2)).color(p.text_muted));
                                ui.label(
                                    RichText::new(if is_demo_host {
                                        "演示配置已保存 · 此页不建立网络连接".to_string()
                                    } else if let Some(status) = real_status.clone() {
                                        status
                                    } else {
                                        "未连接 · 点击「连接…」登录真实 SSH".to_string()
                                    })
                                    .font(font_ui(12.8))
                                    .color(p.text),
                                );
                                ui.end_row();
                                ui.label(RichText::new("凭据").font(font_ui(12.2)).color(p.text_muted));
                                ui.label(
                                    RichText::new(if is_demo_host {
                                        "演示配置不含凭据；不会请求口令"
                                    } else {
                                        "口令仅在内存中用于本次认证，不写入配置、日志或证据；密钥/Agent 在 B03 接入"
                                    })
                                        .font(font_ui(12.8))
                                        .color(p.text),
                                );
                                ui.end_row();
                            });
                        ui.add_space(14.0);
                        egui::Frame::new()
                            .fill(p.surface)
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(egui::Margin::same(12))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(if is_demo_host {
                                            "演示配置不会发起网络连接。"
                                        } else {
                                            "点击「连接…」会建立到该主机的真实 SSH 连接：先确认主机密钥（SHA256），再使用本窗口输入的口令认证；口令不保存。连接后复制终端复用同一条已认证连接，不会二次登录。"
                                        })
                                            .font(font_ui(12.0))
                                            .color(p.text_muted),
                                    )
                                    .wrap_mode(egui::TextWrapMode::Wrap),
                                );
                            });
                        ui.add_space(16.0);
                        ui.horizontal(|ui| {
                            if primary_button(ui, p, if is_demo_host { "演示配置" } else { "连接…" }).clicked() {
                                if is_demo_host {
                                    self.set_notice(
                                        super::NoticeKind::Info,
                                        "这是演示用主机配置，不发起真实连接；使用 --demo 的演示工作区查看模拟终端。",
                                    );
                                } else {
                                    self.real_ssh_begin_auth_for_config(host);
                                }
                            }
                            if secondary_button(ui, p, "编辑配置").clicked() {
                                self.open_ssh_host_dialog(Some(host.id.clone()), host.group_id.clone());
                            }
                            if secondary_button(ui, p, "移至分组…").clicked() {
                                self.open_move_ssh_host_dialog(host.id.clone());
                            }
                        });
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            if secondary_button(ui, p, if host.favorite { "★ 已收藏" } else { "☆ 收藏" }).clicked() {
                                self.real_ssh_toggle_favorite(&host.id);
                            }
                            if secondary_button(ui, p, "编辑标签…").clicked() {
                                self.real_ssh_open_tag_editor(&host.id);
                            }
                            if host.credential_ref.is_some()
                                && secondary_button(ui, p, "忘记已保存凭据").clicked()
                            {
                                self.real_ssh_forget_credential(&host.id);
                            }
                        });
                        let tag_names = self.config.host_tag_names(host);
                        if !tag_names.is_empty() {
                            ui.label(
                                RichText::new(format!("标签：{}", tag_names.join(" · ")))
                                    .font(font_ui(11.6))
                                    .color(p.text_muted),
                            );
                        }
                        if host.credential_ref.is_some() {
                            ui.label(
                                RichText::new("系统凭据库中保存了该主机的凭据引用（配置不包含凭据内容）。")
                                    .font(font_ui(11.4))
                                    .color(p.text_faint),
                            );
                        }
                    });
            },
        );
    }
}
