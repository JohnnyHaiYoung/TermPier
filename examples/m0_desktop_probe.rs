//! M0-02 当前 Windows 桌面实机探针。
//!
//! 这不是产品 M3 的终端分屏实现，也不是自动化验收替身。探针只证明当前
//! eframe/egui 原生窗口在 Windows 上的以下路线能力：DPI 缩放请求、键盘焦点
//! 路由、系统字体回退、可拖拽分屏和虚拟长列表。运行日志由环境变量
//! `TERMPIER_M0_DESKTOP_LOG` 指定，默认 `.tmp/m0_desktop_probe.log`。
//!
//! 用 F1/F2/F3 请求 100%/150%/200% egui zoom；这不是修改 Windows 系统 DPI。
//! 用 F4 显示 10,000 行虚拟列表并测量 60 帧 update 时长。
//! 鼠标点击、Tab 和拖拽应通过真实的原生窗口输入完成，探针不注入 Event。

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use eframe::egui;
use egui::{vec2, Context, Event, Id, Key, Rect, Sense};
use termpier::theme::{font_bold, font_mono, font_ui, install_fonts, FontInstall};

const LIST_ROWS: usize = 10_000;
const LIST_MEASURE_FRAMES: u32 = 60;
const HANDLE_WIDTH: f32 = 18.0;
const MIN_PANE_WIDTH: f32 = 180.0;

fn log_path() -> PathBuf {
    std::env::var_os("TERMPIER_M0_DESKTOP_LOG")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(".tmp/m0_desktop_probe.log"))
}

fn field_a_id() -> Id {
    Id::new("m0-desktop-focus-a")
}

fn field_b_id() -> Id {
    Id::new("m0-desktop-focus-b")
}

fn focus_label(ctx: &Context) -> &'static str {
    ctx.memory(|memory| {
        if memory.has_focus(field_a_id()) {
            "field_a"
        } else if memory.has_focus(field_b_id()) {
            "field_b"
        } else {
            "none"
        }
    })
}

fn rect_center(rect: Option<Rect>) -> String {
    match rect {
        Some(rect) => format!("{:.1},{:.1}", rect.center().x, rect.center().y),
        None => "none".to_owned(),
    }
}

fn summarize_event(event: &Event) -> Option<String> {
    match event {
        Event::Text(text) => Some(format!("Text({text:?})")),
        Event::Key {
            key,
            pressed,
            modifiers,
            ..
        } if *pressed => Some(format!("Key({key:?},{modifiers:?})")),
        Event::PointerButton {
            pos,
            button,
            pressed,
            ..
        } => Some(format!(
            "PointerButton({button:?},{pressed} at {:.1},{:.1})",
            pos.x, pos.y
        )),
        Event::Ime(ime) => Some(format!("Ime({ime:?})")),
        _ => None,
    }
}

struct DesktopProbe {
    log_path: PathBuf,
    started: Instant,
    frame: u64,
    events: Vec<String>,
    fonts: FontInstall,
    font_checked: bool,
    initial_focus_requested: bool,
    last_window_focused: Option<bool>,
    last_focus: Option<&'static str>,
    last_zoom_factor: f32,
    last_pixels_per_point: f32,
    last_screen: Rect,
    field_a: String,
    field_b: String,
    field_a_rect: Option<Rect>,
    field_b_rect: Option<Rect>,
    split_ratio: f32,
    split_left_width: f32,
    split_right_width: f32,
    split_handle: Option<Rect>,
    split_drag_frames: usize,
    list_open: bool,
    list_visible_rows: usize,
    list_range: (usize, usize),
    list_measure_left: u32,
    list_measure_durations: Vec<f32>,
    list_measure_summary: Option<String>,
    last_update_ms: f32,
    last_persist_error: Option<String>,
    screenshot_dir: Option<PathBuf>,
    screenshot_counter: u32,
}

