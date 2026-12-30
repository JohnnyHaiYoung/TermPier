//! GATE-UI-H5-PRE base UI-kit contract tests.
//!
//! These tests pin the H5 palette tokens, terminal contrast, the shared vector
//! icon set, the 32px control primitives and real click handling for the
//! capsule switch / icon button using headless egui frames.

use egui::{
    vec2, Context, Event, FullOutput, Modifiers, PointerButton, Pos2, RawInput, Rect, Response,
};
use std::cell::RefCell;
use std::collections::HashSet;
use termpier::app::icons::{paint_icon, UiIcon, ICON_BOX, ICON_STROKE};
use termpier::app::widgets::{
    box_button, danger_button, dialog_footer, dialog_frame, dialog_title_bar, dropdown, ic_button,
    ic_button_sized, mini_button, primary_button, primary_button_icon, recorded_rect,
    recorded_rects, secondary_button, secondary_button_icon, selected_button, selected_button_icon,
    switch_with_label, toggle_button, ui_rects, SWITCH_HEIGHT, SWITCH_WIDTH,
};
use termpier::model::ThemeSetting;
use termpier::theme::{apply, blend, contrast_ratio, install_fonts, relative_luminance, Palette};

fn rgb(hex: u32) -> egui::Color32 {
    egui::Color32::from_rgb(
        ((hex >> 16) & 0xff) as u8,
        ((hex >> 8) & 0xff) as u8,
        (hex & 0xff) as u8,
    )
}

#[test]
fn h5_light_tokens_are_exact() {
    let p = Palette::light();
    for (name, actual, expected) in [
        ("bg", p.bg, 0xf4f7fb),
        ("panel", p.panel, 0xffffff),
        ("above", p.above, 0xffffff),
        ("strip", p.strip, 0xf7f9fc),
        ("hover", p.hover, 0xedf2f9),
        ("line", p.line, 0xd7dfeb),
        ("soft", p.soft, 0xe7ecf3),
        ("text", p.text, 0x1c2b42),
        ("muted", p.muted, 0x415470),
        ("faint", p.faint, 0x55677f),
        ("blue", p.blue, 0x1a5fbe),
        ("accent", p.accent, 0x2468c9),
        ("accent_hover", p.accent_hover, 0x1d59ad),
        ("accent_border", p.accent_border, 0x1f5db4),
        ("on_accent", p.on_accent, 0xffffff),
        ("selected", p.selected, 0xe0edff),
        ("green", p.green, 0x007653),
        ("mint", p.mint, 0x006f70),
        ("amber", p.amber, 0x965300),
        ("yellow", p.yellow, 0x8a6d00),
        ("red", p.red, 0xbc2940),
        ("purple", p.purple, 0x7341bb),
        ("focus", p.focus, 0x1766c8),
        ("terminal_bg", p.terminal_bg, 0xfcfdff),
        ("terminal_text", p.terminal_text, 0x1c2b42),
        ("terminal_bar", p.terminal_bar, 0xf7f9fc),
        ("terminal_muted", p.terminal_muted, 0x415470),
        ("terminal_prompt", p.terminal_prompt, 0x007653),
        ("terminal_error", p.terminal_error, 0xbc2940),
        ("terminal_system", p.terminal_system, 0x8a6d00),
        ("terminal_banner", p.terminal_banner, 0x1a5fbe),
        ("terminal_border", p.terminal_border, 0xd7dfeb),
        ("danger_solid", p.danger_solid, 0xb52d3e),
        ("danger_hover", p.danger_hover, 0xcc384a),
        ("demo", p.demo, 0x965300),
    ] {
        assert_eq!(actual, rgb(expected), "light token {name}");
    }
    assert_scrim(&p);
    assert_eq!(p.green_soft, blend(p.green, p.panel, 0.12));
    assert_eq!(p.amber_soft, blend(p.amber, p.panel, 0.12));
    assert_eq!(p.red_soft, blend(p.red, p.panel, 0.12));
    assert_eq!(p.purple_soft, blend(p.purple, p.panel, 0.12));
    // Legacy field names keep their pre-GATE meaning as H5 token aliases.
    assert_eq!(p.surface, p.strip);
    assert_eq!(p.button, p.strip);
    assert_eq!(p.button_hover, p.hover);
    assert_eq!(p.border, p.line);
    assert_eq!(p.border_strong, p.line);
    assert_eq!(p.elevated, p.panel);
    assert_eq!(p.input_bg, p.panel);
    assert_eq!(p.accent_soft, p.selected);
    assert_eq!(p.accent_text, p.blue);
    assert_eq!(p.ok, p.green);
    assert_eq!(p.warn, p.amber);
    assert_eq!(p.danger, p.red);
    let visual = p.visuals();
    assert_eq!(visual.selection.bg_fill, p.selected);
    assert_eq!(visual.window_fill, p.panel);
    assert!(!visual.dark_mode);
}

