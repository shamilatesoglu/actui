//! The runs list: a row per workflow run with its status glyph, in the columns
//! the pane has room for. Borrows the palette accessors, `pane`, `scrollbar`,
//! `fade_rows`, `select_style`, `state_glyph`, `SPINNER`, `truncate`,
//! `short_repo` and the run formatters from the parent `ui` module.

#[cfg(test)]
mod tests;

use super::*;
use crate::app::{App, Column, Focus, Scrollable};
use crate::github::{Run, RunState, RunTag};
use chrono::Utc;
use ratatui::layout::{Alignment, Constraint, Margin, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, Paragraph, Row, Table};
use ratatui::Frame;

pub(super) fn draw_table(f: &mut Frame, app: &mut App, area: Rect) {
    let focused = app.focus == Focus::Runs;
    // The scope (if any) and a position indicator, so long lists stay orientable.
    let scoped = app.repos.scope().map(short_repo);
    let scope = scoped.as_ref().map(|s| format!(" · {s}")).unwrap_or_default();
    let title = if app.view.is_empty() {
        format!("Runs{scope}")
    } else {
        let at = app.table_state.selected().map_or(0, |i| i + 1);
        format!("Runs{scope} {at}/{}", app.view.len())
    };
    let content = pane(f, area, &title, focused);
    app.hit.runs = content;

    if app.view.is_empty() {
        let msg = if app.loading {
            "Loading workflow runs…".to_string()
        } else if !app.search.is_empty() {
            "No runs match your search.".to_string()
        } else if let Some(repo) = &scoped {
            format!("No recent runs in {repo}.\nPress d to dispatch a workflow there.")
        } else {
            "No runs found for this filter.".to_string()
        };
        let p = Paragraph::new(msg).style(Style::default().fg(dim())).alignment(Alignment::Center);
        f.render_widget(p, content);
        return;
    }

    // Adaptive columns: drop the lower-value ones as the pane narrows so the
    // essentials (status, repo, workflow, age) are never pushed off-screen. A
    // repo scope makes the repository column redundant, and the rest of the
    // table gets the width it was taking.
    let scoped = scoped.is_some();
    let budget = content.width + if scoped { Column::Repo.default_width() } else { 0 };
    let wide = budget >= 100; // event + actor
    let medium = budget >= 72; // duration
    let branch = budget >= 55; // branch, once the essentials are covered
                               // The tag column earns its place only when there's width to spare and
                               // something on the list actually tagged — otherwise it's a blank stripe.
    let tagged = budget >= 66 && app.any_tag_shown();

    let mut shown = Vec::new();
    if !scoped {
        shown.push(Column::Repo);
    }
    shown.push(Column::Workflow);
    if tagged {
        shown.push(Column::Tag);
    }
    if branch {
        shown.push(Column::Branch);
    }
    if wide {
        shown.push(Column::Event);
        shown.push(Column::Actor);
    }
    if medium {
        shown.push(Column::Dur);
    }
    shown.push(Column::Age);

    // Each column is as wide as you dragged it (or its default), and the
    // leftover goes to one trailing spacer — so spare width shows up as a
    // margin on the right instead of a hole in the middle of a row.
    // LEAD, plus the gap before the trailing spacer column.
    let avail = content.width.saturating_sub(LEAD + 1);
    let drawn = app.panes.fit(&shown, avail);

    let mut head = vec![Cell::from("")];
    let mut widths = vec![Constraint::Length(2)];
    for (col, w) in shown.iter().zip(&drawn) {
        head.push(Cell::from(col.title()));
        widths.push(Constraint::Length(*w));
    }
    head.push(Cell::from(""));
    widths.push(Constraint::Min(0));
    let header = Row::new(head).style(Style::default().fg(accent()).add_modifier(Modifier::BOLD));

    let spin = SPINNER[app.spinner];
    // Collected (owned), so the table can render against the real
    // `table_state` — keeping its scroll offset is what lets mouse clicks
    // map back to rows.
    let rows: Vec<Row> = app
        .view
        .iter()
        .map(|&i| {
            let r = &app.runs[i];
            let (icon, color) = state_glyph(r.state(), spin);
            let mut cells = vec![Cell::from(Span::styled(icon, Style::default().fg(color)))];
            let tag = app.tag_of(r.id);
            cells.extend(shown.iter().zip(&drawn).map(|(col, w)| cell(r, tag, *col, *w as usize, spin)));
            cells.push(Cell::from("")); // the trailing spacer
            Row::new(cells)
        })
        .collect();

    // Where the columns landed, so a drag on the header finds its separator.
    let placed: Vec<(Column, u16)> = shown.iter().copied().zip(drawn).collect();
    app.panes.record_columns(content.x + LEAD, content.y, &placed);

    // Both panes show their selection; the unfocused one dims it (lazyactions).
    let hl = select_style(focused);
    let table = Table::new(rows, widths)
        .header(header)
        .row_highlight_style(hl)
        .highlight_symbol(if focused { "▌" } else { " " });

    f.render_stateful_widget(table, content, &mut app.table_state);
    let fetching: Vec<bool> = app.view.iter().map(|&i| app.run_fetching(&app.runs[i])).collect();
    // Below the header row.
    let rows = Rect { y: content.y + 1, height: content.height.saturating_sub(1), ..content };
    fade_rows(f, rows, app.table_state.offset(), app.table_state.selected(), &fetching);

    // Scroll position feedback once the list outgrows the viewport. Rendered
    // after the table so the offset reflects this frame.
    let viewport = content.height.saturating_sub(1) as usize; // header row
    scrollbar(
        f,
        &mut app.panes,
        Scrollable::Runs,
        area.inner(Margin { vertical: 1, horizontal: 0 }),
        app.view.len(),
        viewport,
        app.table_state.offset(),
    );
}

