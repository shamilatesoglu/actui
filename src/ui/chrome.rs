//! The chrome around the views: the header with the brand, the run counts and
//! what the API is doing, the tabs row that filters the list and switches
//! screen, and the key hints in the footer. Borrows the palette accessors,
//! `SPINNER`, `owned`, `spans_width` and `fmt_age` from the parent `ui` module.

#[cfg(test)]
mod tests;

use super::*;
use crate::app::{App, Filter, Focus, Mode};
use crate::github::RunState;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph, Tabs};
use ratatui::Frame;

pub(super) fn draw_header(f: &mut Frame, app: &App, area: Rect) {
    if app.slim() {
        return draw_header_compact(f, app, area);
    }
    let (running, queued, failed, success) = app.counts();
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(accent()));
    let inner = block.inner(area);
    f.render_widget(block, area);

    let spin = if app.loading { format!(" {} ", SPINNER[app.spinner]) } else { "   ".into() };

    let line1 = Line::from(vec![
        Span::styled("  actui ", Style::default().fg(accent()).add_modifier(Modifier::BOLD)),
        Span::styled(format!("@{}  ", app.user), Style::default().fg(dim())),
        Span::styled(spin, Style::default().fg(Color::Yellow)),
        chip(SPINNER[app.spinner], running, Color::Yellow),
        chip("○", queued, Color::Cyan),
        chip("●", failed, red()),
        chip("●", success, Color::Green),
        Span::styled(format!("  {} runs", app.runs.len()), Style::default().fg(dim())),
    ]);

    let status = Line::from(status_spans(app, false)).alignment(Alignment::Right);
    let crumbs = Line::from(breadcrumb(app));

    let split = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Length(1)])
        .split(inner);
    f.render_widget(Paragraph::new(line1), split[0]);
    // Breadcrumb (left) and status (right) share the second header row.
    f.render_widget(Paragraph::new(crumbs), split[1]);
    f.render_widget(Paragraph::new(status), split[1]);
}

fn chip(icon: &str, n: usize, color: Color) -> Span<'static> {
    Span::styled(format!(" {icon} {n} "), Style::default().fg(color).add_modifier(Modifier::BOLD))
}

/// A count in the one-line header: the state's glyph and the number, no box.
fn mini(icon: &str, n: usize, color: Color) -> Span<'static> {
    Span::styled(format!("{icon}{n} "), Style::default().fg(color).add_modifier(Modifier::BOLD))
}

/// Everything the four header rows say, in one line, in the order a narrow
/// screen should give them up. The pane titles carry the breadcrumb, so it
/// isn't repeated here.
fn draw_header_compact(f: &mut Frame, app: &App, area: Rect) {
    let (running, queued, failed, success) = app.counts();
    let spin = if app.loading { SPINNER[app.spinner] } else { "  " };
    let mut parts = vec![
        Span::styled(" actui ", Style::default().fg(accent()).add_modifier(Modifier::BOLD)),
        Span::styled(format!("@{}  ", app.user), Style::default().fg(dim())),
        Span::styled(format!("{spin} "), Style::default().fg(Color::Yellow)),
        mini(Filter::Running.glyph(), running, Color::Yellow),
        mini(Filter::Queued.glyph(), queued, Color::Cyan),
        mini(Filter::Failed.glyph(), failed, red()),
        mini(Filter::Success.glyph(), success, Color::Green),
    ];
    parts.extend(status_spans(app, true));
    // Cut from the tail: losing "updated 12s" beats losing the failure count.
    let mut width = spans_width(&parts);
    while width > area.width as usize && parts.len() > 1 {
        width -= parts.pop().map_or(0, |s| s.content.chars().count());
    }
    f.render_widget(Paragraph::new(Line::from(parts)), area);
}

