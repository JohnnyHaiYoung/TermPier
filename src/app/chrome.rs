//! Top bar and status bar rendering.

use super::widgets::*;
use super::{static_action_id, TermPierApp, DATABASE_ENTRY_ENABLED};
use crate::config::display_host_address;
use crate::layout::Side;
use crate::model::*;
use crate::shortcuts::action_ids;
use crate::ssh::SshStatus;
use crate::theme::*;
use egui::{Align, Color32, CornerRadius, Layout, RichText, Sense, Stroke, Ui, Vec2};

impl TermPierApp {
    pub(super) fn top_bar(&mut self, ui: &mut Ui, p: &Palette) {
        let modal_open = self.dialog.is_some() || self.settings_open;
        if modal_open {
            ui.disable();
        }
        let full_width = ui.max_rect().width();
        let compact = full_width < 1240.0;
        let very_compact = full_width < 1080.0;
        let bar_rect = ui.max_rect();
        ui.painter().hline(
            bar_rect.x_range(),
            bar_rect.bottom() - 0.5,
            Stroke::new(1.0, p.border),
        );

        // Snapshot data needed for labels before interacting with self.
        let active_host = self.active_host.clone().filter(|_| self.mode == Mode::Ssh);
        // A real workspace may be an independent connection whose runtime id is
        // `config_host#independent-N`. Resolve its owning config host and live
        // status from the workspace itself, never from a selected row guess.
        let active_real_status = active_host
            .as_deref()
            .and_then(|id| self.real_ssh.workspaces.get(id))
            .map(|ws| ws.status.clone());
        let active_config_host_id = active_host
            .as_deref()
            .and_then(|id| self.real_ssh.workspaces.get(id))
            .map(|ws| ws.config_host_id.clone());
        let target_host: Option<SshHostConfig> = if self.mode == Mode::Ssh {
            active_config_host_id
                .as_deref()
                .and_then(|id| self.config.host(id).cloned())
                .or_else(|| {
                    active_host
                        .as_deref()
                        .and_then(|id| self.config.host(id).cloned())
                })
                .or_else(|| {
                    self.selected_ssh_host
                        .as_deref()
                        .and_then(|id| self.config.host(id).cloned())
                })
        } else {
            None
        };
        let target_group_path = target_host
            .as_ref()
            .and_then(|h| h.group_id.as_deref())
            .map(|id| self.config.group_path(id))
            .unwrap_or_else(|| "未分组".to_string());
        let is_demo_workspace = active_host
            .as_deref()
            .and_then(demo_host_exists)
            .unwrap_or(false);
        let workspace_generation = active_host
            .as_deref()
            .and_then(|id| self.runtime.generation(id));
        let focus_active = active_host
            .as_deref()
            .map(|h| self.focus_hosts.contains(h))
            .unwrap_or(false);
        let prefs = active_host
            .as_deref()
            .map(|h| self.layout_for(h))
            .unwrap_or_default();
        let drawer_left = self.open_drawer == Some(Side::Left);
        let drawer_right = self.open_drawer == Some(Side::Right);
        let _ = workspace_generation;
        // host switcher rect must be recorded every frame for outside-click dismissal.
        self.switcher_button_rect = None;

        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(8.0, 0.0);
            ui.add_space(10.0);

            // The adjacent wordmark provides the accessible name.
            let (mark_rect, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
            egui::Image::new(&self.brand_mark).paint_at(ui, mark_rect);
            ui.label(
                RichText::new("TermPier")
                    .font(font_bold(15.5))
                    .color(p.text),
            );
            if !compact {
                ui.label(
                    RichText::new("栈港")
                        .font(font_ui(11.0))
                        .color(p.text_faint),
                );
            }
            ui.add_space(4.0);
            let (line_rect, _) = ui.allocate_exact_size(Vec2::new(1.0, 20.0), Sense::hover());
            ui.painter().rect_filled(line_rect, 0.0, p.border);
            ui.add_space(2.0);

            // SSH / Database mode switch.
            // M1-01：数据库入口已退出 1.0 产品界面，一级导航只保留 SSH。
            // 旧数据库配置数据与内部 Mode::Database 实现继续只读保留。
            for (mode, label) in [(Mode::Ssh, "SSH 终端"), (Mode::Database, "数据库")] {
                if mode == Mode::Database && !DATABASE_ENTRY_ENABLED {
                    continue;
                }
                let selected = self.mode == mode;
                let response = ui.add(
                    egui::Button::new(
                        RichText::new(label)
                            .font(if selected {
                                font_bold(12.8)
                            } else {
                                font_ui(12.8)
                            })
                            .color(if selected {
                                p.accent_text
                            } else {
                                p.text_muted
                            }),
                    )
                    .fill(if selected {
                        p.accent_soft
                    } else {
                        Color32::TRANSPARENT
                    })
                    .stroke(Stroke::NONE)
                    .corner_radius(CornerRadius::same(7))
                    .min_size(Vec2::new(70.0, 30.0)),
                );
                if response.clicked() {
                    self.switch_mode(mode);
                }
            }
            ui.add_space(2.0);

            if self.mode == Mode::Ssh {
                // Host switcher, which also hosts group management for SSH.
                let switch_label = match &target_host {
                    Some(host) => {
                        if very_compact {
                            format!("{}  ▾", host.name)
                        } else if self.selected_ssh_host.as_deref() == Some(host.id.as_str())
                            && !is_demo_workspace
                            && active_real_status.is_none()
                        {
                            format!("{} / {}  ·  未连接  ▾", target_group_path, host.name)
                        } else {
                            format!("{} / {}  ▾", target_group_path, host.name)
                        }
                    }
                    None => {
                        if very_compact {
                            "添加主机  ▾".to_string()
                        } else {
                            "尚未添加主机  ▾".to_string()
                        }
                    }
                };
                let max_switch = if very_compact {
                    122.0
                } else if compact {
                    170.0
                } else {
                    250.0
                };
                let label = truncate_to_width(ui, &switch_label, font_ui(12.8), max_switch);
                let switch_resp = ui
                    .add(
                        egui::Button::new(RichText::new(label).font(font_ui(12.8)).color(p.text))
                            .fill(p.surface)
                            .stroke(Stroke::new(1.0, p.border))
                            .corner_radius(CornerRadius::same(7))
                            .min_size(Vec2::new(0.0, 30.0)),
                    )
                    .on_hover_text("主机切换器：按分组选择主机；右键或 ⋯ 管理分组与配置");
                self.switcher_button_rect = Some(switch_resp.rect);
                if switch_resp.clicked() {
                    self.close_menu();
                    self.open_drawer = None;
                    if self.host_switcher_open {
                        self.host_switcher_open = false;
                        self.switcher_rect = None;
                    } else {
                        self.host_switcher_open = true;
                        self.switcher_anchor =
                            Some([switch_resp.rect.left(), switch_resp.rect.bottom() + 6.0]);
                        self.switcher_rect = None;
                    }
                }

                if let Some(host) = &target_host {
                    env_chip(ui, p, host.env);
                    if !very_compact {
                        let identity = format!(
                            "{}@{}  {}:{}",
                            host.username,
                            host.name,
                            display_host_address(&host.address),
                            host.port
                        );
                        let identity = truncate_to_width(
                            ui,
                            &identity,
                            font_ui(12.2),
                            if compact { 150.0 } else { 240.0 },
                        );
                        ui.label(
                            RichText::new(identity)
                                .font(font_ui(12.2))
                                .color(p.text_muted),
                        );
                        if is_demo_workspace {
                            chip(ui, p, "演示会话", p.ok, p.ok_soft)
                                .on_hover_text("演示模式中的模拟登录态；不是真实 SSH 连接");
                        } else if let Some(status) = &active_real_status {
                            let (label, fg, bg, hover) = match status {
                                SshStatus::Connected => {
                                    ("已连接", p.ok, p.ok_soft, "真实 SSH 工作区已连接")
                                }
                                SshStatus::Connecting
                                | SshStatus::VerifyingHostKey
                                | SshStatus::Authenticating => (
                                    "连接中…",
                                    p.warn,
                                    p.warn_soft,
                                    "真实 SSH 工作区正在建立连接",
                                ),
                                SshStatus::Interrupted { .. } => {
                                    ("已中断", p.danger, p.danger_soft, "真实 SSH 连接已中断")
                                }
                                SshStatus::Failed { .. } => {
                                    ("连接失败", p.danger, p.danger_soft, "真实 SSH 连接失败")
                                }
                                SshStatus::Closed => (
                                    "连接已关闭",
                                    p.warn,
                                    p.warn_soft,
                                    "真实 SSH 连接已关闭；可重新登录",
                                ),
                            };
                            chip(ui, p, label, fg, bg).on_hover_text(hover);
                        } else {
                            chip(ui, p, "未连接", p.warn, p.warn_soft)
                                .on_hover_text("未连接：在主机卡片点击「连接…」发起 SSH 登录");
                        }
                    }
                }
            } else if DATABASE_ENTRY_ENABLED {
                let selected_db = self
                    .selected_db
                    .as_deref()
                    .and_then(|id| self.config.db_config(id).cloned());
                match selected_db {
                    Some(db) => {
                        let label = truncate_to_width(
                            ui,
                            &db.name,
                            font_ui(12.8),
                            if compact { 140.0 } else { 220.0 },
                        );
                        ui.label(RichText::new(label).font(font_bold(12.8)).color(p.text));
                        chip(ui, p, db.engine.label(), p.accent_text, p.accent_soft);
                        chip(ui, p, "未连接", p.warn, p.warn_soft);
                    }
                    None => {
                        ui.label(
                            RichText::new("无数据库连接")
                                .font(font_ui(12.5))
                                .color(p.text_muted),
                        );
                    }
                }
            }

            // Right-aligned toolbar.
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(10.0);
                let settings = toggle_chip(ui, p, "设置", self.settings_open, true)
                    .on_hover_text("设置（主题、终端字号、隐藏文件、布局恢复、快捷键）");
                if settings.clicked() {
                    if self.settings_open {
                        self.close_settings();
                    } else {
                        // M1-07: the real settings button dispatches the same
                        // registered action as Ctrl+, (Button trigger, same gate).
                        let action = static_action_id(action_ids::SETTINGS_OPEN);
                        self.dispatch_button_action(&action, None, ui.ctx());
                    }
                }
                let has_workspace = active_host.is_some();
                if self.mode == Mode::Ssh && has_workspace {
                    let active_host_id = active_host.clone().unwrap_or_default();
                    let focus = toggle_chip(ui, p, "专注", focus_active, true).on_hover_text(
                        "专注模式：临时收起两侧；退出恢复进入前的组合（Esc 也可退出）",
                    );
                    if focus.clicked() {
                        self.toggle_focus(&active_host_id);
                    }
                    let plan = crate::layout::compute_layout(
                        full_width,
                        prefs,
                        focus_active,
                        self.terminal_min_width,
                    );
                    let system =
                        toggle_chip(ui, p, "系统", plan.right_inline || drawer_right, true)
                            .on_hover_text(if plan.right_adaptive_hidden {
                                "窗口较窄，点击可打开或收起系统抽屉"
                            } else {
                                "系统面板：显示或隐藏；可拖动分隔线调宽，双击分隔线复位"
                            });
                    if system.clicked() {
                        self.on_sidebar_button(Side::Right, ui.ctx());
                    }
                    let files = toggle_chip(ui, p, "文件", plan.left_inline || drawer_left, true)
                        .on_hover_text(if plan.left_adaptive_hidden {
                            "窗口较窄，点击可打开或收起文件抽屉"
                        } else {
                            "文件面板：显示或隐藏；可拖动分隔线调宽，双击分隔线复位"
                        });
                    if files.clicked() {
                        self.on_sidebar_button(Side::Left, ui.ctx());
                    }
                    // In focus mode the sidebar buttons remain visible recovery entry points.
                }
                if self.demo && !very_compact {
                    let _ = demo_badge(ui, p);
                }
            });
        });
    }

    pub(super) fn status_bar(&mut self, ui: &mut Ui, p: &Palette) {
        let rect = ui.max_rect();
        ui.painter()
            .hline(rect.x_range(), rect.top() + 0.5, Stroke::new(1.0, p.border));
        let small = |text: String| RichText::new(text).font(font_ui(11.2)).color(p.text_muted);

        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(9.0, 0.0);
            ui.add_space(12.0);
            match self.mode {
                Mode::Ssh => {
                    if let Some(host_id) = self.active_workspace_host().map(str::to_string) {
                        let real_meta = self.real_ssh.workspaces.get(&host_id).cloned();
                        let host = self.config.host(&host_id).cloned();
                        let ws = self.runtime.workspace(&host_id);
                        let (generation, terminal_count, active_cols, active_rows, discarded) =
                            match ws {
                                Some(ws) => (
                                    ws.generation,
                                    ws.terminals.len(),
                                    ws.active_terminal().map(|t| t.cols).unwrap_or(0),
                                    ws.active_terminal().map(|t| t.rows).unwrap_or(0),
                                    ws.discarded_events,
                                ),
                                None => (0, 0, 0, 0, 0),
                            };
                        let user = real_meta
                            .as_ref()
                            .map(|m| m.username.as_str())
                            .or(host.as_ref().map(|h| h.username.as_str()))
                            .unwrap_or("user");
                        let name = real_meta
                            .as_ref()
                            .map(|m| m.display_name.as_str())
                            .or(host.as_ref().map(|h| h.name.as_str()))
                            .unwrap_or("host");
                        ui.label(
                            RichText::new(format!("{user}@{name}"))
                                .font(font_ui(11.5))
                                .color(p.text),
                        );
                        if let Some(meta) = &real_meta {
                            ui.label(small(format!(
                                "· {}",
                                super::real_ssh::status_text(&meta.status)
                            )));
                        } else {
                            ui.label(small("· 模拟登录（演示）".to_string()));
                        }
                        ui.label(small("·".to_string()));
                        ui.label(small(format!("代际 {generation}")));
                        ui.label(small("·".to_string()));
                        ui.label(small(format!("{terminal_count} 个终端")));
                        ui.label(small("·".to_string()));
                        ui.label(small("UTF-8".to_string()));
                        ui.label(small("·".to_string()));
                        if terminal_count > 0 {
                            ui.label(small(format!("{active_cols}×{active_rows}")));
                        } else {
                            ui.label(small("无活动页签".to_string()));
                        }
                        if discarded > 0 {
                            ui.label(small("·".to_string()));
                            ui.label(
                                RichText::new(format!("已隔离 {discarded} 条旧事件"))
                                    .font(font_ui(11.2))
                                    .color(p.warn),
                            );
                        }
                    } else if let Some(host) = self
                        .selected_ssh_host
                        .as_deref()
                        .and_then(|id| self.config.host(id).cloned())
                    {
                        ui.label(small(format!(
                            "{}@{}:{}",
                            host.username,
                            display_host_address(&host.address),
                            host.port
                        )));
                        ui.label(small("· 未连接".to_string()));
                        ui.label(small("· UTF-8".to_string()));
                        ui.label(small("· —".to_string()));
                    } else {
                        ui.label(small("未连接 · 尚无 SSH 主机".to_string()));
                        ui.label(small(
                            "· 使用「添加 SSH 主机」创建本机配置（不会联网）".to_string(),
                        ));
                    }
                }
                Mode::Database if DATABASE_ENTRY_ENABLED => {
                    let count = self.config.db_configs.len();
                    if count == 0 {
                        ui.label(small("数据库 · 暂无连接".to_string()));
                    } else {
                        ui.label(small(format!("数据库 · {count} 个配置 · 全部未连接")));
                    }
                    ui.label(small("· 本地配置，不启动驱动".to_string()));
                }
                // M1-01：数据库入口退出后不再显示数据库状态栏。
                Mode::Database => {}
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(12.0);
                if self.demo {
                    ui.label(
                        RichText::new("演示模式 · 未联网")
                            .font(font_bold(11.2))
                            .color(p.demo),
                    );
                    ui.label(small("·".to_string()));
                }
                if !self.demo {
                    ui.label(small(self.profile.label().to_string()));
                    ui.label(small("·".to_string()));
                }
                ui.label(small(format!("TermPier {}", crate::VERSION)));
            });
        });
    }
}

fn demo_host_exists(host_id: &str) -> Option<bool> {
    Some(crate::demo::host_info(host_id).is_some())
}
