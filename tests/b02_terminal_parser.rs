use std::num::NonZeroU16;
use vt100::Parser;

fn parser(rows: u16, cols: u16, scrollback: usize) -> Parser {
    Parser::new(
        NonZeroU16::new(rows).unwrap(),
        NonZeroU16::new(cols).unwrap(),
        scrollback,
    )
}

#[test]
fn split_utf8_wide_chars_and_ansi_sequences_are_interpreted_by_vt100() {
    let input = "A中🙂B\x1b[31mRED\x1b[0m\r\n".as_bytes();
    let mut whole = parser(4, 30, 50);
    whole.process(input);
    let whole_rows: String = whole
        .screen()
        .rows(0, 30)
        .map(|row| format!("{}\n", row.trim_end()))
        .collect();
    assert!(whole_rows.contains("A中🙂B"), "{whole_rows:?}");
    assert!(whole_rows.contains("RED"), "{whole_rows:?}");
    assert!(
        !whole_rows.contains('\u{1b}'),
        "escape bytes must not be displayed raw"
    );
    assert!(!whole_rows.contains("[31m"));

    // Deliver the exact same stream one byte at a time: multibyte UTF-8
    // characters (including the 4-byte emoji) cross packet boundaries.
    let mut split = parser(4, 30, 50);
    for byte in input.chunks(1) {
        split.process(byte);
    }
    let split_rows: String = split
        .screen()
        .rows(0, 30)
        .map(|row| format!("{}\n", row.trim_end()))
        .collect();
    assert_eq!(
        whole_rows, split_rows,
        "split UTF-8 must decode to the same grid"
    );

    // Wide-character placement: 中 starts at col 1 and occupies two cells;
    // the continuation cell is not printed twice by the renderer.
    let cell = split.screen().cell(0, 1).unwrap();
    assert_eq!(cell.contents(), "中");
    assert!(cell.is_wide());
    assert!(split.screen().cell(0, 2).unwrap().is_wide_continuation());

    // SGR colors are interpreted as style, not text.
    let mut colored = parser(2, 20, 10);
    colored.process(b"x\x1b[31mR\x1b[0m");
    let r_cell = colored.screen().cell(0, 1).unwrap();
    assert_eq!(r_cell.contents(), "R");
    assert_eq!(r_cell.fgcolor(), vt100::Color::Idx(1));
}

#[test]
fn scrollback_is_bounded_and_current_screen_is_retained() {
    let mut p = parser(3, 20, 5);
    for i in 0..200 {
        p.process(format!("line-{i}\r\n").as_bytes());
    }
    assert_eq!(p.screen().scrollback_capacity(), 5);
    assert!(
        p.screen().scrollback_len() <= 5,
        "scrollback must be bounded"
    );
    let current: String = p
        .screen()
        .rows(0, 20)
        .map(|row| format!("{}\n", row.trim_end()))
        .collect();
    assert!(current.contains("line-199"), "{current:?}");
    // Viewing the bounded scrollback does not panic or rewrite the screen state.
    p.screen_mut().set_scrollback(5);
    assert!(p.screen().scrollback() <= 5);
    p.screen_mut().set_scrollback(0);
    let current_again: String = p
        .screen()
        .rows(0, 20)
        .map(|row| format!("{}\n", row.trim_end()))
        .collect();
    assert!(current_again.contains("line-199"), "{current_again:?}");
}