impl DesktopProbe {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let fonts = install_fonts(&cc.egui_ctx);
        Self {
            log_path: log_path(),
            started: Instant::now(),
            frame: 0,
            events: Vec::new(),
            fonts,
            font_checked: false,
            initial_focus_requested: false,
            last_window_focused: None,
            last_focus: None,
            last_zoom_factor: -1.0,
            last_pixels_per_point: -1.0,
            last_screen: Rect::EVERYTHING,
            field_a: String::new(),
            field_b: String::new(),
            field_a_rect: None,
            field_b_rect: None,
            split_ratio: 0.5,
            split_left_width: 0.0,
            split_right_width: 0.0,
            split_handle: None,
            split_drag_frames: 0,
            list_open: false,
            list_visible_rows: 0,
            list_range: (0, 0),
            list_measure_left: 0,
            list_measure_durations: Vec::new(),
            list_measure_summary: None,
            last_update_ms: 0.0,
            last_persist_error: None,
            screenshot_dir: std::env::var_os("TERMPIER_M0_DESKTOP_SHOTS").map(PathBuf::from),
            screenshot_counter: 0,
        }
    }

    fn save_screenshot(&mut self, image: &egui::ColorImage) {
        let Some(dir) = &self.screenshot_dir else {
            return;
        };
        if let Err(error) = fs::create_dir_all(dir) {
            self.events.push(format!("ScreenshotDirError {error}"));
            return;
        }
        let path = dir.join(format!(
            "m0-desktop-shot-{:03}.png",
            self.screenshot_counter
        ));
        let size = image.size;
        match image::save_buffer(
            &path,
            image.as_raw(),
            size[0] as u32,
            size[1] as u32,
            image::ColorType::Rgba8,
        ) {
            Ok(()) => {
                self.events.push(format!(
                    "ScreenshotSaved path={} pixels={}x{}",
                    path.display(),
                    size[0],
                    size[1]
                ));
                self.screenshot_counter += 1;
            }
            Err(error) => self.events.push(format!("ScreenshotError {error}")),
        }
    }

    fn check_fonts(&mut self, ctx: &Context) {
        let sample = "TermPier 0123456789 中文终端栈港 你好 → ✓ … — × · 🙂";
        let families: [(&str, egui::FontId); 3] = [
            ("proportional", font_ui(14.0)),
            ("monospace", font_mono(14.0)),
            ("bold", font_bold(14.0)),
        ];
        for (name, font) in families {
            let covered = ctx.fonts(|fonts| fonts.has_glyphs(&font, sample));
            self.events.push(format!(
                "GlyphCoverage family={name} sample=all covered={covered}"
            ));
            let galley = ctx
                .fonts(|fonts| fonts.layout_no_wrap(sample.to_owned(), font, egui::Color32::WHITE));
            let glyphs: usize = galley.rows.iter().map(|row| row.glyphs.len()).sum();
            self.events.push(format!(
                "GlyphLayout family={name} glyphs={glyphs} expected={} advance_positive={}",
                sample.chars().count(),
                galley
                    .rows
                    .iter()
                    .flat_map(|row| row.glyphs.iter())
                    .all(|glyph| glyph.advance_width > 0.0)
            ));
        }
    }

    fn remember_metrics(&mut self, ctx: &Context) {
        let zoom_factor = ctx.zoom_factor();
        let (window_focused, pixels_per_point, screen) =
            ctx.input(|input| (input.focused, input.pixels_per_point, input.screen_rect));
        if self.last_window_focused != Some(window_focused) {
            self.events.push(format!(
                "WindowFocused changed={window_focused} frame={}",
                self.frame
            ));
            self.last_window_focused = Some(window_focused);
        }
        if (self.last_zoom_factor - zoom_factor).abs() > 0.001 {
            self.events.push(format!(
                "ZoomObserved zoom={zoom_factor:.2} ppp={pixels_per_point:.2} frame={}",
                self.frame
            ));
            self.last_zoom_factor = zoom_factor;
        }
        if (self.last_pixels_per_point - pixels_per_point).abs() > 0.001 {
            self.events.push(format!(
                "EffectivePixelsPerPoint changed={pixels_per_point:.2} frame={}",
                self.frame
            ));
            self.last_pixels_per_point = pixels_per_point;
        }
        if self.last_screen != screen {
            self.events.push(format!(
                "ScreenRectPoints changed={:.0}x{:.0} frame={}",
                screen.width(),
                screen.height(),
                self.frame
            ));
            self.last_screen = screen;
        }
    }

    fn set_zoom(&mut self, ctx: &Context, zoom: f32) {
        ctx.set_zoom_factor(zoom);
        self.events.push(format!(
            "ActionZoom requested={zoom:.2} at_frame={}",
            self.frame
        ));
    }

    fn toggle_list(&mut self, ctx: &Context) {
        self.list_open = !self.list_open;
        if self.list_open {
            self.list_measure_left = LIST_MEASURE_FRAMES;
            self.list_measure_durations.clear();
            self.list_measure_summary = None;
            self.events.push(format!(
                "ActionLongList open=true requested_frames={LIST_MEASURE_FRAMES} frame={}",
                self.frame
            ));
        } else {
            self.list_measure_left = 0;
            self.events
                .push(format!("ActionLongList open=false frame={}", self.frame));
        }
        ctx.request_repaint();
    }

    fn finish_list_measure(&mut self) {
        let mut sorted = self.list_measure_durations.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let count = sorted.len();
        let avg = if count == 0 {
            0.0
        } else {
            sorted.iter().sum::<f32>() / count as f32
        };
        let p95 = if count == 0 {
            0.0
        } else {
            sorted[(count * 95 / 100).min(count - 1)]
        };
        let max = sorted.last().copied().unwrap_or(0.0);
        let summary = format!(
            "LongListMeasure frames={count} avg_update_ms={avg:.3} p95_update_ms={p95:.3} max_update_ms={max:.3} visible_rows={} range={}..{}",
            self.list_visible_rows, self.list_range.0, self.list_range.1
        );
        self.events.push(summary.clone());
        self.list_measure_summary = Some(summary);
    }

    fn update_ui(&mut self, ctx: &Context, ui: &mut egui::Ui) {
        ui.heading("TermPier M0 Desktop Probe");
        ui.label("Windows 原生 eframe 窗口 · 仅 M0-02 路线补验，不代表 M1/M3 能力");
        ui.label("输入：Win32 窗口键盘/鼠标消息 → winit → egui；非 egui::Event 注入，非人工操作");
        ui.separator();

        let zoom = ctx.zoom_factor();
        let (native_ppp, ppp, screen) = ctx.input(|input| {
            (
                input.viewport().native_pixels_per_point.unwrap_or(-1.0),
                input.pixels_per_point,
                input.screen_rect,
            )
        });
        ui.label(format!(
            "DPI native={native_ppp:.2} zoom={zoom:.2} effective={ppp:.2} · logical window {:.0}×{:.0}",
            screen.width(), screen.height()
        ));
        ui.horizontal_wrapped(|ui| {
            if ui.button("100% [F1]").clicked() {
                self.set_zoom(ctx, 1.0);
            }
            if ui.button("150% [F2]").clicked() {
                self.set_zoom(ctx, 1.5);
            }
            if ui.button("200% [F3]").clicked() {
                self.set_zoom(ctx, 2.0);
            }
            ui.label("egui zoom（不是 Windows 显示缩放设置）");
        });
        ui.label(format!(
            "window_focused={} · window events from OS when focus changes",
            ctx.input(|input| input.focused)
        ));

        ui.separator();
        ui.heading("键盘焦点 · 两个 TextEdit · Tab / 点击空白");
        ui.label("点击字段 A 或 B；输入文本只允许进入当前焦点字段。");
        let a = ui.add(
            egui::TextEdit::singleline(&mut self.field_a)
                .id(field_a_id())
                .desired_width(360.0)
                .hint_text("Focus A"),
        );
        let b = ui.add(
            egui::TextEdit::singleline(&mut self.field_b)
                .id(field_b_id())
                .desired_width(360.0)
                .hint_text("Focus B"),
        );
        self.field_a_rect = Some(a.rect);
        self.field_b_rect = Some(b.rect);
        let current_focus = focus_label(ctx);
        if self.last_focus != Some(current_focus) {
            self.events.push(format!(
                "FocusChanged focused={current_focus} frame={}",
                self.frame
            ));
            self.last_focus = Some(current_focus);
        }
        ui.label(format!("focused = {current_focus}"));

        ui.separator();
        ui.heading("分屏 · 可拖拽分隔条 · 两个独立 TextEdit");
        let total = ui.available_width();
        let usable = (total - HANDLE_WIDTH).max(MIN_PANE_WIDTH * 2.0);
        let min_ratio = MIN_PANE_WIDTH / usable;
        self.split_ratio = self.split_ratio.clamp(min_ratio, 1.0 - min_ratio);
        let left_width = usable * self.split_ratio;
        let right_width = usable - left_width;
        self.split_left_width = left_width;
        self.split_right_width = right_width;
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(
                vec2(left_width, 140.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.label(format!("Pane A · {:.0} px", left_width));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.field_a)
                            .id(Id::new("m0-desktop-split-a"))
                            .desired_width(left_width - 8.0),
                    );
                    ui.label("独立输入状态 A");
                },
            );
            let (handle_rect, response) =
                ui.allocate_exact_size(vec2(HANDLE_WIDTH, 140.0), Sense::click_and_drag());
            self.split_handle = Some(handle_rect);
            ui.painter()
                .rect_filled(handle_rect, 3.0, ui.visuals().widgets.active.bg_fill);
            ui.painter().text(
                handle_rect.center(),
                egui::Align2::CENTER_CENTER,
                "↔",
                font_bold(14.0),
                ui.visuals().text_color(),
            );
            if response.dragged() {
                self.split_drag_frames += 1;
                let delta = ui.input(|input| input.pointer.delta().x);
                self.split_ratio =
                    ((left_width + delta) / usable).clamp(min_ratio, 1.0 - min_ratio);
            }
            if response.double_clicked() {
                self.split_ratio = 0.5;
                self.events.push(format!(
                    "SplitHandle double_clicked reset=0.5 frame={}",
                    self.frame
                ));
            }
            ui.allocate_ui_with_layout(
                vec2(right_width.max(10.0), 140.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.label(format!("Pane B · {:.0} px", right_width));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.field_b)
                            .id(Id::new("m0-desktop-split-b"))
                            .desired_width(right_width - 8.0),
                    );
                    ui.label("独立输入状态 B");
                },
            );
        });
        ui.label(format!(
            "Split ratio={:.3} left={:.1} right={:.1} drag_frames={} handle={:?}",
            self.split_ratio,
            self.split_left_width,
            self.split_right_width,
            self.split_drag_frames,
            self.split_handle
                .map(|r| { ((r.min.x + r.max.x) * 0.5, (r.min.y + r.max.y) * 0.5,) })
        ));

        ui.separator();
        ui.horizontal_wrapped(|ui| {
            if ui.button("显示/隐藏 10,000 行 [F4]").clicked() {
                self.toggle_list(ctx);
            }
            ui.label(format!(
                "list_open={} visible_rows={} range={}..{}",
                self.list_open, self.list_visible_rows, self.list_range.0, self.list_range.1
            ));
        });
        if self.list_open {
            let mut visible = 0_usize;
            let mut first = 0_usize;
            let mut end = 0_usize;
            egui::ScrollArea::vertical()
                .id_salt("m0-desktop-long-list")
                .max_height(260.0)
                .auto_shrink([false, false])
                .show_rows(ui, 18.0, LIST_ROWS, |ui, range| {
                    visible = range.len();
                    first = range.start;
                    end = range.end;
                    for row in range {
                        ui.label(format!("row {row:05} · 中文虚拟列表"));
                    }
                });
            self.list_visible_rows = visible;
            self.list_range = (first, end);
        }
    }

    fn persist(&mut self, ctx: &Context) {
        let zoom = ctx.zoom_factor();
        let (native_ppp, ppp) = ctx.input(|input| {
            (
                input.viewport().native_pixels_per_point.unwrap_or(-1.0),
                input.pixels_per_point,
            )
        });
        let window_focused = ctx.input(|input| input.focused);
        let pointer_latest = ctx.input(|input| input.pointer.latest_pos());
        let mut lines = vec![
            "M0DesktopProbeV1".to_owned(),
            format!("Frame={}", self.frame),
            format!("UptimeMs={}", self.started.elapsed().as_millis()),
            format!(
                "Os={} Arch={}",
                std::env::consts::OS,
                std::env::consts::ARCH
            ),
            format!("NativePixelsPerPoint={native_ppp:.3}"),
            format!("ZoomFactor={zoom:.3}"),
            format!("PixelsPerPoint={ppp:.3}"),
            format!(
                "ScreenRectPoints={:.1}x{:.1}",
                self.last_screen.width(),
                self.last_screen.height()
            ),
            format!(
                "PhysicalWindowPx={:.0}x{:.0}",
                self.last_screen.width() * ppp,
                self.last_screen.height() * ppp
            ),
            format!("WindowFocused={window_focused}"),
            format!("PointerLatest={:?}", pointer_latest),
            format!("Focus={}", focus_label(ctx)),
            format!("FieldA={:?}", self.field_a),
            format!("FieldB={:?}", self.field_b),
            format!(
                "FieldACenter={} FieldBCenter={} SplitHandleCenter={}",
                rect_center(self.field_a_rect),
                rect_center(self.field_b_rect),
                rect_center(self.split_handle)
            ),
            format!(
                "SplitRatio={:.4} SplitLeft={:.1} SplitRight={:.1} SplitDragFrames={}",
                self.split_ratio,
                self.split_left_width,
                self.split_right_width,
                self.split_drag_frames
            ),
            format!(
                "ListOpen={} ListVisibleRows={} ListRange={}..{}",
                self.list_open, self.list_visible_rows, self.list_range.0, self.list_range.1
            ),
            format!("LastUpdateMs={:.3}", self.last_update_ms),
            format!(
                "FontInstall ui={:?} ui_bold={:?} cjk={:?} mono={:?} cjk_bold={:?}",
                self.fonts.ui_primary,
                self.fonts.ui_bold,
                self.fonts.cjk,
                self.fonts.mono,
                self.fonts.cjk_bold
            ),
        ];
        if let Some(summary) = &self.list_measure_summary {
            lines.push(summary.clone());
        }
        if let Some(error) = &self.last_persist_error {
            lines.push(format!("PersistError={error}"));
        }
        lines.push("--- Events ---".to_owned());
        lines.extend(self.events.iter().cloned());
        if let Err(error) = fs::write(&self.log_path, lines.join("\n") + "\n") {
            self.last_persist_error = Some(error.to_string());
        }
    }
}