#[test]
fn h5_dark_tokens_are_exact() {
    let p = Palette::dark();
    for (name, actual, expected) in [
        ("bg", p.bg, 0x0e131b),
        ("panel", p.panel, 0x121922),
        ("above", p.above, 0x1c2633),
        ("strip", p.strip, 0x161e29),
        ("hover", p.hover, 0x202c3b),
        ("line", p.line, 0x283342),
        ("soft", p.soft, 0x202b39),
        ("text", p.text, 0xe0e8f2),
        ("muted", p.muted, 0xb1bfd1),
        ("faint", p.faint, 0x92a3b9),
        ("blue", p.blue, 0x76afff),
        ("accent", p.accent, 0x2869d4),
        ("accent_hover", p.accent_hover, 0x3478e5),
        ("accent_border", p.accent_border, 0x4a87e8),
        ("selected", p.selected, 0x1c3555),
        ("green", p.green, 0x51d8aa),
        ("mint", p.mint, 0x68dacb),
        ("amber", p.amber, 0xf3bd72),
        ("yellow", p.yellow, 0xf2d14e),
        ("red", p.red, 0xff878e),
        ("purple", p.purple, 0xb39aff),
        ("focus", p.focus, 0x74acff),
        ("terminal_bg", p.terminal_bg, 0x0b1017),
        ("terminal_text", p.terminal_text, 0xe0e8f2),
        ("terminal_bar", p.terminal_bar, 0x161e29),
        ("terminal_prompt", p.terminal_prompt, 0x51d8aa),
        ("terminal_error", p.terminal_error, 0xff878e),
        ("terminal_system", p.terminal_system, 0xf2d14e),
        ("terminal_banner", p.terminal_banner, 0x76afff),
        ("danger_solid", p.danger_solid, 0xb52d3e),
        ("danger_hover", p.danger_hover, 0xcc384a),
    ] {
        assert_eq!(actual, rgb(expected), "dark token {name}");
    }
    assert_scrim(&p);
    assert_eq!(p.surface, p.strip);
    assert_eq!(p.button_hover, p.hover);
    assert_eq!(p.border, p.line);
    assert_eq!(p.accent_soft, p.selected);
    assert_eq!(p.accent_text, p.blue);
    assert_eq!(p.ok, p.green);
    assert_eq!(p.warn, p.amber);
    assert_eq!(p.danger, p.red);
    let visual = p.visuals();
    assert!(visual.dark_mode);
    assert_eq!(visual.selection.bg_fill, p.selected);
    assert_eq!(visual.window_fill, p.panel);
}

#[test]
fn terminal_surfaces_keep_seven_to_one_text_contrast_in_both_themes() {
    let light = Palette::light();
    assert!(relative_luminance(light.terminal_bg) > 0.9);
    let light_ratio = contrast_ratio(light.terminal_text, light.terminal_bg);
    assert!(
        light_ratio >= 7.0,
        "light terminal contrast {light_ratio:.2} must be >= 7:1"
    );
    assert!(contrast_ratio(light.text, light.panel) >= 7.0);
    assert!(contrast_ratio(light.text, light.bg) >= 7.0);

    let dark = Palette::dark();
    assert!(relative_luminance(dark.terminal_bg) < 0.02);
    let dark_ratio = contrast_ratio(dark.terminal_text, dark.terminal_bg);
    assert!(
        dark_ratio >= 7.0,
        "dark terminal contrast {dark_ratio:.2} must be >= 7:1"
    );
    assert_eq!(light.terminal_text, light.text);
    assert_eq!(dark.terminal_text, dark.text);
}

fn is_emoji_or_icon_font(c: char) -> bool {
    let u = c as u32;
    matches!(u, 0x1F000..=0x1FAFF | 0x2600..=0x27BF | 0xFE0F | 0x200D | 0xE000..=0xF8FF)
}

