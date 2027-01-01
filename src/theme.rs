//! Visual design tokens, system-font loading and egui style application.
//!
//! TermPier uses system fonts so no copyrighted font files need to be committed:
//! Windows (Segoe UI / Microsoft YaHei / Consolas), macOS (system UI / PingFang /
//! Menlo) and Linux (DejaVu / Noto Sans CJK / Noto Mono) are probed at startup.

use crate::model::ThemeSetting;
use egui::{
    Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Shadow,
    Stroke, TextStyle, ThemePreference, Visuals,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const BOLD_FAMILY_NAME: &str = "tp_bold";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontInstall {
    pub ui_primary: Option<String>,
    pub ui_bold: Option<String>,
    pub cjk: Option<String>,
    pub mono: Option<String>,
    pub cjk_bold: Option<String>,
}

impl FontInstall {
    pub fn summary(&self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        if let Some(v) = &self.ui_primary {
            parts.push(v);
        }
        if let Some(v) = &self.cjk {
            if self.ui_primary.as_ref() != Some(v) {
                parts.push(v);
            }
        }
        if let Some(v) = &self.mono {
            parts.push(v);
        }
        if parts.is_empty() {
            "egui 内置拉丁字体（未找到系统中文字体）".to_string()
        } else {
            format!("{}（系统字体）", parts.join(" + "))
        }
    }
}

/// Design tokens for one theme, aligned with the H5 prototype (GATE-UI-H5-PRE).
///
/// H5 tokens live in the first block of fields. The second block keeps every
/// pre-GATE field name as an alias so existing callers keep compiling; the
/// mapping is recorded here (light value / dark value):
///
/// | H5 token | value (light / dark) | legacy alias |
/// | --- | --- | --- |
/// | bg | #f4f7fb / #0e131b | bg |
/// | panel | #ffffff / #121922 | panel, elevated, input_bg |
/// | strip | #f7f9fc / #161e29 | surface, button, terminal_bar |
/// | hover | #edf2f9 / #202c3b | button_hover |
/// | line | #d7dfeb / #283342 | border, border_strong, terminal_border |
/// | soft | #e7ecf3 / #202b39 | surface2 |
/// | text | #1c2b42 / #e0e8f2 | text, terminal_text |
/// | muted | #415470 / #b1bfd1 | text_muted, terminal_muted |
/// | faint | #55677f / #92a3b9 | text_faint, terminal_faint |
/// | blue | #1a5fbe / #76afff | accent_text, terminal_blue |
/// | accent / accent-hover | #2468c9 / #1d59ad (light), #2869d4 / #3478e5 (dark) | accent, accent_hover |
/// | selected | #e0edff / #1c3555 | accent_soft |
/// | green / amber / red / purple | #007653 / #965300 / #bc2940 / #7341bb (light), #51d8aa / #f3bd72 / #ff878e / #b39aff (dark) | ok, warn, danger, - |
/// | terminal-bg | #fcfdff / #0b1017 | terminal_bg |
/// | terminal-fg | #1c2b42 / #e0e8f2 | terminal_text |
/// | accent-border | #1f5db4 / #4a87e8 | accent_border |
/// | focus | #1766c8 / #74acff | focus |
/// | scrim | #02081393 | scrim |
///
/// Derived values (not separate H5 tokens): softer semantic tints are the
/// semantic color mixed 12% over panel; accent_soft_strong is selected mixed
/// with 22% accent; terminal_prompt/system/banner map to terminal green /
/// yellow / blue. danger_solid / danger_hover are the H5 button.negative
/// colors (#b52d3e / #cc384a, identical in both themes); danger itself is the
/// semantic red token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub dark: bool,
    // ---- H5 token fields ----
    pub bg: Color32,
    pub panel: Color32,
    pub above: Color32,
    pub strip: Color32,
    pub hover: Color32,
    pub line: Color32,
    pub soft: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub faint: Color32,
    pub blue: Color32,
    pub accent: Color32,
    pub accent_hover: Color32,
    pub accent_border: Color32,
    pub on_accent: Color32,
    pub selected: Color32,
    pub green: Color32,
    pub mint: Color32,
    pub amber: Color32,
    pub yellow: Color32,
    pub red: Color32,
    pub purple: Color32,
    pub focus: Color32,
    pub green_soft: Color32,
    pub amber_soft: Color32,
    pub red_soft: Color32,
    pub purple_soft: Color32,
    pub scrim: Color32,
    pub danger_solid: Color32,
    pub danger_hover: Color32,
    pub dialog_shadow: Shadow,
    // ---- legacy field aliases (kept for pre-GATE callers) ----
    pub surface: Color32,
    pub surface2: Color32,
    pub button: Color32,
    pub button_hover: Color32,
    pub elevated: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    pub text_muted: Color32,
    pub text_faint: Color32,
    pub accent_soft: Color32,
    pub accent_soft_strong: Color32,
    pub accent_text: Color32,
    pub ok: Color32,
    pub ok_soft: Color32,
    pub warn: Color32,
    pub warn_soft: Color32,
    pub danger: Color32,
    pub danger_soft: Color32,
    pub input_bg: Color32,
    pub terminal_bg: Color32,
    pub terminal_bar: Color32,
    pub terminal_text: Color32,
    pub terminal_muted: Color32,
    pub terminal_prompt: Color32,
    pub terminal_error: Color32,
    pub terminal_system: Color32,
    pub terminal_banner: Color32,
    pub terminal_border: Color32,
    pub terminal_faint: Color32,
    pub terminal_blue: Color32,
    pub terminal_green: Color32,
    pub terminal_mint: Color32,
    pub terminal_amber: Color32,
    pub terminal_yellow: Color32,
    pub terminal_red: Color32,
    pub terminal_purple: Color32,
    pub demo: Color32,
    pub demo_soft: Color32,
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb(
        ((hex >> 16) & 0xff) as u8,
        ((hex >> 8) & 0xff) as u8,
        (hex & 0xff) as u8,
    )
}

