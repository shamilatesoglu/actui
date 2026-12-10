//! Application state and the data reducer (`apply`) that ingests `DataMsg`s and
//! maintains derived state, plus the cross-thread command/event protocol. The
//! keystroke→intent input layer lives in the `input` submodule; the overlay
//! view types, log-viewer model, and protocol enums in their own submodules.

mod input;
mod logs;
mod overlays;
mod panes;
mod protocol;
mod prs;
mod repos;
mod timing;

pub use logs::{LogsView, StepsView};
pub use overlays::*;
pub use panes::{min_body, Bar, Column, COMPACT_WIDTH, Divider, Panes, Press, Scrollable};
pub use repos::{Placement, ReposPane};
pub use timing::{Layout as TimingLayout, Stats as TimingStats, TimingView};
use timing::History as TimingHistory;
pub(crate) use timing::HISTORY as TIMING_HISTORY;
pub use protocol::{AnnJob, Command, DataMsg, Fetch};
pub use prs::*;
pub(crate) use logs::{is_error_line, log_content};

use crate::config::{Config, Layout};
use crate::github::{Actor, Job, RateLimit, Run, RunRepo, RunState, RunTag, Step};
use crate::state::State;
use chrono::{DateTime, Utc};
use ratatui::layout::Rect;
use ratatui::widgets::{ListState, TableState};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// Most active runs polled per fast tick (keeps request bursts small).
const MAX_ACTIVE_POLL: usize = 8;
/// Most repos asked about tags in one pass, for the same reason. The rest catch
/// up on later passes, and a repo's answer holds for the whole session.
const MAX_TAG_REPOS: usize = 8;
/// Cap on cached job-log blobs so a long session doesn't grow without bound.
const MAX_LOG_CACHE: usize = 40;

/// How long a transient status message stays on screen.
const STATUS_TTL: Duration = Duration::from_secs(4);

/// How long the runs selection must rest on a run before its jobs are fetched,
/// so skimming the list doesn't issue one API request per row passed.
const JOBS_FETCH_DEBOUNCE: Duration = Duration::from_millis(250);

/// Likewise for the deeper read of a repo you've scoped to — walking down the
/// sidebar shouldn't pull a hundred runs for every repo you pass.
const SCOPE_FETCH_DEBOUNCE: Duration = Duration::from_millis(400);

/// How long a dispatch placeholder waits for GitHub to show the real run.
const DISPATCH_TTL: chrono::Duration = chrono::Duration::seconds(90);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Filter {
    All,
    Running,
    Queued,
    Failed,
    Success,
}

impl Filter {
    pub const ALL: [Filter; 5] =
        [Filter::All, Filter::Running, Filter::Queued, Filter::Failed, Filter::Success];
    pub fn label(&self) -> &'static str {
        match self {
            Filter::All => "All",
            Filter::Running => "Running",
            Filter::Queued => "Queued",
            Filter::Failed => "Failed",
            Filter::Success => "Success",
        }
    }
    /// The tab as drawn, with the number key that picks it: " 2 Running ".
    pub fn tab_title(&self) -> String {
        let key = Filter::ALL.iter().position(|f| f == self).unwrap_or(0) + 1;
        format!(" {key} {} ", self.label())
    }
    /// Columns the tab takes on screen.
    pub fn tab_width(&self) -> u16 {
        self.tab_title().chars().count() as u16
    }
    /// The tab as drawn where the terminal is a phone: the key and the state's
    /// own glyph, so all five fit in the width of one.
    pub fn compact_title(&self) -> String {
        let key = Filter::ALL.iter().position(|f| f == self).unwrap_or(0) + 1;
        format!(" {key}{} ", self.glyph())
    }

    /// Columns the compact tab takes on screen.
    pub fn compact_width(&self) -> u16 {
        self.compact_title().chars().count() as u16
    }

    /// The mark this filter is for, the same one the runs table draws.
    pub fn glyph(&self) -> &'static str {
        match self {
            Filter::All => "◎",
            Filter::Running => "⠹",
            Filter::Queued => "○",
            Filter::Failed => "✗",
            Filter::Success => "✓",
        }
    }
    fn matches(&self, s: RunState) -> bool {
        match self {
            Filter::All => true,
            Filter::Running => s == RunState::Running,
            Filter::Queued => s == RunState::Queued,
            Filter::Failed => s == RunState::Failure,
            Filter::Success => s == RunState::Success,
        }
    }
}

/// What the runs cursor stays on while the list changes under it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CursorHold {
    /// Nothing picked yet: the cursor stays on the first row, so runs arriving
    /// during the first load don't push it down the list.
    TopRow,
    /// The user put the cursor on a run, and a refresh must not move it off.
    PickedRun,
}

/// Which pane the keyboard drives in normal mode.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Repos,
    Runs,
    Jobs,
}

/// Screen geometry of the interactive regions, recorded while drawing, so
/// mouse events and page-sized movement resolve against the real layout.
#[derive(Clone, Copy, Default)]
pub struct HitMap {
    /// Filter tabs row.
    pub tabs: Rect,
    /// The runners switcher, right-aligned on that same row.
    pub runners_tab: Rect,
    /// The PRs switcher, left of the duration one.
    pub prs_tab: Rect,
    /// Repos sidebar content (empty when the sidebar isn't drawn).
    pub repos: Rect,
    /// The whole body, spanning every pane — what a divider drag measures
    /// against. Empty in the views that don't draw the panes.
    pub body: Rect,
    /// Runs table content (its first row is the column header).
    pub runs: Rect,
    /// Jobs list content within the detail pane.
    pub jobs: Rect,
    /// The duration-chart switcher, left of the runners one.
    pub timing_tab: Rect,
    /// Org-runners pane content (for click-to-select).
    pub runners_pane: Rect,
    /// PRs list content (for click-to-select).
    pub prs_pane: Rect,
    /// The chart's plot area (for click-to-select a column).
    pub timing_plot: Rect,
    /// Logs viewport height — the page size for PgUp/PgDn.
    pub logs_h: u16,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Search,
    Help,
    Logs,
    Dispatch,
    Confirm,
    Errors,
    Artifacts,
    Approval,
    Annotations,
    RefPicker,
    Runners,
    Timing,
    Prs,
}

/// The answer to "what did this run put on its commit?".
struct TagLookup {
    tag: Option<RunTag>,
    /// The run had already finished when this answer came back. Anything short
    /// of a published release isn't the last word while a run is still going.
    settled: bool,
}

pub struct App {
    pub user: String,
    pub runs: Vec<Run>,
    pub view: Vec<usize>, // indices into `runs`, after filter+search
    pub table_state: TableState,
    pub cursor_hold: CursorHold,
    pub filter: Filter,
    pub search: String,
    pub mode: Mode,
    pub focus: Focus,
    /// The config file's warnings, then the latest sweep's per-repo errors.
    pub errors: Vec<String>,
    /// One line per warning from loading the config file. A sweep resets `errors` to
    /// these, so they stay listed for the whole session.
    config_warnings: Vec<String>,

    /// The repos sidebar, and the repo scope it puts on the runs list.
    pub repos: ReposPane,
    /// One full-screen pane at a time, because the terminal is a phone.
    pub compact: bool,
    /// Pane and column widths, and whatever divider the mouse is dragging.
    pub panes: Panes,
    /// What we remember between sessions: the layout, and repo use history.
    pub state: State,

    pub jobs: Vec<Job>,
    pub jobs_state: ListState,
    pub jobs_run_id: Option<u64>,
    /// Jobs cached per run id, so re-selecting a run restores them even when
    /// the conditional refetch comes back `304 Not Modified`.
    pub jobs_cache: HashMap<u64, Vec<Job>>,
    /// What we know about each run's tag and release, keyed by run id.
    tags: HashMap<u64, TagLookup>,

    pub repos_total: usize,
    pub repos_done: usize,
    pub loading: bool,
    /// A sweep is reading the repo list, so every repo's runs are about to be
    /// read too.
    pub listing_repos: bool,
    /// Requests in flight, counted per piece of data they read.
    pub fetching: HashMap<Fetch, usize>,
    pub rate: Option<RateLimit>,
    /// Seconds remaining on a rate-limit back-off, if any (for the header).
    pub paused_secs: Option<u64>,
    pub last_refresh: Option<DateTime<Utc>>,
    /// (text, is_error, set_at) — expires after STATUS_TTL.
    pub status_msg: Option<(String, bool, Instant)>,
    pub spinner: usize,
    pub should_quit: bool,

    pub dispatch: Option<DispatchState>,
    pub logs: Option<LogsView>,
    /// Completed-job logs cached by job id, so re-opening doesn't re-download.
    pub logs_cache: HashMap<u64, String>,
    /// Live step view for a still-running job (mutually exclusive with `logs`).
    pub steps_view: Option<StepsView>,
    pub artifacts: Option<ArtifactsView>,
    pub approval: Option<ApprovalView>,
    pub annotations: Option<AnnotationsView>,
    /// When set, the next fetched log opens pre-searched for this text — lets the
    /// annotations view jump straight to the offending line.
    pub pending_log_search: Option<String>,
    pub ref_picker: Option<RefPicker>,
    pub runners: Option<RunnersView>,
    pub prs: PrsState,
    /// The duration chart, and one workflow's successful runs cached by
    /// workflow id — the conditional refetch answers `304` for a workflow we
    /// have already read, so without the cache re-opening it would show nothing.
    pub timing: Option<TimingView>,
    timing_cache: HashMap<u64, TimingHistory>,
    pub pending_action: Option<PendingAction>,
    pub help_page: HelpPage,
    /// Where the paged help is: the row it starts at, how many fit a screen, and
    /// how many there are. The last two are recorded while drawing, like the hit
    /// rects, so the keys page by exactly what's on screen.
    pub(crate) help_scroll: usize,
    pub(crate) help_view: usize,
    pub(crate) help_rows: usize,
    /// The mode closing the help returns to.
    help_from: Mode,
    /// The mode a confirm prompt returns to.
    confirm_from: Mode,
    pub pending_open_log_id: Option<u64>,
    /// Debounced log fetch for the selected job (for preview): (selected at, job_id)
    pub logs_fetch_due: Option<(Instant, u64)>,
    pub last_selected_job_id: Option<u64>,

