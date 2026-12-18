//! Settings modal content: appearance, terminal font size, layout restore,
//! hidden files and platform shortcut hints.

use super::widgets::*;
use super::TermPierApp;
use crate::model::*;
use crate::shortcuts::{shortcut_hints, Platform};
use crate::theme::*;
use egui::{Align, CornerRadius, Frame, Layout, Margin, RichText, ScrollArea, Stroke, Ui, Vec2};

impl TermPierApp {
    pub(super) fn settings_ui(&mut self, ui: &mut Ui, p: &Palette) {
        let width = 660.0_f32;
        ui.set_width(width);
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
        let mut theme = self.settings.theme;
        let mut font_size = self.settings.terminal_font_size;
        let mut show_hidden = self.settings.show_hidden_files;
        let mut keepalive = self.settings.ssh_keepalive_secs;
        let mut close = false;

        ui.horizontal(|ui| {
            ui.label(RichText::new("设置").font(font_bold(22.0)).color(p.text));
            let _ = chip(
                ui,
                p,
                "基础设置 · 更改即时生效",
                p.accent_text,
                p.accent_soft,
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if small_icon_button(ui, p, "关闭", "关闭设置（Esc）").clicked() {
                    close = true;
                }
            });
        });
        ui.label(
            RichText::new("外观、终端字号、隐藏文件、布局恢复与平台快捷键提示。其余设置项由对应功能批次补齐。")
                .font(font_ui(11.8))
                .color(p.text_muted),
        );
        ui.add_space(4.0);
        let divider_y = ui.cursor().top();
        ui.painter().hline(
            ui.max_rect().x_range(),
            divider_y,
            Stroke::new(1.0, p.border),
        );
        ui.add_space(4.0);

        let scroll_h = (ui.ctx().screen_rect().height() - 250.0).clamp(300.0, 590.0);
        ScrollArea::vertical()
            .id_salt("tp_settings_scroll")
            .auto_shrink([false, false])
            .max_height(scroll_h)
            .show(ui, |ui| {
                ui.set_width(width - 14.0);
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);

                // ---- Appearance ----
                section_heading(ui, p, "外观");
                ui.horizontal(|ui| {
                    ui.add_sized(Vec2::new(150.0, 28.0), egui::Label::new(RichText::new("主题").font(font_ui(13.0)).color(p.text)));
                    for option in ThemeSetting::ALL {
                        let selected = theme == option;
                        let button = egui::Button::new(
                            RichText::new(option.label())
                                .font(if selected { font_bold(12.5) } else { font_ui(12.5) })
                                .color(if selected { p.accent_text } else { p.text_muted }),
                        )
                        .fill(if selected { p.accent_soft } else { p.button })
                        .stroke(if selected { Stroke::new(1.0, p.accent) } else { Stroke::new(1.0, p.border) })
                        .corner_radius(CornerRadius::same(6))
                        .min_size(Vec2::new(0.0, 28.0));
                        if ui.add(button).clicked() {
                            theme = option;
                        }
                    }
                });
                ui.horizontal(|ui| {
                    ui.add_space(150.0);
                    ui.label(RichText::new("跟随系统会响应操作系统的浅色 / 深色切换；浅色与深色即时生效。").font(font_ui(11.2)).color(p.text_faint));
                });
                ui.add_space(4.0);

                // ---- Terminal ----
                section_heading(ui, p, "终端");
                ui.horizontal(|ui| {
                    ui.add_sized(Vec2::new(150.0, 28.0), egui::Label::new(RichText::new("终端字号").font(font_ui(13.0)).color(p.text)));
                    if ui.add_enabled(font_size > Settings::TERMINAL_FONT_MIN, egui::Button::new("−").min_size(Vec2::new(30.0, 28.0))).clicked() {
                        font_size = font_size.saturating_sub(1).max(Settings::TERMINAL_FONT_MIN);
                    }
                    ui.add_sized(
                        Vec2::new(66.0, 28.0),
                        egui::Label::new(RichText::new(format!("{font_size} pt")).font(font_mono(12.6)).color(p.text)),
                    );
                    if ui.add_enabled(font_size < Settings::TERMINAL_FONT_MAX, egui::Button::new("＋").min_size(Vec2::new(30.0, 28.0))).clicked() {
                        font_size = (font_size + 1).min(Settings::TERMINAL_FONT_MAX);
                    }
                    ui.label(RichText::new("10–24 pt，默认 14；仅影响等宽终端文本").font(font_ui(11.0)).color(p.text_faint));
                });
                ui.horizontal(|ui| {
                    ui.add_space(150.0);
                    Frame::new()
                        .fill(p.terminal_bg)
                        .stroke(Stroke::new(1.0, p.terminal_border))
                        .corner_radius(CornerRadius::same(7))
                        .inner_margin(Margin::symmetric(10, 7))
                        .show(ui, |ui| {
                            ui.set_width(456.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new("dev@api-01 /srv/orders $ echo 终端字号预览")
                                        .font(font_mono(f32::from(font_size)))
                                        .color(p.terminal_text),
                                )
                                .wrap_mode(egui::TextWrapMode::Extend),
                            );
                        });
                });
                ui.horizontal(|ui| {
                    ui.add_space(150.0);
                    ui.label(RichText::new("演示终端的字符网格会随字号即时重排；真实 PTY 行列同步随 B02 验证。").font(font_ui(11.2)).color(p.text_faint));
                });
                ui.add_space(4.0);

