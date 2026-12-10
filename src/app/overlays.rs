//! State for the modal overlays: the confirm prompt, the artifacts browser, the
//! deployment-review picker, the branch/tag picker, and the dispatch form. These
//! are plain data plus view-local logic; none reference `App`. The few methods
//! the `App` reducer / input handlers call are `pub(crate)`.

use crate::github::{Annotation, Artifact, PendingDeployment, Runner, WfInput, WfInputKind, Workflow};
use crate::pulls::model::PrRef;
use ratatui::widgets::ListState;
use std::collections::HashSet;

use super::{fuzzy, PrAction};

/// Which page of the help is up.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum HelpPage {
    #[default]
    Keys,
    PullRequests,
}

impl HelpPage {
    pub fn other(self) -> Self {
        match self {
            HelpPage::Keys => HelpPage::PullRequests,
            HelpPage::PullRequests => HelpPage::Keys,
        }
    }
}

pub enum PendingAction {
    Cancel {
        repo: String,
        run_id: u64,
        label: String,
    },
    Rerun {
        repo: String,
        run_id: u64,
        label: String,
    },
    RerunFailed {
        repo: String,
        run_id: u64,
        label: String,
    },
    RerunJob {
        repo: String,
        job_id: u64,
        label: String,
    },
    Approve {
        repo: String,
        run_id: u64,
        label: String,
    },
    /// A change to a PR; `label` is the question.
    Pr {
        pr: PrRef,
        action: PrAction,
        label: String,
    },
    /// Throw away what was typed in the comment box.
    DiscardCompose,
    /// Drop the draft selected in the pending-review panel.
    DropDraft,
    /// Quit although `unsent` pieces of review text would be lost.
    Quit {
        unsent: usize,
    },
}

impl PendingAction {
    pub fn prompt(&self) -> String {
        match self {
            PendingAction::Cancel { label, .. } => format!("Cancel run?  {label}"),
            PendingAction::Rerun { label, .. } => format!("Re-run all jobs?  {label}"),
            PendingAction::RerunFailed { label, .. } => format!("Re-run failed jobs?  {label}"),
            PendingAction::RerunJob { label, .. } => format!("Re-run job?  {label}"),
            PendingAction::Approve { label, .. } => format!("Approve run?  {label}"),
            PendingAction::Pr { label, .. } => label.clone(),
            PendingAction::DiscardCompose => "Discard what you typed?".to_string(),
            PendingAction::DropDraft => "Drop this comment?".to_string(),
            PendingAction::Quit { unsent } => {
                let noun = if *unsent == 1 { "comment" } else { "comments" };
                format!("Quit and lose {unsent} unsent review {noun}?")
            }
        }
    }
}

/// Browser over a run's artifacts (open with `A`).
pub struct ArtifactsView {
    pub repo: String,
    pub run_id: u64,
    pub items: Vec<Artifact>,
    pub state: ListState,
    pub loaded: bool,
}

/// Review picker for environment deployments gating a run (open with `a`).
pub struct ApprovalView {
    pub repo: String,
    pub run_id: u64,
    pub items: Vec<PendingDeployment>,
    /// Indices (into `items`) the user has marked to act on.
    pub selected: HashSet<usize>,
    pub state: ListState,
    pub loaded: bool,
    /// Optional review comment, and whether we're currently editing it.
    pub comment: String,
    pub editing_comment: bool,
}

impl ApprovalView {
    /// Whether the highlighted environment can be approved by this user.
    pub(crate) fn can_approve(&self, idx: usize) -> bool {
        self.items.get(idx).is_some_and(|p| p.current_user_can_approve)
    }
    /// Environment ids the user selected and is allowed to act on.
    pub fn chosen_ids(&self) -> Vec<u64> {
        self.selected
            .iter()
            .filter(|&&i| self.can_approve(i))
            .filter_map(|&i| self.items.get(i).map(|p| p.environment.id))
            .collect()
    }
}

/// Severity of a check-run annotation.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AnnLevel {
    Failure,
    Warning,
    Notice,
}

