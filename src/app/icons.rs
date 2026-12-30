//! Shared linear vector icons drawn with egui shapes (H5 24x24 outline grid).
//!
//! No emoji and no icon-font glyphs are involved: every icon is a set of
//! `egui::Shape`s rendered at the requested screen rectangle. Coordinates are
//! authored on the H5 24x24 grid and mapped into the target rect; the stroke
//! width stays in screen pixels (default 1.75 px per GATE-UI-H5-PRE §2.2).

use egui::epaint::{PathShape, StrokeKind};
use egui::{Color32, CornerRadius, Mesh, Painter, Pos2, Rect, Shape, Stroke};
use std::f32::consts::TAU;

/// Default icon box in logical pixels.
pub const ICON_BOX: f32 = 16.0;
/// Default stroke width in logical pixels.
pub const ICON_STROKE: f32 = 1.75;

/// Every shared icon in the H5 icon set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UiIcon {
    Logo,
    Term,
    Shell,
    Server,
    Folder,
    Inbox,
    Plus,
    X,
    Edit,
    More,
    Copy,
    Search,
    Refresh,
    OpenFolder,
    Download,
    Sun,
    Moon,
    Gear,
    Code,
    Lock,
    Star,
    StarFilled,
    PanelLeft,
    PanelRight,
    Focus,
    Up,
    ChevronDown,
    Check,
}

impl UiIcon {
    /// All icon variants; used by the UI-kit contract tests and style audits.
    pub const ALL: [UiIcon; 28] = [
        UiIcon::Logo,
        UiIcon::Term,
        UiIcon::Shell,
        UiIcon::Server,
        UiIcon::Folder,
        UiIcon::Inbox,
        UiIcon::Plus,
        UiIcon::X,
        UiIcon::Edit,
        UiIcon::More,
        UiIcon::Copy,
        UiIcon::Search,
        UiIcon::Refresh,
        UiIcon::OpenFolder,
        UiIcon::Download,
        UiIcon::Sun,
        UiIcon::Moon,
        UiIcon::Gear,
        UiIcon::Code,
        UiIcon::Lock,
        UiIcon::Star,
        UiIcon::StarFilled,
        UiIcon::PanelLeft,
        UiIcon::PanelRight,
        UiIcon::Focus,
        UiIcon::Up,
        UiIcon::ChevronDown,
        UiIcon::Check,
    ];

    /// ASCII identifier, useful for accessibility audits and contract tests.
    pub const fn name(self) -> &'static str {
        match self {
            UiIcon::Logo => "logo",
            UiIcon::Term => "term",
            UiIcon::Shell => "shell",
            UiIcon::Server => "server",
            UiIcon::Folder => "folder",
            UiIcon::Inbox => "inbox",
            UiIcon::Plus => "plus",
            UiIcon::X => "x",
            UiIcon::Edit => "edit",
            UiIcon::More => "more",
            UiIcon::Copy => "copy",
            UiIcon::Search => "search",
            UiIcon::Refresh => "refresh",
            UiIcon::OpenFolder => "openFolder",
            UiIcon::Download => "download",
            UiIcon::Sun => "sun",
            UiIcon::Moon => "moon",
            UiIcon::Gear => "gear",
            UiIcon::Code => "code",
            UiIcon::Lock => "lock",
            UiIcon::Star => "star",
            UiIcon::StarFilled => "star-filled",
            UiIcon::PanelLeft => "panel-left",
            UiIcon::PanelRight => "panel-right",
            UiIcon::Focus => "focus",
            UiIcon::Up => "up",
            UiIcon::ChevronDown => "chevron-down",
            UiIcon::Check => "check",
        }
    }

    /// Whether this variant is painted as a solid glyph.
    pub const fn is_filled(self) -> bool {
        matches!(self, UiIcon::StarFilled | UiIcon::More)
    }
}

/// Paint one linear icon centered in `rect`.
///
/// `stroke` is the screen-space line width in logical pixels (pass
/// [`ICON_STROKE`] for the H5 1.75 px default). All line ends and joins are
/// rounded by drawing small end discs with the same color.
pub fn paint_icon(painter: &Painter, rect: Rect, icon: UiIcon, color: Color32, stroke: f32) {
    let pen = IconPen::new(painter, rect, color, stroke.max(0.1));
    pen.paint(icon);
}

/// Convenience wrapper using the H5 1.75 px default stroke.
pub fn paint_icon_default(painter: &Painter, rect: Rect, icon: UiIcon, color: Color32) {
    paint_icon(painter, rect, icon, color, ICON_STROKE);
}

