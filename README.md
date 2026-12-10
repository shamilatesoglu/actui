# actui

A terminal UI for GitHub Actions across all the repos and orgs your account can see.

![actui showing runs across several repos, with a running job's details](docs/screenshot.svg)

## Features

- Recent runs from all your repos in one list, most recent activity first.
- A repos sidebar: pin repos to the top, limit the list to one repo (which also
  reads further back, 100 runs), and dispatch in repos with no recent runs.
- Each run's jobs, and the steps of a running job as they happen. Full logs load
  when the job finishes.
- A logs viewer with foldable steps, search, a view of just the lines near
  errors, and saving to a file.
- Failure annotations (`v`): the `file:line` errors of a run's failed jobs, each
  one opening its job's log at that line.
- A duration chart (`w`) of a workflow's successful runs, with the median and
  whether it is getting slower.- The tag or release a run made, shown with the run.
- Dispatch a workflow with a form built from its inputs, cancel and re-run runs
  or jobs, approve held runs, and download artifacts.
- Self-hosted runners (`s`) of your orgs and watched repos, personal repos
  included.
- The runner each job runs on, with its labels.
- Your open PRs and review requests (`P`): description, checks, diffs and
  conversation; comment, review with line comments, merge or queue, and
  toggle draft.
- A desktop notification and terminal bell when a run finishes.
- Colors that match your terminal's scheme, light or dark.
- Pane and column widths you drag stay set between sessions.
- A phone layout: below 72 columns every screen takes the whole window, so the
  list, the run and its jobs, and the log are each full width. See
  [Phones](#phones).
- Light on the API: conditional requests (a `304` doesn't count against the rate
  limit), fast polling only while runs are active, and a pause when GitHub
  rate-limits.

## Install

Prebuilt binaries for macOS, Linux and Windows are on the
[releases page](https://github.com/shamilatesoglu/actui/releases). Or with Cargo:

```sh
cargo binstall actui   # fetches the prebuilt binary
cargo install actui    # builds from source
```

## Auth

actui uses the first of:

1. `$GITHUB_TOKEN` or `$GH_TOKEN`
2. `gh auth token` (from the [GitHub CLI](https://cli.github.com/), after `gh auth login`)

The token needs the `repo` and `workflow` scopes.

## Configuration

Optional, in `~/.config/actui/config.toml`, or under `$XDG_CONFIG_HOME` if you set it
(Windows: `%APPDATA%\actui\config.toml`). `actui --help` prints the path it reads.
The defaults:

```toml
refresh_secs        = 60      # how often to read every repo's runs
active_refresh_secs = 15      # how often to read active runs' jobs
live_refresh_secs   = 2       # how often the live steps view updates (1-10)
runs_per_repo       = 15      # runs read per repo
scoped_runs         = 100     # runs read for the repo the sidebar is on (max 100)
concurrency         = 10      # repos read at once
max_repos           = 60      # most recently pushed repos to watch (0 = all)
skip_archived       = true
notify              = true    # desktop notification when a run finishes
bell                = true    # terminal bell when a run finishes
theme               = "auto"  # match the terminal's colors, or "dark" / "light"
layout              = "auto"  # one screen at a time on a narrow terminal
sidebar             = true    # show the repos sidebar
sort                = "alpha" # sidebar order after pinned repos, or "used"
pinned              = []      # e.g. ["my-org/api"]
include             = []      # only repos whose name contains one of these
exclude             = []      # skip repos whose name contains one of these
```

A key actui doesn't know is skipped and listed under `E`, with the setting it
likely misspells if one is within two edits of it. A file that isn't valid TOML,
or a value of the wrong type, loads every setting at its default and is listed
under `E` with its line.

With `theme = "auto"`, colors follow the terminal window actui is running in,
including light/dark theme changes. Selected rows use a contrasting text and
background pair; if the terminal cannot report its colors, selection uses its
default colors in reverse instead.

If you are in large orgs, set `include` or lower `max_repos` to stay under
GitHub's 5000 requests an hour.

Pane widths and the history behind `sort = "used"` are saved in `state.toml`
next to the config.

## Keys

| Key | Action |
|-----|--------|
| `j` / `k` | move |
| `Tab`, `←` / `→` | move between the Repos, Runs and Jobs panes |
| `⌫` / `h` / `Esc` | back out one pane |
| `Enter` | open a run's jobs, or a job's logs |
| `1`–`5`, `/` | filter by status, search |
| `d` | dispatch a workflow |
| `c`, `x` / `X` | cancel, re-run failed jobs / all jobs |
| `o` | open on github.com |
| `P` | your open PRs and review requests |
| `?` | all keys |
| `q` | quit |

The mouse works too: click to select, scroll, and drag pane borders and column
edges to resize. On a phone, tap once to select and again to open.

## Phones

Below 72 columns actui stops splitting the window and shows one screen at a
time, full width: the runs list, then the run and its jobs under `⏎`, then the
log, with `⌫` walking back. The repos sidebar becomes a screen of its own (`p`),
the filter tabs collapse to `1◎ 2⠹ 3○ 4✗ 5✓`, the header is one line, and the key
reference pages under `⏎`. Everything on that list is a letter, a digit, `⌫` or
`⏎`, so an on-screen keyboard reaches all of it. Set `layout = "wide"` to keep
the panes side by side anyway, or `"compact"` to get the phone layout in a wide
window.

In [Termux](https://termux.dev) you can add keys to the row above the keyboard —
swipe the drawer down, then `Advanced … Extra keys`. The names below are Termux's;
nothing in actui needs them, but `Esc`, `Tab` and the arrows are the ones a phone
keyboard lacks:

```text
[ { "key": "ESC", "display": "Esc" }, { "key": "TAB", "display": "Tab" },
  { "key": "RIGHT", "display": "→" }, { "key": "LEFT", "display": "←" },
  { "key": "/", "display": "/" } ]
```

The arrows are only for scrolling a log sideways (`h` / `l` do it too) and moving
about the dispatch form (`↑` / `↓` do that), so actui is whole without them.

To build on a phone, `pkg install rust clang` first — `ring`, which does the TLS,
compiles its C against the NDK headers clang brings. To leave the desktop
notification library out of the binary, build
`cargo install actui --no-default-features`: the terminal bell still sounds when
a run finishes (`bell`), and `notify = false` turns the toast off without the
build flag.

## License

MIT, see [LICENSE](LICENSE).