impl AnnLevel {
    fn from_api(level: Option<&str>) -> Self {
        match level {
            Some("failure") => AnnLevel::Failure,
            Some("notice") => AnnLevel::Notice,
            // GitHub's default bucket (and our fallback for an absent level).
            _ => AnnLevel::Warning,
        }
    }
    /// Triage order: failures first, then warnings, then notices.
    pub fn rank(self) -> u8 {
        match self {
            AnnLevel::Failure => 0,
            AnnLevel::Warning => 1,
            AnnLevel::Notice => 2,
        }
    }
}

/// One annotation flattened for display: which job it came from, where, and what.
pub struct AnnotationItem {
    pub job_id: u64,
    pub job_name: String,
    pub level: AnnLevel,
    pub path: String,
    pub start_line: u64,
    pub end_line: u64,
    /// The producing tool/check label, when GitHub provides one (e.g. "rustc").
    pub title: Option<String>,
    pub message: String,
}

impl AnnotationItem {
    pub fn new(job_id: u64, job_name: &str, a: &Annotation) -> Self {
        Self {
            job_id,
            job_name: job_name.to_string(),
            level: AnnLevel::from_api(a.annotation_level.as_deref()),
            path: a.path.clone(),
            start_line: a.start_line,
            end_line: a.end_line.max(a.start_line),
            title: a.title.clone().filter(|t| !t.is_empty()),
            message: a.message.clone(),
        }
    }
    /// `path:line`, or `path:start-end` when the annotation spans a line range.
    pub fn location(&self) -> String {
        if self.end_line > self.start_line {
            format!("{}:{}-{}", self.path, self.start_line, self.end_line)
        } else {
            format!("{}:{}", self.path, self.start_line)
        }
    }
    /// First line of the (possibly multi-line) message — for the compact row and
    /// as the query when jumping into the logs. Falls back to the title.
    pub fn summary(&self) -> &str {
        let first = self.message.lines().next().unwrap_or("").trim();
        if first.is_empty() {
            self.title.as_deref().unwrap_or("")
        } else {
            first
        }
    }
}

/// Failure-annotations browser for a run (open with `v`).
pub struct AnnotationsView {
    pub repo: String,
    pub run_id: u64,
    pub items: Vec<AnnotationItem>,
    pub state: ListState,
    pub loaded: bool,
}

impl AnnotationsView {
    pub fn selected(&self) -> Option<&AnnotationItem> {
        self.items.get(self.state.selected()?)
    }
    /// Annotation counts by severity, for the status bar.
    pub fn counts(&self) -> (usize, usize, usize) {
        let (mut f, mut w, mut n) = (0, 0, 0);
        for it in &self.items {
            match it.level {
                AnnLevel::Failure => f += 1,
                AnnLevel::Warning => w += 1,
                AnnLevel::Notice => n += 1,
            }
        }
        (f, w, n)
    }
    /// Whether the annotations span more than one job (drives showing job tags).
    pub fn multi_job(&self) -> bool {
        self.items.iter().map(|i| i.job_id).collect::<HashSet<_>>().len() > 1
    }
}

/// One owner's self-hosted runners: the org's own, and those registered to
/// its watched repos.
pub struct RunnerGroup {
    pub owner: String,
    pub org: OrgRunners,
    /// Runners registered to single repos, by repo full name. Repos with none,
    /// or that refuse the listing, are left out.
    pub repos: Vec<(String, Vec<Runner>)>,
}

/// What listing an owner's org-wide runners gave.
pub enum OrgRunners {
    /// Not asked: the owner is a user, or an org the token isn't a member of.
    NotAsked,
    Listed(Vec<Runner>),
    /// Most often "no admin access".
    Failed(String),
}

impl RunnerGroup {
    fn count(&self) -> usize {
        let org = match &self.org {
            OrgRunners::Listed(runners) => runners.len(),
            _ => 0,
        };
        org + self.repos.iter().map(|(_, runners)| runners.len()).sum::<usize>()
    }

    /// Triage rank: owners with runners first, then accessible-but-empty, errors last.
    pub(crate) fn rank(&self) -> u8 {
        if self.count() > 0 {
            0
        } else if matches!(self.org, OrgRunners::Failed(_)) {
            2
        } else {
            1
        }
    }
}

#[derive(Clone, Copy)]
pub enum RunnerStatus {
    Busy,
    Online,
    Offline,
}

