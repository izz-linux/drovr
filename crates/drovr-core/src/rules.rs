//! What the watcher does about a change it saw (`watch.rules`): `wake` the
//! agent that owns the work with what it needs to act (the failing log,
//! the review), `ask` you in the Inbox first, or `ignore` it. Each trigger
//! fires once per PR head (`new_review` once per review), so a failure that stays failed doesn't wake an
//! agent again until it pushes.

use crate::engine::{truncate, Engine};
use crate::ledger;
use crate::outcomes::is_repo;
use crate::review;
use crate::shell::{self, quote};
use crate::store::Agent;
use crate::watch::{Pr, Ticket};
use serde_json::{json, Value};
use std::time::Duration;

/// The agent that should act on a ticket: its build stage, else a worker
/// or solo agent on it that isn't stopped (the most recent first), else its
/// group's lead.
pub fn owner_of(engine: &Engine, ticket: &str) -> Option<Agent> {
    let on = agents_on(engine, ticket);
    let active = |a: &&Agent| !matches!(a.run_state.as_str(), "stopped");
    on.iter()
        .filter(active)
        .find(|a| a.stage == "build")
        .or_else(|| on.iter().filter(active).find(|a| a.role != "orchestrator"))
        .or_else(|| on.iter().find(|a| a.role == "orchestrator"))
        .cloned()
}

/// The agents on a ticket, by its own key or their group's, the most
/// recent first.
fn agents_on(engine: &Engine, ticket: &str) -> Vec<Agent> {
    let groups = engine.store.groups().unwrap_or_default();
    let mut on: Vec<Agent> = engine
        .store
        .agents(None)
        .unwrap_or_default()
        .into_iter()
        .filter(|a| {
            let own = ledger::tickets_in(&a.ticket);
            if !own.is_empty() {
                return own.iter().any(|k| k == ticket);
            }
            groups
                .iter()
                .find(|g| g.name == a.group_name)
                .is_some_and(|g| ledger::tickets_in(&g.ticket).iter().any(|k| k == ticket))
        })
        .collect();
    on.sort_by(|a, b| b.updated.total_cmp(&a.updated));
    on
}

/// Who acts on a PR's events: the agent that pushed it, kept in
/// `pr.owner` once found, while it isn't stopped. Failing that, the
/// ticket's owner, unless two or more builders are on it: then its group's
/// lead, rather than a guess.
fn pr_owner(engine: &Engine, pr: &mut Pr, ticket: &str) -> Option<Agent> {
    let active = |a: &Agent| a.run_state != "stopped";
    if !pr.owner.is_empty() {
        if let Some(a) = engine.store.agent(&pr.owner).ok().flatten().filter(active) {
            return Some(a);
        }
    }
    if let Some(a) = pusher_of(engine, pr) {
        pr.owner.clone_from(&a.name);
        return Some(a);
    }
    let on = agents_on(engine, ticket);
    if on
        .iter()
        .filter(|a| active(a) && a.stage == "build")
        .count()
        >= 2
    {
        return on.into_iter().find(|a| a.role == "orchestrator");
    }
    owner_of(engine, ticket)
}

/// The lead of the group `owner` is in, else of the ticket's group.
fn lead_of(engine: &Engine, ticket: &str, owner: Option<&Agent>) -> Option<Agent> {
    let lead = |a: &Agent| a.role == "orchestrator";
    match owner
        .map(|o| o.group_name.as_str())
        .filter(|g| !g.is_empty())
    {
        Some(group) => engine
            .store
            .agents(None)
            .unwrap_or_default()
            .into_iter()
            .find(|a| lead(a) && a.group_name == group),
        None => agents_on(engine, ticket).into_iter().find(lead),
    }
}

/// The agent that pushed a PR: one that isn't stopped or reviewing, and has
/// the PR's branch checked out in a clone of its repo, the most recent
/// first. It needn't have taken the ticket.
fn pusher_of(engine: &Engine, pr: &Pr) -> Option<Agent> {
    if pr.branch.is_empty() {
        return None;
    }
    let mut on = engine.store.agents(None).unwrap_or_default();
    on.retain(|a| a.run_state != "stopped" && a.stage != crate::config::REVIEW);
    on.sort_by(|a, b| b.updated.total_cmp(&a.updated));
    on.into_iter().find(|a| {
        review::roots(&a.cwd, &engine.transcripts(a))
            .iter()
            .filter_map(|root| review::checked_out(root))
            .any(|(branch, remote)| branch == pr.branch && is_repo(&remote, &pr.repo))
    })
}

/// Act on what changed on a PR since the last poll.
pub fn on_pr(engine: &Engine, before: &Pr, pr: &mut Pr) {
    let green = |p: &Pr| {
        p.state == "OPEN"
            && !p.draft
            && p.review == "APPROVED"
            && matches!(p.ci.as_str(), "success" | "none")
            && p.mergeable == "MERGEABLE"
    };
    let mut triggers = vec![];
    if pr.ci == "failure" && before.ci != "failure" {
        triggers.push("ci_failed");
    }
    if pr.state == "OPEN"
        && pr.ci == "success"
        && matches!(before.ci.as_str(), "pending" | "failure")
    {
        triggers.push("ci_passed");
    }
    if pr.review == "CHANGES_REQUESTED" && before.review != "CHANGES_REQUESTED" {
        triggers.push("changes_requested");
    } else if pr.reviews > before.reviews && pr.review != "APPROVED" {
        // An approval is news for you (approved_green), not work for the agent.
        triggers.push("new_review");
    }
    if pr.mergeable == "CONFLICTING" && before.mergeable != "CONFLICTING" {
        triggers.push("conflict");
    }
    if green(pr) && !green(before) {
        triggers.push("approved_green");
    }
    if pr.state == "OPEN"
        && !pr.draft
        && matches!(pr.ci.as_str(), "success" | "none")
        && pr.mergeable == "MERGEABLE"
        && !matches!(pr.review.as_str(), "APPROVED" | "CHANGES_REQUESTED")
    {
        triggers.push("ready_for_review");
    }
    if pr.state == "MERGED" && before.state != "MERGED" {
        triggers.push("merged");
    }
    if pr.state == "CLOSED" && before.state != "CLOSED" {
        triggers.push("pr_closed");
    }
    let mut fresh = vec![];
    for trigger in triggers {
        let key = if trigger == "new_review" {
            format!("new_review@{}#{}", pr.head, pr.reviews)
        } else {
            format!("{trigger}@{}", pr.head)
        };
        if !pr.fired.contains(&key) {
            pr.fired.push(key);
            fresh.push(trigger);
        }
    }
    let Some(ticket) = pr.tickets.first().cloned() else {
        return;
    };
    if fresh.is_empty() {
        return;
    }
    let owner = pr_owner(engine, pr, &ticket);
    // Each agent gets one prompt for everything this poll found.
    let mut wakes: Vec<(String, Vec<String>)> = vec![];
    let mut wake = |agent: String, text: String| match wakes.iter_mut().find(|(a, _)| *a == agent) {
        Some((_, texts)) => texts.push(text),
        None => wakes.push((agent, vec![text])),
    };
    for &trigger in &fresh {
        let (text, todo) = pr_text(engine, trigger, pr);
        let title = format!("{ticket} · PR #{}: {}", pr.number, headline(trigger));
        if let Some((agent, text)) = act(
            engine,
            trigger,
            &ticket,
            owner.as_ref(),
            &title,
            (&text, &todo),
            json!({ "pr": pr.url }),
        ) {
            wake(agent, text);
        }
        if trigger == "merged" {
            draft_close(engine, &ticket, pr);
        }
    }
    let copied: Vec<&str> = fresh
        .iter()
        .copied()
        .filter(|t| engine.cfg.watch.lead_copy.iter().any(|c| c == t))
        .collect();
    if let (false, Some(lead)) = (copied.is_empty(), lead_of(engine, &ticket, owner.as_ref())) {
        let owned_by_lead = owner.as_ref().is_some_and(|o| o.name == lead.name);
        if lead.run_state != "stopped" && !owned_by_lead {
            engine.record(
                &lead.name,
                "wake",
                json!({ "reason": "lead_copy", "triggers": copied, "ticket": ticket, "by": "watcher", "pr": pr.url }),
            );
            wake(lead.name.clone(), lead_text(pr, owner.as_ref(), &copied));
        }
    }
    for (agent, texts) in wakes {
        if let Err(e) = engine.prompt(&agent, &texts.join("\n\n")) {
            eprintln!("drovr: couldn't wake {agent}: {e:#}");
        }
    }
}

