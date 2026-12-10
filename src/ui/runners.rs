//! The org self-hosted runners view, in place of the panes. Borrows the
//! palette accessors, `pane`, `pane_title`,
//! `scrollbar`, `select_style`, `kv` and `truncate` from the parent `ui` module.

use super::*;
use crate::app::{App, RunnerHome, RunnerRow, RunnerStatus, Scrollable};
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, Paragraph, Wrap};
use ratatui::Frame;

/// The org self-hosted runners view: a dedicated, full-width body pane with a
/// selectable list of runners grouped by org, and a tally on the last row.
pub(super) fn draw_runners_pane(f: &mut Frame, app: &mut App, area: Rect) {
    let inner = pane(f, area, "Self-hosted runners", true);
    let Some(rv) = &app.runners else {
        app.hit.runners_pane = inner;
        return;
    };

    // Reserve the last row for the status tally.
    let body = Rect { height: inner.height.saturating_sub(1), ..inner };

    if !rv.loaded {
        app.hit.runners_pane = body;
        f.render_widget(
            Paragraph::new("Reading runners from your orgs and watched repos…")
                .style(Style::default().fg(dim())),
            body,
        );
        return;
    }
    if rv.rows.is_empty() {
        app.hit.runners_pane = body;
        f.render_widget(
            Paragraph::new(
                "No self-hosted runners found in your orgs or watched repos.\n\nListing a \
                 repo's runners needs admin on it; repos that refuse are left out.",
            )
            .style(Style::default().fg(dim()))
            .wrap(Wrap { trim: true }),
            body,
        );
        return;
    }

    // With the detail pane open, split the body: list and the selected runner's
    // details side by side, or one above the other where there's no width for a
    // 23-column list and a 17-column detail.
    let detail_open = rv.detail_open && rv.selected_runner().is_some();
    let (list_area, detail_area) = if detail_open {
        let parts = Layout::default()
            .direction(if app.compact { Direction::Vertical } else { Direction::Horizontal })
            .constraints([Constraint::Percentage(42), Constraint::Percentage(58)])
            .split(body);
        (parts[0], Some(parts[1]))
    } else {
        (body, None)
    };
    app.hit.runners_pane = list_area;

    let items: Vec<ListItem> = rv.rows.iter().map(runner_row_item).collect();
    let list = List::new(items).highlight_style(select_style(true)).highlight_symbol("▌");
    let mut state = rv.state.clone();
    f.render_stateful_widget(list, list_area, &mut state);

    let (rows, offset) = (rv.rows.len(), state.offset());
    scrollbar(f, &mut app.panes, Scrollable::Runners, list_area, rows, list_area.height as usize, offset);

    if let Some(da) = detail_area {
        draw_runner_detail(f, rv, da);
    }

    let by = Rect { x: inner.x, y: inner.y + inner.height - 1, width: inner.width, height: 1 };
    let (online, offline, busy) = rv.totals();
    let mut tally =
        vec![Span::raw(" "), Span::styled(format!("{online} online  "), Style::default().fg(Color::Green))];
    if busy > 0 {
        tally.push(Span::styled(format!("{busy} busy  "), Style::default().fg(Color::Yellow)));
    }
    tally.push(Span::styled(format!("{offline} offline  "), Style::default().fg(dim())));
    tally.push(Span::styled(
        "· j/k move · ⏎ details · o open · r refresh · Esc back ",
        Style::default().fg(dim()),
    ));
    f.render_widget(Paragraph::new(Line::from(tally)).alignment(Alignment::Right), by);
}

