//! Group trees for SSH and database configuration. Shared by the host switcher
//! dropdown, the normal-mode SSH sidebar and the database sidebar.

use super::widgets::*;
use super::TermPierApp;
use crate::config::display_host_address;
use crate::demo;
use crate::menu::MenuTarget;
use crate::model::*;
use crate::theme::*;
use egui::{Align2, CornerRadius, Id, Rect, Sense, Ui, Vec2};

impl TermPierApp {
    pub(super) fn ui_ssh_tree(&mut self, ui: &mut Ui, p: &Palette, ns: &str) {
        self.ui_ssh_level(ui, p, None, 0, ns);
        // B02 leftover fix: independent SSH connections live under their own
        // workspace id (config-host#independent-N) and must be re-selectable
        // from the host switcher/sidebar instead of becoming unreachable.
        let extras: Vec<(String, String)> = self
            .real_ssh
            .workspaces
            .iter()
            .filter(|(id, meta)| {
                id.as_str() != meta.config_host_id.as_str() && self.runtime.workspace(id).is_some()
            })
            .map(|(id, meta)| (id.clone(), meta.display_name.clone()))
            .collect();
        for (id, title) in extras {
            let width = ui.available_width().max(80.0);
            let label = egui::RichText::new(format!("独立连接 · {title}"))
                .font(font_ui(11.6))
                .color(p.accent_text);
            let resp = ui.add(
                egui::Button::new(label)
                    .frame(false)
                    .min_size(Vec2::new(width, 26.0)),
            );
            if resp.clicked() {
                self.open_ssh_host(&id);
                self.host_switcher_open = false;
            }
        }
    }

    fn ssh_subtree_host_count(&self, group_id: &str) -> usize {
        let direct = self
            .config
            .hosts_in_group(Some(group_id))
            .into_iter()
            .filter(|host| self.ssh_host_visible(host))
            .count();
        let children = self.config.child_groups(GroupKind::Ssh, Some(group_id));
        direct
            + children
                .iter()
                .map(|g| self.ssh_subtree_host_count(&g.id))
                .sum::<usize>()
    }

    fn ui_ssh_level(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        parent: Option<&str>,
        depth: usize,
        ns: &str,
    ) {
        let groups: Vec<Group> = self
            .config
            .child_groups(GroupKind::Ssh, parent)
            .into_iter()
            .cloned()
            .collect();
        let filtering = self.ssh_host_filter_active();
        for group in groups {
            let collapsed = self.collapsed_groups.contains(&group.id);
            let count = self.ssh_subtree_host_count(&group.id);
            if filtering && count == 0 {
                continue;
            }
            let switched = self.ssh_group_row(ui, p, &group, depth, collapsed, count, ns);
            if switched {
                return;
            }
            if !self.collapsed_groups.contains(&group.id) {
                self.ui_ssh_level(ui, p, Some(&group.id), depth + 1, ns);
            }
        }
        let mut hosts: Vec<SshHostConfig> = self
            .config
            .hosts_in_group(parent)
            .into_iter()
            .filter(|host| self.ssh_host_visible(host))
            .cloned()
            .collect();
        crate::host_tools::sort_hosts(&mut hosts, self.settings.hosts_recent_first);
        for host in hosts {
            self.ssh_host_row(ui, p, &host, depth, ns);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn ssh_group_row(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        group: &Group,
        depth: usize,
        collapsed: bool,
        count: usize,
        ns: &str,
    ) -> bool {
        let width = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 28.0), Sense::click());
        if resp.hovered() {
            ui.painter().rect_filled(
                rect.shrink2(Vec2::new(3.0, 1.0)),
                CornerRadius::same(5),
                p.button_hover,
            );
        }
        let indent = 8.0 + depth as f32 * 14.0;
        ui.painter().text(
            egui::pos2(rect.left() + indent, rect.center().y),
            Align2::LEFT_CENTER,
            if collapsed { "▸" } else { "▾" },
            font_ui(10.5),
            p.text_faint,
        );
        let more_rect = Rect::from_center_size(
            egui::pos2(rect.right() - 18.0, rect.center().y),
            Vec2::new(24.0, 22.0),
        );
        let more_resp = ui.interact(
            more_rect,
            Id::new(("tp_ssh_group_more", ns, group.id.as_str())),
            Sense::click(),
        );
        let max_name = (rect.width() - indent - 22.0 - 42.0 - 34.0).max(30.0);
        let shown = truncate_to_width(ui, &group.name, font_bold(12.3), max_name);
        ui.painter().text(
            egui::pos2(rect.left() + indent + 15.0, rect.center().y),
            Align2::LEFT_CENTER,
            shown,
            font_bold(12.3),
            p.text,
        );
        if count > 0 {
            ui.painter().text(
                egui::pos2(rect.right() - 34.0, rect.center().y),
                Align2::RIGHT_CENTER,
                count.to_string(),
                font_ui(10.5),
                p.text_faint,
            );
        }
        let show_more = more_resp.hovered() || resp.hovered();
        if show_more {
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
        }
        if more_resp.clicked() {
            self.open_menu(
                MenuTarget::Group {
                    kind: GroupKind::Ssh,
                    id: group.id.clone(),
                },
                [more_rect.left(), more_rect.bottom() + 2.0],
            );
            return false;
        }
        let pointer_pos = ui.ctx().input(|i| i.pointer.interact_pos());
        if resp.secondary_clicked() {
            let pos = pointer_pos
                .map(|pos| [pos.x, pos.y])
                .unwrap_or([rect.left(), rect.center().y]);
            self.open_menu(
                MenuTarget::Group {
                    kind: GroupKind::Ssh,
                    id: group.id.clone(),
                },
                pos,
            );
            return false;
        }
        if resp.clicked() {
            if self.collapsed_groups.contains(&group.id) {
                self.collapsed_groups.remove(&group.id);
            } else {
                self.collapsed_groups.insert(group.id.clone());
            }
            self.close_menu();
        }
        let _ = resp
            .clone()
            .on_hover_text("分组：单击折叠/展开 · 右键或 ⋯ 管理（折叠只影响列表）");
        false
    }

