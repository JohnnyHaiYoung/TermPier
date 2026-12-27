//! M0-02 egui 合成事件与布局探针。
//!
//! 这些测试只验证 egui/eframe 路线的可编程行为：它们不模拟原生 Win32 命中测试，
//! 也不把 Windows 的实测结果外推到 macOS/Linux。当前 Windows 原生窗口实测记录
//! 单独保存在研发文档和 examples/m0_desktop_probe.rs 的日志中。

use egui::{
    pos2, vec2, Context, Event, FontId, Id, Key, Modifiers, PointerButton, Pos2, RawInput, Rect,
    Sense, TextEdit, ViewportId,
};
use std::time::Instant;
use termpier::theme::{font_bold, font_mono, font_ui, install_fonts};

const PHYSICAL_WIDTH: f32 = 1560.0;
const PHYSICAL_HEIGHT: f32 = 1040.0;
const LONG_LIST_ROWS: usize = 10_000;

/// Feed a logical-point screen rect that matches a 1560x1040 physical window
/// at the given DPR. This is an egui preview, not a native OS scale change.
fn desktop_input(scale: f32, time: f64) -> RawInput {
    let logical = vec2(PHYSICAL_WIDTH / scale, PHYSICAL_HEIGHT / scale);
    let mut input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, logical)),
        time: Some(time),
        ..Default::default()
    };
    let viewport = input.viewports.get_mut(&ViewportId::ROOT).unwrap();
    viewport.native_pixels_per_point = Some(scale);
    viewport.inner_rect = Some(Rect::from_min_size(Pos2::ZERO, logical));
    viewport.focused = Some(true);
    input
}

struct Harness {
    ctx: Context,
    scale: f32,
    time: f64,
}

impl Harness {
    fn new(scale: f32) -> Self {
        let ctx = Context::default();
        let _ = install_fonts(&ctx);
        Self {
            ctx,
            scale,
            time: 0.0,
        }
    }

    fn frame(&mut self, events: Vec<Event>, mut show: impl FnMut(&Context)) {
        self.time += 0.025;
        let mut input = desktop_input(self.scale, self.time);
        input.events = events;
        let _ = self.ctx.run(input, |ctx| show(ctx));
    }

    fn settle(&mut self, mut show: impl FnMut(&Context)) {
        for _ in 0..3 {
            self.frame(vec![], &mut show);
        }
    }

    fn click<F: FnMut(&Context)>(&mut self, pos: Pos2, mut show: F) {
        self.frame(vec![Event::PointerMoved(pos)], &mut show);
        for pressed in [true, false] {
            self.frame(
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::default(),
                    },
                ],
                &mut show,
            );
        }
    }
}

fn key_event(key: Key, pressed: bool) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed,
        repeat: false,
        modifiers: Modifiers::default(),
    }
}

#[derive(Default)]
struct DpiLayout {
    available_width: f32,
    columns: usize,
    pane_widths: Vec<f32>,
    last_pane_bottom: f32,
}

impl DpiLayout {
    fn show(&mut self, ctx: &Context) {
        egui::CentralPanel::default().show(ctx, |ui| {
            self.available_width = ui.available_width();
            self.pane_widths.clear();
            self.columns = if ui.available_width() >= 720.0 { 2 } else { 1 };
            ui.heading("TermPier M0 DPI layout probe");
            ui.label("中文与 Emoji 在 100% / 125% / 150% / 200% 逻辑点布局下保持可读");
            ui.horizontal(|ui| {
                let gutter = 12.0;
                let width = ((ui.available_width() - gutter * (self.columns - 1) as f32)
                    / self.columns as f32)
                    .max(120.0);
                for column in 0..self.columns {
                    let (rect, _) = ui.allocate_exact_size(vec2(width, 160.0), Sense::hover());
                    self.pane_widths.push(rect.width());
                    self.last_pane_bottom = rect.bottom();
                    ui.allocate_new_ui(egui::UiBuilder::new().max_rect(rect), |ui| {
                        ui.label(format!("Pane {column}: 终端 中文 🙂"));
                    });
                }
            });
        });
    }
}

