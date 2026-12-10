//! The log viewer: a job's raw output turned back into styled text, with step
//! groups that fold and search that highlights in place. The numbered lines the
//! jobs pane previews are drawn here too, from the same highlighting. Borrows
//! the palette accessors, `pane`, `scrollbar`, `center_scroll`, `truncate` and
//! `fmt_dur` from the parent `ui` module.

#[cfg(test)]
mod tests;

use super::*;
use crate::app::{App, Scrollable, is_error_line, log_content};
use ansi_to_tui::IntoText;
use ratatui::layout::{Alignment, Margin, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

/// One preview line: its number in the log, dim, then the highlighted text.
fn numbered_log_line(index: usize, line: &str) -> Line<'static> {
    let mut spans = vec![Span::styled(format!("{:>4} │ ", index + 1), Style::default().fg(dim()))];
    spans.extend(highlight_log(line).spans);
    Line::from(spans)
}

/// Build the job-log preview lines, returning them alongside the count of
/// error/fail lines found (0 → a clean log, so the caller keeps the plain
/// "Log Preview" title).
pub(super) fn get_error_preview_lines(
    log_text: &str,
    conclusion: Option<&str>,
) -> (Vec<Line<'static>>, usize) {
    let lines: Vec<&str> = log_text.lines().collect();
    let n = lines.len();
    let mut should_include = vec![false; n];
    let mut error_count = 0usize;

    for (idx, line) in lines.iter().enumerate() {
        if is_error_line(log_content(line)) {
            error_count += 1;
            // The error line, plus three lines of context either side.
            should_include[idx.saturating_sub(3)..(idx + 4).min(n)].fill(true);
        }
    }

    if error_count == 0 {
        if matches!(conclusion, Some("failure") | Some("timed_out")) {
            let start = n.saturating_sub(15);
            let mut preview = vec![Line::from(vec![Span::styled(
                "Nothing here looks like an error. Showing the end of the log:",
                Style::default().fg(dim()),
            )])];
            for (i, line) in lines.iter().enumerate().skip(start) {
                preview.push(numbered_log_line(i, line));
            }
            return (preview, 0);
        } else {
            return (
                vec![Line::from(vec![Span::styled(
                    "Nothing in the log looks like an error.",
                    Style::default().fg(dim()),
                )])],
                0,
            );
        }
    }

    let mut preview = Vec::new();
    let mut in_gap = false;

    for (i, keep) in should_include.iter().enumerate() {
        if *keep {
            if in_gap {
                preview.push(Line::from(vec![Span::styled("  ...", Style::default().fg(dim()))]));
                in_gap = false;
            }
            preview.push(numbered_log_line(i, lines[i]));
        } else if !preview.is_empty() {
            in_gap = true;
        }
    }

    (preview, error_count)
}