                // ---- Layout ----
                section_heading(ui, p, "布局与窗口");
                ui.horizontal_wrapped(|ui| {
                    ui.add_sized(Vec2::new(150.0, 28.0), egui::Label::new(RichText::new("布局偏好").font(font_ui(13.0)).color(p.text)));
                    ui.label(
                        RichText::new("左右显示状态、宽度按主机独立保存。临时专注与窄窗抽屉不写入偏好。")
                            .font(font_ui(12.0))
                            .color(p.text_muted),
                    );
                });
                if let Some(host) = self.active_workspace_host().map(str::to_string) {
                    let prefs = self.layout_for(&host);
                    let host_name = self.config.host(&host).map(|h| h.name.clone()).unwrap_or_else(|| host.clone());
                    ui.horizontal(|ui| {
                        ui.add_space(150.0);
                        ui.label(
                            RichText::new(format!(
                                "当前主机 {host_name}：左侧 {} {:.0}px · 右侧 {} {:.0}px{}",
                                if prefs.left_visible { "展开" } else { "隐藏" },
                                prefs.left_width,
                                if prefs.right_visible { "展开" } else { "隐藏" },
                                prefs.right_width,
                                if self.focus_hosts.contains(&host) { " · 专注中（临时）" } else { "" }
                            ))
                            .font(font_ui(11.8))
                            .color(p.text_muted),
                        );
                    });
                }
                ui.horizontal(|ui| {
                    ui.add_space(150.0);
                    if secondary_button(ui, p, "恢复默认布局").on_hover_text("重置所有主机的左右可见性与宽度为默认值；不删除连接、分组或设置").clicked() {
                        self.reset_all_layouts();
                    }
                    ui.label(RichText::new("默认：两侧展开，左 256px / 右 280px；不删除连接与分组").font(font_ui(11.0)).color(p.text_faint));
                });
                ui.add_space(4.0);

                // ---- SSH & files ----
                section_heading(ui, p, "SSH 与文件");
                ui.horizontal(|ui| {
                    ui.add_sized(Vec2::new(150.0, 28.0), egui::Label::new(RichText::new("隐藏文件").font(font_ui(13.0)).color(p.text)));
                    let mut checked = show_hidden;
                    if ui.checkbox(&mut checked, RichText::new("显示隐藏文件（点文件）").font(font_ui(12.6)).color(p.text)).changed() {
                        show_hidden = checked;
                    }
                });
                ui.horizontal(|ui| {
                    ui.add_space(150.0);
                    ui.label(RichText::new("仅影响演示文件列表与后续 SFTP 面板；不修改任何远端文件。").font(font_ui(11.2)).color(p.text_faint));
                });
                ui.horizontal(|ui| {
                    ui.add_sized(Vec2::new(150.0, 28.0), egui::Label::new(RichText::new("SSH 保活间隔").font(font_ui(13.0)).color(p.text)));
                    ui.add(
                        egui::DragValue::new(&mut keepalive)
                            .range(0..=3600)
                            .speed(5)
                            .suffix(" 秒"),
                    );
                    ui.label(RichText::new("0 = 关闭；默认 30 秒。只发送 SSH keepalive，不触发重新登录或重放输入。").font(font_ui(11.0)).color(p.text_faint));
                });
                ui.add_space(4.0);

                // ---- Shortcuts ----
                section_heading(ui, p, "快捷键");
                ui.horizontal(|ui| {
                    let platform_label = match self.platform {
                        Platform::WindowsLinux => "当前平台：Windows / Linux（按编译目标选择键位）",
                        Platform::MacOs => "当前平台：macOS（⌘ 与 ⌃ 分开）",
                    };
                    let _ = chip(ui, p, platform_label, p.accent_text, p.accent_soft);
                });
                ui.add_space(2.0);
                for hint in shortcut_hints(self.platform) {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(RichText::new(hint.label).font(font_ui(12.4)).color(p.text));
                            ui.label(RichText::new(hint.scope).font(font_ui(10.6)).color(p.text_faint));
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            kbd_chip(ui, p, hint.keys);
                        });
                    });
                    let y = ui.cursor().top() + 1.0;
                    ui.painter().hline(ui.max_rect().x_range(), y, Stroke::new(1.0, p.border));
                    ui.add_space(1.0);
                }
                ui.add_space(4.0);
                ui.add(
                    egui::Label::new(
                        RichText::new("B01 已实现设置、新终端、中断 Ctrl+C、关闭页签与菜单键的路由；真实远端中断、终端查找与文本复制/粘贴随 B02 接入。macOS 键位由单元测试覆盖，真实 macOS 运行待验。")
                            .font(font_ui(11.2))
                            .color(p.text_muted),
                    )
                    .wrap_mode(egui::TextWrapMode::Wrap),
                );
                ui.add_space(6.0);
                ui.label(RichText::new(format!("界面字体：{}", self.fonts.summary())).font(font_ui(10.8)).color(p.text_faint));
                ui.add_space(6.0);
            });

        ui.add_space(4.0);
        let bottom_y = ui.cursor().top();
        ui.painter().hline(
            ui.max_rect().x_range(),
            bottom_y,
            Stroke::new(1.0, p.border),
        );
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("设置保存在当前配置目录；正式与演示模式相互隔离。")
                    .font(font_ui(11.0))
                    .color(p.text_faint),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if primary_button(ui, p, "完成").clicked() {
                    close = true;
                }
            });
        });

        // Apply and persist changes made in this frame.
        let changed = theme != self.settings.theme
            || font_size != self.settings.terminal_font_size
            || show_hidden != self.settings.show_hidden_files
            || keepalive != self.settings.ssh_keepalive_secs;
        if changed {
            self.settings.theme = theme;
            self.settings.terminal_font_size = font_size;
            self.settings.show_hidden_files = show_hidden;
            self.settings.ssh_keepalive_secs = keepalive;
            self.save_settings();
        }
        if close {
            self.close_settings();
        }
    }
}
