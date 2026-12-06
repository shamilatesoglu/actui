//! Rendering for the modal overlays that float above the persistent two-pane
//! layout: the dispatch form, confirm prompt, artifacts browser, deployment
//! review picker, branch/tag picker, load-errors list, and help. They borrow
//! the palette accessors and `popup`/`centered` primitives from the parent
//! `ui` module.

use super::*;
use crate::app::{AnnLevel, App, DispatchStage, HelpPage, RefKind};
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, List, ListItem, Paragraph, Wrap};
use ratatui::Frame;

pub(super) fn draw_artifacts(f: &mut Frame, app: &App) {
    let Some(av) = &app.artifacts else { return };
    let area = overlay_area(f, app.compact, 60, 60);
    let inner = popup(f, area, &format!("Artifacts · {}", av.repo), accent());

    if !av.loaded {
        f.render_widget(
            Paragraph::new("Loading artifacts…").style(Style::default().fg(dim())),
            inner,
        );
        return;
    }
    if av.items.is_empty() {
        f.render_widget(
            Paragraph::new("No artifacts for this run.").style(Style::default().fg(dim())),
            inner,
        );
        return;
    }

    let items: Vec<ListItem> = av
        .items
        .iter()
        .map(|a| {
            let (note, c) = if a.expired {
                (" (expired)".to_string(), red())
            } else {
                (format!("  {}", fmt_bytes(a.size_in_bytes)), dim())
            };
            ListItem::new(Line::from(vec![
                Span::raw(a.name.clone()),
                Span::styled(note, Style::default().fg(c)),
            ]))
        })
        .collect();
    let list = List::new(items)
        .highlight_style(select_style(true))
        .highlight_symbol("▌")
        .block(Block::default().title(Span::styled(
            " ⏎ download (.zip) · j/k move · Esc close ",
            Style::default().fg(dim()),
        )));
    let mut state = av.state.clone();
    f.render_stateful_widget(list, inner, &mut state);
}

pub(super) fn draw_approval(f: &mut Frame, app: &App) {
    let Some(av) = &app.approval else { return };
    let area = overlay_area(f, app.compact, 64, 60);
    let inner = popup(f, area, &format!("Review deployment · {}", av.repo), Color::Yellow);

    if !av.loaded {
        f.render_widget(
            Paragraph::new("Loading pending deployments…").style(Style::default().fg(dim())),
            inner,
        );
        return;
    }

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(3), Constraint::Length(1), Constraint::Length(1)])
        .split(inner);

    let items: Vec<ListItem> = av
        .items
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let approvable = p.current_user_can_approve;
            let checked = av.selected.contains(&i);
            let (mark, mark_c) = if !approvable {
                ("[-]", dim())
            } else if checked {
                ("[x]", Color::Green)
            } else {
                ("[ ]", dim())
            };
            let mut spans = vec![
                Span::styled(format!("{mark} "), Style::default().fg(mark_c)),
                Span::raw(p.environment.name.clone()),
            ];
            if !approvable {
                spans.push(Span::styled("  — no review access", Style::default().fg(red())));
            }
            ListItem::new(Line::from(spans))
        })
        .collect();
    let list = List::new(items)
        .highlight_style(select_style(true))
        .highlight_symbol("▌");
    let mut state = av.state.clone();
    f.render_stateful_widget(list, rows[0], &mut state);

    // Comment line (editable with `c`).
    let comment = if av.comment.is_empty() && !av.editing_comment {
        Line::from(Span::styled(" comment: (press c to add)", Style::default().fg(dim())))
    } else {
        let mut s = vec![
            Span::styled(" comment: ", Style::default().fg(dim())),
            Span::raw(av.comment.clone()),
        ];
        if av.editing_comment {
            s.push(Span::styled("▏", Style::default().fg(Color::Yellow)));
        }
        Line::from(s)
    };
    f.render_widget(Paragraph::new(comment), rows[1]);

    let hint = if av.editing_comment {
        " typing comment… · Enter/Esc done "
    } else {
        " Space toggle · ⏎/y approve · x reject · c comment · Esc cancel "
    };
    f.render_widget(
        Paragraph::new(Span::styled(hint, Style::default().fg(dim()))).alignment(Alignment::Right),
        rows[2],
    );
}

