//! Tests for the palette, the pane layout and the click mappings: what only
//! shows once the whole screen is drawn. The screen tests borrow `screen` and
//! `demo_app` from here; the tests covering one view live in that view's own
//! test module.

use super::*;
use crate::app::{App, Column, Fetch, Focus, Mode, Placement};
use chrono::Utc;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, List, ListItem, Paragraph, Row, Table};

use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

fn rgb(c: Color) -> (u8, u8, u8) {
    match c {
        Color::Rgb(r, g, b) => (r, g, b),
        other => panic!("not an RGB color: {other:?}"),
    }
}

#[test]
fn shades_stay_readable_on_a_light_scheme_with_soft_text() {
    // Solarized Readable: its text is only 7.2:1 on its background.
    let bg = (0xfd, 0xf6, 0xe3);
    let t = Theme::from_terminal((0x43, 0x55, 0x5c), bg);
    assert!(contrast(rgb(t.dim), bg) >= 4.5);
    assert!(contrast(rgb(t.faded), bg) >= 3.0);
    assert!(contrast(rgb(t.faded), bg) < contrast(rgb(t.dim), bg), "faded stays fainter than dim");
    assert!(contrast(rgb(t.pale), rgb(t.bg_sel_dim)) >= 4.5);
    assert_eq!((t.accent, t.red, t.magenta), (Color::Blue, Color::Red, Color::Magenta));
}

#[test]
fn dark_schemes_get_the_bright_blue_red_and_magenta() {
    // Campbell, whose normal blue is 2.4:1 on its background.
    let bg = (0x0c, 0x0c, 0x0c);
    let t = Theme::from_terminal((0xcc, 0xcc, 0xcc), bg);
    assert_eq!((t.accent, t.red, t.magenta), (Color::LightBlue, Color::LightRed, Color::LightMagenta));
    assert!(contrast(rgb(t.dim), bg) >= 4.5);
}

#[test]
fn text_too_close_to_the_background_is_used_as_it_is() {
    let t = Theme::from_terminal((120, 120, 120), (100, 100, 100));
    assert_eq!(t.dim, Color::Rgb(120, 120, 120));
    assert_eq!(t.faded, Color::Rgb(120, 120, 120));
}

#[test]
fn selection_pairs_stay_readable_on_terminal_schemes() {
    let schemes = [
        ((204, 204, 204), (12, 12, 12)), // Campbell
        ((67, 85, 92), (253, 246, 227)), // Solarized Readable light
        ((131, 148, 150), (0, 43, 54)),  // Solarized dark
        ((205, 214, 244), (30, 30, 46)), // Catppuccin dark
        ((0, 0, 0), (255, 255, 255)),
        ((255, 255, 255), (0, 0, 0)),
        ((120, 120, 120), (100, 100, 100)), // unusually soft text
        ((128, 128, 128), (128, 128, 128)), // no original contrast
        ((20, 200, 110), (160, 90, 140)),   // non-gray defaults
    ];
    for (fg, bg) in schemes {
        let theme = Theme::from_terminal(fg, bg);
        for focused in [true, false] {
            let style = theme.selection_style(focused);
            assert!(
                contrast(rgb(style.fg.unwrap()), rgb(style.bg.unwrap())) >= 4.5,
                "unreadable selection for {fg:?} on {bg:?}: {style:?}"
            );
            assert_eq!(rgb(style.bg.unwrap()), blend_rgb(bg, fg, if focused { 0.14 } else { 0.07 }));
            assert!(!style.add_modifier.contains(Modifier::REVERSED));
        }
    }
    // Healthy terminal text is kept, not replaced by a fixed white/black.
    let fg = (204, 204, 204);
    assert_eq!(Theme::from_terminal(fg, (12, 12, 12)).fg_sel, Color::Rgb(fg.0, fg.1, fg.2));
    for theme in [Theme::dark(), Theme::light()] {
        for focused in [true, false] {
            let style = theme.selection_style(focused);
            assert!(contrast(rgb(style.fg.unwrap()), rgb(style.bg.unwrap())) >= 4.5);
        }
    }
}

#[test]
fn unknown_terminal_colors_use_the_default_pair_in_reverse() {
    for focused in [true, false] {
        let style = Theme::ansi().selection_style(focused);
        assert_eq!(style.fg, Some(Color::Reset));
        assert_eq!(style.bg, Some(Color::Reset));
        assert!(style.add_modifier.contains(Modifier::REVERSED));
        assert_eq!(style.add_modifier.contains(Modifier::BOLD), focused);
    }
}

#[test]
fn selected_rows_keep_dim_metadata_readable() {
    use ratatui::backend::TestBackend;
    use ratatui::widgets::{ListState, TableState};

    let line = Line::from(vec![
        Span::styled("!", Style::default().fg(Color::Red).add_modifier(Modifier::DIM)),
        Span::raw(" run "),
        Span::styled("#296", Style::default().fg(Color::DarkGray)),
        Span::styled(" 5m", Style::default().fg(Color::Yellow).add_modifier(Modifier::UNDERLINED)),
    ]);
    // Reuse the terminal across palettes to cover light/dark/fallback
    // transitions without mutating the process-wide theme in parallel tests.
    let mut term = ratatui::Terminal::new(TestBackend::new(14, 6)).unwrap();
    for theme in [
        Theme::dark(),
        Theme::from_terminal((67, 85, 92), (253, 246, 227)),
        Theme::ansi(),
        Theme::light(),
        Theme::from_terminal((204, 204, 204), (12, 12, 12)),
    ] {
        for focused in [true, false] {
            let style = theme.selection_style(focused);
            term.draw(|f| {
                let list = List::new([ListItem::new(line.clone()), ListItem::new(line.clone())])
                    .highlight_style(style);
                let mut state = ListState::default().with_selected(Some(0));
                f.render_stateful_widget(list, Rect::new(0, 0, 14, 2), &mut state);
                let rows = [Row::new([Cell::from(line.clone())]), Row::new([Cell::from(line.clone())])];
                let table = Table::new(rows, [Constraint::Min(0)]).row_highlight_style(style);
                let mut state = TableState::default().with_selected(Some(0));
                f.render_stateful_widget(table, Rect::new(0, 2, 14, 2), &mut state);
                let lines = vec![highlight_line(line.clone(), style), line.clone()];
                f.render_widget(Paragraph::new(lines), Rect::new(0, 4, 14, 2));
            })
            .unwrap();
            let buf = term.backend().buffer();
            for y in [0, 2, 4] {
                for x in 0..line.width() as u16 {
                    let cell = &buf[(x, y)];
                    assert_eq!(cell.fg, style.fg.unwrap(), "at ({x}, {y}): {cell:?}");
                    assert_eq!(cell.bg, style.bg.unwrap(), "at ({x}, {y}): {cell:?}");
                    assert!(!cell.modifier.contains(Modifier::DIM));
                    assert_eq!(cell.modifier.contains(Modifier::REVERSED), theme.reverse_selection);
                }
                assert!(buf[(12, y)].modifier.contains(Modifier::UNDERLINED));
                // Unselected rows retain status colors and loading styles.
                assert_eq!(buf[(0, y + 1)].fg, Color::Red);
                assert!(buf[(0, y + 1)].modifier.contains(Modifier::DIM));
            }
        }
    }
}

