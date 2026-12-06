# actui on a phone

## Why

actui's body is a runs table with a detail pane beside it, sized for a desktop
window. Below roughly 72 columns the runs table is left 12 to 18 cells wide and
the detail pane says `Jobs ──` and nothing else: the layout a phone or a narrow
split window forces on it is the one case where actui shows nothing useful.
Phones are also where a CI dashboard earns its keep, and they bring three
constraints no desktop has: no arrows, `Esc` or `Tab` on the keyboard, a screen
about 40 by 12 cells, and touch instead of a pointer.

## Goals

- One pane at a time below the width where two stop fitting, each one the full
  width and height of the body: runs list, then the run with its jobs, then the
  log or its live steps.
- Every one of those moves reachable with letters, digits, `⌫` or `⏎`.
- A tap that has to do two jobs: select, and open what's already selected.
- Chrome that costs one row instead of four, so a 12-row screen puts nine of
  them on the list.
- The key reference readable at that width — paged, one column, nothing clipped.
- The repos list reachable where it can't be a column, so `p` works everywhere.
- Nothing lost on a desktop window at the widths it already supported.

## Decisions

**One pane at a time, not a stacked or scrolling two-pane body.** The depth the
breadcrumb already names — Runs › Jobs › Logs — becomes the navigation. `⏎`
descends, `⌫`/`h`/`Esc` ascend, which is what those keys already do side by
side, so no key means two different things and the muscle memory carries over.

**The threshold is the body's own designed minimum, not a round number.**
`COMPACT_WIDTH = MIN_RUNS + MIN_DETAIL + 4` = 72 columns: one column short of
that, the runs table is under its minimum width. `layout = "auto"` switches
there; `"wide"` and `"compact"` force either answer.

**One-line header whenever the screen is short, not only on a phone.** `App::slim`
is true below 12 rows as well as in compact mode: a wide tmux split three rows
tall is all chrome. The breadcrumb goes to the pane titles, which already say
`Runs`, `Detail · org/api`, `Logs · repo — job`.

**Filter tabs become `1◎ 2⠹ 3○ 4✗ 5✓`, screen switcher becomes `⇄ ◷ ⚙`.** Five
tabs in twenty columns, still tap targets, still keys `1`–`5`. The letters they
hide (`P` `w` `s`) are on the runs screen's hint line and in the reference.

**Touch: a second tap opens.** Nothing else on a phone distinguishes "look at
this one" from "I already had it open". Desktop click behaviour is untouched:
compact mode is where it applies, and there a double-click means the same thing
now.

**`p` means "go to the repos" where the list has no column of its own.** There it
starts off screen, so toggling its visibility would be a dead key. It becomes a
screen like the runs list, and the scope it sets stays visible in the runs title
(`Runs · api 3/120`) with `Esc` clearing it.

**Notifications optional, not replaced.** `bell` always sounds and is built in;
`notify` is a Cargo feature, so `--no-default-features` drops notify-rust (and
its D-Bus client) out of a phone build entirely.

## Non-goals

- Prebuilt Android binaries. Cross-compiling `ring` needs an NDK sysroot, and
  there is no device here to test the result on. Termux builds from source with
  `pkg install rust clang`; the README says so.
- A touch-first redesign: no swipe gestures, no finger-sized hit targets beyond
  a row, no double-tap zoom semantics. Rows are the unit the terminal gives.
- iOS. iSH and a-Shell cannot run a Rust binary built for the device; from an
  iPhone the answer is SSH into a machine actui runs on, where the phone layout
  applies just the same.
- Wrapping log lines instead of scrolling them sideways: CI output is columnar,
  and `h`/`l` now reach the scroll without arrows.

## What changed

`ReposPane::shown: bool` became `placement: Placement { Hidden, Sidebar, Screen }`
so "the list scopes the runs" is one fact read from where the list is, and
`sync_layout(w, h)` resolves compact mode, pane widths and placement together.
`draw_body` dispatches to one pane at a time in compact mode; the column layout
moved to `draw_body_panes` unchanged. `draw_header_compact` reads one line,
`draw_tabs` short labels, `overlay_area` gives popups the whole screen,
`run_summary` replaces the detail pane's seven label rows with one dense line,
and the key reference is a `Vec<Section>` that both `help_columns` (two columns)
and `help_stack` (paged, one column) render. The PR Files tab takes the whole
screen for the list or for the diff, `h` walks back as it already did.
`focus_jobs` no longer refuses while jobs are still in flight — it goes to the
screen that says `Loading jobs…`.

## Tests

Screen tests through the `screen()` helper at 40×14: one box the width of the
screen, no detail pane until `⏎`; the jobs screen naming the repo in its title;
`layout` overriding the width both ways; the paged help reaching its last line;
two taps opening a run; `p` reaching the list at 80 and at 40. Verified against
live GitHub data in tmux at 40×12.
