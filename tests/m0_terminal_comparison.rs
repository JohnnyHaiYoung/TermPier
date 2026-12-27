use alacritty_terminal::event::VoidListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::{self, Color, NamedColor};
use termpier::m0::TerminalProbe;

struct AlacrittyProbe {
    term: Term<VoidListener>,
    parser: ansi::Processor,
}

impl AlacrittyProbe {
    fn new(rows: u16, cols: u16, scrollback: usize) -> Self {
        let config = Config {
            scrolling_history: scrollback,
            ..Config::default()
        };
        let size = TermSize::new(usize::from(cols), usize::from(rows));
        Self {
            term: Term::new(config, &size, VoidListener),
            parser: ansi::Processor::new(),
        }
    }

    fn process(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.term, bytes);
    }

    fn visible_text(&self) -> String {
        let mut lines = (0..self.term.screen_lines())
            .map(|row| {
                let mut line = String::new();
                for col in 0..self.term.columns() {
                    let cell = &self.term.grid()[Line(row as i32)][Column(col)];
                    if !cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                        line.push(cell.c);
                    }
                }
                line.trim_end().to_owned()
            })
            .collect::<Vec<_>>();
        trim_empty_tail(&mut lines);
        lines.join("\n")
    }

    fn resize(&mut self, rows: u16, cols: u16) {
        self.term
            .resize(TermSize::new(usize::from(cols), usize::from(rows)));
    }

    fn size(&self) -> (u16, u16) {
        (self.term.screen_lines() as u16, self.term.columns() as u16)
    }

    fn cursor_position(&self) -> (u16, u16) {
        let point = self.term.renderable_content().cursor.point;
        (point.line.0 as u16, point.column.0 as u16)
    }

    fn cell(&self, row: u16, col: u16) -> &alacritty_terminal::term::cell::Cell {
        &self.term.grid()[Line(i32::from(row))][Column(usize::from(col))]
    }
}

fn vt100_visible_text(terminal: &TerminalProbe) -> String {
    let mut lines = terminal
        .contents()
        .lines()
        .map(|line| line.trim_end().to_owned())
        .collect::<Vec<_>>();
    trim_empty_tail(&mut lines);
    lines.join("\n")
}

fn trim_empty_tail(lines: &mut Vec<String>) {
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
}

fn assert_same_visible_text(alacritty: &AlacrittyProbe, vt100: &TerminalProbe) {
    assert_eq!(alacritty.visible_text(), vt100_visible_text(vt100));
}

#[test]
fn split_utf8_wide_characters_and_emoji_match() {
    let input = "A中🙂B".as_bytes();
    let mut alacritty = AlacrittyProbe::new(4, 30, 10_000);
    let mut vt100 = TerminalProbe::with_default_history(4, 30).unwrap();

    for byte in input.chunks(1) {
        alacritty.process(byte);
        assert_eq!(vt100.process(byte), 1);
    }

    assert_same_visible_text(&alacritty, &vt100);
    assert!(alacritty.visible_text().contains("A中🙂B"));
    assert!(alacritty.cell(0, 1).flags.contains(Flags::WIDE_CHAR));
    assert!(alacritty.cell(0, 2).flags.contains(Flags::WIDE_CHAR_SPACER));
    assert_eq!(vt100.cell_contents(0, 1).as_deref(), Some("中"));
    assert_eq!(vt100.cell_is_wide(0, 1), Some(true));
    assert_eq!(vt100.cell_is_wide_continuation(0, 2), Some(true));
}