    /// Set by the refresh key; consumed by the main loop.
    pub force_refresh: bool,
    pub pending: Vec<Command>,

    /// Layout rects recorded at draw time, for mouse hit-testing and paging.
    pub hit: HitMap,

    /// Last-seen state per run id, to detect active→terminal transitions and
    /// fire a completion notification. Rebuilt each broad sweep.
    run_states: HashMap<u64, RunState>,
    /// Debounced jobs fetch for the selected run: (selected at, repo, run id).
    /// Fired by `tick` once the selection has rested for `JOBS_FETCH_DEBOUNCE`.
    jobs_fetch_due: Option<(Instant, String, u64)>,
    /// The repo the runs list is scoped to, and a debounced deeper read of it —
    /// the sweep only keeps a page or so per repo, which isn't much history
    /// once you're looking at one.
    scoped_repo: Option<String>,
    runs_fetch_due: Option<(Instant, String)>,

    /// Optimistic placeholder runs for freshly-dispatched workflows, shown until
    /// GitHub registers the real run (or the dispatch fails / the placeholder
    /// ages out). Re-injected into `runs` each refresh until reconciled away.
    pending_dispatches: Vec<Run>,
    /// Source of the synthetic, never-colliding ids given to placeholders.
    next_placeholder_id: u64,
    /// Set when the next view rebuild should also re-order the repos sidebar.
    resort_repos: bool,
    /// Terminal size at the last frame, so a resize can be bounded by it.
    term_width: u16,
    /// Terminal height at the last frame: a window only a few rows tall gives
    /// them to the list rather than to a header.
    term_height: u16,
    /// Arrangement asked for in the config; `compact` is what it resolved to.
    layout: Layout,
}

impl App {
    pub fn new(cfg: &Config) -> Self {
        let state = State::load();
        let config_warnings: Vec<String> = cfg.warnings.iter().map(ToString::to_string).collect();
        Self {
            user: String::new(),
            runs: Vec::new(),
            view: Vec::new(),
            table_state: TableState::default(),
            cursor_hold: CursorHold::TopRow,
            filter: Filter::All,
            search: String::new(),
            mode: Mode::Normal,
            focus: Focus::Runs,
            errors: config_warnings.clone(),
            config_warnings,
            repos: ReposPane::new(cfg),
            compact: false,
            panes: Panes::new(&state),
            state,
            jobs: Vec::new(),
            jobs_state: ListState::default(),
            jobs_run_id: None,
            jobs_cache: HashMap::new(),
            tags: HashMap::new(),
            repos_total: 0,
            repos_done: 0,
            loading: true,
            listing_repos: true,
            fetching: HashMap::new(),
            rate: None,
            paused_secs: None,
            last_refresh: None,
            status_msg: None,
            spinner: 0,
            should_quit: false,
            dispatch: None,
            logs: None,
            logs_cache: HashMap::new(),
            steps_view: None,
            artifacts: None,
            approval: None,
            annotations: None,
            pending_log_search: None,
            ref_picker: None,
            runners: None,
            prs: PrsState::default(),
            timing: None,
            timing_cache: HashMap::new(),
            pending_action: None,
            help_page: HelpPage::default(),
            help_scroll: 0,
            help_view: 1,
            help_rows: 1,
            help_from: Mode::Normal,
            confirm_from: Mode::Normal,
            pending_open_log_id: None,
            logs_fetch_due: None,
            last_selected_job_id: None,
            force_refresh: false,
            pending: Vec::new(),
            hit: HitMap::default(),
            run_states: HashMap::new(),
            jobs_fetch_due: None,
            scoped_repo: None,
            runs_fetch_due: None,
            pending_dispatches: Vec::new(),
            next_placeholder_id: 0,
            resort_repos: true,
            term_width: u16::MAX,
            term_height: u16::MAX,
            layout: cfg.layout,
        }
    }

    pub fn selected_run(&self) -> Option<&Run> {
        let i = self.table_state.selected()?;
        let idx = *self.view.get(i)?;
        self.runs.get(idx)
    }

    /// The tag a run put on its commit, once one has been found.
    pub fn tag_of(&self, run_id: u64) -> Option<&RunTag> {
        self.tags.get(&run_id)?.tag.as_ref()
    }

    /// The tag the selected run put on its commit, once one has been found.
    pub fn selected_tag(&self) -> Option<&RunTag> {
        self.tag_of(self.selected_run()?.id)
    }

    /// Whether any run on the runs list tagged anything — what decides if the
    /// table's tag column has something to say.
    pub fn any_tag_shown(&self) -> bool {
        self.view.iter().any(|&i| self.tag_of(self.runs[i].id).is_some())
    }

    /// Ask what the runs on the list tagged, for the ones we don't know yet.
    ///
    /// Batched by repo, because one tag list answers for every run in a repo,
    /// and capped at a few repos a pass so a first sweep of a large org doesn't
    /// turn into a burst. Runs are taken in list order — most recent first — so
    /// the repos you're watching resolve first and quieter ones catch up over
    /// the next few sweeps. Cheap to call often: the tag lists are
    /// ETag-conditional, so a repeat look comes back `304` and costs no
    /// rate-limit quota, and an answer we can trust is kept for the session.
    ///
    /// A run still going never settles, so its repo holds a slot until it
    /// finishes. With more busy repos than slots the quiet ones wait, which is
    /// the right way round: those slots are going to what's moving.
    fn queue_tag_lookups(&mut self) {
        let mut by_repo: Vec<(String, Vec<(u64, String)>)> = Vec::new();
        for &i in &self.view {
            let run = &self.runs[i];
            // A dispatch GitHub hasn't registered yet has no commit to look at.
            if run.head_sha.is_empty() || !self.wants_tag_lookup(run) {
                continue;
            }
            let at = by_repo.iter().position(|(r, _)| *r == run.repository.full_name);
            match at {
                Some(at) => by_repo[at].1.push((run.id, run.head_sha.clone())),
                // A repo past the cap waits for the next pass rather than
                // widening this one's burst.
                None if by_repo.len() < MAX_TAG_REPOS => {
                    by_repo.push((run.repository.full_name.clone(), vec![(run.id, run.head_sha.clone())]))
                }
                None => {}
            }
        }
        self.pending.extend(by_repo.into_iter().map(|(repo, runs)| Command::FetchTags { repo, runs }));
    }

    /// True while what a run produced is still an open question. A published
    /// release is the end of the story, and so is a run that has finished — but
    /// a bare tag on a run still going may yet become a release.
    fn wants_tag_lookup(&self, run: &Run) -> bool {
        match self.tags.get(&run.id) {
            Some(known) => !known.tag.as_ref().is_some_and(|t| t.released) && !known.settled,
            None => true,
        }
    }

    pub(super) fn set_status(&mut self, msg: impl Into<String>, is_err: bool) {
        self.status_msg = Some((msg.into(), is_err, Instant::now()));
    }

    /// Public status notifier for the main loop (e.g. rate-limit feedback).
    pub fn notify(&mut self, msg: impl Into<String>, is_err: bool) {
        self.set_status(msg, is_err);
    }

    /// The active status message, if it hasn't expired.
    pub fn status(&self) -> Option<(&str, bool)> {
        self.status_msg
            .as_ref()
            .filter(|(_, _, at)| at.elapsed() < STATUS_TTL)
            .map(|(m, e, _)| (m.as_str(), *e))
    }

