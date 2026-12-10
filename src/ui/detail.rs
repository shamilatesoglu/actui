//! The run detail: the selected run's facts, its jobs under them, and the live
//! steps of the job the cursor is on. The log preview under the jobs is the
//! viewer's, so the lines it shows come from `logs`. Borrows the palette
//! accessors, `pane`, `pane_title`, `fade_rows`, `select_style`, `kv`,
//! `state_glyph`, `center_scroll`, `SPINNER` and `truncate` from the parent
//! `ui` module.

#[cfg(test)]
mod tests;

use super::*;
use super::logs::get_error_preview_lines;
use crate::app::{App, Fetch, Focus};
use crate::github::{Job, Run, RunState, RunTag, Step};
use chrono::{DateTime, Utc};
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, Paragraph, Wrap};
use ratatui::Frame;

pub(super) fn draw_detail(f: &mut Frame, app: &mut App, area: Rect) {
    let focused = app.focus == Focus::Jobs;
    let Some(run) = app.selected_run() else {
        let inner = pane(f, area, "Detail", focused);
        f.render_widget(
            Paragraph::new("Select a run to see details.").style(Style::default().fg(dim())),
            inner,
        );
        return;
    };
    // The screen is all title bar and run, so name the repo in the title.
    let title =
        if app.compact { format!("Detail · {}", run.repository.full_name) } else { "Detail".to_string() };
    let inner = pane(f, area, &title, focused);

    // The tag row earns its own line rather than crowding out the run info.
    let tag = app.selected_tag().cloned();
    let info_h = if app.compact {
        2
    } else if tag.is_some() {
        10
    } else {
        9
    };
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(info_h), Constraint::Min(3)])
        .split(inner);

    let (icon, color) = state_glyph(run.state(), SPINNER[app.spinner]);
    // Held-for-approval runs read as "queued"; call it out so `a` makes sense.
    // A dispatch we're still waiting on says so rather than claiming progress.
    let (label, label_color) = if run.is_pending() {
        ("dispatching", Color::Yellow)
    } else if run.needs_approval() {
        ("awaiting approval", Color::Yellow)
    } else {
        (state_label(run.state()), color)
    };
    let number = if run.is_pending() {
        format!("  {}", SPINNER[app.spinner])
    } else {
        format!("  #{}", run.run_number)
    };
    let mut first = vec![
        Span::styled(format!("{icon} "), Style::default().fg(color).add_modifier(Modifier::BOLD)),
        Span::styled(label, Style::default().fg(label_color).add_modifier(Modifier::BOLD)),
        Span::styled(number, Style::default().fg(dim())),
    ];
    if run.needs_approval() {
        first.push(Span::styled("  · press a", Style::default().fg(dim())));
    }
    if let (true, Some(t)) = (app.compact, &tag) {
        // No row left to spare for it, so the tag rides the state line.
        first.push(Span::styled(format!("  {}", t.label()), Style::default().fg(dim())));
    }
    let mut info = vec![Line::from(first)];
    if app.compact {
        // One dense line does the work of the seven label rows.
        info.push(run_summary(run, rows[0].width));
    } else {
        // Right under the state line: this is what the run produced, and up here it
        // survives a short pane instead of being the first row cut.
        if let Some(t) = &tag {
            info.push(tag_line(t, rows[0].width));
        }
        info.extend([
            kv("repo", &run.repository.full_name),
            kv("flow", run.workflow_name()),
            kv("title", run.title()),
            kv("branch", run.head_branch.as_deref().unwrap_or("-")),
            kv("event", &run.event),
            kv("actor", run.actor.as_ref().map(|a| a.login.as_str()).unwrap_or("-")),
            kv("started", &fmt_dt(run.run_started_at.unwrap_or(run.created_at))),
        ]);
    }
    info.truncate(rows[0].height as usize);
    // `trim: false`: these rows are right-aligned labels, and trimming would
    // strip the very padding that lines them up.
    f.render_widget(Paragraph::new(info).wrap(Wrap { trim: false }), rows[0]);

    draw_jobs(f, app, rows[1]);
}

