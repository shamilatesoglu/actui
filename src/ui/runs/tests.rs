//! Screen tests for the runs list, drawn through the `screen()` helper of the
//! main UI tests.

use crate::ui::tests::{demo_app, screen, tag};

#[test]
fn scoping_to_a_repo_drops_the_repository_column() {
    let mut app = demo_app();
    app.sync_layout(120, 18);
    assert!(app.repos.select_repo("org/web"));
    app.recompute_view();
    let out = screen(&mut app, 120, 14);
    println!("{out}");

    assert!(out.contains("Runs · org/web 1/1"), "the pane title names the scope");
    assert!(!out.contains("Repository"), "the repo column is redundant when scoped");
    assert!(!out.contains("you/dotfiles   CI"), "other repos' runs are filtered out");
}

#[test]
fn a_wide_table_caps_its_columns_instead_of_stretching() {
    let mut app = demo_app();
    let out = screen(&mut app, 220, 12);
    println!("{out}");
    let row = out.lines().find(|l| l.contains("org/api  ")).unwrap();
    // The sidebar names the repo too — the table's copy is the later one.
    let from = row.rfind("org/api").unwrap();
    let span = row[from..].find("CI  #296").unwrap();
    assert!(span <= 26, "the repository column should stay capped, spans {span}");
}

#[test]
fn a_repo_with_no_runs_points_at_dispatch() {
    let mut app = demo_app();
    app.sync_layout(120, 18);
    assert!(app.repos.select_repo("org/quiet-one"));
    app.recompute_view();
    let out = screen(&mut app, 120, 14);
    println!("{out}");
    assert!(out.contains("No recent runs in org/quiet-one"));
    assert!(out.contains("Press d to dispatch"));
}

#[test]
fn the_runs_table_shows_a_tag_column_only_when_it_has_something_to_say() {
    let mut app = demo_app();
    let (released, plain) = (app.runs[1].id, app.runs[2].id);

    // Nothing tagged: no column, no blank stripe down the table.
    let out = screen(&mut app, 130, 16);
    assert!(!out.contains("Tag"), "no column before any run has one");

    app.apply(crate::app::DataMsg::Tags {
        found: vec![
            (released, Some(tag("v0.4.0", true, None))),
            // A tag the workflow pushed without publishing a release.
            (plain, Some(tag("nightly-2026-09-04", false, None))),
        ],
    });

    let out = screen(&mut app, 130, 16);
    println!("{out}");
    assert!(out.contains("Tag"), "the column appears with the first tag");
    let rows: Vec<&str> = out.lines().filter(|l| l.contains("org/")).collect();
    // Each tag lands on the run that made it, and the untagged run stays blank.
    assert!(rows.iter().any(|l| l.contains("org/web") && l.contains("v0.4.0")));
    assert!(rows.iter().any(|l| l.contains("dotfiles") && l.contains("nightly-2…")));
    let api = rows.iter().find(|l| l.contains("org/api")).unwrap();
    assert!(!api.contains("v0.4.0") && !api.contains("nightly"), "untagged: {api}");

    // Too narrow to spare the width: the essentials win and the column goes.
    let narrow = screen(&mut app, 84, 16);
    println!("{narrow}");
    assert!(!narrow.contains("Tag"), "no room for it here");
    assert!(narrow.contains("Workflow"), "the essentials stay");
}