/// A PR's state for its group's lead, which doesn't own it: no instructions.
fn lead_text(pr: &Pr, owner: Option<&Agent>, triggers: &[&str]) -> String {
    let or_none = |s: &str| {
        if s.is_empty() {
            "none".to_string()
        } else {
            s.to_string()
        }
    };
    format!(
        "[drovr] For your information: PR #{} in {} ({}) for {}: {}.\n{}\n\
         Owner: {}. head {}, CI {}, mergeable {}, draft {}, review {}.",
        pr.number,
        pr.repo,
        pr.title,
        pr.tickets.join(", "),
        triggers.join(", "),
        pr.url,
        owner.map(|o| o.name.as_str()).unwrap_or("nobody"),
        or_none(&pr.head),
        or_none(&pr.ci),
        or_none(&pr.mergeable),
        pr.draft,
        or_none(&pr.review),
    )
}

/// Act on what changed on a ticket in Jira since the last poll, leaving
/// out what drovr posted itself. A ticket no agent works on isn't news for
/// anyone: the change is in its record, and that's all.
pub fn on_ticket(engine: &Engine, t: &Ticket, changes: &[(&'static str, Value)]) {
    let changes: Vec<_> = changes
        .iter()
        .filter(|(kind, d)| !drovrs_own(engine, &t.key, kind, d))
        .collect();
    let owner = owner_of(engine, &t.key);
    if owner.is_none() {
        return;
    }
    let lines: Vec<String> = changes
        .iter()
        .filter_map(|(kind, d)| match *kind {
            "jira_status" => Some(format!(
                "- Status: {} → {}",
                d["from"].as_str()?,
                d["to"].as_str()?
            )),
            "jira_assignee" => Some(format!(
                "- Assignee: {} → {}",
                d["from"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("nobody"),
                d["to"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("nobody")
            )),
            "jira_comment" => Some(format!("- New comment: {}", d["latest"].as_str()?)),
            "sprint_left" => Some("- It left the sprint.".into()),
            _ => None,
        })
        .collect();
    if lines.is_empty() {
        return;
    }
    let text = format!(
        "[drovr] {} changed in Jira ({}):\n{}\n{}",
        t.key,
        t.summary,
        lines.join("\n"),
        t.url
    );
    let title = format!("{} changed in Jira", t.key);
    if let Some((agent, text)) = act(
        engine,
        "jira_changed",
        &t.key,
        owner.as_ref(),
        &title,
        (&text, ""),
        json!({}),
    ) {
        if let Err(e) = engine.prompt(&agent, &text) {
            eprintln!("drovr: couldn't wake {agent}: {e:#}");
        }
    }
}

fn headline(trigger: &str) -> &'static str {
    match trigger {
        "ci_failed" => "CI failed",
        "ci_passed" => "CI passed",
        "ready_for_review" => "green, waiting on review",
        "changes_requested" => "changes requested",
        "new_review" => "new review",
        "conflict" => "merge conflict",
        "approved_green" => "approved and green, ready to merge",
        "merged" => "merged",
        "pr_closed" => "closed without merging",
        _ => "changed",
    }
}

/// Whether a change is one drovr made: a comment it posted or a move it
/// made since the last poll. Each post accounts for one change.
fn drovrs_own(engine: &Engine, ticket: &str, kind: &str, d: &Value) -> bool {
    let (echo, new) = match kind {
        "jira_comment" => ("comment", d["new"].as_u64().unwrap_or(1)),
        "jira_status" => ("status", 1),
        _ => return false,
    };
    engine
        .store
        .take_jira_echoes(ticket, echo, new)
        .is_ok_and(|n| n >= new)
}

/// Wake the owner, or ask you, as `watch.rules` says for `trigger`. `what`
/// is what happened and what the owner should do about it: the agent gets
/// both; you see what happened, and what Send to would ask it. A wake is
/// recorded and returned, as (agent, prompt), for the caller to send.
fn act(
    engine: &Engine,
    trigger: &str,
    ticket: &str,
    owner: Option<&Agent>,
    title: &str,
    (happened, todo): (&str, &str),
    extra: Value,
) -> Option<(String, String)> {
    let text = if todo.is_empty() {
        happened.to_string()
    } else {
        format!("{happened}\n{todo}")
    };
    let text = text.as_str();
    let mut action = engine.cfg.watch.rules.action(trigger).to_string();
    // A stopped agent isn't woken behind your back; nor is nobody.
    if action == "wake" && owner.is_none_or(|o| o.run_state == "stopped") {
        action = "ask".into();
    }
    match action.as_str() {
        "wake" => {
            let o = owner.expect("checked above");
            let mut data = json!({ "reason": trigger, "ticket": ticket, "by": "watcher" });
            merge(&mut data, extra);
            engine.record(&o.name, "wake", data);
            return Some((o.name.clone(), text.to_string()));
        }
        "ask" => {
            let options: Vec<String> = owner
                .map(|o| vec![format!("Send to {}", o.name)])
                .unwrap_or_default();
            let mut payload = json!({ "ticket": ticket, "trigger": trigger, "text": text, "agent": owner.map(|o| o.name.clone()) });
            merge(&mut payload, extra);
            let agent = owner.map(|o| o.name.as_str()).unwrap_or("watcher");
            let mut body = happened.trim_start_matches("[drovr] ").to_string();
            if let (Some(o), false) = (owner, todo.is_empty()) {
                body += &format!(
                    "\n\n**Send to {}** passes this on, asking it to: {todo}",
                    o.name
                );
            }
            match engine
                .store
                .add_item(agent, "watch", title, &body, &options, &payload)
            {
                Ok(id) => engine.record_item(id),
                Err(e) => eprintln!("drovr: couldn't add a watcher item: {e:#}"),
            }
        }
        _ => {}
    }
    None
}

fn merge(into: &mut Value, from: Value) {
    if let (Some(o), Value::Object(f)) = (into.as_object_mut(), from) {
        o.extend(f);
    }
}

/// What happened on a PR, with the details the owner needs, and what it
/// should do about it.
fn pr_text(engine: &Engine, trigger: &str, pr: &Pr) -> (String, String) {
    let you = engine.cfg.your_name();
    let head = format!(
        "[drovr] PR #{} in {} ({}) for {}: {}.\n{}\n",
        pr.number,
        pr.repo,
        pr.title,
        pr.tickets.join(", "),
        headline(trigger),
        pr.url
    );
    let gh = quote(&engine.cfg.watch.gh);
    match trigger {
        "ci_failed" => {
            let mut s = format!("{head}\nFailing: {}\n", pr.failing.join(", "));
            if let Some(log) = failed_log(&gh, pr) {
                s += &format!("\nThe end of the failing log:\n```\n{log}\n```\n");
            } else if !pr.failing_urls.is_empty() {
                s += &format!("\nDetails: {}\n", pr.failing_urls.join(" "));
            }
            (s, "Find the cause, fix it on the PR's branch and push. If the failure isn't from this change, say so instead.".into())
        }
        "changes_requested" | "new_review" => {
            let mut s = head;
            if let Some(r) = reviews(&gh, pr) {
                s += &format!("\n{r}\n");
            }
            (
                s,
                "Address what the review asks for and push, or reply on the PR where you disagree."
                    .into(),
            )
        }
        "ci_passed" => (
            head + "\nIts checks all passed.",
            "Continue with what you were waiting on for this PR. If nothing is left, say so."
                .into(),
        ),
        "ready_for_review" => (
            head + "\nIts checks pass and it has no conflicts; it needs a review.",
            String::new(),
        ),
        "conflict" => (
            head,
            "Merge the base branch in, resolve the conflicts, run the checks, and push.".into(),
        ),
        "approved_green" => (
            head + "\nIt's approved, its checks pass and it has no conflicts.",
            String::new(),
        ),
        "merged" => (
            head,
            format!("Wrap up: say what's left on the ticket, and what {you} should know."),
        ),
        _ => (head, String::new()),
    }
}

/// The end of the first failing GitHub Actions run's log.
fn failed_log(gh: &str, pr: &Pr) -> Option<String> {
    let run = pr.failing_urls.iter().find_map(|u| {
        let rest = u.split("/actions/runs/").nth(1)?;
        let id: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        (!id.is_empty()).then_some(id)
    })?;
    let cmd = format!("{gh} run view {run} -R {} --log-failed", quote(&pr.repo));
    let out = shell::sh(&cmd, None, None, Duration::from_secs(60)).ok()?;
    let lines: Vec<&str> = out.stdout.lines().collect();
    let tail = lines[lines.len().saturating_sub(150)..].join("\n");
    (!tail.trim().is_empty()).then(|| tail_chars(&tail, 12_000))
}

fn tail_chars(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        s.to_string()
    } else {
        format!("…{}", s.chars().skip(n - max).collect::<String>())
    }
}

/// A PR's review threads, a page at a time (`gh api graphql --paginate`).
const THREADS: &str =
    "query($owner: String!, $name: String!, $number: Int!, $endCursor: String) { \
    repository(owner: $owner, name: $name) { pullRequest(number: $number) { \
    reviewThreads(first: 100, after: $endCursor) { pageInfo { hasNextPage endCursor } \
    nodes { isResolved isOutdated path line originalLine \
    comments(first: 20) { nodes { author { login } body } } } } } } }";

/// Each reviewer's latest review, and every unresolved review thread on a PR.
fn reviews(gh: &str, pr: &Pr) -> Option<String> {
    let run = |cmd: &str| shell::sh(cmd, None, None, Duration::from_secs(60)).ok();
    let login = |v: &Value| v["author"]["login"].as_str().unwrap_or("?").to_string();
    let text = |v: &Value, max: usize| truncate(v["body"].as_str().unwrap_or("").trim(), max);
    let mut out = String::new();

    let v = run(&format!("{gh} pr view {} --json reviews", quote(&pr.url)))
        .and_then(|o| serde_json::from_str::<Value>(&o.stdout).ok())
        .unwrap_or_default();
    let mut latest: Vec<&Value> = vec![];
    for r in v["reviews"].as_array().into_iter().flatten() {
        latest.retain(|l| login(l) != login(r));
        latest.push(r);
    }
    for r in latest {
        out += &format!(
            "Review by {} ({}): {}\n",
            login(r),
            r["state"].as_str().unwrap_or(""),
            text(r, 2000)
        );
    }

    let (owner, name) = pr.repo.split_once('/').unwrap_or_default();
    let pages = run(&format!(
        "{gh} api graphql --paginate -f query={} -f owner={} -f name={} -F number={}",
        quote(THREADS),
        quote(owner),
        quote(name),
        pr.number
    ))
    .map(|o| o.stdout)
    .unwrap_or_default();
    let (mut read, mut missed) = (0, false);
    let mut open: Vec<Value> = vec![];
    for page in serde_json::Deserializer::from_str(&pages).into_iter::<Value>() {
        let nodes = page.ok().and_then(|p| {
            p["data"]["repository"]["pullRequest"]["reviewThreads"]["nodes"]
                .as_array()
                .cloned()
        });
        match nodes {
            Some(n) => {
                read += 1;
                open.extend(n.into_iter().filter(|t| t["isResolved"] != true));
            }
            None => missed = true,
        }
    }
    if !open.is_empty() {
        out += &format!("\n{} unresolved review threads:\n", open.len());
    }
    for t in &open {
        let line = t["line"].as_u64().or_else(|| t["originalLine"].as_u64());
        let mut place = format!("{}:{}", t["path"].as_str().unwrap_or(""), line.unwrap_or(0));
        if t["isOutdated"] == true {
            place += " (outdated)";
        }
        for (i, c) in t["comments"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let at = if i == 0 {
                format!("- {place}")
            } else {
                "  reply by".into()
            };
            out += &format!("{at} {}: {}\n", login(c), text(c, 1000));
        }
    }
    if read == 0 || missed {
        out += "\ndrovr couldn't read all of the review threads; read them on the PR.\n";
    }
    (!out.is_empty()).then_some(out)
}

/// When a ticket's PR merges, draft the Jira update for you to post: a
/// comment, and the move to `watch.merged_transition` if it's set.
fn draft_close(engine: &Engine, ticket: &str, pr: &Pr) {
    if !engine.cfg.jira.comment_cmd.trim().is_empty() {
        let body = format!("Merged {}#{}: {}\n{}", pr.repo, pr.number, pr.title, pr.url);
        let _ = draft_jira(engine, "watcher", ticket, "comment", &body, "", "");
    }
    let to = engine.cfg.watch.merged_transition.trim();
    if !to.is_empty() && !engine.cfg.jira.transition_cmd.trim().is_empty() {
        let _ = draft_jira(engine, "watcher", ticket, "transition", "", to, "");
    }
}

/// When you dispatch a ticket, move it with `watch.dispatch_transition`
/// (say, to In Progress), unless the watcher last saw it already started.
/// It's posted straight away; if Jira refuses, the move waits in the Inbox
/// as a draft, with the error, for you to fix and post or dismiss.
pub fn move_on_dispatch(engine: &Engine, key: &str) {
    move_on_dispatch_seen(engine, key, &crate::watch::load().tickets);
}

fn move_on_dispatch_seen(
    engine: &Engine,
    key: &str,
    seen: &std::collections::BTreeMap<String, Ticket>,
) {
    let to = engine.cfg.watch.dispatch_transition.trim();
    if !engine.cfg.workflow.enabled
        || to.is_empty()
        || engine.cfg.jira.transition_cmd.trim().is_empty()
    {
        return;
    }
    let key = key.trim().to_uppercase();
    // Started or done already: moving it back to In Progress would be wrong.
    if seen
        .get(&key)
        .is_some_and(|t| !matches!(t.category.as_str(), "" | "new"))
    {
        return;
    }
    match crate::sources::Sources::new(&engine.cfg).jira_transition(&key, to, "") {
        Ok(_) => {
            let _ = engine.store.add_jira_echo(&key, "status");
            engine.record_ticket(
                &key,
                "jira_moved",
                json!({ "transition": to, "on": "dispatch", "by": "drovr" }),
            )
        }
        Err(e) => {
            let body = format!("Moving {key} when you dispatched it failed:\n{e:#}");
            let _ = draft_jira(engine, "watcher", &key, "transition", &body, to, "");
        }
    }
}

/// A Jira update for you to edit and post: a comment, or a move to
/// `transition` (with `fields`, JSON, when it needs any).
pub fn draft_jira(
    engine: &Engine,
    agent: &str,
    ticket: &str,
    action: &str,
    body: &str,
    transition: &str,
    fields: &str,
) -> anyhow::Result<i64> {
    let title = match action {
        "comment" => format!("{ticket}: comment"),
        _ => format!("{ticket}: move to {transition}"),
    };
    let id = engine.store.add_item(
        agent,
        "jira",
        &title,
        body,
        &[],
        &json!({ "ticket": ticket, "action": action, "body": body, "transition": transition, "fields": fields }),
    )?;
    engine.record_item(id);
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, Rules};
    use crate::store::Store;

    fn setup(name: &str) -> (std::path::PathBuf, Engine) {
        let dir = std::env::temp_dir().join(format!("drovr-rules-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = Config::default();
        cfg.workflow.enabled = true;
        cfg.defaults.auto_wake = false;
        cfg.reports.dir = dir.join("plans").display().to_string();
        cfg.watch.gh = "false".into();
        cfg.jira.comment_cmd = "echo {body}".into();
        cfg.jira.transition_cmd = "echo {transition}".into();
        cfg.watch.merged_transition = "Complete".into();
        let engine = Engine::with(Store::open(&dir.join("t.db")).unwrap(), cfg, "drovr".into());
        engine
            .store
            .add_group("wif", "", "SRE-3229", "/tmp", "", false)
            .unwrap();
        (dir, engine)
    }

    fn pr(ci: &str, review: &str, mergeable: &str, state: &str) -> Pr {
        Pr {
            url: "https://github.com/o/r/pull/7".into(),
            repo: "o/r".into(),
            number: 7,
            title: "feat(SRE-3229): kinds".into(),
            tickets: vec!["SRE-3229".into()],
            state: state.into(),
            ci: ci.into(),
            review: review.into(),
            mergeable: mergeable.into(),
            head: "a1".into(),
            ..Pr::default()
        }
    }

    fn asking(engine: &mut Engine) {
        let r = &mut engine.cfg.watch.rules;
        r.ci_passed = "ask".into();
        r.ready_for_review = "ask".into();
        r.new_review = "ask".into();
    }

    fn fake_gh(dir: &std::path::Path, reviews: &Value, threads: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(dir.join("reviews.json"), reviews.to_string()).unwrap();
        std::fs::write(dir.join("threads.json"), threads).unwrap();
        let d = dir.display();
        let gh = dir.join("gh");
        std::fs::write(
            &gh,
            format!("#!/bin/sh\ncase \"$1 $2\" in\n\"pr view\") cat {d}/reviews.json;;\n\"api graphql\") cat {d}/threads.json;;\nesac\n"),
        )
        .unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        gh.display().to_string()
    }

    fn thread(n: usize, resolved: bool, outdated: bool) -> Value {
        json!({ "isResolved": resolved, "isOutdated": outdated, "path": "a.rs", "line": n, "originalLine": n,
                "comments": { "nodes": [
                    { "author": { "login": "bot" }, "body": format!("finding {n}.") },
                    { "author": null, "body": format!("reply {n}.") }
                ] } })
    }

    fn threads_page(threads: Vec<Value>) -> String {
        json!({ "data": { "repository": { "pullRequest": { "reviewThreads": { "nodes": threads } } } } })
            .to_string()
    }

    #[test]
    fn sends_every_unresolved_thread() {
        let (dir, _engine) = setup("threads");
        // Two pages, as `gh api graphql --paginate` prints them.
        let pages = [
            threads_page((1..=100).map(|n| thread(n, n == 2, n == 3)).collect()),
            threads_page(vec![thread(101, false, false)]),
        ]
        .concat();
        let gh = fake_gh(&dir, &json!({ "reviews": [] }), &pages);
        let pr = pr("success", "REVIEW_REQUIRED", "MERGEABLE", "OPEN");
        let text = reviews(&quote(&gh), &pr).unwrap();
        for n in [1, 3, 50, 100, 101] {
            assert!(text.contains(&format!("finding {n}.")), "{n}");
            assert!(text.contains(&format!("reply {n}.")), "{n}");
        }
        assert!(!text.contains("finding 2."), "resolved");
        assert!(text.contains("a.rs:3 (outdated)"));
        assert!(text.contains("100 unresolved"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn sends_each_reviewers_latest_review() {
        let (dir, _engine) = setup("latest-reviews");
        let review = |who: &str, body: &str| json!({ "author": { "login": who }, "state": "COMMENTED", "body": body });
        let all = json!({ "reviews": [
            review("ann", "ann early"), review("bot-a", "a"), review("bot-b", "b"),
            review("bot-c", "c"), review("ann", "ann late"), review("bot-d", "d")
        ] });
        let gh = fake_gh(&dir, &all, &threads_page(vec![]));
        let pr = pr("success", "REVIEW_REQUIRED", "MERGEABLE", "OPEN");
        let text = reviews(&quote(&gh), &pr).unwrap();
        for who in ["bot-a", "bot-b", "bot-c", "bot-d"] {
            assert!(text.contains(&format!("Review by {who}")), "{who}");
        }
        assert!(text.contains("ann late") && !text.contains("ann early"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn says_when_review_comments_could_not_be_read() {
        let (dir, _engine) = setup("threads-fail");
        let pr = pr("success", "REVIEW_REQUIRED", "MERGEABLE", "OPEN");
        for bad in ["", "{\"errors\":[{\"message\":\"no\"}]}"] {
            let gh = fake_gh(&dir, &json!({ "reviews": [] }), bad);
            let text = reviews(&quote(&gh), &pr).unwrap_or_default();
            assert!(text.contains("couldn't read"), "{bad:?}: {text}");
        }
        // Nothing to say when there's nothing.
        let gh = fake_gh(&dir, &json!({ "reviews": [] }), &threads_page(vec![]));
        assert_eq!(reviews(&quote(&gh), &pr), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn ci_passed_fires_when_checks_turn_green() {
        let (dir, mut engine) = setup("ci-passed");
        asking(&mut engine);
        for from in ["pending", "failure"] {
            let before = pr(from, "REVIEW_REQUIRED", "MERGEABLE", "OPEN");
            let mut now = pr("success", "REVIEW_REQUIRED", "MERGEABLE", "OPEN");
            on_pr(&engine, &before, &mut now);
            assert!(now.fired.contains(&"ci_passed@a1".to_string()), "{from}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn ci_passed_ignores_a_pr_seen_green_first() {
        let (dir, mut engine) = setup("ci-first");
        asking(&mut engine);
        let before = Pr {
            state: "OPEN".into(),
            ..Pr::default()
        };
        let mut now = pr("success", "REVIEW_REQUIRED", "MERGEABLE", "OPEN");
        on_pr(&engine, &before, &mut now);
        assert!(!now.fired.iter().any(|k| k.starts_with("ci_passed@")));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn ready_for_review_fires_once_per_head() {
        let (dir, mut engine) = setup("ready");
        asking(&mut engine);
        let before = pr("success", "REVIEW_REQUIRED", "MERGEABLE", "OPEN");
        let mut now = before.clone();
        on_pr(&engine, &before, &mut now);
        assert_eq!(now.fired, ["ready_for_review@a1"]);
        on_pr(&engine, &before, &mut now);
        assert_eq!(engine.store.items(Some("pending"), 50).unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn ready_for_review_needs_green_mergeable_and_no_decision() {
        let (dir, mut engine) = setup("ready-not");
        asking(&mut engine);
        let fires = |engine: &Engine, now: &Pr| {
            let mut now = now.clone();
            on_pr(engine, &now.clone(), &mut now);
            now.fired.contains(&"ready_for_review@a1".to_string())
        };
        let base = pr("success", "REVIEW_REQUIRED", "MERGEABLE", "OPEN");
        let mut draft = base.clone();
        draft.draft = true;
        assert!(!fires(&engine, &draft));
        for review in ["CHANGES_REQUESTED", "APPROVED"] {
            let p = pr("success", review, "MERGEABLE", "OPEN");
            assert!(!fires(&engine, &p), "{review}");
        }
        assert!(!fires(
            &engine,
            &pr("success", "REVIEW_REQUIRED", "CONFLICTING", "OPEN")
        ));
        for ci in ["failure", "pending"] {
            let p = pr(ci, "REVIEW_REQUIRED", "MERGEABLE", "OPEN");
            assert!(!fires(&engine, &p), "{ci}");
        }
        assert!(fires(
            &engine,
            &pr("none", "REVIEW_REQUIRED", "MERGEABLE", "OPEN")
        ));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn new_review_fires_for_each_review_on_a_head() {
        let (dir, mut engine) = setup("each-review");
        asking(&mut engine);
        let mut before = pr("pending", "REVIEW_REQUIRED", "MERGEABLE", "OPEN");
        before.reviews = 0;
        let mut now = before.clone();
        now.reviews = 1;
        on_pr(&engine, &before, &mut now);
        assert!(now.fired.contains(&"new_review@a1#1".to_string()));
        let before = now.clone();
        now.reviews = 2;
        on_pr(&engine, &before, &mut now);
        assert!(now.fired.contains(&"new_review@a1#2".to_string()));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn default_rules_for_new_triggers() {
        let r = Rules::default();
        assert_eq!(r.action("ci_passed"), "wake");
        assert_eq!(r.action("ready_for_review"), "ask");
    }

    #[test]
    fn picks_who_acts() {
        let (dir, engine) = setup("owner");
        let add = |name: &str, role: &str, state: &str| {
            engine
                .store
                .add_agent(&Agent {
                    name: name.into(),
                    group_name: "wif".into(),
                    role: role.into(),
                    run_state: state.into(),
                    ..Agent::default()
                })
                .unwrap()
        };
        assert!(owner_of(&engine, "SRE-3229").is_none());
        add("wif-lead", "orchestrator", "idle");
        assert_eq!(owner_of(&engine, "SRE-3229").unwrap().name, "wif-lead");
        add("wif-api", "worker", "idle");
        assert_eq!(owner_of(&engine, "SRE-3229").unwrap().name, "wif-api");
        engine
            .store
            .set_agent("wif-api", "run_state", "stopped")
            .unwrap();
        assert_eq!(owner_of(&engine, "SRE-3229").unwrap().name, "wif-lead");
        assert!(owner_of(&engine, "SRE-1").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn asks_once_per_head_and_drafts_jira_on_merge() {
        let (dir, mut engine) = setup("act");
        // Nobody's on it, so even a wake rule asks you.
        let before = pr("pending", "REVIEW_REQUIRED", "MERGEABLE", "OPEN");
        let mut now = pr("failure", "REVIEW_REQUIRED", "MERGEABLE", "OPEN");
        on_pr(&engine, &before, &mut now);
        on_pr(&engine, &before, &mut now);
        let items = engine.store.items(Some("pending"), 50).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(
            (items[0].kind.as_str(), items[0].agent.as_str()),
            ("watch", "watcher")
        );
        assert!(items[0].title.contains("CI failed"));
        assert_eq!(now.fired, ["ci_failed@a1"]);

        // Approved and green, then merged: an ask each, plus the Jira drafts.
        // The approving review itself doesn't count as a new review.
        let mut green = pr("success", "APPROVED", "MERGEABLE", "OPEN");
        green.reviews = 1;
        let mut g = green.clone();
        on_pr(&engine, &now, &mut g);
        let mut merged = pr("success", "APPROVED", "MERGEABLE", "MERGED");
        merged.fired = g.fired.clone();
        on_pr(&engine, &green, &mut merged);
        let kinds: Vec<String> = engine
            .store
            .items(Some("pending"), 50)
            .unwrap()
            .iter()
            .map(|i| format!("{}:{}", i.kind, i.title))
            .collect();
        assert!(kinds.iter().any(|k| k.contains("ready to merge")));
        assert!(kinds
            .iter()
            .any(|k| k.starts_with("watch:") && k.contains("merged")));
        assert!(kinds.contains(&"jira:SRE-3229: comment".to_string()));
        assert!(kinds.contains(&"jira:SRE-3229: move to Complete".to_string()));
        // Posting a draft runs jira.comment_cmd with your edited text.
        let pending = |engine: &Engine| engine.store.items(Some("pending"), 50).unwrap();
        let comment = pending(&engine)
            .into_iter()
            .find(|i| i.title == "SRE-3229: comment")
            .unwrap();
        engine.answer(comment.id, "Merged, thanks all").unwrap();
        let posted = engine.store.item(comment.id).unwrap().unwrap();
        assert_eq!(
            (posted.status.as_str(), posted.answer.as_str()),
            ("answered", "Posted:\nMerged, thanks all")
        );
        // A failing post leaves the draft in the Inbox.
        engine.cfg.jira.transition_cmd = "false".into();
        let mv = pending(&engine)
            .into_iter()
            .find(|i| i.kind == "jira")
            .unwrap();
        assert!(engine.answer(mv.id, "Complete").is_err());
        assert_eq!(engine.store.item(mv.id).unwrap().unwrap().status, "pending");
        // All of it is in the ticket's record (CI failed, CI passed, ready to merge, merged, two Jira drafts).
        let t = ledger::timeline(&engine.cfg, "SRE-3229");
        assert_eq!(t.iter().filter(|e| e["kind"] == "asked").count(), 6);
        assert_eq!(t.iter().filter(|e| e["kind"] == "answered").count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn moves_a_dispatched_ticket_unless_it_already_started() {
        let (dir, mut engine) = setup("dispatch");
        let kinds = |engine: &Engine| -> Vec<String> {
            ledger::timeline(&engine.cfg, "SRE-3229")
                .iter()
                .map(|e| e["kind"].as_str().unwrap_or("").to_string())
                .collect()
        };
        let seen = |category: &str| {
            std::collections::BTreeMap::from([(
                "SRE-3229".to_string(),
                Ticket {
                    key: "SRE-3229".into(),
                    category: category.into(),
                    ..Ticket::default()
                },
            )])
        };
        // Not set: nothing happens.
        move_on_dispatch_seen(&engine, "sre-3229", &seen("new"));
        assert!(kinds(&engine).is_empty());
        engine.cfg.watch.dispatch_transition = "21".into();
        // Already in progress (or done): left alone.
        move_on_dispatch_seen(&engine, "SRE-3229", &seen("indeterminate"));
        assert!(kinds(&engine).is_empty());
        // To do, or not seen by the watcher: moved, and recorded.
        move_on_dispatch_seen(&engine, "SRE-3229", &seen("new"));
        move_on_dispatch_seen(&engine, "SRE-3229", &Default::default());
        assert_eq!(kinds(&engine), ["jira_moved", "jira_moved"]);
        // Both moves are drovr's, so the watcher won't report them back.
        assert_eq!(
            engine
                .store
                .take_jira_echoes("SRE-3229", "status", 5)
                .unwrap(),
            2
        );
        // Jira refuses: a draft with the error, to post or dismiss.
        engine.cfg.jira.transition_cmd = "echo no such transition >&2; false".into();
        move_on_dispatch_seen(&engine, "SRE-3229", &seen("new"));
        let draft = engine
            .store
            .items(Some("pending"), 50)
            .unwrap()
            .into_iter()
            .find(|i| i.kind == "jira")
            .unwrap();
        assert_eq!(draft.payload["transition"], "21");
        assert!(draft.body.contains("no such transition"), "{}", draft.body);
        // Off with the workflow.
        engine.cfg.workflow.enabled = false;
        engine.cfg.jira.transition_cmd = "echo {transition}".into();
        move_on_dispatch_seen(&engine, "SRE-3229", &seen("new"));
        assert_eq!(
            kinds(&engine).iter().filter(|k| *k == "jira_moved").count(),
            2
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn asks_you_with_what_happened_and_what_send_to_would_ask() {
        let (dir, mut engine) = setup("ask-wording");
        engine.cfg.defaults.your_name = "Izz".into();
        engine
            .store
            .add_agent(&Agent {
                name: "wif-api".into(),
                group_name: "wif".into(),
                role: "worker".into(),
                run_state: "working".into(),
                ..Agent::default()
            })
            .unwrap();
        let before = pr("success", "APPROVED", "MERGEABLE", "OPEN");
        let mut now = pr("success", "APPROVED", "MERGEABLE", "MERGED");
        on_pr(&engine, &before, &mut now);
        let item = engine
            .store
            .items(Some("pending"), 50)
            .unwrap()
            .into_iter()
            .find(|i| i.kind == "watch")
            .unwrap();
        // You read what happened, and what Send to would ask of the agent.
        assert!(item.body.starts_with("PR #7 in o/r"), "{}", item.body);
        assert!(item.body.ends_with(
            "**Send to wif-api** passes this on, asking it to: Wrap up: say what's left on the ticket, and what Izz should know."
        ), "{}", item.body);
        assert!(!item.body.contains("the human"));
        // The agent gets the whole of it.
        let text = item.payload["text"].as_str().unwrap();
        assert!(
            text.starts_with("[drovr] PR #7") && text.ends_with("what Izz should know."),
            "{text}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wakes_the_owner_with_what_changed() {
        let (dir, mut engine) = setup("wake");
        // Waking prompts; with a busy agent the prompt is queued, so nothing runs.
        engine
            .store
            .add_agent(&Agent {
                name: "wif-api".into(),
                group_name: "wif".into(),
                role: "worker".into(),
                run_state: "working".into(),
                ..Agent::default()
            })
            .unwrap();
        engine.cfg.watch.rules.conflict = "wake".into();
        let before = pr("success", "REVIEW_REQUIRED", "MERGEABLE", "OPEN");
        let mut now = pr("success", "REVIEW_REQUIRED", "CONFLICTING", "OPEN");
        on_pr(&engine, &before, &mut now);
        let queued = engine.store.queued("wif-api").unwrap();
        assert_eq!(queued.len(), 1);
        assert!(queued[0].body.contains("merge conflict"));
        assert!(queued[0].body.contains("Merge the base branch in"));
        let wake = ledger::timeline(&engine.cfg, "SRE-3229")
            .into_iter()
            .find(|e| e["kind"] == "wake")
            .unwrap();
        assert_eq!(
            (wake["reason"].as_str(), wake["by"].as_str()),
            (Some("conflict"), Some("watcher"))
        );
        // Ignored triggers do nothing.
        engine.cfg.watch.rules.approved_green = "ignore".into();
        let mut g = pr("success", "APPROVED", "MERGEABLE", "OPEN");
        on_pr(&engine, &now, &mut g);
        assert!(engine.store.items(Some("pending"), 50).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wakes_the_agent_on_the_prs_branch() {
        let (dir, engine) = setup("pusher");
        let repo = dir.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let git = |args: &str| {
            shell::sh(
                &format!("git {args}"),
                Some(&repo),
                None,
                Duration::from_secs(10),
            )
            .unwrap()
            .into_stdout("git")
            .unwrap()
        };
        git("init -q -b feat/kinds");
        git("remote add origin git@github.com:O/r.git");
        let add = |name: &str, group: &str, cwd: &str| {
            engine
                .store
                .add_agent(&Agent {
                    name: name.into(),
                    group_name: group.into(),
                    role: "worker".into(),
                    run_state: "working".into(),
                    cwd: cwd.into(),
                    ..Agent::default()
                })
                .unwrap()
        };
        // It pushed the branch but never took the ticket; another agent is on the ticket.
        add("pusher", "", &repo.display().to_string());
        add("wif-api", "wif", "/tmp");
        let before = pr("pending", "REVIEW_REQUIRED", "MERGEABLE", "OPEN");
        let mut now = pr("success", "REVIEW_REQUIRED", "MERGEABLE", "OPEN");
        now.branch = "feat/kinds".into();
        on_pr(&engine, &before.clone(), &mut now);
        let queued = engine.store.queued("pusher").unwrap();
        assert_eq!(queued.len(), 1);
        assert!(queued[0].body.contains("CI passed"));
        assert!(engine.store.queued("wif-api").unwrap().is_empty());

        // Stopped, it isn't woken: the ticket's agent is.
        engine
            .store
            .set_agent("pusher", "run_state", "stopped")
            .unwrap();
        let mut failed = pr("failure", "REVIEW_REQUIRED", "MERGEABLE", "OPEN");
        failed.branch = "feat/kinds".into();
        on_pr(&engine, &now, &mut failed);
        let woken = engine.store.queued("wif-api").unwrap();
        assert_eq!(woken.len(), 1);
        assert!(woken[0].body.contains("CI failed"));
        assert!(!engine
            .store
            .items(Some("pending"), 50)
            .unwrap()
            .iter()
            .any(|i| i.title.contains("CI")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A clone of `o/r` with `branch` checked out, and a way to switch it.
    fn clone_on(dir: &std::path::Path, branch: &str) -> (String, impl Fn(&str)) {
        let repo = dir.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let git = {
            let repo = repo.clone();
            move |args: &str| {
                shell::sh(
                    &format!("git {args}"),
                    Some(&repo),
                    None,
                    Duration::from_secs(10),
                )
                .unwrap()
                .into_stdout("git")
                .unwrap();
            }
        };
        git(&format!("init -q -b {branch}"));
        git("remote add origin git@github.com:o/r.git");
        (repo.display().to_string(), move |b: &str| {
            git(&format!("symbolic-ref HEAD refs/heads/{b}"))
        })
    }

    /// Adds a busy agent in `wif`, so a wake is queued rather than run.
    fn add_in_wif(engine: &Engine, name: &str, role: &str, stage: &str, cwd: &str) {
        engine
            .store
            .add_agent(&Agent {
                name: name.into(),
                group_name: "wif".into(),
                role: role.into(),
                stage: stage.into(),
                run_state: "working".into(),
                cwd: cwd.into(),
                ..Agent::default()
            })
            .unwrap();
    }

    fn on_branch(mut p: Pr) -> Pr {
        p.branch = "feat/kinds".into();
        p
    }

    #[test]
    fn a_reviewer_on_the_branch_never_owns_the_pr() {
        let (dir, engine) = setup("route-reviewer");
        let (repo, _) = clone_on(&dir, "feat/kinds");
        add_in_wif(&engine, "wif-api", "worker", "build", "/tmp");
        add_in_wif(&engine, "wif-api-review", "worker", "review", &repo);
        let before = on_branch(pr("pending", "REVIEW_REQUIRED", "MERGEABLE", "OPEN"));
        let mut now = on_branch(pr("failure", "REVIEW_REQUIRED", "MERGEABLE", "OPEN"));
        on_pr(&engine, &before, &mut now);
        assert_eq!(engine.store.queued("wif-api").unwrap().len(), 1);
        assert!(engine.store.queued("wif-api-review").unwrap().is_empty());
        assert_eq!(now.owner, "", "only a pusher is kept");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_agent_that_pushed_keeps_the_pr() {
        let (dir, mut engine) = setup("route-sticky");
        let (repo, switch) = clone_on(&dir, "feat/kinds");
        add_in_wif(&engine, "wif-route", "worker", "build", &repo);
        let before = on_branch(pr("pending", "REVIEW_REQUIRED", "MERGEABLE", "OPEN"));
        let mut now = on_branch(pr("failure", "REVIEW_REQUIRED", "MERGEABLE", "OPEN"));
        on_pr(&engine, &before, &mut now);
        assert_eq!(now.owner, "wif-route");
        // It moves on to another branch, and another builder is more recent.
        switch("feat/next");
        assert!(pusher_of(&engine, &now).is_none());
        add_in_wif(&engine, "wif-steps", "worker", "build", "/tmp");
        let mut conflict = now.clone();
        conflict.mergeable = "CONFLICTING".into();
        on_pr(&engine, &now, &mut conflict);
        assert_eq!(engine.store.queued("wif-route").unwrap().len(), 2);
        assert!(engine.store.queued("wif-steps").unwrap().is_empty());
        // Stopped, it gives the PR up.
        engine
            .store
            .set_agent("wif-route", "run_state", "stopped")
            .unwrap();
        let mut merged = conflict.clone();
        merged.state = "MERGED".into();
        engine.cfg.watch.rules.merged = "wake".into();
        on_pr(&engine, &conflict, &mut merged);
        assert_eq!(engine.store.queued("wif-steps").unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_builders_and_no_pusher_go_to_the_lead() {
        let (dir, engine) = setup("route-ambiguous");
        add_in_wif(&engine, "wif-lead", "orchestrator", "", "/tmp");
        add_in_wif(&engine, "wif-route", "worker", "build", "/tmp");
        add_in_wif(&engine, "wif-steps", "worker", "build", "/tmp");
        let before = on_branch(pr("pending", "REVIEW_REQUIRED", "MERGEABLE", "OPEN"));
        let mut now = on_branch(pr("failure", "REVIEW_REQUIRED", "MERGEABLE", "OPEN"));
        on_pr(&engine, &before, &mut now);
        let lead = engine.store.queued("wif-lead").unwrap();
        assert_eq!(lead.len(), 1);
        assert!(lead[0].body.contains("CI failed"), "{}", lead[0].body);
        assert!(engine.store.queued("wif-route").unwrap().is_empty());
        assert!(engine.store.queued("wif-steps").unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_lead_gets_one_copy_per_poll() {
        let (dir, engine) = setup("route-lead-copy");
        add_in_wif(&engine, "wif-lead", "orchestrator", "", "/tmp");
        add_in_wif(&engine, "wif-api", "worker", "build", "/tmp");
        // CI passes and a review lands in the same poll.
        let before = pr("pending", "REVIEW_REQUIRED", "MERGEABLE", "OPEN");
        let mut now = pr("success", "REVIEW_REQUIRED", "MERGEABLE", "OPEN");
        now.reviews = 1;
        on_pr(&engine, &before, &mut now);
        let builder = engine.store.queued("wif-api").unwrap();
        assert_eq!(builder.len(), 1, "one prompt for both triggers");
        assert!(builder[0].body.contains("CI passed"));
        assert!(builder[0].body.contains("new review"));
        let lead = engine.store.queued("wif-lead").unwrap();
        assert_eq!(lead.len(), 1, "one copy for the poll");
        for want in [
            "PR #7",
            "wif-api",
            "ci_passed",
            "new_review",
            "head a1",
            "MERGEABLE",
        ] {
            assert!(lead[0].body.contains(want), "{want}: {}", lead[0].body);
        }
        assert!(
            !lead[0].body.contains("Address what the review asks"),
            "a copy has no fix instructions"
        );

        // A failure is the builder's alone.
        let mut failed = now.clone();
        failed.head = "b2".into();
        failed.ci = "failure".into();
        on_pr(&engine, &now, &mut failed);
        assert_eq!(engine.store.queued("wif-lead").unwrap().len(), 1);
        assert_eq!(engine.store.queued("wif-api").unwrap().len(), 2);

        // A stopped lead gets nothing.
        engine
            .store
            .set_agent("wif-lead", "run_state", "stopped")
            .unwrap();
        let mut conflict = failed.clone();
        conflict.mergeable = "CONFLICTING".into();
        on_pr(&engine, &failed, &mut conflict);
        assert_eq!(engine.store.queued("wif-lead").unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_copy_when_the_lead_owns_the_pr() {
        let (dir, engine) = setup("route-lead-owns");
        add_in_wif(&engine, "wif-lead", "orchestrator", "", "/tmp");
        let before = pr("pending", "REVIEW_REQUIRED", "MERGEABLE", "OPEN");
        let mut now = pr("success", "REVIEW_REQUIRED", "MERGEABLE", "OPEN");
        on_pr(&engine, &before, &mut now);
        let lead = engine.store.queued("wif-lead").unwrap();
        assert_eq!(lead.len(), 1);
        assert!(lead[0].body.contains("Its checks all passed"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn ticket(status: &str) -> Ticket {
        Ticket {
            key: "SRE-3229".into(),
            summary: "kinds".into(),
            status: status.into(),
            ..Ticket::default()
        }
    }

    fn watch_items(engine: &Engine) -> Vec<crate::store::Item> {
        engine
            .store
            .items(Some("pending"), 50)
            .unwrap()
            .into_iter()
            .filter(|i| i.kind == "watch")
            .collect()
    }

    fn add_worker(engine: &Engine) {
        engine
            .store
            .add_agent(&Agent {
                name: "wif-api".into(),
                group_name: "wif".into(),
                role: "worker".into(),
                run_state: "working".into(),
                ..Agent::default()
            })
            .unwrap();
    }

    #[test]
    fn a_ticket_with_no_agent_is_only_recorded() {
        let (dir, engine) = setup("no-owner");
        let t = Ticket {
            key: "SRE-9999".into(),
            ..ticket("Done")
        };
        let moved = ("jira_status", json!({ "from": "In Review", "to": "Done" }));
        on_ticket(&engine, &t, &[moved]);
        on_ticket(&engine, &t, &[("sprint_left", json!({ "status": "Done" }))]);
        assert!(watch_items(&engine).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn skips_jira_changes_drovr_posted_itself() {
        let (dir, engine) = setup("echo");
        add_worker(&engine);
        engine.store.add_jira_echo("SRE-3229", "comment").unwrap();
        engine.store.add_jira_echo("SRE-3229", "status").unwrap();
        let mine = [
            (
                "jira_comment",
                json!({ "new": 1, "latest": "Izz: Merged o/r#7" }),
            ),
            ("jira_status", json!({ "from": "In Review", "to": "Done" })),
        ];
        on_ticket(&engine, &ticket("Done"), &mine);
        assert!(watch_items(&engine).is_empty());
        // Each echo covers one change only: the next is someone else's.
        let theirs = [(
            "jira_comment",
            json!({ "new": 1, "latest": "Parker: why?" }),
        )];
        on_ticket(&engine, &ticket("Done"), &theirs);
        let items = watch_items(&engine);
        assert_eq!(items.len(), 1);
        assert!(items[0].body.contains("Parker: why?"), "{}", items[0].body);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keeps_a_comment_posted_alongside_drovrs() {
        let (dir, engine) = setup("echo-mixed");
        add_worker(&engine);
        engine.store.add_jira_echo("SRE-3229", "comment").unwrap();
        let both = [(
            "jira_comment",
            json!({ "new": 2, "latest": "Parker: why?" }),
        )];
        on_ticket(&engine, &ticket("In Review"), &both);
        assert_eq!(watch_items(&engine).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn approving_a_jira_draft_marks_it_as_drovrs() {
        let (dir, engine) = setup("echo-post");
        let id = draft_jira(&engine, "watcher", "SRE-3229", "comment", "Done", "", "").unwrap();
        engine.answer(id, "Done").unwrap();
        assert!(
            engine
                .store
                .take_jira_echoes("SRE-3229", "comment", 5)
                .unwrap()
                == 1,
            "the comment is drovr's"
        );
        let id = draft_jira(
            &engine,
            "watcher",
            "SRE-3229",
            "transition",
            "",
            "Complete",
            "",
        )
        .unwrap();
        engine.answer(id, "Complete").unwrap();
        assert!(
            engine
                .store
                .take_jira_echoes("SRE-3229", "status", 5)
                .unwrap()
                == 1,
            "the move is drovr's"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