/// Detail side pane for the selected runner: its identity, live status, OS, and
/// the full label set (which the list row truncates).
fn draw_runner_detail(f: &mut Frame, rv: &crate::app::RunnersView, area: Rect) {
    let block = Block::default()
        .borders(Borders::LEFT)
        .border_style(Style::default().fg(dim()))
        .title(pane_title("Runner", true));
    let inner = block.inner(area);
    f.render_widget(block, area);

    let Some(RunnerRow::Runner { name, status, os, labels, home }) = rv.selected_runner() else {
        return;
    };
    let (glyph, gcolor, state_text, scolor) = match status {
        RunnerStatus::Busy => ("●", Color::Yellow, "online · busy", Color::Yellow),
        RunnerStatus::Online => ("●", Color::Green, "online · idle", Color::Green),
        RunnerStatus::Offline => ("○", dim(), "offline", dim()),
    };
    let mut lines = vec![
        Line::from(vec![
            Span::styled(format!("{glyph} "), Style::default().fg(gcolor).add_modifier(Modifier::BOLD)),
            Span::styled(name.clone(), Style::default().add_modifier(Modifier::BOLD)),
        ]),
        Line::raw(""),
        match home {
            RunnerHome::Org(org) => kv("org", org),
            RunnerHome::Repo(repo) => kv("repo", repo),
        },
        Line::from(vec![
            Span::styled(format!("{:>LABEL_W$}  ", "status"), Style::default().fg(dim())),
            Span::styled(state_text, Style::default().fg(scolor)),
        ]),
        kv("os", if os.is_empty() { "-" } else { os }),
        Line::raw(""),
        Line::from(Span::styled(format!("  labels ({})", labels.len()), Style::default().fg(dim()))),
    ];
    if labels.is_empty() {
        lines.push(Line::from(Span::styled("  (none)", Style::default().fg(dim()))));
    } else {
        for l in labels {
            lines.push(Line::from(vec![
                Span::styled("  • ", Style::default().fg(accent())),
                Span::raw(l.clone()),
            ]));
        }
    }
    // Right-aligned labels again — trimming would undo the alignment.
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn runner_row_item(row: &RunnerRow) -> ListItem<'static> {
    match row {
        RunnerRow::Note(text) => {
            ListItem::new(Line::from(Span::styled(text.clone(), Style::default().fg(Color::Yellow))))
        }
        RunnerRow::Header { owner, detail, detail_err } => {
            let acc = Style::default().fg(accent()).add_modifier(Modifier::BOLD);
            let dc = if *detail_err { red() } else { dim() };
            ListItem::new(Line::from(vec![
                Span::styled("▸ ", acc),
                Span::styled(owner.clone(), acc),
                Span::styled(format!("  {}", truncate(detail, 60)), Style::default().fg(dc)),
            ]))
        }
        RunnerRow::RepoHeader(repo) => {
            // The owner is already on the header above.
            let name = repo.split_once('/').map_or(repo.as_str(), |(_, name)| name);
            ListItem::new(Line::from(vec![
                Span::styled("  ▹ ", Style::default().fg(dim())),
                Span::styled(name.to_string(), Style::default().fg(accent())),
            ]))
        }
        RunnerRow::Runner { name, status, os, labels, home } => {
            let (icon, color, label, label_c) = match status {
                RunnerStatus::Busy => ("●", Color::Yellow, "busy", Color::Yellow),
                RunnerStatus::Online => ("●", Color::Green, "idle", Color::Green),
                RunnerStatus::Offline => ("○", dim(), "offline", dim()),
            };
            // Repo runners sit one step further in, under their repo's row.
            let indent = match home {
                RunnerHome::Org(_) => "  ",
                RunnerHome::Repo(_) => "    ",
            };
            let mut spans = vec![
                Span::raw(indent),
                Span::styled(format!("{icon} "), Style::default().fg(color)),
                Span::raw(truncate(name, 28)),
                Span::styled(format!("  {label}"), Style::default().fg(label_c)),
            ];
            if !os.is_empty() {
                spans.push(Span::styled(format!("  {os}"), Style::default().fg(dim())));
            }
            if !labels.is_empty() {
                spans.push(Span::styled(format!("  [{}]", labels.join(", ")), Style::default().fg(dim())));
            }
            ListItem::new(Line::from(spans))
        }
    }
}