impl RunnerStatus {
    fn of(r: &Runner) -> Self {
        if r.busy {
            RunnerStatus::Busy
        } else if r.status == "online" {
            RunnerStatus::Online
        } else {
            RunnerStatus::Offline
        }
    }
}

/// Where a runner is registered.
#[derive(Clone, PartialEq, Eq)]
pub enum RunnerHome {
    Org(String),
    /// A repo's full name.
    Repo(String),
}

impl RunnerHome {
    /// Its runner settings page on github.com. Org settings live under
    /// /organizations/, not /orgs/.
    pub fn settings_url(&self) -> String {
        match self {
            RunnerHome::Org(org) => {
                format!("https://github.com/organizations/{org}/settings/actions/runners")
            }
            RunnerHome::Repo(repo) => format!("https://github.com/{repo}/settings/actions/runners"),
        }
    }
}

/// One rendered row of the runners view. Headers and notes are not selectable;
/// the cursor only ever lands on `Runner` rows.
pub enum RunnerRow {
    /// A standalone note (e.g. the missing-scope hint).
    Note(String),
    /// An owner header with a trailing detail (count, "no runners", or an error).
    Header {
        owner: String,
        detail: String,
        detail_err: bool,
    },
    /// The repo the runners below it are registered to, under its owner.
    RepoHeader(String),
    Runner {
        name: String,
        status: RunnerStatus,
        os: String,
        labels: Vec<String>,
        home: RunnerHome,
    },
}

impl RunnerRow {
    fn is_runner(&self) -> bool {
        matches!(self, RunnerRow::Runner { .. })
    }

    fn runner(r: &Runner, home: RunnerHome) -> Self {
        RunnerRow::Runner {
            name: r.name.clone(),
            status: RunnerStatus::of(r),
            os: r.os.clone(),
            labels: r.labels.iter().map(|l| l.name.clone()).collect(),
            home,
        }
    }
}

/// Self-hosted runners view, shown as a dedicated body pane (open with `s`).
/// The groups are flattened into `rows`; selection moves over runner rows only.
pub struct RunnersView {
    pub rows: Vec<RunnerRow>,
    pub state: ListState,
    pub loaded: bool,
    /// Whether the side detail pane for the selected runner is open (`Enter`).
    pub detail_open: bool,
}

impl RunnersView {
    /// A view in its initial "loading" state, before any groups arrive.
    pub fn loading() -> Self {
        Self { rows: Vec::new(), state: ListState::default(), loaded: false, detail_open: false }
    }

    /// The currently selected runner row, if the cursor is on one.
    pub fn selected_runner(&self) -> Option<&RunnerRow> {
        self.rows.get(self.state.selected()?).filter(|r| r.is_runner())
    }

    /// Replace the contents from a fresh fetch: sort orgs for triage, flatten to
    /// rows, and leave the cursor on the runner it was on — the detail pane
    /// beside it would otherwise start describing a different machine.
    pub fn set_groups(&mut self, mut groups: Vec<RunnerGroup>) {
        // An owner we only looked at for its repos' runners isn't worth a row
        // when it has none.
        groups.retain(|g| !matches!(g.org, OrgRunners::NotAsked) || g.count() > 0);
        // Owners with runners first, accessible-but-empty next, errors last;
        // then alphabetical so the list is stable across refreshes.
        groups.sort_by(|a, b| a.rank().cmp(&b.rank()).then_with(|| a.owner.cmp(&b.owner)));

        let mut rows = Vec::new();
        // Every org listing failed → almost always a token-scope problem, not
        // real lack of access. Point the user at the fix.
        let mut asked = groups.iter().filter(|g| !matches!(g.org, OrgRunners::NotAsked)).peekable();
        if asked.peek().is_some() && asked.all(|g| matches!(g.org, OrgRunners::Failed(_))) {
            rows.push(RunnerRow::Note(
                "Listing org runners needs the admin:org scope. Run:  gh auth refresh -s admin:org".into(),
            ));
        }
        for g in &groups {
            let n = g.count();
            let (detail, detail_err) = match &g.org {
                OrgRunners::Failed(e) if n == 0 => (e.clone(), true),
                _ if n == 0 => ("no self-hosted runners".into(), false),
                _ => (format!("{n} runner{}", if n == 1 { "" } else { "s" }), false),
            };
            rows.push(RunnerRow::Header { owner: g.owner.clone(), detail, detail_err });
            if let OrgRunners::Listed(runners) = &g.org {
                rows.extend(runners.iter().map(|r| RunnerRow::runner(r, RunnerHome::Org(g.owner.clone()))));
            }
            for (repo, runners) in &g.repos {
                rows.push(RunnerRow::RepoHeader(repo.clone()));
                rows.extend(runners.iter().map(|r| RunnerRow::runner(r, RunnerHome::Repo(repo.clone()))));
            }
        }
        let keep = match self.selected_runner() {
            Some(RunnerRow::Runner { name, home, .. }) => Some((name.clone(), home.clone())),
            _ => None,
        };
        self.rows = rows;
        self.loaded = true;
        // Back on the same runner, else the first one — a name that has gone
        // must not leave the cursor pointing at a header or off the end.
        let at = keep
            .and_then(|(name, home)| {
                self.rows.iter().position(
                    |r| matches!(r, RunnerRow::Runner { name: n, home: h, .. } if *n == name && *h == home),
                )
            })
            .or_else(|| self.runner_indices().first().copied());
        self.state.select(at);
    }