#[test]
fn dpi_layout_at_100_125_150_200_percent_stays_inside_logical_viewport() {
    for scale in [1.0_f32, 1.25, 1.5, 2.0] {
        let mut h = Harness::new(scale);
        let mut layout = DpiLayout::default();
        h.settle(|ctx| layout.show(ctx));

        let (ppp, screen) = h.ctx.input(|i| (i.pixels_per_point, i.screen_rect));
        let expected = PHYSICAL_WIDTH / scale;
        assert!((ppp - scale).abs() < 0.001, "scale {scale}: ppp {ppp}");
        assert!(
            (screen.width() - expected).abs() < 0.01,
            "scale {scale}: screen width {} != {expected}",
            screen.width()
        );
        assert_eq!(layout.columns, 2, "scale {scale}");
        assert_eq!(layout.pane_widths.len(), 2, "scale {scale}");
        assert!(
            layout.pane_widths.iter().all(|w| *w >= 200.0),
            "scale {scale}: pane widths {:?}",
            layout.pane_widths
        );
        assert!(
            layout.last_pane_bottom <= screen.bottom(),
            "scale {scale}: layout escapes logical viewport"
        );
        assert!(
            layout.available_width < screen.width(),
            "scale {scale}: central panel did not respect screen size"
        );
        eprintln!(
            "M0_DPI scale={scale:.2} ppp={ppp:.2} logical={:.0}x{:.0} pane={:?} columns={}",
            screen.width(),
            screen.height(),
            layout.pane_widths,
            layout.columns
        );
    }
}

#[derive(Default)]
struct FocusProbe {
    first: String,
    second: String,
    first_rect: Option<Rect>,
    second_rect: Option<Rect>,
    focused: Option<&'static str>,
    window_focused: bool,
}

impl FocusProbe {
    fn first_id() -> Id {
        Id::new("m0-focus-first")
    }
    fn second_id() -> Id {
        Id::new("m0-focus-second")
    }
    fn show(&mut self, ctx: &Context) {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading("TermPier M0 focus probe");
            let first = ui.add(
                TextEdit::singleline(&mut self.first)
                    .id(Self::first_id())
                    .desired_width(300.0),
            );
            let second = ui.add(
                TextEdit::singleline(&mut self.second)
                    .id(Self::second_id())
                    .desired_width(300.0),
            );
            self.first_rect = Some(first.rect);
            self.second_rect = Some(second.rect);
        });
        self.focused = ctx.memory(|m| {
            if m.has_focus(Self::first_id()) {
                Some("first")
            } else if m.has_focus(Self::second_id()) {
                Some("second")
            } else {
                None
            }
        });
        self.window_focused = ctx.input(|i| i.focused);
    }
}

#[test]
fn focus_switches_to_the_clicked_control_and_outside_click_clears_keyboard_routing() {
    let mut h = Harness::new(1.0);
    let mut probe = FocusProbe::default();
    h.settle(|ctx| probe.show(ctx));

    // Give the first field initial focus, as a dialog does. Then type via the
    // synthetic egui event stream; only the focused field may change.
    h.ctx
        .memory_mut(|m| m.request_focus(FocusProbe::first_id()));
    h.frame(vec![Event::Text("alpha".into())], |ctx| probe.show(ctx));
    assert_eq!(probe.first, "alpha");
    assert!(probe.second.is_empty());
    assert_eq!(probe.focused, Some("first"));

    let second = probe.second_rect.unwrap().center();
    h.click(second, |ctx| probe.show(ctx));
    assert_eq!(probe.focused, Some("second"));
    h.frame(vec![Event::Text("beta".into())], |ctx| probe.show(ctx));
    assert_eq!(probe.second, "beta");
    assert_eq!(
        probe.first, "alpha",
        "the first field must not receive beta"
    );

    // Clicking empty background clears the focused widget. A later text event
    // must not be appended to either field.
    let background = pos2(PHYSICAL_WIDTH - 20.0, PHYSICAL_HEIGHT - 20.0);
    h.click(background, |ctx| probe.show(ctx));
    assert_eq!(
        probe.focused, None,
        "background click should surrender focus"
    );
    h.frame(vec![Event::Text("ghost".into())], |ctx| probe.show(ctx));
    assert_eq!(probe.first, "alpha");
    assert_eq!(probe.second, "beta");

    // Tab from the second field returns focus to the first and text follows it.
    let second = probe.second_rect.unwrap().center();
    h.click(second, |ctx| probe.show(ctx));
    assert_eq!(probe.focused, Some("second"));
    h.frame(
        vec![key_event(Key::Tab, true), key_event(Key::Tab, false)],
        |ctx| probe.show(ctx),
    );
    // egui 0.31 releases focus on the first Tab frame, then gives it to the
    // next widget on the following frame. Observe the settled state.
    h.frame(vec![], |ctx| probe.show(ctx));
    assert_eq!(probe.focused, Some("first"), "Tab should move focus");
    h.frame(vec![Event::Text("tabbed".into())], |ctx| probe.show(ctx));
    assert_eq!(probe.first, "alphatabbed");
    assert_eq!(probe.second, "beta");
    assert!(probe.window_focused);
}

