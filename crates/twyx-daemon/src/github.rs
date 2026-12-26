//! What twyx reads from GitHub, through the user's own `gh`. Each read is
//! for a pull request the user chose to watch, or a landing view the user
//! opened.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use twyx_core::landing::{Ci, Job, Mergeable, Method, PullRequest, Review, Stage, Thread};
use twyx_core::task::{Item, Kind, reference};
use twyx_core::tuning;

const FIELDS: &str = "number,url,title,state,isDraft,headRefOid,baseRefName,mergeable,mergeStateStatus,reviewDecision,statusCheckRollup,mergeCommit";

const COMMENTS: &str = "query($url:URI!){resource(url:$url){... on PullRequest{
reviewThreads(first:100){nodes{isResolved path line comments(first:50){nodes{author{login} body url}}}}
latestReviews(first:50){nodes{state author{login} body url}}
comments(last:20){nodes{isMinimized author{login __typename} body url}}}}}";

/// Finds `program` on `PATH`.
pub(crate) fn on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(program).is_file()))
}

/// Runs `gh` in a worktree and gives its output, or kills it at `limit`.
fn gh(worktree: &Path, args: &[&str], limit: Duration) -> Result<String> {
    if !on_path("gh") {
        bail!(
            "this needs the GitHub CLI: install gh (https://cli.github.com), then run gh auth login"
        );
    }
    let mut child = Command::new("gh")
        .args(args)
        .current_dir(worktree)
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("run gh")?;
    let read = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut bytes);
            }
            String::from_utf8_lossy(&bytes).into_owned()
        })
    };
    let stdout = read(child.stdout.take().map(|pipe| Box::new(pipe) as _));
    let stderr = read(child.stderr.take().map(|pipe| Box::new(pipe) as _));
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().context("wait for gh")? {
            break status;
        }
        if start.elapsed() >= limit {
            let _ = child.kill();
            let _ = child.wait();
            bail!("gh gave no answer in {} s", limit.as_secs());
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let stdout = stdout.join().unwrap_or_default();
    let stderr = stderr.join().unwrap_or_default();
    if !status.success() {
        bail!("gh: {}", stderr.trim());
    }
    Ok(stdout)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPull {
    number: u64,
    url: String,
    title: String,
    state: String,
    is_draft: bool,
    head_ref_oid: String,
    base_ref_name: String,
    mergeable: String,
    merge_state_status: String,
    #[serde(default)]
    review_decision: Option<String>,
    #[serde(default)]
    status_check_rollup: Option<Vec<RawJob>>,
    merge_commit: Option<RawCommit>,
}

#[derive(Debug, Deserialize)]
struct RawCommit {
    oid: String,
}

/// A check run, or a status that another service set.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RawJob {
    name: Option<String>,
    workflow_name: Option<String>,
    status: Option<String>,
    conclusion: Option<String>,
    started_at: Option<String>,
    details_url: Option<String>,
    context: Option<String>,
    state: Option<String>,
    target_url: Option<String>,
}

impl RawJob {
    fn job(&self) -> Job {
        let text = |value: &Option<String>| value.clone().filter(|value| !value.is_empty());
        if let Some(context) = text(&self.context) {
            return Job {
                name: context,
                ci: match self.state.as_deref() {
                    Some("SUCCESS") => Ci::Passed,
                    Some("PENDING" | "EXPECTED") => Ci::Running,
                    _ => Ci::Failed,
                },
                link: text(&self.target_url),
            };
        }
        let name = text(&self.name).unwrap_or_default();
        Job {
            name: match text(&self.workflow_name) {
                Some(workflow) => format!("{workflow} / {name}"),
                None => name,
            },
            ci: match (self.status.as_deref(), self.conclusion.as_deref()) {
                (Some("COMPLETED"), Some("SUCCESS" | "NEUTRAL" | "SKIPPED")) => Ci::Passed,
                (Some("COMPLETED"), _) => Ci::Failed,
                _ => Ci::Running,
            },
            link: text(&self.details_url),
        }
    }