/// Total wall-clock of a run: live-ticking while active, final once done —
/// or a dash for a run so old GitHub no longer says when it finished.
fn run_dur(r: &Run) -> String {
    match r.state() {
        RunState::Running | RunState::Queued => {
            format!("{}…", fmt_dur((Utc::now() - r.started_at()).num_seconds().max(0)))
        }
        _ => r.duration_secs().map_or_else(|| "—".to_string(), fmt_dur),
    }
}

/// What the runs table spends before its first resizable column: the selection
/// marker, the status glyph, and the gap after it.
const LEAD: u16 = 4;

/// One table cell, cut to the width its column is actually drawn at.
fn cell(r: &Run, tag: Option<&RunTag>, col: Column, w: usize, spin: &str) -> Cell<'static> {
    let dimmed = Style::default().fg(dim());
    match col {
        Column::Repo => Cell::from(truncate(&r.repository.full_name, w)),
        // The workflow's name, with its run number kept dim and always visible.
        // A run GitHub hasn't numbered yet spins there instead: #0 would be a
        // number that doesn't exist.
        Column::Workflow => {
            let number = if r.is_pending() { format!("  {spin}") } else { format!("  #{}", r.run_number) };
            Cell::from(Line::from(vec![
                Span::raw(truncate(r.workflow_name(), w.saturating_sub(number.chars().count()))),
                Span::styled(number, dimmed),
            ]))
        }
        // Blank where a run tagged nothing — the column is only on screen
        // because something on the list did. A released tag is the one worth
        // spotting from across the table, so only that one gets the accent.
        Column::Tag => match tag {
            Some(t) if t.released => Cell::from(truncate(&t.name, w))
                .style(Style::default().fg(accent()).add_modifier(Modifier::BOLD)),
            Some(t) => Cell::from(truncate(&t.name, w)).style(dimmed),
            None => Cell::from(""),
        },
        Column::Branch => Cell::from(truncate(r.head_branch.as_deref().unwrap_or("-"), w)),
        Column::Event => Cell::from(truncate(&event_label(&r.event), w)),
        Column::Actor => Cell::from(truncate(r.actor.as_ref().map(|a| a.login.as_str()).unwrap_or("-"), w)),
        Column::Dur => Cell::from(run_dur(r)).style(dimmed),
        Column::Age => Cell::from(fmt_age(r.last_activity())).style(dimmed),
    }
}
