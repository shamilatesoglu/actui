//! The drawing primitives and formatters the views share: the pane,
//! popup and centered frames, the selection style and the fade over rows still
//! being read, a list's scrollbar, `kv` label rows, truncation and width
//! measuring, the run status glyph, the spinner, the hint list, and the
//! duration, byte size, trigger event, age and repo-name formatting. `ui` pulls
//! these into its own namespace, so a view gets them from `use super::*` the
//! way it gets the palette.

use super::*;
use crate::app::{Bar, Panes, Scrollable};
use crate::github::RunState;
use chrono::{DateTime, Utc};
use ratatui::layout::{Constraint, Direction, Layout, Margin, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Scrollbar, ScrollbarOrientation, ScrollbarState};
use ratatui::Frame;

pub(super) const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// Repaint the text of list rows whose data is being read in the faded color,
/// until it's back. Done over what was drawn, so every span fades, whatever
/// its own color. The terminal's own faint style won't do: on a light
/// background some terminals draw it darker, not lighter. `fetching` holds one
/// flag per row, counted from the top of the list; `first` is the row drawn at
/// the top of `area`. The selected row keeps its contrast-checked text, even
/// while fetching: the faded color is meant for the normal background only.
pub(super) fn fade_rows(f: &mut Frame, area: Rect, first: usize, selected: Option<usize>, fetching: &[bool]) {
    let buf = f.buffer_mut();
    for (row, &fetching) in fetching.iter().enumerate().skip(first).take(area.height as usize) {
        if !fetching || Some(row) == selected {
            continue;
        }
        let y = area.y + (row - first) as u16;
        for x in area.x..area.right() {
            buf[(x, y)].set_fg(faded());
        }
    }
}

/// Row/list selection highlight: bright when focused, dim when not.
pub(super) fn select_style(focused: bool) -> Style {
    theme().selection_style(focused)
}

/// Paragraph lines don't apply their style over individual spans like a list
/// or table's highlight does. Patch both so colored metadata cannot defeat
/// the selection's foreground/background pair; retain e.g. search underlines.
pub(super) fn highlight_line(mut line: Line<'_>, style: Style) -> Line<'_> {
    line.style = line.style.patch(style);
    for span in &mut line.spans {
        span.style = span.style.patch(style);
    }
    line
}

/// A pane's title: a highlighted (inverted) tab when focused, plain dim when not.
pub(super) fn pane_title(title: &str, focused: bool) -> Span<'static> {
    if focused {
        Span::styled(
            format!(" {title} "),
            Style::default().fg(on_accent()).bg(accent()).add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled(format!(" {title} "), Style::default().fg(dim()).add_modifier(Modifier::BOLD))
    }
}

/// A bordered pane: rounded border (accent when focused, dim when not) with a
/// highlighted title tab. Returns the inner content Rect.
pub(super) fn pane(f: &mut Frame, area: Rect, title: &str, focused: bool) -> Rect {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(if focused { accent() } else { dim() }))
        .title(pane_title(title, focused));
    let inner = block.inner(area);
    f.render_widget(block, area);
    inner
}

/// A bordered popup window: rounded border + filled background so it stands out,
/// with a bold title. Returns the inner content Rect.
pub(super) fn popup(f: &mut Frame, area: Rect, title: &str, accent: Color) -> Rect {
    f.render_widget(Clear, area);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(accent))
        .style(Style::default().bg(popup_bg()))
        .title(Span::styled(format!(" {title} "), Style::default().fg(accent).add_modifier(Modifier::BOLD)));
    let inner = block.inner(area);
    f.render_widget(block, area);
    inner
}

pub(super) fn spans_width(spans: &[Span]) -> usize {
    spans.iter().map(|s| s.content.chars().count()).sum()
}