    /// Whether `later`, a run of the same job, stands for this one: another
    /// attempt of its workflow run, or the run that a cancelled one gave
    /// way to.
    fn replaced_by(&self, later: &RawJob) -> bool {
        let run = |job: &RawJob| {
            job.details_url
                .as_deref()
                .and_then(|url| url.split_once("/actions/runs/"))
                .and_then(|(_, rest)| rest.split('/').next().map(str::to_owned))
        };
        self.name.is_some()
            && self.name == later.name
            && self.workflow_name == later.workflow_name
            && self.started_at < later.started_at
            && (self.conclusion.as_deref() == Some("CANCELLED")
                || (run(self).is_some() && run(self) == run(later)))
    }
}

fn pull(json: &str) -> Result<PullRequest> {
    let raw: RawPull = serde_json::from_str(json).context("read what gh said")?;
    let jobs = raw.status_check_rollup.unwrap_or_default();
    Ok(PullRequest {
        number: raw.number,
        url: raw.url,
        title: raw.title,
        stage: match raw.state.as_str() {
            "MERGED" => Stage::Merged,
            "CLOSED" => Stage::Closed,
            _ => Stage::Open,
        },
        draft: raw.is_draft,
        head: raw.head_ref_oid,
        base: raw.base_ref_name,
        mergeable: match raw.mergeable.as_str() {
            "MERGEABLE" => Mergeable::Yes,
            "CONFLICTING" => Mergeable::Conflict,
            _ => Mergeable::Unknown,
        },
        rules: raw.merge_state_status.to_lowercase(),
        review: match raw.review_decision.as_deref() {
            Some("CHANGES_REQUESTED") => Review::ChangesAsked,
            Some("REVIEW_REQUIRED") => Review::Required,
            Some("APPROVED") => Review::Approved,
            _ => Review::None,
        },
        jobs: jobs
            .iter()
            .filter(|job| !jobs.iter().any(|later| job.replaced_by(later)))
            .map(RawJob::job)
            .collect(),
        commit: raw.merge_commit.map(|commit| commit.oid),
    })
}

/// Reads a pull request: the one at `url`, else the one of the worktree's
/// branch.
pub(crate) fn view(worktree: &Path, url: Option<&str>) -> Result<PullRequest> {
    let mut args = vec!["pr", "view"];
    args.extend(url);
    args.extend(["--json", FIELDS]);
    pull(&gh(worktree, &args, tuning::PULL_READ_LIMIT)?)
}

/// An issue or a pull request, as `gh` lists and shows both.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawItem {
    number: u64,
    title: String,
    url: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    head_ref_name: Option<String>,
    #[serde(default)]
    is_cross_repository: bool,
}

impl RawItem {
    fn item(self) -> Item {
        Item {
            kind: match self.head_ref_name {
                Some(_) => Kind::Pull,
                None => Kind::Issue,
            },
            number: self.number,
            title: self.title,
            url: self.url,
            body: self.body,
            branch: self.head_ref_name,
            fork: self.is_cross_repository,
        }
    }
}

const PULL_ITEM: &str = "number,title,url,headRefName,isCrossRepository";

/// The open issues and pull requests of the repository, newest first.
pub(crate) fn items(dir: &Path) -> Result<Vec<Item>> {
    let limit = tuning::ITEMS_MAX.to_string();
    let list = |what: &str, fields: &str| -> Result<Vec<Item>> {
        let json = gh(
            dir,
            &[what, "list", "--limit", &limit, "--json", fields],
            tuning::PULL_READ_LIMIT,
        )?;
        let found: Vec<RawItem> = serde_json::from_str(&json).context("read what gh said")?;
        Ok(found.into_iter().map(RawItem::item).collect())
    };
    // A repository can have its issues turned off.
    let (issues, pulls) = std::thread::scope(|scope| {
        let issues = scope.spawn(|| list("issue", "number,title,url"));
        let pulls = list("pr", PULL_ITEM);
        (issues.join(), pulls)
    });
    let mut items = pulls?;
    if let Ok(Ok(issues)) = issues {
        items.extend(issues);
    }
    items.sort_by_key(|item| std::cmp::Reverse(item.number));
    Ok(items)
}