/// The status the header carries, most urgent first: what the API is doing, what
/// failed to load, how stale the screen is. `slim` is the wording a phone's one
/// line has room for; the wide form reads better in a window.
fn status_spans(app: &App, slim: bool) -> Vec<Span<'static>> {
    let pad = if slim { " " } else { "  " };
    let mut out = Vec::new();
    if let Some(secs) = app.paused_secs {
        out.push(Span::styled(
            format!("{pad}rate-limited{}{secs}s ", if slim { " " } else { " · resuming in " }),
            Style::default().fg(red()).add_modifier(Modifier::BOLD),
        ));
    } else if app.loading && app.repos_total > 0 {
        out.push(Span::styled(
            format!(
                "{pad}scanning {}/{}{} ",
                app.repos_done,
                app.repos_total,
                if slim { "" } else { " repos" }
            ),
            Style::default().fg(Color::Yellow),
        ));
    }
    if !app.errors.is_empty() {
        out.push(Span::styled(
            format!(" ⚠ {}{} ", app.errors.len(), if slim { "" } else { " (E)" }),
            Style::default().fg(red()).add_modifier(Modifier::BOLD),
        ));
    }
    if let Some(rl) = &app.rate {
        let c = if rl.remaining < 200 { red() } else { dim() };
        let pct =
            if rl.limit > 0 { (rl.remaining as f64 / rl.limit as f64 * 100.0).round() as u32 } else { 0 };
        out.push(Span::styled(format!(" api {pct}% "), Style::default().fg(c)));
    }
    if let Some(ts) = app.last_refresh {
        out.push(Span::styled(format!(" updated {} ", fmt_age(ts)), Style::default().fg(dim())));
    }
    out
}

/// `Runs › Jobs › Logs` with the current depth highlighted.
fn breadcrumb(app: &App) -> Vec<Span<'static>> {
    let logs = app.mode == Mode::Logs;
    let at_jobs = !logs && app.focus == Focus::Jobs;
    let at_runs = !logs && app.focus == Focus::Runs;
    let at_repos = !logs && app.focus == Focus::Repos;
    let crumb = |label: &'static str, active: bool, reached: bool| {
        let style = if active {
            Style::default().fg(accent()).add_modifier(Modifier::BOLD)
        } else if reached {
            Style::default().fg(text())
        } else {
            Style::default().fg(dim())
        };
        Span::styled(label, style)
    };
    let sep = || Span::styled(" › ", Style::default().fg(dim()));
    let mut out = vec![Span::raw("  ")];
    if app.repos_on_screen() {
        out.push(crumb("Repos", at_repos, true));
        out.push(sep());
    }
    out.extend([
        crumb("Runs", at_runs, true),
        sep(),
        crumb("Jobs", at_jobs, at_jobs || logs),
        sep(),
        crumb("Logs", logs, logs),
    ]);
    out
}

/// The tabs row: which runs you're filtering to on the left, and which screen
/// you're on over on the right.
pub(super) fn draw_tabs(f: &mut Frame, app: &mut App, area: Rect) {
    let elsewhere = matches!(app.mode, Mode::Runners | Mode::Timing) || app.shows_prs();
    let titles: Vec<Line> = Filter::ALL
        .iter()
        .map(|filt| Line::from(if app.compact { filt.compact_title() } else { filt.tab_title() }))
        .collect();
    let sel = Filter::ALL.iter().position(|x| *x == app.filter).unwrap_or(0);
    // The filter belongs to the runs list, so it stops shouting while another
    // screen is up.
    let selected = if elsewhere {
        Style::default().fg(dim()).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(on_accent()).bg(accent()).add_modifier(Modifier::BOLD)
    };
    let tabs = Tabs::new(titles)
        .select(sel)
        .style(Style::default().fg(dim()))
        .highlight_style(selected)
        // No padding: the click mapping counts only the titles' own widths.
        .padding("", "")
        .divider("");
    f.render_widget(tabs, area);

    // The screens pack in from the right, and only while they still clear the
    // filter labels — half a switcher written over "Success" helps nobody.
    let floor = area.x
        + Filter::ALL
            .iter()
            .map(|filt| if app.compact { filt.compact_width() } else { filt.tab_width() })
            .sum::<u16>();
    // On a phone the switcher is a glyph: four columns each, and `?` says what
    // they are and which key does the same.
    let waiting = app.prs.list.waiting();
    let (runners_label, timing_label, prs_label) = if app.compact {
        (
            " ⚙ ".to_string(),
            " ◷ ".to_string(),
            if waiting > 0 { format!(" ⇄{waiting} ") } else { " ⇄ ".to_string() },
        )
    } else {
        (
            " ⚙ Runners  s ".to_string(),
            " ◷ Duration  w ".to_string(),
            if waiting == 0 { " ⇄ PRs  P ".to_string() } else { format!(" ⇄ PRs {waiting}  P ") },
        )
    };
    let mut right = area.right();
    app.hit.runners_tab = screen_tab(f, &mut right, floor, area, &runners_label, app.mode == Mode::Runners);
    app.hit.timing_tab = screen_tab(f, &mut right, floor, area, &timing_label, app.mode == Mode::Timing);
    app.hit.prs_tab = screen_tab(f, &mut right, floor, area, &prs_label, app.shows_prs());
}

