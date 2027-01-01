//! SSH module UI: three-column demo workspace, dividers, drawers, configuration page.

use super::icons::{paint_icon, UiIcon, ICON_STROKE};
use super::real_ssh::{HostGroupFilter, HostStatusFilter};
use super::widgets::*;
use super::TermPierApp;
use crate::config::display_host_address;
use crate::layout::{self, Side};
use crate::menu::MenuTarget;
use crate::model::*;
use crate::theme::*;
use egui::{
    pos2, Align, Align2, Color32, CornerRadius, CursorIcon, Id, Layout, Pos2, Rect, RichText,
    ScrollArea, Sense, Stroke, Ui, UiBuilder, Vec2,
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
            Pos2::new(screen.left(), screen.top() + 56.0),
            Pos2::new(screen.right(), screen.bottom() - 31.0),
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
        let sidebar_w = (area.width() * 0.16).clamp(184.0, 266.0);
        let left_rect =
            Rect::from_min_max(area.min, Pos2::new(area.left() + sidebar_w, area.bottom()));
        let right_rect = Rect::from_min_max(Pos2::new(left_rect.right(), area.top()), area.max);
        ui.painter().rect_filled(left_rect, 0.0, p.bg);
        ui.painter().rect_filled(right_rect, 0.0, p.panel);
        ui.painter().vline(
            left_rect.right() - 0.5,
            left_rect.y_range(),
            Stroke::new(1.0, p.line),
        );
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(left_rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(left_rect);
                self.ssh_config_group_nav(ui, p);
            },
        );
        let footer_h = 36.0;
        let body_rect = Rect::from_min_max(
            right_rect.min,
            Pos2::new(
                right_rect.right(),
                (right_rect.bottom() - footer_h).max(right_rect.top()),
            ),
        );
        let footer_rect = Rect::from_min_max(
            Pos2::new(right_rect.left(), body_rect.bottom()),
            right_rect.max,
        );
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(body_rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(body_rect);
                self.ssh_config_overview(ui, p);
            },
        );
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(footer_rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(footer_rect);
                self.ssh_config_footer(ui, p);
            },
        );
    }

    /// H5 srv-side: fixed 全部服务器/未分组 choices, every real group as a
    /// flat indented choice (no collapse arrows/tree), and a real tag filter
    /// section. Whole-row clicks change the filter; group More/right-click
    /// retains the existing Group management menu.
    fn ssh_config_group_nav(&mut self, ui: &mut Ui, p: &Palette) {
        let rect = ui.max_rect();
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            ui.label(RichText::new("分组").font(font_bold(12.0)).color(p.faint));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(4.0);
                if ic_button(ui, p, UiIcon::Plus, "新建分组", false).clicked() {
                    self.open_group_dialog(GroupKind::Ssh, None, None);
                }
            });
        });
        ui.add_space(2.0);
        let stale_group = match &self.real_ssh.host_group_filter {
            HostGroupFilter::Group(id) => !self
                .config
                .groups_of(GroupKind::Ssh)
                .iter()
                .any(|group| &group.id == id),
            _ => false,
        };
        if stale_group {
            self.real_ssh.host_group_filter = HostGroupFilter::All;
        }
        let total = self.config.ssh_hosts.len();
        let ungrouped = self
            .config
            .ssh_hosts
            .iter()
            .filter(|host| host.group_id.is_none())
            .count();
        let remaining_h = (rect.bottom() - ui.cursor().top()).max(80.0);
        ScrollArea::vertical()
            .id_salt("tp_ssh_overview_group_scroll")
            .auto_shrink([false, false])
            .max_height(remaining_h)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                self.ssh_sidebar_choice(
                    ui,
                    p,
                    "全部服务器",
                    total,
                    UiIcon::Server,
                    0.0,
                    HostGroupFilter::All,
                    "all",
                    None,
                );
                self.ssh_sidebar_choice(
                    ui,
                    p,
                    "未分组",
                    ungrouped,
                    UiIcon::Inbox,
                    0.0,
                    HostGroupFilter::Ungrouped,
                    "ungrouped",
                    None,
                );
                self.ssh_config_group_level(ui, p, None, 0);
                ui.add_space(14.0);
                let line_y = ui.cursor().top() + 6.0;
                let full = ui.max_rect();
                ui.painter().hline(
                    (full.left() + 10.0)..=(full.right() - 10.0),
                    line_y,
                    Stroke::new(1.0, p.line),
                );
                ui.add_space(13.0);
                let tag_active = !self.real_ssh.host_tag_filter.trim().is_empty();
                ui.horizontal(|ui| {
                    ui.add_space(10.0);
                    ui.label(RichText::new("标签").font(font_bold(12.0)).color(p.faint));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add_space(6.0);
                        if tag_active && mini_button(ui, p, "清除").clicked() {
                            self.real_ssh.host_tag_filter.clear();
                            self.real_ssh.ssh_host_menu = None;
                        }
                    });
                });
                ui.add_space(2.0);
                let tags = self.config.tags.clone();
                for tag in tags {
                    let count = self
                        .config
                        .ssh_hosts
                        .iter()
                        .filter(|host| host.tags.iter().any(|id| id == &tag.id))
                        .count();
                    self.ssh_tag_filter_choice(ui, p, &tag, count);
                }
                ui.add_space(8.0);
                let blank =
                    ui.allocate_response(Vec2::new(ui.available_width(), 80.0), Sense::click());
                if blank.secondary_clicked() {
                    let pos = blank
                        .interact_pointer_pos()
                        .map(|pos| [pos.x, pos.y])
                        .unwrap_or([blank.rect.left(), blank.rect.center().y]);
                    self.real_ssh.ssh_host_menu = None;
                    self.open_menu(
                        MenuTarget::TreeBlank {
                            kind: GroupKind::Ssh,
                        },
                        pos,
                    );
                } else if blank.clicked() {
                    self.close_menu();
                }
            });
    }

    #[allow(clippy::too_many_arguments)]
    fn ssh_sidebar_choice(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        label: &str,
        count: usize,
        icon: UiIcon,
        indent: f32,
        filter: HostGroupFilter,
        key: &str,
        group_id: Option<&str>,
    ) {
        let width = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 36.0), Sense::hover());
        let active = self.real_ssh.host_group_filter == filter;
        let bg = rect.shrink2(Vec2::new(10.0, 1.0));
        let more_rect = group_id.map(|_| {
            Rect::from_center_size(pos2(bg.right() - 12.0, rect.center().y), Vec2::splat(24.0))
        });
        let main_rect = if let Some(more) = more_rect {
            Rect::from_min_max(bg.min, Pos2::new(more.left() - 2.0, bg.bottom()))
        } else {
            bg
        };
        let id_kind = if group_id.is_some() {
            "tp_ssh_group_filter_entry"
        } else {
            "tp_ssh_group_filter_choice"
        };
        let main_resp = ui.interact(
            main_rect,
            Id::new((id_kind, "sidebar", key)),
            Sense::click(),
        );
        let more_resp = more_rect.map(|rect| {
            ui.interact(
                rect,
                Id::new(("tp_ssh_group_more", "sidebar", group_id.unwrap_or_default())),
                Sense::click(),
            )
        });
        let hovered = main_resp.hovered() || more_resp.as_ref().is_some_and(|r| r.hovered());
        if active {
            ui.painter()
                .rect_filled(bg, CornerRadius::same(6), p.selected);
        } else if hovered {
            ui.painter().rect_filled(bg, CornerRadius::same(6), p.hover);
        }
        let x0 = bg.left() + indent + 11.0;
        let icon_rect = Rect::from_center_size(pos2(x0 + 8.0, rect.center().y), Vec2::splat(16.0));
        paint_icon(
            ui.painter(),
            icon_rect,
            icon,
            if active { p.blue } else { p.faint },
            ICON_STROKE,
        );
        let name_x = x0 + 16.0 + 10.0;
        let count_text = count.to_string();
        let count_font = font_ui(12.0);
        let count_w = text_width(ui, &count_text, count_font.clone());
        let count_right = if more_rect.is_some() {
            bg.right() - 34.0
        } else {
            bg.right() - 11.0
        };
        let name_max = (count_right - count_w - name_x - 8.0).max(20.0);
        let name = truncate_to_width(
            ui,
            label,
            if active {
                font_bold(13.0)
            } else {
                font_ui(13.0)
            },
            name_max,
        );
        ui.painter().text(
            pos2(name_x, rect.center().y),
            Align2::LEFT_CENTER,
            name,
            if active {
                font_bold(13.0)
            } else {
                font_ui(13.0)
            },
            if active { p.blue } else { p.text },
        );
        ui.painter().text(
            pos2(count_right, rect.center().y),
            Align2::RIGHT_CENTER,
            count_text,
            count_font,
            if active { p.blue } else { p.muted },
        );
        record_rect(ui, format!("ssh.group.choice:{key}"), bg);
        main_resp.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, active, label)
        });
        if let (Some(more), Some(more_resp)) = (more_rect, more_resp) {
            record_rect(
                ui,
                format!("ssh.group.more:{}", group_id.unwrap_or_default()),
                more,
            );
            if more_resp.hovered() {
                ui.painter()
                    .rect_filled(more, CornerRadius::same(5), p.hover);
            }
            if active || hovered {
                let glyph_rect = Rect::from_center_size(more.center(), Vec2::splat(16.0));
                paint_icon(
                    ui.painter(),
                    glyph_rect,
                    UiIcon::More,
                    if active { p.blue } else { p.muted },
                    ICON_STROKE,
                );
            }
            let more_resp = more_resp.on_hover_text("分组操作");
            more_resp.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "分组操作")
            });
            if more_resp.clicked() {
                if let Some(group_id) = group_id {
                    if self.config.group(group_id).is_some() {
                        self.real_ssh.ssh_host_menu = None;
                        self.open_menu(
                            MenuTarget::Group {
                                kind: GroupKind::Ssh,
                                id: group_id.to_string(),
                            },
                            [more.left(), more.bottom() + 2.0],
                        );
                    }
                }
                return;
            }
        }
        if group_id.is_some() && main_resp.secondary_clicked() {
            if let Some(group_id) = group_id {
                if self.config.group(group_id).is_some() {
                    let pos = main_resp
                        .interact_pointer_pos()
                        .map(|pos| [pos.x, pos.y])
                        .unwrap_or([main_rect.left(), rect.center().y]);
                    self.real_ssh.ssh_host_menu = None;
                    self.open_menu(
                        MenuTarget::Group {
                            kind: GroupKind::Ssh,
                            id: group_id.to_string(),
                        },
                        pos,
                    );
                }
            }
            return;
        }
        if main_resp.clicked() {
            self.real_ssh.host_group_filter = filter;
            self.real_ssh.ssh_host_menu = None;
            self.close_menu();
        }
    }

    fn ssh_config_group_level(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        parent: Option<&str>,
        depth: usize,
    ) {
        let groups: Vec<Group> = self
            .config
            .child_groups(GroupKind::Ssh, parent)
            .into_iter()
            .cloned()
            .collect();
        for group in groups {
            let count = self.config.hosts_in_group(Some(group.id.as_str())).len();
            let filter = HostGroupFilter::Group(group.id.clone());
            self.ssh_sidebar_choice(
                ui,
                p,
                &group.name,
                count,
                UiIcon::Folder,
                depth as f32 * 14.0,
                filter,
                &group.id,
                Some(group.id.as_str()),
            );
            // H5 flat indented children: always recurse; no collapse state.
            self.ssh_config_group_level(ui, p, Some(group.id.as_str()), depth + 1);
        }
    }

    fn ssh_tag_filter_choice(&mut self, ui: &mut Ui, p: &Palette, tag: &Tag, count: usize) {
        let width = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 36.0), Sense::hover());
        let bg = rect.shrink2(Vec2::new(10.0, 1.0));
        let active = !self.real_ssh.host_tag_filter.trim().is_empty()
            && self
                .real_ssh
                .host_tag_filter
                .trim()
                .eq_ignore_ascii_case(tag.name.trim());
        let resp = ui.interact(
            bg,
            Id::new(("tp_ssh_tag_filter", "sidebar", tag.id.as_str())),
            Sense::click(),
        );
        if active {
            ui.painter()
                .rect_filled(bg, CornerRadius::same(6), p.selected);
        } else if resp.hovered() {
            ui.painter().rect_filled(bg, CornerRadius::same(6), p.hover);
        }
        let (fg, _bg_tint) = ssh_tag_colors(&tag.id, p);
        let dot_center = pos2(bg.left() + 19.0, rect.center().y);
        ui.painter().circle_filled(dot_center, 4.0, fg);
        let name_x = bg.left() + 37.0;
        let count_text = count.to_string();
        let count_w = text_width(ui, &count_text, font_ui(12.0));
        let name_max = (bg.right() - 11.0 - count_w - name_x - 8.0).max(20.0);
        let name = truncate_to_width(
            ui,
            &tag.name,
            if active {
                font_bold(13.0)
            } else {
                font_ui(13.0)
            },
            name_max,
        );
        ui.painter().text(
            pos2(name_x, rect.center().y),
            Align2::LEFT_CENTER,
            name,
            if active {
                font_bold(13.0)
            } else {
                font_ui(13.0)
            },
            if active { p.blue } else { p.text },
        );
        ui.painter().text(
            pos2(bg.right() - 11.0, rect.center().y),
            Align2::RIGHT_CENTER,
            count_text,
            font_ui(12.0),
            if active { p.blue } else { p.muted },
        );
        record_rect(ui, format!("ssh.tag.choice:{}", tag.id.as_str()), bg);
        resp.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, active, &tag.name)
        });
        if resp.clicked() {
            if active {
                self.real_ssh.host_tag_filter.clear();
            } else {
                self.real_ssh.host_tag_filter = tag.name.clone();
            }
            self.real_ssh.ssh_host_menu = None;
            self.close_menu();
        }
    }

    fn ssh_config_footer(&mut self, ui: &mut Ui, p: &Palette) {
        let rect = ui.max_rect();
        ui.painter().rect_filled(rect, 0.0, p.strip);
        ui.painter()
            .hline(rect.x_range(), rect.top() + 0.5, Stroke::new(1.0, p.line));
        let total = self.config.ssh_hosts.len();
        let visible = self
            .config
            .ssh_hosts
            .iter()
            .filter(|host| self.ssh_host_visible(host))
            .count();
        ui.painter().text(
            pos2(rect.left() + ssh_screen_pad(ui.ctx()), rect.center().y),
            Align2::LEFT_CENTER,
            format!("显示 {visible} / {total} 台"),
            font_ui(12.0),
            p.faint,
        );
        record_rect(ui, "服务器总览页脚", rect);
    }

    /// H5 server catalog: title row -> toolbar -> 7-column table scroll area.
    /// The footer is rendered as a fixed 36px strip by ssh_config_page.
    fn ssh_config_overview(&mut self, ui: &mut Ui, p: &Palette) {
        self.real_ssh.ssh_overview_geometry = None;
        let area = ui.max_rect();
        let viewport_w = ui.ctx().screen_rect().width();
        let columns = SshOverviewColumns::for_area(area, viewport_w);
        let pad = columns.pad;
        let total = self.config.ssh_hosts.len();
        let connected = self
            .config
            .ssh_hosts
            .iter()
            .filter(|host| self.ssh_host_is_connected(&host.id))
            .count();
        // Title row (min-height 64, pad 16/12 via centered 32px controls).
        ui.horizontal(|ui| {
            ui.set_min_height(64.0);
            ui.add_space(pad);
            ui.label(
                RichText::new("SSH 服务器")
                    .font(font_bold(19.0))
                    .color(p.text),
            );
            ui.add_space(8.0);
            ui.label(
                RichText::new(format!("{total} 台 · {connected} 已连接"))
                    .font(font_ui(12.0))
                    .color(p.faint),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(pad);
                if primary_button_icon(ui, p, UiIcon::Plus, "新建 SSH 连接").clicked() {
                    self.open_ssh_host_dialog(None, None);
                }
                if box_button_icon(ui, p, UiIcon::OpenFolder, "导入 OpenSSH").clicked() {
                    self.real_ssh_open_import();
                }
                if box_button_icon(ui, p, UiIcon::Download, "导出").clicked() {
                    self.real_ssh_open_export();
                }
            });
        });
        // Tools row: search, real status dropdown, favorite star toggle, clear.
        ui.horizontal(|ui| {
            ui.add_space(pad);
            let search_w = ((viewport_w * 0.34).min(420.0)).max(220.0);
            ssh_overview_search_box(ui, p, &mut self.real_ssh.host_search, search_w);
            let mut next_status = self.real_ssh.host_status_filter;
            let selected_text = next_status.label();
            let status_resp = dropdown_with_label(
                ui,
                p,
                "ssh_host_status_filter",
                "全部状态",
                selected_text,
                120.0,
                |ui| {
                    for option in [
                        HostStatusFilter::All,
                        HostStatusFilter::Connected,
                        HostStatusFilter::Disconnected,
                    ] {
                        if ui.selectable_label(next_status == option, option.label()).clicked() {
                            next_status = option;
                            ui.close_menu();
                        }
                    }
                },
            );
            let _ = status_resp.response.on_hover_text(
                "已连接 = 该主机存在真实的 Connected 工作区；连接中、已中断、失败或关闭均归入未连接。",
            );
            self.real_ssh.host_status_filter = next_status;
            let favorite = self.real_ssh.host_favorites_only;
            let star = ic_button(
                ui,
                p,
                if favorite {
                    UiIcon::StarFilled
                } else {
                    UiIcon::Star
                },
                "仅看收藏",
                favorite,
            );
            if star.clicked() {
                self.real_ssh.host_favorites_only = !favorite;
            }
            if self.ssh_host_filter_active() {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_space(pad);
                    if mini_button(ui, p, "清除筛选").clicked() {
                        self.clear_ssh_host_filters();
                    }
                });
            }
        });
        ui.add_space(16.0);
        if total == 0 {
            self.ssh_onboarding(ui, p);
            return;
        }
        let mut hosts: Vec<SshHostConfig> = self
            .config
            .ssh_hosts
            .iter()
            .filter(|host| self.ssh_host_visible(host))
            .cloned()
            .collect();
        crate::host_tools::sort_hosts(&mut hosts, self.settings.hosts_recent_first);
        if hosts.is_empty() {
            ui.add_space(48.0);
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new("没有符合当前筛选条件的主机")
                        .font(font_bold(15.0))
                        .color(p.text),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new("调整筛选，或使用右上角「清除筛选」显示全部主机。")
                        .font(font_ui(12.0))
                        .color(p.muted),
                );
            });
            return;
        }
        // H5 table header strip (36px): shared slots and content insets.
        let (header_slot, _) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), SSH_OVERVIEW_HEADER_HEIGHT),
            Sense::hover(),
        );
        let header_rect = Rect::from_min_max(
            Pos2::new(columns.left, header_slot.top()),
            Pos2::new(
                columns.left + columns.total_width(),
                header_slot.top() + SSH_OVERVIEW_HEADER_HEIGHT,
            ),
        );
        ui.painter().rect_filled(header_rect, 0.0, p.strip);
        ui.painter().hline(
            header_rect.x_range(),
            header_rect.bottom() - 0.5,
            Stroke::new(1.0, p.line),
        );
        let header_cells = columns.slots(header_rect.top(), SSH_OVERVIEW_HEADER_HEIGHT);
        for (index, label) in SSH_OVERVIEW_HEADERS.iter().enumerate() {
            if header_cells[index].width() == 0.0 {
                continue;
            }
            let content = columns.content_rect(header_cells[index], index, 0.0);
            ui.painter().text(
                pos2(content.left(), header_cells[index].center().y),
                Align2::LEFT_CENTER,
                *label,
                font_ui(12.0),
                p.muted,
            );
            record_rect(
                ui,
                format!("ssh.overview.header:{index}"),
                header_cells[index],
            );
        }
        let mut rows_geometry: Vec<super::real_ssh::SshOverviewRowGeometry> = Vec::new();
        let scroll_height = ui.available_height().max(SSH_OVERVIEW_ROW_HEIGHT);
        ScrollArea::vertical()
            .id_salt("tp_ssh_overview_host_scroll")
            .auto_shrink([false, false])
            .max_height(scroll_height)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for host in &hosts {
                    let selected = self.selected_ssh_host.as_deref() == Some(host.id.as_str());
                    let (cells, row_rect) = self.ssh_overview_host_row(ui, p, host, &columns);
                    rows_geometry.push(super::real_ssh::SshOverviewRowGeometry {
                        host_id: host.id.clone(),
                        host_name: host.name.clone(),
                        selected,
                        cells,
                        row_rect,
                    });
                }
                ui.add_space(8.0);
            });
        self.real_ssh.ssh_overview_geometry = Some(super::real_ssh::SshOverviewGeometry {
            header: header_cells,
            header_rect,
            rows: rows_geometry,
        });
    }

    fn ssh_overview_host_row(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        host: &SshHostConfig,
        columns: &SshOverviewColumns,
    ) -> ([Rect; 7], Rect) {
        let opened_pass = ui.ctx().cumulative_pass_nr();
        let mut child_clicked = false;
        let selected = self.selected_ssh_host.as_deref() == Some(host.id.as_str());
        let connected = self.ssh_host_is_connected(&host.id);
        let raw_status = self
            .real_ssh
            .workspaces
            .get(&host.id)
            .map(|ws| ws.status.clone());
        let status_text = if connected { "已连接" } else { "未连接" };
        let status_tip = if connected {
            "真实 SSH 工作区处于 Connected 状态。".to_string()
        } else if let Some(raw) = &raw_status {
            format!(
                "真实连接状态：{}；列表中按「未连接」归类。",
                super::real_ssh::status_text(raw)
            )
        } else {
            "尚未连接真实 SSH 工作区。".to_string()
        };
        let group_name = host
            .group_id
            .as_deref()
            .and_then(|id| self.config.group(id))
            .map(|group| group.name.clone())
            .unwrap_or_else(|| "未分组".to_string());
        let tags: Vec<(String, String)> = host
            .tags
            .iter()
            .filter_map(|id| {
                self.config
                    .tag(id.as_str())
                    .map(|tag| (tag.name.clone(), id.as_str().to_string()))
            })
            .collect();
        let (system_data, fast_data) = self.ssh_overview_monitor_data(&host.id);
        let system_os = system_data
            .as_ref()
            .map(|system| system.os.trim().to_string())
            .filter(|os| !os.is_empty());
        let server_info: Option<(String, String)> = match (&system_os, &fast_data, &system_data) {
            (Some(os), Some(fast), Some(system))
                if fast.cpu_count > 0 && fast.memory_total_kb > 0 =>
            {
                let disk_kb = system
                    .disks
                    .iter()
                    .find(|disk| disk.mount == "/")
                    .or_else(|| system.disks.iter().max_by_key(|disk| disk.total_kb))
                    .map(|disk| disk.total_kb)
                    .filter(|kb| *kb > 0);
                disk_kb.map(|disk_kb| {
                    (
                        os.clone(),
                        format!(
                            "{} 核 · {:.0} GB 内存 · {:.0} GB 磁盘",
                            fast.cpu_count,
                            fast.memory_total_kb as f64 / (1024.0 * 1024.0),
                            disk_kb as f64 / (1024.0 * 1024.0)
                        ),
                    )
                })
            }
            _ => None,
        };
        let address_text = display_host_address(&host.address).to_string();
        let row_top = ui.cursor().top();
        let _ = ui.allocate_exact_size(
            Vec2::new(
                ui.available_width().max(columns.total_width()),
                SSH_OVERVIEW_ROW_HEIGHT,
            ),
            Sense::hover(),
        );
        let row_rect = Rect::from_min_max(
            pos2(columns.left, row_top),
            pos2(
                columns.left + columns.total_width(),
                row_top + SSH_OVERVIEW_ROW_HEIGHT,
            ),
        );
        let row_resp = ui.interact(
            row_rect,
            Id::new(("tp_ssh_overview_row", "server_overview", host.id.as_str())),
            Sense::click(),
        );
        let bg = if selected {
            p.selected
        } else if row_resp.hovered() {
            p.hover
        } else {
            p.panel
        };
        ui.painter().rect_filled(row_rect, 0.0, bg);
        ui.painter().hline(
            row_rect.x_range(),
            row_rect.bottom() - 0.5,
            Stroke::new(1.0, p.soft),
        );
        record_rect(ui, format!("ssh.host.row:{}", host.id), row_rect);
        let slots = columns.slots(row_top, SSH_OVERVIEW_ROW_HEIGHT);

        if slots[0].width() > 0.0 {
            // 1. System: use only sampled distribution text.
            let system_slot = slots[0];
            let system_content = columns.content_rect(system_slot, 0, 12.0);
            if let Some(os) = &system_os {
                let badge = Rect::from_center_size(
                    pos2(system_content.left() + 14.0, system_content.center().y),
                    Vec2::splat(28.0),
                );
                ui.painter()
                    .rect_filled(badge, CornerRadius::same(6), p.selected);
                paint_icon(
                    ui.painter(),
                    badge.shrink(5.0),
                    UiIcon::Server,
                    p.blue,
                    ICON_STROKE,
                );
                let system_content = Rect::from_min_max(
                    pos2(badge.right() + 6.0, system_content.top()),
                    system_content.max,
                );
                let (name, version) = distribution_label(os);
                let mut cell = ui.new_child(
                    UiBuilder::new()
                        .id_salt(("tp_ssh_system_cell", host.id.as_str()))
                        .max_rect(system_content)
                        .layout(Layout::top_down(Align::Min)),
                );
                cell.set_clip_rect(system_content.intersect(ui.clip_rect()));
                // Two data lines: the default 4px row gap plus another 4px manual
                // gap overflowed the 42px content. Zero implicit gap + 1px keeps
                // both lines (13px/12px) fully inside 12px top/bottom padding.
                cell.spacing_mut().item_spacing.y = 0.0;
                let os_shown =
                    truncate_to_width(&cell, name, font_ui(13.0), system_content.width());
                cell.add(
                    egui::Label::new(RichText::new(os_shown).font(font_ui(13.0)).color(p.text))
                        .wrap_mode(egui::TextWrapMode::Extend),
                );
                if let Some(version) = version {
                    cell.add_space(1.0);
                    let version_shown =
                        truncate_to_width(&cell, version, font_ui(12.0), system_content.width());
                    cell.add(
                        egui::Label::new(
                            RichText::new(version_shown)
                                .font(font_ui(12.0))
                                .color(p.faint),
                        )
                        .wrap_mode(egui::TextWrapMode::Extend),
                    );
                }
            } else {
                ssh_overview_center_text(
                    ui,
                    p,
                    system_content,
                    "待首次连接",
                    font_ui(12.0),
                    p.faint,
                    ("tp_ssh_system_empty", host.id.as_str()),
                );
            }

            // 2. Latency: no latency/RTT source exists in the product; always —.
            let delay_content = columns.content_rect(slots[1], 1, 0.0);
            ui.painter().text(
                pos2(delay_content.left(), slots[1].center().y),
                Align2::LEFT_CENTER,
                "—",
                font_ui(12.0),
                p.faint,
            );
        }

        // 3. Name: bold host button + second line status dot / state / group.
        let name_content = columns.content_rect(slots[2], 2, 12.0);
        let name_rect_for_hover = name_content;
        let pointer_over_name = ui
            .ctx()
            .pointer_hover_pos()
            .is_some_and(|pos| name_rect_for_hover.contains(pos));
        let mut name_cell = ui.new_child(
            UiBuilder::new()
                .id_salt(("tp_ssh_name_cell", host.id.as_str()))
                .max_rect(name_content)
                .layout(Layout::top_down(Align::Min)),
        );
        name_cell.set_clip_rect(name_content.intersect(ui.clip_rect()));
        // 66px row -> 42px content after the 12px vertical pad. egui's default
        // interact_size.y=32 for the name Button pushed the state/group line
        // below this clip. A 20px first line + 2px gap + 13px label stays inside.
        name_cell.spacing_mut().item_spacing.y = 0.0;
        name_cell.spacing_mut().interact_size.y = 20.0;
        let name_resp = name_cell.add(
            egui::Button::new(
                RichText::new(&host.name)
                    .font(font_bold(14.0))
                    .color(if pointer_over_name { p.blue } else { p.text }),
            )
            .frame(false)
            .min_size(Vec2::new(0.0, 20.0)),
        );
        record_rect(ui, format!("ssh.host.name:{}", host.id), name_resp.rect);
        if name_resp.secondary_clicked() {
            let pos = name_resp
                .interact_pointer_pos()
                .map(|pos| [pos.x, pos.y])
                .unwrap_or([name_resp.rect.left(), name_resp.rect.center().y]);
            self.open_ssh_host_actions_menu(&host.id, pos, opened_pass);
        } else if name_resp.clicked() {
            child_clicked = true;
            self.open_overview_host(&host.id);
        }
        if name_resp.secondary_clicked() {
            child_clicked = true;
        }
        name_cell.add_space(2.0);
        name_cell.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let (dot, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
            ui.painter().circle_filled(
                dot.center(),
                4.0,
                if connected { p.green } else { p.faint },
            );
            let state = ui.add(
                egui::Label::new(
                    RichText::new(status_text)
                        .font(font_ui(12.0))
                        .color(p.muted),
                )
                .sense(Sense::hover()),
            );
            let _ = state.on_hover_text(status_tip);
            let group_text = format!(" · {group_name}");
            let available = (name_content.right() - ui.cursor().left()).max(20.0);
            let shown = truncate_to_width(ui, &group_text, font_ui(12.0), available);
            ui.add(
                egui::Label::new(RichText::new(shown).font(font_ui(12.0)).color(p.muted))
                    .wrap_mode(egui::TextWrapMode::Extend),
            );
        });

        // 4. Address: pure address + 24px copy, second line username · port.
        let address_content = columns.content_rect(slots[3], 3, 12.0);
        let mut address_cell = ui.new_child(
            UiBuilder::new()
                .id_salt(("tp_ssh_address_cell", host.id.as_str()))
                .max_rect(address_content)
                .layout(Layout::top_down(Align::Min)),
        );
        address_cell.set_clip_rect(address_content.intersect(ui.clip_rect()));
        address_cell.spacing_mut().item_spacing.y = 0.0;
        address_cell.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.label(
                RichText::new(address_text.clone())
                    .font(font_mono(13.0))
                    .color(p.text),
            );
            let copy = ic_button_sized(ui, p, UiIcon::Copy, "复制地址", false, 24.0);
            record_rect(ui, format!("ssh.host.copy:{}", host.id), copy.rect);
            if copy.clicked() {
                child_clicked = true;
                ui.ctx().copy_text(address_text.clone());
                self.set_notice(
                    super::NoticeKind::Info,
                    format!("已复制地址：{address_text}"),
                );
            }
        });
        // Fixed 16px-high second line anchored inside the 12px-bottom padded
        // content rect. A top-down flow after the 24px copy row can drift below
        // the 42px content height and get clipped; anchoring guarantees both
        // lines (and the copy button) stay fully visible at row height 66.
        let address_meta_rect = Rect::from_min_max(
            pos2(address_content.left(), address_content.bottom() - 16.0),
            address_content.max,
        );
        let mut address_meta = ui.new_child(
            UiBuilder::new()
                .id_salt(("tp_ssh_address_user_cell", host.id.as_str()))
                .max_rect(address_meta_rect)
                .layout(Layout::left_to_right(Align::Center)),
        );
        address_meta.set_clip_rect(address_meta_rect.intersect(ui.clip_rect()));
        address_meta.add(
            egui::Label::new(
                RichText::new(format!("{} · {}", host.username, host.port))
                    .font(font_ui(12.0))
                    .color(p.faint),
            )
            .wrap_mode(egui::TextWrapMode::Extend),
        );

        if slots[0].width() > 0.0 {
            // 5. Server information: real values only, otherwise —.
            let info_content = columns.content_rect(slots[4], 4, 12.0);
            if let Some((os, summary)) = &server_info {
                let mut cell = ui.new_child(
                    UiBuilder::new()
                        .id_salt(("tp_ssh_info_cell", host.id.as_str()))
                        .max_rect(info_content)
                        .layout(Layout::top_down(Align::Min)),
                );
                cell.set_clip_rect(info_content.intersect(ui.clip_rect()));
                // Same two-line budget as the system cell: 0 implicit + 1px gap.
                cell.spacing_mut().item_spacing.y = 0.0;
                let os_shown = truncate_to_width(&cell, os, font_ui(13.0), info_content.width());
                cell.add(
                    egui::Label::new(RichText::new(os_shown).font(font_ui(13.0)).color(p.text))
                        .wrap_mode(egui::TextWrapMode::Extend),
                );
                cell.add_space(1.0);
                let summary_shown =
                    truncate_to_width(&cell, summary, font_ui(12.0), info_content.width());
                cell.add(
                    egui::Label::new(
                        RichText::new(summary_shown)
                            .font(font_ui(12.0))
                            .color(p.muted),
                    )
                    .wrap_mode(egui::TextWrapMode::Extend),
                );
            } else {
                ssh_overview_center_text(
                    ui,
                    p,
                    info_content,
                    "—",
                    font_ui(12.0),
                    p.faint,
                    ("tp_ssh_info_empty", host.id.as_str()),
                );
            }

            // 6. Tags: 12% semantic colour badges, else 未设置标签.
            let tags_content = columns.content_rect(slots[5], 5, 12.0);
            if tags.is_empty() {
                ssh_overview_center_text(
                    ui,
                    p,
                    tags_content,
                    "未设置标签",
                    font_ui(12.0),
                    p.faint,
                    ("tp_ssh_tags_empty", host.id.as_str()),
                );
            } else {
                let mut cell = ui.new_child(
                    UiBuilder::new()
                        .id_salt(("tp_ssh_tags_cell", host.id.as_str()))
                        .max_rect(tags_content)
                        .layout(Layout::left_to_right(Align::Center)),
                );
                cell.set_clip_rect(tags_content.intersect(ui.clip_rect()));
                cell.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for (name, tag_id) in &tags {
                        let (fg, bg) = ssh_tag_colors(tag_id, p);
                        egui::Frame::new()
                            .fill(bg)
                            .corner_radius(CornerRadius::same(4))
                            .inner_margin(egui::Margin::symmetric(6, 2))
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(name).font(font_ui(12.0)).color(fg),
                                    )
                                    .wrap_mode(egui::TextWrapMode::Extend),
                                );
                            });
                    }
                });
            }
        }

        // 7. Operations: connect/enter + 32px edit + 32px more. No second row.
        let action_content = columns.content_rect(slots[6], 6, 12.0);
        let mut action_cell = ui.new_child(
            UiBuilder::new()
                .id_salt(("tp_ssh_action_cell", host.id.as_str()))
                .max_rect(action_content)
                .layout(Layout::right_to_left(Align::Center)),
        );
        action_cell.set_clip_rect(action_content.intersect(ui.clip_rect()));
        action_cell.spacing_mut().item_spacing.x = 4.0;
        let more_rect = action_cell
            .allocate_exact_size(Vec2::splat(32.0), Sense::hover())
            .0;
        let more_resp = action_cell.interact(
            more_rect,
            Id::new(("tp_ssh_host_more", "sidebar", host.id.as_str())),
            Sense::click(),
        );
        if more_resp.hovered() {
            action_cell
                .painter()
                .rect_filled(more_rect, CornerRadius::same(6), p.hover);
        }
        paint_icon(
            action_cell.painter(),
            Rect::from_center_size(more_rect.center(), Vec2::splat(16.0)),
            UiIcon::More,
            if more_resp.hovered() { p.text } else { p.muted },
            ICON_STROKE,
        );
        let more_resp = more_resp.on_hover_text("更多操作");
        more_resp
            .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "更多操作"));
        record_rect(ui, "更多操作", more_rect);
        record_rect(ui, format!("ssh.host.more:{}", host.id), more_rect);
        if more_resp.clicked() {
            child_clicked = true;
            self.open_ssh_host_actions_menu(
                &host.id,
                [more_rect.left(), more_rect.bottom() + 2.0],
                opened_pass,
            );
        }
        let edit = ic_button(&mut action_cell, p, UiIcon::Edit, "编辑", false);
        record_rect(ui, format!("ssh.host.edit:{}", host.id), edit.rect);
        if edit.clicked() {
            child_clicked = true;
            self.open_ssh_host_dialog(Some(host.id.clone()), host.group_id.clone());
        }
        let connect_label = if connected { "进入" } else { "连接" };
        let connect = selected_button(&mut action_cell, p, connect_label);
        record_rect(ui, format!("ssh.host.connect:{}", host.id), connect.rect);
        if connect.clicked() {
            child_clicked = true;
            if connected {
                self.open_overview_host(&host.id);
            } else {
                self.real_ssh_begin_auth_for_config(host);
            }
        }

        if row_resp.secondary_clicked() {
            let pos = row_resp
                .interact_pointer_pos()
                .map(|pos| [pos.x, pos.y])
                .unwrap_or([row_rect.left(), row_rect.center().y]);
            self.open_ssh_host_actions_menu(&host.id, pos, opened_pass);
        } else {
            let click_pos = ui.input(|i| {
                if i.pointer.primary_clicked() {
                    i.pointer.interact_pos()
                } else {
                    None
                }
            });
            let row_layer = ui.layer_id();
            let click_in_row = click_pos.is_some_and(|pos| {
                row_rect.contains(pos) && ui.ctx().layer_id_at(pos) == Some(row_layer)
            });
            if row_resp.clicked() || (click_in_row && !child_clicked) {
                self.selected_ssh_host = Some(host.id.clone());
                self.close_menu();
                if !child_clicked {
                    self.real_ssh.ssh_host_menu = None;
                }
            }
        }
        (slots, row_rect)
    }

    fn open_overview_host(&mut self, host_id: &str) {
        let id = self
            .connected_workspace_id(host_id)
            .unwrap_or(host_id)
            .to_owned();
        self.open_ssh_host(&id);
    }

    fn ssh_overview_monitor_data(
        &self,
        host_id: &str,
    ) -> (
        Option<crate::monitor::MonitorSystemData>,
        Option<crate::monitor::MonitorFastData>,
    ) {
        if let Some(monitor) = self.real_ssh.monitor_hosts.get(host_id) {
            return (monitor.system.data.clone(), monitor.fast.data.clone());
        }
        let related: Vec<String> = self
            .real_ssh
            .workspaces
            .iter()
            .filter(|(_, ws)| ws.config_host_id == host_id)
            .map(|(id, _)| id.clone())
            .collect();
        for id in related {
            if let Some(monitor) = self.real_ssh.monitor_hosts.get(&id) {
                return (monitor.system.data.clone(), monitor.fast.data.clone());
            }
        }
        (None, None)
    }

    fn open_ssh_host_actions_menu(&mut self, host_id: &str, pos: [f32; 2], opened_pass: u64) {
        if self.config.host(host_id).is_none() {
            return;
        }
        self.close_menu();
        self.real_ssh.ssh_host_menu = Some(super::real_ssh::SshHostMenuUi {
            host_id: host_id.to_string(),
            pos,
            opened_pass,
        });
    }

    fn perform_ssh_host_menu_action(&mut self, host_id: &str, action: &str) {
        match action {
            "open" => self.open_overview_host(host_id),
            "edit" => {
                if let Some(host) = self.config.host(host_id).cloned() {
                    self.open_ssh_host_dialog(Some(host.id), host.group_id);
                }
            }
            "move" => self.open_move_ssh_host_dialog(host_id.to_string()),
            "favorite" => self.real_ssh_toggle_favorite(host_id),
            "tags" => self.real_ssh_open_tag_editor(host_id),
            "forget" => self.real_ssh_forget_credential(host_id),
            "close" => {
                if let Some(generation) = self
                    .real_ssh
                    .workspaces
                    .get(host_id)
                    .map(|ws| ws.generation)
                {
                    let _ = self.close_real_workspace_for_generation(host_id, generation);
                }
            }
            "delete" => self.open_delete_ssh_host_confirm(host_id.to_string()),
            _ => {}
        }
    }

    /// GATE-UI-H5-PRE row More / right-click menu. It supersets the old
    /// MenuTarget::SshHostRow menu (open/edit/move/close/delete) with the
    /// favorite/tag/forget actions that used to live on the removed second line.
    pub(super) fn show_ssh_host_actions_menu(&mut self, ctx: &egui::Context, p: &Palette) {
        if self.open_menu.is_some()
            || self.dialog.is_some()
            || self.settings_open
            || self.real_ssh.has_modal()
        {
            self.real_ssh.ssh_host_menu = None;
            return;
        }
        let Some(menu) = self.real_ssh.ssh_host_menu.clone() else {
            return;
        };
        let Some(host) = self.config.host(&menu.host_id).cloned() else {
            self.real_ssh.ssh_host_menu = None;
            return;
        };
        let has_workspace = self.real_ssh.workspaces.contains_key(&host.id);
        let screen = ctx.screen_rect();
        let width = 252.0_f32;
        let est_h = 300.0_f32;
        let x = menu.pos[0].min(screen.right() - width - 8.0).max(8.0);
        let mut y = menu.pos[1] + 4.0;
        if y + est_h > screen.bottom() - 34.0 {
            y = (menu.pos[1] - est_h - 6.0).max(60.0);
        } else {
            y = y.max(60.0);
        }
        let mut chosen: Option<&'static str> = None;
        let area = egui::Area::new(Id::new("tp_ssh_host_actions_menu"))
            .order(egui::Order::Tooltip)
            .fixed_pos(Pos2::new(x, y))
            .movable(false)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(p.panel)
                    .stroke(Stroke::new(1.0, p.line))
                    .corner_radius(CornerRadius::same(10))
                    .shadow(p.dialog_shadow)
                    .inner_margin(egui::Margin::same(6))
                    .show(ui, |ui| {
                        ui.set_width(width);
                        ui.spacing_mut().item_spacing = Vec2::new(0.0, 0.0);
                        ui.horizontal(|ui| {
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new(format!("主机 · {}", host.name))
                                    .font(font_ui(11.0))
                                    .color(p.faint),
                            );
                        });
                        ui.add_space(4.0);
                        if flat_menu_row(ui, p, "查看主机配置", None, true, false) {
                            chosen = Some("open");
                        }
                        if flat_menu_row(ui, p, "编辑主机配置…", None, true, false) {
                            chosen = Some("edit");
                        }
                        if flat_menu_row(ui, p, "移至分组…", None, true, false) {
                            chosen = Some("move");
                        }
                        if flat_menu_row(
                            ui,
                            p,
                            if host.favorite {
                                "取消收藏"
                            } else {
                                "收藏"
                            },
                            None,
                            true,
                            false,
                        ) {
                            chosen = Some("favorite");
                        }
                        if flat_menu_row(ui, p, "编辑标签…", None, true, false) {
                            chosen = Some("tags");
                        }
                        if host.credential_ref.is_some()
                            && flat_menu_row(ui, p, "忘记已保存凭据", None, true, false)
                        {
                            chosen = Some("forget");
                        }
                        if has_workspace && flat_menu_row(ui, p, "关闭工作区", None, true, false)
                        {
                            chosen = Some("close");
                        }
                        if flat_menu_row(ui, p, "删除主机配置…", None, true, true) {
                            chosen = Some("delete");
                        }
                    });
            });
        let current_same = self
            .real_ssh
            .ssh_host_menu
            .as_ref()
            .is_some_and(|current| current.host_id == menu.host_id && current.pos == menu.pos);
        if !current_same {
            return;
        }
        let rect = area.response.rect;
        if let Some(action) = chosen {
            self.real_ssh.ssh_host_menu = None;
            self.perform_ssh_host_menu_action(&menu.host_id, action);
            return;
        }
        if ctx.cumulative_pass_nr() == menu.opened_pass {
            return;
        }
        let escape = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let pointer_outside = ctx.input(|i| {
            i.pointer.any_click()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|pos| !rect.contains(pos))
        });
        if escape || pointer_outside {
            self.real_ssh.ssh_host_menu = None;
        }
    }

    /// Empty SSH catalog: one concise real empty state; the toolbar owns the
    /// primary add-host action. No long feature pitch or future-capability cards.
    fn ssh_onboarding(&mut self, ui: &mut Ui, p: &Palette) {
        let area = ui.max_rect();
        let content_w = (area.width() - 72.0).clamp(320.0, 680.0);
        let x = area.left() + ((area.width() - content_w) * 0.5).max(28.0);
        let top = area.top() + (area.height() * 0.16).clamp(40.0, 130.0);
        let inner = Rect::from_min_max(
            Pos2::new(x, top),
            Pos2::new(x + content_w, area.bottom() - 24.0),
        );
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(inner)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(inner);
                ui.set_width(content_w);
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new("还没有 SSH 主机")
                            .font(font_bold(24.0))
                            .color(p.text),
                    );
                    ui.add_space(6.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new("使用上方「新建 SSH 连接」添加本机配置；不会自动连接或访问网络。")
                                .font(font_ui(13.0))
                                .color(p.muted),
                        )
                        .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                    ui.add_space(12.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new("安全提示：首次连接会确认主机密钥（SHA256）；凭据默认仅本次使用，保存到系统凭据库需明确勾选。")
                                .font(font_ui(12.0))
                                .color(p.faint),
                        )
                        .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                });
            },
        );
    }
}