pub(super) fn draw_logs_pane(f: &mut Frame, app: &mut App, area: Rect) {
    let title = match &app.logs {
        Some(lv) => {
            format!("Logs · {}", truncate(&lv.title, area.width.saturating_sub(10) as usize))
        }
        None => return,
    };
    let inner = pane(f, area, &title, true);

    // Reserve the last row for a status indicator.
    let body = Rect { height: inner.height.saturating_sub(1), ..inner };
    app.hit.logs_h = body.height;
    let lv = app.logs.as_ref().unwrap();
    let height = body.height as usize;
    let shown = lv.visible.len();

    // Center the cursor in the viewport (pure function of cursor + sizes).
    let scroll = center_scroll(lv.cursor, height, shown);

    let text: Vec<Line> = lv
        .visible
        .iter()
        .enumerate()
        .skip(scroll)
        .take(height)
        .map(|(row, &src)| {
            if src == usize::MAX {
                let gutter = if row == lv.cursor {
                    Span::styled("▌", Style::default().fg(accent()))
                } else {
                    Span::raw(" ")
                };
                return Line::from(vec![
                    gutter,
                    Span::raw(" "),
                    Span::styled("  ...", Style::default().fg(dim())),
                ]);
            }
            let in_group = lv.line_group[src].is_some();
            let line = if lv.is_header[src] {
                // Step node: ▸/▾ arrow, name, line count + duration.
                let g = lv.line_group[src].unwrap();
                let collapsed = lv.groups[g].collapsed;
                let arrow = if collapsed { "▸" } else { "▾" };
                let name = log_content(&lv.lines[src]).strip_prefix("##[group]").unwrap_or("").to_string();
                let acc = Style::default().fg(accent()).add_modifier(Modifier::BOLD);
                let mut spans = vec![Span::styled(format!("{arrow} "), acc), Span::styled(name, acc)];
                let mut meta = String::new();
                if collapsed && lv.groups[g].body_count > 0 {
                    meta.push_str(&format!("  {} lines", lv.groups[g].body_count));
                }
                if let Some(secs) = lv.groups[g].secs {
                    meta.push_str(&format!("  {}", fmt_secs(secs)));
                }
                if !meta.is_empty() {
                    spans.push(Span::styled(meta, Style::default().fg(dim())));
                }
                Line::from(spans)
            } else if !lv.search.is_empty() && lv.is_match(src) {
                highlight_match(&lv.lines[src], &lv.search)
            } else {
                highlight_log(&lv.lines[src])
            };
            // Cursor gutter + tree connector for lines inside a step.
            let gutter = if row == lv.cursor {
                Span::styled("▌", Style::default().fg(accent()))
            } else {
                Span::raw(" ")
            };
            let mut spans = vec![gutter, Span::raw(" ")];
            if in_group && !lv.is_header[src] {
                spans.push(Span::styled("│ ", Style::default().fg(dim())));
            }
            spans.extend(line.spans);
            Line::from(spans)
        })
        .collect();
    // Horizontal scroll for lines wider than the pane (Left/Right adjust it).
    f.render_widget(Paragraph::new(text).scroll((0, lv.hscroll)), body);

    scrollbar(
        f,
        &mut app.panes,
        Scrollable::Logs,
        area.inner(Margin { vertical: 1, horizontal: 0 }),
        shown,
        height,
        scroll,
    );

    let by = Rect { x: inner.x, y: inner.y + inner.height - 1, width: inner.width, height: 1 };
    if lv.searching {
        // Live search prompt.
        let line = Line::from(vec![
            Span::styled(" /", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
            Span::raw(lv.search.clone()),
            Span::styled("▏", Style::default().fg(Color::Yellow)),
            Span::styled(
                format!("  {} matches  (Enter keep · Esc cancel)", lv.matches.len()),
                Style::default().fg(dim()),
            ),
        ]);
        f.render_widget(Paragraph::new(line), by);
    } else {
        let pos = if shown == 0 { 0 } else { lv.cursor + 1 };
        let search = if !lv.search.is_empty() {
            let m = lv.match_idx.map(|i| i + 1).unwrap_or(0);
            format!(" · match {m}/{} (n/N)", lv.matches.len())
        } else {
            String::new()
        };
        let folds = if lv.has_groups() && !lv.preview_only { " · ⏎ fold · e/f all" } else { "" };
        let preview_mode = if lv.preview_only { " [errors preview]" } else { "" };
        let hs = if lv.hscroll > 0 { format!(" · →{}", lv.hscroll) } else { String::new() };
        let bar = format!(" {pos}/{shown}{preview_mode} · j/k{folds} · p preview · / search{search} · s save{hs} · Esc close ");
        f.render_widget(
            Paragraph::new(Span::styled(bar, Style::default().fg(dim()))).alignment(Alignment::Right),
            by,
        );
    }
}

/// Render a matching log line with every occurrence of `query` highlighted.
fn highlight_match(raw: &str, query: &str) -> Line<'static> {
    let content = log_content(raw);
    // Byte offsets from the lowercased copy only line up when the text is ASCII.
    if !content.is_ascii() || content.contains('\x1b') {
        return highlight_log(raw);
    }
    let hay = content.to_ascii_lowercase();
    let needle = query.to_ascii_lowercase();
    let hit = Style::default().bg(Color::Yellow).fg(Color::Black).add_modifier(Modifier::BOLD);
    let mut spans = Vec::new();
    let mut start = 0;
    while let Some(rel) = hay[start..].find(&needle) {
        let at = start + rel;
        if at > start {
            spans.push(Span::raw(content[start..at].to_string()));
        }
        let end = at + needle.len();
        spans.push(Span::styled(content[at..end].to_string(), hit));
        start = end;
    }
    if start < content.len() {
        spans.push(Span::raw(content[start..].to_string()));
    }
    Line::from(spans)
}

/// Step duration: sub-second precision when short, else reuse `fmt_dur`.
fn fmt_secs(secs: f64) -> String {
    if secs < 10.0 {
        format!("{secs:.1}s")
    } else {
        fmt_dur(secs as i64)
    }
}

/// Colorize one raw log line: GitHub `##[…]` workflow markers, then any
/// embedded ANSI escape sequences the build tools emitted. `log_content`
/// strips the BOM, trailing CR/LF, and the ISO timestamp prefix.
fn highlight_log(raw: &str) -> Line<'static> {
    let content = log_content(raw);

    let marker = |prefix: &str, rest: &str, color: Color, bold: bool| {
        let mut style = Style::default().fg(color);
        if bold {
            style = style.add_modifier(Modifier::BOLD);
        }
        Line::from(Span::styled(format!("{prefix}{rest}"), style))
    };

    if let Some(rest) = content.strip_prefix("##[error]") {
        return marker("✗ ", rest, red(), true);
    }
    if let Some(rest) = content.strip_prefix("##[warning]") {
        return marker("▲ ", rest, Color::Yellow, true);
    }
    if let Some(rest) = content.strip_prefix("##[notice]") {
        return marker("● ", rest, Color::Cyan, false);
    }
    if let Some(rest) = content.strip_prefix("##[group]") {
        return marker("▸ ", rest, accent(), true);
    }
    if content.starts_with("##[endgroup]") {
        return Line::raw("");
    }
    if let Some(rest) = content.strip_prefix("##[command]") {
        return marker("$ ", rest, magenta(), false);
    }
    if let Some(rest) = content.strip_prefix("##[debug]") {
        return marker("", rest, dim(), false);
    }
    if let Some(rest) = content.strip_prefix("##[section]") {
        return marker("", rest, accent(), true);
    }

    // Render embedded ANSI (e.g. colored cargo/clippy/test output) faithfully.
    if content.contains('\x1b') {
        if let Ok(text) = content.into_text() {
            if let Some(first) = text.lines.into_iter().next() {
                return first;
            }
        }
    }
    Line::raw(content.to_string())
}
