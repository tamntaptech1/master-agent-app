//! Links in a pane: what a click on a cell opens. The child's OSC 8 links (vt100 keeps no link per cell, so the target is found again
//! from the text it was printed over) and plain URLs, also where the text wrapped.
use ma_core::screen::{Screen, Vt100Screen};

/// The bytes claude 2.1.352 writes for its login URL in a 70-column pane (captured from the real one): the URL is wrapped by claude itself
/// (a real line break), and each row is its own OSC 8 link with the same id and the whole target.
const OAUTH: &str = "https://claude.ai/oauth/authorize?z-ThdUp-9_9HXhqsbU6D84h2_cVw2Jfq95r9AsgGxySG0";

fn claude_login() -> Vt100Screen {
    let mut s = Vt100Screen::new(10, 70, 100);
    let (row1, row2) = OAUTH.split_at(70);
    let bytes = format!(
        "\x1b[3;1H\x1b]8;id=15r8o7b;{OAUTH}\x07{row1}\x1b[39m\x1b]8;;\x07\r\n\x1b]8;id=15r8o7b;{OAUTH}\x07\x1b[38;2;168;168;168m{row2}\x1b[39m\x1b]8;;\x07\r\n\r\n Paste code here if prompted"
    );
    s.process(bytes.as_bytes());
    s
}

#[test]
fn claudes_login_url_wrapped_over_two_rows_opens_the_whole_target_from_every_cell_of_either_row() {
    let s = claude_login();
    assert_eq!(s.rows()[2].len(), 70, "the first row is full: {:?}", s.rows());
    for col in [0, 1, 35, 68, 69] {
        assert_eq!(s.link_at(2, col).as_deref(), Some(OAUTH), "row 1, col {col}");
    }
    for col in [0, 4, 8] {
        assert_eq!(s.link_at(3, col).as_deref(), Some(OAUTH), "row 2, col {col}");
    }
    assert_eq!(s.link_at(3, 9), None, "past the end of the second row");
    assert_eq!(s.link_at(5, 3), None, "the text under the link is not part of it");
    assert_eq!(s.link_at(0, 0), None);
    assert_eq!(s.link_at(99, 99), None, "outside the screen");
}

#[test]
fn an_osc8_link_whose_text_is_not_its_target_opens_the_target_and_only_from_its_text() {
    let mut s = Vt100Screen::new(5, 40, 0);
    s.process(b"read \x1b]8;;https://example.com/docs?a=1;b=2\x1b\\the docs\x1b]8;;\x1b\\ first");
    assert_eq!(s.link_at(0, 5).as_deref(), Some("https://example.com/docs?a=1;b=2"), "a ';' in the target is part of it");
    assert_eq!(s.link_at(0, 12).as_deref(), Some("https://example.com/docs?a=1;b=2"));
    assert_eq!(s.link_at(0, 4), None, "the space before");
    assert_eq!(s.link_at(0, 13), None, "the space after");
    assert_eq!(s.link_at(0, 1), None);
}

#[test]
fn a_link_follows_its_text_up_when_the_screen_scrolls() {
    let mut s = Vt100Screen::new(4, 40, 100);
    s.process(b"\x1b]8;;https://example.com/pr/7\x07PR #7\x1b]8;;\x07\r\none\r\ntwo\r\nthree\r\nfour\r\nfive");
    assert!(s.scrollback_len() > 0, "the link scrolled off");
    assert_eq!(s.link_at(0, 0), None, "its text is no longer on the screen");
    s.process(b"\r\n\x1b]8;;https://example.com/pr/8\x07PR #8\x1b]8;;\x07");
    assert_eq!(s.link_at(3, 2).as_deref(), Some("https://example.com/pr/8"));
    s.set_scrollback(3);
    assert_eq!(s.link_at(0, 0).as_deref(), Some("https://example.com/pr/7"), "in the scrollback view it is where its text is");
}

#[test]
fn a_link_is_forgotten_with_its_text_when_the_child_repaints_over_it() {
    let mut s = Vt100Screen::new(3, 30, 0);
    s.process(b"\x1b]8;;https://example.com/old\x07old link\x1b]8;;\x07");
    assert!(s.link_at(0, 2).is_some());
    s.process(b"\x1b[2J\x1b[Hsomething else");
    assert_eq!(s.link_at(0, 2), None);
}

#[test]
fn a_plain_url_the_terminal_wrapped_is_one_link_from_every_row_it_covers() {
    let mut s = Vt100Screen::new(6, 20, 0);
    let url = "https://example.com/a/very/long/path/to/page?x=1";
    s.process(format!("see {url} now").as_bytes());
    assert_eq!(s.rows().len(), 6);
    assert_eq!(s.rows()[..3], ["see https://example.", "com/a/very/long/path", "/to/page?x=1 now"], "the terminal wrapped it over three rows");
    for (row, col) in [(0, 4), (0, 19), (1, 0), (1, 10), (1, 19), (2, 0), (2, 11)] {
        assert_eq!(s.link_at(row, col).as_deref(), Some(url), "({row},{col}) of {:?}", s.rows());
    }
    assert_eq!(s.link_at(0, 1), None, "the word before");
    assert_eq!(s.link_at(2, 12), None, "the space after it");
    assert_eq!(s.link_at(2, 14), None, "the word after it");
}

#[test]
fn a_plain_url_stops_before_punctuation_quotes_and_box_borders_but_keeps_its_own_brackets() {
    let cases = [
        ("(see https://example.com/x).", "https://example.com/x"),
        ("go to https://example.com/x, then", "https://example.com/x"),
        ("\"https://example.com/x\"", "https://example.com/x"),
        ("│ https://example.com/y │", "https://example.com/y"),
        ("│https://example.com/y│", "https://example.com/y"),
        ("<https://example.com/z>", "https://example.com/z"),
        ("https://en.wikipedia.org/wiki/Rust_(language)", "https://en.wikipedia.org/wiki/Rust_(language)"),
        ("http://localhost:3000/a?b=c&d=e#f.", "http://localhost:3000/a?b=c&d=e#f"),
    ];
    for (text, want) in cases {
        let mut s = Vt100Screen::new(2, 60, 0);
        s.process(text.as_bytes());
        let col = text.char_indices().find(|(i, _)| text[*i..].starts_with("http")).map(|(i, _)| text[..i].chars().count()).unwrap();
        assert_eq!(s.link_at(0, col as u16 + 2).as_deref(), Some(want), "{text:?}");
    }
}

#[test]
fn only_web_links_open_whatever_the_child_prints() {
    let mut s = Vt100Screen::new(6, 60, 0);
    s.process(b"\x1b]8;;file:///etc/passwd\x07local file\x1b]8;;\x07\r\n\x1b]8;;javascript:alert(1)\x07script\x1b]8;;\x07\r\nfile:///Applications/Calculator.app\r\n\x1b]8;;https://ok.example/a b\x07spaced\x1b]8;;\x07\r\nssh://host/x ftp://host/y");
    for row in 0..5 {
        for col in 0..30 {
            assert_eq!(s.link_at(row, col), None, "({row},{col}): {:?}", s.rows());
        }
    }
}