// PRETTY_NAME is the only distribution sample. Never substitute uname.
fn distribution_label(os: &str) -> (&str, Option<&str>) {
    for (i, _) in os.match_indices(char::is_whitespace) {
        let suffix = os[i..].trim_start();
        if suffix
            .trim_start_matches('v')
            .starts_with(|ch: char| ch.is_ascii_digit())
        {
            return (os[..i].trim_end(), Some(suffix));
        }
    }
    (os, None)
}

const SSH_OVERVIEW_COLUMN_COUNT: usize = 7;
const SSH_OVERVIEW_HEADER_HEIGHT: f32 = 36.0;
const SSH_OVERVIEW_ROW_HEIGHT: f32 = 66.0;
const SSH_OVERVIEW_HEADERS: [&str; SSH_OVERVIEW_COLUMN_COUNT] = [
    "系统",
    "延迟(ms)",
    "名称",
    "地址",
    "服务器信息",
    "标签",
    "操作",
];

/// H5 7-column fixed-table model. Header and data cells share these exact slots
/// and the same content insets. At 1440 the first five columns follow H5's
/// 12% / 9% / 15% / 18% / 20% ratios, 标签 is the remaining flex column and
/// 操作 is fixed at 150px + the outer --pad.
#[derive(Clone, Copy, Debug)]
struct SshOverviewColumns {
    left: f32,
    widths: [f32; SSH_OVERVIEW_COLUMN_COUNT],
    pad: f32,
}

