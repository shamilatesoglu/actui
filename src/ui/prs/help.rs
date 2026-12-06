//! The second page of the help: every key on the PR screens.

use super::super::overlays::Section;

/// The pull request keys, in the order both help layouts read them.
pub(in crate::ui) fn pr_sections() -> Vec<Section> {
    vec![
        (
            "PR list  (P opens it)",
            vec![
                ("j / k, g / G", "move · top / bottom"),
                ("⏎", "open the PR"),
                ("o  ·  r", "open on GitHub · reload"),
                ("Esc / q / P", "back to the runs"),
                ("✎ after a PR", "it has unsent review comments"),
            ],
        ),
        (
            "An open PR",
            vec![
                ("Tab / S-Tab", "Overview · Files · Conversation"),
                ("j / k", "scroll (Overview, Conversation)"),
                ("PgUp / PgDn", "page the Conversation · g / G ends"),
                ("c", "comment on the PR"),
                ("D", "mark ready for review / convert to draft"),
                ("m", "merge, or add to / remove from the queue"),
                ("  ↳ merge box", "j/k method · d delete branch · ⏎ merge"),
                ("u", "update the branch when it is behind"),
                ("x", "re-run the failed Actions checks"),
                ("o  ·  r", "open on GitHub · refresh"),
                ("Esc / Bksp", "back to the list"),
            ],
        ),
        ("Overview", vec![
            ("J / K", "pick a check"),
            ("⏎", "an Actions check: its run · else its page"),
        ]),
        ("Conversation", vec![("⏎", "every review thread, outdated ones too")]),
        (
            "Files",
            vec![
                ("j / k, g / G", "move · top / bottom"),
                ("⏎ / l", "open the file's diff"),
                ("h / Esc", "back to the file list"),
                ("  ↳ in a diff", "j/k move · PgUp/PgDn page"),
                ("/  ·  n / N", "search · next / previous match"),
                ("v", "mark the start of a range · again clears"),
                ("c", "comment on the line or the range"),
                ("⏎", "read the threads on a line"),
                ("  ↳ in a thread", "r reply · x resolve · n/N thread"),
            ],
        ),
        (
            "Reviewing  (any tab)",
            vec![
                ("p", "the pending review's comments"),
                ("  ↳ pending", "j/k move · e edit · d drop · R submit"),
                ("R", "submit the review: pick a verdict"),
                ("  ↳ verdict", "j/k pick · ⏎ write the message"),
            ],
        ),
        (
            "Writing a comment",
            vec![
                ("Ctrl+S", "add to the review · send · submit"),
                ("Ctrl+G", "post a line comment alone, now"),
                ("Esc", "cancel (asks if you typed anything)"),
            ],
        ),
        ("Quitting", vec![("q / Ctrl-C", "asks first when comments are unsent")]),
    ]
}