/// Linear mix of two opaque colors: 0.0 returns `bg`, 1.0 returns `fg`.
pub fn blend(fg: Color32, bg: Color32, amount: f32) -> Color32 {
    let t = amount.clamp(0.0, 1.0);
    let ch = |a: u8, b: u8| -> u8 { (b as f32 + (a as f32 - b as f32) * t).round() as u8 };
    Color32::from_rgb(ch(fg.r(), bg.r()), ch(fg.g(), bg.g()), ch(fg.b(), bg.b()))
}

/// WCAG relative luminance (sRGB).
pub fn relative_luminance(c: Color32) -> f32 {
    fn channel(v: u8) -> f32 {
        let s = v as f32 / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b())
}

/// WCAG contrast ratio between two opaque colors.
pub fn contrast_ratio(a: Color32, b: Color32) -> f32 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

impl Palette {
    /// Only the named ANSI slots follow the theme. Extended colors and
    /// explicit RGB values belong to the application running in the PTY.
    pub(crate) fn terminal_ansi(&self) -> &'static [Color32; 16] {
        const DARK: [Color32; 16] = [
            rgb(0x0B0F14),
            rgb(0xE05252),
            rgb(0x58B368),
            rgb(0xD9A441),
            rgb(0x5B9DFF),
            rgb(0xB77CFF),
            rgb(0x39B8C7),
            rgb(0xC9D3E0),
            rgb(0x4B5563),
            rgb(0xFF7B72),
            rgb(0x7EE787),
            rgb(0xE3B341),
            rgb(0x79C0FF),
            rgb(0xD2A8FF),
            rgb(0x56D4DD),
            rgb(0xF0F6FC),
        ];
        const LIGHT: [Color32; 16] = [
            rgb(0x101927),
            rgb(0x95222B),
            rgb(0x16602B),
            rgb(0x734908),
            rgb(0x124D99),
            rgb(0x672B99),
            rgb(0x065963),
            rgb(0x414F63),
            rgb(0x566478),
            rgb(0xBA3039),
            rgb(0x16743D),
            rgb(0x895A00),
            rgb(0x135FD0),
            rgb(0x8435C2),
            rgb(0x086B78),
            rgb(0x526680),
        ];
        if self.dark {
            &DARK
        } else {
            &LIGHT
        }
    }

    pub fn dark() -> Self {
        let bg = rgb(0x0E131B);
        let panel = rgb(0x121922);
        let strip = rgb(0x161E29);
        let hover = rgb(0x202C3B);
        let line = rgb(0x283342);
        let soft = rgb(0x202B39);
        let text = rgb(0xE0E8F2);
        let muted = rgb(0xB1BFD1);
        let faint = rgb(0x92A3B9);
        let blue = rgb(0x76AFFF);
        let accent = rgb(0x2869D4);
        let accent_hover = rgb(0x3478E5);
        let accent_border = rgb(0x4A87E8);
        let selected = rgb(0x1C3555);
        let green = rgb(0x51D8AA);
        let mint = rgb(0x68DACB);
        let amber = rgb(0xF3BD72);
        let yellow = rgb(0xF2D14E);
        let red = rgb(0xFF878E);
        let purple = rgb(0xB39AFF);
        let focus = rgb(0x74ACFF);
        let green_soft = blend(green, panel, 0.12);
        let amber_soft = blend(amber, panel, 0.12);
        let red_soft = blend(red, panel, 0.12);
        let purple_soft = blend(purple, panel, 0.12);
        let accent_soft_strong = blend(accent, selected, 0.22);
        let terminal_bg = rgb(0x0B1017);
        Self {
            dark: true,
            bg,
            panel,
            above: rgb(0x1C2633),
            strip,
            hover,
            line,
            soft,
            text,
            muted,
            faint,
            blue,
            accent,
            accent_hover,
            accent_border,
            on_accent: Color32::WHITE,
            selected,
            green,
            mint,
            amber,
            yellow,
            red,
            purple,
            focus,
            green_soft,
            amber_soft,
            red_soft,
            purple_soft,
            scrim: Color32::from_rgba_unmultiplied(2, 8, 19, 147),
            danger_solid: rgb(0xB52D3E),
            danger_hover: rgb(0xCC384A),
            dialog_shadow: Shadow {
                offset: [0, 16],
                blur: 48,
                spread: 0,
                color: Color32::from_rgba_unmultiplied(0, 0, 0, 0x07),
            },
            surface: strip,
            surface2: soft,
            button: strip,
            button_hover: hover,
            elevated: panel,
            border: line,
            border_strong: line,
            text_muted: muted,
            text_faint: faint,
            accent_soft: selected,
            accent_soft_strong,
            accent_text: blue,
            ok: green,
            ok_soft: green_soft,
            warn: amber,
            warn_soft: amber_soft,
            danger: red,
            danger_soft: red_soft,
            input_bg: panel,
            terminal_bg,
            terminal_bar: strip,
            terminal_text: text,
            terminal_muted: muted,
            terminal_prompt: green,
            terminal_error: red,
            terminal_system: yellow,
            terminal_banner: blue,
            terminal_border: line,
            terminal_faint: faint,
            terminal_blue: blue,
            terminal_green: green,
            terminal_mint: mint,
            terminal_amber: amber,
            terminal_yellow: yellow,
            terminal_red: red,
            terminal_purple: purple,
            demo: amber,
            demo_soft: amber_soft,
        }
    }

    pub fn light() -> Self {
        let bg = rgb(0xF4F7FB);
        let panel = Color32::WHITE;
        let strip = rgb(0xF7F9FC);
        let hover = rgb(0xEDF2F9);
        let line = rgb(0xD7DFEB);
        let soft = rgb(0xE7ECF3);
        let text = rgb(0x1C2B42);
        let muted = rgb(0x415470);
        let faint = rgb(0x55677F);
        let blue = rgb(0x1A5FBE);
        let accent = rgb(0x2468C9);
        let accent_hover = rgb(0x1D59AD);
        let accent_border = rgb(0x1F5DB4);
        let selected = rgb(0xE0EDFF);
        let green = rgb(0x007653);
        let mint = rgb(0x006F70);
        let amber = rgb(0x965300);
        let yellow = rgb(0x8A6D00);
        let red = rgb(0xBC2940);
        let purple = rgb(0x7341BB);
        let focus = rgb(0x1766C8);
        let green_soft = blend(green, panel, 0.12);
        let amber_soft = blend(amber, panel, 0.12);
        let red_soft = blend(red, panel, 0.12);
        let purple_soft = blend(purple, panel, 0.12);
        let accent_soft_strong = blend(accent, selected, 0.22);
        let terminal_bg = rgb(0xFCFDFF);
        Self {
            dark: false,
            bg,
            panel,
            above: Color32::WHITE,
            strip,
            hover,
            line,
            soft,
            text,
            muted,
            faint,
            blue,
            accent,
            accent_hover,
            accent_border,
            on_accent: Color32::WHITE,
            selected,
            green,
            mint,
            amber,
            yellow,
            red,
            purple,
            focus,
            green_soft,
            amber_soft,
            red_soft,
            purple_soft,
            scrim: Color32::from_rgba_unmultiplied(2, 8, 19, 147),
            danger_solid: rgb(0xB52D3E),
            danger_hover: rgb(0xCC384A),
            dialog_shadow: Shadow {
                offset: [0, 16],
                blur: 48,
                spread: 0,
                color: Color32::from_rgba_unmultiplied(0x14, 0x29, 0x41, 0x2B),
            },
            surface: strip,
            surface2: soft,
            button: strip,
            button_hover: hover,
            elevated: panel,
            border: line,
            border_strong: line,
            text_muted: muted,
            text_faint: faint,
            accent_soft: selected,
            accent_soft_strong,
            accent_text: blue,
            ok: green,
            ok_soft: green_soft,
            warn: amber,
            warn_soft: amber_soft,
            danger: red,
            danger_soft: red_soft,
            input_bg: panel,
            terminal_bg,
            terminal_bar: strip,
            terminal_text: text,
            terminal_muted: muted,
            terminal_prompt: green,
            terminal_error: red,
            terminal_system: yellow,
            terminal_banner: blue,
            terminal_border: line,
            terminal_faint: faint,
            terminal_blue: blue,
            terminal_green: green,
            terminal_mint: mint,
            terminal_amber: amber,
            terminal_yellow: yellow,
            terminal_red: red,
            terminal_purple: purple,
            demo: amber,
            demo_soft: amber_soft,
        }
    }

    pub fn for_setting(setting: ThemeSetting, system_dark: bool) -> Self {
        let dark = match setting {
            ThemeSetting::System => system_dark,
            ThemeSetting::Light => false,
            ThemeSetting::Dark => true,
        };
        if dark {
            Self::dark()
        } else {
            Self::light()
        }
    }

    /// Translate the palette into egui's global widget visuals.
    pub fn visuals(&self) -> Visuals {
        let mut v = if self.dark {
            Visuals::dark()
        } else {
            Visuals::light()
        };
        v.dark_mode = self.dark;
        v.override_text_color = None;
        v.panel_fill = self.bg;
        v.window_fill = self.panel;
        v.window_stroke = Stroke::new(1.0, self.line);
        v.window_corner_radius = CornerRadius::same(10);
        v.window_shadow = self.dialog_shadow;
        v.menu_corner_radius = CornerRadius::same(10);
        v.extreme_bg_color = self.input_bg;
        v.faint_bg_color = self.strip;
        v.code_bg_color = self.terminal_bg;
        v.hyperlink_color = self.blue;
        v.warn_fg_color = self.amber;
        v.error_fg_color = self.red;
        v.selection.bg_fill = self.selected;
        v.selection.stroke = Stroke::new(1.0, self.accent);
        v.text_cursor.stroke = Stroke::new(1.6, self.accent);

        let radius = CornerRadius::same(6);
        v.widgets.noninteractive.bg_fill = self.panel;
        v.widgets.noninteractive.weak_bg_fill = self.surface;
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, self.line);
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, self.text);
        v.widgets.noninteractive.corner_radius = radius;
        v.widgets.noninteractive.expansion = 0.0;

        for (w, bg, stroke, fg) in [
            (&mut v.widgets.inactive, self.strip, self.line, self.text),
            (&mut v.widgets.hovered, self.hover, self.line, self.text),
            (&mut v.widgets.active, self.selected, self.accent, self.text),
            (&mut v.widgets.open, self.hover, self.line, self.text),
        ] {
            w.bg_fill = bg;
            w.weak_bg_fill = bg;
            w.bg_stroke = Stroke::new(1.0, stroke);
            w.fg_stroke = Stroke::new(1.0, fg);
            w.corner_radius = radius;
            w.expansion = 0.0;
        }
        v
    }
}