    pub fn apply(&mut self, msg: DataMsg) {
        match msg {
            DataMsg::User(u) => {
                self.user = u;
                // Signed in: the PRs tab's count can show without waiting for a sweep.
                self.pending.push(Command::Pr(PrCommand::FetchList));
            }
            DataMsg::Repos(names) => {
                self.listing_repos = false;
                for name in &names {
                    self.start_fetch(Fetch::Runs(name.clone()));
                }
                self.repos_total = names.len();
                self.repos.set_known(names);
                self.resort_repos = true;
                self.repos_done = 0;
                self.loading = true;
                self.errors.clone_from(&self.config_warnings); // this sweep's errors follow the config's
            }
            DataMsg::Runs { repo, runs } => {
                self.repos_done += 1;
                self.ingest_runs(repo, runs);
                if self.repos_done >= self.repos_total {
                    self.finish_refresh();
                }
            }
            DataMsg::RunsOnly { repo, runs } => self.ingest_runs(repo, runs),
            DataMsg::RunsUnchanged => {
                self.repos_done += 1;
                if self.repos_done >= self.repos_total {
                    self.finish_refresh();
                }
            }
            DataMsg::RepoError { repo, err } => {
                self.repos_done += 1;
                self.errors.push(format!("{repo}: {err}"));
                if self.repos_done >= self.repos_total {
                    self.finish_refresh();
                }
            }
            DataMsg::Jobs { run_id, jobs } => {
                self.jobs_cache.insert(run_id, jobs.clone());
                if self.selected_run().map(|r| r.id) == Some(run_id) {
                    // The jobs cursor is an index into this list, so remember
                    // the job it is on before the list is replaced.
                    let on = self.selected_job().map(|j| j.id);
                    self.jobs = jobs;
                    self.jobs_run_id = Some(run_id);
                    let at = self.restored_job_idx(on);
                    self.jobs_state.select(at);
                    // If we're watching a job's live steps and it just finished,
                    // pull the now-available full text logs.
                    if let Some(sv) = &self.steps_view {
                        let done = self.jobs.iter().any(|j| j.id == sv.job_id && !j.is_running());
                        if done {
                            self.pending.push(Command::FetchLogs {
                                repo: sv.repo.clone(),
                                job_id: sv.job_id,
                                title: format!("{} — {}", sv.repo, sv.job_name),
                            });
                        }
                    }
                }
            }
            DataMsg::Logs { job_id, title, text } => {
                if self.logs_cache.len() >= MAX_LOG_CACHE {
                    self.logs_cache.clear();
                }
                self.logs_cache.insert(job_id, text.clone());

                if self.pending_open_log_id == Some(job_id) {
                    self.pending_open_log_id = None;
                    let mut lv = LogsView::new(title, &text);
                    let failed = self.selected_job().is_some_and(|j| {
                        j.id == job_id
                            && matches!(j.conclusion.as_deref(), Some("failure") | Some("timed_out"))
                    });
                    if failed {
                        lv.preview_only = true;
                    }
                    // A jump from the annotations view pre-searches the offending line.
                    if let Some(q) = self.pending_log_search.take() {
                        lv.search = q;
                        lv.update_search();
                    } else if failed {
                        lv.recompute_visible();
                    }
                    self.logs = Some(lv);
                    self.steps_view = None; // text replaces the live step view
                    self.mode = Mode::Logs;
                    self.status_msg = None; // clear the "Fetching logs…" notice
                }
            }
            DataMsg::Annotations { run_id, mut items } => {
                let Some(av) = &mut self.annotations else { return };
                if av.run_id != run_id {
                    return;
                }
                // Failures first, then group by job and file for a steady order.
                items.sort_by(|a, b| {
                    a.level
                        .rank()
                        .cmp(&b.level.rank())
                        .then_with(|| a.job_name.cmp(&b.job_name))
                        .then_with(|| a.path.cmp(&b.path))
                        .then_with(|| a.start_line.cmp(&b.start_line))
                });
                av.items = items;
                av.loaded = true;
                if av.state.selected().is_none() && !av.items.is_empty() {
                    av.state.select(Some(0));
                }
            }
            DataMsg::Artifacts { run_id, artifacts } => {
                if let Some(av) = &mut self.artifacts {
                    if av.run_id == run_id {
                        av.items = artifacts;
                        av.loaded = true;
                        if av.state.selected().is_none() && !av.items.is_empty() {
                            av.state.select(Some(0));
                        }
                    }
                }
            }
            DataMsg::Tags { found } => {
                for (run_id, tag) in found {
                    // A finished run can't tag or publish anything more, so its
                    // answer is final; from a run still going it isn't.
                    let settled = self.runs.iter().find(|r| r.id == run_id).is_some_and(|r| !r.is_active());
                    self.tags.insert(run_id, TagLookup { tag, settled });
                }
            }
            DataMsg::PendingDeployments { run_id, items } => {
                let Some(av) = &mut self.approval else { return };
                if av.run_id != run_id {
                    return;
                }
                if items.is_empty() {
                    // No environment gate — this is a fork-PR approval. Drop the
                    // picker and fall back to a simple confirm.
                    let (repo, run_id) = (av.repo.clone(), av.run_id);
                    self.approval = None;
                    let label = self
                        .runs
                        .iter()
                        .find(|r| r.id == run_id)
                        .map(|r| format!("{} #{}", r.workflow_name(), r.run_number))
                        .unwrap_or_default();
                    // The picker is gone, so the answer goes back to the screen under it.
                    self.mode = self.overlay_return_mode();
                    self.ask(PendingAction::Approve { repo, run_id, label });
                    return;
                }
                // Pre-select every environment the user is allowed to approve.
                av.selected = items
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| p.current_user_can_approve)
                    .map(|(i, _)| i)
                    .collect();
                let first = items.iter().position(|p| p.current_user_can_approve).unwrap_or(0);
                av.items = items;
                av.loaded = true;
                av.state.select(Some(first));
            }
            DataMsg::Refs { repo, branches, tags } => {
                let Some(rp) = &mut self.ref_picker else { return };
                if rp.repo != repo {
                    return;
                }
                let mut items: Vec<RefItem> =
                    branches.into_iter().map(|name| RefItem { name, kind: RefKind::Branch }).collect();
                items.extend(tags.into_iter().map(|name| RefItem { name, kind: RefKind::Tag }));
                rp.items = items;
                rp.loaded = true;
                rp.recompute();
            }
            DataMsg::Workflows { repo, workflows } => {
                let mut step = None;
                if let Some(tv) = &mut self.timing {
                    if tv.repo == repo {
                        // Alphabetical, so `[` and `]` walk them in an order
                        // that doesn't change under you.
                        let mut list = workflows.clone();
                        list.sort_by_key(|w| w.name.to_lowercase());
                        tv.workflows = list;
                        step = tv.pending_step.take();
                    }
                }
                // The list was fetched because a step was asked for; take it now.
                if let Some(delta) = step {
                    self.step_timing_workflow(delta);
                }
                if let Some(d) = &mut self.dispatch {
                    if d.repo == repo {
                        d.workflows = workflows;
                        if d.wf_state.selected().is_none() && !d.workflows.is_empty() {
                            d.wf_state.select(Some(0));
                        }
                    }
                }
            }
            DataMsg::WorkflowInputs { repo, dispatchable, inputs } => {
                if let Some(d) = &mut self.dispatch {
                    if d.repo == repo && matches!(d.stage, DispatchStage::EditParams) {
                        d.fields = inputs.into_iter().map(DispatchField::from_input).collect();
                        d.dispatchable = dispatchable;
                        d.loaded = true;
                        d.field_idx = 0;
                    }
                }
            }
            DataMsg::WorkflowRuns { workflow_id, runs } => {
                self.timing_cache.insert(workflow_id, timing::points_of(&runs));
                self.fill_timing(workflow_id);
            }
            DataMsg::WorkflowRunsUnchanged { workflow_id } => self.fill_timing(workflow_id),
            DataMsg::Runners { groups } => {
                if let Some(rv) = &mut self.runners {
                    rv.set_groups(groups);
                }
            }
            DataMsg::Pr(m) => self.apply_pr(m),
            DataMsg::DispatchFailed { placeholder_id, err } => {
                let keep = self.run_to_keep();
                self.pending_dispatches.retain(|p| p.id != placeholder_id);
                self.runs.retain(|r| r.id != placeholder_id);
                self.recompute_view_keeping(keep);
                self.set_status(err, true);
            }
            DataMsg::Action(m) => self.set_status(m, false),
            DataMsg::Error(e) => self.set_status(e, true),
            DataMsg::RefreshDone => {
                self.listing_repos = false;
                self.finish_refresh();
            }
            DataMsg::Fetched(what) => {
                if let Some(n) = self.fetching.get_mut(&what) {
                    *n -= 1;
                    if *n == 0 {
                        self.fetching.remove(&what);
                    }
                }
            }
        }
    }

    /// Note a request going out for `what`.
    pub fn start_fetch(&mut self, what: Fetch) {
        *self.fetching.entry(what).or_default() += 1;
    }

    pub fn is_fetching(&self, what: &Fetch) -> bool {
        self.fetching.contains_key(what)
    }

    /// True while this repo's runs are being read.
    pub fn repo_fetching(&self, repo: &str) -> bool {
        self.listing_repos || self.is_fetching(&Fetch::Runs(repo.to_string()))
    }

    /// True while this run is being read, on its own or with its repo.
    pub fn run_fetching(&self, run: &Run) -> bool {
        self.repo_fetching(&run.repository.full_name) || self.is_fetching(&Fetch::Jobs(run.id))
    }

    /// Replace a repo's runs with a freshly read set.
    fn ingest_runs(&mut self, repo: String, runs: Vec<Run>) {
        // Read the cursor's run before the list moves under it.
        let keep = self.run_to_keep();
        let stray = self.stray_run_of(&repo);
        self.runs.retain(|r| r.repository.full_name != repo);
        self.runs.extend(runs);
        self.restore_stray_run(stray);
        self.reconcile_pending_dispatches(&repo);
        self.resort();
        self.recompute_view_keeping(keep);
    }

    fn finish_refresh(&mut self) {
        self.loading = false;
        self.resort_repos = true;
        self.last_refresh = Some(Utc::now());
        // Drop cached jobs for runs that fell out of the latest sweep so the
        // cache can't grow without bound over a long session.
        let live: HashSet<u64> = self.runs.iter().map(|r| r.id).collect();
        self.jobs_cache.retain(|id, _| live.contains(id));
        self.tags.retain(|id, _| live.contains(id));
        self.detect_run_completions();
        self.recompute_view();
        // This sweep is where a run's state turns final, so it's the moment to
        // take one last look for a tag or release it made in its closing seconds.
        self.queue_tag_lookups();
    }

    /// Compare each run's state to the previous sweep; for runs that went from
    /// queued/running to a terminal state, queue a completion notification.
    /// `run_states` is then rebuilt from the current runs (so it self-prunes).
    fn detect_run_completions(&mut self) {
        let mut finished: Vec<(String, RunState)> = Vec::new();
        for r in &self.runs {
            let now = r.state();
            let was_active = matches!(self.run_states.get(&r.id), Some(RunState::Running | RunState::Queued));
            let terminal = matches!(now, RunState::Success | RunState::Failure | RunState::Cancelled);
            if was_active && terminal {
                let label = format!("{} · {} #{}", r.repository.full_name, r.workflow_name(), r.run_number);
                finished.push((label, now));
            }
        }
        self.run_states = self.runs.iter().map(|r| (r.id, r.state())).collect();

        for (label, state) in finished {
            let (word, failed) = match state {
                RunState::Success => ("succeeded", false),
                RunState::Failure => ("failed", true),
                _ => ("cancelled", true),
            };
            self.pending.push(Command::Notify {
                title: format!("actui — run {word}"),
                body: label.clone(),
                failed,
            });
            self.set_status(format!("{label} {word}"), failed);
        }
    }

    fn resort(&mut self) {
        self.runs.sort_by_key(|r| std::cmp::Reverse(r.last_activity()));
    }

    /// Insert an optimistic placeholder run for a just-submitted dispatch so the
    /// TUI shows it as active immediately, before GitHub registers the real run.
    /// Returns the placeholder id, which the `Dispatch` command carries back so a
    /// failed dispatch can remove it.
    pub(crate) fn push_dispatch_placeholder(
        &mut self,
        repo: &str,
        workflow_id: u64,
        workflow_name: &str,
        git_ref: &str,
    ) -> u64 {
        self.next_placeholder_id += 1;
        let id = self.next_placeholder_id;
        let now = Utc::now();
        let run = Run {
            id,
            name: Some(workflow_name.to_string()),
            display_title: "manual dispatch".to_string(),
            head_branch: Some(git_ref.to_string()),
            head_sha: String::new(),
            run_number: 0,
            workflow_id,
            event: "workflow_dispatch".to_string(),
            status: "in_progress".to_string(),
            conclusion: None,
            html_url: String::new(),
            created_at: now,
            updated_at: now,
            run_started_at: Some(now),
            actor: Some(Actor { login: self.user.clone() }),
            repository: RunRepo { full_name: repo.to_string() },
        };
        let keep = self.run_to_keep();
        self.runs.push(run.clone());
        self.pending_dispatches.push(run);
        self.resort();
        self.recompute_view_keeping(keep);
        id
    }

    fn is_placeholder(&self, id: u64) -> bool {
        self.pending_dispatches.iter().any(|p| p.id == id)
    }

    /// Reconcile this repo's placeholders against a fresh refresh: a placeholder
    /// is dropped once the real run shows up (matched by workflow id, newer than
    /// the dispatch) or once it ages out; otherwise it is re-injected so it
    /// survives the refresh that just wiped this repo's runs. The id, not the
    /// name: a workflow with `run-name:` names its runs differently.
    fn reconcile_pending_dispatches(&mut self, repo: &str) {
        let now = Utc::now();
        let slack = chrono::Duration::minutes(2);
        let runs = &self.runs;
        self.pending_dispatches.retain(|p| {
            if p.repository.full_name != repo {
                return true; // a different repo's refresh — leave it untouched
            }
            let confirmed = runs.iter().any(|r| {
                r.id != p.id
                    && r.repository.full_name == p.repository.full_name
                    && r.workflow_id == p.workflow_id
                    && r.created_at >= p.created_at - slack
            });
            !confirmed && now - p.created_at < DISPATCH_TTL
        });
        for p in &self.pending_dispatches {
            if p.repository.full_name == repo {
                self.runs.push(p.clone());
            }
        }
    }

    /// Ask again for the runs of each repo with a dispatch GitHub hasn't shown
    /// us yet, so the real run replaces its placeholder within seconds rather
    /// than at the next sweep. A placeholder past `DISPATCH_TTL` is dropped
    /// here too: its repo's list may never change again to reconcile it.
    pub fn queue_dispatch_pickup(&mut self) {
        let now = Utc::now();
        let expired: Vec<u64> = self
            .pending_dispatches
            .iter()
            .filter(|p| now - p.created_at >= DISPATCH_TTL)
            .map(|p| p.id)
            .collect();
        if !expired.is_empty() {
            let keep = self.run_to_keep();
            self.pending_dispatches.retain(|p| !expired.contains(&p.id));
            self.runs.retain(|r| !expired.contains(&r.id));
            self.recompute_view_keeping(keep);
        }
        let mut repos: Vec<String> =
            self.pending_dispatches.iter().map(|p| p.repository.full_name.clone()).collect();
        repos.sort();
        repos.dedup();
        for repo in repos {
            self.pending.push(Command::FetchRuns { repo });
        }
    }

    pub fn has_pending_dispatch(&self) -> bool {
        !self.pending_dispatches.is_empty()
    }

    /// Hand a workflow's runs to the chart, if that's still the one on screen.
    /// A fresh fetch and a `304` both land here: the cache is what makes the
    /// unchanged answer usable, since re-opening a workflow we have already
    /// read gets no body back.
    fn fill_timing(&mut self, workflow_id: u64) {
        let Some(history) = self.timing_cache.get(&workflow_id) else { return };
        let Some(tv) = &mut self.timing else { return };
        if tv.workflow_id == workflow_id {
            tv.set_history(history.clone());
        }
    }

    /// The run the cursor must stay on when the list is rebuilt, if any.
    fn run_to_keep(&self) -> Option<u64> {
        match self.cursor_hold {
            CursorHold::TopRow => None,
            CursorHold::PickedRun => self.selected_run().map(|r| r.id),
        }
    }

    pub fn recompute_view(&mut self) {
        let keep = self.run_to_keep();
        self.recompute_view_keeping(keep);
    }

    /// Rebuild the view, putting the cursor back on run `keep`.
    ///
    /// A caller that changes `runs` must read that id *before* it does: `view`
    /// holds indices into `runs`, so the moment `runs` is rewritten they point
    /// at whatever moved into those rows, and asking for "the selected run"
    /// then names a different one — which is how the cursor used to jump on a
    /// sweep, taking the whole detail pane with it.
    fn recompute_view_keeping(&mut self, keep: Option<u64>) {
        // Landing on a repo asks for more of its history than the sweep keeps.
        let scope = self.repos.scope().map(str::to_string);
        if scope != self.scoped_repo {
            self.scoped_repo.clone_from(&scope);
            self.runs_fetch_due = scope.map(|repo| (Instant::now(), repo));
        }
        let prev_id = keep;
        let resort = std::mem::take(&mut self.resort_repos);
        self.repos.rebuild(&self.runs, resort, &self.state);
        let q = self.search.to_lowercase();
        // The run a PR's check led to shows whatever the filters say.
        let jumped = self.prs.jump.as_ref().map(|j| j.run_id);
        self.view = self
            .runs
            .iter()
            .enumerate()
            .filter(|(_, r)| jumped == Some(r.id) || self.repos.in_scope(&r.repository.full_name))
            .filter(|(_, r)| jumped == Some(r.id) || self.filter.matches(r.state()))
            .filter(|(_, r)| {
                if q.is_empty() || jumped == Some(r.id) {
                    return true;
                }
                fuzzy(&r.repository.full_name, &q)
                    || fuzzy(r.title(), &q)
                    || fuzzy(r.workflow_name(), &q)
                    || fuzzy(r.head_branch.as_deref().unwrap_or(""), &q)
            })
            .map(|(i, _)| i)
            .collect();

        // Preserve selection on the same run if it survived the filter.
        let new_sel = prev_id
            .and_then(|id| self.view.iter().position(|&i| self.runs[i].id == id))
            .or(if self.view.is_empty() { None } else { Some(0) });
        self.table_state.select(new_sel);
        self.sync_jobs_for_selection();
    }

    /// When the selected run changes, show cached jobs immediately (if any) and
    /// request a fresh copy. The cache matters because the conditional refetch
    /// returns `304` for a run we've already loaded — without it the list would
    /// be stuck empty on re-selection.
    fn sync_jobs_for_selection(&mut self) {
        let Some((run_id, repo)) = self.selected_run().map(|r| (r.id, r.repository.full_name.clone())) else {
            self.jobs.clear();
            self.jobs_run_id = None;
            return;
        };
        if self.jobs_run_id == Some(run_id) {
            return;
        }
        match self.jobs_cache.get(&run_id) {
            Some(cached) => {
                self.jobs = cached.clone();
                self.jobs_run_id = Some(run_id);
                // This is a run switch (guarded above), so reset the selection
                // rather than keeping the previous run's job index.
                if self.jobs.is_empty() {
                    self.jobs_state.select(None);
                } else {
                    self.jobs_state.select(Some(default_job_idx(&self.jobs)));
                }
            }
            None => {
                self.jobs.clear();
                self.jobs_state.select(None);
                self.jobs_run_id = None;
            }
        }
        // Always refresh (304 keeps the cache; Modified updates it) — but
        // debounced, so skimming the list doesn't fetch every row passed. A
        // placeholder's id is ours, not GitHub's, so asking about it would only
        // raise a 404 for a run that doesn't exist yet.
        if !self.is_placeholder(run_id) {
            self.jobs_fetch_due = Some((Instant::now(), repo, run_id));
        }
    }

    /// Issue the debounced jobs fetch now (the selection settled by intent,
    /// e.g. the user drilled into the jobs pane or opened logs).
    pub(crate) fn flush_jobs_fetch(&mut self) {
        if let Some((_, repo, run_id)) = self.jobs_fetch_due.take() {
            // The selection settled on this repo — that counts as using it.
            self.state.record(&repo);
            self.pending.push(Command::FetchJobs { repo, run_id });
        }
    }

    /// Settle the layout for a terminal this wide: whether the body is one pane
    /// at a time, where the repos list goes, and pane widths that still leave
    /// the runs table room. Keeps the runs list in step too — a list you can't
    /// reach must not scope anything.
    pub fn sync_layout(&mut self, term_width: u16, term_height: u16) {
        self.term_width = term_width;
        self.term_height = term_height;
        self.compact = match self.layout {
            Layout::Wide => false,
            Layout::Compact => true,
            Layout::Auto => term_width < COMPACT_WIDTH,
        };
        // The live-steps pane is a fourth column, so it counts towards the room
        // the sidebar needs to earn its place — at its narrowest, since the
        // clamp below will squeeze it to fit.
        let steps = self.steps_pane_open();
        let sidebar =
            !self.compact && self.repos.visible && term_width >= self.panes.sidebar + min_body(steps);
        if !self.compact {
            self.panes.clamp(term_width, sidebar, steps);
        }
        // With no room for a column beside the runs, the repos list still gets a
        // screen of its own, so `p` is never a dead key.
        let placement = match (self.repos.visible, sidebar) {
            (false, _) => Placement::Hidden,
            (true, true) => Placement::Sidebar,
            (true, false) => Placement::Screen,
        };
        let changed = placement != self.repos.placement;
        self.repos.placement = placement;
        // The cursor cannot sit on a list that isn't there — that would leave the
        // runs drawn under hints for the repos.
        if placement == Placement::Hidden && self.focus == Focus::Repos {
            self.focus = Focus::Runs;
        }
        if changed {
            self.recompute_view();
        }
    }

    /// Whether the chrome is one line rather than a boxed header: on a phone
    /// every row belongs to the list, and so it does in a wide window a few rows
    /// tall, where a four-row header is most of the screen.
    pub fn slim(&self) -> bool {
        self.compact || self.term_height < 12
    }

    /// Whether the repos list is what you're looking at right now: the sidebar,
    /// or the screen the cursor happens to be on.
    pub fn repos_on_screen(&self) -> bool {
        self.repos.placement.is_sidebar()
            || (self.repos.placement == Placement::Screen && self.focus == Focus::Repos)
    }

    /// Whether the live-steps pane is up, which changes how the body splits.
    pub fn steps_pane_open(&self) -> bool {
        self.mode == Mode::Logs && self.steps_view.is_some()
    }

    /// Take the layout you just set into the state. Only your own changes go
    /// in: a narrow window squeezes the panes too, and that shouldn't stick.
    pub fn remember_layout(&mut self) {
        self.panes.store(&mut self.state);
    }

    /// Write the layout and the repo use history if either changed. Called
    /// every second, so a session that ends without quitting (the window
    /// closed, a crash) still keeps them.
    pub fn save_state(&mut self) {
        self.state.save();
    }

    pub fn counts(&self) -> (usize, usize, usize, usize) {
        let mut running = 0;
        let mut queued = 0;
        let mut failed = 0;
        let mut success = 0;
        for r in &self.runs {
            match r.state() {
                RunState::Running => running += 1,
                RunState::Queued => queued += 1,
                RunState::Failure => failed += 1,
                RunState::Success => success += 1,
                _ => {}
            }
        }
        (running, queued, failed, success)
    }

    /// Distinct org owners seen across the loaded runs (excluding the user's own
    /// repos) — seeds the runners view so it shows the orgs you actually watch,
    /// even before `/user/orgs` resolves.
    pub(crate) fn candidate_orgs(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for r in &self.runs {
            if let Some((owner, _)) = r.repository.full_name.split_once('/') {
                if owner.eq_ignore_ascii_case(&self.user) {
                    continue;
                }
                if seen.insert(owner.to_lowercase()) {
                    out.push(owner.to_string());
                }
            }
        }
        out
    }

    /// Advance time-driven state. Returns true when something visible changed,
    /// so the main loop can skip redrawing on idle ticks.
    pub fn tick(&mut self) -> bool {
        let mut dirty = false;
        // A dispatch we haven't seen come back and a run in progress both spin
        // in the runs list, so the frames have to keep coming even when
        // nothing is loading.
        let running = self.runs.iter().any(|r| r.state() == RunState::Running);
        if self.loading || self.any_pending() || running {
            self.spinner = (self.spinner + 1) % 10;
            dirty = true;
        }
        // Expire stale status messages so the footer never shows outdated info.
        if let Some((_, _, at)) = &self.status_msg {
            if at.elapsed() >= STATUS_TTL {
                self.status_msg = None;
                dirty = true;
            }
        }
        // A repo name too long for the sidebar slides past; that needs frames.
        if self.repos.tick() {
            dirty = true;
        }
        // Fire the debounced deeper read once the scope has settled.
        if self.runs_fetch_due.as_ref().is_some_and(|(at, _)| at.elapsed() >= SCOPE_FETCH_DEBOUNCE) {
            if let Some((_, repo)) = self.runs_fetch_due.take() {
                self.set_status(format!("Reading more of {repo}…"), false);
                self.pending.push(Command::FetchRuns { repo });
                dirty = true;
            }
        }
        // Fire the debounced jobs fetch once the selection has settled.
        if self.jobs_fetch_due.as_ref().is_some_and(|(at, _, _)| at.elapsed() >= JOBS_FETCH_DEBOUNCE) {
            self.flush_jobs_fetch();
        }

        // Track selected job changes for background log pre-fetching
        let current_sel_job_id = self.selected_job().map(|j| j.id);
        if current_sel_job_id != self.last_selected_job_id {
            self.last_selected_job_id = current_sel_job_id;
            if let Some(job) = self.selected_job() {
                if !job.is_running() && !self.logs_cache.contains_key(&job.id) {
                    self.logs_fetch_due = Some((Instant::now(), job.id));
                } else {
                    self.logs_fetch_due = None;
                }
            } else {
                self.logs_fetch_due = None;
            }
        }

        // Fire the debounced logs fetch once the selection has settled.
        if let Some((at, job_id)) = self.logs_fetch_due {
            if at.elapsed() >= std::time::Duration::from_millis(300) {
                self.logs_fetch_due = None;
                if let Some(repo) = self.selected_run().map(|r| r.repository.full_name.clone()) {
                    if let Some(job) = self.selected_job() {
                        if job.id == job_id {
                            let title = format!("{} — {}", repo, job.name);
                            self.pending.push(Command::FetchLogs { repo, job_id, title });
                        }
                    }
                }
            }
        }

        dirty
    }

    // -- polling, refresh queueing & accessors -------------------------------

    /// Broad sweep: re-list every watched repo's runs, plus the selected run's
    /// jobs. Runs on the slow cadence.
    pub fn queue_broad_refresh(&mut self) {
        if self.loading {
            return;
        }
        self.pending.push(Command::Refresh { deep: self.repos.scope().map(str::to_string) });
        if !self.prs.paused {
            self.pending.push(Command::Pr(PrCommand::FetchList));
        }
        self.queue_selected_jobs();
    }

    /// True while a dispatch is still waiting for GitHub to register its run.
    pub fn any_pending(&self) -> bool {
        self.runs.iter().any(Run::is_pending)
    }

    /// True when any run (not just the selected one) is queued/in progress.
    pub fn any_run_active(&self) -> bool {
        self.runs.iter().any(Run::is_active)
    }

    /// Focused poll for the fast cadence: refresh jobs for the active runs (up
    /// to `MAX_ACTIVE_POLL`), so every in-flight run stays current — not only the
    /// selected one. Bounded to keep the request burst small.
    pub fn queue_focused_refresh(&mut self) {
        let active: Vec<(String, u64)> = self
            .runs
            .iter()
            .filter(|r| r.is_active())
            .filter(|r| !self.is_placeholder(r.id))
            .take(MAX_ACTIVE_POLL)
            .map(|r| (r.repository.full_name.clone(), r.id))
            .collect();
        for (repo, run_id) in active {
            self.pending.push(Command::FetchJobs { repo, run_id });
        }
        // Riding this cadence is what makes a tag or release show up mid-run,
        // the moment the workflow makes it.
        self.queue_tag_lookups();
    }

    /// When the live step view is open on a still-running job, the run whose
    /// jobs feed it. Used to poll that one run on a tight cadence so steps
    /// advance near real-time instead of on the slower focused interval.
    pub fn live_steps_run(&self) -> Option<(String, u64)> {
        if self.mode != Mode::Logs {
            return None;
        }
        let sv = self.steps_view.as_ref()?;
        let run_id = self.jobs_run_id?;
        let running = self.jobs.iter().any(|j| j.id == sv.job_id && j.is_running());
        running.then(|| (sv.repo.clone(), run_id))
    }

    /// Queue a jobs fetch for the run feeding the open live step view, if any.
    pub fn queue_live_steps_refresh(&mut self) {
        if let Some((repo, run_id)) = self.live_steps_run() {
            self.pending.push(Command::FetchJobs { repo, run_id });
        }
    }

    fn queue_selected_jobs(&mut self) {
        if let Some(run) = self.selected_run() {
            self.pending.push(Command::FetchJobs { repo: run.repository.full_name.clone(), run_id: run.id });
        }
    }

    /// Steps of the job the step-view is pinned to (read live from `jobs`).
    pub fn steps_view_steps(&self) -> &[Step] {
        match &self.steps_view {
            Some(sv) => {
                self.jobs.iter().find(|j| j.id == sv.job_id).map(|j| j.steps.as_slice()).unwrap_or(&[])
            }
            None => &[],
        }
    }

    pub fn selected_job(&self) -> Option<&Job> {
        let i = self.jobs_state.selected()?;
        self.jobs.get(i)
    }

    /// Where the jobs cursor belongs once the list has changed: back on the job
    /// it was on, else the default pick — and never past the end, which is how
    /// a shrinking list used to leave it pointing at nothing.
    fn restored_job_idx(&self, was: Option<u64>) -> Option<usize> {
        if self.jobs.is_empty() {
            return None;
        }
        Some(
            was.and_then(|id| self.jobs.iter().position(|j| j.id == id))
                .unwrap_or_else(|| default_job_idx(&self.jobs)),
        )
    }
}

