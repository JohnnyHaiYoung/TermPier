//! Visual design tokens, system-font loading and egui style application.
//!
//! TermPier uses system fonts so no copyrighted font files need to be committed:
//! Windows (Segoe UI / Microsoft YaHei / Consolas), macOS (system UI / PingFang /
//! Menlo) and Linux (DejaVu / Noto Sans CJK / Noto Mono) are probed at startup.

use crate::model::ThemeSetting;
use egui::{
    Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Stroke,
    TextStyle, ThemePreference, Visuals,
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

/// Design tokens for one theme.
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub dark: bool,
    pub bg: Color32,
    pub panel: Color32,
    pub surface: Color32,
    pub surface2: Color32,
    pub button: Color32,
    pub button_hover: Color32,
    pub elevated: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    pub text: Color32,
    pub text_muted: Color32,
    pub text_faint: Color32,
    pub accent: Color32,
    pub accent_hover: Color32,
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
    pub demo: Color32,
    pub demo_soft: Color32,
    pub scrim: Color32,
}

fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb(
        ((hex >> 16) & 0xff) as u8,
        ((hex >> 8) & 0xff) as u8,
        (hex & 0xff) as u8,
    )
}

impl Palette {
    pub fn dark() -> Self {
        Self {
            dark: true,
            bg: rgb(0x0B0F14),
            panel: rgb(0x10151D),
            surface: rgb(0x151C26),
            surface2: rgb(0x1B2431),
            button: rgb(0x1A2330),
            button_hover: rgb(0x253244),
            elevated: rgb(0x19212D),
            border: rgb(0x263244),
            border_strong: rgb(0x374A63),
            text: rgb(0xE8EEF6),
            text_muted: rgb(0xACBACD),
            text_faint: rgb(0x8C9FB7),
            accent: rgb(0x5B9DFF),
            accent_hover: rgb(0x7AB0FF),
            accent_soft: rgb(0x1B2F4C),
            accent_soft_strong: rgb(0x26456E),
            accent_text: rgb(0x9EC5FF),
            ok: rgb(0x3DDC97),
            ok_soft: rgb(0x123528),
            warn: rgb(0xF5B84B),
            warn_soft: rgb(0x3A2D14),
            danger: rgb(0xFF7373),
            danger_soft: rgb(0x3D1F23),
            input_bg: rgb(0x0D131B),
            terminal_bg: rgb(0x080C11),
            terminal_bar: rgb(0x0E141C),
            terminal_text: rgb(0xD9E3F0),
            terminal_muted: rgb(0x8091A8),
            terminal_prompt: rgb(0x61D2B8),
            terminal_error: rgb(0xFF8A8A),
            terminal_system: rgb(0xF4C36A),
            terminal_banner: rgb(0x82B7FF),
            terminal_border: rgb(0x1D2A3B),
            demo: rgb(0xF5B84B),
            demo_soft: rgb(0x332812),
            scrim: Color32::from_black_alpha(150),
        }
    }

    pub fn light() -> Self {
        Self {
            dark: false,
            bg: rgb(0xEDF1F6),
            panel: rgb(0xFFFFFF),
            surface: rgb(0xF5F7FA),
            surface2: rgb(0xEBF0F6),
            button: rgb(0xF0F3F8),
            button_hover: rgb(0xE3EAF3),
            elevated: rgb(0xFFFFFF),
            border: rgb(0xD8E0EA),
            border_strong: rgb(0xBAC7D7),
            text: rgb(0x17212B),
            text_muted: rgb(0x485B70),
            text_faint: rgb(0x57697E),
            accent: rgb(0x2563EB),
            accent_hover: rgb(0x1D4FD7),
            accent_soft: rgb(0xE1ECFF),
            accent_soft_strong: rgb(0xC8DCFF),
            accent_text: rgb(0x1D4ED8),
            ok: rgb(0x076C4E),
            ok_soft: rgb(0xDAF4E8),
            warn: rgb(0x884C04),
            warn_soft: rgb(0xFFEFD2),
            danger: rgb(0xB92E40),
            danger_soft: rgb(0xFDE3E3),
            input_bg: rgb(0xFFFFFF),
            // H5 default: the light application chrome wraps a dark, high-
            // contrast terminal surface (the terminal is a separate visual
            // layer, not an inverted light form).
            terminal_bg: rgb(0x0B1220),
            terminal_bar: rgb(0x111A2B),
            terminal_text: rgb(0xE6EDF7),
            terminal_muted: rgb(0x9FB2C8),
            terminal_prompt: rgb(0x67E8C7),
            terminal_error: rgb(0xFF9A9A),
            terminal_system: rgb(0xF6CC7A),
            terminal_banner: rgb(0x8FC5FF),
            terminal_border: rgb(0x2A3A52),
            demo: rgb(0x884C04),
            demo_soft: rgb(0xFFEFD2),
            scrim: Color32::from_black_alpha(110),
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
        v.window_fill = self.elevated;
        v.window_stroke = Stroke::new(1.0, self.border);
        v.window_corner_radius = CornerRadius::same(12);
        v.menu_corner_radius = CornerRadius::same(10);
        v.extreme_bg_color = self.input_bg;
        v.faint_bg_color = self.surface;
        v.code_bg_color = self.terminal_bg;
        v.hyperlink_color = self.accent;
        v.warn_fg_color = self.warn;
        v.error_fg_color = self.danger;
        v.selection.bg_fill = self.accent_soft_strong;
        v.selection.stroke = Stroke::new(1.0, self.accent);
        v.text_cursor.stroke = Stroke::new(1.6, self.accent);

        let radius = CornerRadius::same(6);
        v.widgets.noninteractive.bg_fill = self.panel;
        v.widgets.noninteractive.weak_bg_fill = self.surface;
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, self.border);
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, self.text);
        v.widgets.noninteractive.corner_radius = radius;
        v.widgets.noninteractive.expansion = 0.0;