fn assert_scrim(p: &Palette) {
    // H5 scrim is #02081393. Color32 stores premultiplied u8 channels, so the
    // unmultiplied round-trip may differ by one code point.
    let scrim = p.scrim.to_srgba_unmultiplied();
    assert_eq!(scrim[3], 147, "scrim alpha");
    for (got, want) in scrim[..3].iter().zip([2i32, 8, 19]) {
        assert!(
            (*got as i32 - want).abs() <= 1,
            "scrim channel {got} should be within 1 of {want}"
        );
    }
}

#[test]
fn icon_set_covers_all_h5_icons_without_emoji_or_font_glyphs() {
    let required = [
        "logo",
        "term",
        "shell",
        "server",
        "folder",
        "inbox",
        "plus",
        "x",
        "edit",
        "more",
        "copy",
        "search",
        "refresh",
        "openFolder",
        "download",
        "sun",
        "moon",
        "gear",
        "code",
        "lock",
        "star",
        "star-filled",
        "panel-left",
        "panel-right",
        "focus",
        "up",
        "chevron-down",
        "check",
    ];
    let mut names = HashSet::new();
    for icon in UiIcon::ALL {
        let name = icon.name();
        assert!(!name.is_empty());
        assert!(name.is_ascii(), "icon name must be ASCII: {name}");
        assert!(names.insert(name), "duplicate icon name: {name}");
        assert!(required.contains(&name), "unexpected icon name: {name}");
    }
    assert_eq!(UiIcon::ALL.len(), required.len());
    for needed in required {
        assert!(names.contains(needed), "missing icon: {needed}");
    }
    let source = include_str!("../src/app/icons.rs");
    let bad: Vec<char> = source
        .chars()
        .filter(|c| is_emoji_or_icon_font(*c))
        .collect();
    assert!(
        bad.is_empty(),
        "icons.rs must not contain emoji/private-use glyphs: {bad:?}"
    );
    assert!(!source.contains("font_ui") && !source.contains(".text("));
    assert!(ICON_BOX == 16.0 && ICON_STROKE == 1.75);
}

#[test]
fn every_icon_paints_real_egui_shapes() {
    let ctx = Context::default();
    let mut painted = 0usize;
    let mut shape_count = 0usize;
    for _ in 0..2 {
        let output = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900.0, 700.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    painted = 0;
                    for icon in UiIcon::ALL {
                        let (rect, _) =
                            ui.allocate_exact_size(vec2(ICON_BOX, ICON_BOX), egui::Sense::hover());
                        paint_icon(
                            ui.painter(),
                            rect,
                            icon,
                            egui::Color32::from_rgb(0x1c, 0x2b, 0x42),
                            ICON_STROKE,
                        );
                        painted += 1;
                    }
                });
            },
        );
        shape_count = output.shapes.len();
    }
    assert_eq!(painted, UiIcon::ALL.len());
    assert!(
        shape_count >= UiIcon::ALL.len(),
        "each icon must emit at least one egui shape (got {shape_count})"
    );
}

struct Harness {
    ctx: Context,
    time: f64,
}

impl Harness {
    fn new() -> Self {
        let ctx = Context::default();
        let _ = install_fonts(&ctx);
        let _ = apply(&ctx, ThemeSetting::Light);
        Self { ctx, time: 0.0 }
    }

