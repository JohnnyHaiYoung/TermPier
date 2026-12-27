//! Center terminal panel for the explicit demo workspace.

use super::widgets::*;
use super::{static_action_id, ActionEntryTarget, TermPierApp};
use crate::menu::MenuTarget;
use crate::shortcuts::action_ids;
use crate::theme::*;
use crate::workspace::{LineKind, Terminal};
use egui::text::TextWrapping;
use egui::{
    Align, Align2, Color32, CornerRadius, Frame, Id, Layout, Margin, Rect, RichText, ScrollArea,
    Sense, Stroke, TextEdit, Ui, UiBuilder, Vec2,
};

fn line_color(kind: LineKind, p: &Palette) -> Color32 {
    match kind {
        LineKind::Banner => p.terminal_banner,
        LineKind::Output => p.terminal_text,
        LineKind::Command => p.terminal_text,
        LineKind::Error => p.terminal_error,
        LineKind::System => p.terminal_system,
    }
}

impl TermPierApp {
    pub(super) fn terminal_panel(&mut self, ui: &mut Ui, p: &Palette, host_id: &str) {
        if self.real_ssh.contains(host_id) {
            self.real_terminal_panel(ui, p, host_id);
            return;
        }
        let rect = ui.max_rect();
        ui.painter().rect_filled(rect, 0.0, p.terminal_bg);
        ui.painter().vline(
            rect.left() + 0.5,
            rect.y_range(),
            Stroke::new(1.0, p.terminal_border),
        );
        ui.painter().vline(
            rect.right() - 0.5,
            rect.y_range(),
            Stroke::new(1.0, p.terminal_border),
        );

        let Some(ws) = self.runtime.workspace(host_id) else {
            return;
        };
        let username = ws.username.clone();
        let hostname = ws.hostname.clone();
        let active_id = ws.active_terminal.clone();
        let tabs: Vec<(String, String)> = ws
            .terminals
            .iter()
            .map(|t| (t.id.clone(), t.title.clone()))
            .collect();
        let active_term: Option<Terminal> = ws.active_terminal().cloned();
        let generation = ws.generation;

        let font_size = f32::from(self.settings.terminal_font_size);
        let term_font = font_mono(font_size);
        let line_h = font_size * 1.48;
        let char_w = ui.fonts(|f| f.glyph_width(&term_font, 'M')).max(1.0);
        self.measured_char_width = char_w;
        self.terminal_min_width = crate::layout::terminal_min_width(char_w, 44.0);

        // ---- tab bar -------------------------------------------------------
        let header_h = 36.0_f32;
        let header_rect =
            Rect::from_min_max(rect.min, egui::pos2(rect.right(), rect.top() + header_h));
        ui.painter().rect_filled(header_rect, 0.0, p.panel);
        ui.painter().hline(
            header_rect.x_range(),
            header_rect.bottom() - 0.5,
            Stroke::new(1.0, p.border),
        );

        let mut pending_activate: Option<String> = None;
        let mut pending_close: Option<String> = None;
        let mut pending_menu: Option<(MenuTarget, [f32; 2])> = None;
        let mut pending_new_tab = false;

        ui.scope_builder(
            UiBuilder::new()
                .max_rect(header_rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.set_clip_rect(header_rect);
                ui.spacing_mut().item_spacing = Vec2::new(4.0, 0.0);
                ui.add_space(8.0);
                for (id, title) in &tabs {
                    let active = active_id.as_deref() == Some(id.as_str());
                    let title_font = if active {
                        font_bold(12.4)
                    } else {
                        font_ui(12.4)
                    };
                    let title_w = text_width(ui, title, title_font.clone());
                    let tab_w = (title_w + 48.0).clamp(86.0, 200.0);
                    let (tab_rect, tab_resp) =
                        ui.allocate_exact_size(Vec2::new(tab_w, 28.0), Sense::click());
                    if active {
                        ui.painter()
                            .rect_filled(tab_rect, CornerRadius::same(6), p.surface2);
                        let underline = Rect::from_min_size(
                            egui::pos2(tab_rect.left() + 8.0, tab_rect.bottom() - 2.5),
                            Vec2::new((tab_w - 16.0).max(4.0), 2.0),
                        );
                        ui.painter()
                            .rect_filled(underline, CornerRadius::same(1), p.accent);
                    } else if tab_resp.hovered() {
                        ui.painter()
                            .rect_filled(tab_rect, CornerRadius::same(6), p.button_hover);
                    }
                    let close_rect = Rect::from_center_size(
                        egui::pos2(tab_rect.right() - 17.0, tab_rect.center().y),
                        Vec2::new(22.0, 22.0),
                    );
                    let shown =
                        truncate_to_width(ui, title, title_font.clone(), (tab_w - 46.0).max(20.0));
                    ui.painter().text(
                        egui::pos2(tab_rect.left() + 10.0, tab_rect.center().y),
                        Align2::LEFT_CENTER,
                        shown,
                        title_font,
                        if active { p.text } else { p.text_muted },
                    );
                    let close_resp = ui.interact(
                        close_rect,
                        Id::new(("tp_tab_close", host_id, id.as_str())),
                        Sense::click(),
                    );
                    let close_color = if close_resp.hovered() {
                        p.danger
                    } else if active {
                        p.text_muted
                    } else {
                        p.text_faint
                    };
                    if close_resp.hovered() {
                        ui.painter()
                            .rect_filled(close_rect, CornerRadius::same(5), p.danger_soft);
                    }
                    ui.painter().text(
                        close_rect.center(),
                        Align2::CENTER_CENTER,
                        "×",
                        font_ui(14.0),
                        close_color,
                    );
                    let close_clicked = close_resp.clicked();
                    let _ = close_resp.on_hover_text("关闭当前页（只影响此页签）");
                    if close_clicked {
                        pending_close = Some(id.clone());
                    } else if tab_resp.clicked() {
                        pending_activate = Some(id.clone());
                    } else if tab_resp.secondary_clicked() {
                        let pos = tab_resp
                            .interact_pointer_pos()
                            .map(|pos| [pos.x, pos.y])
                            .unwrap_or([tab_rect.left(), tab_rect.bottom()]);
                        pending_menu = Some((
                            MenuTarget::TerminalTab {
                                host_id: host_id.to_string(),
                                terminal_id: id.clone(),
                            },
                            pos,
                        ));
                    }
                }
                // "+" duplicates the terminal inside the same host workspace.
                let add_resp = ui
                    .add(
                        egui::Button::new(
                            RichText::new("＋")
                                .font(font_bold(15.0))
                                .color(p.text_muted),
                        )
                        .frame(false)
                        .min_size(Vec2::new(28.0, 28.0)),
                    )
                    .on_hover_text("复制终端：在同一主机内新建独立页签（Ctrl+Shift+T / ⌘T）");
                if add_resp.clicked() {
                    pending_new_tab = true;
                }
                // The terminal-region "⋯" opens body actions (equivalent to
                // right-clicking the terminal body, including 清屏).
                let more = more_button(ui, p);
                if more.clicked() {
                    if let Some(active) = &active_id {
                        pending_menu = Some((
                            MenuTarget::TerminalBody {
                                host_id: host_id.to_string(),
                                terminal_id: active.clone(),
                            },
                            [more.rect.left(), more.rect.bottom() + 2.0],
                        ));
                    }
                }
                // Tab actions have their own explicit affordance so both menus
                // remain reachable without a mouse right-click.
                let page_btn = ui
                    .add(
                        egui::Button::new(
                            RichText::new("页签")
                                .font(font_ui(11.0))
                                .color(p.text_muted),
                        )
                        .frame(false)
                        .min_size(Vec2::new(34.0, 28.0)),
                    )
                    .on_hover_text("页签操作：重命名、关闭当前页或其他页签（亦可右键页签）");
                if page_btn.clicked() {
                    if let Some(active) = &active_id {
                        pending_menu = Some((
                            MenuTarget::TerminalTab {
                                host_id: host_id.to_string(),
                                terminal_id: active.clone(),
                            },
                            [page_btn.rect.left(), page_btn.rect.bottom() + 2.0],
                        ));
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_space(12.0);
                    ui.label(
                        RichText::new(format!("本地模拟终端 · 代际 {generation}"))
                            .font(font_ui(10.8))
                            .color(p.text_faint),
                    );
                });
            },
        );

        let tab_changed = pending_close.is_some() || pending_activate.is_some() || pending_new_tab;
        if let Some(id) = pending_close {
            // M1-07: the real tab × button dispatches the same registered
            // terminal.close action as the menu entry and Ctrl+Shift+W.
            let action = static_action_id(action_ids::TERMINAL_CLOSE);
            let target = ActionEntryTarget::ButtonCloseTerminal {
                host_id: host_id.to_string(),
                terminal_id: id,
            };
            self.dispatch_button_action(&action, Some(target), ui.ctx());
        } else if let Some(id) = pending_activate {
            if self.runtime.set_active_terminal(host_id, &id) {
                self.pending_focus_terminal = true;
            }
        } else if pending_new_tab {
            // M1-07: the tab-bar "+" button dispatches the registered
            // terminal.new action (Button trigger, shared executor kernel).
            let action = static_action_id(action_ids::TERMINAL_NEW);
            let target = ActionEntryTarget::ButtonNewTerminal {
                host_id: host_id.to_string(),
            };
            self.dispatch_button_action(&action, Some(target), ui.ctx());
        }
        if let Some((target, pos)) = pending_menu {
            self.open_menu(target, pos);
        }
        if tab_changed {
            // Render the new active page on the next frame so focus and body always
            // belong to the same terminal tab.
            return;
        }

        // ---- body ----------------------------------------------------------
        let body_rect = Rect::from_min_max(
            egui::pos2(rect.left() + 1.0, rect.top() + header_h),
            egui::pos2(rect.right() - 1.0, rect.bottom()),
        );
        let Some(mut term) = active_term else {
            self.grid_cols = 0;
            self.grid_rows = 0;
            self.pending_focus_terminal = false;
            ui.scope_builder(
                UiBuilder::new()
                    .max_rect(body_rect)
                    .layout(Layout::top_down(Align::Center)),
                |ui| {
                    ui.set_clip_rect(body_rect);
                    ui.add_space((body_rect.height() * 0.28).max(30.0));
                    paint_round_icon(
                        ui,
                        ui.cursor().min + Vec2::new(body_rect.width() * 0.5, 22.0),
                        22.0,
                        p,
                        "+",
                    );
                    ui.add_space(44.0);
                    ui.label(
                        RichText::new("当前主机没有打开的终端")
                            .font(font_bold(16.0))
                            .color(p.terminal_text),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("工作区仍然保留；文件面板、系统面板和主机选择不受影响。")
                            .font(font_ui(12.2))
                            .color(p.terminal_muted),
                    );
                    ui.add_space(14.0);
                    let button = egui::Button::new(
                        RichText::new("＋ 新建终端")
                            .font(font_bold(13.0))
                            .color(ink_on_accent(p)),
                    )
                    .fill(p.accent)
                    .stroke(Stroke::NONE)
                    .corner_radius(CornerRadius::same(7))
                    .min_size(Vec2::new(0.0, 32.0));
                    if ui.add(button).clicked() {
                        // M1-07: the empty-state new-terminal button dispatches
                        // the same registered terminal.new action.
                        let action = static_action_id(action_ids::TERMINAL_NEW);
                        let target = ActionEntryTarget::ButtonNewTerminalEmptyState {
                            host_id: host_id.to_string(),
                        };
                        self.dispatch_button_action(&action, Some(target), ui.ctx());
                    }
                },
            );
            return;
        };

        let inner_w = (body_rect.width() - 28.0).max(60.0);
        let cols = (inner_w / char_w).floor().max(20.0) as usize;
        let output_h = (body_rect.height() - 56.0).max(48.0);
        let rows = (output_h / line_h).floor().max(3.0) as usize;
        term.cols = cols;
        term.rows = rows;
        self.grid_cols = cols;
        self.grid_rows = rows;

        let term_id = term.id.clone();
        let want_focus_flag = self.pending_focus_terminal;
        let mut need_focus = want_focus_flag;
        let mut submitted = false;
        let mut body_menu_pos: Option<[f32; 2]> = None;
        let mut prompt_focus = false;

        ui.scope_builder(
            UiBuilder::new()
                .max_rect(body_rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(body_rect);
                ui.painter().rect_filled(body_rect, 0.0, p.terminal_bg);
                let body_id = Id::new(("tp_term_body", host_id, term_id.as_str()));
                let body_resp = ui.interact(body_rect, body_id, Sense::click());
                if body_resp.clicked() {
                    prompt_focus = true;
                }
                if body_resp.secondary_clicked() {
                    let pos = body_resp
                        .interact_pointer_pos()
                        .map(|pos| [pos.x, pos.y])
                        .unwrap_or([body_rect.center().x, body_rect.center().y]);
                    body_menu_pos = Some(pos);
                }

                ui.add_space(8.0);
                let want_scroll_bottom = term.scroll_to_bottom;
                let start_offset = term.scroll_y;
                let output = ScrollArea::vertical()
                    .id_salt(("tp_term_scroll", host_id, term_id.as_str()))
                    .auto_shrink([false, false])
                    .max_height(output_h)
                    .vertical_scroll_offset(start_offset)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 2.0);
                        Frame::new()
                            .inner_margin(Margin {
                                left: 14,
                                right: 14,
                                top: 0,
                                bottom: 0,
                            })
                            .show(ui, |ui| {
                                ui.set_width((body_rect.width() - 30.0).max(40.0));
                                for line in &term.lines {
                                    let text = if line.text.is_empty() {
                                        " ".to_string()
                                    } else {
                                        line.text.clone()
                                    };
                                    let mut job = egui::text::LayoutJob::simple(
                                        text,
                                        term_font.clone(),
                                        line_color(line.kind, p),
                                        ui.available_width(),
                                    );
                                    job.wrap = TextWrapping::wrap_at_width(ui.available_width());
                                    let galley = ui.fonts(|f| f.layout_job(job));
                                    ui.allocate_ui_with_layout(
                                        Vec2::new(ui.available_width(), galley.size().y),
                                        Layout::top_down(Align::Min),
                                        |ui| {
                                            ui.add(
                                                egui::Label::new(galley)
                                                    .sense(Sense::hover())
                                                    .selectable(false),
                                            );
                                        },
                                    );
                                }
                            });
                    });
                // egui 0.31 does not clamp a forced scroll offset when the scrollbar is hidden
                // (content fits); computing the real bottom offset ourselves keeps both
                // "scroll to bottom on new output" and restored per-tab scroll positions reliable.
                let max_offset = (output.content_size.y - output.inner_rect.height()).max(0.0);
                term.scroll_y = if want_scroll_bottom {
                    max_offset
                } else {
                    output.state.offset.y.clamp(0.0, max_offset)
                };
                if (term.scroll_y - output.state.offset.y).abs() > 0.5 {
                    ui.ctx().request_repaint();
                }
                term.scroll_to_bottom = false;