#[test]
fn loading_does_not_fade_the_selected_row() {
    use ratatui::backend::TestBackend;
    use ratatui::widgets::ListState;

    for focused in [true, false] {
        let style = select_style(focused);
        let mut term = ratatui::Terminal::new(TestBackend::new(16, 5)).unwrap();
        term.draw(|f| {
            let area = Rect::new(2, 1, 12, 3);
            let items = (0..8).map(|i| ListItem::new(format!("run {i}")));
            let list = List::new(items).highlight_style(style);
            let mut state = ListState::default().with_offset(4).with_selected(Some(5));
            f.render_stateful_widget(list, area, &mut state);
            fade_rows(f, area, state.offset(), state.selected(), &[true; 8]);
        })
        .unwrap();
        let buf = term.backend().buffer();
        for x in 2..14 {
            assert_eq!(buf[(x, 1)].fg, faded());
            assert_eq!(buf[(x, 2)].fg, style.fg.unwrap());
            assert_eq!(buf[(x, 2)].bg, style.bg.unwrap());
            assert_eq!(buf[(x, 3)].fg, faded());
        }
    }
}

/// Draw the whole screen into an off-screen terminal and read it back, so
/// layout changes are checked against what actually lands on the grid.
pub(super) fn screen(app: &mut App, w: u16, h: u16) -> String {
    app.sync_layout(w, h);
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
    term.draw(|f| draw(f, app)).unwrap();
    let buf = term.backend().buffer().clone();
    let mut out = String::new();
    for y in 0..h {
        for x in 0..w {
            out.push_str(buf.cell((x, y)).map_or(" ", |c| c.symbol()));
        }
        out.push('\n');
    }
    out
}

pub(super) fn demo_app() -> App {
    use crate::app::DataMsg;
    use crate::github::{Run, RunRepo};

    let run = |repo: &str, id: u64, status: &str, conclusion: Option<&str>| Run {
        id,
        name: Some("CI".into()),
        display_title: "fix the thing".into(),
        head_branch: Some("main".into()),
        head_sha: "a1b2c3d".into(),
        run_number: 296,
        workflow_id: 11,
        event: "push".into(),
        status: status.into(),
        conclusion: conclusion.map(str::to_string),
        html_url: String::new(),
        created_at: Utc::now(),
        updated_at: Utc::now(),
        run_started_at: Some(Utc::now()),
        actor: None,
        repository: RunRepo { full_name: repo.into() },
    };
    let cfg = crate::config::Config { pinned: vec!["org/api".into()], ..Default::default() };
    let mut app = App::new(&cfg);
    app.user = "you".into();
    app.apply(DataMsg::Repos(vec![
        "org/api".into(),
        "org/web".into(),
        "you/dotfiles".into(),
        "org/quiet-one".into(),
        "shamilatesoglu/actui-experiments".into(),
    ]));
    app.loading = false;
    app.fetching.clear(); // nothing was really sent for
                          // Ignore whatever this machine has saved, so renders are deterministic.
    app.state = crate::state::State::default();
    app.panes = crate::app::Panes::new(&app.state);
    app.runs = vec![
        run("org/api", 1, "in_progress", None),
        run("org/web", 2, "completed", Some("failure")),
        run("you/dotfiles", 3, "completed", Some("success")),
    ];
    app.recompute_view();
    app
}

#[test]
fn sidebar_renders_beside_the_runs_table() {
    let mut app = demo_app();
    let out = screen(&mut app, 120, 14);
    println!("{out}");

    assert!(out.contains("All repos"), "the scope-clearing row is drawn");
    assert!(out.contains("★ org/api"), "a pinned repo is marked");
    assert!(out.contains("org/quiet-one"), "a repo with no runs is still listed");
    assert!(out.contains("Repos › Runs › Jobs"), "the breadcrumb gains a level");
    // Unscoped, the runs table keeps its repository column.
    assert!(out.contains("Repository"));
}

#[test]
fn sidebar_counts_queued_runs_apart_from_running_ones() {
    let mut app = demo_app();
    app.runs[2].status = "queued".into();
    app.runs[2].conclusion = None;
    app.recompute_view();
    let out = screen(&mut app, 120, 14);
    println!("{out}");
    let row = |name: &str| out.lines().find(|l| l.contains(name)).unwrap().to_string();
    assert!(row("│   you/dotfiles").contains("○ 1"), "a queued run is counted as queued");
    let running = row("★ org/api");
    assert!(SPINNER.iter().any(|s| running.contains(&format!("{s} 1"))), "a running run spins");
    assert!(!running.contains("● 1"));
}

#[test]
fn the_help_fits_a_standard_terminal() {
    let mut app = demo_app();
    app.mode = crate::app::Mode::Help;
    let out = screen(&mut app, 120, 40);
    println!("{out}");
    // The last row of each column has to survive the popup's height.
    assert!(out.contains("cancel the job's run"), "left column is clipped");
    assert!(out.contains("bell + toast when a run finishes"), "right column is clipped");
    // And the longest rows their column's width.
    assert!(out.contains("resize a pane; a header edge, a column"), "left rows are cut");
    assert!(out.contains("⏎ details · o open on GitHub · r reload"), "right rows are cut");
    assert!(out.contains(concat!("actui ", env!("CARGO_PKG_VERSION"))), "no version");
}

