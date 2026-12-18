//! Right system-information panel. B01 shows explicitly labelled fictional demo
//! metrics only; no remote sampling or network activity occurs.

use super::widgets::*;
use super::SystemTab;
use super::TermPierApp;
use crate::demo;
use crate::menu::MenuTarget;
use crate::theme::*;
use egui::{
    Align, Color32, CornerRadius, Frame, Layout, Margin, RichText, ScrollArea, Stroke, Ui, Vec2,
};

impl TermPierApp {
    pub(super) fn system_panel(&mut self, ui: &mut Ui, p: &Palette, host_id: &str) {
        if self.real_ssh.contains(host_id) {
            let rect = ui.max_rect();
            self.real_system_panel(ui, p, host_id, rect);
            return;
        }
        let rect = ui.max_rect();
        ui.painter().rect_filled(rect, 0.0, p.panel);
        ui.painter().vline(
            rect.left() + 0.5,
            rect.y_range(),
            Stroke::new(1.0, p.border),
        );

        let Some(info) = demo::host_info(host_id) else {
            return;
        };
        let sys_scroll = self
            .runtime
            .workspace(host_id)
            .map(|ws| ws.system_scroll_y)
            .unwrap_or(0.0);

        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.label(
                RichText::new("系统信息")
                    .font(font_bold(14.0))
                    .color(p.text),
            );
            let _ = chip(ui, p, "模拟数据", p.warn, p.warn_soft).on_hover_text(
                "演示模式指标为虚构的静态样例，不是从真实主机采集；B05 才接入远端采样。",
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(8.0);
                let more = more_button(ui, p);
                if more.clicked() {
                    self.open_menu(
                        MenuTarget::SystemHeader {
                            host_id: host_id.to_string(),
                        },
                        [more.rect.left(), more.rect.bottom() + 2.0],
                    );
                }
            });
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.label(
                RichText::new(format!("{} · {} · {}", info.name, info.os, info.arch))
                    .font(font_ui(11.2))
                    .color(p.text_muted),
            );
        });
        ui.add_space(8.0);

        // Sub-tabs: only Overview has content in B01; the rest are honest placeholders.
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            ui.spacing_mut().item_spacing.x = 2.0;
            for (tab, label) in [
                (SystemTab::Overview, "概览"),
                (SystemTab::Processes, "进程"),
                (SystemTab::Docker, "Docker"),
                (SystemTab::Services, "服务"),
            ] {
                let selected = self.system_tab == tab;
                let resp = ui.add(
                    egui::Button::new(
                        RichText::new(label)
                            .font(if selected {
                                font_bold(11.8)
                            } else {
                                font_ui(11.8)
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
                    .corner_radius(CornerRadius::same(5))
                    .min_size(Vec2::new(0.0, 25.0)),
                );
                if resp.clicked() && !selected {
                    self.system_tab = tab;
                    if let Some(ws) = self.runtime.workspace_mut(host_id) {
                        ws.system_scroll_y = 0.0;
                    }
                }
            }
        });
        ui.add_space(4.0);
        let line_y = ui.cursor().top();
        ui.painter()
            .hline(rect.x_range(), line_y, Stroke::new(1.0, p.border));
        ui.add_space(2.0);

        let remaining = (rect.bottom() - ui.cursor().top() - 2.0).max(40.0);
        let tab = self.system_tab;
        let scroll_out = ScrollArea::vertical()
            .id_salt(("tp_system_scroll", host_id, tab_label(tab)))
            .auto_shrink([false, false])
            .max_height(remaining)
            .vertical_scroll_offset(sys_scroll)
            .show(ui, |ui| {
                if tab == SystemTab::Overview {
                    self.system_overview(ui, p, info);
                } else {
                    self.system_placeholder(ui, p, tab);
                }
            });
        if let Some(ws) = self.runtime.workspace_mut(host_id) {
            if self.system_tab == tab {
                ws.system_scroll_y = scroll_out.state.offset.y;
            }
        }
    }

    fn system_overview(&mut self, ui: &mut Ui, p: &Palette, info: &demo::DemoHostInfo) {
        Frame::new()
            .inner_margin(Margin { left: 14, right: 14, top: 10, bottom: 16 })
            .show(ui, |ui| {
                ui.set_width((ui.available_width()).max(120.0));
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 5.0);
                ui.label(RichText::new(info.name).font(font_bold(19.0)).color(p.text));
                ui.label(RichText::new(format!("{} · 虚构主机", info.os)).font(font_ui(11.8)).color(p.text_muted));
                ui.add_space(4.0);
                let _ = chip(ui, p, info.sample_label, p.demo, p.demo_soft);
                ui.add_space(4.0);
                info_row(ui, p, "内核", info.kernel);
                info_row(ui, p, "架构", info.arch);
                info_row(ui, p, "运行时间", info.uptime);
                ui.add_space(8.0);
                section_heading(ui, p, "资源概览（模拟）");
                metric_block(ui, p, "CPU", &format!("{}%", info.cpu_percent), info.cpu_percent as f32 / 100.0, if info.cpu_percent > 80 { p.warn } else { p.accent });
                metric_block(
                    ui,
                    p,
                    "内存",
                    &format!("{:.1} / {:.1} GiB", info.mem_used_gib, info.mem_total_gib),
                    info.mem_used_gib / info.mem_total_gib,
                    p.accent,
                );
                metric_block(
                    ui,
                    p,
                    "磁盘",
                    &format!("{} / {} GiB", info.disk_used_gib, info.disk_total_gib),
                    info.disk_used_gib as f32 / info.disk_total_gib as f32,
                    if info.disk_used_gib * 100 / info.disk_total_gib > 80 { p.warn } else { p.ok },
                );
                ui.add_space(4.0);
                info_row(ui, p, "网络 接收", info.net_rx);
                info_row(ui, p, "网络 发送", info.net_tx);
                info_row(ui, p, "负载", info.load);
                ui.add_space(10.0);
                Frame::new()
                    .fill(p.surface)
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.add(
                            egui::Label::new(
                                RichText::new("以上数值均为演示用虚构样例，不是真实采集结果。本批次不打开监控连接、不执行远端命令；真实采样与进程/Docker/服务视图将在 B05 接入。")
                                    .font(font_ui(11.2))
                                    .color(p.text_muted),
                            )
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                    });
            });
    }

    fn system_placeholder(&mut self, ui: &mut Ui, p: &Palette, tab: SystemTab) {
        let (title, body) = match tab {
            SystemTab::Processes => (
                "进程",
                "进程列表、搜索、详情与结束进程将在 B05 远端 Linux 批次接入。B01 不读取本机或远端进程，也不会发送任何信号。",
            ),
            SystemTab::Docker => (
                "Docker",
                "容器列表、资源用量与受限日志将在 B05 批次接入。B01 不调用 Docker、不读取容器信息。",
            ),
            SystemTab::Services => (
                "服务",
                "systemd 服务状态与日志将在 B05 批次接入。B01 不调用 systemctl，也不假定远端系统使用 systemd。",
            ),
            SystemTab::Overview => ("概览", ""),
        };
        Frame::new()
            .inner_margin(Margin {
                left: 14,
                right: 14,
                top: 18,
                bottom: 16,
            })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.add_space(20.0);
                paint_round_icon(
                    ui,
                    ui.cursor().min + Vec2::new(ui.available_width() * 0.5, 22.0),
                    22.0,
                    p,
                    "…",
                );
                ui.add_space(48.0);
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new(format!("{title} · 将在 B05 接入"))
                            .font(font_bold(14.5))
                            .color(p.text),
                    );
                    ui.add_space(6.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(body).font(font_ui(12.0)).color(p.text_muted),
                        )
                        .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                });
                ui.add_space(14.0);
                let _ = chip(
                    ui,
                    p,
                    "演示概览仍可在「概览」查看 · 全部为模拟数据",
                    p.warn,
                    p.warn_soft,
                );
            });
    }
}

fn tab_label(tab: SystemTab) -> &'static str {
    match tab {
        SystemTab::Overview => "overview",
        SystemTab::Processes => "processes",
        SystemTab::Docker => "docker",
        SystemTab::Services => "services",
    }
}

fn info_row(ui: &mut Ui, p: &Palette, label: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.add_sized(
            Vec2::new(78.0, 18.0),
            egui::Label::new(RichText::new(label).font(font_ui(11.5)).color(p.text_muted))
                .wrap_mode(egui::TextWrapMode::Extend),
        );
        ui.add(
            egui::Label::new(RichText::new(value).font(font_ui(12.0)).color(p.text))
                .wrap_mode(egui::TextWrapMode::Wrap),
        );
    });
}

fn metric_block(ui: &mut Ui, p: &Palette, label: &str, value: &str, fraction: f32, color: Color32) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).font(font_ui(11.8)).color(p.text_muted));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(value).font(font_mono(11.6)).color(p.text));
        });
    });
    metric_bar(ui, p, fraction, color);
    ui.add_space(6.0);
}