    fn ssh_host_row(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        host: &SshHostConfig,
        depth: usize,
        ns: &str,
    ) {
        let width = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 40.0), Sense::click());
        let active = self.active_host.as_deref() == Some(host.id.as_str())
            || (self.active_host.is_none()
                && self.selected_ssh_host.as_deref() == Some(host.id.as_str()));
        if active {
            ui.painter().rect_filled(
                rect.shrink2(Vec2::new(3.0, 2.0)),
                CornerRadius::same(6),
                p.accent_soft,
            );
            let bar = Rect::from_min_size(
                rect.min + Vec2::new(4.0, 7.0),
                Vec2::new(2.0, rect.height() - 14.0),
            );
            ui.painter().rect_filled(bar, 0.0, p.accent);
        } else if resp.hovered() {
            ui.painter().rect_filled(
                rect.shrink2(Vec2::new(3.0, 2.0)),
                CornerRadius::same(6),
                p.button_hover,
            );
        }
        let indent = 8.0 + depth as f32 * 14.0;
        let more_rect = Rect::from_center_size(
            egui::pos2(rect.right() - 18.0, rect.center().y),
            Vec2::new(24.0, 22.0),
        );
        let more_resp = ui.interact(
            more_rect,
            Id::new(("tp_ssh_host_more", ns, host.id.as_str())),
            Sense::click(),
        );

        let (env_fg, env_bg) = env_colors(p, host.env);
        let env_label = host.env.label();
        let env_w = text_width(ui, env_label, font_ui(9.8)) + 12.0;
        let name_font = font_bold(12.4);
        let left = rect.left() + indent + 8.0;
        let name_max = (rect.width() - indent - 16.0 - env_w - 12.0 - 34.0).max(30.0);
        let shown = truncate_to_width(ui, &host.name, name_font.clone(), name_max);
        let name_color = if active { p.accent_text } else { p.text };
        ui.painter().text(
            egui::pos2(left, rect.top() + 13.0),
            Align2::LEFT_CENTER,
            &shown,
            name_font.clone(),
            name_color,
        );
        let name_w = text_width(ui, &shown, name_font);
        let chip_rect = Rect::from_min_size(
            egui::pos2(left + name_w + 7.0, rect.top() + 5.0),
            Vec2::new(env_w, 16.0),
        );
        ui.painter()
            .rect_filled(chip_rect, CornerRadius::same(4), env_bg);
        ui.painter().text(
            chip_rect.center(),
            Align2::CENTER_CENTER,
            env_label,
            font_ui(9.8),
            env_fg,
        );
        let demo_suffix = if self.demo && demo::host_info(&host.id).is_some() {
            " · 演示"
        } else {
            ""
        };
        let sub = truncate_to_width(
            ui,
            &format!(
                "{}@{}:{}{}",
                host.username,
                display_host_address(&host.address),
                host.port,
                demo_suffix
            ),
            font_mono(10.4),
            (rect.width() - indent - 16.0 - 34.0).max(40.0),
        );
        ui.painter().text(
            egui::pos2(left, rect.top() + 29.0),
            Align2::LEFT_CENTER,
            sub,
            font_mono(10.4),
            p.text_muted,
        );
        let show_more = more_resp.hovered() || resp.hovered() || active;
        if show_more {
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
        }
        if more_resp.clicked() {
            self.open_menu(
                MenuTarget::SshHostRow {
                    id: host.id.clone(),
                },
                [more_rect.left(), more_rect.bottom() + 2.0],
            );
            return;
        }
        let pointer_pos = ui.ctx().input(|i| i.pointer.interact_pos());
        if resp.secondary_clicked() {
            let pos = pointer_pos
                .map(|pos| [pos.x, pos.y])
                .unwrap_or([rect.left(), rect.center().y]);
            self.open_menu(
                MenuTarget::SshHostRow {
                    id: host.id.clone(),
                },
                pos,
            );
            return;
        }
        if resp.clicked() {
            self.open_ssh_host(&host.id);
        }
    }

    // ----------------------------------------------------------------- database

    pub(super) fn ui_db_tree(&mut self, ui: &mut Ui, p: &Palette) {
        // M1-01：数据库已退出 1.0 产品界面。旧数据库配置与分组只读保留，
        // 数据库分组树不再渲染任何行，也不提供右键/⋯ 菜单入口。
        if !super::DATABASE_ENTRY_ENABLED {
            return;
        }
        self.ui_db_level(ui, p, None, 0);
    }

    fn db_subtree_count(&self, group_id: &str) -> usize {
        let direct = self.config.db_configs_in_group(Some(group_id)).len();
        let children = self
            .config
            .child_groups(GroupKind::Database, Some(group_id));
        direct
            + children
                .iter()
                .map(|g| self.db_subtree_count(&g.id))
                .sum::<usize>()
    }

    fn ui_db_level(&mut self, ui: &mut Ui, p: &Palette, parent: Option<&str>, depth: usize) {
        let groups: Vec<Group> = self
            .config
            .child_groups(GroupKind::Database, parent)
            .into_iter()
            .cloned()
            .collect();
        for group in groups {
            let collapsed = self.collapsed_groups.contains(&group.id);
            let count = self.db_subtree_count(&group.id);
            self.db_group_row(ui, p, &group, depth, collapsed, count);
            if !self.collapsed_groups.contains(&group.id) {
                self.ui_db_level(ui, p, Some(&group.id), depth + 1);
            }
        }
        let configs: Vec<DbConfig> = self
            .config
            .db_configs_in_group(parent)
            .into_iter()
            .cloned()
            .collect();
        for cfg in configs {
            self.db_config_row(ui, p, &cfg, depth);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn db_group_row(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        group: &Group,
        depth: usize,
        collapsed: bool,
        count: usize,
    ) {
        let width = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 28.0), Sense::click());
        if resp.hovered() {
            ui.painter().rect_filled(
                rect.shrink2(Vec2::new(3.0, 1.0)),
                CornerRadius::same(5),
                p.button_hover,
            );
        }
        let indent = 8.0 + depth as f32 * 14.0;
        ui.painter().text(
            egui::pos2(rect.left() + indent, rect.center().y),
            Align2::LEFT_CENTER,
            if collapsed { "▸" } else { "▾" },
            font_ui(10.5),
            p.text_faint,
        );
        let more_rect = Rect::from_center_size(
            egui::pos2(rect.right() - 18.0, rect.center().y),
            Vec2::new(24.0, 22.0),
        );
        let more_resp = ui.interact(
            more_rect,
            Id::new(("tp_db_group_more", "sidebar", group.id.as_str())),
            Sense::click(),
        );
        let max_name = (rect.width() - indent - 22.0 - 42.0 - 34.0).max(30.0);
        let shown = truncate_to_width(ui, &group.name, font_bold(12.3), max_name);
        ui.painter().text(
            egui::pos2(rect.left() + indent + 15.0, rect.center().y),
            Align2::LEFT_CENTER,
            shown,
            font_bold(12.3),
            p.text,
        );
        if count > 0 {
            ui.painter().text(
                egui::pos2(rect.right() - 34.0, rect.center().y),
                Align2::RIGHT_CENTER,
                count.to_string(),
                font_ui(10.5),
                p.text_faint,
            );
        }
        if more_resp.hovered() || resp.hovered() {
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
        }
        if more_resp.clicked() {
            self.open_menu(
                MenuTarget::Group {
                    kind: GroupKind::Database,
                    id: group.id.clone(),
                },
                [more_rect.left(), more_rect.bottom() + 2.0],
            );
            return;
        }
        let pointer_pos = ui.ctx().input(|i| i.pointer.interact_pos());
        if resp.secondary_clicked() {
            let pos = pointer_pos
                .map(|pos| [pos.x, pos.y])
                .unwrap_or([rect.left(), rect.center().y]);
            self.open_menu(
                MenuTarget::Group {
                    kind: GroupKind::Database,
                    id: group.id.clone(),
                },
                pos,
            );
            return;
        }
        if resp.clicked() {
            if self.collapsed_groups.contains(&group.id) {
                self.collapsed_groups.remove(&group.id);
            } else {
                self.collapsed_groups.insert(group.id.clone());
            }
            self.close_menu();
        }
        let _ = resp
            .clone()
            .on_hover_text("数据库分组：单击折叠/展开 · 右键或 ⋯ 管理");
    }

    fn db_config_row(&mut self, ui: &mut Ui, p: &Palette, cfg: &DbConfig, depth: usize) {
        let width = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 42.0), Sense::click());
        let active = self.selected_db.as_deref() == Some(cfg.id.as_str());
        if active {
            ui.painter().rect_filled(
                rect.shrink2(Vec2::new(3.0, 2.0)),
                CornerRadius::same(6),
                p.accent_soft,
            );
            let bar = Rect::from_min_size(
                rect.min + Vec2::new(4.0, 7.0),
                Vec2::new(2.0, rect.height() - 14.0),
            );
            ui.painter().rect_filled(bar, 0.0, p.accent);
        } else if resp.hovered() {
            ui.painter().rect_filled(
                rect.shrink2(Vec2::new(3.0, 2.0)),
                CornerRadius::same(6),
                p.button_hover,
            );
        }
        let indent = 8.0 + depth as f32 * 14.0;
        let more_rect = Rect::from_center_size(
            egui::pos2(rect.right() - 18.0, rect.center().y),
            Vec2::new(24.0, 22.0),
        );
        let more_resp = ui.interact(
            more_rect,
            Id::new(("tp_db_config_more", "sidebar", cfg.id.as_str())),
            Sense::click(),
        );

        let engine_label = cfg.engine.label();
        let eng_w = text_width(ui, engine_label, font_ui(9.8)) + 12.0;
        let left = rect.left() + indent + 8.0;
        let name_font = font_bold(12.4);
        let name_max = (rect.width() - indent - 16.0 - eng_w - 12.0 - 34.0).max(30.0);
        let shown = truncate_to_width(ui, &cfg.name, name_font.clone(), name_max);
        ui.painter().text(
            egui::pos2(left, rect.top() + 14.0),
            Align2::LEFT_CENTER,
            &shown,
            name_font.clone(),
            if active { p.accent_text } else { p.text },
        );
        let name_w = text_width(ui, &shown, name_font);
        let chip_rect = Rect::from_min_size(
            egui::pos2(left + name_w + 7.0, rect.top() + 6.0),
            Vec2::new(eng_w, 16.0),
        );
        ui.painter()
            .rect_filled(chip_rect, CornerRadius::same(4), p.accent_soft);
        ui.painter().text(
            chip_rect.center(),
            Align2::CENTER_CENTER,
            engine_label,
            font_ui(9.8),
            p.accent_text,
        );
        let safe_host = display_host_address(&cfg.host);
        let target = if cfg.engine.is_file_based() {
            cfg.database.clone()
        } else if cfg.username.is_empty() {
            format!("{}:{} · 未连接", safe_host, cfg.port.unwrap_or(0))
        } else {
            format!(
                "{}@{}:{} · 未连接",
                cfg.username,
                safe_host,
                cfg.port.unwrap_or(0)
            )
        };
        let sub = truncate_to_width(
            ui,
            &target,
            font_mono(10.4),
            (rect.width() - indent - 16.0 - 34.0).max(40.0),
        );
        ui.painter().text(
            egui::pos2(left, rect.top() + 30.0),
            Align2::LEFT_CENTER,
            sub,
            font_mono(10.4),
            p.text_muted,
        );
        if more_resp.hovered() || resp.hovered() || active {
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
        }
        if more_resp.clicked() {
            self.open_menu(
                MenuTarget::DbConfigRow { id: cfg.id.clone() },
                [more_rect.left(), more_rect.bottom() + 2.0],
            );
            return;
        }
        let pointer_pos = ui.ctx().input(|i| i.pointer.interact_pos());
        if resp.secondary_clicked() {
            let pos = pointer_pos
                .map(|pos| [pos.x, pos.y])
                .unwrap_or([rect.left(), rect.center().y]);
            self.open_menu(MenuTarget::DbConfigRow { id: cfg.id.clone() }, pos);
            return;
        }
        if resp.clicked() {
            self.select_db(&cfg.id);
        }
    }
}