/// What the run is, on the line where a phone has no room for label rows: the
/// same facts in the order they're read, cut to the pane rather than wrapped
/// over the jobs list.
fn run_summary(run: &Run, width: u16) -> Line<'static> {
    let dim = Style::default().fg(dim());
    let sep = || Span::styled(" · ", dim);
    let parts = vec![
        Span::styled(run.workflow_name().to_string(), Style::default().fg(text())),
        sep(),
        Span::styled(run.title().to_string(), Style::default().fg(text())),
        sep(),
        Span::styled(run.head_branch.as_deref().unwrap_or("-").to_string(), dim),
        sep(),
        Span::styled(run.event.clone(), dim),
        sep(),
        Span::styled(run.actor.as_ref().map_or("-".to_string(), |a| a.login.clone()), dim),
        sep(),
        Span::styled(fmt_dt(run.run_started_at.unwrap_or(run.created_at)), dim),
    ];
    if spans_width(&parts) > width as usize {
        let plain: String = parts.iter().map(|s| s.content.as_ref()).collect();
        return Line::from(Span::styled(truncate(&plain, width as usize), dim));
    }
    Line::from(parts)
}

fn draw_jobs(f: &mut Frame, app: &mut App, area: Rect) {
    let focused = app.focus == Focus::Jobs;
    // Divider rule between the run info and the jobs list within the Detail pane.
    let title = if focused { " Jobs · ⏎ logs " } else { " Jobs " };
    let block = Block::default()
        .borders(Borders::TOP)
        .border_style(Style::default().fg(if focused { accent() } else { dim() }))
        .title(pane_title(title.trim(), focused));
    let inner = block.inner(area);
    f.render_widget(block, area);
    app.hit.jobs = inner;

    if app.jobs.is_empty() {
        // Distinguish "the run truly has no jobs" from "still fetching".
        let loaded = app.jobs_run_id.is_some() && app.jobs_run_id == app.selected_run().map(|r| r.id);
        let msg = if loaded { "No jobs for this run." } else { "Loading jobs…" };
        f.render_widget(Paragraph::new(msg).style(Style::default().fg(dim())), inner);
        return;
    }

    let jobs_len = app.jobs.len();
    let runner = app.selected_job().map(runner_lines).unwrap_or_default();
    // Long label lists wrap, but never past three rows: the log preview
    // below matters more.
    let runner_h = wrapped_height(&runner, inner.width).min(3);
    // Jobs are the point of the screen once you're on it, so one pane at a time
    // lets the list have every row the run info leaves it.
    let tallest = if app.compact { 14 } else { 6 };
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(jobs_len.clamp(3, tallest) as u16),
            Constraint::Length(runner_h),
            Constraint::Min(3),
        ])
        .split(inner);

    let jobs_fetching = app.jobs_run_id.is_some_and(|id| app.is_fetching(&Fetch::Jobs(id)));
    let name_w = if app.compact { (inner.width as usize).saturating_sub(12).max(20) } else { 28 };
    let items: Vec<ListItem> = app
        .jobs
        .iter()
        .map(|j| {
            let (icon, color) = status_glyph(&j.status, j.conclusion.as_deref(), SPINNER[app.spinner]);
            ListItem::new(Line::from(vec![
                Span::styled(format!("{icon} "), Style::default().fg(color)),
                Span::raw(truncate(&j.name, name_w)),
                Span::styled(format!("  {}", job_dur(j)), Style::default().fg(dim())),
            ]))
        })
        .collect();
    let fetching: Vec<bool> =
        app.jobs.iter().map(|j| jobs_fetching || app.is_fetching(&Fetch::Logs(j.id))).collect();

    let list = List::new(items).highlight_style(select_style(focused)).highlight_symbol(if focused {
        "▌"
    } else {
        " "
    });
    f.render_stateful_widget(list, chunks[0], &mut app.jobs_state);
    fade_rows(f, chunks[0], app.jobs_state.offset(), app.jobs_state.selected(), &fetching);

    f.render_widget(Paragraph::new(runner).wrap(Wrap { trim: false }), chunks[1]);

    // Title + body track the selected job: a log with error-looking lines is
    // titled "Possible Errors · N" and lists every spot one appears. The count
    // is a guess from the text, so the title says so — `v` is the pane that
    // knows, off GitHub's own annotations.
    let mut title = " Log Preview ".to_string();
    let mut title_style = Style::default().fg(dim());
    let mut body: Vec<Line> = Vec::new();
    let mut body_msg: Option<&str> = None;

    if let Some(j) = app.selected_job() {
        if j.is_running() {
            body_msg = Some("Job is running (live steps are active).");
        } else if let Some(text) = app.logs_cache.get(&j.id) {
            let (lines, errors) = get_error_preview_lines(text, j.conclusion.as_deref());
            if errors > 0 {
                title = format!(" Possible Errors · {errors} ");
                title_style = Style::default().fg(soft_red()).add_modifier(Modifier::BOLD);
            }
            body = lines;
        } else {
            body_msg = Some("Loading preview…");
        }
    }

    let preview_block = Block::default()
        .borders(Borders::TOP)
        .border_style(Style::default().fg(dim()))
        .title(Span::styled(title, title_style));
    let preview_inner = preview_block.inner(chunks[2]);
    f.render_widget(preview_block, chunks[2]);

    if let Some(msg) = body_msg {
        f.render_widget(
            Paragraph::new(msg).style(Style::default().fg(dim())).wrap(Wrap { trim: true }),
            preview_inner,
        );
    } else {
        f.render_widget(Paragraph::new(body).wrap(Wrap { trim: true }), preview_inner);
    }
}