impl eframe::App for DesktopProbe {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        let frame_start = Instant::now();
        let events = ctx.input(|input| input.events.clone());
        for event in &events {
            if let Event::Screenshot { image, .. } = event {
                self.save_screenshot(image);
            }
            if let Some(summary) = summarize_event(event) {
                self.events
                    .push(format!("Input frame={} {summary}", self.frame));
            }
        }
        for event in &events {
            if let Event::Key {
                key, pressed: true, ..
            } = event
            {
                match key {
                    Key::F1 => self.set_zoom(ctx, 1.0),
                    Key::F2 => self.set_zoom(ctx, 1.5),
                    Key::F3 => self.set_zoom(ctx, 2.0),
                    Key::F4 => self.toggle_list(ctx),
                    Key::F9 => {
                        self.events
                            .push(format!("ActionScreenshot frame={}", self.frame));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(
                            egui::UserData::default(),
                        ));
                    }
                    _ => {}
                }
            }
        }

        self.remember_metrics(ctx);
        if !self.font_checked {
            self.font_checked = true;
            self.check_fonts(ctx);
            self.events
                .push("ProbeReady: native eframe/egui window; no synthetic events".to_owned());
        }
        if !self.initial_focus_requested {
            ctx.memory_mut(|memory| memory.request_focus(field_a_id()));
            self.initial_focus_requested = true;
        }

        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("m0-desktop-page")
                .auto_shrink([false, false])
                .show(ui, |ui| self.update_ui(ctx, ui));
        });

        self.frame += 1;
        self.last_update_ms = frame_start.elapsed().as_secs_f32() * 1000.0;
        if self.list_measure_left > 0 {
            self.list_measure_durations.push(self.last_update_ms);
            self.list_measure_left -= 1;
            if self.list_measure_left == 0 {
                self.finish_list_measure();
            }
            ctx.request_repaint();
        }
        self.persist(ctx);
        ctx.request_repaint_after(Duration::from_millis(50));
    }
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("TermPier M0 Desktop Probe")
            .with_inner_size([1480.0, 950.0])
            .with_min_inner_size([720.0, 440.0]),
        centered: true,
        ..Default::default()
    };
    eframe::run_native(
        "TermPier M0 Desktop Probe",
        options,
        Box::new(|cc| Ok(Box::new(DesktopProbe::new(cc)))),
    )
}