#[test]
fn the_help_has_a_page_for_the_pr_keys() {
    use crossterm::event::{KeyCode, KeyEvent};
    let mut app = demo_app();
    app.handle_key(KeyEvent::from(KeyCode::Char('?')));
    assert!(
        screen(&mut app, 120, 40).contains("Tab: pull request keys"),
        "the first page says how to get there"
    );
    app.handle_key(KeyEvent::from(KeyCode::Tab));
    let out = screen(&mut app, 120, 40);
    println!("{out}");
    assert!(app.mode == crate::app::Mode::Help);
    // The last row of each column, and the longest row of each.
    assert!(out.contains("every review thread, outdated ones too"), "left column is clipped");
    assert!(out.contains("asks first when comments are unsent"), "right column is clipped");
    assert!(out.contains("j/k method · d delete branch · ⏎ merge"), "left rows are cut");
    assert!(out.contains("j/k move · e edit · d drop · R submit"), "right rows are cut");
    app.handle_key(KeyEvent::from(KeyCode::Tab));
    assert!(screen(&mut app, 120, 40).contains("Tab: pull request keys"), "Tab turns back");
    app.handle_key(KeyEvent::from(KeyCode::Char('x')));
    assert!(app.mode == crate::app::Mode::Normal, "any other key closes");
}

#[test]
fn a_name_too_long_for_the_sidebar_slides_past() {
    let mut app = demo_app();
    let first = screen(&mut app, 120, 14);
    assert!(app.repos.sliding, "a name that long has to slide");

    app.repos.step += 8;
    let later = screen(&mut app, 120, 14);
    println!("{first}\n{later}");
    assert_ne!(first, later, "the name should have moved on");
    // Every row still ends where it started: sliding never widens a row.
    let width = |out: &str| out.lines().map(|l| l.chars().count()).max().unwrap();
    assert_eq!(width(&first), width(&later));
}

#[test]
fn resizing_the_sidebar_widens_the_pane_and_is_remembered() {
    use crossterm::event::{KeyCode, KeyEvent};

    let mut app = demo_app();
    let before = app.panes.sidebar;
    app.sync_layout(120, 18);
    app.handle_key(KeyEvent::from(KeyCode::Char('>')));
    app.handle_key(KeyEvent::from(KeyCode::Char('>')));
    assert!(app.panes.sidebar > before);
    // What a save would write out.
    let mut saved = crate::state::State::default();
    app.panes.store(&mut saved);
    assert_eq!(saved.sidebar_width(), Some(app.panes.sidebar));

    let out = screen(&mut app, 120, 14);
    println!("{out}");
    let title: Vec<char> = out.lines().find(|l| l.contains("Repos 1/")).unwrap().chars().collect();
    let corner = |c: char| title.iter().position(|x| *x == c).unwrap();
    assert_eq!(corner('╮') - corner('╭') + 1, app.panes.sidebar as usize);

    // And it can't be dragged past the room the runs and detail panes need.
    for _ in 0..40 {
        app.handle_key(KeyEvent::from(KeyCode::Char('>')));
    }
    assert!(app.panes.sidebar <= 120 - crate::app::min_body(false));
    assert!(app.repos.placement.is_sidebar(), "widening must not push it off screen");
}

/// Screen column where `label` starts, in whole characters.
pub(super) fn column_of(line: &str, label: &str) -> usize {
    let chars: Vec<char> = line.chars().collect();
    let target: Vec<char> = label.chars().collect();
    chars.windows(target.len()).position(|w| w == target).unwrap()
}

/// The screen row `label` is drawn on.
pub(super) fn row_of(out: &str, label: &str) -> u16 {
    out.lines().position(|l| l.contains(label)).unwrap() as u16
}

pub(super) fn mouse(kind: MouseEventKind, x: u16, y: u16) -> MouseEvent {
    MouseEvent { kind, column: x, row: y, modifiers: KeyModifiers::NONE }
}

#[test]
fn dragging_the_sidebar_border_resizes_it_and_is_remembered() {
    let mut app = demo_app();
    let out = screen(&mut app, 120, 14);
    let row = row_of(&out, "All repos");
    let border = app.panes.sidebar; // the body starts at column 0

    app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), border, row));
    app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), border + 8, row));
    app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), border + 8, row));
    assert_eq!(app.panes.sidebar, border + 9);
    assert_eq!(app.panes.dragging, None, "letting go ends the drag");

    let out = screen(&mut app, 120, 14);
    println!("{out}");
    let title: Vec<char> = out.lines().find(|l| l.contains("Repos 1/")).unwrap().chars().collect();
    let corner = |c: char| title.iter().position(|x| *x == c).unwrap();
    assert_eq!(corner('╮') - corner('╭') + 1, app.panes.sidebar as usize);

    assert_eq!(app.state.sidebar_width(), Some(app.panes.sidebar), "kept on release");

    // Shrink it past one pane at a time and nothing is squeezed — but what
    // was set on a wide window is still what's saved.
    let set = app.panes.sidebar;
    screen(&mut app, 60, 14);
    assert_eq!(app.panes.sidebar, set, "a compact body has no sidebar to squeeze");
    assert_eq!(app.state.sidebar_width(), Some(set));
}

#[test]
fn dragging_the_detail_border_resizes_that_pane() {
    let mut app = demo_app();
    let out = screen(&mut app, 120, 14);
    let row = row_of(&out, "All repos");
    let was = app.panes.detail;
    let border = 120 - was; // the body spans the full width

    app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), border, row));
    app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), border - 6, row));
    app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), border - 6, row));
    assert_eq!(app.panes.detail, was + 6);

    let out = screen(&mut app, 120, 14);
    println!("{out}");
    let title = out.lines().find(|l| l.contains("Detail")).unwrap();
    assert_eq!(column_of(title, "╭ Detail") as u16, border - 6);
}