impl SshOverviewColumns {
    fn for_area(area: Rect, viewport_width: f32) -> Self {
        let pad = (viewport_width * 0.018).clamp(16.0, 24.0);
        let total = area.width();
        let action_w = 150.0 + pad;
        let mut widths = [0.0_f32; SSH_OVERVIEW_COLUMN_COUNT];
        widths[0] = total * 0.12;
        widths[1] = total * 0.09;
        widths[2] = total * 0.15;
        widths[3] = total * 0.18;
        widths[4] = total * 0.20;
        widths[6] = action_w;
        let used: f32 = widths.iter().sum();
        widths[5] = (total - used).max(80.0);
        // Compact table keeps identity, address and the complete action strip.
        if used + 80.0 > total {
            let body = total - action_w;
            widths = [0.0, 0.0, body * 0.46, body * 0.54, 0.0, 0.0, action_w];
        }
        Self {
            left: area.left(),
            widths,
            pad,
        }
    }

    fn total_width(&self) -> f32 {
        self.widths.iter().sum()
    }

    fn slots(&self, top: f32, height: f32) -> [Rect; SSH_OVERVIEW_COLUMN_COUNT] {
        let mut cells = [Rect::from_min_size(Pos2::ZERO, Vec2::ZERO); SSH_OVERVIEW_COLUMN_COUNT];
        let mut x = self.left;
        for (index, width) in self.widths.iter().enumerate() {
            cells[index] = Rect::from_min_size(pos2(x, top), Vec2::new(*width, height));
            x += *width;
        }
        cells
    }