/// Reads an issue or a pull request by number or URL.
pub(crate) fn item(dir: &Path, text: &str) -> Result<Item> {
    let text = text.trim();
    let Some(asked) = reference(text) else {
        bail!("{text:?} is no number and no address of an issue or a pull request");
    };
    let named = match asked.repository {
        Some(_) => text.to_owned(),
        None => asked.number.to_string(),
    };
    let view = |what: &str, fields: &str| -> Result<Item> {
        let json = gh(
            dir,
            &[what, "view", &named, "--json", fields],
            tuning::PULL_READ_LIMIT,
        )?;
        let found: RawItem = serde_json::from_str(&json).context("read what gh said")?;
        Ok(found.item())
    };
    if asked.kind != Some(Kind::Pull) {
        let found = view("issue", "number,title,url,body")?;
        // An issue's number can be a pull request's.
        if reference(&found.url).and_then(|found| found.kind) != Some(Kind::Pull) {
            return Ok(found);
        }
    }
    view("pr", &format!("{PULL_ITEM},body"))
}

/// Checks a pull request's branch out in `worktree`, as `branch` when its
/// own name is taken.
pub(crate) fn checkout(worktree: &Path, url: &str, branch: Option<&str>) -> Result<()> {
    let mut args = vec!["pr", "checkout", url];
    if let Some(branch) = branch {
        args.extend(["--branch", branch]);
    }
    gh(worktree, &args, tuning::PULL_CHECKOUT_LIMIT).map(|_| ())
}

/// The commits of a pull request, oldest first.
pub(crate) fn commits(worktree: &Path, url: &str) -> Result<Vec<String>> {
    #[derive(Deserialize)]
    struct Commits {
        commits: Vec<RawCommit>,
    }
    let json = gh(
        worktree,
        &["pr", "view", url, "--json", "commits"],
        tuning::PULL_READ_LIMIT,
    )?;
    let found: Commits = serde_json::from_str(&json).context("read what gh said")?;
    Ok(found.commits.into_iter().map(|commit| commit.oid).collect())
}

#[derive(Debug, Deserialize)]
struct Answer {
    data: Data,
}

