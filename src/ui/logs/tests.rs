//! Tests for how one log line is rendered, and for the viewer's scroll keys.

use super::*;
use crate::ui::tests::demo_app;
use crate::app::Mode;
use ratatui::style::Color;
use ratatui::text::Line;

fn text_of(l: &Line) -> String {
    l.spans.iter().map(|s| s.content.as_ref()).collect()
}

#[test]
fn strips_timestamp_and_bom() {
    let l = highlight_log("\u{feff}2026-06-03T09:13:47.2729296Z Hello world\r");
    assert_eq!(text_of(&l), "Hello world");
}

#[test]
fn classifies_markers() {
    let e = highlight_log("2026-06-03T09:13:47.0000000Z ##[error]boom");
    assert_eq!(text_of(&e), "✗ boom");
    assert_eq!(e.spans[0].style.fg, Some(red()));

    let g = highlight_log("2026-06-03T09:13:47.0000000Z ##[group]Run build");
    assert_eq!(text_of(&g), "▸ Run build");

    let end = highlight_log("2026-06-03T09:13:47.0000000Z ##[endgroup]");
    assert_eq!(text_of(&end), "");
}

#[test]
fn parses_embedded_ansi() {
    // The exact pattern seen in real GitHub logs: ESC[36;1m … ESC[0m
    let l = highlight_log("2026-06-03T09:13:47.0000000Z \x1b[36;1mBUILD_NUMBER=732\x1b[0m");
    assert_eq!(text_of(&l), "BUILD_NUMBER=732");
    assert_eq!(l.spans[0].style.fg, Some(Color::Cyan));
}

#[test]
fn h_and_l_scroll_a_log_sideways() {
    use crossterm::event::{KeyCode, KeyEvent};
    use crate::app::LogsView;
    let mut app = demo_app();
    app.logs = Some(LogsView::new(
        "org/api — build".into(),
        "a line long enough to run off a phone screen
",
    ));
    app.mode = Mode::Logs;
    app.handle_key(KeyEvent::from(KeyCode::Char('l')));
    assert!(app.logs.as_ref().unwrap().hscroll > 0, "l scrolls right");
    app.handle_key(KeyEvent::from(KeyCode::Char('h')));
    assert_eq!(app.logs.as_ref().unwrap().hscroll, 0, "h scrolls back");
}