/// Draw one screen switcher ending at `right`, moving `right` left past it.
/// Hands back where it landed (empty when there wasn't room) so clicks resolve.
fn screen_tab(f: &mut Frame, right: &mut u16, floor: u16, area: Rect, label: &str, active: bool) -> Rect {
    let width = label.chars().count() as u16;
    if right.saturating_sub(width) < floor {
        return Rect::default();
    }
    let at = Rect { x: *right - width, width, ..area };
    *right = at.x;
    let style = if active {
        Style::default().fg(on_accent()).bg(accent()).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(dim())
    };
    f.render_widget(Paragraph::new(Span::styled(label.to_string(), style)), at);
    at
}

pub(super) fn draw_footer(f: &mut Frame, app: &App, area: Rect) {
    // The runs search prompt always wins while you're typing in it.
    if app.mode == Mode::Search {
        let line = Line::from(vec![
            Span::styled(" /", Style::default().fg(accent()).add_modifier(Modifier::BOLD)),
            Span::raw(app.search.clone()),
            Span::styled("▏", Style::default().fg(accent())),
            Span::styled("  (Esc clear · Enter keep)", Style::default().fg(dim())),
        ]);
        f.render_widget(Paragraph::new(line), area);
        return;
    }
    // A transient status notice (cancel/dispatch/error/etc.), if not yet expired.
    if let Some((msg, is_err)) = app.status() {
        let style = if is_err {
            Style::default().fg(red()).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Green)
        };
        f.render_widget(Paragraph::new(Span::styled(format!(" {msg}"), style)), area);
        return;
    }
    // Hints in priority order, and the ones to keep whatever the width.
    let (mut hints, keep): (Vec<String>, Vec<&str>) = if app.mode == Mode::Runners {
        (
            owned(&["org self-hosted runners", "j/k move", "⏎ details", "o open on GitHub", "r refresh"]),
            vec!["Esc back"],
        )
    } else if app.shows_prs() {
        (
            if let Some(view) = &app.prs.open {
                prs::open_pr_hints(view, app.prs.review_of(&view.pr))
            } else {
                owned(&["pull requests", "j/k move", "⏎ open", "o open on GitHub", "r refresh"])
            },
            vec!["Esc back"],
        )
    } else if app.mode == Mode::Timing {
        (
            owned(&[
                "successful run durations",
                "h/l move",
                "⏎ go to run",
                "o open on GitHub",
                "[ ] workflow",
                "r refresh",
            ]),
            vec!["Esc back"],
        )
    } else if app.steps_pane_open() {
        (owned(&["live steps", "updates automatically", "⏎ try logs", "j/k move"]), vec!["Esc close"])
    } else if app.mode == Mode::Logs {
        let errors = if app.logs.as_ref().is_some_and(|lv| lv.preview_only) { " [errors]" } else { "" };
        (
            vec![
                "j/k move".into(),
                if app.compact { "h/l scroll".into() } else { "←/→ scroll".into() },
                "⏎ fold".into(),
                "e/f all".into(),
                format!("p preview{errors}"),
                "/ search".into(),
                "n/N".into(),
                "s save".into(),
            ],
            vec!["Esc close"],
        )
    } else {
        match app.focus {
            Focus::Runs => {
                let mut hints = if app.compact {
                    // A phone's tab row is glyphs, so the screens it hides are the
                    // first hints, and `⏎` has no `l` to share it with here.
                    owned(&["⏎ jobs", "p repos", "/ search", "s runners", "P PRs", "w durations"])
                } else {
                    owned(&["j/k move", "⏎/l jobs", "/ search", "o open", "d dispatch"])
                };
                // Only advertise `a approve` when the selected run is actually held.
                if app.selected_run().is_some_and(|r| r.needs_approval()) {
                    hints.push("a approve".into());
                }
                // Offer `v failures` once the selected run has failed.
                if app.selected_run().is_some_and(|r| r.state() == RunState::Failure) {
                    hints.push("v failures".into());
                }
                // And `t` only once the run has actually tagged something —
                // named for what it opens.
                if let Some(t) = app.selected_tag() {
                    hints.push(format!("t {}", t.label()));
                }
                hints.extend(owned(&[
                    "c cancel",
                    "x/X rerun",
                    "A artifacts",
                    "s runners",
                    "P PRs",
                    "w durations",
                    "p repos",
                ]));
                let mut keep = vec!["? help", "q quit"];
                if app.prs.jump.is_some() {
                    keep.insert(0, "Esc back to PR");
                }
                (hints, keep)
            }
            Focus::Jobs => (
                owned(&[
                    "j/k job",
                    "⏎/l logs",
                    "R rerun job",
                    "v failures",
                    "A artifacts",
                    "s runners",
                    if app.compact { "⌫ back" } else { "←/Esc back" },
                    "o open",
                ]),
                vec!["? help", "q quit"],
            ),
            Focus::Repos => (
                owned(&[
                    "j/k repo",
                    if app.compact { "⏎ runs" } else { "⏎/→ runs" },
                    "d dispatch here",
                    "< > resize",
                    "= reset",
                    if app.compact { "⌫ all repos" } else { "Esc all repos" },
                    "p hide",
                ]),
                vec!["? help", "q quit"],
            ),
        }
    };
    // A kept search filter stays visible (and dismissable) while it's active.
    if app.mode != Mode::Logs && !app.search.is_empty() {
        hints.insert(0, format!("/{} · Esc clear", app.search));
    }
    let line = hint_line(&hints, &keep, area.width as usize);
    f.render_widget(Paragraph::new(Span::styled(line, Style::default().fg(dim()))), area);
}

/// Fit as many hints as the footer has room for, most important first, so a
/// narrow terminal drops the ones it can't hold instead of cutting a key in
/// half. `keep` always makes it: those are how you find everything else.
fn hint_line(hints: &[String], keep: &[&str], width: usize) -> String {
    const SEP: &str = " · ";
    let tail = keep.join(SEP);
    // A leading space, and the separator before the tail.
    let room = width.saturating_sub(tail.chars().count() + if tail.is_empty() { 1 } else { 4 });

    let mut line = String::new();
    for hint in hints {
        let sep = if line.is_empty() { 0 } else { SEP.chars().count() };
        if line.chars().count() + sep + hint.chars().count() > room {
            break;
        }
        if !line.is_empty() {
            line.push_str(SEP);
        }
        line.push_str(hint);
    }
    if !tail.is_empty() {
        if !line.is_empty() {
            line.push_str(SEP);
        }
        line.push_str(&tail);
    }
    format!(" {line}")
}