#[test]
fn dragging_a_column_separator_resizes_that_column_only() {
    let mut app = demo_app();
    let out = screen(&mut app, 120, 14);
    let header_row = row_of(&out, "Repository");
    let header = out.lines().nth(header_row as usize).unwrap();
    // Columns are laid out with one blank between them, so the repository
    // column runs from where its title starts to one left of that blank.
    let repo_x = column_of(header, "Repository") as u16;
    let was = column_of(header, "Workflow") as u16 - repo_x - 1;
    let separator = repo_x + was - 1;

    app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), separator, header_row));
    app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), separator - 8, header_row));
    app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), separator - 8, header_row));
    assert_eq!(app.panes.column_width(Column::Repo), was - 8);
    assert_eq!(app.panes.column_width(Column::Workflow), Column::Workflow.default_width());

    let out = screen(&mut app, 120, 14);
    println!("{out}");
    let header = out.lines().nth(header_row as usize).unwrap();
    assert_eq!(column_of(header, "Workflow") as u16, repo_x + was - 8 + 1);
    // The repo names are cut to the column's new width, not the old one.
    assert!(out.contains("you/d…"), "names follow the column they're in");

    let mut saved = crate::state::State::default();
    app.panes.store(&mut saved);
    assert_eq!(saved.columns().get("repo"), Some(&(was - 8)));
}

#[test]
fn a_press_that_misses_a_divider_still_selects_a_row() {
    let mut app = demo_app();
    let out = screen(&mut app, 120, 14);
    let row = row_of(&out, "org/web");
    let x = column_of(out.lines().nth(row as usize).unwrap(), "org/web") as u16;

    app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, row));
    assert_eq!(app.panes.dragging, None);
    assert_eq!(app.selected_run().map(|r| r.repository.full_name.as_str()), Some("org/web"));
}

#[test]
fn the_live_steps_view_still_draws() {
    use crate::app::StepsView;

    let mut app = demo_app();
    app.jobs = vec![crate::github::Job {
        id: 9,
        name: "build".into(),
        status: "in_progress".into(),
        html_url: String::new(),
        check_run_url: String::new(),
        conclusion: None,
        started_at: None,
        completed_at: None,
        steps: Vec::new(),
        runner: Default::default(),
    }];
    app.jobs_run_id = Some(1);
    app.steps_view =
        Some(StepsView { job_id: 9, job_name: "build".into(), repo: "org/api".into(), cursor: 0 });
    app.mode = crate::app::Mode::Logs;

    let out = screen(&mut app, 120, 14);
    println!("{out}");
    assert!(out.contains("Live steps · build"), "the steps pane is drawn");
    assert!(out.contains("live steps · updates automatically"), "and its footer hint");
    assert!(out.contains("Runs 1/3"), "beside the runs table it drills from");
    assert!(out.contains("All repos"), "and the sidebar stays alongside it");

    // Four panes don't fit on a narrow terminal; the sidebar is what goes.
    let out = screen(&mut app, 100, 14);
    println!("{out}");
    assert!(!out.contains("All repos"));
    assert!(out.contains("Live steps · build"), "the steps pane stays");
}

#[test]
fn dragging_the_steps_border_resizes_that_pane() {
    use crate::app::StepsView;

    let mut app = demo_app();
    app.steps_view =
        Some(StepsView { job_id: 9, job_name: "build".into(), repo: "org/api".into(), cursor: 0 });
    app.mode = crate::app::Mode::Logs;

    let out = screen(&mut app, 160, 14);
    let row = row_of(&out, "All repos");
    let was = app.panes.steps;
    let border = 160 - was;

    app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), border, row));
    app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), border - 10, row));
    app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), border - 10, row));
    assert_eq!(app.panes.steps, was + 10);

    let out = screen(&mut app, 160, 14);
    println!("{out}");
    let title = out.lines().find(|l| l.contains("Live steps")).unwrap();
    assert_eq!(column_of(title, "╭ Live steps") as u16, border - 10);

    let mut saved = crate::state::State::default();
    app.panes.store(&mut saved);
    assert_eq!(saved.steps_width(), Some(app.panes.steps));
}

/// Whether the cell at (x, y) draws in the faded color.
fn faded_at(app: &mut App, w: u16, h: u16, x: u16, y: u16) -> bool {
    app.sync_layout(w, h);
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
    term.draw(|f| draw(f, app)).unwrap();
    let buf = term.backend().buffer();
    buf.cell((x, y)).unwrap().fg == faded()
}

#[test]
fn rows_being_read_draw_faded_until_their_answer_is_back() {
    use crate::app::DataMsg;
    let mut app = demo_app();
    let out = screen(&mut app, 120, 14);
    println!("{out}");
    let (web, dotfiles) = (row_of(&out, "org/web   "), row_of(&out, "you/dotfiles   "));
    let sidebar_web = row_of(&out, "│   org/web");
    // A column inside the runs table, past the sidebar.
    let x = column_of(out.lines().nth(web as usize).unwrap(), "org/web   ") as u16 + 1;
    assert!(!faded_at(&mut app, 120, 14, x, web), "nothing out yet");

    // A sweep starts: everything waits on the repo list.
    app.listing_repos = true;
    assert!(faded_at(&mut app, 120, 14, x, web));
    assert!(faded_at(&mut app, 120, 14, x, dotfiles));

    // The list is in: each repo stays faded until its own runs come back.
    app.apply(DataMsg::Repos(vec!["org/web".into(), "you/dotfiles".into()]));
    app.apply(DataMsg::RunsUnchanged);
    app.apply(DataMsg::Fetched(Fetch::Runs("you/dotfiles".into())));
    assert!(faded_at(&mut app, 120, 14, x, web), "org/web is still out");
    assert!(faded_at(&mut app, 120, 14, 4, sidebar_web), "and so is its sidebar row");
    assert!(!faded_at(&mut app, 120, 14, x, dotfiles), "you/dotfiles is back");

    app.apply(DataMsg::Fetched(Fetch::Runs("org/web".into())));
    assert!(!faded_at(&mut app, 120, 14, x, web));
    assert!(!faded_at(&mut app, 120, 14, 4, sidebar_web));

    // Two reads of one run's jobs: faded until the second is back too.
    app.start_fetch(Fetch::Jobs(2));
    app.start_fetch(Fetch::Jobs(2));
    app.apply(DataMsg::Fetched(Fetch::Jobs(2)));
    assert!(faded_at(&mut app, 120, 14, x, web));
    app.apply(DataMsg::Fetched(Fetch::Jobs(2)));
    assert!(!faded_at(&mut app, 120, 14, x, web));
    assert!(app.fetching.is_empty());
}