struct IconPen<'a> {
    painter: &'a Painter,
    origin: Pos2,
    scale: f32,
    color: Color32,
    width: f32,
}

impl<'a> IconPen<'a> {
    fn new(painter: &'a Painter, rect: Rect, color: Color32, width: f32) -> Self {
        let scale = (rect.width().min(rect.height()) / 24.0).max(0.01);
        let origin = Pos2::new(
            rect.center().x - 12.0 * scale,
            rect.center().y - 12.0 * scale,
        );
        Self {
            painter,
            origin,
            scale,
            color,
            width,
        }
    }

    fn at(&self, x: f32, y: f32) -> Pos2 {
        Pos2::new(
            self.origin.x + x * self.scale,
            self.origin.y + y * self.scale,
        )
    }

    fn mapped(&self, pts: &[(f32, f32)]) -> Vec<Pos2> {
        pts.iter().map(|&(x, y)| self.at(x, y)).collect()
    }

    fn stroke(&self) -> Stroke {
        Stroke::new(self.width, self.color)
    }

    fn path(&self, pts: Vec<Pos2>, closed: bool, round_vertices: bool) {
        if pts.is_empty() {
            return;
        }
        if pts.len() == 1 {
            self.painter
                .circle_filled(pts[0], self.width * 0.5, self.color);
            return;
        }
        let path = if closed {
            PathShape::closed_line(pts.clone(), self.stroke())
        } else {
            PathShape::line(pts.clone(), self.stroke())
        };
        self.painter.add(Shape::Path(path));
        let r = self.width * 0.5;
        if round_vertices {
            for p in &pts {
                self.painter.circle_filled(*p, r, self.color);
            }
        } else if !closed {
            if let Some(first) = pts.first() {
                self.painter.circle_filled(*first, r, self.color);
            }
            if let Some(last) = pts.last() {
                self.painter.circle_filled(*last, r, self.color);
            }
        }
    }

    fn poly(&self, pts: &[(f32, f32)], closed: bool) {
        self.path(self.mapped(pts), closed, true);
    }

    fn line(&self, x0: f32, y0: f32, x1: f32, y1: f32) {
        self.poly(&[(x0, y0), (x1, y1)], false);
    }

    fn arc(&self, cx: f32, cy: f32, r: f32, from: f32, to: f32, steps: usize) {
        let pts: Vec<(f32, f32)> = arc_points(cx, cy, r, from, to, steps);
        self.path(self.mapped(&pts), false, false);
    }

    fn circle(&self, cx: f32, cy: f32, r: f32) {
        self.painter
            .circle_stroke(self.at(cx, cy), r * self.scale, self.stroke());
    }

    fn disc(&self, cx: f32, cy: f32, r: f32) {
        self.painter
            .circle_filled(self.at(cx, cy), r * self.scale, self.color);
    }

    fn rounded_rect(&self, x0: f32, y0: f32, x1: f32, y1: f32, radius: f32) {
        let rect = Rect::from_min_max(self.at(x0, y0), self.at(x1, y1));
        let cr = CornerRadius::same(((radius * self.scale).round() as u8).max(1));
        self.painter
            .rect_stroke(rect, cr, self.stroke(), StrokeKind::Inside);
    }