pub(super) fn draw_annotations(f: &mut Frame, app: &App) {
    let Some(av) = &app.annotations else { return };
    let area = overlay_area(f, app.compact, 72, 70);
    let inner = popup(f, area, &format!("Failures · {}", av.repo), red());

    if !av.loaded {
        f.render_widget(
            Paragraph::new("Scanning jobs for annotations…").style(Style::default().fg(dim())),
            inner,
        );
        return;
    }
    if av.items.is_empty() {
        f.render_widget(
            Paragraph::new(
                "No annotations — GitHub surfaced no file-level errors or warnings for these \
                 jobs.\n\nClose with Esc, then press L to read the full logs instead.",
            )
            .style(Style::default().fg(dim()))
            .wrap(Wrap { trim: true }),
            inner,
        );
        return;
    }

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(3), Constraint::Length(1)])
        .split(inner);

    let multi_job = av.multi_job();
    let avail = rows[0].width.saturating_sub(6) as usize; // border + gutter + indent
    let items: Vec<ListItem> = av
        .items
        .iter()
        .map(|it| {
            let (icon, color) = ann_glyph(it.level);
            // Row 1: ✗ path:line   (dim job tag when more than one job is shown).
            let mut head = vec![Span::styled(
                format!("{icon} "),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            )];
            if it.path.is_empty() {
                head.push(Span::styled("(no file)", Style::default().fg(dim())));
            } else {
                head.push(Span::styled(it.location(), Style::default().fg(color)));
            }
            if let Some(t) = &it.title {
                head.push(Span::styled(format!("  {t}"), Style::default().fg(dim())));
            }
            if multi_job {
                head.push(Span::styled(
                    format!("   {}", truncate(&it.job_name, 24)),
                    Style::default().fg(dim()),
                ));
            }
            let mut lines = vec![Line::from(head)];
            // Row 2: the message's first line, indented under the file.
            let msg = it.summary();
            if !msg.is_empty() {
                lines.push(Line::from(Span::raw(format!("    {}", truncate(msg, avail)))));
            }
            ListItem::new(lines)
        })
        .collect();

    let list = List::new(items)
        .highlight_style(select_style(true))
        .highlight_symbol("▌");
    let mut state = av.state.clone();
    f.render_stateful_widget(list, rows[0], &mut state);

    let (fails, warns, notes) = av.counts();
    let mut tally = vec![Span::raw(" ")];
    if fails > 0 {
        tally.push(Span::styled(format!("{fails} failures  "), Style::default().fg(red())));
    }
    if warns > 0 {
        tally.push(Span::styled(format!("{warns} warnings  "), Style::default().fg(Color::Yellow)));
    }
    if notes > 0 {
        tally.push(Span::styled(format!("{notes} notices  "), Style::default().fg(Color::Cyan)));
    }
    tally.push(Span::styled(
        "· ⏎ jump to log · o open · j/k · Esc close ",
        Style::default().fg(dim()),
    ));
    f.render_widget(Paragraph::new(Line::from(tally)).alignment(Alignment::Right), rows[1]);
}

fn ann_glyph(level: AnnLevel) -> (&'static str, Color) {
    match level {
        AnnLevel::Failure => ("✗", red()),
        AnnLevel::Warning => ("▲", Color::Yellow),
        AnnLevel::Notice => ("●", Color::Cyan),
    }
}