#[test]
fn a_filter_key_leaves_the_runners_view_for_the_runs() {
    use crate::app::Filter;
    use crossterm::event::{KeyCode, KeyEvent};
    let mut app = demo_app();
    app.handle_key(KeyEvent::from(KeyCode::Char('s')));
    assert!(matches!(app.mode, crate::app::Mode::Runners));
    app.handle_key(KeyEvent::from(KeyCode::Char('4')));
    assert!(matches!(app.mode, crate::app::Mode::Normal));
    assert_eq!(app.filter, Filter::Failed);
}

/// A finished, successful run of `secs`, `mins` minutes back — the shape
/// the workflow-runs endpoint hands over.
fn past_run(id: u64, number: u64, secs: i64, mins: i64) -> crate::github::Run {
    use crate::github::{Run, RunRepo};
    let end = Utc::now() - chrono::Duration::minutes(mins);
    Run {
        id,
        name: Some("CI".into()),
        display_title: "fix the thing".into(),
        head_branch: Some("main".into()),
        head_sha: "a1b2c3d".into(),
        run_number: number,
        workflow_id: 11,
        event: "push".into(),
        status: "completed".into(),
        conclusion: Some("success".into()),
        html_url: format!("https://github.com/org/api/actions/runs/{id}"),
        created_at: end - chrono::Duration::seconds(secs),
        updated_at: end,
        run_started_at: Some(end - chrono::Duration::seconds(secs)),
        actor: None,
        repository: RunRepo { full_name: "org/api".into() },
    }
}

/// The demo app on the chart, with five minutes-long successful runs on it.
/// The newest is run 3, which the runs list also holds — so `⏎` has
/// somewhere to go.
fn app_on_the_chart() -> App {
    use crossterm::event::{KeyCode, KeyEvent};

    let mut app = demo_app();
    app.handle_key(KeyEvent::from(KeyCode::Char('w')));
    // Newest first, as GitHub returns them.
    let runs = vec![
        past_run(3, 300, 300, 1),
        past_run(104, 299, 60, 2),
        past_run(103, 298, 240, 3),
        past_run(102, 297, 120, 4),
        past_run(101, 296, 180, 5),
    ];
    app.apply(crate::app::DataMsg::WorkflowRuns { workflow_id: 11, runs });
    app
}

#[test]
fn the_chart_draws_the_runs_with_their_numbers_under_it() {
    use crossterm::event::{KeyCode, KeyEvent};

    let mut app = app_on_the_chart();
    let out = screen(&mut app, 120, 18);
    println!("{out}");

    assert!(out.contains("█"), "the longest run reaches the top of the plot");
    assert!(out.contains("┄"), "the median is drawn across the shorter runs");
    let braille = |c: char| ('\u{2801}'..='\u{28FF}').contains(&c);
    assert!(out.chars().any(braille), "and the smoothed curve runs over them, in braille");
    assert!(out.contains("███████████ ███████████"), "five runs fill the width as wide bars");
    assert!(out.contains("5m0s┤"), "the axis names its top");
    assert!(out.contains("1m0s┤"), "and its floor, since the bars don't start at zero");
    assert!(!out.contains("↑"), "with no outlier, nothing runs off the top");
    assert!(
        out.contains("5 runs over 5m · min 1m0s · median 3m0s · max 5m0s"),
        "the summary reads off the whole history"
    );
    // The cursor opens on the newest run, and the detail line names it.
    assert!(out.contains("#300 · 5m0s · main · push"), "the cursor's run is spelled out");

    // Moving left steps to the run before it.
    app.handle_key(KeyEvent::from(KeyCode::Char('h')));
    let out = screen(&mut app, 120, 18);
    println!("{out}");
    assert!(out.contains("#299 · 1m0s · main"));
}

#[test]
fn a_history_longer_than_the_chart_folds_into_the_columns_there_are() {
    use crossterm::event::{KeyCode, KeyEvent};
    let mut app = demo_app();
    app.handle_key(KeyEvent::from(KeyCode::Char('w')));
    // 100 runs wobbling around two minutes, with one slow outlier.
    let runs: Vec<crate::github::Run> = (0..100)
        .map(|i| {
            let secs = 110 + (i * 37) % 40 + if i == 6 { 260 } else { 0 };
            past_run(1000 + i as u64, 400 - i as u64, secs, i)
        })
        .collect();
    app.apply(crate::app::DataMsg::WorkflowRuns { workflow_id: 11, runs });

    let out = screen(&mut app, 120, 18);
    println!("{out}");
    assert!(out.contains("100 runs over"), "the summary counts them and says over how long");
    // Every column now stands for more than one run, and says so.
    assert!(out.contains("longest of"), "a folded column names what it covers");
    // The outlier is marked rather than being allowed to flatten the rest.
    assert!(out.contains("↑"), "the slow run is shown running off the top");
    assert!(out.contains("max 6m32s"), "and the summary still gives its length");
}

#[test]
fn a_run_github_has_housekept_shows_no_duration_and_keeps_its_place() {
    use crate::github::{Run, RunRepo};
    let mut app = demo_app();
    // Finished in six minutes 400 days ago; GitHub touched it yesterday when
    // its logs expired. Read naively it ran for 9600 hours and just finished.
    let start = Utc::now() - chrono::Duration::days(400);
    let ancient = Run {
        id: 9,
        name: Some("Release".into()),
        display_title: "ancient".into(),
        head_branch: Some("main".into()),
        head_sha: "a1b2c3d".into(),
        run_number: 12,
        workflow_id: 11,
        event: "push".into(),
        status: "completed".into(),
        conclusion: Some("success".into()),
        html_url: String::new(),
        created_at: start,
        updated_at: start + chrono::Duration::days(400) + chrono::Duration::minutes(6),
        run_started_at: Some(start),
        actor: None,
        repository: RunRepo { full_name: "org/quiet-one".into() },
    };
    app.apply(crate::app::DataMsg::RunsOnly { repo: "org/quiet-one".into(), runs: vec![ancient] });

    // Wide enough for the runs table to show its duration column.
    let out = screen(&mut app, 160, 14);
    println!("{out}");
    let row = out.lines().find(|l| l.contains("Release")).expect("the run is listed");
    assert!(row.contains("—"), "its duration is a dash, not 9600h: {row}");
    assert!(row.contains("400d"), "and its age is counted from when it ran: {row}");
    assert!(!row.contains("9600h"));
    // It sorts as the oldest run, not the newest, and the sidebar's rollup
    // says when it last ran rather than when GitHub last touched it.
    assert_eq!(app.runs.last().map(|r| r.id), Some(9));
    assert!(out.contains("org/quiet-one     400d"), "the sidebar dates it from its run");
}