#[derive(Debug, Deserialize)]
struct Data {
    resource: Option<Comments>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Comments {
    review_threads: Nodes<RawThread>,
    latest_reviews: Nodes<RawComment>,
    comments: Nodes<RawComment>,
}

#[derive(Debug, Deserialize)]
struct Nodes<T> {
    nodes: Vec<T>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawThread {
    is_resolved: bool,
    path: String,
    line: Option<u32>,
    comments: Nodes<RawComment>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawComment {
    /// `None` once the account is gone.
    author: Option<Author>,
    body: String,
    url: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    is_minimized: bool,
}

#[derive(Debug, Deserialize)]
struct Author {
    login: String,
    #[serde(default, rename = "__typename")]
    kind: String,
}

impl RawComment {
    fn said(self) -> (String, String) {
        let author = self
            .author
            .map_or("ghost".to_owned(), |author| author.login);
        (author, self.body)
    }
}

fn threads(json: &str) -> Result<Vec<Thread>> {
    let answer: Answer = serde_json::from_str(json).context("read what gh said")?;
    let Some(found) = answer.data.resource else {
        bail!("GitHub gave no pull request");
    };
    let mut threads: Vec<Thread> = found
        .review_threads
        .nodes
        .into_iter()
        .filter(|thread| !thread.is_resolved)
        .map(|thread| Thread {
            place: match thread.line {
                Some(line) => format!("{} line {line}", thread.path),
                None => thread.path,
            },
            link: thread
                .comments
                .nodes
                .first()
                .map(|comment| comment.url.clone())
                .unwrap_or_default(),
            comments: thread
                .comments
                .nodes
                .into_iter()
                .map(RawComment::said)
                .collect(),
            open: true,
        })
        .collect();
    let one = |place: &str, comment: RawComment, open: bool| Thread {
        place: place.to_owned(),
        link: comment.url.clone(),
        comments: vec![comment.said()],
        open,
    };
    threads.extend(
        found
            .latest_reviews
            .nodes
            .into_iter()
            .filter(|review| !review.body.trim().is_empty())
            .map(|review| {
                let open = review.state == "CHANGES_REQUESTED";
                one("review", review, open)
            }),
    );
    threads.extend(
        found
            .comments
            .nodes
            .into_iter()
            .filter(|comment| {
                !comment.is_minimized
                    && comment
                        .author
                        .as_ref()
                        .is_none_or(|author| author.kind != "Bot")
            })
            .map(|comment| one("comment", comment, false)),
    );
    Ok(threads)
}

/// Reads a pull request's unresolved threads, its reviews and its comments.
pub(crate) fn comments(worktree: &Path, url: &str) -> Result<Vec<Thread>> {
    let host = url
        .strip_prefix("https://")
        .and_then(|rest| rest.split('/').next())
        .with_context(|| format!("{url} is not a pull request's address"))?;
    threads(&gh(
        worktree,
        &[
            "api",
            "graphql",
            "--hostname",
            host,
            "-f",
            &format!("query={COMMENTS}"),
            "-f",
            &format!("url={url}"),
        ],
        tuning::PULL_READ_LIMIT,
    )?)
}

/// The command that merges a pull request while it is at the commit the
/// user saw. GitHub's own rules decide whether it may.
pub(crate) fn merge_argv(url: &str, head: &str, method: Method) -> Vec<String> {
    [
        "gh",
        "pr",
        "merge",
        url,
        &format!("--{}", method.name()),
        "--match-head-commit",
        head,
    ]
    .map(str::to_owned)
    .to_vec()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_job_that_ran_again_counts_once_and_a_status_counts_as_a_job() {
        let run = |name: &str, run: u32, started: u32, conclusion: &str| {
            format!(
                r#"{{"__typename":"CheckRun","name":"{name}","workflowName":"CI","status":"{}",
                "conclusion":"{conclusion}","startedAt":"2026-01-01T00:00:0{started}Z",
                "detailsUrl":"https://github.com/o/r/actions/runs/{run}/job/{started}"}}"#,
                if conclusion.is_empty() {
                    "IN_PROGRESS"
                } else {
                    "COMPLETED"
                }
            )
        };
        let jobs = [
            run("test", 1, 1, "FAILURE"),
            run("test", 1, 2, "SUCCESS"),
            run("lint", 1, 1, "CANCELLED"),
            run("lint", 2, 2, ""),
            run("build", 1, 1, "FAILURE"),
            run("build", 2, 2, "SUCCESS"),
            r#"{"__typename":"StatusContext","context":"ci/x","state":"PENDING","targetUrl":""}"#
                .to_owned(),
        ]
        .join(",");
        let found = pull(&format!(
            r#"{{"number":7,"url":"u","title":"t","state":"OPEN","isDraft":false,"headRefOid":"h",
            "baseRefName":"main","mergeable":"MERGEABLE","mergeStateStatus":"BLOCKED",
            "reviewDecision":"","statusCheckRollup":[{jobs}],"mergeCommit":null}}"#
        ))
        .unwrap();
        let jobs: Vec<(&str, Ci)> = found
            .jobs
            .iter()
            .map(|job| (job.name.as_str(), job.ci))
            .collect();
        assert_eq!(
            jobs,
            [
                ("CI / test", Ci::Passed),
                ("CI / lint", Ci::Running),
                ("CI / build", Ci::Failed),
                ("CI / build", Ci::Passed),
                ("ci/x", Ci::Running),
            ],
            "a failure in another workflow run still counts"
        );
        assert!(!found.allowed());
    }

    #[test]
    fn resolved_threads_minimized_comments_and_bots_stay_out() {
        let found = threads(
            r#"{"data":{"resource":{
            "reviewThreads":{"nodes":[
              {"isResolved":true,"path":"a","line":1,"comments":{"nodes":[]}},
              {"isResolved":false,"path":"a","line":3,"comments":{"nodes":[
                {"author":{"login":"ann"},"body":"why?","url":"l"},{"author":null,"body":"so","url":"m"}]}}]},
            "latestReviews":{"nodes":[
              {"state":"APPROVED","author":{"login":"bo"},"body":"","url":"r"},
              {"state":"CHANGES_REQUESTED","author":{"login":"cy"},"body":"no","url":"s"}]},
            "comments":{"nodes":[
              {"isMinimized":true,"author":{"login":"x","__typename":"User"},"body":"spam","url":"t"},
              {"isMinimized":false,"author":{"login":"b","__typename":"Bot"},"body":"cov","url":"u"},
              {"isMinimized":false,"author":{"login":"di","__typename":"User"},"body":"hi","url":"v"}]}}}}"#,
        )
        .unwrap();
        let shown: Vec<(String, bool)> = found
            .iter()
            .map(|thread| (twyx_core::landing::thread_text(thread), thread.open))
            .collect();
        assert_eq!(
            shown,
            [
                ("a line 3\n@ann: why?\n@ghost: so".to_owned(), true),
                ("review\n@cy: no".to_owned(), true),
                ("comment\n@di: hi".to_owned(), false),
            ]
        );
    }
}
