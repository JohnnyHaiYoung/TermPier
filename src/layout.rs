//! Presentation layout rules, independent of egui.
//!
//! Manual width/visibility preferences are per host and persisted. Adaptive
//! drawer fallback and focus mode are temporary and never written to those
//! preferences.

use crate::model::{
    LayoutPrefs, DEFAULT_LEFT_WIDTH, DEFAULT_RIGHT_WIDTH, MAX_LEFT_WIDTH, MAX_RIGHT_WIDTH,
    MIN_LEFT_WIDTH, MIN_RIGHT_WIDTH,
};

/// Hit area width of the draggable divider, in logical points. The divider is
/// an overlay centered on the panel boundary, so it does not consume layout
/// width and the suggested 256 / 904 / 280 split fits a 1440 wide window.
pub const DIVIDER_WIDTH: f32 = 6.0;
/// Terminal-first target: aim to keep roughly 80 monospace columns visible.
pub const TARGET_TERMINAL_COLUMNS: f32 = 80.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Side {
    Left,
    Right,
}

impl Side {
    pub fn label(self) -> &'static str {
        match self {
            Side::Left => "文件",
            Side::Right => "系统",
        }
    }

    pub fn opposite(self) -> Side {
        match self {
            Side::Left => Side::Right,
            Side::Right => Side::Left,
        }
    }
}

/// Minimum width the terminal needs for ~80 columns at the current font.
pub fn terminal_min_width(char_width: f32, horizontal_padding: f32) -> f32 {
    TARGET_TERMINAL_COLUMNS * char_width.max(1.0) + horizontal_padding.max(0.0)
}

/// The computed presentation for one frame. Nothing here is persisted.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutPlan {
    pub focus: bool,
    /// Side panel is currently laid out inline beside the terminal.
    pub left_inline: bool,
    pub right_inline: bool,
    /// Preference says visible, but the window is too narrow: offer a drawer.
    pub left_adaptive_hidden: bool,
    pub right_adaptive_hidden: bool,
    /// Effective inline width (only meaningful while inline is true).
    pub left_width: f32,
    pub right_width: f32,
    pub terminal_width: f32,
}

impl LayoutPlan {
    pub fn left_drawer_available(&self) -> bool {
        self.left_adaptive_hidden
    }

    pub fn right_drawer_available(&self) -> bool {
        self.right_adaptive_hidden
    }

    pub fn inline_side_count(&self) -> usize {
        usize::from(self.left_inline) + usize::from(self.right_inline)
    }
}

/// Decide inline panels and adaptive drawer fallback.
///
/// Right is moved to a drawer before left. Manual hidden sides stay hidden and
/// are never turned into drawers. Focus mode temporarily hides both.
pub fn compute_layout(
    window_width: f32,
    prefs: LayoutPrefs,
    focus: bool,
    terminal_min: f32,
) -> LayoutPlan {
    let prefs = prefs.sanitized();
    let width = window_width.max(0.0);
    let min_term = terminal_min.max(0.0);

    if focus {
        return LayoutPlan {
            focus: true,
            left_inline: false,
            right_inline: false,
            left_adaptive_hidden: false,
            right_adaptive_hidden: false,
            left_width: prefs.left_width,
            right_width: prefs.right_width,
            terminal_width: width,
        };
    }

    let mut right_inline = false;
    let mut right_adaptive_hidden = false;
    if prefs.right_visible {
        let left_reserve = if prefs.left_visible {
            prefs.left_width
        } else {
            0.0
        };
        if width >= left_reserve + prefs.right_width + min_term {
            right_inline = true;
        } else {
            right_adaptive_hidden = true;
        }
    }

    let mut left_inline = false;
    let mut left_adaptive_hidden = false;
    if prefs.left_visible {
        let right_reserve = if right_inline { prefs.right_width } else { 0.0 };
        if width >= prefs.left_width + right_reserve + min_term {
            left_inline = true;
        } else {
            left_adaptive_hidden = true;
        }
    }

    let reserved = (if left_inline { prefs.left_width } else { 0.0 })
        + (if right_inline { prefs.right_width } else { 0.0 });
    let terminal_width = (width - reserved).max(0.0);

    LayoutPlan {
        focus: false,
        left_inline,
        right_inline,
        left_adaptive_hidden,
        right_adaptive_hidden,
        left_width: prefs.left_width,
        right_width: prefs.right_width,
        terminal_width,
    }
}