#[test]
fn windows_font_fallback_covers_latin_cjk_symbols_and_emoji_in_ui_mono_and_bold() {
    let mut h = Harness::new(1.0);
    let report = install_fonts(&h.ctx);
    eprintln!("M0_FONTS {report:?}");
    h.frame(vec![], |_ctx| {});

    #[cfg(target_os = "windows")]
    {
        assert!(report.ui_primary.is_some(), "missing Windows UI font");
        assert!(report.cjk.is_some(), "missing Windows CJK fallback");
        assert!(report.mono.is_some(), "missing Windows monospace font");
    }

    let samples = [
        ("latin", "TermPier 0123456789"),
        ("cjk", "中文终端栈港 你好"),
        ("symbols", "→ ✓ … — × ·"),
        ("emoji", "🙂"),
    ];
    let families: [(&str, FontId); 3] = [
        ("proportional", font_ui(14.0)),
        ("monospace", font_mono(14.0)),
        ("bold", font_bold(14.0)),
    ];
    for (family, font) in &families {
        for (name, sample) in samples {
            let covered = h.ctx.fonts(|fonts| fonts.has_glyphs(font, sample));
            eprintln!("M0_FONT_GLYPHS family={family} sample={name} covered={covered}");
            assert!(
                covered,
                "{family} font lacks {name}: {sample:?} (report={report:?})"
            );
        }
        let galley = h.ctx.fonts(|fonts| {
            fonts.layout_no_wrap(
                "TermPier 中文 🙂".to_owned(),
                font.clone(),
                egui::Color32::WHITE,
            )
        });
        assert_eq!(galley.rows.len(), 1);
        assert_eq!(
            galley.rows[0].glyphs.len(),
            "TermPier 中文 🙂".chars().count()
        );
        assert!(
            galley.rows[0].glyphs.iter().all(|g| g.advance_width > 0.0),
            "{family}: zero-advance glyph in fallback run"
        );
    }
}

#[derive(Default)]
struct SplitProbe {
    ratio: f32,
    left: String,
    right: String,
    total_width: f32,
    left_width: f32,
    right_width: f32,
    handle: Option<Rect>,
    left_rect: Option<Rect>,
    right_rect: Option<Rect>,
    drag_frames: usize,
}

impl SplitProbe {
    fn show(&mut self, ctx: &Context) {
        egui::CentralPanel::default().show(ctx, |ui| {
            let total = ui.available_width();
            let handle_w = 14.0;
            let min = 180.0_f32;
            self.total_width = total;
            let available = (total - handle_w).max(min * 2.0);
            let ratio = self.ratio.clamp(min / available, 1.0 - min / available);
            self.ratio = ratio;
            let left_w = (available * ratio).clamp(min, available - min);
            let right_w = available - left_w;
            self.left_width = left_w;
            self.right_width = right_w;
            ui.heading("TermPier M0 split-pane probe");
            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(
                    vec2(left_w, 220.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.label("Pane A · 终端");
                        let response = ui.add(
                            TextEdit::singleline(&mut self.left)
                                .id(Id::new("m0-split-left"))
                                .desired_width(left_w - 8.0),
                        );
                        self.left_rect = Some(response.rect);
                        ui.label("独立滚动/输入状态 A");
                    },
                );
                let (handle_rect, response) =
                    ui.allocate_exact_size(vec2(handle_w, 220.0), Sense::click_and_drag());
                self.handle = Some(handle_rect);
                if response.dragged() {
                    self.drag_frames += 1;
                    let delta = ui.input(|i| i.pointer.delta().x);
                    self.ratio = ((left_w + delta) / available)
                        .clamp(min / available, 1.0 - min / available);
                }
                if response.double_clicked() {
                    self.ratio = 0.5;
                }
                let remaining = ui.available_width().max(min);
                ui.allocate_ui_with_layout(
                    vec2(remaining, 220.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.label("Pane B · 终端");
                        let response = ui.add(
                            TextEdit::singleline(&mut self.right)
                                .id(Id::new("m0-split-right"))
                                .desired_width(remaining - 8.0),
                        );
                        self.right_rect = Some(response.rect);
                        ui.label("独立滚动/输入状态 B");
                    },
                );
            });
        });
    }
}