pub(super) fn draw_ref_picker(f: &mut Frame, app: &App) {
    let Some(rp) = &app.ref_picker else { return };
    let area = overlay_area(f, app.compact, 50, 70);
    let inner = popup(f, area, &format!("Pick ref · {}", rp.repo), accent());

    if !rp.loaded {
        f.render_widget(
            Paragraph::new("Loading branches & tags…").style(Style::default().fg(dim())),
            inner,
        );
        return;
    }

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(3), Constraint::Length(1)])
        .split(inner);

    // Filter prompt.
    let filt = Line::from(vec![
        Span::styled(" /", Style::default().fg(accent()).add_modifier(Modifier::BOLD)),
        Span::raw(rp.filter.clone()),
        Span::styled("▏", Style::default().fg(accent())),
        Span::styled(
            format!("  {} match{}", rp.view.len(), if rp.view.len() == 1 { "" } else { "es" }),
            Style::default().fg(dim()),
        ),
    ]);
    f.render_widget(Paragraph::new(filt), rows[0]);

    let items: Vec<ListItem> = rp
        .view
        .iter()
        .filter_map(|&i| rp.items.get(i))
        .map(|r| {
            let (tag, c) = match r.kind {
                RefKind::Branch => ("br ", accent()),
                RefKind::Tag => ("tag", magenta()),
            };
            ListItem::new(Line::from(vec![
                Span::styled(format!("{tag} "), Style::default().fg(c)),
                Span::raw(r.name.clone()),
            ]))
        })
        .collect();
    let list = List::new(items)
        .highlight_style(select_style(true))
        .highlight_symbol("▌");
    let mut state = rp.state.clone();
    f.render_stateful_widget(list, rows[1], &mut state);

    f.render_widget(
        Paragraph::new(Span::styled(
            " type to filter · ↑/↓ move · ⏎ select · Esc cancel ",
            Style::default().fg(dim()),
        ))
        .alignment(Alignment::Right),
        rows[2],
    );
}

pub(super) fn draw_errors(f: &mut Frame, app: &App) {
    let area = overlay_area(f, app.compact, 70, 60);
    let inner = popup(f, area, &format!("Load errors ({})", app.errors.len()), red());
    let lines: Vec<Line> = app
        .errors
        .iter()
        .map(|e| Line::from(Span::raw(format!(" • {e}"))))
        .collect();
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
}