    fn paint(&self, icon: UiIcon) {
        match icon {
            UiIcon::Logo => {
                self.rounded_rect(3.0, 3.0, 21.0, 21.0, 4.0);
                self.poly(&[(7.0, 8.0), (11.5, 12.0), (7.0, 16.0)], false);
                self.poly(&[(13.8, 16.0), (17.5, 16.0)], false);
            }
            UiIcon::Term => {
                self.rounded_rect(3.0, 3.0, 21.0, 21.0, 2.0);
                self.poly(&[(6.0, 8.0), (10.0, 12.0), (6.0, 16.0)], false);
                self.poly(&[(13.0, 16.0), (17.0, 16.0)], false);
            }
            UiIcon::Shell => {
                self.poly(&[(4.0, 5.0), (11.0, 12.0), (4.0, 19.0)], false);
                self.poly(&[(13.0, 19.0), (20.0, 19.0)], false);
            }
            UiIcon::Server => {
                self.rounded_rect(3.0, 4.0, 21.0, 10.0, 1.5);
                self.rounded_rect(3.0, 14.0, 21.0, 20.0, 1.5);
                self.disc(7.0, 7.0, 0.85);
                self.disc(7.0, 17.0, 0.85);
            }
            UiIcon::Folder => {
                self.poly(
                    &[
                        (3.0, 20.0),
                        (3.0, 6.5),
                        (4.5, 5.0),
                        (8.5, 5.0),
                        (11.0, 8.0),
                        (19.5, 8.0),
                        (21.0, 9.5),
                        (21.0, 19.0),
                        (20.0, 20.0),
                        (4.0, 20.0),
                    ],
                    true,
                );
            }
            UiIcon::Inbox => {
                self.poly(&[(3.0, 13.0), (7.0, 5.5), (17.0, 5.5), (21.0, 13.0)], false);
                self.poly(
                    &[
                        (3.0, 13.0),
                        (3.0, 19.0),
                        (4.0, 20.0),
                        (20.0, 20.0),
                        (21.0, 19.0),
                        (21.0, 13.0),
                    ],
                    false,
                );
                self.poly(
                    &[
                        (3.0, 13.0),
                        (8.3, 13.0),
                        (10.0, 16.0),
                        (14.0, 16.0),
                        (15.7, 13.0),
                        (21.0, 13.0),
                    ],
                    false,
                );
            }
            UiIcon::Plus => {
                self.line(5.0, 12.0, 19.0, 12.0);
                self.line(12.0, 5.0, 12.0, 19.0);
            }
            UiIcon::X => {
                self.line(6.0, 6.0, 18.0, 18.0);
                self.line(18.0, 6.0, 6.0, 18.0);
            }
            UiIcon::Edit => {
                self.poly(
                    &[
                        (3.0, 21.0),
                        (7.0, 20.0),
                        (21.0, 6.0),
                        (18.0, 3.0),
                        (4.0, 17.0),
                    ],
                    true,
                );
                self.line(15.0, 6.0, 18.0, 9.0);
            }
            UiIcon::More => {
                self.disc(5.0, 12.0, 1.55);
                self.disc(12.0, 12.0, 1.55);
                self.disc(19.0, 12.0, 1.55);
            }
            UiIcon::Copy => {
                self.poly(&[(9.0, 9.0), (21.0, 9.0), (21.0, 21.0), (9.0, 21.0)], true);
                self.poly(
                    &[
                        (15.0, 9.0),
                        (15.0, 3.0),
                        (3.0, 3.0),
                        (3.0, 15.0),
                        (9.0, 15.0),
                    ],
                    false,
                );
            }
            UiIcon::Search => {
                self.circle(10.0, 10.0, 7.0);
                self.line(15.5, 15.5, 21.0, 21.0);
            }
            UiIcon::Refresh => {
                self.arc(12.0, 12.0, 8.5, -14.0, -162.0, 24);
                self.arc(12.0, 12.0, 8.5, 166.0, 21.0, 24);
                self.poly(&[(20.0, 4.0), (20.0, 10.0), (14.0, 10.0)], false);
                self.poly(&[(4.0, 20.0), (4.0, 14.0), (10.0, 14.0)], false);
            }
            UiIcon::OpenFolder => {
                self.poly(
                    &[
                        (2.5, 18.0),
                        (2.5, 6.5),
                        (4.5, 4.5),
                        (9.0, 4.5),
                        (11.5, 7.5),
                        (19.0, 7.5),
                        (21.0, 9.5),
                        (21.0, 11.5),
                    ],
                    false,
                );
                self.poly(
                    &[
                        (2.5, 19.0),
                        (5.5, 11.0),
                        (22.0, 11.0),
                        (19.0, 20.0),
                        (4.0, 20.0),
                    ],
                    true,
                );
            }
            UiIcon::Download => {
                self.poly(
                    &[(4.0, 16.0), (4.0, 20.0), (20.0, 20.0), (20.0, 16.0)],
                    false,
                );
                self.line(12.0, 3.0, 12.0, 16.0);
                self.poly(&[(7.0, 11.0), (12.0, 16.0), (17.0, 11.0)], false);
            }
            UiIcon::Sun => {
                self.circle(12.0, 12.0, 5.0);
                for (x0, y0, x1, y1) in [
                    (12.0, 2.0, 12.0, 4.0),
                    (12.0, 20.0, 12.0, 22.0),
                    (2.0, 12.0, 4.0, 12.0),
                    (20.0, 12.0, 22.0, 12.0),
                    (5.0, 5.0, 6.5, 6.5),
                    (17.5, 17.5, 19.0, 19.0),
                    (5.0, 19.0, 6.5, 17.5),
                    (17.5, 6.5, 19.0, 5.0),
                ] {
                    self.line(x0, y0, x1, y1);
                }
            }
            UiIcon::Moon => {
                let mut pts = arc_points(12.0, 12.0, 9.0, 6.3, 263.7, 28);
                pts.extend(arc_points(18.33, 5.67, 7.8, 200.7, 70.0, 16));
                self.path(self.mapped(&pts), true, false);
            }
            UiIcon::Gear => {
                const TEETH: usize = 8;
                let step = TAU / TEETH as f32;
                let mut pts = Vec::with_capacity(TEETH * 4);
                for i in 0..TEETH {
                    let c = i as f32 * step;
                    for (a, r) in [
                        (c - step * 0.30, 7.3),
                        (c - step * 0.20, 9.3),
                        (c + step * 0.20, 9.3),
                        (c + step * 0.30, 7.3),
                    ] {
                        pts.push((12.0 + r * a.cos(), 12.0 + r * a.sin()));
                    }
                }
                self.poly(&pts, true);
                self.circle(12.0, 12.0, 3.1);
            }
            UiIcon::Code => {
                self.poly(&[(8.0, 6.0), (2.0, 12.0), (8.0, 18.0)], false);
                self.poly(&[(16.0, 6.0), (22.0, 12.0), (16.0, 18.0)], false);
                self.line(14.5, 4.0, 9.5, 20.0);
            }
            UiIcon::Lock => {
                self.rounded_rect(5.0, 10.0, 19.0, 21.0, 2.0);
                self.poly(&[(8.0, 10.0), (8.0, 7.0)], false);
                self.arc(12.0, 7.0, 4.0, 180.0, 360.0, 18);
                self.poly(&[(16.0, 7.0), (16.0, 10.0)], false);
                self.line(12.0, 14.0, 12.0, 17.0);
            }
            UiIcon::Star | UiIcon::StarFilled => {
                let pts = star_points(12.0, 12.4, 8.9, 4.1);
                if icon == UiIcon::StarFilled {
                    let mut mesh = Mesh::default();
                    let center = self.at(12.0, 12.4);
                    mesh.colored_vertex(center, self.color);
                    for &(x, y) in &pts {
                        mesh.colored_vertex(self.at(x, y), self.color);
                    }
                    let n = pts.len() as u32;
                    for i in 0..n {
                        mesh.add_triangle(0, i + 1, (i + 1) % n + 1);
                    }
                    self.painter.add(Shape::mesh(mesh));
                }
                self.path(self.mapped(&pts), true, false);
            }
            UiIcon::PanelLeft => {
                self.rounded_rect(3.0, 4.0, 21.0, 20.0, 2.0);
                self.line(9.0, 4.0, 9.0, 20.0);
            }
            UiIcon::PanelRight => {
                self.rounded_rect(3.0, 4.0, 21.0, 20.0, 2.0);
                self.line(15.0, 4.0, 15.0, 20.0);
            }
            UiIcon::Focus => {
                self.poly(&[(4.0, 9.0), (4.0, 4.0), (9.0, 4.0)], false);
                self.poly(&[(15.0, 4.0), (20.0, 4.0), (20.0, 9.0)], false);
                self.poly(&[(20.0, 15.0), (20.0, 20.0), (15.0, 20.0)], false);
                self.poly(&[(9.0, 20.0), (4.0, 20.0), (4.0, 15.0)], false);
            }
            UiIcon::Up => {
                self.poly(&[(6.0, 15.0), (12.0, 9.0), (18.0, 15.0)], false);
            }
            UiIcon::ChevronDown => {
                self.poly(&[(6.0, 9.0), (12.0, 15.0), (18.0, 9.0)], false);
            }
            UiIcon::Check => {
                self.poly(&[(4.0, 12.5), (9.0, 17.5), (20.0, 6.0)], false);
            }
        }
    }
}

fn arc_points(
    cx: f32,
    cy: f32,
    r: f32,
    from_deg: f32,
    to_deg: f32,
    steps: usize,
) -> Vec<(f32, f32)> {
    let steps = steps.max(1);
    (0..=steps)
        .map(|i| {
            let t = i as f32 / steps as f32;
            let a = (from_deg + (to_deg - from_deg) * t).to_radians();
            (cx + r * a.cos(), cy + r * a.sin())
        })
        .collect()
}

fn star_points(cx: f32, cy: f32, outer: f32, inner: f32) -> Vec<(f32, f32)> {
    (0..10)
        .map(|i| {
            let r = if i % 2 == 0 { outer } else { inner };
            let a = (-90.0_f32 + i as f32 * 36.0).to_radians();
            (cx + r * a.cos(), cy + r * a.sin())
        })
        .collect()
}
