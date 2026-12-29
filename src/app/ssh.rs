//! SSH module UI: three-column demo workspace, dividers, drawers, configuration page.

use super::real_ssh::HostGroupFilter;
use super::widgets::*;
use super::TermPierApp;
use crate::config::display_host_address;
use crate::demo;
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
        let sidebar_w = (area.width() * 0.16).clamp(208.0, 236.0);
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
                self.ssh_config_group_nav(ui, p);
            },
        );
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(right_rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(right_rect);
                self.ssh_config_overview(ui, p);
            },
        );
    }

    /// H5-style grouping rail: fixed 全部服务器 / 未分组 choices plus every
    /// real group. Clicking a choice filters by stable group id; the arrow is a
    /// separate hit target that only toggles collapsed_groups. Right-click / ⋯
    /// retain the existing Group menu (rename, create child, delete…).
    fn ssh_config_group_nav(&mut self, ui: &mut Ui, p: &Palette) {
        let rect = ui.max_rect();
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            ui.add_space(14.0);
            ui.label(RichText::new("分组").font(font_bold(13.5)).color(p.text));
        });
        ui.add_space(4.0);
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
                ui.add_space(2.0);
                self.ssh_group_filter_choice(
                    ui,
                    p,
                    "全部服务器",
                    total,
                    HostGroupFilter::All,
                    "all",
                );
                self.ssh_group_filter_choice(
                    ui,
                    p,
                    "未分组",
                    ungrouped,
                    HostGroupFilter::Ungrouped,
                    "ungrouped",
                );
                if !self.config.groups_of(GroupKind::Ssh).is_empty() {
                    ui.add_space(4.0);
                    self.ssh_config_group_level(ui, p, None, 0);
                }
                ui.add_space(8.0);
                let blank =
                    ui.allocate_response(Vec2::new(ui.available_width(), 80.0), Sense::click());
                if blank.secondary_clicked() {
                    let pos = blank
                        .interact_pointer_pos()
                        .map(|pos| [pos.x, pos.y])
                        .unwrap_or([blank.rect.left(), blank.rect.center().y]);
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

    fn ssh_group_filter_choice(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        label: &str,
        count: usize,
        filter: HostGroupFilter,
        key: &str,
    ) {
        let width = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 32.0), Sense::hover());
        let selected = self.real_ssh.host_group_filter == filter;
        let resp = ui.interact(
            rect,
            Id::new(("tp_ssh_group_filter_choice", "sidebar", key)),
            Sense::click(),
        );
        if selected {
            ui.painter().rect_filled(
                rect.shrink2(Vec2::new(4.0, 1.0)),
                CornerRadius::same(6),
                p.accent_soft,
            );
            let bar = Rect::from_min_size(
                pos2(rect.left() + 4.0, rect.top() + 6.0),
                Vec2::new(2.4, rect.height() - 12.0),
            );
            ui.painter().rect_filled(bar, 0.0, p.accent);
        } else if resp.hovered() {
            ui.painter().rect_filled(
                rect.shrink2(Vec2::new(4.0, 1.0)),
                CornerRadius::same(6),
                p.button_hover,
            );
        }
        ui.painter().text(
            pos2(rect.left() + 14.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            if selected {
                font_bold(12.2)
            } else {
                font_ui(12.2)
            },
            if selected { p.accent_text } else { p.text },
        );
        ui.painter().text(
            pos2(rect.right() - 14.0, rect.center().y),
            Align2::RIGHT_CENTER,
            count.to_string(),
            font_ui(10.5),
            if selected {
                p.accent_text
            } else {
                p.text_muted
            },
        );
        resp.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, selected, label)
        });
        if resp.clicked() {
            self.real_ssh.host_group_filter = filter;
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
            self.ssh_config_group_row(ui, p, &group, depth, count);
            if !self.collapsed_groups.contains(&group.id) {
                self.ssh_config_group_level(ui, p, Some(group.id.as_str()), depth + 1);
            }
        }
    }

    fn ssh_config_group_row(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        group: &Group,
        depth: usize,
        count: usize,
    ) {
        let width = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 32.0), Sense::hover());
        let selected = self.real_ssh.host_group_filter == HostGroupFilter::Group(group.id.clone());
        let collapsed = self.collapsed_groups.contains(&group.id);
        let indent = 10.0 + depth as f32 * 14.0;
        let arrow_rect = Rect::from_min_size(
            pos2(rect.left() + indent, rect.top() + 4.0),
            Vec2::new(22.0, 24.0),
        );
        let arrow_resp = ui.interact(
            arrow_rect,
            Id::new(("tp_ssh_group_toggle", "sidebar", group.id.as_str())),
            Sense::click(),
        );
        let filter_rect = Rect::from_min_max(
            pos2(rect.left() + indent + 22.0, rect.top()),
            pos2(rect.right() - 56.0, rect.bottom()),
        );
        let filter_resp = ui.interact(
            filter_rect,
            Id::new(("tp_ssh_group_filter_entry", "sidebar", group.id.as_str())),
            Sense::click(),
        );
        let more_rect = Rect::from_center_size(
            pos2(rect.right() - 18.0, rect.center().y),
            Vec2::new(26.0, 24.0),
        );
        let more_resp = ui.interact(
            more_rect,
            Id::new(("tp_ssh_group_more", "sidebar", group.id.as_str())),
            Sense::click(),
        );
        if selected {
            ui.painter().rect_filled(
                rect.shrink2(Vec2::new(4.0, 1.0)),
                CornerRadius::same(6),
                p.accent_soft,
            );
            let bar = Rect::from_min_size(
                pos2(rect.left() + 4.0, rect.top() + 6.0),
                Vec2::new(2.4, rect.height() - 12.0),
            );
            ui.painter().rect_filled(bar, 0.0, p.accent);
        } else if arrow_resp.hovered() || filter_resp.hovered() || more_resp.hovered() {
            ui.painter().rect_filled(
                rect.shrink2(Vec2::new(4.0, 1.0)),
                CornerRadius::same(6),
                p.button_hover,
            );
        }
        if arrow_resp.hovered() {
            ui.painter()
                .rect_filled(arrow_rect, CornerRadius::same(4), p.button_hover);
        }
        if more_resp.hovered() {
            ui.painter()
                .rect_filled(more_rect, CornerRadius::same(4), p.button_hover);
        }
        ui.painter().text(
            arrow_rect.center(),
            Align2::CENTER_CENTER,
            if collapsed { "▸" } else { "▾" },
            font_ui(10.5),
            p.text_faint,
        );
        let shown = truncate_to_width(
            ui,
            &group.name,
            font_bold(12.3),
            (filter_rect.width() - 10.0).max(30.0),
        );
        ui.painter().text(
            pos2(filter_rect.left() + 2.0, rect.center().y),
            Align2::LEFT_CENTER,
            &shown,
            font_bold(12.3),
            if selected { p.accent_text } else { p.text },
        );
        ui.painter().text(
            pos2(rect.right() - 60.0, rect.center().y),
            Align2::RIGHT_CENTER,
            count.to_string(),
            font_ui(10.5),
            if selected {
                p.accent_text
            } else {
                p.text_faint
            },
        );
        if more_resp.hovered() || selected {
            ui.painter().text(
                more_rect.center(),
                Align2::CENTER_CENTER,
                "⋯",
                font_bold(14.0),
                p.text_muted,
            );
        }
        arrow_resp.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Button,
                true,
                if collapsed {
                    format!("展开分组 {}", group.name)
                } else {
                    format!("折叠分组 {}", group.name)
                },
            )
        });
        filter_resp.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::SelectableLabel,
                true,
                selected,
                &group.name,
            )
        });
        if arrow_resp.clicked() {
            if collapsed {
                self.collapsed_groups.remove(&group.id);
            } else {
                self.collapsed_groups.insert(group.id.clone());
            }
            self.close_menu();
            return;
        }
        if filter_resp.clicked() {
            self.real_ssh.host_group_filter = HostGroupFilter::Group(group.id.clone());
            self.close_menu();
            return;
        }
        if more_resp.clicked() {
            self.open_menu(
                MenuTarget::Group {
                    kind: GroupKind::Ssh,
                    id: group.id.clone(),
                },
                [more_rect.left(), more_rect.bottom() + 2.0],
            );
            return;
        }
        if filter_resp.secondary_clicked() {
            let pos = filter_resp
                .interact_pointer_pos()
                .map(|pos| [pos.x, pos.y])
                .unwrap_or([filter_rect.left(), rect.center().y]);
            self.open_menu(
                MenuTarget::Group {
                    kind: GroupKind::Ssh,
                    id: group.id.clone(),
                },
                pos,
            );
        }
    }

    /// H5-style server overview: toolbar + filters + compact rows. Every row
    /// keeps the real connect / edit / more operations; selecting a row reveals
    /// the remaining real actions (move, favorite, tags, forget credential).
    fn ssh_config_overview(&mut self, ui: &mut Ui, p: &Palette) {
        self.real_ssh.ssh_overview_geometry = None;
        let area = ui.max_rect();
        let columns = SshOverviewColumns::for_area(area);
        let total = self.config.ssh_hosts.len();
        let connected = self
            .config
            .ssh_hosts
            .iter()
            .filter(|host| {
                self.real_ssh
                    .workspaces
                    .get(&host.id)
                    .is_some_and(|ws| matches!(ws.status, crate::ssh::SshStatus::Connected))
            })
            .count();
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.add_space(16.0);
            ui.label(
                RichText::new("SSH 服务器")
                    .font(font_bold(20.0))
                    .color(p.text),
            );
            ui.label(
                RichText::new(format!("{total} 台 · {connected} 已连接"))
                    .font(font_ui(12.0))
                    .color(p.text_muted),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(16.0);
                if primary_button(ui, p, "＋ 添加 SSH 主机").clicked() {
                    self.open_ssh_host_dialog(None, None);
                }
                if secondary_button(ui, p, "新建分组").clicked() {
                    self.open_group_dialog(GroupKind::Ssh, None, None);
                }
                if secondary_button(ui, p, "导入 SSH 配置…").clicked() {
                    self.real_ssh_open_import();
                }
                if secondary_button(ui, p, "导出安全配置…").clicked() {
                    self.real_ssh_open_export();
                }
            });
        });
        ui.add_space(9.0);
        ui.horizontal(|ui| {
            ui.add_space(16.0);
            ui.add(
                egui::TextEdit::singleline(&mut self.real_ssh.host_search)
                    .hint_text("搜索主机名/地址/用户/标签")
                    .desired_width(300.0),
            );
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
                    .desired_width(130.0),
            );
            if self.ssh_host_filter_active() && secondary_button(ui, p, "清除筛选").clicked() {
                self.clear_ssh_host_filters();
            }
        });
        ui.add_space(8.0);
        let line_rect = Rect::from_min_max(
            Pos2::new(area.left() + 1.0, ui.cursor().top()),
            Pos2::new(area.right(), ui.cursor().top() + 1.0),
        );
        ui.painter().rect_filled(line_rect, 0.0, p.border);
        ui.add_space(6.0);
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
            ui.add_space(36.0);
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new("没有符合当前筛选条件的主机")
                        .font(font_bold(15.0))
                        .color(p.text),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new(
                        "调整左侧分组或搜索/收藏/标签筛选，或使用上方「清除筛选」查看全部主机。",
                    )
                    .font(font_ui(11.8))
                    .color(p.text_muted),
                );
            });
            return;
        }
        // One shared column model supplies both header cells and data cells.
        // Both use absolute cell rects (same lefts/widths/gaps); the selected
        // row's second action line is outside these first-line cell rects.
        let (header_slot, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 24.0), Sense::hover());
        let header_cells = columns.cells(header_slot.top(), 24.0);
        for (index, label) in ["名称", "地址", "用户", "标签", "状态", "操作"]
            .iter()
            .enumerate()
        {
            let _ = ssh_overview_cell_ui(
                ui,
                header_cells[index],
                ("tp_ssh_overview_header_cell", index),
                |ui| {
                    ui.label(
                        RichText::new(*label)
                            .font(font_ui(10.8))
                            .color(p.text_faint),
                    );
                },
            );
        }
        ui.add_space(2.0);
        let mut rows_geometry: Vec<(String, bool, [Rect; 6])> = Vec::new();
        ScrollArea::vertical()
            .id_salt("tp_ssh_overview_host_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for host in &hosts {
                    let selected = self.selected_ssh_host.as_deref() == Some(host.id.as_str());
                    let cells = self.ssh_overview_host_row(ui, p, host, &columns);
                    rows_geometry.push((host.name.clone(), selected, cells));
                    ui.add_space(6.0);
                }
                ui.add_space(16.0);
            });
        self.real_ssh.ssh_overview_geometry = Some(super::real_ssh::SshOverviewGeometry {
            header: header_cells,
            rows: rows_geometry,
        });
    }

    fn ssh_overview_host_row(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        host: &SshHostConfig,
        columns: &SshOverviewColumns,
    ) -> [Rect; 6] {
        let selected = self.selected_ssh_host.as_deref() == Some(host.id.as_str());
        let is_demo_host = self.demo && demo::host_info(&host.id).is_some();
        let workspace_status = self
            .real_ssh
            .workspaces
            .get(&host.id)
            .map(|ws| ws.status.clone());
        let connected = workspace_status
            .as_ref()
            .is_some_and(|status| matches!(status, crate::ssh::SshStatus::Connected));
        let status = if is_demo_host {
            "演示配置".to_string()
        } else if let Some(status) = &workspace_status {
            super::real_ssh::status_text(status)
        } else {
            "未连接".to_string()
        };
        let status_color = if connected {
            p.ok
        } else if workspace_status.as_ref().is_some_and(|status| {
            matches!(
                status,
                crate::ssh::SshStatus::Failed { .. } | crate::ssh::SshStatus::Interrupted { .. }
            )
        }) {
            p.danger
        } else if workspace_status.is_some() {
            p.warn
        } else {
            p.text_muted
        };
        let tag_names = self.config.host_tag_names(host);
        let has_credential_note = selected && host.credential_ref.is_some();
        let row_height =
            42.0 + if selected { 42.0 } else { 0.0 } + if has_credential_note { 18.0 } else { 0.0 };
        let available_w = ui.available_width();
        let (slot, _) = ui.allocate_exact_size(
            Vec2::new(available_w.max(columns.total_width() + 16.0), row_height),
            Sense::hover(),
        );
        let outer = Rect::from_min_max(
            pos2(columns.left - 8.0, slot.top()),
            pos2(
                (columns.left + columns.total_width() + 8.0).min(slot.right()),
                slot.top() + row_height,
            ),
        );
        ui.painter().rect_filled(
            outer,
            CornerRadius::same(8),
            if selected { p.accent_soft } else { p.panel },
        );
        ui.painter().rect_stroke(
            outer,
            CornerRadius::same(8),
            Stroke::new(
                1.0,
                if selected {
                    p.accent_soft_strong
                } else {
                    p.border
                },
            ),
            egui::StrokeKind::Inside,
        );
        let cell_top = outer.top() + 7.0;
        let cells = columns.cells(cell_top, 28.0);
        let _ = ssh_overview_cell_ui(
            ui,
            cells[0],
            ("tp_ssh_overview_row_cell", host.id.as_str(), 0usize),
            |ui| {
                let name_resp = ui.add(
                    egui::Button::new(
                        RichText::new(&host.name)
                            .font(font_bold(12.8))
                            .color(if selected { p.accent_text } else { p.text }),
                    )
                    .frame(false),
                );
                if name_resp.secondary_clicked() {
                    let pos = name_resp
                        .interact_pointer_pos()
                        .map(|pos| [pos.x, pos.y])
                        .unwrap_or([name_resp.rect.left(), name_resp.rect.center().y]);
                    self.open_menu(
                        MenuTarget::SshHostRow {
                            id: host.id.clone(),
                        },
                        pos,
                    );
                } else if name_resp.clicked() {
                    self.open_ssh_host(&host.id);
                }
                env_chip(ui, p, host.env);
            },
        );
        let _ = ssh_overview_cell_ui(
            ui,
            cells[1],
            ("tp_ssh_overview_row_cell", host.id.as_str(), 1usize),
            |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(format!(
                            "{}:{}",
                            display_host_address(&host.address),
                            host.port
                        ))
                        .font(font_mono(11.0))
                        .color(p.text),
                    )
                    .wrap_mode(egui::TextWrapMode::Extend),
                );
            },
        );
        let _ = ssh_overview_cell_ui(
            ui,
            cells[2],
            ("tp_ssh_overview_row_cell", host.id.as_str(), 2usize),
            |ui| {
                ui.label(
                    RichText::new(&host.username)
                        .font(font_mono(11.0))
                        .color(p.text_muted),
                );
            },
        );
        let tags_text = if tag_names.is_empty() {
            "—".to_string()
        } else {
            tag_names.join(" · ")
        };
        let _ =
            ssh_overview_cell_ui(
                ui,
                cells[3],
                ("tp_ssh_overview_row_cell", host.id.as_str(), 3usize),
                |ui| {
                    let shown = truncate_to_width(
                        ui,
                        &tags_text,
                        font_ui(11.0),
                        (cells[3].width() - 2.0).max(20.0),
                    );
                    ui.label(RichText::new(shown).font(font_ui(11.0)).color(
                        if tag_names.is_empty() {
                            p.text_faint
                        } else {
                            p.text_muted
                        },
                    ));
                },
            );
        let _ = ssh_overview_cell_ui(
            ui,
            cells[4],
            ("tp_ssh_overview_row_cell", host.id.as_str(), 4usize),
            |ui| {
                ui.label(
                    RichText::new(&status)
                        .font(font_ui(11.4))
                        .color(status_color),
                );
            },
        );
        let _ = ssh_overview_cell_ui(
            ui,
            cells[5],
            ("tp_ssh_overview_row_cell", host.id.as_str(), 5usize),
            |ui| {
                let connect_label = if is_demo_host {
                    if selected {
                        "演示配置"
                    } else {
                        "演示"
                    }
                } else if selected {
                    "连接…"
                } else {
                    "连接"
                };
                if primary_button(ui, p, connect_label).clicked() {
                    if is_demo_host {
                        self.set_notice(
                            super::NoticeKind::Info,
                            "这是演示用主机配置，不发起真实连接；使用 --demo 的演示工作区查看模拟终端。",
                        );
                    } else {
                        self.real_ssh_begin_auth_for_config(host);
                    }
                }
                let edit_label = if selected { "编辑配置" } else { "编辑" };
                if secondary_button(ui, p, edit_label).clicked() {
                    self.open_ssh_host_dialog(Some(host.id.clone()), host.group_id.clone());
                }
                let (more_rect, _) = ui.allocate_exact_size(Vec2::new(44.0, 26.0), Sense::hover());
                let more_resp = ui.interact(
                    more_rect,
                    Id::new(("tp_ssh_host_more", "sidebar", host.id.as_str())),
                    Sense::click(),
                );
                if more_resp.hovered() {
                    ui.painter()
                        .rect_filled(more_rect, CornerRadius::same(5), p.button_hover);
                }
                ui.painter().text(
                    more_rect.center(),
                    Align2::CENTER_CENTER,
                    "更多",
                    font_ui(11.2),
                    p.text_muted,
                );
                if more_resp.clicked() {
                    self.open_menu(
                        MenuTarget::SshHostRow {
                            id: host.id.clone(),
                        },
                        [more_rect.left(), more_rect.bottom() + 2.0],
                    );
                }
            },
        );
        if selected {
            let second_top = cell_top + 28.0 + 4.0;
            let second_rect = Rect::from_min_max(
                pos2(columns.left, second_top),
                pos2(
                    columns.left + columns.total_width(),
                    outer.bottom().max(second_top + 34.0),
                ),
            );
            let mut second = ui.new_child(
                UiBuilder::new()
                    .id_salt(("tp_ssh_overview_row_actions", host.id.as_str()))
                    .max_rect(second_rect)
                    .layout(Layout::top_down(Align::Min)),
            );
            second.set_clip_rect(second_rect.intersect(ui.clip_rect()));
            second.horizontal_wrapped(|ui| {
                if secondary_button(ui, p, "移至分组…").clicked() {
                    self.open_move_ssh_host_dialog(host.id.clone());
                }
                if secondary_button(
                    ui,
                    p,
                    if host.favorite {
                        "★ 已收藏"
                    } else {
                        "☆ 收藏"
                    },
                )
                .clicked()
                {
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
            if has_credential_note {
                second.label(
                    RichText::new("系统凭据库中保存了该主机的凭据引用（配置不包含凭据内容）。")
                        .font(font_ui(11.0))
                        .color(p.text_faint),
                );
            }
        }
        cells
    }

    /// Empty configuration: one clear add-host entry plus the necessary
    /// security note. No eyebrow, long feature pitch, demo copy or future-
    /// capability cards are repeated here.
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
            UiBuilder::new().max_rect(inner).layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(inner);
                ui.set_width(content_w);
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new("还没有 SSH 主机")
                            .font(font_bold(26.0))
                            .color(p.text),
                    );
                    ui.add_space(6.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new("添加一台服务器配置后，可从这里连接并管理它。")
                                .font(font_ui(13.0))
                                .color(p.text_muted),
                        )
                        .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                    ui.add_space(14.0);
                    if primary_button(ui, p, "添加第一台 SSH 主机").clicked() {
                        self.open_ssh_host_dialog(None, None);
                    }
                    ui.add_space(16.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new("安全提示：首次连接会确认主机密钥（SHA256）；凭据默认仅本次使用，保存到系统凭据库需明确勾选。正常模式不会自动连接或访问网络。")
                                .font(font_ui(11.8))
                                .color(p.text_faint),
                        )
                        .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                });
            },
        );
    }
}