/// One block of the key reference: a heading and its `key — what it does` rows.
pub(super) type Section = (&'static str, Vec<(&'static str, &'static str)>);

/// The keys every screen answers, in the order both help layouts read them:
/// five blocks down the left column and the rest down the right on a desktop,
/// one readable row at a time on a phone.
fn key_sections() -> Vec<Section> {
    vec![
        (
            "Panes  (Repos ⟷ Runs ⟷ Jobs)",
            vec![
                ("Tab / S-Tab", "focus the next / previous pane"),
                ("→ / l", "drill in (Repos → Runs → Jobs)"),
                ("← / h / Bksp", "back out one pane"),
                ("Esc", "clear search, then scope, then focus"),
                ("Enter", "Runs: drill to jobs · Jobs: logs"),
            ],
        ),
        (
            "Navigation  (acts on the focused pane)",
            vec![
                ("j / k, ↑ / ↓", "move selection"),
                ("g / G", "top / bottom (also Home / End)"),
                ("PgUp / PgDn", "page up / down"),
                ("mouse / touch", "wheel scrolls · click selects · tap again opens"),
                ("drag a border", "resize a pane; a header edge, a column"),
                ("a scrollbar", "drag the thumb · click track to page"),
                ("=", "reset panes and columns to defaults"),
            ],
        ),
        (
            "Repos  (★ = pinned in config)",
            vec![
                ("p", "the repos list: sidebar, screen, or hidden"),
                ("j / k", "scope the runs list to that repo"),
                ("< / >", "narrow / widen the sidebar"),
            ],
        ),
        (
            "Logs view",
            vec![
                ("j / k, g / G", "move · jump to top / bottom"),
                ("← / →", "scroll sideways"),
                ("⏎ / Space / Tab", "fold / unfold a step"),
                ("e / f", "expand all / fold all steps"),
                ("p", "only lines near errors (failed jobs)"),
                ("/  ·  n / N", "search · next / previous match"),
                ("s", "save the log to a file"),
                ("Esc / q", "close"),
            ],
        ),
        (
            "Live steps  (the job is still running)",
            vec![("⏎ / l", "load the full log if it's ready"), ("c", "cancel the job's run")],
        ),
        (
            "Filter & search",
            vec![
                ("1 - 5", "pick a filter tab (All … Success)"),
                ("[ / ]", "previous / next filter tab"),
                ("/", "search repo, workflow, title, branch"),
            ],
        ),
        (
            "Actions  (on the selected run)",
            vec![
                ("Enter / l / L", "open the job's logs (L from any pane)"),
                ("o", "open on GitHub (the job, else the run)"),
                ("t", "open the tag / release the run made"),
                ("d", "dispatch a workflow"),
                ("  ↳ in Repos", "in that repo, even with no runs"),
                ("  ↳ form", "Tab field · Space/←→ change · ⏎ run"),
                ("  ↳ ref field", "Space / → picks a branch or tag"),
                ("c", "cancel the run"),
                ("x / X", "re-run failed jobs / all jobs"),
                ("R", "re-run the selected job"),
                ("a", "approve a held run"),
                ("  ↳ env review", "Space pick · c comment · ⏎ ok · x no"),
                ("A", "artifacts · ⏎ downloads one"),
                ("s", "self-hosted runners of your orgs"),
                ("  ↳ in runners", "⏎ details · o open on GitHub · r reload"),
                ("P", "your open PRs and review requests"),
                ("w", "duration chart of the run's workflow"),
                ("  ↳ in chart", "h/l move · ⏎ go to run · [ ] workflow"),
                ("", "o open the run · r reload"),
                ("v", "failure annotations (file:line)"),
                ("  ↳ in failures", "⏎ jump to the log line · o open"),
                ("r / F5", "refresh now (it also auto-refreshes)"),
                ("E", "show repos that failed to load"),
            ],
        ),
        (
            "General",
            vec![
                ("?", "toggle this help"),
                ("q / Ctrl-C", "quit"),
                ("(auto)", "bell + toast when a run finishes"),
            ],
        ),
    ]
}

/// The reference as two balanced columns of `help_row`s, blank between blocks.
fn help_columns(sections: &[Section], split: usize) -> (Text<'static>, Text<'static>) {
    let column = |parts: &[Section]| {
        let mut lines: Vec<Line> = Vec::new();
        for (i, (title, rows)) in parts.iter().enumerate() {
            if i > 0 {
                lines.push(Line::raw(""));
            }
            lines.push(hl(title));
            lines.extend(rows.iter().map(|(k, d)| help_row(k, d)));
        }
        Text::from(lines)
    };
    (column(&sections[..split]), column(&sections[split..]))
}

/// The reference as one column, keys above their description: what a phone's
/// width can show without cutting a sentence in half.
fn help_stack(sections: &[Section]) -> Vec<Line<'static>> {
    let mut out: Vec<Line> = Vec::new();
    for (title, rows) in sections {
        if !out.is_empty() {
            out.push(Line::raw(""));
        }
        out.push(hl(title));
        for (keys, desc) in rows {
            out.push(Line::from(Span::styled(
                format!("  {keys}"),
                Style::default().fg(Color::Yellow),
            )));
            out.push(Line::from(Span::styled(
                format!("    {desc}"),
                Style::default().fg(text()),
            )));
        }
    }
    out
}

/// Where a popup goes: set in the middle of the screen where there's a desktop's
/// worth of one, and given all of it where a 60% window is 24 columns of nothing.
pub(super) fn overlay_area(f: &Frame, compact: bool, pct_x: u16, pct_y: u16) -> Rect {
    if compact {
        f.area()
    } else {
        centered(pct_x, pct_y, f.area())
    }
}