    /// Shared cell inset: 12px vertical (data rows), 8px horizontal, first
    /// column left = var(--pad), action column right = var(--pad).
    fn content_rect(&self, slot: Rect, column: usize, vertical_pad: f32) -> Rect {
        let left_pad = if column == 0 { self.pad } else { 8.0 };
        let right_pad = if column == SSH_OVERVIEW_COLUMN_COUNT - 1 {
            self.pad
        } else {
            8.0
        };
        Rect::from_min_max(
            pos2(slot.left() + left_pad, slot.top() + vertical_pad),
            pos2(
                (slot.right() - right_pad).max(slot.left() + left_pad + 20.0),
                (slot.bottom() - vertical_pad).max(slot.top() + vertical_pad + 12.0),
            ),
        )
    }
}

fn ssh_screen_pad(ctx: &egui::Context) -> f32 {
    (ctx.screen_rect().width() * 0.018).clamp(16.0, 24.0)
}

fn ssh_overview_cell_ui<R>(
    ui: &mut Ui,
    rect: Rect,
    id_salt: impl std::hash::Hash,
    layout: Layout,
    add: impl FnOnce(&mut Ui) -> R,
) -> R {
    let mut cell = ui.new_child(
        UiBuilder::new()
            .id_salt(id_salt)
            .max_rect(rect)
            .layout(layout),
    );
    cell.set_clip_rect(rect.intersect(ui.clip_rect()));
    add(&mut cell)
}

