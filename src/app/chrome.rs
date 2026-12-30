//! Top bar and status bar rendering (GATE-UI-H5-PRE §4 / §6.5).

use super::icons::{paint_icon, UiIcon, ICON_BOX, ICON_STROKE};
use super::widgets::*;
use super::{static_action_id, TermPierApp};
use crate::config::display_host_address;
use crate::layout::Side;
use crate::model::*;
use crate::shortcuts::action_ids;
use crate::ssh::SshStatus;
use crate::theme::*;
use egui::{
    pos2, Align, Align2, CornerRadius, Layout, Rect, RichText, Sense, Stroke, StrokeKind, Ui,
    UiBuilder, Vec2,
};

impl TermPierApp {
    pub(super) fn top_bar(&mut self, ui: &mut Ui, p: &Palette) {
        let modal_open = self.dialog.is_some() || self.settings_open;
        if modal_open {
            ui.disable();
        }
        let bar_rect = ui.max_rect();
        ui.painter().rect_filled(bar_rect, 0.0, p.panel);
        ui.painter().hline(
            bar_rect.x_range(),
            bar_rect.bottom() - 0.5,
            Stroke::new(1.0, p.line),
        );
        record_rect(ui, "topbar", bar_rect);

        let full_width = bar_rect.width();
        // The top bar is a workspace surface only when the runtime really has an
        // active workspace. On the server catalog (no runtime workspace) the host
        // switcher and the layout group must not render, even if a row is selected.
        let workspace_id = self.active_workspace_host().map(str::to_string);
        if workspace_id.is_none() {
            // Leaving the workspace must also drop a host switcher menu that was
            // opened from the workspace top bar; the catalog has no switcher.
            self.host_switcher_open = false;
            self.switcher_rect = None;
        }
        let is_demo_workspace = workspace_id
            .as_deref()
            .map(|id| self.demo && crate::demo::host_info(id).is_some())
            .unwrap_or(false);
        let real_workspace = workspace_id
            .as_deref()
            .and_then(|id| self.real_ssh.workspaces.get(id))
            .map(|ws| {
                (
                    ws.status.clone(),
                    ws.config_host_id.clone(),
                    ws.username.clone(),
                    ws.display_name.clone(),
                    ws.host.clone(),
                    ws.port,
                )
            });
        let config_host_id = real_workspace
            .as_ref()
            .map(|(_, config_host_id, ..)| config_host_id.clone())
            .or_else(|| workspace_id.clone());
        let configured_host = config_host_id
            .as_deref()
            .and_then(|id| self.config.host(id).cloned());
        // Host switcher identity is `user@hostName` (config host.name), never the
        // address:port pair. The full address:port identity lives in the status bar.
        let switcher_identity = workspace_id.as_ref().map(|id| {
            let username = real_workspace
                .as_ref()
                .map(|(_, _, username, ..)| username.clone())
                .or_else(|| configured_host.as_ref().map(|h| h.username.clone()))
                .unwrap_or_else(|| "user".to_string());
            let host_name = configured_host
                .as_ref()
                .map(|h| h.name.clone())
                .or_else(|| {
                    real_workspace
                        .as_ref()
                        .map(|(_, _, _, display_name, ..)| display_name.clone())
                })
                .unwrap_or_else(|| id.clone());
            format!("{username}@{host_name}")
        });
        let connected = match &real_workspace {
            Some((status, ..)) => matches!(status, SshStatus::Connected),
            None => is_demo_workspace,
        };
        let switcher_env = configured_host
            .as_ref()
            .map(|h| h.env)
            .filter(|env| *env != EnvTag::Unmarked);
        let switcher_tag = if switcher_env.is_some() {
            None
        } else {
            configured_host
                .as_ref()
                .and_then(|h| self.config.host_tag_names(h).into_iter().next())
        };
        let focus_active = workspace_id
            .as_deref()
            .map(|h| self.focus_hosts.contains(h))
            .unwrap_or(false);
        let prefs = workspace_id
            .as_deref()
            .map(|h| self.layout_for(h))
            .unwrap_or_default();
        let drawer_left = self.open_drawer == Some(Side::Left);
        let drawer_right = self.open_drawer == Some(Side::Right);
        let plan =
            crate::layout::compute_layout(full_width, prefs, focus_active, self.terminal_min_width);
        // host switcher rect must be recorded every frame for outside-click dismissal.
        self.switcher_button_rect = None;

        let inner = Rect::from_min_max(
            pos2(bar_rect.left() + 16.0, bar_rect.top()),
            pos2(bar_rect.right() - 16.0, bar_rect.bottom()),
        );
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(inner)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(12.0, 0.0);

                // Logo: vector mark + wordmark only (no subtitle, no image asset).
                let logo_font = font_bold(18.5);
                let word_w = text_width(ui, "TermPier", logo_font.clone());
                let (logo_rect, logo_resp) =
                    ui.allocate_exact_size(Vec2::new(31.0 + 9.0 + word_w, 32.0), Sense::hover());
                let logo_icon = Rect::from_center_size(
                    pos2(logo_rect.left() + 15.5, logo_rect.center().y),
                    Vec2::splat(26.0),
                );
                paint_icon(ui.painter(), logo_icon, UiIcon::Logo, p.text, ICON_STROKE);
                ui.painter().text(
                    pos2(logo_rect.left() + 40.0, logo_rect.center().y),
                    Align2::LEFT_CENTER,
                    "TermPier",
                    logo_font,
                    p.text,
                );
                logo_resp.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::Label, true, "TermPier")
                });
                record_rect(ui, "topbar.logo", logo_rect);

                // `.seg`: only the real SSH entry exists (local shell is M3).
                let seg_font = font_ui(13.0);
                let ssh_w = text_width(ui, "SSH", seg_font.clone());
                let ssh_button_w = 14.0 * 2.0 + ICON_BOX + 6.0 + ssh_w;
                let seg_enabled = ui.is_enabled();
                let seg_sense = if seg_enabled {
                    Sense::click()
                } else {
                    Sense::hover()
                };
                let (seg_rect, seg_resp) =
                    ui.allocate_exact_size(Vec2::new(ssh_button_w + 6.0, 34.0), seg_sense);
                let seg_radius = CornerRadius::same(8);
                ui.painter().rect_filled(seg_rect, seg_radius, p.bg);
                ui.painter().rect_stroke(
                    seg_rect,
                    seg_radius,
                    Stroke::new(1.0, p.line),
                    StrokeKind::Inside,
                );
                let ssh_rect = seg_rect.shrink(3.0);
                ui.painter()
                    .rect_filled(ssh_rect, CornerRadius::same(6), p.selected);
                let ssh_icon = Rect::from_center_size(
                    pos2(ssh_rect.left() + 14.0 + ICON_BOX * 0.5, ssh_rect.center().y),
                    Vec2::splat(ICON_BOX),
                );
                paint_icon(ui.painter(), ssh_icon, UiIcon::Term, p.blue, ICON_STROKE);
                ui.painter().text(
                    pos2(ssh_icon.right() + 6.0, ssh_rect.center().y),
                    Align2::LEFT_CENTER,
                    "SSH",
                    seg_font,
                    p.blue,
                );
                seg_resp.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "SSH")
                });
                record_rect(ui, "topbar.seg", seg_rect);
                record_rect(ui, "topbar.seg.ssh", ssh_rect);
                if seg_enabled && seg_resp.clicked() {
                    // Only the real SSH segment exists; activating it is a no-op in
                    // the SSH workspace but still uses the real mode entry point.
                    self.switch_mode(Mode::Ssh);
                }

                if let (Some(_), Some(identity)) = (&workspace_id, &switcher_identity) {
                    topbar_vline(ui, p);

                    // Single host switcher (H5 #hostSwitcher): status dot + user@hostName
                    // + vector chevron + optional compact env/first-tag badge.
                    let identity_font = font_ui(14.0);
                    let max_identity_w = (full_width * 0.34).max(120.0);
                    let shown_identity =
                        truncate_to_width(ui, identity, identity_font.clone(), max_identity_w);
                    let identity_w = text_width(ui, &shown_identity, identity_font.clone());
                    let badge_text = switcher_env
                        .map(|env| env.label().to_string())
                        .or_else(|| switcher_tag.clone());
                    let badge_font = font_ui(11.0);
                    let badge_size = badge_text.as_ref().map(|text| {
                        Vec2::new(text_width(ui, text, badge_font.clone()) + 12.0, 18.0)
                    });
                    let mut switcher_w = 10.0 + 8.0 + 8.0 + identity_w + 6.0 + 14.0 + 10.0;
                    if let Some(size) = badge_size {
                        switcher_w += 6.0 + size.x;
                    }
                    let enabled = ui.is_enabled();
                    let sense = if enabled {
                        Sense::click()
                    } else {
                        Sense::hover()
                    };
                    let (switch_rect, switch_resp) =
                        ui.allocate_exact_size(Vec2::new(switcher_w, 32.0), sense);
                    let hovered = enabled && switch_resp.hovered();
                    let switch_radius = CornerRadius::same(6);
                    ui.painter().rect_filled(
                        switch_rect,
                        switch_radius,
                        if hovered { p.hover } else { p.strip },
                    );
                    ui.painter().rect_stroke(
                        switch_rect,
                        switch_radius,
                        Stroke::new(1.0, p.line),
                        StrokeKind::Inside,
                    );
                    let mut x = switch_rect.left() + 10.0;
                    let dot_rect = Rect::from_center_size(
                        pos2(x + 4.0, switch_rect.center().y),
                        Vec2::splat(8.0),
                    );
                    ui.painter().circle_filled(
                        dot_rect.center(),
                        4.0,
                        if connected { p.green } else { p.faint },
                    );
                    record_rect(ui, "hostSwitcher.status_dot", dot_rect);
                    record_rect(
                        ui,
                        if connected {
                            "hostSwitcher.connected"
                        } else {
                            "hostSwitcher.disconnected"
                        },
                        dot_rect,
                    );
                    x += 8.0 + 8.0;
                    ui.painter().text(
                        pos2(x, switch_rect.center().y),
                        Align2::LEFT_CENTER,
                        &shown_identity,
                        identity_font,
                        p.text,
                    );
                    x += identity_w + 6.0;
                    let chevron_rect = Rect::from_center_size(
                        pos2(x + 7.0, switch_rect.center().y),
                        Vec2::splat(14.0),
                    );
                    paint_icon(
                        ui.painter(),
                        chevron_rect,
                        UiIcon::ChevronDown,
                        p.muted,
                        ICON_STROKE,
                    );
                    x += 14.0;
                    if let (Some(text), Some(size)) = (badge_text.as_deref(), badge_size) {
                        x += 6.0;
                        let badge_rect = Rect::from_min_size(
                            pos2(x, switch_rect.center().y - size.y * 0.5),
                            size,
                        );
                        let (fg, bg) = if let Some(env) = switcher_env {
                            env_colors(p, env)
                        } else {
                            (p.muted, p.soft)
                        };
                        ui.painter()
                            .rect_filled(badge_rect, CornerRadius::same(4), bg);
                        ui.painter().text(
                            badge_rect.center(),
                            Align2::CENTER_CENTER,
                            text,
                            badge_font,
                            fg,
                        );
                        record_rect(ui, "hostSwitcher.badge", badge_rect);
                    }
                    let switch_resp = if enabled {
                        switch_resp
                            .on_hover_text("主机切换器：按分组选择主机；右键或 ⋯ 管理分组与配置")
                    } else {
                        switch_resp
                    };
                    switch_resp.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, "主机切换器")
                    });
                    record_rect(ui, "hostSwitcher", switch_rect);
                    self.switcher_button_rect = Some(switch_rect);
                    if enabled && switch_resp.clicked() {
                        self.close_menu();
                        self.open_drawer = None;
                        if self.host_switcher_open {
                            self.host_switcher_open = false;
                            self.switcher_rect = None;
                        } else {
                            self.host_switcher_open = true;
                            self.switcher_anchor =
                                Some([switch_rect.left(), switch_rect.bottom() + 6.0]);
                            self.switcher_rect = None;
                        }
                    }
                }

                // Right-aligned toolbar: [theme vline] [layout] [vline] theme settings.
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(12.0, 0.0);
                    let settings = ic_button(ui, p, UiIcon::Gear, "设置", false);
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
                    let theme_icon = if p.dark { UiIcon::Sun } else { UiIcon::Moon };
                    let theme = ic_button(ui, p, theme_icon, "主题切换", false);
                    if theme.clicked() {
                        // Reuse the single-setting save pipeline: new draft -> validate ->
                        // persist -> apply -> emit saved. It refuses while a settings
                        // draft is open, so the user's unsaved edits are never bypassed.
                        let target = if p.dark {
                            ThemeSetting::Light
                        } else {
                            ThemeSetting::Dark
                        };
                        let _ = self.apply_single_setting_change(ui.ctx(), |snapshot| {
                            snapshot.appearance.theme = target;
                        });
                    }
                    if workspace_id.is_some() {
                        // H5 `.catalog-view .vline { display:none }`: the catalog keeps
                        // only theme + settings; vlines belong to the workspace top bar.
                        topbar_vline(ui, p);
                        let focus = toggle_button(ui, p, UiIcon::Focus, "专注", focus_active)
                            .on_hover_text(
                                "专注模式：临时收起两侧；退出恢复进入前的组合（Esc 也可退出）",
                            );
                        record_toggle_state(ui, "专注", focus_active, focus.rect);
                        if focus.clicked() {
                            if let Some(host_id) = workspace_id.clone() {
                                self.toggle_focus(&host_id);
                            }
                        }
                        // H5 #layout gap is 4px inside the group and 12px to the vline.
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let system_active = plan.right_inline || drawer_right;
                        let system =
                            toggle_button(ui, p, UiIcon::PanelRight, "系统", system_active)
                                .on_hover_text(if plan.right_adaptive_hidden {
                                    "窗口较窄，点击可打开或收起系统抽屉"
                                } else {
                                    "系统面板：显示或隐藏；可拖动分隔线调宽，双击分隔线复位"
                                });
                        record_toggle_state(ui, "系统", system_active, system.rect);
                        if system.clicked() {
                            self.on_sidebar_button(Side::Right, ui.ctx());
                        }
                        let files_active = plan.left_inline || drawer_left;
                        let files = toggle_button(ui, p, UiIcon::PanelLeft, "文件", files_active)
                            .on_hover_text(if plan.left_adaptive_hidden {
                                "窗口较窄，点击可打开或收起文件抽屉"
                            } else {
                                "文件面板：显示或隐藏；可拖动分隔线调宽，双击分隔线复位"
                            });
                        record_toggle_state(ui, "文件", files_active, files.rect);
                        if files.clicked() {
                            self.on_sidebar_button(Side::Left, ui.ctx());
                        }
                    }
                });
            },
        );
    }

    pub(super) fn status_bar(&mut self, ui: &mut Ui, p: &Palette) {
        let bar_rect = ui.max_rect();
        ui.painter().rect_filled(bar_rect, 0.0, p.strip);
        ui.painter().hline(
            bar_rect.x_range(),
            bar_rect.top() + 0.5,
            Stroke::new(1.0, p.line),
        );
        record_rect(ui, "statusbar", bar_rect);

        let workspace_id = self.active_workspace_host().map(str::to_string);
        let real_ws = workspace_id
            .as_deref()
            .and_then(|id| self.real_ssh.workspaces.get(id))
            .map(|ws| {
                (
                    ws.status.clone(),
                    ws.username.clone(),
                    ws.host.clone(),
                    ws.port,
                    ws.config_host_id.clone(),
                )
            });
        let is_demo_workspace = workspace_id
            .as_deref()
            .map(|id| self.demo && crate::demo::host_info(id).is_some())
            .unwrap_or(false);
        let connected = match &real_ws {
            Some((status, ..)) => matches!(status, SshStatus::Connected),
            None => is_demo_workspace,
        };
        let mut identity: Option<(String, String, u16)> = real_ws
            .as_ref()
            .map(|ws| (ws.1.clone(), display_host_address(&ws.2).to_string(), ws.3));
        if identity.is_none() && self.mode == Mode::Ssh {
            let config_id = real_ws
                .as_ref()
                .map(|ws| ws.4.clone())
                .or_else(|| workspace_id.clone())
                .or_else(|| self.selected_ssh_host.clone());
            identity = config_id
                .as_deref()
                .and_then(|id| self.config.host(id))
                .map(|h| {
                    (
                        h.username.clone(),
                        display_host_address(&h.address).to_string(),
                        h.port,
                    )
                });
        }
        let status_word = if connected { "已连接" } else { "未连接" };
        let detail = if let Some(ws) = &real_ws {
            if connected {
                "真实 SSH 工作区已连接".to_string()
            } else {
                super::real_ssh::status_text(&ws.0)
            }
        } else if is_demo_workspace {
            "演示模式中的模拟登录态；不是真实 SSH 连接".to_string()
        } else if identity.is_some() {
            "未连接：在服务器总览选择主机发起 SSH 登录".to_string()
        } else {
            "当前没有活动工作区".to_string()
        };
        let active_size = workspace_id
            .as_deref()
            .and_then(|id| self.runtime.workspace(id))
            .and_then(|ws| ws.active_terminal())
            .map(|t| (t.cols, t.rows))
            .filter(|(cols, rows)| *cols > 0 && *rows > 0);
        let transfer_counts = if self.real_ssh.transfers.is_empty() {
            None
        } else {
            let running = self
                .real_ssh
                .transfers
                .iter()
                .filter(|t| matches!(t.state, super::real_transfer::TransferTaskState::Running))
                .count();
            let active = self
                .real_ssh
                .transfers
                .iter()
                .filter(|t| is_active_transfer_state(t.state))
                .count();
            Some((running, active))
        };

        let inner = Rect::from_min_max(
            pos2(bar_rect.left() + 14.0, bar_rect.top()),
            pos2(bar_rect.right() - 14.0, bar_rect.bottom()),
        );
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(inner)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(12.0, 0.0);
                let text_font = font_ui(12.0);
                let word_w = text_width(ui, status_word, text_font.clone());
                let (state_rect, state_resp) =
                    ui.allocate_exact_size(Vec2::new(20.0 + word_w, 20.0), Sense::hover());
                if connected {
                    let dot_center = pos2(state_rect.left() + 4.0, state_rect.center().y);
                    ui.painter().circle_filled(dot_center, 4.0, p.green);
                } else {
                    let lock_rect = Rect::from_center_size(
                        pos2(state_rect.left() + 7.0, state_rect.center().y),
                        Vec2::splat(14.0),
                    );
                    paint_icon(ui.painter(), lock_rect, UiIcon::Lock, p.faint, ICON_STROKE);
                }
                ui.painter().text(
                    pos2(state_rect.left() + 20.0, state_rect.center().y),
                    Align2::LEFT_CENTER,
                    status_word,
                    text_font,
                    p.faint,
                );
                let state_resp = state_resp.on_hover_text(detail);
                state_resp.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::Label, true, status_word)
                });
                record_rect(ui, "statusbar.state", state_rect);
                record_rect(
                    ui,
                    if connected {
                        "statusbar.connected"
                    } else {
                        "statusbar.disconnected"
                    },
                    state_rect,
                );
                if let Some((user, host, port)) = &identity {
                    ui.label(
                        RichText::new(format!("{user}@{host}:{port}"))
                            .font(font_mono(12.0))
                            .color(p.muted),
                    );
                }
                let (divider, _) = ui.allocate_exact_size(Vec2::new(1.0, 12.0), Sense::hover());
                ui.painter().rect_filled(divider, 0.0, p.line);
                ui.label(RichText::new("UTF-8").font(font_ui(12.0)).color(p.faint));

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(12.0, 0.0);
                    if let Some((running, active)) = transfer_counts {
                        ui.label(
                            RichText::new(format!("传输 {running}/{active}"))
                                .font(font_ui(12.0))
                                .color(p.faint),
                        );
                    }
                    if let Some((cols, rows)) = active_size {
                        let size = ui.label(
                            RichText::new(format!("{cols}×{rows}"))
                                .font(font_mono(12.0))
                                .color(p.faint),
                        );
                        record_rect(ui, "statusbar.size", size.rect);
                    }
                });
            },
        );
    }
}

fn topbar_vline(ui: &mut Ui, p: &Palette) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(1.0, 18.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, p.line);
    record_rect(ui, "topbar.vline", rect);
}

fn record_toggle_state(ui: &Ui, label: &str, active: bool, rect: Rect) {
    record_rect(
        ui,
        format!(
            "topbar.toggle.{label}.{}",
            if active { "active" } else { "inactive" }
        ),
        rect,
    );
}

fn is_active_transfer_state(state: super::real_transfer::TransferTaskState) -> bool {
    use super::real_transfer::TransferTaskState;
    matches!(
        state,
        TransferTaskState::Queued
            | TransferTaskState::Running
            | TransferTaskState::Paused
            | TransferTaskState::Verifying
            | TransferTaskState::WaitingConflict
    )
}