/// New width while dragging a divider. total_delta_x is the pointer movement
/// since drag start (positive = pointing right).
pub fn dragged_width(
    side: Side,
    plan: &LayoutPlan,
    prefs: LayoutPrefs,
    start_width: f32,
    total_delta_x: f32,
    window_width: f32,
    terminal_min: f32,
) -> f32 {
    let prefs = prefs.sanitized();
    let min_term = terminal_min.max(0.0);
    match side {
        Side::Left => {
            let right_reserve = if plan.right_inline {
                prefs.right_width
            } else {
                0.0
            };
            let max_by_window = window_width - right_reserve - min_term;
            let upper = MAX_LEFT_WIDTH.min(max_by_window.max(MIN_LEFT_WIDTH));
            (start_width + total_delta_x).clamp(MIN_LEFT_WIDTH, upper)
        }
        Side::Right => {
            let left_reserve = if plan.left_inline {
                prefs.left_width
            } else {
                0.0
            };
            let max_by_window = window_width - left_reserve - min_term;
            let upper = MAX_RIGHT_WIDTH.min(max_by_window.max(MIN_RIGHT_WIDTH));
            // The right divider is on the panel's left edge: drag left = wider.
            (start_width - total_delta_x).clamp(MIN_RIGHT_WIDTH, upper)
        }
    }
}

/// Double-click reset value for a divider.
pub fn default_width(side: Side) -> f32 {
    match side {
        Side::Left => DEFAULT_LEFT_WIDTH,
        Side::Right => DEFAULT_RIGHT_WIDTH,
    }
}

/// Width of the temporary drawer overlay. It never changes the saved preference.
pub fn drawer_width(side: Side, window_width: f32, prefs: LayoutPrefs) -> f32 {
    let prefs = prefs.sanitized();
    let (pref_width, min_width, max_width) = match side {
        Side::Left => (prefs.left_width, MIN_LEFT_WIDTH, MAX_LEFT_WIDTH),
        Side::Right => (prefs.right_width, MIN_RIGHT_WIDTH, MAX_RIGHT_WIDTH),
    };
    let limit = (window_width - 48.0).max(min_width);
    pref_width.clamp(min_width, max_width).min(limit)
}

