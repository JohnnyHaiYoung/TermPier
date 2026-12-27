#![cfg(windows)]

//! Only ConPTY bytes and in-memory selections: no desktop, clipboard or IME.

use std::io::{Read, Write};
use std::thread;
use std::time::{Duration, Instant};

use alacritty_terminal::event::{VoidListener, WindowSize};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::tty::{
    self, ChildEvent, EventedPty, EventedReadWrite, Options, Pty, Shell,
};
use alacritty_terminal::vte::ansi::Processor;
use vt100::{MouseProtocolEncoding, MouseProtocolMode};

const ROWS: u16 = vt100::Parser::DEFAULT_ROWS.get();
const COLS: u16 = vt100::Parser::DEFAULT_COLS.get();

fn point((row, col): (u16, u16)) -> Point {
    Point::new(Line(row.into()), Column(col.into()))
}

struct Session {
    // Drop the pseudoconsole (including on timeout) before its working directory.
    pty: Pty,
    _home: tempfile::TempDir,
    term: Term<VoidListener>,
    parser: Processor,
    vt: vt100::Parser,
    exited: bool,
    deadline: Instant,
}

impl Session {
    fn new(script: &str) -> Self {
        let home = tempfile::tempdir().unwrap();
        let cmd = format!(
            r#""{}\System32\cmd.exe""#,
            std::env::var("SystemRoot").unwrap()
        );
        let options = Options {
            shell: Some(Shell::new(cmd, vec![format!("/D /Q /C {script}")])),
            working_directory: Some(home.path().to_owned()),
            env: [
                "HOME",
                "USERPROFILE",
                "APPDATA",
                "LOCALAPPDATA",
                "XDG_CONFIG_HOME",
                "TEMP",
                "TMP",
            ]
            .into_iter()
            .map(|key| (key.to_owned(), home.path().display().to_string()))
            .collect(),
            drain_on_exit: true,
            ..Default::default()
        };
        let size = WindowSize {
            num_lines: ROWS,
            num_cols: COLS,
            cell_width: 8,
            cell_height: 16,
        };
        let grid = TermSize::new(COLS.into(), ROWS.into());
        Self {
            pty: tty::new(&options, size, 0).unwrap(),
            _home: home,
            term: Term::new(Config::default(), &grid, VoidListener),
            parser: Processor::new(),
            vt: vt100::Parser::default(),
            exited: false,
            deadline: Instant::now() + Duration::from_secs(15),
        }
    }

    fn send(&mut self, input: &str) {
        // The Windows adapter can return Ok(0) while pending; write_all treats
        // that as EOF. Retry only the unsent suffix within the same deadline.
        let mut bytes = input.as_bytes();
        self.until("write", |s| {
            assert!(!s.exited, "child exited before {input:?}");
            let n = s.pty.writer().write(bytes).unwrap();
            bytes = &bytes[n..];
            bytes.is_empty()
        });
    }

    fn until(&mut self, phase: &str, mut ready: impl FnMut(&mut Self) -> bool) {
        // Stop exactly at DEC 1049 reset, before any ConPTY repaint can mask a
        // lost primary buffer. The Windows reader is already buffered/nonblocking.
        let mut byte = [0];
        while !ready(self) {
            assert!(
                Instant::now() < self.deadline,
                "timeout: {phase}, exited={}, screen={:?}",
                self.exited,
                self.vt.screen().contents()
            );
            // Exit and output are delivered independently; keep draining both.
            if !self.exited {
                if let Some(ChildEvent::Exited(status)) = self.pty.next_child_event() {
                    assert!(status.is_some_and(|s| s.success()), "{phase}: {status:?}");
                    self.exited = true;
                }
            }
            if self.pty.reader().read(&mut byte).unwrap() == 0 {
                thread::sleep(Duration::from_millis(5));
            } else {
                self.parser.advance(&mut self.term, &byte);
                self.vt.process(&byte);
            }
        }
    }

    fn cursor_at(&self, pos: (u16, u16)) -> bool {
        self.vt.screen().cursor_position() == pos && self.term.grid().cursor.point == point(pos)
    }

    fn assert_selection(&mut self, start: (u16, u16), end: (u16, u16), expected: &str) {
        // vt100 takes an ordered half-open range. Alacritty tracks both drag directions.
        assert_eq!(
            self.vt
                .screen()
                .contents_between(start.0, start.1, end.0, end.1),
            expected
        );
        for (anchor, edge) in [(start, end), (end, start)] {
            let mut selection = Selection::new(SelectionType::Simple, point(anchor), Side::Left);
            selection.update(point(edge), Side::Left);
            self.term.selection = Some(selection);
            assert_eq!(self.term.selection_to_string().as_deref(), Some(expected));
        }
    }