    /// Indices of the selectable (runner) rows, in display order.
    fn runner_indices(&self) -> Vec<usize> {
        self.rows.iter().enumerate().filter(|(_, r)| r.is_runner()).map(|(i, _)| i).collect()
    }

    /// Move the cursor by `delta` runner rows, skipping headers/notes.
    pub(crate) fn move_sel(&mut self, delta: i32) {
        let runners = self.runner_indices();
        if runners.is_empty() {
            return;
        }
        let cur = self.state.selected().unwrap_or(runners[0]);
        let pos = runners.iter().position(|&i| i == cur).unwrap_or(0) as i32;
        let next = (pos + delta).clamp(0, runners.len() as i32 - 1) as usize;
        self.state.select(Some(runners[next]));
    }

    /// Jump the cursor to the first / last runner.
    pub(crate) fn jump(&mut self, top: bool) {
        let runners = self.runner_indices();
        let pick = if top { runners.first() } else { runners.last() };
        if let Some(&i) = pick {
            self.state.select(Some(i));
        }
    }

    /// Select the runner at `row_from_top` of the viewport (mouse click); a
    /// no-op when that row is a header/note or out of range.
    pub(crate) fn click_row(&mut self, row_from_top: usize) {
        let idx = self.state.offset() + row_from_top;
        if self.rows.get(idx).is_some_and(RunnerRow::is_runner) {
            self.state.select(Some(idx));
        }
    }

    /// Select the runner nearest an absolute row — what dragging the scrollbar
    /// asks for, landing on a real runner rather than a header between orgs.
    pub(crate) fn select_index(&mut self, at: usize) {
        if let Some(&pick) = self.runner_indices().iter().min_by_key(|&&i| i.abs_diff(at)) {
            self.state.select(Some(pick));
        }
    }

    /// (online, offline, busy) tallied across every owner, for the status bar.
    /// Busy runners are also counted as online.
    pub fn totals(&self) -> (usize, usize, usize) {
        let (mut online, mut offline, mut busy) = (0, 0, 0);
        for r in &self.rows {
            if let RunnerRow::Runner { status, .. } = r {
                match status {
                    RunnerStatus::Busy => {
                        online += 1;
                        busy += 1;
                    }
                    RunnerStatus::Online => online += 1,
                    RunnerStatus::Offline => offline += 1,
                }
            }
        }
        (online, offline, busy)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RefKind {
    Branch,
    Tag,
}

pub struct RefItem {
    pub name: String,
    pub kind: RefKind,
}

/// Branch/tag picker for the dispatch ref field (open with Space / → on it).
pub struct RefPicker {
    pub repo: String,
    pub items: Vec<RefItem>,
    /// Indices into `items` after the filter is applied.
    pub view: Vec<usize>,
    pub state: ListState,
    pub filter: String,
    pub loaded: bool,
}

impl RefPicker {
    pub(crate) fn recompute(&mut self) {
        let q = self.filter.to_lowercase();
        self.view = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, r)| q.is_empty() || fuzzy(&r.name, &q))
            .map(|(i, _)| i)
            .collect();
        let sel = if self.view.is_empty() { None } else { Some(0) };
        self.state.select(sel);
    }
    pub fn selected_ref(&self) -> Option<&RefItem> {
        let i = self.state.selected()?;
        self.items.get(*self.view.get(i)?)
    }
}