/// The runner a job ran on, its group and its labels. A queued job has no
/// runner yet, so it shows the labels it is waiting for one to match.
fn runner_lines(j: &Job) -> Vec<Line<'static>> {
    let r = &j.runner;
    let mut lines = Vec::new();
    if let Some(name) = &r.name {
        let mut spans = vec![
            Span::styled(format!("{:>LABEL_W$}  ", "runner"), Style::default().fg(dim())),
            Span::raw(name.clone()),
        ];
        if let Some(group) = &r.group {
            spans.push(Span::styled(format!(" · {group}"), Style::default().fg(dim())));
        }
        lines.push(Line::from(spans));
    } else if j.status == "queued" || j.status == "waiting" {
        lines.push(Line::from(vec![
            Span::styled(format!("{:>LABEL_W$}  ", "runner"), Style::default().fg(dim())),
            Span::styled("waiting for one with", Style::default().fg(Color::Yellow)),
        ]));
    }
    if !r.labels.is_empty() {
        lines.push(Line::from(vec![
            Span::styled(format!("{:>LABEL_W$}  ", "labels"), Style::default().fg(dim())),
            Span::raw(r.labels.join(", ")),
        ]));
    }
    lines
}

/// Rows `lines` take once wrapped to `width`.
fn wrapped_height(lines: &[Line], width: u16) -> u16 {
    let width = width.max(1) as usize;
    lines.iter().map(|l| l.width().max(1).div_ceil(width) as u16).sum()
}