    fn assert_primary(&self, expected: &str) {
        let screen = self.vt.screen();
        assert!(!screen.alternate_screen() && !screen.bracketed_paste());
        assert_eq!(screen.mouse_protocol_mode(), MouseProtocolMode::None);
        assert_eq!(
            screen.mouse_protocol_encoding(),
            MouseProtocolEncoding::Default
        );
        let mouse = TermMode::MOUSE_MODE | TermMode::SGR_MOUSE;
        assert!(!self
            .term
            .mode()
            .intersects(TermMode::ALT_SCREEN | TermMode::BRACKETED_PASTE | mouse));
        assert_eq!(screen.contents(), expected);
        let grid = self
            .term
            .bounds_to_string(point((0, 0)), point((ROWS - 1, COLS - 1)));
        assert_eq!(grid.trim_end(), expected);
    }
}

#[test]
fn real_conpty_selection_preserves_wide_cells_and_hard_line_breaks() {
    let mut session = Session::new("echo pre-中Z&& echo A文-post");
    session.until("two lines", |s| s.exited && s.cursor_at((2, 0)));
    session.assert_selection((0, 4), (0, 6), "中");
    session.assert_selection((0, 4), (1, 3), "中Z\nA文");
    println!("M0_CONPTY_SELECTION=中Z\\nA文");
}

#[test]
#[ignore = "requires Microsoft Edit 1.x in System32 (tested with 1.2.1)"]
fn real_edit_sgr_drag_replaces_selection_and_restores_primary_in_both_engines() {
    let mut session =
        Session::new(r#"echo M0_PRIMARY&& "%SystemRoot%\System32\edit.exe" && echo M0_DONE"#);
    session.until("primary", |s| s.cursor_at((1, 0)));
    session.assert_primary("M0_PRIMARY");
    session.assert_selection((0, 3), (0, 10), "PRIMARY");

    session.until("Edit", |s| {
        let screen = s.vt.screen();
        screen.alternate_screen()
            && screen.bracketed_paste()
            && screen.mouse_protocol_mode() == MouseProtocolMode::ButtonMotion
            && screen.mouse_protocol_encoding() == MouseProtocolEncoding::Sgr
            && !screen.hide_cursor()
            && screen.cursor_position().0 > 0
    });
    let mouse = TermMode::MOUSE_DRAG | TermMode::SGR_MOUSE;
    assert!(session
        .term
        .mode()
        .contains(TermMode::ALT_SCREEN | TermMode::BRACKETED_PASTE | mouse));
    assert!(session.term.selection.is_none());

    // Find the text relative to the caret, not localized menus, colors or gutter width.
    const TEXT: &str = "M0_drag_select";
    const REPLACED: &str = "M0_X_select";
    let width = TEXT.len() as u16;
    session.send(&format!("\x1b[200~{TEXT}\x1b[201~"));
    session.until("bracketed paste", |s| {
        let screen = s.vt.screen();
        let (row, end) = screen.cursor_position();
        !screen.hide_cursor()
            && end >= width
            && screen.contents_between(row, end - width, row, end) == TEXT
    });
    let (row, end) = session.vt.screen().cursor_position();
    assert!(session.cursor_at((row, end)));
    let left = end - width;
    session.assert_selection((row, left), (row, end), TEXT);

    // One-based SGR left press, drag across "drag", release. Only Edit gets input.
    let start = left + 3;
    let end_drag = start + 4;
    let (x, to, y) = (start + 1, end_drag + 1, row + 1);
    session.send(&format!(
        "\x1b[<0;{x};{y}M\x1b[<32;{to};{y}M\x1b[<0;{to};{y}m"
    ));
    session.until("drag", |s| s.cursor_at((row, end_drag)));
    session.assert_selection((row, start), (row, end_drag), "drag");
    session.send("X");
    session.until("replacement", |s| {
        s.cursor_at((row, start + 1))
            && s.vt
                .screen()
                .contents_between(row, left, row, end)
                .trim_end()
                == REPLACED
    });
    session.assert_selection((row, left), (row, left + REPLACED.len() as u16), REPLACED);

    // Undo replacement, undo paste, Ctrl-Q. Never open or save a file.
    session.send("\x1a");
    session.until("undo", |s| {
        s.vt.screen().contents_between(row, left, row, end) == TEXT
    });
    session.assert_selection((row, left), (row, end), TEXT);
    session.send("\x1a\x11");
    session.until("leave Edit", |s| !s.vt.screen().alternate_screen());
    session.assert_primary("M0_PRIMARY");
    assert!(session.cursor_at((1, 0)));
    assert!(session.term.selection.is_none());
    session.until("shell exit", |s| {
        s.exited && s.cursor_at((2, 0)) && !s.vt.screen().hide_cursor()
    });
    session.assert_primary("M0_PRIMARY\nM0_DONE");
    println!(
        "M0_EDIT=alternate, bracketed paste, SGR drag: {TEXT} -> {REPLACED} -> undo; primary and cursor restored"
    );
}