        for (w, bg, stroke, fg) in [
            (&mut v.widgets.inactive, self.button, self.border, self.text),
            (
                &mut v.widgets.hovered,
                self.button_hover,
                self.border_strong,
                self.text,
            ),
            (
                &mut v.widgets.active,
                self.accent_soft_strong,
                self.accent,
                self.text,
            ),
            (
                &mut v.widgets.open,
                self.button_hover,
                self.border_strong,
                self.text,
            ),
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
        style.spacing.button_padding = egui::vec2(10.0, 5.0);
        style.spacing.menu_margin = Margin::same(8);
        style.spacing.window_margin = Margin::same(16);
        style.spacing.interact_size = egui::vec2(38.0, 28.0);
        style.spacing.combo_width = 120.0;
        style.spacing.scroll.floating = false;
        style.animation_time = 0.10;
        style.text_styles.insert(TextStyle::Small, font_ui(11.0));
        style.text_styles.insert(TextStyle::Body, font_ui(13.2));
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
            assert_eq!(visual.selection.bg_fill, p.accent_soft_strong);
        }
    }

    fn relative_luminance(c: Color32) -> f32 {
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

    fn contrast_ratio(a: Color32, b: Color32) -> f32 {
        let la = relative_luminance(a);
        let lb = relative_luminance(b);
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    #[test]
    fn light_theme_keeps_h5_dark_terminal_surface_with_high_contrast_tokens() {
        let p = Palette::light();
        assert!(!p.dark, "application chrome remains the light theme");
        assert!(
            relative_luminance(p.terminal_bg) < 0.02,
            "light theme terminal surface must stay dark"
        );
        assert!(
            relative_luminance(p.terminal_bar) < 0.03,
            "terminal toolbar stays in the dark terminal layer"
        );
        assert!(
            contrast_ratio(p.terminal_text, p.terminal_bg) >= 12.0,
            "terminal main text needs H5-level contrast"
        );
        for (name, fg) in [
            ("terminal_text", p.terminal_text),
            ("terminal_muted", p.terminal_muted),
            ("terminal_prompt", p.terminal_prompt),
            ("terminal_error", p.terminal_error),
            ("terminal_system", p.terminal_system),
            ("terminal_banner", p.terminal_banner),
        ] {
            let on_bg = contrast_ratio(fg, p.terminal_bg);
            let on_bar = contrast_ratio(fg, p.terminal_bar);
            assert!(on_bg >= 7.0, "{name} on terminal_bg contrast {on_bg:.2}");
            assert!(on_bar >= 7.0, "{name} on terminal_bar contrast {on_bar:.2}");
        }
    }
    #[test]
    fn font_family_helpers_return_requested_sizes() {
        assert_eq!(font_ui(13.5).size, 13.5);
        assert_eq!(font_bold(20.0).size, 20.0);
        assert_eq!(font_mono(14.0).family, FontFamily::Monospace);
        assert!(matches!(font_bold(12.0).family, FontFamily::Name(_)));
    }
}