/// Live step view for a running job (text logs aren't available yet).
pub(super) fn draw_steps_pane(f: &mut Frame, app: &App, area: Rect) {
    let Some(sv) = &app.steps_view else { return };
    let steps = app.steps_view_steps();
    let title = format!("Live steps · {}", truncate(&sv.job_name, area.width.saturating_sub(14) as usize));
    let inner = pane(f, area, &title, true);

    let body = Rect { height: inner.height.saturating_sub(1), ..inner };
    if steps.is_empty() {
        f.render_widget(
            Paragraph::new("Waiting for the job to start…").style(Style::default().fg(dim())),
            body,
        );
    } else {
        let height = body.height as usize;
        let scroll = center_scroll(sv.cursor, height, steps.len());
        let lines: Vec<Line> = steps
            .iter()
            .enumerate()
            .skip(scroll)
            .take(height)
            .map(|(i, s)| {
                let (icon, color) = status_glyph(&s.status, s.conclusion.as_deref(), SPINNER[app.spinner]);
                let running = s.status == "in_progress";
                let name_style =
                    if running { Style::default().add_modifier(Modifier::BOLD) } else { Style::default() };
                let gutter = if i == sv.cursor {
                    Span::styled("▌", Style::default().fg(accent()))
                } else {
                    Span::raw(" ")
                };
                Line::from(vec![
                    gutter,
                    Span::styled(format!(" {icon} "), Style::default().fg(color)),
                    Span::styled(s.name.clone(), name_style),
                    Span::styled(format!("  {}", step_dur(s)), Style::default().fg(dim())),
                ])
            })
            .collect();
        f.render_widget(Paragraph::new(lines), body);
    }

    let by = Rect { x: inner.x, y: inner.y + inner.height - 1, width: inner.width, height: 1 };
    let bar = " live · full logs load when the job finishes · j/k · c cancel run · Esc close ";
    f.render_widget(
        Paragraph::new(Span::styled(bar, Style::default().fg(dim()))).alignment(Alignment::Right),
        by,
    );
}

/// Status glyph shared by jobs and steps (both carry the same GitHub
/// `status` + `conclusion` model, so they render identically).
fn status_glyph(status: &str, conclusion: Option<&str>, spin: &'static str) -> (&'static str, Color) {
    match status {
        "in_progress" => (spin, Color::Yellow),
        "queued" | "waiting" | "pending" => ("○", Color::Cyan),
        "completed" => match conclusion {
            Some("success") => ("✓", Color::Green),
            Some("failure") | Some("timed_out") => ("✗", red()),
            Some("cancelled") => ("◌", dim()),
            Some("skipped") => ("–", dim()),
            _ => ("·", dim()),
        },
        _ => ("·", dim()),
    }
}

fn step_dur(s: &Step) -> String {
    match (s.started_at, s.completed_at) {
        (Some(a), Some(b)) => fmt_dur((b - a).num_seconds().max(0)),
        (Some(a), None) => format!("{}…", fmt_dur((Utc::now() - a).num_seconds().max(0))),
        _ => String::new(),
    }
}

/// What the run put on its commit: the tag, then — once a release is published
/// under it — the release's name. Kept to one line, since the rest of the pane
/// is one line per fact and a name long enough to wrap would push the run's own
/// details off a short pane.
fn tag_line(t: &RunTag, width: u16) -> Line<'static> {
    let mut spans = vec![
        Span::styled(format!("{:>LABEL_W$}  ", t.label()), Style::default().fg(dim())),
        Span::styled(
            t.name.clone(),
            // An unreleased tag is worth showing but isn't the headline.
            Style::default().fg(if t.released { accent() } else { dim() }).add_modifier(Modifier::BOLD),
        ),
    ];
    let mut used = LABEL_W + 2 + t.name.chars().count();
    if t.prerelease {
        spans.push(Span::styled("  pre", Style::default().fg(Color::Yellow)));
        used += 5;
    }
    // The name comes along only when enough of it fits to be worth reading.
    let room = (width as usize).saturating_sub(used + 2);
    if let Some(name) = t.title.as_deref().filter(|_| room >= 8) {
        spans.push(Span::styled(format!("  {}", truncate(name, room)), Style::default().fg(dim())));
    }
    Line::from(spans)
}

fn state_label(s: RunState) -> &'static str {
    match s {
        RunState::Running => "in progress",
        RunState::Queued => "queued",
        RunState::Success => "success",
        RunState::Failure => "failure",
        RunState::Cancelled => "cancelled",
        RunState::Skipped => "skipped",
        RunState::Other => "unknown",
    }
}

fn job_dur(j: &Job) -> String {
    match (j.started_at, j.completed_at) {
        (Some(s), Some(e)) => fmt_dur((e - s).num_seconds().max(0)),
        (Some(s), None) => format!("{}…", fmt_dur((Utc::now() - s).num_seconds().max(0))),
        _ => String::new(),
    }
}

fn fmt_dt(ts: DateTime<Utc>) -> String {
    ts.format("%Y-%m-%d %H:%M UTC").to_string()
}