#[test]
fn split_pane_drag_changes_width_with_minimums_and_keeps_independent_input() {
    let mut h = Harness::new(1.0);
    let mut probe = SplitProbe {
        ratio: 0.5,
        ..Default::default()
    };
    h.settle(|ctx| probe.show(ctx));
    assert!(probe.left_width > 180.0);
    assert!(probe.right_width > 180.0);
    assert!((probe.left_width + probe.right_width + 14.0 - probe.total_width).abs() < 0.5);

    let handle = probe.handle.unwrap().center();
    h.frame(vec![Event::PointerMoved(handle)], |ctx| probe.show(ctx));
    h.frame(
        vec![
            Event::PointerMoved(handle),
            Event::PointerButton {
                pos: handle,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::default(),
            },
        ],
        |ctx| probe.show(ctx),
    );
    h.frame(
        vec![Event::PointerMoved(handle + vec2(160.0, 0.0))],
        |ctx| probe.show(ctx),
    );
    h.frame(
        vec![
            Event::PointerMoved(handle + vec2(160.0, 0.0)),
            Event::PointerButton {
                pos: handle + vec2(160.0, 0.0),
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::default(),
            },
        ],
        |ctx| probe.show(ctx),
    );
    assert!(probe.drag_frames > 0, "splitter did not receive drag");
    assert!(probe.ratio > 0.5, "drag did not widen the left pane");
    assert!(probe.left_width + 1.0 >= probe.total_width * 0.5);
    assert!(probe.right_width >= 180.0);

    // Drag far past the right edge: the minimum pane width must hold.
    let handle = probe.handle.unwrap().center();
    h.frame(vec![Event::PointerMoved(handle)], |ctx| probe.show(ctx));
    h.frame(
        vec![Event::PointerButton {
            pos: handle,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::default(),
        }],
        |ctx| probe.show(ctx),
    );
    for dx in [500.0_f32, 2_000.0] {
        let p = handle + vec2(dx, 0.0);
        h.frame(vec![Event::PointerMoved(p)], |ctx| probe.show(ctx));
    }
    let p = handle + vec2(2_000.0, 0.0);
    h.frame(
        vec![Event::PointerButton {
            pos: p,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::default(),
        }],
        |ctx| probe.show(ctx),
    );
    assert!(
        probe.right_width >= 179.99,
        "right minimum pane width was violated: {}",
        probe.right_width
    );
    assert!(probe.left_width >= 179.99);

    // Click the two editors and use the synthetic text stream; each field owns
    // only its own string while the split is retained.
    let left = probe.left_rect.unwrap().center();
    h.click(left, |ctx| probe.show(ctx));
    h.frame(vec![Event::Text("left-only".into())], |ctx| probe.show(ctx));
    let right = probe.right_rect.unwrap().center();
    h.click(right, |ctx| probe.show(ctx));
    h.frame(vec![Event::Text("right-only".into())], |ctx| {
        probe.show(ctx)
    });
    assert_eq!(probe.left, "left-only");
    assert_eq!(probe.right, "right-only");
    eprintln!(
        "M0_SPLIT left={:.1} right={:.1} ratio={:.3} drag_frames={}",
        probe.left_width, probe.right_width, probe.ratio, probe.drag_frames
    );
}

#[derive(Default)]
struct LongListState {
    offset: f32,
    rendered_rows: usize,
    first_row: usize,
    end_row: usize,
}