/// The key reference. Two columns on a terminal wide enough for them; on a phone
/// one column, paged, with every row readable.
pub(super) fn draw_help(f: &mut Frame, app: &mut App) {
    let version = env!("CARGO_PKG_VERSION");
    let page = app.help_page;
    let sections = match page {
        HelpPage::Keys => key_sections(),
        HelpPage::PullRequests => super::prs::pr_sections(),
    };
    let other = if page == HelpPage::Keys { "pull request keys" } else { "all other keys" };
    if !app.compact {
        let area = overlay_area(f, false, 96, 94);
        let inner = popup(f, area, &format!("Help · actui {version} · Tab: {other}"), accent());
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
            .split(inner);
        let split = if page == HelpPage::Keys { 5 } else { 4 };
        let (left, right) = help_columns(&sections, split);
        f.render_widget(Paragraph::new(left), cols[0]);
        f.render_widget(Paragraph::new(right), cols[1]);
        return;
    }
    let rows = help_stack(&sections);
    // The popup's own border and title row, and the hint line under it.
    let per = (f.area().height as usize).saturating_sub(4).max(1);
    app.help_view = per;
    app.help_rows = rows.len();
    let from = app.help_scroll.min(rows.len().saturating_sub(1));
    let to = (from + per).min(rows.len());
    // The title has to say where you are and what moves you, in a phone's width.
    let tail = if page == HelpPage::Keys { "Tab: PR keys" } else { "Tab: keys" };
    let inner = popup(
        f,
        f.area(),
        &format!("Help {}-{}/{} · ⏎ more · {tail}", from + 1, to, rows.len()),
        accent(),
    );
    let window = Paragraph::new(rows[from..to].to_vec()).wrap(Wrap { trim: true });
    f.render_widget(window, inner);
}


pub(super) fn draw_dispatch(f: &mut Frame, app: &App) {
    let Some(d) = &app.dispatch else { return };
    let area = overlay_area(f, app.compact, 70, 70);
    let inner = popup(f, area, &format!("Dispatch · {}", d.repo), accent());

    match d.stage {
        DispatchStage::SelectWorkflow => {
            if d.workflows.is_empty() {
                f.render_widget(
                    Paragraph::new("Loading workflows…").style(Style::default().fg(dim())),
                    inner,
                );
                return;
            }
            let items: Vec<ListItem> = d
                .workflows
                .iter()
                .map(|w| {
                    let active = w.state == "active";
                    let dot = if active { "●" } else { "○" };
                    let c = if active { Color::Green } else { dim() };
                    ListItem::new(Line::from(vec![
                        Span::styled(format!("{dot} "), Style::default().fg(c)),
                        Span::raw(w.name.clone()),
                        Span::styled(format!("  {}", w.path), Style::default().fg(dim())),
                    ]))
                })
                .collect();
            let list = List::new(items)
                .highlight_style(select_style(true))
                .highlight_symbol("▌")
                .block(Block::default().title(Span::styled(
                    " Pick a workflow · ⏎ next · Esc cancel ",
                    Style::default().fg(dim()),
                )));
            let mut state = d.wf_state.clone();
            f.render_stateful_widget(list, inner, &mut state);
        }
        DispatchStage::EditParams => draw_dispatch_form(f, d, inner),
    }
}

