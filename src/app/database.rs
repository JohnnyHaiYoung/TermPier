//! Database module UI. B01 only manages manually added, non-sensitive connection
//! configurations; no driver is bundled, started, tested or auto-connected.

use super::widgets::*;
use super::TermPierApp;
use crate::config::display_host_address;
use crate::menu::MenuTarget;
use crate::model::*;
use crate::theme::*;
use egui::{
    Align, CornerRadius, Frame, Layout, Margin, Pos2, Rect, RichText, ScrollArea, Sense, Stroke,
    Ui, UiBuilder, Vec2,
};

impl TermPierApp {
    pub(super) fn database_main(&mut self, ui: &mut Ui, p: &Palette) {
        let area = ui.max_rect();
        let sidebar_w = (area.width() * 0.23).clamp(252.0, 320.0);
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
                self.database_sidebar(ui, p);
            },
        );
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(right_rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(right_rect);
                self.database_detail(ui, p);
            },
        );
    }

    fn database_sidebar(&mut self, ui: &mut Ui, p: &Palette) {
        let rect = ui.max_rect();
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.label(RichText::new("数据库").font(font_bold(14.0)).color(p.text));
            let _ = chip(ui, p, "独立分组", p.ok, p.ok_soft);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(10.0);
                let more = more_button(ui, p);
                if more.clicked() {
                    self.open_menu(
                        MenuTarget::TreeBlank {
                            kind: GroupKind::Database,
                        },
                        [more.rect.left(), more.rect.bottom() + 2.0],
                    );
                }
            });
        });
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.label(
                RichText::new("手动添加 · 不预置数据源 · 不自动扫描")
                    .font(font_ui(11.0))
                    .color(p.text_muted),
            );
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            if primary_button(ui, p, "＋ 添加数据库连接").clicked() {
                self.open_db_dialog(None, None);
            }
            if secondary_button(ui, p, "新建分组").clicked() {
                self.open_group_dialog(GroupKind::Database, None, None);
            }
        });
        ui.add_space(8.0);
        let y = ui.cursor().top();
        ui.painter()
            .hline(rect.x_range(), y, Stroke::new(1.0, p.border));
        ui.add_space(4.0);

        let remaining_h = (rect.bottom() - ui.cursor().top()).max(80.0);
        let mut blank_secondary: Option<[f32; 2]> = None;
        let _ = ScrollArea::vertical()
            .id_salt("tp_db_tree_scroll")
            .auto_shrink([false, false])
            .max_height(remaining_h)
            .show(ui, |ui| {
                ui.add_space(6.0);
                let empty = self.config.db_configs.is_empty()
                    && self.config.groups_of(GroupKind::Database).is_empty();
                if empty {
                    ui.add_space(14.0);
                    ui.horizontal(|ui| {
                        ui.add_space(14.0);
                        ui.label(
                            RichText::new("还没有数据库连接")
                                .font(font_ui(12.2))
                                .color(p.text_muted),
                        );
                    });
                    ui.horizontal(|ui| {
                        ui.add_space(14.0);
                        ui.label(
                            RichText::new("从空列表开始，所有连接都由你手动添加。")
                                .font(font_ui(11.2))
                                .color(p.text_faint),
                        );
                    });
                    ui.add_space(10.0);
                }
                self.ui_db_tree(ui, p);
                let (_, blank) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 120.0), Sense::click());
                if blank.secondary_clicked() {
                    let pos = ui
                        .ctx()
                        .input(|i| i.pointer.interact_pos())
                        .map(|pos| [pos.x, pos.y])
                        .unwrap_or([blank.rect.left(), blank.rect.top()]);
                    blank_secondary = Some(pos);
                } else if blank.clicked() {
                    self.close_menu();
                }
            });
        if let Some(pos) = blank_secondary {
            self.open_menu(
                MenuTarget::TreeBlank {
                    kind: GroupKind::Database,
                },
                pos,
            );
        }
    }

    fn database_detail(&mut self, ui: &mut Ui, p: &Palette) {
        let area = ui.max_rect();
        let config = self
            .selected_db
            .clone()
            .and_then(|id| self.config.db_config(&id).cloned());
        match config {
            None => self.database_empty_state(ui, p, area),
            Some(cfg) if cfg.engine == DbEngine::Sqlite => {
                self.database_sqlite_workspace(ui, p, area, &cfg)
            }
            Some(cfg) => self.database_config_card(ui, p, area, &cfg),
        }
    }

    fn database_empty_state(&mut self, ui: &mut Ui, p: &Palette, area: Rect) {
        let width = (area.width() - 72.0).clamp(320.0, 640.0);
        let x = area.left() + ((area.width() - width) * 0.5).max(28.0);
        let top = area.top() + (area.height() * 0.11).clamp(26.0, 96.0);
        let inner = Rect::from_min_max(
            Pos2::new(x, top),
            Pos2::new(x + width, area.bottom() - 24.0),
        );
        ui.scope_builder(
            UiBuilder::new().max_rect(inner).layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(inner);
                ui.set_width(width);
                let _ = chip(ui, p, "数据库 · 从空列表开始", p.ok, p.ok_soft);
                ui.add_space(14.0);
                ui.label(RichText::new("还没有数据库连接").font(font_bold(28.0)).color(p.text));
                ui.add_space(8.0);
                ui.add(
                    egui::Label::new(
                        RichText::new("数据库工作区独立于 SSH 主机。从空列表开始：不预置数据源、不自动扫描主机、不自动连接；B06 仅手动连接已存在的本地 SQLite 文件，不显示虚构的库表或查询结果。")
                            .font(font_ui(13.6))
                            .color(p.text_muted),
                    )
                    .wrap_mode(egui::TextWrapMode::Wrap),
                );
                ui.add_space(16.0);
                if primary_button(ui, p, "＋ 添加数据库连接").clicked() {
                    self.open_db_dialog(None, None);
                }
                ui.add_space(22.0);
                Frame::new()
                    .fill(p.surface)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(Margin::same(18))
                    .show(ui, |ui| {
                        ui.set_width((width - 40.0).max(240.0));
                        section_heading(ui, p, "手动添加的流程");
                        flow_step(ui, p, "1", "选择数据库类型与分组", "七个引擎只出现在添加表单中；已有配置不会被虚构补全。");
                        flow_step(ui, p, "2", "填写地址或本地文件与必要元数据", "B01 只保存非敏感配置，不收集密码、令牌或私钥。");
                        flow_step(ui, p, "3", "保存为「未连接」配置", "保存不会连接、不会自动测试，取消不会留下任何数据；B06 接通本地 SQLite，其余引擎将在 B07/B08 接入。");
                    });
                ui.add_space(16.0);
                ui.add(
                    egui::Label::new(
                        RichText::new("连接配置与 SSH 分组互不影响：同名分组不代表网络互通或权限相同。")
                            .font(font_ui(11.8))
                            .color(p.text_faint),
                    )
                    .wrap_mode(egui::TextWrapMode::Wrap),
                );
            },
        );
    }

    fn database_config_card(&mut self, ui: &mut Ui, p: &Palette, area: Rect, cfg: &DbConfig) {
        let width = (area.width() - 72.0).clamp(320.0, 740.0);
        let x = area.left() + ((area.width() - width) * 0.5).max(28.0);
        let top = area.top() + 30.0;
        let inner = Rect::from_min_max(
            Pos2::new(x, top),
            Pos2::new(x + width, area.bottom() - 24.0),
        );
        let group_path = cfg
            .group_id
            .as_deref()
            .map(|id| self.config.group_path(id))
            .unwrap_or_else(|| "未分组".to_string());
        let target = if cfg.engine.is_file_based() {
            cfg.database.clone()
        } else {
            format!(
                "{}@{}:{}",
                if cfg.username.is_empty() {
                    "(未填用户)"
                } else {
                    cfg.username.as_str()
                },
                display_host_address(&cfg.host),
                cfg.port.unwrap_or(0)
            )
        };
        ui.scope_builder(
            UiBuilder::new().max_rect(inner).layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(inner);
                ui.set_width(width);
                Frame::new()
                    .fill(p.panel)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(CornerRadius::same(14))
                    .inner_margin(Margin::same(24))
                    .show(ui, |ui| {
                        ui.set_width((width - 48.0).max(240.0));
                        ui.horizontal(|ui| {
                            paint_round_icon(ui, ui.cursor().min + Vec2::new(24.0, 24.0), 24.0, p, "D");
                            ui.add_space(44.0);
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(&cfg.name).font(font_bold(22.0)).color(p.text));
                                    let _ = chip(ui, p, cfg.engine.label(), p.accent_text, p.accent_soft);
                                    let _ = chip(ui, p, "未连接", p.warn, p.warn_soft);
                                });
                                ui.add_space(2.0);
                                ui.label(RichText::new(target).font(font_mono(12.6)).color(p.text_muted));
                            });
                        });
                        ui.add_space(18.0);
                        egui::Grid::new("tp_db_card_grid")
                            .num_columns(2)
                            .spacing(Vec2::new(18.0, 9.0))
                            .show(ui, |ui| {
                                db_row(ui, p, "连接名称", &cfg.name);
                                db_row(ui, p, "数据库引擎", cfg.engine.label());
                                db_row(ui, p, "所属分组", &group_path);
                                if cfg.engine.is_file_based() {
                                    db_row(ui, p, "文件路径", &cfg.database);
                                    db_row(ui, p, "用户", "不适用（SQLite 本地文件）");
                                } else {
                                    db_row(ui, p, "主机", display_host_address(&cfg.host));
                                    db_row(ui, p, "端口", &cfg.port.map(|p| p.to_string()).unwrap_or_default());
                                    db_row(ui, p, "用户", if cfg.username.is_empty() { "（未填写）" } else { cfg.username.as_str() });
                                    db_row(
                                        ui,
                                        p,
                                        if cfg.engine == DbEngine::Oracle { "服务名" } else { "数据库 / 默认库" },
                                        if cfg.database.is_empty() { "（未填写）" } else { cfg.database.as_str() },
                                    );
                                }
                                db_row(ui, p, "连接状态", "未连接（状态由运行时决定，保存配置不会自动连接）");
                                db_row(ui, p, "凭据", "未收集密码、令牌或私钥；凭据将在后续批次由系统凭据库独立管理");
                                ui.end_row();
                            });
                        ui.add_space(14.0);
                        Frame::new()
                            .fill(p.surface)
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(Margin::same(12))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.add(
                                    egui::Label::new(
                                        RichText::new("此页面只表示本机已保存的连接配置，未进行连接测试，也没有任何驱动被启动。其他数据库引擎（B07 MySQL/PostgreSQL/SQL Server、B08 Oracle/MongoDB/Redis）尚未接入；SQLite 请在配置中选择并手动连接本地文件。")
                                            .font(font_ui(12.0))
                                            .color(p.text_muted),
                                    )
                                    .wrap_mode(egui::TextWrapMode::Wrap),
                                );
                            });
                        ui.add_space(16.0);
                        ui.horizontal(|ui| {
                            if secondary_button(ui, p, "编辑配置").clicked() {
                                self.open_db_dialog(Some(cfg.id.clone()), cfg.group_id.clone());
                            }
                            if secondary_button(ui, p, "移至分组…").clicked() {
                                self.open_move_db_config_dialog(cfg.id.clone());
                            }
                            let disabled = ui.add_enabled(
                                false,
                                egui::Button::new(RichText::new("连接（B06/B07 接入）").font(font_ui(13.0)).color(p.text_faint))
                                    .fill(p.button)
                                    .stroke(Stroke::new(1.0, p.border))
                                    .corner_radius(CornerRadius::same(7))
                                    .min_size(Vec2::new(0.0, 32.0)),
                            );
                            let _ = disabled.on_hover_text("真实数据库驱动与连接将在 B06/B07 批次接入；当前不提供连接测试");
                        });
                    });
            },
        );
    }
}

fn db_row(ui: &mut Ui, p: &Palette, label: &str, value: &str) {
    ui.label(RichText::new(label).font(font_ui(12.2)).color(p.text_muted));
    ui.add(
        egui::Label::new(RichText::new(value).font(font_ui(12.8)).color(p.text))
            .wrap_mode(egui::TextWrapMode::Wrap),
    );
    ui.end_row();
}

fn flow_step(ui: &mut Ui, p: &Palette, number: &str, title: &str, desc: &str) {
    ui.horizontal(|ui| {
        let (circle, _) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
        ui.painter()
            .circle_filled(circle.center(), 11.0, p.accent_soft);
        ui.painter().text(
            circle.center(),
            egui::Align2::CENTER_CENTER,
            number,
            font_bold(11.0),
            p.accent_text,
        );
        ui.vertical(|ui| {
            ui.label(RichText::new(title).font(font_bold(12.5)).color(p.text));
            ui.add(
                egui::Label::new(RichText::new(desc).font(font_ui(11.5)).color(p.text_muted))
                    .wrap_mode(egui::TextWrapMode::Wrap),
            );
        });
    });
    ui.add_space(8.0);
}