fn long_list_ui(state: &mut LongListState) -> impl FnMut(&Context) + '_ {
    move |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading("TermPier M0 virtual long-list probe");
            ui.label(format!("{} rows", LONG_LIST_ROWS));
            let mut seen = 0_usize;
            let mut first = 0_usize;
            let mut end = 0_usize;
            egui::ScrollArea::vertical()
                .id_salt("m0-long-list")
                .max_height(400.0)
                .auto_shrink([false, false])
                .vertical_scroll_offset(state.offset)
                .show_rows(ui, 18.0, LONG_LIST_ROWS, |ui, range| {
                    seen = range.len();
                    first = range.start;
                    end = range.end;
                    for row in range {
                        ui.add(egui::Label::new(format!("row {row:05} · 中文列表示意")));
                    }
                });
            state.rendered_rows = seen;
            state.first_row = first;
            state.end_row = end;
        });
    }
}

#[test]
fn virtual_long_list_renders_only_visible_rows_and_can_reach_the_tail() {
    let mut h = Harness::new(1.0);
    let mut state = LongListState::default();
    for _ in 0..3 {
        h.frame(vec![], long_list_ui(&mut state));
    }
    assert!(state.rendered_rows > 0, "virtual list rendered no rows");
    assert!(
        state.rendered_rows < 120,
        "virtual list rendered {} rows for a 400px viewport",
        state.rendered_rows
    );
    assert_eq!(state.first_row, 0);
    eprintln!(
        "M0_LONG_LIST_VIRTUAL rows={} visible={} range={}..{}",
        LONG_LIST_ROWS, state.rendered_rows, state.first_row, state.end_row
    );

    state.offset = 1_000_000.0;
    h.frame(vec![], long_list_ui(&mut state));
    assert!(
        state.end_row == LONG_LIST_ROWS,
        "scrolled virtual list did not reach the last row: {}..{}",
        state.first_row,
        state.end_row
    );
    eprintln!(
        "M0_LONG_LIST_TAIL visible={} range={}..{}",
        state.rendered_rows, state.first_row, state.end_row
    );
}

#[test]
fn virtual_long_list_layout_is_cheaper_than_laying_out_every_label() {
    // This is an egui headless CPU comparison, not a GPU or end-to-end frame-time claim.
    fn measure(virtualize: bool, h: &mut Harness) -> (f32, usize) {
        let mut state = LongListState::default();
        let mut rendered = 0_usize;
        for _ in 0..2 {
            if virtualize {
                h.frame(vec![], long_list_ui(&mut state));
            } else {
                h.frame(vec![], |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("m0-naive")
                            .max_height(400.0)
                            .show(ui, |ui| {
                                for row in 0..LONG_LIST_ROWS {
                                    ui.add(egui::Label::new(format!(
                                        "row {row:05} · 中文列表示意"
                                    )));
                                }
                            });
                    });
                });
            }
        }
        let started = Instant::now();
        let frames = 5;
        for _ in 0..frames {
            if virtualize {
                h.frame(vec![], long_list_ui(&mut state));
                rendered = state.rendered_rows;
            } else {
                h.frame(vec![], |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("m0-naive")
                            .max_height(400.0)
                            .show(ui, |ui| {
                                for row in 0..LONG_LIST_ROWS {
                                    ui.add(egui::Label::new(format!(
                                        "row {row:05} · 中文列表示意"
                                    )));
                                }
                            });
                    });
                });
            }
        }
        let per_frame = started.elapsed().as_secs_f32() * 1000.0 / frames as f32;
        (per_frame, rendered)
    }

    let mut h = Harness::new(1.0);
    let (virtual_ms, virtual_rows) = measure(true, &mut h);
    let (naive_ms, _) = measure(false, &mut h);
    eprintln!(
        "M0_LONG_LIST_CPU virtual_ms={virtual_ms:.3} naive_ms={naive_ms:.3} virtual_visible_rows={virtual_rows} rows={LONG_LIST_ROWS}"
    );
    assert!(virtual_rows > 0 && virtual_rows < 120);
    assert!(
        virtual_ms < naive_ms,
        "virtualized list ({virtual_ms:.3}ms) was not cheaper than all-labels baseline ({naive_ms:.3}ms)"
    );
}
