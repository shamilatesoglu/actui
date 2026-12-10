//! Pull request reads over GitHub's GraphQL API.

use crate::github::{ensure_ok, Cond, Github};
use crate::pulls::model::*;
use anyhow::{anyhow, Context, Result};
use chrono::{DateTime, Utc};
use serde::de::DeserializeOwned;
use serde::Deserialize;

const GRAPHQL_URL: &str = "https://api.github.com/graphql";

#[derive(Deserialize)]
struct GraphqlResponse<T> {
    data: Option<T>,
    #[serde(default)]
    errors: Vec<GraphqlError>,
}

#[derive(Deserialize)]
struct GraphqlError {
    message: String,
    /// `RATE_LIMITED` when the GraphQL quota is spent.
    #[serde(rename = "type")]
    kind: Option<String>,
}

/// Whether a GraphQL response says the GraphQL quota is spent. GitHub sends
/// that as an error next to a 200 status, so the headers alone miss it.
fn says_rate_limited(body: &str) -> bool {
    serde_json::from_str::<GraphqlResponse<serde::de::IgnoredAny>>(body)
        .is_ok_and(|resp| resp.errors.iter().any(|e| e.kind.as_deref() == Some("RATE_LIMITED")))
}

/// Returns the `data` of a GraphQL response and the messages of the errors
/// next to it. Errors next to data are partial failures (a SAML-protected
/// org in a search, say) and the data is still worth showing; the caller
/// decides when an error explains what is missing. Without data, the first
/// error's message is returned.
fn parse_graphql<T: DeserializeOwned>(body: &str) -> Result<(T, Vec<String>)> {
    let resp: GraphqlResponse<T> = serde_json::from_str(body).context("bad GraphQL response")?;
    let mut errors = resp.errors.into_iter().map(|e| e.message);
    match resp.data {
        Some(data) => Ok((data, errors.collect())),
        None => Err(anyhow!(errors.next().unwrap_or_else(|| "GraphQL response has no data".into()))),
    }
}

/// Returns the `data` of a mutation's response. Any error fails it: GitHub
/// answers a refused mutation with `data` holding a null result next to the
/// error, which must not read as success.
fn parse_mutation<T: DeserializeOwned>(body: &str) -> Result<T> {
    let resp: GraphqlResponse<serde_json::Value> =
        serde_json::from_str(body).context("bad GraphQL response")?;
    if let Some(first) = resp.errors.into_iter().next() {
        return Err(anyhow!(first.message));
    }
    let data = resp.data.ok_or_else(|| anyhow!("GraphQL response has no data"))?;
    serde_json::from_value(data).context("bad GraphQL response")
}

impl Github {
    async fn graphql_body(&self, query: &str, variables: serde_json::Value) -> Result<String> {
        let req = self
            .client
            .post(GRAPHQL_URL)
            .json(&serde_json::json!({ "query": query, "variables": variables }));
        let resp = ensure_ok(self.send(req).await?).await?;
        let headers = resp.headers().clone();
        let body = resp.text().await?;
        if says_rate_limited(&body) {
            self.note_graphql_limited(&headers);
        }
        Ok(body)
    }

    /// A GraphQL read: its data and the messages of any errors next to it.
    pub(crate) async fn graphql<T: DeserializeOwned>(
        &self,
        query: &str,
        variables: serde_json::Value,
    ) -> Result<(T, Vec<String>)> {
        parse_graphql(&self.graphql_body(query, variables).await?)
    }

    pub(crate) async fn mutate<T: DeserializeOwned>(
        &self,
        mutation: &str,
        variables: serde_json::Value,
    ) -> Result<T> {
        parse_mutation(&self.graphql_body(mutation, variables).await?)
    }

    /// Lists the open pull requests of one group, most recently updated first.
    pub async fn search_prs(&self, group: PrGroup) -> Result<Vec<PrSummary>> {
        let (data, errors) = self.graphql(SEARCH_QUERY, serde_json::json!({ "q": group.query() })).await?;
        parse_search(data, errors)
    }

    /// Reads everything the PR view shows about one pull request.
    pub async fn pr_detail(&self, pr: &PrRef) -> Result<PrDetail> {
        let (owner, name) = pr.repo.split_once('/').context("repo is not owner/name")?;
        let (data, errors) = self
            .graphql(DETAIL_QUERY, serde_json::json!({ "owner": owner, "name": name, "number": pr.number }))
            .await?;
        detail_answer(data, errors)
    }
}

const SEARCH_QUERY: &str = "query($q: String!) { search(query: $q, type: ISSUE, first: 50) { nodes {     ... on PullRequest { number title isDraft updatedAt reviewDecision     author { login } repository { nameWithOwner }     commits(last: 1) { nodes { commit { statusCheckRollup { state } } } } } } } }";

#[derive(Deserialize)]
struct SearchData {
    search: SearchNodes,
}

