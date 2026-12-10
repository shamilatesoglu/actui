//! Tests for the run detail, its jobs and their steps, drawn through the
//! `screen()` helper of the main UI tests.

use super::{status_glyph, tag_line};
use crate::ui::tests::{demo_app, screen, tag};
use crate::ui::*;
use crate::github::RunState;
use ratatui::text::Line;

#[test]
fn statuses_remain_distinct_without_color() {
    let states = [
        RunState::Running,
        RunState::Queued,
        RunState::Success,
        RunState::Failure,
        RunState::Cancelled,
        RunState::Skipped,
        RunState::Other,
    ];
    let glyphs: std::collections::HashSet<_> =
        states.iter().map(|&state| state_glyph(state, SPINNER[0]).0).collect();
    assert_eq!(glyphs.len(), states.len());
    assert_eq!(state_glyph(RunState::Success, SPINNER[0]).0, "✓");
    assert_eq!(state_glyph(RunState::Failure, SPINNER[0]).0, "✗");
    assert_eq!(status_glyph("completed", Some("success"), SPINNER[0]).0, "✓");
    for conclusion in ["failure", "timed_out"] {
        assert_eq!(status_glyph("completed", Some(conclusion), SPINNER[0]).0, "✗");
    }
    assert_eq!(status_glyph("completed", Some("skipped"), SPINNER[0]).0, "–");
    assert_ne!(
        status_glyph("queued", None, SPINNER[0]).0,
        status_glyph("completed", Some("skipped"), SPINNER[0]).0
    );
}

#[test]
fn a_job_names_its_runner_or_the_labels_it_waits_for() {
    use crate::github::JobRunner;

    let mut app = demo_app();
    let labels = vec!["self-hosted".to_string(), "linux".to_string()];
    let mut job = crate::github::Job {
        id: 9,
        name: "build".into(),
        status: "completed".into(),
        html_url: String::new(),
        check_run_url: String::new(),
        conclusion: Some("success".into()),
        started_at: None,
        completed_at: None,
        steps: Vec::new(),
        runner: JobRunner {
            name: Some("rack-04".into()),
            group: Some("Default".into()),
            labels: labels.clone(),
        },
    };
    app.jobs = vec![job.clone()];
    app.jobs_run_id = app.selected_run().map(|r| r.id);
    app.jobs_state.select(Some(0));
    let out = screen(&mut app, 140, 30);
    println!("{out}");
    assert!(out.contains("runner  rack-04 · Default"));
    assert!(out.contains("labels  self-hosted, linux"));

    job.status = "queued".into();
    job.runner = JobRunner { name: None, group: None, labels };
    app.jobs = vec![job];
    let out = screen(&mut app, 140, 30);
    println!("{out}");
    assert!(out.contains("runner  waiting for one with"));
    assert!(out.contains("labels  self-hosted, linux"));
}

#[test]
fn the_detail_pane_names_a_bare_tag_a_tag_and_a_released_one_a_release() {
    let mut app = demo_app();
    app.table_state.select(Some(0));
    let run_id = app.selected_run().unwrap().id;

    // Nothing tagged yet: the pane says nothing, and the footer doesn't
    // offer a key that would go nowhere.
    let out = screen(&mut app, 130, 24);
    assert!(!out.contains("t tag") && !out.contains("t release"));

    // A tag with no release behind it is still worth showing — as a tag.
    app.apply(crate::app::DataMsg::Tags { found: vec![(run_id, Some(tag("v0.4.0", false, None)))] });
    let out = screen(&mut app, 130, 24);
    println!("{out}");
    let row = out.lines().find(|l| l.contains("v0.4.0")).expect("a tag row");
    assert!(row.contains("tag  v0.4.0"), "called a tag: {row}");
    assert!(!row.contains("release"), "it isn't one yet: {row}");
    assert!(out.contains("t tag"), "and the key says what it opens");

    // The workflow publishes under it: same row, now a release.
    app.apply(crate::app::DataMsg::Tags {
        found: vec![(run_id, Some(tag("v0.4.0", true, Some("Scrollbars everywhere"))))],
    });
    let out = screen(&mut app, 130, 24);
    println!("{out}");
    let rows: Vec<&str> = out.lines().filter(|l| l.contains("v0.4.0")).collect();
    assert_eq!(rows.len(), 1, "one line, like every other row in the pane");
    assert!(rows[0].contains("release  v0.4.0"), "promoted: {}", rows[0]);
    assert!(rows[0].contains("Scrollbars"), "and what it's called: {}", rows[0]);
    assert!(out.contains("t release"), "the key follows suit");

    // Squeezed, the tag still gets through — it's the part that identifies
    // the release — and the row never wraps onto a second line.
    let narrow = screen(&mut app, 92, 24);
    println!("{narrow}");
    let rows: Vec<&str> = narrow.lines().filter(|l| l.contains("v0.4.0")).collect();
    assert_eq!(rows.len(), 1, "still one line: {rows:?}");
    assert!(narrow.contains("started"), "and the run's own details stay put");

    // `t` opens it; the run page stays on `o`.
    app.handle_key(crossterm::event::KeyEvent::from(crossterm::event::KeyCode::Char('t')));
    assert!(app
        .pending
        .iter()
        .any(|c| matches!(c, crate::app::Command::OpenUrl(u) if u.ends_with("v0.4.0"))));
}

#[test]
fn the_tag_row_marks_prereleases_and_drops_the_name_when_squeezed() {
    let pre =
        crate::github::RunTag { prerelease: true, ..tag("v0.5.0-rc1", true, Some("Release candidate")) };
    let text = |l: Line| l.spans.iter().map(|s| s.content.to_string()).collect::<String>();

    let wide = text(tag_line(&pre, 60));
    assert!(wide.contains("v0.5.0-rc1"));
    assert!(wide.contains("pre"), "a prerelease says so: {wide}");
    assert!(wide.contains("Release candidate"));

    // Too narrow for the name to say anything: the tag keeps the whole row.
    let tight = text(tag_line(&pre, 26));
    assert!(tight.contains("v0.5.0-rc1") && tight.contains("pre"));
    assert!(!tight.contains("candidate"), "a stub is worse than none: {tight}");
}
