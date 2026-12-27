//! Right system-information panel for explicit demo hosts. Shows clearly
//! labelled fictional overview metrics only; real hosts use `real_system_panel`.

use super::widgets::*;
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
            let _ = chip(ui, p, "模拟数据", p.warn, p.warn_soft)
                .on_hover_text("演示模式指标为虚构的静态样例，不是从真实主机采集。");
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

        // M1-T20：演示主机只提供模拟概览。真实主机的 进程 / Docker / 服务
        // 页签由 real_monitor 的 real_system_panel 提供，不再保留演示占位页签。
        ui.add_space(4.0);
        let line_y = ui.cursor().top();
        ui.painter()
            .hline(rect.x_range(), line_y, Stroke::new(1.0, p.border));
        ui.add_space(2.0);

        let remaining = (rect.bottom() - ui.cursor().top() - 2.0).max(40.0);
        let scroll_out = ScrollArea::vertical()
            .id_salt(("tp_system_scroll_demo", host_id))
            .auto_shrink([false, false])
            .max_height(remaining)
            .vertical_scroll_offset(sys_scroll)
            .show(ui, |ui| {
                self.system_overview(ui, p, info);
            });
        if let Some(ws) = self.runtime.workspace_mut(host_id) {
            ws.system_scroll_y = scroll_out.state.offset.y;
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
                                RichText::new("以上数值均为演示用虚构样例，不是真实采集结果。真实主机连接后可在系统面板查看实时概览、进程、Docker 与 systemd 服务。")
                                    .font(font_ui(11.2))
                                    .color(p.text_muted),
                            )
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                    });
            });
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