#[test]
fn ansi_colors_and_cursor_positions_match_semantically() {
    let input = b"x\x1b[31mR\x1b[0m\x1b[3;5H";
    let mut alacritty = AlacrittyProbe::new(5, 20, 10_000);
    let mut vt100 = TerminalProbe::with_default_history(5, 20).unwrap();
    alacritty.process(input);
    vt100.process(input);

    assert_same_visible_text(&alacritty, &vt100);
    assert_eq!(alacritty.cell(0, 1).c, 'R');
    assert_eq!(alacritty.cell(0, 1).fg, Color::Named(NamedColor::Red));
    assert_eq!(vt100.cell_foreground(0, 1), Some(vt100::Color::Idx(1)));
    assert_eq!(alacritty.cursor_position(), (2, 4));
    assert_eq!(alacritty.cursor_position(), vt100.cursor_position());
}

#[test]
fn alternate_screen_restores_primary_and_records_entry_cursor_difference() {
    let mut alacritty = AlacrittyProbe::new(5, 30, 10_000);
    let mut vt100 = TerminalProbe::with_default_history(5, 30).unwrap();

    let enter = b"primary\x1b[?1049halternate";
    alacritty.process(enter);
    vt100.process(enter);
    assert!(alacritty.term.mode().contains(TermMode::ALT_SCREEN));
    assert!(vt100.alternate_screen());

    // DECSET 1049 compatibility difference: alacritty keeps the current cursor
    // column on entry, while vt100 resets it to column zero. Do not hide the
    // difference by trimming leading cells from the visible grid.
    assert_eq!(alacritty.cursor_position(), (0, 16));
    assert_eq!(vt100.cursor_position(), (0, 9));
    assert_eq!(alacritty.visible_text(), "       alternate");
    assert_eq!(vt100_visible_text(&vt100), "alternate");
    assert!(!alacritty.visible_text().contains("primary"));
    assert!(!vt100_visible_text(&vt100).contains("primary"));

    alacritty.process(b"\x1b[?1049l");
    vt100.process(b"\x1b[?1049l");
    assert!(!alacritty.term.mode().contains(TermMode::ALT_SCREEN));
    assert!(!vt100.alternate_screen());
    assert_same_visible_text(&alacritty, &vt100);
    assert_eq!(alacritty.cursor_position(), (0, 7));
    assert_eq!(vt100.cursor_position(), (0, 7));
    assert!(alacritty.visible_text().contains("primary"));
    assert!(!alacritty.visible_text().contains("alternate"));
}

#[test]
fn resize_updates_dimensions_and_preserves_content_for_both_engines() {
    let mut alacritty = AlacrittyProbe::new(24, 80, 10_000);
    let mut vt100 = TerminalProbe::with_default_history(24, 80).unwrap();
    alacritty.process(b"before-resize");
    vt100.process(b"before-resize");

    alacritty.resize(40, 120);
    vt100.resize(40, 120).unwrap();

    assert_eq!(alacritty.size(), (40, 120));
    assert_eq!(alacritty.size(), vt100.size());
    assert_same_visible_text(&alacritty, &vt100);
    assert!(alacritty.visible_text().contains("before-resize"));
}

#[test]
fn scrolling_and_history_limits_match_under_large_output() {
    const HISTORY: usize = 5;
    let mut alacritty = AlacrittyProbe::new(3, 40, HISTORY);
    let mut vt100 = TerminalProbe::with_scrollback(3, 40, HISTORY).unwrap();

    for index in 0..500 {
        let input = format!("line-{index}\r\n");
        alacritty.process(input.as_bytes());
        vt100.process(input.as_bytes());
    }

    assert_eq!(alacritty.term.grid().history_size(), HISTORY);
    assert_eq!(vt100.scrollback_len(), HISTORY);
    assert_eq!(vt100.scrollback_capacity(), HISTORY);
    assert_same_visible_text(&alacritty, &vt100);
    assert!(alacritty.visible_text().contains("line-499"));
}

#[test]
fn default_history_limit_matches_the_shared_ten_thousand_line_baseline() {
    let config = Config::default();
    let vt100 = TerminalProbe::with_default_history(24, 80).unwrap();

    assert_eq!(config.scrolling_history, 10_000);
    assert_eq!(vt100.scrollback_capacity(), config.scrolling_history);
}
