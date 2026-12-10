//! Screen tests for the chrome, drawn through the `screen()` helper of the
//! main UI tests.

use crate::ui::tests::{column_of, demo_app, mouse, row_of, screen};
use crossterm::event::{MouseButton, MouseEventKind};

#[test]
fn a_click_anywhere_on_a_filter_tab_picks_that_tab() {
    use crate::app::Filter;
    let mut app = demo_app();
    let out = screen(&mut app, 120, 14);
    println!("{out}");
    let row = row_of(&out, "Running");
    let line = out.lines().nth(row as usize).unwrap();
    for filt in Filter::ALL {
        // Every column of the title as drawn, first to last.
        let title = filt.tab_title();
        let start = column_of(line, &title) as u16;
        for x in start..start + filt.tab_width() {
            app.filter = Filter::All;
            app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, row));
            assert_eq!(app.filter, filt, "column {x} of {title:?}");
        }
    }
}

#[test]
fn the_tabs_row_switches_to_the_runners_view() {
    let mut app = demo_app();
    let out = screen(&mut app, 120, 14);
    println!("{out}");
    assert!(out.contains("⚙ Runners"), "the switcher sits beside the filters");
    assert!(out.contains("s runners"), "and the footer names its key again");
    assert!(!out.contains("│   Runners"), "it is not a row in the repos list");

    // Scope to a repo, then click the switcher.
    assert!(app.repos.select_repo("org/web"));
    app.recompute_view();
    let row = row_of(&out, "Running");
    let at = column_of(out.lines().nth(row as usize).unwrap(), "⚙ Runners") as u16;
    app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), at, row));
    assert!(matches!(app.mode, crate::app::Mode::Runners));

    let out = screen(&mut app, 120, 14);
    println!("{out}");
    assert!(out.contains("Self-hosted runners"), "the view opens");
    assert!(out.contains("All repos"), "beside the sidebar, which stays put");

    // Clicking it again comes back, with the repo scope untouched.
    app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), at, row));
    assert!(matches!(app.mode, crate::app::Mode::Normal));
    assert_eq!(app.repos.selected_repo(), Some("org/web"));

    // And `s` still opens it from the keyboard.
    use crossterm::event::{KeyCode, KeyEvent};
    app.handle_key(KeyEvent::from(KeyCode::Char('s')));
    assert!(matches!(app.mode, crate::app::Mode::Runners));
    app.handle_key(KeyEvent::from(KeyCode::Esc));
    assert_eq!(app.repos.selected_repo(), Some("org/web"));
}

#[test]
fn the_tabs_row_switches_to_the_duration_chart() {
    let mut app = demo_app();
    let out = screen(&mut app, 120, 18);
    println!("{out}");
    assert!(out.contains("◷ Duration"), "the switcher sits beside the runners one");
    assert!(out.contains("⚙ Runners"), "which keeps its place");

    let row = row_of(&out, "Running");
    let at = column_of(out.lines().nth(row as usize).unwrap(), "◷ Duration") as u16;
    app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), at, row));
    assert!(matches!(app.mode, crate::app::Mode::Timing));

    let out = screen(&mut app, 120, 18);
    println!("{out}");
    assert!(out.contains("Duration · org/api › CI"), "titled for the run's workflow");
    assert!(out.contains("Reading"), "and waiting on its history");
    assert!(out.contains("All repos"), "beside the sidebar, which stays put");

    // Clicking it again comes back, with the repo scope untouched.
    app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), at, row));
    assert!(matches!(app.mode, crate::app::Mode::Normal));
}