#[test]
fn the_chart_counts_runs_it_cannot_time_rather_than_plotting_them() {
    use crossterm::event::{KeyCode, KeyEvent};
    let mut app = demo_app();
    app.handle_key(KeyEvent::from(KeyCode::Char('w')));
    let mut old = past_run(101, 296, 360, 5);
    old.updated_at = old.started_at() + chrono::Duration::days(400) + chrono::Duration::minutes(6);
    let runs = vec![past_run(3, 300, 300, 1), past_run(104, 299, 60, 2), old];
    app.apply(crate::app::DataMsg::WorkflowRuns { workflow_id: 11, runs });

    let out = screen(&mut app, 120, 18);
    println!("{out}");
    assert!(out.contains("2 runs over"), "only the runs with a known length are charted");
    assert!(out.contains("1 with no known duration"), "the one left off is counted");
    assert!(!out.contains("9600h"));

    // A workflow with nothing left to chart says why, not "no runs".
    let mut old = past_run(101, 296, 360, 5);
    old.updated_at = old.started_at() + chrono::Duration::days(400);
    app.apply(crate::app::DataMsg::WorkflowRuns { workflow_id: 11, runs: vec![old] });
    let out = screen(&mut app, 120, 18);
    println!("{out}");
    assert!(out.contains("past the repo's retention"));
    assert!(!out.contains("No successful runs"));
}

#[test]
fn the_chart_survives_a_pane_too_narrow_to_plot_in() {
    let mut app = app_on_the_chart();
    // Narrow enough that the sidebar goes and the plot has no room left.
    let out = screen(&mut app, 34, 10);
    println!("{out}");
    assert!(out.contains("5 runs"), "the numbers are what still fit");
}

#[test]
fn the_curve_keeps_the_colour_of_the_bar_it_crosses_behind_it() {
    // The curve is braille dots over whatever cell it crosses. Over a solid
    // bar the bar's colour has to move to the background, or the line
    // punches a hole through it — the selected bar included.
    let mut app = app_on_the_chart();
    app.sync_layout(120, 18);
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 18)).unwrap();
    term.draw(|f| draw(f, &mut app)).unwrap();
    let braille = |c: char| ('\u{2801}'..='\u{28FF}').contains(&c);
    let (mut over_cursor, mut over_bar) = (0, 0);
    for cell in term.backend().buffer().content() {
        if !cell.symbol().chars().next().is_some_and(braille) {
            continue;
        }
        if cell.bg == text() {
            over_cursor += 1;
        } else if cell.bg == accent() {
            over_bar += 1;
        }
    }
    assert!(over_cursor > 0, "the selected bar keeps its colour behind the curve");
    assert!(over_bar > 0, "and so does an ordinary one");
}

#[test]
fn enter_goes_back_to_the_run_under_the_cursor() {
    use crossterm::event::{KeyCode, KeyEvent};

    let mut app = app_on_the_chart();
    screen(&mut app, 120, 18);

    // The newest bar is run 3, which the runs list holds.
    app.handle_key(KeyEvent::from(KeyCode::Enter));
    assert!(matches!(app.mode, crate::app::Mode::Normal));
    assert_eq!(app.selected_run().map(|r| r.id), Some(3));

    // A run older than the list holds has nowhere to go, so it says so and
    // stays on the chart.
    app.handle_key(KeyEvent::from(KeyCode::Char('w')));
    screen(&mut app, 120, 18);
    app.handle_key(KeyEvent::from(KeyCode::Char('h')));
    app.handle_key(KeyEvent::from(KeyCode::Enter));
    assert!(matches!(app.mode, crate::app::Mode::Timing));
    let (msg, is_err) = app.status().unwrap();
    assert!(msg.contains("#299"), "names the run it cannot reach: {msg}");
    assert!(is_err);
}

#[test]
fn the_workflow_list_is_only_fetched_when_you_ask_to_move_off_this_one() {
    use crossterm::event::{KeyCode, KeyEvent};

    let mut app = demo_app();
    app.handle_key(KeyEvent::from(KeyCode::Char('w')));
    assert!(
        !app.pending.iter().any(|c| matches!(c, crate::app::Command::FetchWorkflows { .. })),
        "opening the chart costs one conditional request, not two"
    );

    app.handle_key(KeyEvent::from(KeyCode::Char(']')));
    assert!(
        app.pending.iter().any(|c| matches!(c, crate::app::Command::FetchWorkflows { .. })),
        "stepping to another workflow asks for the list"
    );
}

#[test]
fn a_workflow_with_no_successes_says_so() {
    use crossterm::event::{KeyCode, KeyEvent};

    let mut app = demo_app();
    app.handle_key(KeyEvent::from(KeyCode::Char('w')));
    app.apply(crate::app::DataMsg::WorkflowRuns { workflow_id: 11, runs: vec![] });
    let out = screen(&mut app, 120, 18);
    println!("{out}");
    assert!(out.contains("No successful runs of CI"));
}

/// A sidebar with far more repos than fit, and where its scrollbar landed.
fn app_with_a_long_sidebar() -> (App, String, u16) {
    let mut app = demo_app();
    let many: Vec<String> = (0..40).map(|i| format!("org/repo-{i:02}")).collect();
    app.apply(crate::app::DataMsg::Repos(many));
    app.recompute_view();
    let out = screen(&mut app, 120, 14);
    let track_x = app.panes.sidebar - 1;
    (app, out, track_x)
}

/// The row a scrollbar glyph is drawn on: ▲ and ▼ are the arrows, █ the thumb.
fn bar_row(out: &str, x: u16, glyph: char) -> u16 {
    out.lines()
        .position(|l| l.chars().nth(x as usize) == Some(glyph))
        .unwrap_or_else(|| panic!("no {glyph} in the bar")) as u16
}