pub enum DispatchStage {
    SelectWorkflow,
    EditParams,
}

/// A single field in the dispatch form, with its live value.
pub enum FieldKind {
    Text { value: String, numeric: bool },
    Bool(bool),
    Choice { options: Vec<String>, idx: usize },
}

pub struct DispatchField {
    pub name: String,
    pub description: String,
    pub required: bool,
    pub kind: FieldKind,
}

impl DispatchField {
    pub(crate) fn from_input(i: WfInput) -> Self {
        let kind = match i.kind {
            WfInputKind::Boolean => FieldKind::Bool(i.default == "true"),
            WfInputKind::Choice(options) => {
                let idx = options.iter().position(|o| *o == i.default).unwrap_or(0);
                FieldKind::Choice { options, idx }
            }
            WfInputKind::Number => FieldKind::Text { value: i.default, numeric: true },
            WfInputKind::Text => FieldKind::Text { value: i.default, numeric: false },
        };
        Self { name: i.name, description: i.description, required: i.required, kind }
    }

    /// The value to submit for this field.
    pub(crate) fn value(&self) -> String {
        match &self.kind {
            FieldKind::Text { value, .. } => value.clone(),
            FieldKind::Bool(b) => b.to_string(),
            FieldKind::Choice { options, idx } => options.get(*idx).cloned().unwrap_or_default(),
        }
    }
}

pub struct DispatchState {
    pub repo: String,
    pub workflows: Vec<Workflow>,
    pub wf_state: ListState,
    pub stage: DispatchStage,
    pub git_ref: String,
    /// The ref the current inputs were fetched at (to detect a changed ref).
    pub fetched_ref: String,
    /// Selected workflow (set when entering the form stage).
    pub workflow_id: u64,
    pub workflow_path: String,
    pub fields: Vec<DispatchField>,
    pub loaded: bool,       // inputs fetched
    pub dispatchable: bool, // has a workflow_dispatch trigger
    pub field_idx: usize,   // 0 = ref, 1..=fields.len() = inputs
}