    fn frame(&mut self, events: Vec<Event>, mut show: impl FnMut(&Context)) -> FullOutput {
        self.time += 0.025;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1100.0, 800.0))),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        self.ctx.run(input, |ctx| show(ctx))
    }

    fn settle(&mut self, mut show: impl FnMut(&Context)) {
        for _ in 0..3 {
            self.frame(Vec::new(), &mut show);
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

fn button_height(rects: &[(&'static str, Rect)], name: &str) -> f32 {
    rects
        .iter()
        .find(|(n, _)| *n == name)
        .unwrap_or_else(|| panic!("missing captured button {name}"))
        .1
        .height()
}

fn button_rect(rects: &[(&'static str, Rect)], name: &str) -> Rect {
    rects
        .iter()
        .find(|(n, _)| *n == name)
        .unwrap_or_else(|| panic!("missing captured button {name}"))
        .1
}

#[test]
fn control_primitives_are_32px_high_with_compact_icon_sizes() {
    let p = Palette::light();
    let rects: RefCell<Vec<(&'static str, Rect)>> = RefCell::new(Vec::new());
    let mut h = Harness::new();
    let mut show = |ctx: &Context| {
        egui::CentralPanel::default().show(ctx, |ui| {
            let row = |name: &'static str, r: Response| {
                rects.borrow_mut().push((name, r.rect));
            };
            ui.horizontal(|ui| {
                let r = primary_button(ui, &p, "保存");
                row("primary", r);
            });
            ui.horizontal(|ui| {
                let r = primary_button_icon(ui, &p, UiIcon::Plus, "新建 SSH 连接");
                row("primary_icon", r);
            });
            ui.horizontal(|ui| {
                let r = secondary_button(ui, &p, "取消");
                row("secondary", r);
            });
            ui.horizontal(|ui| {
                let r = secondary_button_icon(ui, &p, UiIcon::OpenFolder, "导入 OpenSSH");
                row("secondary_icon", r);
            });
            ui.horizontal(|ui| {
                let r = box_button(ui, &p, "导出");
                row("box", r);
            });
            ui.horizontal(|ui| {
                let r = selected_button(ui, &p, "连接");
                row("selected", r);
            });
            ui.horizontal(|ui| {
                let r = selected_button_icon(ui, &p, UiIcon::Edit, "编辑");
                row("selected_icon", r);
            });
            ui.horizontal(|ui| {
                let r = danger_button(ui, &p, "确认删除");
                row("danger", r);
            });
            ui.horizontal(|ui| {
                let r = toggle_button(ui, &p, UiIcon::PanelLeft, "文件", true);
                row("toggle", r);
            });
            ui.horizontal(|ui| {
                let r = mini_button(ui, &p, "清除筛选");
                row("mini", r);
            });
            ui.horizontal(|ui| {
                let r = ic_button(ui, &p, UiIcon::More, "更多操作", false);
                row("ic32", r);
            });
            ui.horizontal(|ui| {
                let r = ic_button_sized(ui, &p, UiIcon::Copy, "复制地址", false, 24.0);
                row("ic24", r);
            });
            ui.horizontal(|ui| {
                let r = ic_button_sized(ui, &p, UiIcon::X, "关闭", false, 28.0);
                row("ic28", r);
            });
        });
    };
    h.settle(&mut show);
    let snapshot = rects.borrow().clone();
    for name in [
        "primary",
        "primary_icon",
        "secondary",
        "secondary_icon",
        "box",
        "selected",
        "selected_icon",
        "danger",
        "toggle",
    ] {
        assert_eq!(button_height(&snapshot, name), 32.0, "{name} height");
    }
    assert_eq!(button_height(&snapshot, "mini"), 28.0);
    assert_eq!(button_rect(&snapshot, "ic32").size(), vec2(32.0, 32.0));
    assert_eq!(button_rect(&snapshot, "ic24").size(), vec2(24.0, 24.0));
    assert_eq!(button_rect(&snapshot, "ic28").size(), vec2(28.0, 28.0));
    assert!(
        button_rect(&snapshot, "primary_icon").width() > button_rect(&snapshot, "primary").width()
    );
    assert!(
        button_rect(&snapshot, "secondary_icon").width()
            > button_rect(&snapshot, "secondary").width()
    );
    assert_eq!(
        recorded_rect(&h.ctx, "更多操作"),
        Some(button_rect(&snapshot, "ic32")),
        "icon button rects are recorded under their accessible label"
    );
    assert_eq!(recorded_rects(&h.ctx, "保存").len(), 1);
    assert!(ui_rects(&h.ctx).iter().any(|e| e.key == "新建 SSH 连接"));
}

struct ClickState {
    value: bool,
    switch_rect: Rect,
    switch_clicks: usize,
    icon_rect: Rect,
    icon_clicks: usize,
}

impl Default for ClickState {
    fn default() -> Self {
        Self {
            value: false,
            switch_rect: Rect::NOTHING,
            switch_clicks: 0,
            icon_rect: Rect::NOTHING,
            icon_clicks: 0,
        }
    }
}

#[test]
fn switch_and_icon_button_handle_real_pointer_clicks() {
    let p = Palette::light();
    let state = RefCell::new(ClickState::default());
    let mut h = Harness::new();
    let mut show = |ctx: &Context| {
        let mut st = state.borrow_mut();
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_space(20.0);
            ui.horizontal(|ui| {
                let r = switch_with_label(ui, &p, "跟随系统外观", &mut st.value);
                st.switch_rect = r.rect;
                if r.clicked() {
                    st.switch_clicks += 1;
                }
            });
            ui.add_space(20.0);
            ui.horizontal(|ui| {
                let r = ic_button(ui, &p, UiIcon::Gear, "设置", false);
                st.icon_rect = r.rect;
                if r.clicked() {
                    st.icon_clicks += 1;
                }
            });
        });
    };
    h.settle(&mut show);
    let (switch_rect, switch_center, icon_rect, icon_center) = {
        let st = state.borrow();
        (
            st.switch_rect,
            st.switch_rect.center(),
            st.icon_rect,
            st.icon_rect.center(),
        )
    };
    assert_eq!(switch_rect.size(), vec2(SWITCH_WIDTH, SWITCH_HEIGHT));
    assert_eq!(switch_rect.size(), vec2(34.0, 18.0));
    assert_eq!(icon_rect.size(), vec2(32.0, 32.0));
    assert_eq!(
        recorded_rect(&h.ctx, "设置"),
        Some(icon_rect),
        "recorded rect helper locates icon buttons without painted text"
    );
    assert_eq!(recorded_rect(&h.ctx, "跟随系统外观"), Some(switch_rect));
    assert!(!state.borrow().value);

    h.click(switch_center, &mut show);
    assert!(
        state.borrow().value,
        "clicking the capsule switch toggles the bool"
    );
    assert_eq!(state.borrow().switch_clicks, 1);

    h.click(icon_center, &mut show);
    assert_eq!(
        state.borrow().icon_clicks,
        1,
        "icon button handles real pointer clicks"
    );

    h.click(switch_center, &mut show);
    assert!(!state.borrow().value);
    assert_eq!(state.borrow().switch_clicks, 2);

    // widget_info labels register on the accesskit tree when available.
    let out = h.frame(Vec::new(), &mut show);
    if let Some(update) = out.platform_output.accesskit_update {
        let debug = format!("{update:?}");
        assert!(
            debug.contains("跟随系统外观"),
            "switch accessible name must be exposed (widget_info)"
        );
        assert!(
            debug.contains("设置"),
            "icon button accessible name must be exposed (widget_info)"
        );
    }
}

#[test]
fn dialog_helpers_compile_and_produce_expected_shapes() {
    // Contract smoke-test for the shared dialog facade: frame + title bar + footer.
    let p = Palette::light();
    let frame = dialog_frame(&p);
    assert_eq!(frame.fill, p.panel);
    assert_eq!(frame.stroke.color, p.line);
    assert_eq!(frame.shadow, p.dialog_shadow);

    let outcomes = RefCell::new(Vec::<(&'static str, bool)>::new());
    let mut h = Harness::new();
    let mut show = |ctx: &Context| {
        egui::CentralPanel::default().show(ctx, |ui| {
            if dialog_title_bar(ui, &p, "危险确认") {
                outcomes.borrow_mut().push(("close", true));
            }
            let (cancel, confirm) = dialog_footer(ui, &p, "删除", true);
            if cancel {
                outcomes.borrow_mut().push(("cancel", true));
            }
            if confirm {
                outcomes.borrow_mut().push(("confirm", true));
            }
        });
    };
    h.settle(&mut show);
    assert!(outcomes.borrow().is_empty());
}

#[test]
fn dropdown_builds_a_real_combo_box() {
    let p = Palette::light();
    let mut selected = 0usize;
    let choices = ["全部状态", "已连接", "未连接"];
    let mut h = Harness::new();
    let mut show = |ctx: &Context| {
        egui::CentralPanel::default().show(ctx, |ui| {
            dropdown(
                ui,
                &p,
                "ui-kit-contract-status",
                choices[selected],
                120.0,
                |ui| {
                    for (i, choice) in choices.iter().enumerate() {
                        if ui.selectable_label(i == selected, *choice).clicked() {
                            selected = i;
                        }
                    }
                },
            );
        });
    };
    h.settle(&mut show);
    assert_eq!(selected, 0);
}