pub fn font_ui(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

pub fn bold_family() -> FontFamily {
    FontFamily::Name(Arc::from(BOLD_FAMILY_NAME))
}

pub fn font_bold(size: f32) -> FontId {
    FontId::new(size, bold_family())
}

pub fn font_mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

fn first_existing(paths: &[&str]) -> Option<PathBuf> {
    paths.iter().map(PathBuf::from).find(|p| p.is_file())
}

fn file_stem_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default()
}

fn read_font(path: &Path) -> Option<Vec<u8>> {
    std::fs::read(path).ok().filter(|b| !b.is_empty())
}

/// Loads system UI, CJK fallback and monospace fonts and registers a bold family.
/// Missing fonts are skipped; egui's built-in Latin fonts remain as fallback.
pub fn install_fonts(ctx: &Context) -> FontInstall {
    let mut fonts = FontDefinitions::default();
    let mut report = FontInstall {
        ui_primary: None,
        ui_bold: None,
        cjk: None,
        mono: None,
        cjk_bold: None,
    };

    let ui_primary = first_existing(&[
        "C:\\Windows\\Fonts\\segoeui.ttf",
        "/System/Library/Fonts/SFNS.ttf",
        "/System/Library/Fonts/Helvetica.ttc",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
    ]);
    let ui_bold = first_existing(&[
        "C:\\Windows\\Fonts\\segoeuib.ttf",
        "/System/Library/Fonts/SFNSBold.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
        "/usr/share/fonts/truetype/noto/NotoSans-Bold.ttf",
    ]);
    let cjk_regular = first_existing(&[
        "C:\\Windows\\Fonts\\msyh.ttc",
        "C:\\Windows\\Fonts\\msyh.ttf",
        "C:\\Windows\\Fonts\\simhei.ttf",
        "C:\\Windows\\Fonts\\Deng.ttf",
        "/System/Library/Fonts/PingFang.ttc",
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
        "/usr/share/fonts/wenquanyi/wqy-microhei/wqy-microhei.ttc",
    ]);
    let cjk_bold_path = first_existing(&[
        "C:\\Windows\\Fonts\\msyhbd.ttc",
        "C:\\Windows\\Fonts\\msyhbd.ttf",
        "/System/Library/Fonts/PingFang.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Bold.ttc",
    ]);
    let symbols = first_existing(&[
        "C:\\Windows\\Fonts\\seguisym.ttf",
        "/System/Library/Fonts/Apple Symbols.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ]);
    let mono = first_existing(&[
        "C:\\Windows\\Fonts\\consola.ttf",
        "/System/Library/Fonts/Menlo.ttc",
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
        "/usr/share/fonts/truetype/noto/NotoSansMono-Regular.ttf",
        "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
    ]);

    let mut load = |key: &str, path: Option<&PathBuf>, report_slot: &mut Option<String>| -> bool {
        if let Some(p) = path {
            if let Some(bytes) = read_font(p) {
                fonts
                    .font_data
                    .insert(key.to_string(), Arc::new(FontData::from_owned(bytes)));
                *report_slot = Some(file_stem_name(p));
                return true;
            }
        }
        false
    };

    let has_primary = load("tp_ui_primary", ui_primary.as_ref(), &mut report.ui_primary);
    let has_ui_bold = load("tp_ui_bold", ui_bold.as_ref(), &mut report.ui_bold);
    let has_cjk = load("tp_cjk", cjk_regular.as_ref(), &mut report.cjk);
    let has_cjk_bold = load(
        "tp_cjk_bold",
        cjk_bold_path.as_ref().or(cjk_regular.as_ref()),
        &mut report.cjk_bold,
    );
    let has_mono = load("tp_mono", mono.as_ref(), &mut report.mono);
    let mut symbol_name: Option<String> = None;
    let has_symbols = load("tp_symbols", symbols.as_ref(), &mut symbol_name);

    let default_prop = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let default_mono = fonts
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();

    let mut prop: Vec<String> = Vec::new();
    if has_primary {
        prop.push("tp_ui_primary".to_string());
    }
    if has_cjk {
        prop.push("tp_cjk".to_string());
    }
    if has_symbols {
        prop.push("tp_symbols".to_string());
    }
    if prop.is_empty() {
        if has_cjk_bold {
            prop.push("tp_cjk_bold".to_string());
        }
        if has_ui_bold {
            prop.push("tp_ui_bold".to_string());
        }
    }
    for f in default_prop.iter() {
        if !prop.contains(f) {
            prop.push(f.clone());
        }
    }
    fonts.families.insert(FontFamily::Proportional, prop);

    let mut mono_chain: Vec<String> = Vec::new();
    if has_mono {
        mono_chain.push("tp_mono".to_string());
    }
    if has_cjk {
        mono_chain.push("tp_cjk".to_string());
    }
    if has_symbols {
        mono_chain.push("tp_symbols".to_string());
    }
    if mono_chain.is_empty() && has_cjk_bold {
        mono_chain.push("tp_cjk_bold".to_string());
    }
    for f in default_mono.iter() {
        if !mono_chain.contains(f) {
            mono_chain.push(f.clone());
        }
    }
    fonts.families.insert(FontFamily::Monospace, mono_chain);

    let mut bold_chain: Vec<String> = Vec::new();
    if has_ui_bold {
        bold_chain.push("tp_ui_bold".to_string());
    }
    if has_cjk_bold {
        bold_chain.push("tp_cjk_bold".to_string());
    }
    if has_cjk {
        bold_chain.push("tp_cjk".to_string());
    }
    if has_primary {
        bold_chain.push("tp_ui_primary".to_string());
    }
    if has_symbols {
        bold_chain.push("tp_symbols".to_string());
    }
    for f in default_prop.iter() {
        if !bold_chain.contains(f) {
            bold_chain.push(f.clone());
        }
    }
    fonts
        .families
        .insert(FontFamily::Name(Arc::from(BOLD_FAMILY_NAME)), bold_chain);
    fonts
        .families
        .insert(FontFamily::Name(Arc::from("tp_mono_bold")), {
            let mut v = Vec::new();
            if has_mono {
                v.push("tp_mono".to_string());
            }
            if has_cjk_bold {
                v.push("tp_cjk_bold".to_string());
            }
            if has_cjk {
                v.push("tp_cjk".to_string());
            }
            for f in default_mono.iter() {
                if !v.contains(f) {
                    v.push(f.clone());
                }
            }
            v
        });

    ctx.set_fonts(fonts);
    report
}

/// Applies theme preference, palette visuals and typography to the egui context.
/// Called every frame; cheap enough and makes live theme changes immediate.
pub fn apply(ctx: &Context, setting: ThemeSetting) -> Palette {
    let pref = match setting {
        ThemeSetting::System => ThemePreference::System,
        ThemeSetting::Light => ThemePreference::Light,
        ThemeSetting::Dark => ThemePreference::Dark,
    };
    ctx.set_theme(pref);
    let dark = ctx.theme() == egui::Theme::Dark;
    let palette = if dark {
        Palette::dark()
    } else {
        Palette::light()
    };
    let visuals = palette.visuals();
    ctx.style_mut(|style| {
        style.visuals = visuals;
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(12.0, 6.0);
        style.spacing.menu_margin = Margin::same(8);
        style.spacing.window_margin = Margin::same(16);
        style.spacing.interact_size = egui::vec2(38.0, 32.0);
        style.spacing.combo_width = 120.0;
        style.spacing.scroll.floating = false;
        style.animation_time = 0.10;
        style.text_styles.insert(TextStyle::Small, font_ui(12.0));
        style.text_styles.insert(TextStyle::Body, font_ui(13.0));
        style.text_styles.insert(TextStyle::Button, font_ui(13.0));
        style
            .text_styles
            .insert(TextStyle::Heading, font_bold(19.0));
        style
            .text_styles
            .insert(TextStyle::Monospace, font_mono(13.0));
    });
    palette
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_resolution_follows_setting_and_system() {
        assert!(!Palette::for_setting(ThemeSetting::Light, true).dark);
        assert!(Palette::for_setting(ThemeSetting::Dark, false).dark);
        assert!(Palette::for_setting(ThemeSetting::System, true).dark);
        assert!(!Palette::for_setting(ThemeSetting::System, false).dark);
    }

    #[test]
    fn palettes_have_distinct_text_and_background_contrast() {
        for p in [Palette::dark(), Palette::light()] {
            assert_ne!(p.text, p.bg);
            assert_ne!(p.panel, p.border);
            assert_ne!(p.accent, p.bg);
            let visual = p.visuals();
            assert_eq!(visual.panel_fill, p.bg);
            assert_eq!(visual.dark_mode, p.dark);
            assert_eq!(visual.selection.bg_fill, p.selected);
            assert_eq!(visual.selection.bg_fill, p.accent_soft);
            assert_eq!(visual.panel_fill, p.bg);
            assert_eq!(visual.window_fill, p.panel);
            assert_eq!(p.surface, p.strip);
            assert_eq!(p.button, p.strip);
            assert_eq!(p.button_hover, p.hover);
            assert_eq!(p.border, p.line);
            assert_eq!(p.border_strong, p.line);
            assert_eq!(p.accent_text, p.blue);
            assert_eq!(p.ok, p.green);
            assert_eq!(p.warn, p.amber);
            assert_eq!(p.danger, p.red);
            assert_eq!(p.terminal_text, p.text);
        }
    }

    #[test]
    fn h5_light_terminal_uses_light_surface_with_seven_to_one_text_contrast() {
        let p = Palette::light();
        assert!(!p.dark, "application chrome remains the light theme");
        assert_eq!(p.terminal_bg, Color32::from_rgb(0xfc, 0xfd, 0xff));
        assert_eq!(p.terminal_text, Color32::from_rgb(0x1c, 0x2b, 0x42));
        assert!(relative_luminance(p.terminal_bg) > 0.9);
        let ratio = contrast_ratio(p.terminal_text, p.terminal_bg);
        assert!(ratio >= 7.0, "light terminal text contrast {ratio:.2}");
        for (name, fg) in [
            ("terminal_text", p.terminal_text),
            ("terminal_muted", p.terminal_muted),
            ("terminal_prompt", p.terminal_prompt),
            ("terminal_error", p.terminal_error),
            ("terminal_system", p.terminal_system),
            ("terminal_banner", p.terminal_banner),
        ] {
            let on_bg = contrast_ratio(fg, p.terminal_bg);
            assert!(on_bg >= 4.5, "{name} on terminal_bg contrast {on_bg:.2}");
        }
    }

    #[test]
    fn h5_dark_terminal_uses_dark_surface_with_high_contrast_text() {
        let p = Palette::dark();
        assert!(p.dark);
        assert_eq!(p.terminal_bg, Color32::from_rgb(0x0b, 0x10, 0x17));
        assert_eq!(p.terminal_text, Color32::from_rgb(0xe0, 0xe8, 0xf2));
        let ratio = contrast_ratio(p.terminal_text, p.terminal_bg);
        assert!(ratio >= 7.0, "dark terminal text contrast {ratio:.2}");
    }
    #[test]
    fn font_family_helpers_return_requested_sizes() {
        assert_eq!(font_ui(13.5).size, 13.5);
        assert_eq!(font_bold(20.0).size, 20.0);
        assert_eq!(font_mono(14.0).family, FontFamily::Monospace);
        assert!(matches!(font_bold(12.0).family, FontFamily::Name(_)));
    }
}