#[test]
fn a_scrollbars_arrows_step_and_its_track_pages() {
    let (mut app, out, x) = app_with_a_long_sidebar();
    println!("{out}");
    let (up, down) = (bar_row(&out, x, '▲'), bar_row(&out, x, '▼'));
    assert_eq!(app.repos.state.offset(), 0);

    // The bottom arrow steps one row; the top one steps back.
    app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, down));
    assert_eq!(app.repos.state.offset(), 1);
    app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), x, down));
    app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, up));
    assert_eq!(app.repos.state.offset(), 0);
    app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), x, up));

    // The track below the thumb pages down by a viewport.
    let out = screen(&mut app, 120, 14);
    let thumb = bar_row(&out, x, '█');
    app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, thumb + 1));
    let paged = app.repos.state.offset();
    assert!(paged > 1, "a press on the track pages rather than stepping, got {paged}");
    assert!(paged <= app.repos.len(), "and never past the end");
}

#[test]
fn dragging_a_scrollbars_thumb_scrolls_the_list_under_it() {
    let (mut app, out, x) = app_with_a_long_sidebar();
    let (thumb, down) = (bar_row(&out, x, '█'), bar_row(&out, x, '▼'));

    // Grab the thumb and pull it to the bottom of the track.
    app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, thumb));
    assert_eq!(app.repos.state.offset(), 0, "grabbing the thumb doesn't move it");
    app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), x, down));
    let bottom = app.repos.state.offset();
    assert_eq!(bottom, app.repos.len() - app.hit.repos.height as usize);

    let out = screen(&mut app, 120, 14);
    println!("{out}");
    assert!(out.contains("org/repo-39"), "the end of the list is on screen");
    assert!(!out.contains("All repos"), "and the start has scrolled off");

    // Dragging back up follows the pointer, even once it leaves the track.
    app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 0, 0));
    assert_eq!(app.repos.state.offset(), 0);
    app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 0, 0));
    assert!(app.panes.scrolling.is_none(), "letting go lets go");

    // The wheel over the bar scrolls it too.
    app.handle_mouse(mouse(MouseEventKind::ScrollDown, x, thumb));
    assert!(app.repos.state.offset() > 0);
}

pub(super) fn tag(name: &str, released: bool, title: Option<&str>) -> crate::github::RunTag {
    crate::github::RunTag {
        url: format!("http://x/releases/tag/{name}"),
        name: name.into(),
        released,
        title: title.map(str::to_string),
        prerelease: false,
    }
}

#[test]
fn a_dispatch_waiting_on_github_spins_instead_of_showing_a_number() {
    let mut app = demo_app();
    let id = app.push_dispatch_placeholder("org/api", 11, "Release", "main");
    app.recompute_view();
    // The placeholder is what the runs list is looking at.
    let at = app.view.iter().position(|&i| app.runs[i].id == id).unwrap();
    app.table_state.select(Some(at));

    let out = screen(&mut app, 120, 14);
    println!("{out}");
    assert!(!out.contains("#0"), "there is no run #0 to show");
    assert!(out.contains("dispatching"), "the detail pane says what's happening");
    // Both the row and the detail pane spin while we wait.
    let frames = SPINNER.iter().filter(|f| out.contains(**f)).count();
    assert!(frames > 0, "a spinner stands in for the number");

    // And the spinner keeps turning even though nothing is loading.
    assert!(!app.loading);
    let was = app.spinner;
    assert!(app.tick(), "a pending dispatch keeps the frames coming");
    assert_ne!(app.spinner, was);

    // Opening it in a browser would go nowhere, so it says so instead.
    app.handle_key(crossterm::event::KeyEvent::from(crossterm::event::KeyCode::Char('o')));
    assert_eq!(app.status().map(|(m, _)| m), Some("That run hasn't appeared on GitHub yet"));
}

#[test]
fn a_dragged_thumb_stays_under_the_pointer() {
    let mut app = demo_app();
    let many: Vec<String> = (0..60).map(|i| format!("org/repo-{i:02}")).collect();
    app.apply(crate::app::DataMsg::Repos(many));
    app.recompute_view();

    // A tall pane, so the track is long enough to drag down properly.
    let out = screen(&mut app, 120, 30);
    let x = app.panes.sidebar - 1;
    let bottom = bar_row(&out, x, '▼');
    let thumb = bar_row(&out, x, '█');

    app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, thumb));
    let mut offsets = vec![app.repos.state.offset()];
    let mut reached = None;
    for y in (thumb + 1)..bottom {
        app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), x, y));
        let out = screen(&mut app, 120, 30);
        let offset = app.repos.state.offset();
        let at = bar_row(&out, x, '█');
        offsets.push(offset);
        if offset == app.repos.len() - app.hit.repos.height as usize && reached.is_none() {
            reached = Some(y);
        }
        // Until the thumb runs out of track, its top follows the pointer.
        if reached.is_none() {
            assert_eq!(at, y, "the thumb should sit where the pointer is");
        }
    }

    assert!(reached.is_some(), "the end of the list is reachable by dragging");
    // Even, forward steps the whole way — no sticking, no jumping back.
    let steps: Vec<usize> = offsets.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(steps.iter().all(|s| *s <= 5), "no lurching: {steps:?}");
    assert!(offsets.windows(2).all(|w| w[1] >= w[0]), "never backwards: {offsets:?}");
}

#[test]
fn a_narrow_terminal_drops_the_sidebar_to_a_screen() {
    let mut app = demo_app();
    let out = screen(&mut app, 80, 14);
    println!("{out}");

    assert!(!out.contains("All repos"), "no room for a third pane beside the runs");
    assert_eq!(app.repos.placement, Placement::Screen, "`p` still reaches it");
    assert!(out.contains("Repository"));
}

#[test]
fn a_phone_gets_one_full_screen_pane_at_a_time() {
    let mut app = demo_app();
    let out = screen(&mut app, 40, 14);
    println!("{out}");

    assert!(app.compact, "below {} columns there's no body to split", crate::app::COMPACT_WIDTH);
    // The list has the whole width, so the run detail is not beside it.
    let border = out.lines().find(|l| l.starts_with('╭')).unwrap();
    assert_eq!(border.matches('╭').count(), 1, "one box, the width of the screen");
    assert_eq!(border.chars().count(), 40);
    assert!(out.contains("Repository"), "the runs table is the screen");
    assert!(!out.contains("Detail"), "and the detail pane waits for ⏎");
    // Two of the header's four rows came back, so the list has more rows.
    assert!(out.lines().any(|l| l.contains('▌')));
}