fn ssh_overview_center_text(
    ui: &mut Ui,
    _p: &Palette,
    rect: Rect,
    text: &str,
    font: egui::FontId,
    color: Color32,
    id_salt: impl std::hash::Hash,
) {
    ssh_overview_cell_ui(
        ui,
        rect,
        id_salt,
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.add(
                egui::Label::new(RichText::new(text).font(font).color(color))
                    .wrap_mode(egui::TextWrapMode::Extend),
            );
        },
    );
}

fn ssh_overview_search_box(ui: &mut Ui, p: &Palette, query: &mut String, width: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 32.0), Sense::hover());
    let hit = ui.interact(rect, Id::new("tp_ssh_overview_search_hit"), Sense::click());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(6), p.panel);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(6),
        Stroke::new(1.0, p.line),
        egui::StrokeKind::Inside,
    );
    let icon_rect =
        Rect::from_center_size(pos2(rect.left() + 19.0, rect.center().y), Vec2::splat(15.0));
    paint_icon(
        ui.painter(),
        icon_rect,
        UiIcon::Search,
        p.faint,
        ICON_STROKE,
    );
    let text_rect = Rect::from_min_max(
        pos2(rect.left() + 34.0, rect.top() + 3.0),
        pos2(rect.right() - 8.0, rect.bottom() - 3.0),
    );
    let input_id = Id::new("tp_ssh_overview_search_input");
    let mut child = ui.new_child(
        UiBuilder::new()
            .id_salt("tp_ssh_overview_search_field")
            .max_rect(text_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    child.set_clip_rect(text_rect.intersect(ui.clip_rect()));
    let input_resp = child.add(
        egui::TextEdit::singleline(query)
            .id(input_id)
            .hint_text(RichText::new("搜索名称、地址、用户、标签或备注").color(p.faint))
            .font(font_ui(13.0))
            .text_color(p.text)
            .frame(false)
            .desired_width(text_rect.width())
            .margin(egui::Margin::symmetric(0, 4)),
    );
    if hit.clicked() && !input_resp.has_focus() {
        ui.memory_mut(|memory| memory.request_focus(input_id));
    }
    record_rect(ui, "搜索 SSH 主机", rect);
}

fn ssh_tag_colors(tag_id: &str, p: &Palette) -> (Color32, Color32) {
    let hash = tag_id
        .as_bytes()
        .iter()
        .fold(2_166_136_261_u32, |acc, byte| {
            (acc ^ u32::from(*byte)).wrapping_mul(16_777_619)
        });
    match hash % 4 {
        0 => (p.green, p.green_soft),
        1 => (p.amber, p.amber_soft),
        2 => (p.purple, p.purple_soft),
        _ => (p.red, p.red_soft),
    }
}