/// Build the rectangle for an inline side panel and the remaining terminal.
/// Returns (left, terminal, right, left_divider, right_divider) rects.
pub fn inline_rects(
    area: egui::Rect,
    plan: &LayoutPlan,
) -> (
    Option<egui::Rect>,
    egui::Rect,
    Option<egui::Rect>,
    Option<egui::Rect>,
    Option<egui::Rect>,
) {
    let mut cursor = area.left();
    let top = area.top();
    let bottom = area.bottom();
    let mut left_rect = None;
    let mut left_div = None;
    let mut right_rect = None;
    let mut right_div = None;
    if plan.left_inline {
        left_rect = Some(egui::Rect::from_min_max(
            egui::pos2(cursor, top),
            egui::pos2(cursor + plan.left_width, bottom),
        ));
        cursor += plan.left_width;
        // Overlay hit zone centered on the panel boundary.
        left_div = Some(egui::Rect::from_min_max(
            egui::pos2(cursor - DIVIDER_WIDTH * 0.5, top),
            egui::pos2(cursor + DIVIDER_WIDTH * 0.5, bottom),
        ));
    }
    let mut right_edge = area.right();
    if plan.right_inline {
        right_rect = Some(egui::Rect::from_min_max(
            egui::pos2(right_edge - plan.right_width, top),
            egui::pos2(right_edge, bottom),
        ));
        right_edge -= plan.right_width;
        // Overlay hit zone centered on the right panel's left boundary.
        right_div = Some(egui::Rect::from_min_max(
            egui::pos2(right_edge - DIVIDER_WIDTH * 0.5, top),
            egui::pos2(right_edge + DIVIDER_WIDTH * 0.5, bottom),
        ));
    }
    let terminal = egui::Rect::from_min_max(
        egui::pos2(cursor, top),
        egui::pos2(right_edge.max(cursor), bottom),
    );
    (left_rect, terminal, right_rect, left_div, right_div)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TERM_MIN: f32 = 656.0;
    const WIDTH: f32 = 1440.0;

    fn combo(left: bool, right: bool) -> LayoutPrefs {
        LayoutPrefs {
            left_visible: left,
            right_visible: right,
            ..LayoutPrefs::default()
        }
    }

    #[test]
    fn default_widths_at_1440_are_256_904_280() {
        let p = compute_layout(WIDTH, LayoutPrefs::default(), false, TERM_MIN);
        assert!(p.left_inline && p.right_inline);
        assert_eq!(p.left_width, 256.0);
        assert_eq!(p.right_width, 280.0);
        // Suggested 1440 split: 256 / 904 / 280. Divider hit zones are overlays.
        assert!((p.terminal_width - 904.0).abs() < 0.01);
    }

    #[test]
    fn four_visibility_combinations_survive_focus_roundtrip() {
        for (l, r) in [(true, true), (true, false), (false, true), (false, false)] {
            let prefs = combo(l, r);
            let before = compute_layout(WIDTH, prefs, false, TERM_MIN);
            assert_eq!(before.left_inline, l);
            assert_eq!(before.right_inline, r);
            let focused = compute_layout(WIDTH, prefs, true, TERM_MIN);
            assert!(focused.focus);
            assert!(!focused.left_inline && !focused.right_inline);
            assert!(!focused.left_adaptive_hidden && !focused.right_adaptive_hidden);
            assert!((focused.terminal_width - WIDTH).abs() < 0.01);
            // Focus only overlays presentation; the underlying preferences are untouched.
            assert_eq!(prefs, combo(l, r));
            let after = compute_layout(WIDTH, prefs, false, TERM_MIN);
            assert_eq!((after.left_inline, after.right_inline), (l, r));
            assert_eq!(
                (after.left_width, after.right_width),
                (before.left_width, before.right_width)
            );
        }
    }

    #[test]
    fn narrow_window_moves_right_to_drawer_first_then_left() {
        let prefs = LayoutPrefs::default();
        // Fits: 256 + 280 + 656 = 1192.
        let at_1192 = compute_layout(1192.0, prefs, false, TERM_MIN);
        assert!(at_1192.left_inline && at_1192.right_inline);

        let at_1191 = compute_layout(1191.0, prefs, false, TERM_MIN);
        assert!(at_1191.left_inline);
        assert!(!at_1191.right_inline);
        assert!(at_1191.right_adaptive_hidden);
        assert!(!at_1191.left_adaptive_hidden);

        // Still fits left inline: 256 + 656 = 912.
        let at_912 = compute_layout(912.0, prefs, false, TERM_MIN);
        assert!(at_912.left_inline && at_912.right_adaptive_hidden);

        let at_911 = compute_layout(911.0, prefs, false, TERM_MIN);
        assert!(!at_911.left_inline && !at_911.right_inline);
        assert!(at_911.left_adaptive_hidden && at_911.right_adaptive_hidden);
        assert!((at_911.terminal_width - 911.0).abs() < 0.01);

        // The manual preference is not rewritten by narrow-window adaptation.
        assert_eq!(prefs, LayoutPrefs::default());
        let widened = compute_layout(WIDTH, prefs, false, TERM_MIN);
        assert!(widened.left_inline && widened.right_inline);
    }

    #[test]
    fn manually_hidden_side_never_becomes_a_drawer() {
        let prefs = combo(true, false);
        let narrow = compute_layout(1000.0, prefs, false, TERM_MIN);
        assert!(narrow.left_inline);
        assert!(!narrow.right_inline && !narrow.right_adaptive_hidden);
        let very_narrow = compute_layout(600.0, prefs, false, TERM_MIN);
        assert!(very_narrow.left_adaptive_hidden);
        assert!(!very_narrow.right_adaptive_hidden);
    }

    #[test]
    fn dragging_left_divider_clamps_for_terminal_min_and_max() {
        let prefs = LayoutPrefs::default();
        let plan = compute_layout(WIDTH, prefs, false, TERM_MIN);
        // Dragging left divider to the right widens the left panel.
        let w = dragged_width(Side::Left, &plan, prefs, 256.0, 80.0, WIDTH, TERM_MIN);
        assert_eq!(w, 336.0);
        let huge = dragged_width(Side::Left, &plan, prefs, 256.0, 4000.0, WIDTH, TERM_MIN);
        assert!(huge <= MAX_LEFT_WIDTH);
        let tiny = dragged_width(Side::Left, &plan, prefs, 256.0, -4000.0, WIDTH, TERM_MIN);
        assert_eq!(tiny, MIN_LEFT_WIDTH);

        // At a width that just fits both inline, growing the left side stops
        // before it would squeeze the terminal below its minimum.
        let tight_w = 1250.0;
        let tight = compute_layout(tight_w, prefs, false, TERM_MIN);
        assert!(tight.left_inline && tight.right_inline);
        let allowed_max = tight_w - prefs.right_width - TERM_MIN;
        let w = dragged_width(Side::Left, &tight, prefs, 256.0, 1000.0, tight_w, TERM_MIN);
        assert!(
            (w - allowed_max).abs() < 0.01,
            "w={w} allowed={allowed_max}"
        );
        let new_plan = compute_layout(
            tight_w,
            LayoutPrefs {
                left_width: w,
                ..prefs
            },
            false,
            TERM_MIN,
        );
        assert!(new_plan.terminal_width >= TERM_MIN - 0.01);
    }

    #[test]
    fn dragging_right_divider_is_inverted_and_clamped() {
        let prefs = LayoutPrefs::default();
        let plan = compute_layout(WIDTH, prefs, false, TERM_MIN);
        // Dragging the right divider to the left widens the right panel.
        let w = dragged_width(Side::Right, &plan, prefs, 280.0, -40.0, WIDTH, TERM_MIN);
        assert_eq!(w, 320.0);
        let tiny = dragged_width(Side::Right, &plan, prefs, 280.0, 4000.0, WIDTH, TERM_MIN);
        assert_eq!(tiny, MIN_RIGHT_WIDTH);
        let tight_w = 1250.0;
        let tight = compute_layout(tight_w, prefs, false, TERM_MIN);
        let allowed_max = tight_w - prefs.left_width - TERM_MIN;
        let w = dragged_width(
            Side::Right,
            &tight,
            prefs,
            280.0,
            -1000.0,
            tight_w,
            TERM_MIN,
        );
        assert!(
            (w - allowed_max).abs() < 0.01,
            "w={w} allowed={allowed_max}"
        );
    }

    #[test]
    fn double_click_defaults_and_drawer_width_do_not_mutate_prefs() {
        assert_eq!(default_width(Side::Left), 256.0);
        assert_eq!(default_width(Side::Right), 280.0);
        let prefs = LayoutPrefs {
            left_width: 400.0,
            right_width: 400.0,
            ..LayoutPrefs::default()
        };
        let after = LayoutPrefs {
            left_width: default_width(Side::Left),
            ..prefs
        };
        assert_eq!(after.left_width, 256.0);
        assert_eq!(after.right_width, 400.0);
        assert_eq!(drawer_width(Side::Left, 800.0, prefs), 400.0);
        assert_eq!(drawer_width(Side::Left, 400.0, prefs), 352.0);
        assert_eq!(prefs.left_width, 400.0);
    }

    #[test]
    fn terminal_min_scales_with_measured_font() {
        let small = terminal_min_width(7.0, 48.0);
        let large = terminal_min_width(11.0, 48.0);
        assert_eq!(small, 608.0);
        assert!(large > small);
    }
}