fn draw_dispatch_form(f: &mut Frame, d: &crate::app::DispatchState, area: Rect) {
    use crate::app::FieldKind;
    let wf = d.wf_state.selected().and_then(|i| d.workflows.get(i));
    let name = wf.map(|w| w.name.as_str()).unwrap_or("?");

    if !d.loaded {
        f.render_widget(
            Paragraph::new("Loading inputs…").style(Style::default().fg(dim())),
            area,
        );
        return;
    }

    // Highlight for the focused field's value.
    let val_style = |on: bool| {
        if on {
            Style::default().fg(on_accent()).bg(accent())
        } else {
            Style::default().fg(text()).bg(bg_sel())
        }
    };

    let mut lines: Vec<Line> = vec![
        Line::from(vec![
            Span::styled("workflow  ", Style::default().fg(dim())),
            Span::styled(name.to_string(), Style::default().add_modifier(Modifier::BOLD)),
        ]),
        Line::raw(""),
    ];

    // Field 0: ref.
    let ref_focused = d.field_idx == 0;
    let mut ref_label = vec![Span::styled("ref (branch / tag / sha)", Style::default().fg(dim()))];
    if ref_focused {
        ref_label.push(Span::styled("  — Space/→ to pick", Style::default().fg(accent())));
    }
    lines.push(Line::from(ref_label));
    lines.push(Line::from(vec![
        Span::styled(format!(" {} ", d.git_ref), val_style(ref_focused)),
        Span::styled(" ▾", Style::default().fg(if ref_focused { accent() } else { dim() })),
    ]));
    lines.push(Line::raw(""));

    if !d.dispatchable {
        lines.push(Line::from(Span::styled(
            "⚠ This workflow has no workflow_dispatch trigger and can't be run manually.",
            Style::default().fg(red()),
        )));
    } else if d.fields.is_empty() {
        lines.push(Line::from(Span::styled("(no inputs)", Style::default().fg(dim()))));
    } else {
        for (i, field) in d.fields.iter().enumerate() {
            let focused = d.field_idx == i + 1;
            let mut label = vec![Span::styled(field.name.clone(), Style::default().fg(dim()))];
            if field.required {
                label.push(Span::styled(" *", Style::default().fg(red())));
            }
            if !field.description.is_empty() {
                label.push(Span::styled(
                    format!("  — {}", field.description),
                    Style::default().fg(dim()),
                ));
            }
            lines.push(Line::from(label));
            let value_line = match &field.kind {
                FieldKind::Text { value, .. } => {
                    Line::from(Span::styled(format!(" {value} "), val_style(focused)))
                }
                FieldKind::Bool(b) => {
                    let mark = if *b { "[x] true" } else { "[ ] false" };
                    Line::from(vec![
                        Span::styled(format!(" {mark} "), val_style(focused)),
                        Span::styled("  (Space toggles)", Style::default().fg(dim())),
                    ])
                }
                FieldKind::Choice { options, idx } => {
                    let cur = options.get(*idx).map(|s| s.as_str()).unwrap_or("");
                    Line::from(vec![
                        Span::styled(format!(" ‹ {cur} › "), val_style(focused)),
                        Span::styled(
                            format!("  ({}/{}, ←/→)", idx + 1, options.len()),
                            Style::default().fg(dim()),
                        ),
                    ])
                }
            };
            lines.push(value_line);
            lines.push(Line::raw(""));
        }
    }

    lines.push(Line::from(Span::styled(
        "↑/↓ field · type/Space/←→ edit · ⏎ dispatch · Esc back",
        Style::default().fg(dim()),
    )));
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
}

pub(super) fn draw_confirm(f: &mut Frame, app: &App) {
    let Some(a) = &app.pending_action else { return };
    let area = overlay_area(f, app.compact, 50, 20);
    let inner = popup(f, area, "Confirm", Color::Yellow);
    let body = Text::from(vec![
        Line::raw(""),
        Line::from(a.prompt()).alignment(Alignment::Center),
        Line::raw(""),
        Line::from(vec![
            Span::styled("  [y] yes  ", Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)),
            Span::styled("  [n] no  ", Style::default().fg(red()).add_modifier(Modifier::BOLD)),
        ])
        .alignment(Alignment::Center),
    ]);
    f.render_widget(Paragraph::new(body), inner);
}

pub(super) fn hl(s: &str) -> Line<'static> {
    Line::from(Span::styled(
        s.to_string(),
        Style::default().fg(accent()).add_modifier(Modifier::BOLD),
    ))
}

pub(super) fn help_row(keys: &str, desc: &str) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("  {keys:<16}"), Style::default().fg(Color::Yellow)),
        Span::raw(desc.to_string()),
    ])
}