#[test]
fn a_phone_shows_the_run_and_its_jobs_on_one_screen() {
    let mut app = demo_app();
    app.sync_layout(40, 14);
    app.focus = Focus::Jobs;
    let out = screen(&mut app, 40, 14);
    println!("{out}");

    assert!(out.contains("org/api"), "the title names the repo");
    assert!(out.contains("Jobs"), "the list of jobs is on the same screen");
    assert!(!out.contains("started"), "the label rows became one dense line");
}

#[test]
fn the_layout_setting_overrides_the_width() {
    let narrow = crate::config::Config { layout: crate::config::Layout::Compact, ..Default::default() };
    let mut app = App::new(&narrow);
    screen(&mut app, 120, 14);
    assert!(app.compact, "\"compact\" splits nothing, however wide the window");

    let wide = crate::config::Config { layout: crate::config::Layout::Wide, ..Default::default() };
    let mut app = App::new(&wide);
    let out = screen(&mut app, 60, 14);
    assert!(!app.compact, "\"wide\" splits it however narrow the window is");
    assert!(out.contains("Detail"), "and the detail pane stays beside the runs");

    // Auto follows the width.
    let mut app = demo_app();
    screen(&mut app, crate::app::COMPACT_WIDTH, 14);
    assert!(!app.compact, "the designed minimum body still fits at this width");
    screen(&mut app, crate::app::COMPACT_WIDTH - 1, 14);
    assert!(app.compact, "and one column short of it, it does not");
}

#[test]
fn the_key_reference_pages_on_a_phone() {
    use crossterm::event::{KeyCode, KeyEvent};
    let mut app = demo_app();
    app.mode = Mode::Help;
    let first = screen(&mut app, 40, 14);
    assert!(first.contains("Panes"), "the reference opens at the top");
    assert!(!first.contains("General"), "and one screen holds a fraction of it");
    let (per, total) = (app.help_view, app.help_rows);
    assert!(per > 1 && total > per, "one screen holds a fraction of the list");
    assert!(first.contains(&format!("1-{}/{}", per, total)), "the title says how far along you are: {first}");

    // ⏎ walks it, and the last page wraps to the top rather than sitting stuck.
    let mut out = String::new();
    let mut pages = 1;
    while app.help_scroll + per < total {
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        out = screen(&mut app, 40, 14);
        pages += 1;
        assert!(pages < 40, "paging stopped making progress at {out}");
    }
    assert!(pages > 1, "the reference is more than a screenful deep");
    assert!(out.contains(&format!("-{total}/")), "the tail is shown, not skipped: {out}");
    app.handle_key(KeyEvent::from(KeyCode::Enter));
    out = screen(&mut app, 40, 14);
    assert!(out.contains("Panes  ("), "one more starts over: {out}");

    app.handle_key(KeyEvent::from(KeyCode::Char('k')));
    assert_eq!(app.help_scroll, 0, "k walks back from the top without a wrap");
}

#[test]
fn a_short_window_spends_its_rows_on_the_list() {
    // Wide enough for the panes side by side, but only nine rows tall: there
    // the header is a line, not a box, and the list gets the rows back.
    let mut app = demo_app();
    let out = screen(&mut app, 120, 9);
    assert!(!app.compact, "the panes still fit side by side");
    assert!(out.contains("Detail"), "both panes are drawn");
    assert!(out.contains("actui @you"), "the brand is still there");
    assert!(out.contains("Repository"));
    // Header takes one row instead of four, and six of the nine are pane.
    assert!(out.lines().next().unwrap().contains("actui"), "the header is row one");
    assert_eq!(out.lines().filter(|l| l.starts_with('│')).count(), 4);
}

#[test]
fn a_second_tap_opens_what_the_first_one_selected() {
    let mut app = demo_app();
    app.sync_layout(40, 14);
    screen(&mut app, 40, 14);
    app.table_state.select(None);
    screen(&mut app, 40, 14);

    // The runs table's first row of data, below its column header.
    let (x, y) = (5, 4);
    app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, y));
    app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), x, y));
    assert!(app.focus == Focus::Runs, "a tap on a row you weren't on selects it");

    app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, y));
    app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), x, y));
    assert!(app.focus == Focus::Jobs, "the same tap again opens it, as ⏎ would");
}

#[test]
fn on_a_phone_p_walks_to_the_repos_and_back() {
    use crossterm::event::{KeyCode, KeyEvent};
    let mut app = demo_app();
    app.sync_layout(40, 14);
    let press = |a: &mut App| a.handle_key(KeyEvent::from(KeyCode::Char('p')));

    // The list starts off screen there, so the first press has to open it.
    let out = screen(&mut app, 40, 14);
    assert!(!out.contains("All repos"));
    press(&mut app);
    let out = screen(&mut app, 40, 14);
    assert!(out.contains("All repos"), "the first press opens it: {out}");
    press(&mut app);
    let out = screen(&mut app, 40, 14);
    assert!(out.contains("Repository"), "and again comes back to the runs: {out}");
}

#[test]
fn p_reaches_the_repos_list_when_the_sidebar_won_t_fit() {
    use crossterm::event::{KeyCode, KeyEvent};
    let mut app = demo_app();
    app.repos.visible = false;
    let out = screen(&mut app, 80, 14);
    assert!(!out.contains("All repos"), "no room for a column beside the runs");
    app.handle_key(KeyEvent::from(KeyCode::Char('p')));
    let out = screen(&mut app, 80, 14);
    assert!(out.contains("All repos"), "so `p` shows it as a screen of its own");
    app.handle_key(KeyEvent::from(KeyCode::Char('j'))); // onto ★ org/api
    app.handle_key(KeyEvent::from(KeyCode::Char('l'))); // back to the runs it scopes
    let out = screen(&mut app, 80, 14);
    assert!(out.contains("1/1"), "⏎ lands on the runs of the repo picked: {out}");
}