/// Draw a scrollbar for a list that has outgrown its pane, and record where it
/// landed so a press on it can drive the list. Nothing is drawn — and nothing
/// recorded — while everything fits.
pub(super) fn scrollbar(
    f: &mut Frame,
    panes: &mut Panes,
    target: Scrollable,
    area: Rect,
    len: usize,
    viewport: usize,
    position: usize,
) {
    if len <= viewport || area.height < 3 {
        return;
    }
    // The widget counts scroll positions, not rows: given the row count its
    // thumb stops short of the end of the track, and a drag can't reach the
    // bottom of the list.
    let mut state =
        ScrollbarState::new(len - viewport + 1).viewport_content_length(viewport).position(position);
    f.render_stateful_widget(Scrollbar::new(ScrollbarOrientation::VerticalRight), area, &mut state);
    panes.record_scrollbar(Bar { target, area, len, viewport, position });
}

pub(super) fn owned(hints: &[&str]) -> Vec<String> {
    hints.iter().map(|h| (*h).to_string()).collect()
}

/// Width the detail panes right-align their labels in.
pub(super) const LABEL_W: usize = 8;

pub(super) fn kv(k: &str, v: &str) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{k:>LABEL_W$}  "), Style::default().fg(dim())),
        Span::raw(v.to_string()),
    ])
}

/// `spin` is the current spinner frame, drawn for a run in progress.
pub(super) fn state_glyph(s: RunState, spin: &'static str) -> (&'static str, Color) {
    // Shapes carry the status even when selection replaces the foreground.
    match s {
        RunState::Running => (spin, Color::Yellow),
        RunState::Queued => ("○", Color::Cyan),
        RunState::Success => ("✓", Color::Green),
        RunState::Failure => ("✗", red()),
        RunState::Cancelled => ("◌", dim()),
        RunState::Skipped => ("–", dim()),
        RunState::Other => ("·", dim()),
    }
}

/// Scroll offset that centers `cursor` in a viewport of `height` rows over
/// `total` items, clamped so the final page never scrolls past the end.
pub(super) fn center_scroll(cursor: usize, height: usize, total: usize) -> usize {
    cursor.saturating_sub(height / 2).min(total.saturating_sub(height))
}

pub(super) fn fmt_dur(secs: i64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m{}s", secs / 60, secs % 60)
    } else {
        format!("{}h{}m", secs / 3600, (secs % 3600) / 60)
    }
}

pub(super) fn fmt_bytes(n: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * 1024;
    const GB: u64 = MB * 1024;
    match n {
        0..=999 => format!("{n} B"),
        _ if n < MB => format!("{:.0} KB", n as f64 / KB as f64),
        _ if n < GB => format!("{:.1} MB", n as f64 / MB as f64),
        _ => format!("{:.1} GB", n as f64 / GB as f64),
    }
}

/// Compact label for a run's trigger event (fits the narrow Event column).
pub(super) fn event_label(e: &str) -> String {
    match e {
        "push" => "push",
        "pull_request" | "pull_request_target" => "PR",
        "workflow_dispatch" => "manual",
        "schedule" => "cron",
        "release" => "release",
        "workflow_run" => "wf-run",
        "repository_dispatch" => "repo",
        "merge_group" => "merge",
        "deployment" | "deployment_status" => "deploy",
        other => return truncate(other, 8),
    }
    .to_string()
}

pub fn fmt_age(ts: DateTime<Utc>) -> String {
    let secs = (Utc::now() - ts).num_seconds().max(0);
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else if secs < 86400 {
        format!("{}h", secs / 3600)
    } else {
        format!("{}d", secs / 86400)
    }
}

pub(super) fn short_repo(full: &str) -> String {
    // Keep owner/name but cap length nicely.
    truncate(full, 24)
}

pub(super) fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let keep: String = s.chars().take(max.saturating_sub(1)).collect();
        format!("{keep}…")
    }
}

pub(super) fn centered(pct_x: u16, pct_y: u16, area: Rect) -> Rect {
    let v = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - pct_y) / 2),
            Constraint::Percentage(pct_y),
            Constraint::Percentage((100 - pct_y) / 2),
        ])
        .split(area);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - pct_x) / 2),
            Constraint::Percentage(pct_x),
            Constraint::Percentage((100 - pct_x) / 2),
        ])
        .split(v[1])[1]
        .inner(Margin::new(0, 0))
}