#[derive(Deserialize)]
struct SearchNodes {
    nodes: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PrNode {
    number: u64,
    title: String,
    is_draft: bool,
    updated_at: DateTime<Utc>,
    review_decision: Option<String>,
    /// `null` when the author's account was deleted.
    author: Option<Login>,
    repository: RepoName,
    commits: CommitNodes,
}

#[derive(Deserialize)]
struct Login {
    login: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RepoName {
    name_with_owner: String,
}

#[derive(Deserialize)]
struct CommitNodes {
    nodes: Vec<CommitNode>,
}

#[derive(Deserialize)]
struct CommitNode {
    commit: CommitChecks,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommitChecks {
    status_check_rollup: Option<Rollup>,
}

#[derive(Deserialize)]
struct Rollup {
    state: String,
}

fn checks_state(rollup: Option<&Rollup>) -> ChecksState {
    match rollup.map(|r| r.state.as_str()) {
        None => ChecksState::NoChecks,
        Some("SUCCESS") => ChecksState::Passing,
        Some("FAILURE" | "ERROR") => ChecksState::Failing,
        Some(_) => ChecksState::Pending,
    }
}

fn review_decision(decision: Option<&str>) -> ReviewDecision {
    match decision {
        Some("APPROVED") => ReviewDecision::Approved,
        Some("CHANGES_REQUESTED") => ReviewDecision::ChangesRequested,
        Some("REVIEW_REQUIRED") => ReviewDecision::ReviewRequired,
        _ => ReviewDecision::NotRequired,
    }
}

impl From<PrNode> for PrSummary {
    fn from(node: PrNode) -> Self {
        let rollup = node.commits.nodes.first().and_then(|c| c.commit.status_check_rollup.as_ref());
        PrSummary {
            pr: PrRef { repo: node.repository.name_with_owner, number: node.number },
            title: node.title,
            author: node.author.map_or_else(|| "ghost".into(), |a| a.login),
            updated_at: node.updated_at,
            draft: node.is_draft,
            checks: checks_state(rollup),
            review: review_decision(node.review_decision.as_deref()),
        }
    }
}

/// Turns search results into summaries. Nodes that aren't pull requests
/// come back as `{}` and are skipped. Any other node that doesn't parse is
/// an error, so a pull request never drops out of the list silently.
fn parse_search(data: serde_json::Value, errors: Vec<String>) -> Result<Vec<PrSummary>> {
    let data: SearchData = serde_json::from_value(data).map_err(|e| anyhow!("bad search response: {e}"))?;
    let mut prs = Vec::new();
    for node in data.search.nodes {
        // `null` is a result the token may not see.
        if node.is_null() || node.as_object().is_some_and(|o| o.is_empty()) {
            continue;
        }
        let node: PrNode =
            serde_json::from_value(node).map_err(|e| anyhow!("bad pull request in search: {e}"))?;
        prs.push(PrSummary::from(node));
    }
    // Nothing found next to an error is that error, not an empty list.
    match errors.into_iter().next() {
        Some(first) if prs.is_empty() => Err(anyhow!(first)),
        _ => Ok(prs),
    }
}

const DETAIL_QUERY: &str = "query($owner: String!, $name: String!, $number: Int!) { repository(owner: $owner, name: $name) { nameWithOwner mergeCommitAllowed squashMergeAllowed rebaseMergeAllowed viewerDefaultMergeMethod pullRequest(number: $number) { id title body isDraft baseRefName headRefName headRefOid mergeStateStatus isMergeQueueEnabled mergeQueueEntry { position } author { login } headRepository { nameWithOwner } labels(first: 30) { nodes { name } } reviewRequests(first: 30) { nodes { requestedReviewer { __typename ... on User { login } ... on Team { slug } } } } latestOpinionatedReviews(first: 50) { nodes { author { login } state } } reviews(last: 100) { nodes { author { login } state body submittedAt } } comments(last: 100) { nodes { databaseId author { login } body createdAt } } reviewThreads(first: 100) { nodes { id isResolved isOutdated path line startLine diffSide comments(first: 50) { nodes { databaseId author { login } body createdAt } } } } commits(last: 1) { nodes { commit { statusCheckRollup { contexts(first: 100) { nodes { __typename ... on CheckRun { name status conclusion detailsUrl checkSuite { workflowRun { databaseId } } } ... on StatusContext { context state targetUrl } } } } } } } } } }";

/// A GraphQL connection. Its nodes can be `null` (an item the viewer may not
/// see), and those are left out.
#[derive(Deserialize)]
struct Nodes<T> {
    nodes: Vec<Option<T>>,
}

impl<T> Nodes<T> {
    fn items(self) -> impl Iterator<Item = T> {
        self.nodes.into_iter().flatten()
    }
}

#[derive(Deserialize)]
struct DetailData {
    /// `null` when the repo is gone or the token can't see it.
    repository: Option<RepoNode>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RepoNode {
    name_with_owner: String,
    merge_commit_allowed: bool,
    squash_merge_allowed: bool,
    rebase_merge_allowed: bool,
    viewer_default_merge_method: String,
    /// `null` when the PR is not there.
    pull_request: Option<DetailNode>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DetailNode {
    id: String,
    title: String,
    body: String,
    is_draft: bool,
    base_ref_name: String,
    head_ref_name: String,
    head_ref_oid: String,
    merge_state_status: String,
    is_merge_queue_enabled: bool,
    merge_queue_entry: Option<QueueEntry>,
    author: Option<Login>,
    /// `null` once the fork is deleted.
    head_repository: Option<RepoName>,
    labels: Nodes<LabelNode>,
    review_requests: Nodes<ReviewRequestNode>,
    latest_opinionated_reviews: Nodes<LatestReviewNode>,
    reviews: Nodes<ReviewNode>,
    comments: Nodes<CommentNode>,
    review_threads: Nodes<ThreadNode>,
    commits: Nodes<DetailCommit>,
}

#[derive(Deserialize)]
struct QueueEntry {
    position: u32,
}

#[derive(Deserialize)]
struct LabelNode {
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReviewRequestNode {
    /// `null` for a reviewer kind this doesn't read (a mannequin).
    requested_reviewer: Option<Requested>,
}

/// A user has a `login`, a team a `slug`.
#[derive(Deserialize)]
struct Requested {
    login: Option<String>,
    slug: Option<String>,
}

#[derive(Deserialize)]
struct LatestReviewNode {
    author: Option<Login>,
    state: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReviewNode {
    author: Option<Login>,
    state: String,
    body: String,
    /// `null` while the review is still a draft.
    submitted_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommentNode {
    database_id: u64,
    author: Option<Login>,
    body: String,
    created_at: DateTime<Utc>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThreadNode {
    id: String,
    is_resolved: bool,
    is_outdated: bool,
    path: String,
    line: Option<u32>,
    start_line: Option<u32>,
    diff_side: String,
    comments: Nodes<CommentNode>,
}

#[derive(Deserialize)]
struct DetailCommit {
    commit: DetailCommitChecks,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DetailCommitChecks {
    status_check_rollup: Option<ContextRollup>,
}

#[derive(Deserialize)]
struct ContextRollup {
    contexts: Nodes<ContextNode>,
}

/// A check run or a commit status; the fields of the other kind are absent.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ContextNode {
    #[serde(rename = "__typename")]
    kind: String,
    name: Option<String>,
    status: Option<String>,
    conclusion: Option<String>,
    details_url: Option<String>,
    check_suite: Option<CheckSuite>,
    context: Option<String>,
    state: Option<String>,
    target_url: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CheckSuite {
    workflow_run: Option<WorkflowRun>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkflowRun {
    database_id: u64,
}

fn login(author: Option<Login>) -> String {
    author.map_or_else(|| "ghost".into(), |a| a.login)
}

fn verdict(state: &str) -> Verdict {
    match state {
        "APPROVED" => Verdict::Approved,
        "CHANGES_REQUESTED" => Verdict::ChangesRequested,
        "DISMISSED" => Verdict::Dismissed,
        _ => Verdict::Commented,
    }
}

fn comment(node: CommentNode) -> Comment {
    Comment { id: node.database_id, author: login(node.author), body: node.body, created_at: node.created_at }
}

fn check(node: ContextNode) -> Check {
    let link =
        |url: Option<String>| url.filter(|u| !u.is_empty()).map_or(CheckTarget::Nothing, CheckTarget::Link);
    if node.kind == "CheckRun" {
        let state = match (node.status.as_deref(), node.conclusion.as_deref()) {
            (Some("COMPLETED"), Some("SUCCESS")) => CheckState::Passed,
            (Some("COMPLETED"), Some("SKIPPED")) => CheckState::Skipped,
            (Some("COMPLETED"), Some("NEUTRAL" | "STALE")) => CheckState::Neutral,
            (Some("COMPLETED"), _) => CheckState::Failed,
            _ => CheckState::Pending,
        };
        let run = node.check_suite.and_then(|s| s.workflow_run);
        let target = match run {
            Some(run) => CheckTarget::ActionsRun { run_id: run.database_id },
            None => link(node.details_url),
        };
        Check { name: node.name.unwrap_or_default(), state, target }
    } else {
        let state = match node.state.as_deref() {
            Some("SUCCESS") => CheckState::Passed,
            Some("FAILURE" | "ERROR") => CheckState::Failed,
            _ => CheckState::Pending,
        };
        Check { name: node.context.unwrap_or_default(), state, target: link(node.target_url) }
    }
}

/// The merge methods the repo allows, the viewer's default first.
fn merge_methods(repo: &RepoNode) -> Vec<MergeMethod> {
    let default = match repo.viewer_default_merge_method.as_str() {
        "SQUASH" => MergeMethod::Squash,
        "REBASE" => MergeMethod::Rebase,
        _ => MergeMethod::Merge,
    };
    let allowed = [
        (MergeMethod::Merge, repo.merge_commit_allowed),
        (MergeMethod::Squash, repo.squash_merge_allowed),
        (MergeMethod::Rebase, repo.rebase_merge_allowed),
    ];
    let mut methods: Vec<MergeMethod> = allowed.iter().filter(|(_, on)| *on).map(|(m, _)| *m).collect();
    if let Some(at) = methods.iter().position(|m| *m == default) {
        methods.remove(at);
        methods.insert(0, default);
    }
    methods
}

/// Turns the detail query's answer into a `PrDetail`. When it can't, GitHub's
/// own reason, sent as an error next to the data, beats what is missing.
fn detail_answer(data: serde_json::Value, errors: Vec<String>) -> Result<PrDetail> {
    parse_detail(data).map_err(|e| errors.into_iter().next().map_or(e, |first| anyhow!(first)))
}

fn parse_detail(data: serde_json::Value) -> Result<PrDetail> {
    let data: DetailData =
        serde_json::from_value(data).map_err(|e| anyhow!("bad pull request response: {e}"))?;
    let mut repo = data.repository.ok_or_else(|| anyhow!("PR not found or no access"))?;
    let pr = repo.pull_request.take().ok_or_else(|| anyhow!("PR not found or no access"))?;
    let merge_methods = merge_methods(&repo);

    // A reviewer asked again is waiting on their review, not on their old
    // verdict, so the request wins.
    let requested: Vec<String> = pr
        .review_requests
        .items()
        .filter_map(|r| r.requested_reviewer)
        .filter_map(|r| r.login.or(r.slug))
        .collect();
    let mut reviewers: Vec<Reviewer> = pr
        .latest_opinionated_reviews
        .items()
        .map(|r| Reviewer { login: login(r.author), verdict: verdict(&r.state) })
        .filter(|r| !requested.contains(&r.login))
        .collect();
    reviewers.extend(requested.into_iter().map(|login| Reviewer { login, verdict: Verdict::Requested }));

    let checks = pr
        .commits
        .items()
        .next()
        .and_then(|c| c.commit.status_check_rollup)
        .map(|r| r.contexts.items().map(check).collect())
        .unwrap_or_default();

    let reviews = pr
        .reviews
        .items()
        .filter_map(|r| {
            Some(Review {
                author: login(r.author),
                verdict: verdict(&r.state),
                body: r.body,
                // A review without a time is its author's unsent draft.
                submitted_at: r.submitted_at?,
            })
        })
        .collect();

    let threads = pr
        .review_threads
        .items()
        .map(|t| ReviewThread {
            id: t.id,
            resolved: t.is_resolved,
            outdated: t.is_outdated,
            path: t.path,
            // A thread on one line has no start line.
            lines: t.line.map(|end| LineSpan::new(t.start_line.unwrap_or(end), end)),
            side: if t.diff_side == "LEFT" { Side::Left } else { Side::Right },
            comments: t.comments.items().map(comment).collect(),
        })
        .collect();

    let queue = match (pr.is_merge_queue_enabled, pr.merge_queue_entry) {
        (false, _) => QueueState::NoQueue,
        (true, None) => QueueState::NotQueued,
        (true, Some(entry)) => QueueState::Queued { position: entry.position },
    };

    Ok(PrDetail {
        node_id: pr.id,
        title: pr.title,
        body: pr.body,
        author: login(pr.author),
        head: HeadRef {
            branch: pr.head_ref_name,
            // A deleted fork has no repository; the branch is shown as the PR's own.
            repo: pr.head_repository.map_or(repo.name_with_owner, |r| r.name_with_owner),
            oid: pr.head_ref_oid,
        },
        base_branch: pr.base_ref_name,
        draft: pr.is_draft,
        labels: pr.labels.items().map(|l| l.name).collect(),
        merge_status: MergeStatus::from_api(&pr.merge_state_status),
        reviewers,
        checks,
        comments: pr.comments.items().map(comment).collect(),
        reviews,
        threads,
        merge_methods,
        queue,
    })
}

const REST_URL: &str = "https://api.github.com";

/// Files per page of the changed-files list, which is the most GitHub gives.
const FILES_PER_PAGE: usize = 100;
/// GitHub lists at most 3000 files, so 30 pages is all there is.
const FILES_MAX_PAGES: u32 = 30;

fn files_query(page: u32) -> Vec<(&'static str, String)> {
    vec![("per_page", FILES_PER_PAGE.to_string()), ("page", page.to_string())]
}

#[derive(Deserialize)]
struct RawFile {
    filename: String,
    previous_filename: Option<String>,
    status: String,
    additions: u32,
    deletions: u32,
    patch: Option<String>,
}

impl From<RawFile> for PrFile {
    fn from(f: RawFile) -> Self {
        PrFile {
            path: f.filename,
            previous_path: f.previous_filename,
            status: FileStatus::parse(&f.status),
            additions: f.additions,
            deletions: f.deletions,
            patch: f.patch,
        }
    }
}

/// What reading the first page of a PR's files leaves to do.
#[derive(Debug)]
enum FirstPage<T> {
    /// Unchanged: the whole list kept from last time stands, and no other
    /// page needs reading. Each file's links name the head commit, so an
    /// unchanged first page means the head, and every page, is unchanged.
    Unchanged(Vec<T>),
    /// Changed; `more` says whether further pages may follow.
    Changed { files: Vec<T>, more: bool },
    /// Unchanged, but no list was kept to stand for it, so the first page
    /// has to be read again without a condition.
    Lost,
}

/// Decides from the first page's answer and the list kept from last time.
fn first_page<T: Clone>(page: Cond<Vec<T>>, kept: Option<&Vec<T>>) -> FirstPage<T> {
    match page {
        Cond::NotModified => kept.cloned().map_or(FirstPage::Lost, FirstPage::Unchanged),
        Cond::Modified(files) => FirstPage::Changed { more: files.len() == FILES_PER_PAGE, files },
    }
}

impl Github {
    /// The files a PR changes, with their diffs. The first page is conditional,
    /// so reading an unchanged PR again costs no rate limit.
    pub async fn pr_files(&self, pr: &PrRef) -> Result<Vec<PrFile>> {
        let url = format!("{REST_URL}/repos/{}/pulls/{}/files", pr.repo, pr.number);
        let key = format!("prfiles:{}", pr.label());
        let first = self.cond_get::<Vec<serde_json::Value>>(&key, url.clone(), &files_query(1)).await?;
        let mut step = first_page(first, self.pr_files_cache.lock().unwrap().get(&key));
        if let FirstPage::Lost = step {
            self.forget_etag(&key);
            let first = self.cond_get::<Vec<serde_json::Value>>(&key, url.clone(), &files_query(1)).await?;
            step = first_page(first, None);
        }
        let raw = match step {
            FirstPage::Unchanged(raw) => return parse_files(raw),
            FirstPage::Lost => {
                return Err(anyhow!("GitHub says the files are unchanged, but none were kept"))
            }
            FirstPage::Changed { files, more: false } => files,
            FirstPage::Changed { files, more: true } => match self.later_file_pages(&url, files).await {
                Ok(files) => files,
                Err(e) => {
                    // The first page's ETag stands for the whole list, which
                    // was not read, so the next read must not be told "unchanged".
                    self.forget_etag(&key);
                    return Err(e);
                }
            },
        };
        let dropped = self.pr_files_cache.lock().unwrap().keep(key, raw.clone());
        if let Some(dropped) = dropped {
            self.forget_etag(&dropped);
        }
        parse_files(raw)
    }

    /// Reads the pages after the first and adds them to `files`.
    async fn later_file_pages(
        &self,
        url: &str,
        mut files: Vec<serde_json::Value>,
    ) -> Result<Vec<serde_json::Value>> {
        let mut page = 1;
        let mut last_len = FILES_PER_PAGE;
        while last_len == FILES_PER_PAGE && page < FILES_MAX_PAGES {
            page += 1;
            let req = self.client.get(url).query(&files_query(page));
            let batch: Vec<serde_json::Value> = ensure_ok(self.send(req).await?).await?.json().await?;
            last_len = batch.len();
            files.extend(batch);
        }
        Ok(files)
    }
}

fn parse_files(raw: Vec<serde_json::Value>) -> Result<Vec<PrFile>> {
    let raw: Vec<RawFile> =
        serde_json::from_value(serde_json::Value::Array(raw)).context("bad files response")?;
    Ok(raw.into_iter().map(PrFile::from).collect())
}

impl Github {
    pub async fn comment_on_pr(&self, pr: &PrRef, body: &str) -> Result<()> {
        let url = format!("{REST_URL}/repos/{}/issues/{}/comments", pr.repo, pr.number);
        let req = self.client.post(url).json(&serde_json::json!({ "body": body }));
        ensure_ok(self.send(req).await?).await.map(|_| ())
    }

    /// Marks a draft ready for review, or turns a ready PR back into a draft.
    pub async fn set_draft(&self, node_id: &str, draft: bool) -> Result<()> {
        let mutation = if draft { CONVERT_TO_DRAFT } else { MARK_READY };
        self.mutate::<serde_json::Value>(mutation, serde_json::json!({ "id": node_id })).await.map(|_| ())
    }

    /// Merges the base branch into the PR's branch. GitHub refuses if the
    /// branch moved since the given head commit was read.
    pub async fn update_branch(&self, pr: &PrRef, head_oid: &str) -> Result<()> {
        let url = format!("{REST_URL}/repos/{}/pulls/{}/update-branch", pr.repo, pr.number);
        let req = self.client.put(url).json(&serde_json::json!({ "expected_head_sha": head_oid }));
        ensure_ok(self.send(req).await?).await.map(|_| ())
    }

    /// Merges the PR. GitHub refuses if the branch moved since the given head
    /// commit was read.
    pub async fn merge_pr(&self, pr: &PrRef, method: MergeMethod, head_oid: &str) -> Result<()> {
        let url = format!("{REST_URL}/repos/{}/pulls/{}/merge", pr.repo, pr.number);
        let body = serde_json::json!({ "merge_method": method.api_name(), "sha": head_oid });
        ensure_ok(self.send(self.client.put(url).json(&body)).await?).await.map(|_| ())
    }

    pub async fn delete_branch(&self, repo: &str, branch: &str) -> Result<()> {
        let req = self.client.delete(branch_ref_url(repo, branch)?);
        let resp = self.send(req).await?;
        let status = resp.status();
        if status.is_success() {
            return Ok(());
        }
        let body = resp.text().await.unwrap_or_default();
        if branch_already_gone(status, &body) {
            return Ok(());
        }
        Err(anyhow!("GitHub API {status}: {}", crate::github::first_line(&body)))
    }

    pub async fn enqueue_pr(&self, node_id: &str, head_oid: &str) -> Result<()> {
        let vars = serde_json::json!({ "id": node_id, "oid": head_oid });
        self.mutate::<serde_json::Value>(ENQUEUE, vars).await.map(|_| ())
    }

    pub async fn dequeue_pr(&self, node_id: &str) -> Result<()> {
        self.mutate::<serde_json::Value>(DEQUEUE, serde_json::json!({ "id": node_id })).await.map(|_| ())
    }

    /// Posts one line comment outside any review.
    pub async fn post_line_comment(&self, pr: &PrRef, head_oid: &str, comment: &DraftComment) -> Result<()> {
        let url = format!("{REST_URL}/repos/{}/pulls/{}/comments", pr.repo, pr.number);
        let req = self.client.post(url).json(&line_comment_body(head_oid, comment));
        ensure_ok(self.send(req).await?).await.map(|_| ())
    }

    /// Replies to the review thread that starts with `comment_id`.
    pub async fn reply_to_thread(&self, pr: &PrRef, comment_id: u64, body: &str) -> Result<()> {
        let url = format!("{REST_URL}/repos/{}/pulls/{}/comments/{comment_id}/replies", pr.repo, pr.number);
        let req = self.client.post(url).json(&serde_json::json!({ "body": body }));
        ensure_ok(self.send(req).await?).await.map(|_| ())
    }

    pub async fn resolve_thread(&self, thread_id: &str, resolved: bool) -> Result<()> {
        let mutation = if resolved { RESOLVE_THREAD } else { UNRESOLVE_THREAD };
        self.mutate::<serde_json::Value>(mutation, serde_json::json!({ "id": thread_id })).await.map(|_| ())
    }

    /// Sends a review with all its comments and replies: starts it as a
    /// pending review on the given head commit, adds the replies, then submits
    /// it with the verdict. If a later step fails, the half-made review is
    /// deleted, since GitHub allows one pending review per person and PR.
    pub async fn submit_review(&self, node_id: &str, review: &ReviewSubmission) -> Result<()> {
        let threads: Vec<serde_json::Value> = review.comments.iter().map(draft_thread).collect();
        let vars = serde_json::json!({ "pr": node_id, "oid": review.head_oid, "threads": threads });
        let added: AddedReview = self.mutate(ADD_REVIEW, vars).await?;
        let review_id = added.add_pull_request_review.pull_request_review.id;
        let finish = async {
            for reply in &review.replies {
                let vars =
                    serde_json::json!({ "review": review_id, "thread": reply.thread_id, "body": reply.body });
                self.mutate::<serde_json::Value>(REPLY_IN_REVIEW, vars).await?;
            }
            let vars = serde_json::json!({ "review": review_id, "event": review.event.api_name(), "body": review.body });
            self.mutate::<serde_json::Value>(SUBMIT_REVIEW, vars).await.map(|_| ())
        };
        if let Err(e) = finish.await {
            // The first error is what the user needs to see, not a failed clean-up.
            let _ = self
                .mutate::<serde_json::Value>(DELETE_REVIEW, serde_json::json!({ "review": review_id }))
                .await;
            return Err(e);
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddedReview {
    add_pull_request_review: AddedReviewPayload,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddedReviewPayload {
    pull_request_review: NodeId,
}

#[derive(Deserialize)]
struct NodeId {
    id: String,
}

/// A draft comment as one of `addPullRequestReview`'s threads. A single line
/// leaves out the start fields.
fn draft_thread(comment: &DraftComment) -> serde_json::Value {
    let side = comment.side.api_name();
    let mut thread = serde_json::json!({ "path": comment.path, "line": comment.span.end(), "side": side, "body": comment.body });
    if let Some(start) = comment.span.start() {
        thread["startLine"] = start.into();
        thread["startSide"] = side.into();
    }
    thread
}

/// The REST body that posts a line comment on its own.
fn line_comment_body(head_oid: &str, comment: &DraftComment) -> serde_json::Value {
    let side = comment.side.api_name();
    let mut body = serde_json::json!({
        "body": comment.body,
        "commit_id": head_oid,
        "path": comment.path,
        "side": side,
        "line": comment.span.end(),
    });
    if let Some(start) = comment.span.start() {
        body["start_line"] = start.into();
        body["start_side"] = side.into();
    }
    body
}

/// Whether a refused branch deletion means the branch is already gone, which
/// is what was wanted: a repo that deletes merged branches itself got there
/// first.
fn branch_already_gone(status: reqwest::StatusCode, body: &str) -> bool {
    let not_there =
        status == reqwest::StatusCode::NOT_FOUND || status == reqwest::StatusCode::UNPROCESSABLE_ENTITY;
    not_there && body.contains("Reference does not exist")
}

/// The REST address of a branch. Each part of the name is escaped, so a `#`
/// or `?` in it stays in the path.
fn branch_ref_url(repo: &str, branch: &str) -> Result<reqwest::Url> {
    let mut url = reqwest::Url::parse(REST_URL)?;
    url.path_segments_mut()
        .map_err(|_| anyhow!("{REST_URL} is not a base URL"))?
        .extend(["repos"])
        .extend(repo.split('/'))
        .extend(["git", "refs", "heads"])
        .extend(branch.split('/'));
    Ok(url)
}

const ENQUEUE: &str = "mutation($id: ID!, $oid: GitObjectID!) { enqueuePullRequest(input: { pullRequestId: $id, expectedHeadOid: $oid }) { clientMutationId } }";
const DEQUEUE: &str = "mutation($id: ID!) { dequeuePullRequest(input: { id: $id }) { clientMutationId } }";
const MARK_READY: &str = "mutation($id: ID!) { markPullRequestReadyForReview(input: { pullRequestId: $id }) { clientMutationId } }";
const CONVERT_TO_DRAFT: &str =
    "mutation($id: ID!) { convertPullRequestToDraft(input: { pullRequestId: $id }) { clientMutationId } }";
/// Without an `event` the review stays pending, so replies can join it before it is submitted.
const ADD_REVIEW: &str = "mutation($pr: ID!, $oid: GitObjectID!, $threads: [DraftPullRequestReviewThread!]!) { addPullRequestReview(input: { pullRequestId: $pr, commitOID: $oid, threads: $threads }) { pullRequestReview { id } } }";
const REPLY_IN_REVIEW: &str = "mutation($review: ID!, $thread: ID!, $body: String!) { addPullRequestReviewThreadReply(input: { pullRequestReviewId: $review, pullRequestReviewThreadId: $thread, body: $body }) { clientMutationId } }";
const SUBMIT_REVIEW: &str = "mutation($review: ID!, $event: PullRequestReviewEvent!, $body: String!) { submitPullRequestReview(input: { pullRequestReviewId: $review, event: $event, body: $body }) { clientMutationId } }";
const DELETE_REVIEW: &str = "mutation($review: ID!) { deletePullRequestReview(input: { pullRequestReviewId: $review }) { clientMutationId } }";
const RESOLVE_THREAD: &str =
    "mutation($id: ID!) { resolveReviewThread(input: { threadId: $id }) { clientMutationId } }";
const UNRESOLVE_THREAD: &str =
    "mutation($id: ID!) { unresolveReviewThread(input: { threadId: $id }) { clientMutationId } }";

#[cfg(test)]
mod tests {
    use super::*;

    /// The `$names` in a piece of GraphQL, in order, without repeats.
    fn variables(text: &str) -> Vec<String> {
        let mut found: Vec<String> = Vec::new();
        for part in text.split('$').skip(1) {
            let name: String = part.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
            if !found.contains(&name) {
                found.push(name);
            }
        }
        found
    }

    #[test]
    fn every_operation_declares_the_variables_it_uses_and_uses_those_it_declares() {
        let operations = [
            ("SEARCH_QUERY", SEARCH_QUERY),
            ("DETAIL_QUERY", DETAIL_QUERY),
            ("MARK_READY", MARK_READY),
            ("CONVERT_TO_DRAFT", CONVERT_TO_DRAFT),
            ("ENQUEUE", ENQUEUE),
            ("DEQUEUE", DEQUEUE),
            ("ADD_REVIEW", ADD_REVIEW),
            ("REPLY_IN_REVIEW", REPLY_IN_REVIEW),
            ("SUBMIT_REVIEW", SUBMIT_REVIEW),
            ("DELETE_REVIEW", DELETE_REVIEW),
            ("RESOLVE_THREAD", RESOLVE_THREAD),
            ("UNRESOLVE_THREAD", UNRESOLVE_THREAD),
        ];
        for (name, op) in operations {
            let open = op.find('(').unwrap_or_else(|| panic!("{name} has no variable list"));
            let close = op.find(") {").unwrap_or_else(|| panic!("{name} has no body"));
            let declared = variables(&op[open..close]);
            let used = variables(&op[close..]);
            assert!(!declared.is_empty(), "{name} declares no variable");
            assert!(declared.iter().all(|d| d.chars().next().is_some()), "{name} has an empty variable name");
            assert_eq!(declared.len(), op[open..close].matches('$').count(), "{name} repeats a declaration");
            for d in &declared {
                assert!(used.contains(d), "{name} declares ${d} but never uses it");
            }
            for u in &used {
                assert!(declared.contains(u), "{name} uses ${u} without declaring it");
            }
        }
    }

    #[test]
    fn a_branch_already_deleted_counts_as_deleted() {
        use reqwest::StatusCode;
        let gone = r#"{"message":"Reference does not exist","documentation_url":"https://docs.github.com"}"#;
        assert!(branch_already_gone(StatusCode::UNPROCESSABLE_ENTITY, gone));
        assert!(branch_already_gone(StatusCode::NOT_FOUND, gone));
        assert!(!branch_already_gone(StatusCode::NOT_FOUND, r#"{"message":"Not Found"}"#));
        let protected = r#"{"message":"Cannot delete this protected branch"}"#;
        assert!(!branch_already_gone(StatusCode::UNPROCESSABLE_ENTITY, protected));
        assert!(!branch_already_gone(StatusCode::FORBIDDEN, gone));
    }

    #[test]
    fn a_branch_name_is_escaped_into_its_ref_address() {
        let url = branch_ref_url("org/api", "fix/a#1 b?").unwrap();
        assert_eq!(url.as_str(), "https://api.github.com/repos/org/api/git/refs/heads/fix/a%231%20b%3F");
    }

    #[test]
    fn a_file_without_a_patch_parses_with_none() {
        let raw: Vec<RawFile> = serde_json::from_str(
            r#"[{"filename":"a.png","status":"added","additions":0,"deletions":0},
                {"filename":"b.rs","previous_filename":"c.rs","status":"renamed","additions":1,"deletions":2,
                 "patch":"@@ -1 +1 @@\n-x\n+y"}]"#,
        )
        .unwrap();
        let files: Vec<PrFile> = raw.into_iter().map(PrFile::from).collect();
        assert!(files[0].patch.is_none());
        assert_eq!(files[0].status, FileStatus::Added);
        assert_eq!(files[1].previous_path.as_deref(), Some("c.rs"));
        assert_eq!(files[1].status, FileStatus::Renamed);
    }

    fn some_files(n: usize) -> Vec<PrFile> {
        let file = |i: usize| PrFile {
            path: format!("f{i}.rs"),
            previous_path: None,
            status: FileStatus::Modified,
            additions: 1,
            deletions: 0,
            patch: None,
        };
        (0..n).map(file).collect()
    }

    #[test]
    fn an_unchanged_first_page_reuses_the_whole_kept_list() {
        let kept = some_files(250);
        let step = first_page(Cond::NotModified, Some(&kept));
        assert!(matches!(step, FirstPage::Unchanged(ref files) if files.len() == 250), "{step:?}");
    }

    #[test]
    fn an_unchanged_first_page_with_no_kept_list_reads_again() {
        assert!(matches!(first_page::<PrFile>(Cond::NotModified, None), FirstPage::Lost));
    }

    #[test]
    fn a_changed_full_first_page_reads_on_and_a_short_one_stops() {
        let step = first_page(Cond::Modified(some_files(FILES_PER_PAGE)), None);
        assert!(matches!(step, FirstPage::Changed { more: true, .. }));
        let step = first_page(Cond::Modified(some_files(3)), Some(&some_files(250)));
        assert!(matches!(step, FirstPage::Changed { more: false, ref files } if files.len() == 3));
    }

    #[test]
    fn graphql_errors_become_the_error_message() {
        let body = r#"{"data":null,"errors":[{"message":"Field 'nope' doesn't exist"}]}"#;
        let err = parse_graphql::<serde_json::Value>(body).unwrap_err();
        assert_eq!(err.to_string(), "Field 'nope' doesn't exist");
    }

    #[test]
    fn a_refused_mutation_is_an_error_even_with_data() {
        let body = r#"{"data":{"markPullRequestReadyForReview":null},
            "errors":[{"type":"NOT_FOUND","message":"Could not resolve to a node with the global id of 'PR_x'"}]}"#;
        let err = parse_mutation::<serde_json::Value>(body).unwrap_err();
        assert_eq!(err.to_string(), "Could not resolve to a node with the global id of 'PR_x'");
        let ok = r#"{"data":{"addPullRequestReview":{"pullRequestReview":{"id":"PRR_1"}}}}"#;
        let added: AddedReview = parse_mutation(ok).unwrap();
        assert_eq!(added.add_pull_request_review.pull_request_review.id, "PRR_1");
    }

    #[test]
    fn a_range_comment_carries_its_start_and_a_single_line_does_not() {
        let comment =
            |span| DraftComment { path: "src/a.rs".into(), side: Side::Left, span, body: "why?".into() };
        assert_eq!(
            draft_thread(&comment(LineSpan::One(12))),
            serde_json::json!({ "path": "src/a.rs", "line": 12, "side": "LEFT", "body": "why?" })
        );
        assert_eq!(
            draft_thread(&comment(LineSpan::new(10, 12))),
            serde_json::json!({ "path": "src/a.rs", "line": 12, "side": "LEFT", "startLine": 10, "startSide": "LEFT", "body": "why?" })
        );
        assert_eq!(
            line_comment_body("abc", &comment(LineSpan::new(10, 12))),
            serde_json::json!({
                "body": "why?", "commit_id": "abc", "path": "src/a.rs",
                "side": "LEFT", "line": 12, "start_line": 10, "start_side": "LEFT",
            })
        );
        assert!(line_comment_body("abc", &comment(LineSpan::One(3))).get("start_line").is_none());
    }

    #[test]
    fn a_rate_limited_reply_is_recognised() {
        let limited =
            r#"{"data":null,"errors":[{"type":"RATE_LIMITED","message":"API rate limit exceeded"}]}"#;
        assert!(says_rate_limited(limited));
        let other = r#"{"data":null,"errors":[{"type":"NOT_FOUND","message":"nope"}]}"#;
        assert!(!says_rate_limited(other));
        assert!(!says_rate_limited(r#"{"data":{"n":1}}"#));
    }

    #[test]
    fn data_next_to_errors_is_returned() {
        let body = r#"{"data":{"n":1},"errors":[{"message":"SAML enforcement"}]}"#;
        let (data, errors) = parse_graphql::<serde_json::Value>(body).unwrap();
        assert_eq!(data["n"], 1);
        assert_eq!(errors, ["SAML enforcement"]);
    }

    #[test]
    fn a_node_that_fails_to_parse_is_an_error() {
        let data = serde_json::json!({"search":{"nodes":[{"id":"PR_1","number":"twelve"}]}});
        let err = parse_search(data, vec![]).unwrap_err();
        let msg = err.to_string();
        assert!(msg.starts_with("bad pull request in search: "), "{msg}");
        assert!(msg.contains("twelve"), "says what was wrong: {msg}");
    }

    #[test]
    fn search_results_become_summaries() {
        let data = serde_json::json!({"search":{"nodes":[
            {"id":"PR_1","number":12,"title":"Fix login","url":"https://github.com/org/api/pull/12",
             "isDraft":true,"updatedAt":"2026-10-20T09:00:00Z","reviewDecision":"CHANGES_REQUESTED",
             "author":{"login":"ana"},"repository":{"nameWithOwner":"org/api"},
             "commits":{"nodes":[{"commit":{"statusCheckRollup":{"state":"FAILURE"}}}]}},
            {"id":"PR_2","number":3,"title":"Docs","url":"https://github.com/me/tool/pull/3",
             "isDraft":false,"updatedAt":"2026-10-19T09:00:00Z","reviewDecision":null,
             "author":null,"repository":{"nameWithOwner":"me/tool"},
             "commits":{"nodes":[{"commit":{"statusCheckRollup":null}}]}},
            {}
        ]}});
        let prs = parse_search(data, vec![]).unwrap();
        assert_eq!(prs.len(), 2, "non-PR nodes are skipped");
        assert_eq!(prs[0].pr, PrRef { repo: "org/api".into(), number: 12 });
        assert!(prs[0].draft);
        assert_eq!(prs[0].checks, ChecksState::Failing);
        assert_eq!(prs[0].review, ReviewDecision::ChangesRequested);
        assert_eq!(prs[1].author, "ghost");
        assert_eq!(prs[1].checks, ChecksState::NoChecks);
        assert_eq!(prs[1].review, ReviewDecision::NotRequired);
    }

    fn detail_fixture() -> serde_json::Value {
        serde_json::from_str(
            r#"{"repository":{
            "nameWithOwner":"org/api","mergeCommitAllowed":true,"squashMergeAllowed":true,"rebaseMergeAllowed":false,
            "viewerDefaultMergeMethod":"SQUASH",
            "pullRequest":{
                "id":"PR_kwDOG0NboM8AAAABJglhyg","title":"Add apps","body":"Body\r\ntext",
                "url":"https://github.com/org/api/pull/7","isDraft":false,
                "baseRefName":"release","headRefName":"main","headRefOid":"bac990c",
                "mergeStateStatus":"BLOCKED","isMergeQueueEnabled":true,
                "mergeQueueEntry":{"position":2},
                "author":{"login":"ana"},
                "headRepository":{"nameWithOwner":"ana/api"},
                "labels":{"nodes":[{"name":"bug"}]},
                "reviewRequests":{"nodes":[
                    {"requestedReviewer":{"__typename":"Team","slug":"core"}},
                    {"requestedReviewer":{"__typename":"User","login":"cy"}},
                    {"requestedReviewer":null}]},
                "latestOpinionatedReviews":{"nodes":[
                    {"author":{"login":"bob"},"state":"CHANGES_REQUESTED"},
                    {"author":{"login":"cy"},"state":"APPROVED"},
                    {"author":{"login":"eve"},"state":"APPROVED"}]},
                "reviews":{"nodes":[
                    {"author":{"login":"bob"},"state":"CHANGES_REQUESTED","body":"No.",
                     "submittedAt":"2026-10-20T08:00:00Z"},
                    {"author":null,"state":"PENDING","body":"","submittedAt":null}]},
                "comments":{"nodes":[
                    {"databaseId":41,"author":{"login":"ana"},"body":"ping",
                     "createdAt":"2026-10-20T09:00:00Z"}]},
                "reviewThreads":{"nodes":[{
                    "id":"PRRT_1","isResolved":false,"isOutdated":true,
                    "path":"src/lib.rs","line":null,"startLine":null,"diffSide":"RIGHT",
                    "comments":{"nodes":[
                        {"databaseId":42,"author":{"login":"bob"},"body":"why?",
                         "createdAt":"2026-10-20T08:30:00Z"}]}}]},
                "commits":{"nodes":[{"commit":{"statusCheckRollup":{"contexts":{"nodes":[
                    {"__typename":"CheckRun","name":"Tests","status":"COMPLETED",
                     "conclusion":"FAILURE","detailsUrl":"https://github.com/org/api/actions/runs/555/job/9",
                     "checkSuite":{"workflowRun":{"databaseId":555}}},
                    {"__typename":"CheckRun","name":"External","status":"IN_PROGRESS",
                     "conclusion":null,"detailsUrl":"https://ci.example/1","checkSuite":{"workflowRun":null}},
                    {"__typename":"StatusContext","context":"legacy/ci","state":"SUCCESS",
                     "targetUrl":"https://ci.example/2"}]}}}}]}
            }}}"#,
        )
        .unwrap()
    }

    #[test]
    fn detail_parses_reviewers_checks_threads_and_queue() {
        let d = detail_answer(detail_fixture(), vec![]).unwrap();
        assert_eq!(d.merge_status, MergeStatus::Blocked);
        assert_eq!(blocked_reason(&d).as_deref(), Some("changes requested"));
        assert_eq!(d.head.repo, "ana/api");
        assert_eq!(d.base_branch, "release");
        assert_eq!(d.labels, ["bug"]);
        assert_eq!(
            d.checks.iter().map(|c| (c.name.as_str(), c.state, c.target.clone())).collect::<Vec<_>>(),
            [
                ("Tests", CheckState::Failed, CheckTarget::ActionsRun { run_id: 555 }),
                ("External", CheckState::Pending, CheckTarget::Link("https://ci.example/1".into())),
                ("legacy/ci", CheckState::Passed, CheckTarget::Link("https://ci.example/2".into())),
            ]
        );
        let reviewers: Vec<_> = d.reviewers.iter().map(|r| (r.login.as_str(), r.verdict)).collect();
        assert_eq!(
            reviewers,
            [
                ("bob", Verdict::ChangesRequested),
                ("eve", Verdict::Approved),
                ("core", Verdict::Requested),
                ("cy", Verdict::Requested),
            ],
            "a team shows as its slug, and a new request replaces an old verdict"
        );
        assert_eq!(d.threads.len(), 1);
        assert!(d.threads[0].lines.is_none() && d.threads[0].outdated);
        assert_eq!(d.threads[0].comments[0].id, 42);
        assert_eq!(d.comments[0].id, 41);
        assert_eq!(d.reviews.len(), 1, "a pending review is its author's draft");
        assert_eq!(d.merge_methods, [MergeMethod::Squash, MergeMethod::Merge]);
        assert_eq!(d.queue, QueueState::Queued { position: 2 });
    }

    #[test]
    fn null_and_empty_search_nodes_are_skipped() {
        let mut data = serde_json::json!({"search":{"nodes":[null, {}]}});
        let pr = serde_json::json!({"id":"PR_1","number":12,"title":"Fix login","url":"u",
            "isDraft":false,"updatedAt":"2026-10-20T09:00:00Z","reviewDecision":null,
            "author":{"login":"ana"},"repository":{"nameWithOwner":"org/api"},
            "commits":{"nodes":[]}});
        data["search"]["nodes"].as_array_mut().unwrap().push(pr);
        let prs = parse_search(data, vec![]).unwrap();
        assert_eq!(prs.len(), 1);
    }

    #[test]
    fn an_empty_search_next_to_an_error_is_that_error() {
        let empty = || serde_json::json!({"search":{"nodes":[null]}});
        let saml = || vec!["Resource protected by organization SAML enforcement.".to_string()];
        let err = parse_search(empty(), saml()).unwrap_err();
        assert_eq!(err.to_string(), "Resource protected by organization SAML enforcement.");
        assert!(parse_search(empty(), vec![]).unwrap().is_empty(), "no error: really none");
    }

    #[test]
    fn a_pr_github_cannot_find_says_why() {
        let mut data = detail_fixture();
        data["repository"]["pullRequest"] = serde_json::Value::Null;
        let why = "Could not resolve to a PullRequest with the number of 999999.";
        let err = detail_answer(data.clone(), vec![why.to_string()]).unwrap_err();
        assert_eq!(err.to_string(), why);
        let err = detail_answer(data, vec![]).unwrap_err();
        assert_eq!(err.to_string(), "PR not found or no access");

        let gone = "Could not resolve to a Repository with the name 'org/gone'.";
        let err = detail_answer(serde_json::json!({"repository": null}), vec![gone.to_string()]).unwrap_err();
        assert_eq!(err.to_string(), gone);
    }

    #[test]
    fn a_detail_that_fails_to_parse_says_what_was_wrong() {
        let mut data = detail_fixture();
        data["repository"]["pullRequest"]["title"] = 5.into();
        let msg = detail_answer(data, vec![]).unwrap_err().to_string();
        assert!(msg.starts_with("bad pull request response: "), "{msg}");
        assert!(msg.contains("invalid type"), "names the cause: {msg}");
    }

    #[test]
    fn a_thread_on_several_lines_keeps_its_range() {
        let mut data = detail_fixture();
        let thread = &mut data["repository"]["pullRequest"]["reviewThreads"]["nodes"][0];
        thread["line"] = 12.into();
        thread["startLine"] = 10.into();
        let d = detail_answer(data.clone(), vec![]).unwrap();
        assert_eq!(d.threads[0].lines, Some(LineSpan::new(10, 12)));
        data["repository"]["pullRequest"]["reviewThreads"]["nodes"][0]["startLine"] = serde_json::Value::Null;
        let d = detail_answer(data, vec![]).unwrap();
        assert_eq!(d.threads[0].lines, Some(LineSpan::One(12)));
    }

    #[test]
    fn a_ghost_author_and_a_deleted_fork_still_parse() {
        let mut data = detail_fixture();
        let pr = &mut data["repository"]["pullRequest"];
        pr["author"] = serde_json::Value::Null;
        pr["headRepository"] = serde_json::Value::Null;
        pr["mergeQueueEntry"] = serde_json::Value::Null;
        let d = detail_answer(data, vec![]).unwrap();
        assert_eq!(d.author, "ghost");
        assert_eq!(d.head.repo, "org/api", "falls back to the PR's own repo");
        assert_eq!(d.queue, QueueState::NotQueued);
    }
}