impl DispatchState {
    pub(crate) fn field_count(&self) -> usize {
        self.fields.len() + 1 // + the ref field
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ref_picker_filters_and_selects() {
        let mut rp = RefPicker {
            repo: "o/r".into(),
            items: vec![
                RefItem { name: "main".into(), kind: RefKind::Branch },
                RefItem { name: "release/1.0".into(), kind: RefKind::Branch },
                RefItem { name: "v1.0.0".into(), kind: RefKind::Tag },
            ],
            view: Vec::new(),
            state: ListState::default(),
            filter: String::new(),
            loaded: true,
        };
        rp.recompute();
        assert_eq!(rp.view.len(), 3);
        assert_eq!(rp.selected_ref().unwrap().name, "main");
        rp.filter = "rel".into();
        rp.recompute();
        assert_eq!(rp.view.len(), 1);
        assert_eq!(rp.selected_ref().unwrap().name, "release/1.0");
    }

    /// Refreshing the runners list must not slide a different runner under the
    /// cursor — the detail pane beside it would then describe the wrong machine.
    #[test]
    fn refreshing_runners_keeps_the_cursor_on_its_runner() {
        let runner = |name: &str| crate::github::Runner {
            name: name.into(),
            os: "linux".into(),
            status: "online".into(),
            busy: false,
            labels: Vec::new(),
        };
        let group = |org: &str, names: &[&str]| RunnerGroup {
            owner: org.into(),
            org: OrgRunners::Listed(names.iter().copied().map(runner).collect()),
            repos: Vec::new(),
        };
        let name_of = |rv: &RunnersView| match rv.selected_runner() {
            Some(RunnerRow::Runner { name, .. }) => name.clone(),
            _ => panic!("expected a runner"),
        };

        let mut rv = RunnersView::loading();
        rv.set_groups(vec![group("acme", &["alpha", "beta", "gamma"])]);
        let at = rv.runner_indices()[2];
        rv.select_index(at);
        assert_eq!(name_of(&rv), "gamma");

        // A refresh where a runner came online ahead of it in the list.
        rv.set_groups(vec![group("acme", &["alpha", "beta", "delta", "gamma"])]);
        assert_eq!(name_of(&rv), "gamma", "still on the same runner");

        // And when it drops off entirely, the cursor lands on a real row.
        rv.set_groups(vec![group("acme", &["alpha", "beta"])]);
        assert_eq!(name_of(&rv), "alpha");
    }

    /// Runners registered to repos show under their owner, a personal account
    /// included, and owners with nothing to show stay out of the list.
    #[test]
    fn repo_runners_list_under_their_owner() {
        let runner = |name: &str| crate::github::Runner {
            name: name.into(),
            os: "linux".into(),
            status: "online".into(),
            busy: false,
            labels: Vec::new(),
        };
        let mut rv = RunnersView::loading();
        rv.set_groups(vec![
            RunnerGroup {
                owner: "acme".into(),
                org: OrgRunners::Failed("403 Forbidden".into()),
                repos: vec![("acme/api".into(), vec![runner("rack-1")])],
            },
            RunnerGroup {
                owner: "me".into(),
                org: OrgRunners::NotAsked,
                repos: vec![("me/tool".into(), vec![runner("desk")])],
            },
            RunnerGroup { owner: "friend".into(), org: OrgRunners::NotAsked, repos: Vec::new() },
        ]);
        let shown: Vec<String> = rv
            .rows
            .iter()
            .map(|r| match r {
                RunnerRow::Note(n) => format!("note {n}"),
                RunnerRow::Header { owner, detail, .. } => format!("{owner}: {detail}"),
                RunnerRow::RepoHeader(repo) => format!("  {repo}"),
                RunnerRow::Runner { name, .. } => format!("    {name}"),
            })
            .collect();
        assert_eq!(
            shown,
            [
                "note Listing org runners needs the admin:org scope. Run:  gh auth refresh -s admin:org",
                "acme: 1 runner",
                "  acme/api",
                "    rack-1",
                "me: 1 runner",
                "  me/tool",
                "    desk",
            ]
        );
        let url = match rv.selected_runner() {
            Some(RunnerRow::Runner { home, .. }) => home.settings_url(),
            _ => panic!("expected a runner"),
        };
        assert_eq!(url, "https://github.com/acme/api/settings/actions/runners");
    }

    #[test]
    fn annotation_item_classifies_level_and_first_line() {
        let ann = |level: Option<&str>| Annotation {
            path: "src/main.rs".into(),
            start_line: 42,
            end_line: 44,
            annotation_level: level.map(String::from),
            title: Some("rustc".into()),
            message: "error[E0382]: borrow of moved value\n  extra detail line".into(),
        };
        let fail = AnnotationItem::new(7, "build", &ann(Some("failure")));
        assert!(matches!(fail.level, AnnLevel::Failure));
        assert_eq!(fail.start_line, 42);
        // A multi-line span renders as a range; the tool label is kept.
        assert_eq!(fail.location(), "src/main.rs:42-44");
        assert_eq!(fail.title.as_deref(), Some("rustc"));
        // The row/search use only the first line, trimmed.
        assert_eq!(fail.summary(), "error[E0382]: borrow of moved value");
        // An absent level buckets as a warning (GitHub's default).
        assert!(matches!(AnnotationItem::new(7, "x", &ann(None)).level, AnnLevel::Warning));
        // Triage order: failures sort ahead of warnings ahead of notices.
        assert!(AnnLevel::Failure.rank() < AnnLevel::Warning.rank());
        assert!(AnnLevel::Warning.rank() < AnnLevel::Notice.rank());
    }

    #[test]
    fn approval_chosen_ids_skip_unapprovable() {
        let env = |id, name: &str, can| PendingDeployment {
            environment: crate::github::EnvRef { id, name: name.into() },
            current_user_can_approve: can,
        };
        let mut av = ApprovalView {
            repo: "o/r".into(),
            run_id: 1,
            items: vec![env(10, "staging", true), env(20, "prod", false)],
            selected: HashSet::new(),
            state: ListState::default(),
            loaded: true,
            comment: String::new(),
            editing_comment: false,
        };
        av.selected.insert(0);
        av.selected.insert(1); // prod, but user can't approve it
        assert_eq!(av.chosen_ids(), vec![10]);
    }
}