const SSH_OVERVIEW_COLUMN_COUNT: usize = 6;
const SSH_OVERVIEW_OUTER_PAD: f32 = 16.0;
const SSH_OVERVIEW_GAP: f32 = 8.0;

/// T21-A: one shared geometry model for the server table header and every row.
/// Both sides use the exact same left padding, column widths/order and gap;
/// absolute cell rects are computed once and used for all content placement.
#[derive(Clone, Copy, Debug)]
struct SshOverviewColumns {
    left: f32,
    widths: [f32; SSH_OVERVIEW_COLUMN_COUNT],
    gap: f32,
}

impl SshOverviewColumns {
    fn for_area(area: Rect) -> Self {
        let left = area.left() + SSH_OVERVIEW_OUTER_PAD;
        let usable = (area.right() - SSH_OVERVIEW_OUTER_PAD - left).max(700.0);
        let fixed = [220.0, 176.0, 84.0, 136.0, 104.0];
        let used = fixed.iter().sum::<f32>() + SSH_OVERVIEW_GAP * 5.0;
        let action_w = (usable - used).max(240.0);
        Self {
            left,
            widths: [fixed[0], fixed[1], fixed[2], fixed[3], fixed[4], action_w],
            gap: SSH_OVERVIEW_GAP,
        }
    }

    fn total_width(&self) -> f32 {
        self.widths.iter().sum::<f32>() + self.gap * (SSH_OVERVIEW_COLUMN_COUNT as f32 - 1.0)
    }

    fn cells(&self, top: f32, height: f32) -> [Rect; SSH_OVERVIEW_COLUMN_COUNT] {
        let mut cells = [Rect::from_min_size(Pos2::ZERO, Vec2::ZERO); SSH_OVERVIEW_COLUMN_COUNT];
        let mut x = self.left;
        for (index, width) in self.widths.iter().enumerate() {
            cells[index] = Rect::from_min_size(pos2(x, top), Vec2::new(*width, height));
            x += *width + self.gap;
        }
        cells
    }
}

/// Render one cell in its shared absolute rect without advancing the parent
/// cursor. `id_salt` keeps every cell's interactive children uniquely named.
fn ssh_overview_cell_ui<R>(
    ui: &mut Ui,
    rect: Rect,
    id_salt: impl std::hash::Hash,
    add: impl FnOnce(&mut Ui) -> R,
) -> R {
    let mut cell = ui.new_child(
        UiBuilder::new()
            .id_salt(id_salt)
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    cell.set_clip_rect(rect.intersect(ui.clip_rect()));
    add(&mut cell)
}