/// Default jobs-list selection: the first failed/timed-out job when there is
/// one — it's the reason the user drilled in — else the first job.
fn default_job_idx(jobs: &[Job]) -> usize {
    jobs.iter()
        .position(|j| matches!(j.conclusion.as_deref(), Some("failure") | Some("timed_out")))
        .unwrap_or(0)
}

/// Case-insensitive subsequence match: every char of `needle` (already
/// lowercased) appears in `haystack`, in order. Empty needle always matches.
fn fuzzy(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let mut chars = haystack.chars().flat_map(char::to_lowercase);
    needle.chars().all(|nc| chars.any(|hc| hc == nc))
}

fn list_move(state: &mut ListState, len: usize, delta: i32) {
    if len == 0 {
        return;
    }
    let cur = state.selected().unwrap_or(0) as i32;
    let next = (cur + delta).clamp(0, len as i32 - 1) as usize;
    state.select(Some(next));
}

/// Jump a list selection to the top or bottom; a no-op when the list is empty.
fn list_jump(state: &mut ListState, len: usize, top: bool) {
    if len > 0 {
        state.select(Some(if top { 0 } else { len - 1 }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_in(repo: &str, id: u64) -> Run {
        Run {
            repository: crate::github::RunRepo { full_name: repo.into() },
            ..run_with(id, "completed", Some("success"))
        }
    }

    fn run_with(id: u64, status: &str, conclusion: Option<&str>) -> Run {
        Run {
            id,
            name: Some("CI".into()),
            display_title: "fix".into(),
            head_branch: Some("main".into()),
            head_sha: "a1b2c3d".into(),
            run_number: 7,
            workflow_id: 11,
            event: "push".into(),
            status: status.into(),
            conclusion: conclusion.map(|c| c.into()),
            html_url: "http://x".into(),
            created_at: Utc::now(),
            updated_at: Utc::now(),
            run_started_at: None,
            actor: None,
            repository: crate::github::RunRepo { full_name: "org/api".into() },
        }
    }

    #[test]
    fn notifies_only_on_active_to_terminal_transition() {
        let mut app = App::new(&Config::default());
        // First sweep: run is in progress — establishes the baseline, no notify.
        app.runs = vec![run_with(1, "in_progress", None)];
        app.detect_run_completions();
        assert!(app.pending.is_empty(), "no notification on first sighting");

        // Second sweep: same run now succeeded → one completion notification.
        app.runs = vec![run_with(1, "completed", Some("success"))];
        app.detect_run_completions();
        assert!(
            app.pending.iter().any(|c| matches!(c, Command::Notify { failed: false, .. })),
            "expected a success notification"
        );

        // Third sweep: unchanged terminal state → no repeat notification.
        app.pending.clear();
        app.detect_run_completions();
        assert!(app.pending.is_empty(), "terminal state shouldn't re-notify");
    }

    #[test]
    fn needs_approval_only_for_held_runs() {
        assert!(run_with(1, "waiting", None).needs_approval()); // env deployment gate
        assert!(run_with(1, "action_required", None).needs_approval()); // fork PR
        assert!(run_with(1, "completed", Some("action_required")).needs_approval());
        assert!(!run_with(1, "queued", None).needs_approval());
        assert!(!run_with(1, "in_progress", None).needs_approval());
        assert!(!run_with(1, "completed", Some("success")).needs_approval());
    }

    #[test]
    fn no_notification_for_run_already_finished_when_first_seen() {
        let mut app = App::new(&Config::default());
        // A run we never watched as active appears already-successful: stay quiet.
        app.runs = vec![run_with(2, "completed", Some("success"))];
        app.detect_run_completions();
        assert!(app.pending.is_empty());
    }

    #[test]
    fn repo_scope_limits_the_runs_view() {
        let mut app = App::new(&Config::default());
        app.repos.placement = Placement::Sidebar;
        app.runs = vec![run_in("org/api", 1), run_in("org/web", 2)];
        app.recompute_view();
        assert_eq!(app.view.len(), 2, "the All repos row shows everything");

        assert!(app.repos.select_repo("org/web"));
        app.recompute_view();
        assert_eq!(app.view.len(), 1);
        assert_eq!(app.runs[app.view[0]].repository.full_name, "org/web");

        // A hidden repos list must not filter the list of runs.
        app.repos.placement = Placement::Hidden;
        app.recompute_view();
        assert_eq!(app.view.len(), 2);
    }

    #[test]
    fn scoping_to_a_repo_asks_for_more_of_its_history() {
        let mut app = App::new(&Config::default());
        app.repos.placement = Placement::Sidebar;
        app.runs = vec![run_in("org/api", 1), run_in("org/web", 2)];
        app.recompute_view();
        assert!(app.pending.is_empty());

        assert!(app.repos.select_repo("org/web"));
        app.recompute_view();
        // Debounced: walking down the sidebar mustn't pull a page per repo.
        assert!(app.pending.is_empty(), "not until the scope settles");
        app.runs_fetch_due = Some((Instant::now() - SCOPE_FETCH_DEBOUNCE, "org/web".into()));
        app.tick();
        assert!(matches!(
            app.pending.last(),
            Some(Command::FetchRuns { repo }) if repo == "org/web"
        ));

        // And the sweep keeps reading that repo deeper than the rest.
        app.pending.clear();
        app.loading = false; // a sweep is only queued when one isn't running
        app.queue_broad_refresh();
        assert!(matches!(
            app.pending.first(),
            Some(Command::Refresh { deep: Some(repo) }) if repo == "org/web"
        ));
    }

    #[test]
    fn sidebar_lists_watched_repos_that_have_no_runs() {
        let mut app = App::new(&Config::default());
        app.apply(DataMsg::Repos(vec!["org/api".into(), "org/quiet".into()]));
        app.runs = vec![run_in("org/api", 1)];
        app.recompute_view();
        assert!(app.repos.rows.iter().any(|r| r.name == "org/quiet"));
    }

    #[test]
    fn config_warnings_outlast_each_sweep() {
        let unknown = crate::config::Warning::UnknownKey {
            key: "concurreny".into(),
            suggestion: Some("concurrency".into()),
        };
        let cfg = Config { warnings: vec![unknown.clone()], ..Config::default() };
        let mut app = App::new(&cfg);
        assert_eq!(app.errors, [unknown.to_string()]);

        app.apply(DataMsg::Repos(vec!["org/api".into()]));
        app.apply(DataMsg::RepoError { repo: "org/api".into(), err: "404".into() });
        assert_eq!(app.errors, [unknown.to_string(), "org/api: 404".to_string()]);

        // The next sweep drops the last one's errors, not the config's.
        app.apply(DataMsg::Repos(vec!["org/api".into()]));
        assert_eq!(app.errors, [unknown.to_string()]);
    }

    #[test]
    fn pinned_repos_lead_and_the_rest_are_alphabetical() {
        let cfg = Config { pinned: vec!["org/zeta".into()], ..Config::default() };
        let mut app = App::new(&cfg);
        app.state = State::default(); // ignore this machine's history
        app.repos.set_known(vec!["org/web".into(), "org/Api".into(), "org/zeta".into(), "org/infra".into()]);
        // Using a repo must not move it: the order is the same either way.
        app.state.record("org/web");
        app.recompute_view();

        let order: Vec<&str> = app.repos.rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(order, ["org/zeta", "org/Api", "org/infra", "org/web"]);
    }

    #[test]
    fn sort_used_puts_the_repos_you_work_in_on_top() {
        let cfg = Config { sort: "used".into(), ..Config::default() };
        let mut app = App::new(&cfg);
        app.state = State::default();
        app.repos.set_known(vec!["org/api".into(), "org/web".into()]);
        app.state.record("org/web");
        app.recompute_view();
        assert_eq!(app.repos.rows[0].name, "org/web");

        // Under `used` the order settles on refresh, not mid-scroll.
        app.state.record("org/api");
        app.recompute_view();
        assert_eq!(app.repos.rows[0].name, "org/web", "it holds while you navigate");
        app.finish_refresh();
        assert_eq!(app.repos.rows[0].name, "org/api");
    }

    #[test]
    fn dispatch_from_the_sidebar_targets_a_repo_with_no_runs() {
        use crossterm::event::{KeyCode, KeyEvent};

        let mut app = App::new(&Config::default());
        app.repos.placement = Placement::Sidebar;
        app.apply(DataMsg::Repos(vec!["org/quiet".into()]));
        app.recompute_view();
        app.focus = Focus::Repos;
        assert!(app.repos.select_repo("org/quiet"));

        app.handle_key(KeyEvent::from(KeyCode::Char('d')));
        assert!(matches!(app.mode, Mode::Dispatch));
        assert_eq!(app.dispatch.as_ref().map(|d| d.repo.as_str()), Some("org/quiet"));
    }

    #[test]
    fn fuzzy_subsequence_matching() {
        assert!(fuzzy("org/api-server", "apisrv")); // chars in order, gaps ok
        assert!(fuzzy("Deploy", "dep")); // case-insensitive
        assert!(fuzzy("anything", "")); // empty needle matches
        assert!(!fuzzy("api", "apii")); // needle longer / not a subsequence
        assert!(!fuzzy("build", "lib")); // out of order
    }

    fn job(id: u64) -> Job {
        job_full(id, "build", Some("success"))
    }

    fn job_full(id: u64, name: &str, conclusion: Option<&str>) -> Job {
        Job {
            id,
            name: name.into(),
            status: "completed".into(),
            html_url: String::new(),
            check_run_url: format!("https://api.github.com/repos/org/api/check-runs/{id}"),
            conclusion: conclusion.map(Into::into),
            started_at: None,
            completed_at: None,
            steps: Vec::new(),
            runner: Default::default(),
        }
    }

    /// A placeholder stands in for a run GitHub has not registered; its id is
    /// ours, not GitHub's, so asking for its jobs can only 404.
    #[test]
    fn a_placeholder_run_is_not_asked_for_jobs() {
        let mut app = App::new(&Config::default());
        app.user = "you".into();
        let id = app.push_dispatch_placeholder("org/api", 11, "CI", "main");
        let at = app.view.iter().position(|&i| app.runs[i].id == id).unwrap();
        app.table_state.select(Some(at));
        app.sync_jobs_for_selection();
        app.pending.clear();
        app.flush_jobs_fetch();
        assert!(
            !app.pending.iter().any(|c| matches!(c, Command::FetchJobs { .. })),
            "no request for a run that does not exist yet"
        );
    }

    /// The same hazard one level down: the jobs pane's cursor is an index too,
    /// so a refreshed job list must not slide a different job under it.
    #[test]
    fn a_refreshed_job_list_keeps_the_cursor_on_its_job() {
        let mut app = App::new(&Config::default());
        app.runs = vec![run_with(1, "in_progress", None)];
        app.recompute_view();
        app.apply(DataMsg::Jobs {
            run_id: 1,
            jobs: vec![job_full(10, "build", None), job_full(11, "test", None)],
        });
        app.jobs_state.select(Some(1));
        assert_eq!(app.selected_job().unwrap().name, "test");

        // A re-run puts a fresh job at the head of the list.
        app.apply(DataMsg::Jobs {
            run_id: 1,
            jobs: vec![job_full(12, "lint", None), job_full(10, "build", None), job_full(11, "test", None)],
        });
        assert_eq!(app.selected_job().unwrap().name, "test", "still on the same job");

        // And when that job goes away entirely, the cursor lands somewhere real
        // rather than pointing past the end of the list.
        app.apply(DataMsg::Jobs { run_id: 1, jobs: vec![job_full(12, "lint", None)] });
        assert!(app.selected_job().is_some(), "never left pointing at nothing");
    }

    /// A sweep must not move the cursor onto a different run. `view` holds
    /// indices into `runs`, so the moment a sweep rewrites `runs` those indices
    /// point at whatever now sits there — and reading the selection through
    /// them afterwards names the wrong run.
    #[test]
    fn a_sweep_that_reorders_the_list_keeps_the_cursor_on_its_run() {
        let mut app = App::new(&Config::default());
        let at = |id: u64, secs: i64| Run {
            updated_at: Utc::now() - chrono::Duration::seconds(secs),
            ..run_in("org/api", id)
        };
        app.runs = vec![at(1, 30), at(2, 20), at(3, 10)];
        app.resort(); // newest first: 3, 2, 1
        app.recompute_view();
        app.select_idx(1);
        assert_eq!(app.selected_run().unwrap().id, 2, "the cursor is on run 2");

        // The sweep brings a newer run, which lands above the others and shifts
        // every index down by one.
        app.apply(DataMsg::RunsOnly {
            repo: "org/api".into(),
            runs: vec![at(4, 0), at(3, 10), at(2, 20), at(1, 30)],
        });
        assert_eq!(app.selected_run().unwrap().id, 2, "and stays on run 2");
        assert_eq!(
            app.jobs_run_id.or(Some(2)),
            Some(app.selected_run().unwrap().id),
            "the jobs pane is never left showing another run's jobs"
        );
    }

    /// The first load arrives one repo at a time, and a later repo's newer runs
    /// sort above the ones already shown. Until the user picks a run, the
    /// cursor stays on the first row instead of riding down with the run it
    /// happened to land on.
    #[test]
    fn runs_arriving_before_a_pick_leave_the_cursor_on_the_top_row() {
        let mut app = App::new(&Config::default());
        let at = |repo: &str, id: u64, secs: i64| Run {
            updated_at: Utc::now() - chrono::Duration::seconds(secs),
            ..run_in(repo, id)
        };
        app.apply(DataMsg::RunsOnly { repo: "org/api".into(), runs: vec![at("org/api", 1, 30)] });
        assert_eq!(app.table_state.selected(), Some(0));

        app.apply(DataMsg::RunsOnly { repo: "org/web".into(), runs: vec![at("org/web", 2, 10)] });
        assert_eq!(app.table_state.selected(), Some(0), "still on the top row");
        assert_eq!(app.selected_run().unwrap().id, 2, "which is now the newer run");
    }

    #[test]
    fn recompute_view_preserves_selection_by_run_id() {
        let mut app = App::new(&Config::default());
        app.runs = vec![
            run_with(1, "in_progress", None),          // Running
            run_with(2, "completed", Some("success")), // Success
            run_with(3, "completed", Some("failure")), // Failure
        ];
        app.recompute_view();
        // Select a run that is NOT at index 0, so preservation is distinguishable
        // from the fall-back-to-0 path.
        app.select_idx(1);
        assert_eq!(app.selected_run().unwrap().id, 2);

        // (a) A filter that keeps the selected run: selection stays on run 2.
        app.filter = Filter::Success;
        app.recompute_view();
        assert_eq!(app.selected_run().unwrap().id, 2);

        // (b) A filter that excludes it: selection falls back to the first row.
        app.filter = Filter::Running;
        app.recompute_view();
        assert_eq!(app.selected_run().unwrap().id, 1);

        // (c) A filter matching nothing: selection becomes None.
        app.filter = Filter::Queued;
        app.recompute_view();
        assert!(app.selected_run().is_none());
    }

    #[test]
    fn sync_jobs_serves_cache_on_hit_and_clears_on_miss() {
        // Hit: a cached run shows its jobs immediately and still queues a
        // refetch — debounced until the selection settles (or is flushed).
        let mut hit = App::new(&Config::default());
        hit.runs = vec![run_with(1, "in_progress", None)];
        hit.jobs_cache.insert(1, vec![job(10)]);
        hit.recompute_view();
        assert_eq!(hit.jobs.len(), 1);
        assert_eq!(hit.jobs_run_id, Some(1));
        assert!(
            !hit.pending.iter().any(|c| matches!(c, Command::FetchJobs { .. })),
            "the refetch is debounced, not immediate"
        );
        hit.flush_jobs_fetch();
        assert!(hit.pending.iter().any(|c| matches!(c, Command::FetchJobs { run_id: 1, .. })));

        // Miss: an uncached run clears the list but still queues a refetch.
        let mut miss = App::new(&Config::default());
        miss.runs = vec![run_with(2, "in_progress", None)];
        miss.recompute_view();
        assert!(miss.jobs.is_empty());
        assert_eq!(miss.jobs_state.selected(), None);
        assert_eq!(miss.jobs_run_id, None);
        miss.flush_jobs_fetch();
        assert!(miss.pending.iter().any(|c| matches!(c, Command::FetchJobs { run_id: 2, .. })));

        // The flush consumes the pending fetch: a second flush is a no-op.
        let before = miss.pending.len();
        miss.flush_jobs_fetch();
        assert_eq!(miss.pending.len(), before);
    }

    #[test]
    fn drilling_into_a_failed_run_preselects_the_failed_job() {
        let mut app = App::new(&Config::default());
        app.runs = vec![run_with(1, "completed", Some("failure"))];
        app.jobs_cache.insert(
            1,
            vec![
                job_full(10, "build", Some("success")),
                job_full(11, "test", Some("failure")),
                job_full(12, "lint", Some("success")),
            ],
        );
        app.recompute_view();
        assert_eq!(
            app.jobs_state.selected(),
            Some(1),
            "selection should land on the failed job, not the first"
        );

        // With nothing failed, the first job is selected as before.
        let mut ok = App::new(&Config::default());
        ok.runs = vec![run_with(2, "completed", Some("success"))];
        ok.jobs_cache.insert(2, vec![job(20), job(21)]);
        ok.recompute_view();
        assert_eq!(ok.jobs_state.selected(), Some(0));
    }

    fn tag(name: &str, released: bool) -> RunTag {
        RunTag {
            url: format!("http://x/releases/tag/{name}"),
            name: name.into(),
            released,
            title: None,
            prerelease: false,
        }
    }

    /// Put the app on run `id` with nothing queued.
    fn app_on_run(run: Run) -> App {
        let mut app = App::new(&Config::default());
        app.runs = vec![run];
        app.recompute_view();
        app.table_state.select(Some(0));
        app.pending.clear();
        app
    }

    fn asked_for_tag(app: &App) -> bool {
        app.pending.iter().any(|c| matches!(c, Command::FetchTags { .. }))
    }

    #[test]
    fn keeps_looking_for_a_release_until_the_run_finishes() {
        let mut app = app_on_run(run_with(1, "in_progress", None));
        app.queue_tag_lookups();
        assert!(asked_for_tag(&app), "a running run is asked about");

        // Nothing published yet — but the run is still going, so ask again.
        app.pending.clear();
        app.apply(DataMsg::Tags { found: vec![(1, None)] });
        assert_eq!(app.selected_tag().map(|t| t.name.clone()), None);
        app.queue_tag_lookups();
        assert!(asked_for_tag(&app), "an unfinished run is asked again");

        // The workflow publishes it mid-run: it shows, and we stop asking.
        app.pending.clear();
        app.apply(DataMsg::Tags { found: vec![(1, Some(tag("v0.4.0", true)))] });
        assert_eq!(app.selected_tag().unwrap().name, "v0.4.0");
        app.queue_tag_lookups();
        assert!(!asked_for_tag(&app), "a release we have isn't asked about again");
    }

    #[test]
    fn a_finished_run_with_no_release_is_asked_once_and_left_alone() {
        let mut app = app_on_run(run_with(1, "completed", Some("success")));
        app.queue_tag_lookups();
        assert!(asked_for_tag(&app));

        app.pending.clear();
        app.apply(DataMsg::Tags { found: vec![(1, None)] });
        app.queue_tag_lookups();
        assert!(!asked_for_tag(&app), "a finished run can't publish anything more");
    }

    #[test]
    fn a_run_that_finishes_empty_handed_gets_one_last_look() {
        // The release can land in a run's closing seconds, so a "no release"
        // read while it was still going must not settle the question.
        let mut app = app_on_run(run_with(1, "in_progress", None));
        app.apply(DataMsg::Tags { found: vec![(1, None)] });

        app.runs = vec![run_with(1, "completed", Some("success"))];
        app.pending.clear();
        app.queue_tag_lookups();
        assert!(asked_for_tag(&app));
    }

    #[test]
    fn release_lookups_batch_per_repo_and_cap_the_burst() {
        let mut app = App::new(&Config::default());
        // Two runs in each of ten repos — more repos than one pass will take.
        app.runs = (0..20).map(|i| run_in(&format!("org/repo-{:02}", i / 2), i)).collect();
        app.recompute_view();
        app.pending.clear();
        app.queue_tag_lookups();

        let asked: Vec<&Vec<(u64, String)>> = app
            .pending
            .iter()
            .filter_map(|c| match c {
                Command::FetchTags { runs, .. } => Some(runs),
                _ => None,
            })
            .collect();
        assert_eq!(asked.len(), MAX_TAG_REPOS, "the burst is capped");
        assert!(asked.iter().all(|r| r.len() == 2), "one ask covers a repo's runs");

        // Answering settles those runs, so the next pass moves on to the rest.
        let found = asked.iter().flat_map(|r| r.iter().map(|(id, _)| (*id, None))).collect();
        app.apply(DataMsg::Tags { found });
        app.pending.clear();
        app.queue_tag_lookups();
        let repos: Vec<&String> = app
            .pending
            .iter()
            .filter_map(|c| match c {
                Command::FetchTags { repo, .. } => Some(repo),
                _ => None,
            })
            .collect();
        assert_eq!(repos, ["org/repo-08", "org/repo-09"], "only what's left");
    }

    #[test]
    fn a_dispatch_with_no_commit_yet_is_not_asked_about() {
        let mut app = App::new(&Config::default());
        app.user = "you".into();
        app.push_dispatch_placeholder("org/api", 11, "CI", "main");
        app.table_state.select(Some(0));
        app.pending.clear();
        app.queue_tag_lookups();
        assert!(!asked_for_tag(&app), "no head commit to look a tag up on");
    }

    #[test]
    fn finish_refresh_prunes_jobs_cache_to_live_runs() {
        let mut app = App::new(&Config::default());
        app.jobs_cache.insert(1, vec![job(1)]);
        app.jobs_cache.insert(2, vec![job(2)]);
        app.jobs_cache.insert(3, vec![job(3)]);
        // Only runs 1 and 3 survive the latest sweep.
        app.runs = vec![run_with(1, "completed", Some("success")), run_with(3, "in_progress", None)];
        app.finish_refresh();
        assert!(app.jobs_cache.contains_key(&1));
        assert!(!app.jobs_cache.contains_key(&2)); // dropped: no longer in runs
        assert!(app.jobs_cache.contains_key(&3));
    }

    #[test]
    fn annotation_targets_prefer_failed_jobs_then_fall_back_to_all() {
        let mut app = App::new(&Config::default());
        app.runs = vec![run_with(1, "completed", Some("failure"))];
        app.recompute_view();
        app.jobs_run_id = Some(1);
        app.jobs = vec![
            job_full(10, "build", Some("success")),
            job_full(11, "test", Some("failure")),
            job_full(12, "lint", Some("timed_out")),
        ];
        // From Runs focus we inspect only the failed/timed-out jobs.
        let t = app.annotation_targets();
        let ids: Vec<u64> = t.iter().map(|j| j.job_id).collect();
        assert_eq!(ids, vec![11, 12]);

        // With no failures, fall back to every completed job (warnings/notices).
        app.jobs = vec![job_full(20, "build", Some("success"))];
        let t = app.annotation_targets();
        assert_eq!(t.iter().map(|j| j.job_id).collect::<Vec<_>>(), vec![20]);

        // A running job has no check-run yet, so it's never a target.
        app.jobs = vec![Job { status: "in_progress".into(), ..job_full(30, "deploy", None) }];
        assert!(app.annotation_targets().is_empty());
    }

    #[test]
    fn logs_message_applies_pending_search() {
        let mut app = App::new(&Config::default());
        app.pending_open_log_id = Some(1);
        app.pending_log_search = Some("boom".into());
        app.apply(DataMsg::Logs {
            job_id: 1,
            title: "t".into(),
            text: "all good\n2026-01-01T00:00:00.0000000Z ##[error]boom here\n".into(),
        });
        let lv = app.logs.expect("a logs view");
        assert_eq!(lv.search, "boom");
        assert_eq!(lv.matches.len(), 1, "the pre-search should locate the error line");
        assert!(app.pending_log_search.is_none(), "the pending search is consumed once");
    }

    #[test]
    fn cycle_filter_wraps_both_directions() {
        let mut app = App::new(&Config::default());
        assert_eq!(app.filter, Filter::All);
        app.cycle_filter(-1);
        assert_eq!(app.filter, Filter::Success); // wrap backward past the start
        app.cycle_filter(1);
        assert_eq!(app.filter, Filter::All); // wrap forward past the end
        for _ in 0..Filter::ALL.len() {
            app.cycle_filter(1);
        }
        assert_eq!(app.filter, Filter::All); // a full lap returns to the start
    }

    fn dispatch_field(name: &str, required: bool, kind: FieldKind) -> DispatchField {
        DispatchField { name: name.into(), description: String::new(), required, kind }
    }

    fn loaded_dispatch(fields: Vec<DispatchField>, git_ref: &str) -> DispatchState {
        DispatchState {
            repo: "org/api".into(),
            workflows: Vec::new(),
            wf_state: ListState::default(),
            stage: DispatchStage::EditParams,
            git_ref: git_ref.into(),
            fetched_ref: git_ref.into(),
            workflow_id: 42,
            workflow_path: ".github/workflows/ci.yml".into(),
            fields,
            loaded: true,
            dispatchable: true,
            field_idx: 0,
        }
    }

    #[test]
    fn submit_dispatch_omits_empty_optionals_and_includes_the_rest() {
        let mut app = App::new(&Config::default());
        app.dispatch = Some(loaded_dispatch(
            vec![
                dispatch_field(
                    "required_field",
                    true,
                    FieldKind::Text { value: "val".into(), numeric: false },
                ),
                dispatch_field(
                    "optional_empty",
                    false,
                    FieldKind::Text { value: String::new(), numeric: false },
                ),
                dispatch_field("flag", false, FieldKind::Bool(true)),
                dispatch_field(
                    "env",
                    false,
                    FieldKind::Choice { options: vec!["dev".into(), "prod".into()], idx: 1 },
                ),
            ],
            "main",
        ));
        app.submit_dispatch();

        let inputs = app
            .pending
            .iter()
            .find_map(|c| match c {
                Command::Dispatch { workflow_id: 42, inputs, git_ref, .. } if git_ref == "main" => {
                    Some(inputs.clone())
                }
                _ => None,
            })
            .expect("a Dispatch command should be queued");
        assert_eq!(inputs.get("required_field").map(String::as_str), Some("val"));
        assert!(!inputs.contains_key("optional_empty")); // empty optional → omitted so the workflow default applies
        assert_eq!(inputs.get("flag").map(String::as_str), Some("true"));
        assert_eq!(inputs.get("env").map(String::as_str), Some("prod"));
        assert!(app.dispatch.is_none()); // form closed on a successful submit
    }

    #[test]
    fn submit_dispatch_rejects_missing_required_and_blank_ref() {
        // A blank required field is rejected with a per-field message; nothing queued.
        let mut app = App::new(&Config::default());
        app.dispatch = Some(loaded_dispatch(
            vec![dispatch_field("token", true, FieldKind::Text { value: String::new(), numeric: false })],
            "main",
        ));
        app.submit_dispatch();
        assert!(app.dispatch.is_some()); // form stays open
        assert!(!app.pending.iter().any(|c| matches!(c, Command::Dispatch { .. })));
        let (msg, is_err) = app.status().expect("an error status");
        assert!(is_err && msg.contains("token"));

        // A blank ref is rejected too.
        let mut app = App::new(&Config::default());
        app.dispatch = Some(loaded_dispatch(Vec::new(), "   "));
        app.submit_dispatch();
        assert!(!app.pending.iter().any(|c| matches!(c, Command::Dispatch { .. })));
        let (msg, is_err) = app.status().expect("an error status");
        assert!(is_err && msg.to_lowercase().contains("ref"));
    }

    #[test]
    fn submit_dispatch_shows_an_immediate_active_placeholder() {
        let mut app = App::new(&Config::default());
        app.dispatch = Some(loaded_dispatch(Vec::new(), "main"));
        app.submit_dispatch();

        // The placeholder is in the runs list and visible, marked as active.
        let ph = app.runs.iter().find(|r| app.is_placeholder(r.id)).expect("a placeholder run");
        assert_eq!(ph.state(), RunState::Running);
        assert_eq!(ph.repository.full_name, "org/api");
        assert!(app.view.iter().any(|&i| app.runs[i].id == ph.id), "placeholder is rendered");

        // The Dispatch command carries the placeholder id back for failure cleanup.
        let carried = app.pending.iter().find_map(|c| match c {
            Command::Dispatch { placeholder_id, .. } => Some(*placeholder_id),
            _ => None,
        });
        assert_eq!(carried, Some(ph.id));
    }

    #[test]
    fn dispatch_failure_removes_the_placeholder() {
        let mut app = App::new(&Config::default());
        let id = app.push_dispatch_placeholder("org/api", 11, "CI", "main");
        assert!(app.runs.iter().any(|r| r.id == id));

        app.apply(DataMsg::DispatchFailed { placeholder_id: id, err: "dispatch: nope".into() });
        assert!(!app.runs.iter().any(|r| r.id == id), "placeholder gone from runs");
        assert!(!app.is_placeholder(id), "placeholder no longer pending");
        let (msg, is_err) = app.status().expect("an error status");
        assert!(is_err && msg.contains("nope"));
    }

    #[test]
    fn placeholder_survives_refresh_then_yields_to_the_real_run() {
        let mut app = App::new(&Config::default());
        let id = app.push_dispatch_placeholder("org/api", 11, "CI", "main");

        // A refresh that doesn't yet include the real run keeps the placeholder.
        app.apply(DataMsg::Runs { repo: "org/api".into(), runs: vec![] });
        assert!(app.is_placeholder(id), "placeholder re-injected while GitHub lags");
        assert!(app.runs.iter().any(|r| r.id == id));

        // Once the real run (same workflow, newer) lands, the placeholder is dropped.
        app.apply(DataMsg::Runs {
            repo: "org/api".into(),
            runs: vec![run_with(9_999_999, "in_progress", None)],
        });
        assert!(!app.is_placeholder(id), "placeholder reconciled away");
        assert!(!app.runs.iter().any(|r| r.id == id));
        assert!(app.runs.iter().any(|r| r.id == 9_999_999));
    }

    #[test]
    fn a_pending_dispatch_asks_for_its_repo_runs_once_per_poll() {
        let mut app = App::new(&Config::default());
        app.push_dispatch_placeholder("org/api", 11, "CI", "main");
        app.push_dispatch_placeholder("org/api", 12, "Deploy", "main");
        app.pending.clear();
        app.queue_dispatch_pickup();
        let asked: Vec<_> = app
            .pending
            .iter()
            .filter(|c| matches!(c, Command::FetchRuns { repo } if repo == "org/api"))
            .collect();
        assert_eq!(asked.len(), 1, "one read covers both dispatches");
    }

    #[test]
    fn a_dispatch_github_never_shows_is_dropped_after_a_while() {
        let mut app = App::new(&Config::default());
        let id = app.push_dispatch_placeholder("org/api", 11, "CI", "main");
        app.pending_dispatches[0].created_at -= DISPATCH_TTL;
        app.pending.clear();
        app.queue_dispatch_pickup();
        assert!(!app.has_pending_dispatch());
        assert!(!app.runs.iter().any(|r| r.id == id));
        assert!(app.pending.is_empty(), "nothing left to look for");
    }

    /// A workflow with `run-name:` gives its runs that name instead of the
    /// workflow's, so the real run doesn't carry the name the placeholder has.
    #[test]
    fn placeholder_yields_to_a_real_run_named_by_run_name() {
        let mut app = App::new(&Config::default());
        let id = app.push_dispatch_placeholder("org/api", 11, "CI", "main");
        let real = Run { name: Some("CI & Release".into()), ..run_with(9_999_999, "queued", None) };
        app.apply(DataMsg::Runs { repo: "org/api".into(), runs: vec![real] });
        assert!(!app.is_placeholder(id), "placeholder reconciled away");
        assert!(!app.runs.iter().any(|r| r.id == id));
    }
}