                // Prompt line with the editable demo input.
                ui.spacing_mut().item_spacing = Vec2::new(0.0, 0.0);
                ui.horizontal(|ui| {
                    ui.add_space(14.0);
                    let prompt = format!("{}@{}{} $ ", username, hostname, term.cwd);
                    let prompt_resp = ui.add(
                        egui::Label::new(
                            RichText::new(&prompt)
                                .font(term_font.clone())
                                .color(p.terminal_prompt),
                        )
                        .wrap_mode(egui::TextWrapMode::Extend),
                    );
                    let _ = prompt_resp;
                    let input_id = Id::new(("tp_term_input", host_id, term_id.as_str()));
                    let remaining =
                        (body_rect.width() - 28.0 - text_width(ui, &prompt, term_font.clone()))
                            .max(60.0);
                    let input_resp = ui.add(
                        TextEdit::singleline(&mut term.input)
                            .id(input_id)
                            .font(egui::FontSelection::FontId(term_font.clone()))
                            .text_color(p.terminal_text)
                            .background_color(p.terminal_bg)
                            .desired_width(remaining)
                            .frame(false)
                            .margin(Margin::symmetric(0, 3))
                            .hint_text(
                                RichText::new("输入 help 查看本地模拟命令…")
                                    .font(term_font.clone())
                                    .color(p.terminal_muted),
                            ),
                    );
                    if need_focus || prompt_focus {
                        input_resp.request_focus();
                        need_focus = false;
                    }
                    if input_resp.lost_focus()
                        && ui.input(|i| i.key_pressed(egui::Key::Enter))
                        && !self.ime_composing
                        && !self.ime_commit_this_frame
                    {
                        submitted = true;
                    }
                });
                // Focus marker is read below from a separate cell populated by the closure.
            },
        );

        let input_has_focus =
            ui.memory(|m| m.has_focus(Id::new(("tp_term_input", host_id, term_id.as_str()))));
        if input_has_focus {
            self.terminal_input_focused = true;
        }
        if need_focus {
            // The field did not exist in this frame (for example after a layout change); retry next frame.
            self.pending_focus_terminal = true;
        } else {
            self.pending_focus_terminal = false;
        }
        if let Some(pos) = body_menu_pos {
            self.open_menu(
                MenuTarget::TerminalBody {
                    host_id: host_id.to_string(),
                    terminal_id: term_id.clone(),
                },
                pos,
            );
        }
        if submitted {
            let raw = term.input.clone();
            self.runtime.run_demo_command(host_id, &term_id, &raw);
            self.pending_focus_terminal = true;
            if let Some(ws) = self.runtime.workspace_mut(host_id) {
                if let Some(t) = ws.terminal_mut(&term_id) {
                    t.cols = cols;
                    t.rows = rows;
                    // Never write the pre-command cwd snapshot back here: `cd` and
                    // `reconnect` already updated the live terminal state.
                }
            }
        } else if let Some(ws) = self.runtime.workspace_mut(host_id) {
            if let Some(t) = ws.terminal_mut(&term_id) {
                t.input = term.input;
                t.scroll_y = term.scroll_y;
                t.scroll_to_bottom = term.scroll_to_bottom;
                t.cols = cols;
                t.rows = rows;
            }
        }
    }
}
