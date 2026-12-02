//! Quick wins: small problems an agent spots outside its task and hands off.
//! Each is a folder under `quick-wins/` holding `win.json`, the source of
//! truth, and `handoff.md`, what a later agent reads to pick it up.

use crate::config::Config;
use crate::engine::{slug, Engine, NewAgent, NewGroup};
use crate::ledger::{self, Lock};
use crate::store::{now, Agent, Item};
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The Inbox item's kind, and the agent that owns it. Not the finder: its
/// items are dismissed when it's removed.
pub const KIND: &str = "quick_win";
pub const OWNER: &str = "quick-wins";
pub const OPTIONS: [&str; 4] = [
    "Ticket + solo agent",
    "Ticket + group with lead",
    "Solo agent, no ticket",
    "Dismiss",
];

const SIZES: [&str; 3] = ["small", "medium", "large"];

/// What an agent reports.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Report {
    pub repo: String,
    pub key: String,
    pub title: String,
    pub files: Vec<String>,
    pub problem: String,
    pub fix: String,
    pub verify: String,
    pub notes: String,
    pub size: String,
    pub technology: String,
}

/// Who found a win, and when.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Finder {
    pub agent: String,
    pub ticket: String,
    pub ts: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Win {
    pub id: String,
    /// `owner/name`, or the main checkout's path when there's no origin.
    pub repo: String,
    /// The repo's main checkout.
    pub checkout: String,
    pub key: String,
    pub title: String,
    pub files: Vec<String>,
    pub problem: String,
    pub fix: String,
    pub verify: String,
    pub notes: String,
    pub size: String,
    pub technology: String,
    /// `open`, `dispatched`, `dismissed` or `done`.
    pub status: String,
    pub found_by: Vec<Finder>,
    pub dismiss_reason: String,
    pub dispatched_agent: String,
    pub dispatched_group: String,
    pub ticket: String,
    /// The dispatch asked the agent to create a ticket, so only its PR finishes the win.
    pub ticketed: bool,
    pub pr: String,
    /// The Inbox item's id, 0 when none.
    pub item: i64,
    pub created: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    New,
    Merged,
    MergedDismissed,
    Reopened,
}

pub fn dir() -> PathBuf {
    crate::config::home().join("quick-wins")
}

pub fn list() -> Vec<Win> {
    list_at(&dir())
}

/// Every readable win, newest first.
pub fn list_at(dir: &Path) -> Vec<Win> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return vec![];
    };
    let mut wins: Vec<Win> = entries
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| load(dir, &e.file_name().to_string_lossy()).ok())
        .collect();
    wins.sort_by(|a, b| b.created.total_cmp(&a.created).then(b.id.cmp(&a.id)));
    wins
}

/// What a retro sees of the wins: those found on `tickets`, and a count of
/// every win with a finder after `since`, by technology and key.
pub fn retro_evidence(wins: &[Win], tickets: &[String], since: f64) -> Value {
    let listed: Vec<Value> = wins
        .iter()
        .filter_map(|w| {
            let mine: Vec<&str> = w
                .found_by
                .iter()
                .map(|f| f.ticket.as_str())
                .filter(|t| tickets.iter().any(|x| x == t))
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            if mine.is_empty() {
                return None;
            }
            Some(json!({
                "id": w.id, "repo": w.repo, "key": w.key, "title": w.title,
                "technology": w.technology, "size": w.size, "found_by": w.found_by.len(),
                "tickets": mine, "status": w.status, "dismiss_reason": w.dismiss_reason,
            }))
        })
        .collect();
    let mut recent: BTreeMap<&str, BTreeMap<&str, Vec<&Win>>> = BTreeMap::new();
    for w in wins
        .iter()
        .filter(|w| w.found_by.iter().any(|f| f.ts > since))
    {
        let tech = if w.technology.is_empty() {
            "other"
        } else {
            w.technology.as_str()
        };
        recent
            .entry(tech)
            .or_default()
            .entry(w.key.as_str())
            .or_default()
            .push(w);
    }
    let mut summary = serde_json::Map::new();
    for (tech, keys) in recent {
        let mut by_key = serde_json::Map::new();
        for (key, group) in keys {
            let mut statuses: BTreeMap<&str, u64> = BTreeMap::new();
            for w in &group {
                *statuses.entry(w.status.as_str()).or_default() += 1;
            }
            let repos: BTreeSet<&str> = group.iter().map(|w| w.repo.as_str()).collect();
            let reasons: Vec<&str> = group
                .iter()
                .map(|w| w.dismiss_reason.as_str())
                .filter(|r| !r.is_empty())
                .collect();
            by_key.insert(
                key.to_string(),
                json!({
                    "count": group.len(), "repos": repos, "statuses": statuses,
                    "dismiss_reasons": reasons,
                    "ids": group.iter().map(|w| w.id.as_str()).collect::<Vec<_>>(),
                }),
            );
        }
        summary.insert(tech.to_string(), Value::Object(by_key));
    }
    json!({ "quick_wins": listed, "quick_wins_since_last_retro": summary })
}

pub fn get(id: &str) -> Result<Win> {
    if id.is_empty() || id.contains(['/', '\\']) || id.contains("..") {
        bail!("no quick win {id:?}");
    }
    load(&dir(), id)
}

pub(crate) fn load(dir: &Path, id: &str) -> Result<Win> {
    let path = dir.join(id).join("win.json");
    let text = std::fs::read_to_string(&path).with_context(|| format!("reading {path:?}"))?;
    Ok(serde_json::from_str(&text)?)
}

pub(crate) fn save(dir: &Path, w: &Win) -> Result<()> {
    let folder = dir.join(&w.id);
    std::fs::create_dir_all(&folder)?;
    let tmp = folder.join("win.json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(w)?)?;
    std::fs::rename(&tmp, folder.join("win.json"))?;
    Ok(())
}

/// Runs `f` holding the folder's lock; every read-modify-write goes through
/// it. Not reentrant: a nested lock from the same process deadlocks.
pub(crate) fn locked<T>(dir: &Path, f: impl FnOnce() -> Result<T>) -> Result<T> {
    std::fs::create_dir_all(dir)?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(".lock"))?;
    let _lock = Lock::exclusive(&file);
    f()
}

// Only tests call it; the engine holds the lock itself and uses add_in.
#[allow(dead_code)]
pub(crate) fn add_at(dir: &Path, r: &Report, cwd: &str, finder: Finder) -> Result<(Win, Outcome)> {
    locked(dir, || add_in(dir, r, cwd, finder))
}

/// `add_at` for a caller that already holds the lock.
pub(crate) fn add_in(dir: &Path, r: &Report, cwd: &str, finder: Finder) -> Result<(Win, Outcome)> {
    let key = crate::engine::slug(&r.key);
    if r.key.trim().is_empty() || key.is_empty() {
        bail!("a quick win needs a key");
    }
    if r.title.trim().is_empty() {
        bail!("a quick win needs a title");
    }
    if r.problem.trim().is_empty() {
        bail!("a quick win needs a problem");
    }
    if !SIZES.contains(&r.size.as_str()) {
        bail!("size must be small, medium or large, not {:?}", r.size);
    }
    let (repo, checkout) = resolve_repo(&r.repo, cwd)?;
    let files = normalize_files(&r.files, &checkout, cwd);

    let candidates: Vec<Win> = list_at(dir)
        .into_iter()
        .filter(|w| w.repo == repo && w.status != "done")
        .filter(|w| ["open", "dispatched", "dismissed"].contains(&w.status.as_str()))
        .collect();
    let found = candidates
        .iter()
        .find(|w| w.key == key)
        .or_else(|| candidates.iter().find(|w| overlaps(&w.files, &files)))
        .cloned();

    if let Some(mut win) = found {
        let seen = win.found_by.iter().any(|f| f.ticket == finder.ticket);
        let outcome = match (win.status.as_str(), seen) {
            ("dismissed", false) => {
                win.status = "open".into();
                win.dismiss_reason.clear();
                Outcome::Reopened
            }
            ("dismissed", true) => Outcome::MergedDismissed,
            _ => Outcome::Merged,
        };
        let section = section(r, &files, &finder);
        win.found_by.push(finder);
        save(dir, &win)?;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(&win.id).join("handoff.md"))?;
        write!(f, "\n{section}")?;
        return Ok((win, outcome));
    }

    let base = format!("{}-{}", compact_stamp(finder.ts), key);
    let mut id = base.clone();
    let mut n = 2;
    while dir.join(&id).exists() {
        id = format!("{base}-{n}");
        n += 1;
    }
    let win = Win {
        id,
        repo,
        checkout,
        key,
        title: r.title.trim().to_string(),
        files: files.clone(),
        problem: r.problem.clone(),
        fix: r.fix.clone(),
        verify: r.verify.clone(),
        notes: r.notes.clone(),
        size: r.size.clone(),
        technology: r.technology.clone(),
        status: "open".into(),
        created: finder.ts,
        found_by: vec![finder.clone()],
        ..Win::default()
    };
    save(dir, &win)?;
    std::fs::write(
        dir.join(&win.id).join("handoff.md"),
        section(r, &files, &finder),
    )?;
    Ok((win, Outcome::New))
}

pub fn default_choice(w: &Win, cfg: &Config) -> &'static str {
    if w.size == "large" && cfg.quick_wins.large_default == "group" {
        OPTIONS[1]
    } else {
        OPTIONS[0]
    }
}

fn item_text(dir: &Path, w: &Win) -> (String, String) {
    let mut body = format!("**Repo:** {}\n", w.repo);
    if !w.files.is_empty() {
        body.push_str(&format!("**Files:** {}\n", w.files.join(", ")));
    }
    body.push_str(&format!("**Size:** {}\n", w.size));
    if !w.technology.is_empty() {
        body.push_str(&format!("**Technology:** {}\n", w.technology));
    }
    let tickets: Vec<&str> = w
        .found_by
        .iter()
        .map(|f| {
            if f.ticket.is_empty() {
                "no ticket"
            } else {
                f.ticket.as_str()
            }
        })
        .collect();
    let n = w.found_by.len();
    body.push_str(&format!(
        "\nFound by {n} agent{} ({})\n\n",
        if n == 1 { "" } else { "s" },
        tickets.join(", ")
    ));
    body.push_str(&std::fs::read_to_string(dir.join(&w.id).join("handoff.md")).unwrap_or_default());
    (format!("Quick win: {}", w.title), body)
}

fn compact_stamp(ts: f64) -> String {
    ledger::iso(ts)
        .replace([':', '-'], "")
        .replace('T', "-")
        .trim_end_matches('Z')
        .to_string()
}

fn section(r: &Report, files: &[String], f: &Finder) -> String {
    let ticket = if f.ticket.is_empty() {
        "no ticket"
    } else {
        &f.ticket
    };
    let mut out = format!(
        "## Found by {} ({ticket}), {}\n",
        f.agent,
        ledger::iso(f.ts)
    );
    let list = files
        .iter()
        .map(|p| format!("- {p}"))
        .collect::<Vec<_>>()
        .join("\n");
    for (label, body) in [
        ("Problem", r.problem.as_str()),
        ("Fix", &r.fix),
        ("Verify", &r.verify),
        ("Files", &list),
        ("Notes", &r.notes),
    ] {
        if !body.trim().is_empty() {
            out.push_str(&format!("\n**{label}**\n\n{}\n", body.trim()));
        }
    }
    out
}

fn overlaps(a: &[String], b: &[String]) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let a: BTreeSet<_> = a.iter().collect();
    let b: BTreeSet<_> = b.iter().collect();
    2 * a.intersection(&b).count() >= a.len().min(b.len())
}

fn normalize_files(files: &[String], checkout: &str, cwd: &str) -> Vec<String> {
    let mut prefixes: Vec<String> = vec![];
    for p in [checkout, cwd] {
        let p = crate::config::expand_tilde(p);
        if p.is_empty() {
            continue;
        }
        if let Ok(c) = std::fs::canonicalize(&p) {
            prefixes.push(c.to_string_lossy().into_owned());
        }
        prefixes.push(p);
    }
    let mut out: Vec<String> = vec![];
    for f in files {
        let mut f = f.trim();
        if let Some((head, tail)) = f.rsplit_once(':') {
            if !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) {
                f = head;
            }
        }
        for p in &prefixes {
            if let Some(rest) = f.strip_prefix(p.trim_end_matches('/')) {
                if let Some(rest) = rest.strip_prefix('/') {
                    f = rest;
                    break;
                }
            }
        }
        while let Some(rest) = f.strip_prefix("./") {
            f = rest;
        }
        if !f.is_empty() && !out.iter().any(|o| o == f) {
            out.push(f.to_string());
        }
    }
    out
}

fn is_owner_name(s: &str) -> bool {
    !s.starts_with(['/', '~', '.'])
        && s.matches('/').count() == 1
        && !s.contains(char::is_whitespace)
}

/// The repo's identity and its main checkout. `repo` is `owner/name` or a
/// path; an `owner/name` takes its checkout from `cwd`, when that's a repo.
fn resolve_repo(repo: &str, cwd: &str) -> Result<(String, String)> {
    let repo = repo.trim();
    if is_owner_name(repo) {
        let name = repo.to_lowercase();
        let checkout = main_checkout(cwd)
            .map(|p| p.to_string_lossy().into_owned())
            .filter(|c| origin_of(c).as_deref() == Some(name.as_str()))
            .unwrap_or_default();
        return Ok((name, checkout));
    }
    let path = crate::config::expand_tilde(repo);
    let checkout = main_checkout(&path).ok_or_else(|| anyhow!("{path} isn't a git repo"))?;
    let checkout_str = checkout.to_string_lossy().into_owned();
    let name = origin_of(&checkout_str).unwrap_or_else(|| checkout_str.clone());
    Ok((name, checkout_str))
}

fn git(dir: &str, args: &str) -> Option<String> {
    let script = format!("git -C {} {args}", crate::shell::quote(dir));
    let out = crate::shell::sh(&script, None, None, Duration::from_secs(10)).ok()?;
    out.ok().then(|| out.stdout.trim().to_string())
}

fn origin_of(checkout: &str) -> Option<String> {
    git(checkout, "remote get-url origin").and_then(|url| parse_remote(&url))
}

fn main_checkout(path: &str) -> Option<PathBuf> {
    if path.is_empty() {
        return None;
    }
    let common = git(path, "rev-parse --git-common-dir")?;
    let common = Path::new(path).join(common);
    std::fs::canonicalize(common)
        .ok()?
        .parent()
        .map(Path::to_path_buf)
}

fn parse_remote(url: &str) -> Option<String> {
    let path = match url.split_once("://") {
        Some((_, rest)) => rest.split_once('/')?.1,
        None => url.split_once(':')?.1,
    };
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let [.., owner, name] = parts.as_slice() else {
        return None;
    };
    Some(format!("{owner}/{name}").to_lowercase())
}

/// The finders' tickets, comma-separated, or `no ticket`.
fn finder_tickets(w: &Win) -> String {
    let mut seen: Vec<&str> = vec![];
    for t in w.found_by.iter().map(|f| f.ticket.as_str()) {
        if !t.is_empty() && !seen.contains(&t) {
            seen.push(t);
        }
    }
    if seen.is_empty() {
        "no ticket".into()
    } else {
        seen.join(", ")
    }
}

/// What the agent is told to do: the handoff, then the scope.
pub fn task_text(_w: &Win, handoff: &str) -> String {
    format!(
        "{}\n\nThis is a quick win found by other agents. Make it a separate branch and PR. Stay within the win's scope.",
        handoff.trim_end()
    )
}

/// What the new ticket should say.
pub fn ticket_notes(w: &Win) -> String {
    format!(
        "A quick win found while working on {}: {}. {}",
        finder_tickets(w),
        w.title,
        w.problem
    )
}

/// `qw-<key>`, within `max` characters, with a `-2`, `-3`... suffix while an
/// agent or group of that name exists.
fn unique_name(engine: &Engine, key: &str, max: usize) -> String {
    let taken = |n: &str| {
        engine.store.agent(n).ok().flatten().is_some()
            || engine.store.group(n).ok().flatten().is_some()
    };
    let cut = |base: &str, suffix: &str| {
        let room = max.saturating_sub(suffix.len());
        let base: String = base.chars().take(room).collect();
        format!("{}{suffix}", base.trim_end_matches(['-', '_']))
    };
    let base = format!("qw-{}", slug(key));
    let mut name = cut(&base, "");
    let mut n = 2;
    while taken(&name) {
        name = cut(&base, &format!("-{n}"));
        n += 1;
    }
    name
}

fn agent_name(engine: &Engine, key: &str) -> String {
    unique_name(engine, key, 40)
}

/// Your answer to a quick win's Inbox item.
pub fn answer(engine: &Engine, item: &Item, answer: &str) -> Result<()> {
    answer_at(engine, &dir(), item, answer)
}

fn answer_at(engine: &Engine, dir: &Path, item: &Item, answer: &str) -> Result<()> {
    let id = item.payload["win_id"].as_str().unwrap_or("");
    let answer = answer.trim();
    if let Some(rest) = answer.strip_prefix("Dismiss") {
        let reason = rest.strip_prefix(':').unwrap_or("").trim();
        return dismiss_win(dir, id, reason, || {
            engine
                .store
                .resolve_item(item.id, "dismissed", answer)
                .map(|_| ())
        });
    }
    let choice = OPTIONS[..3]
        .iter()
        .find(|o| **o == answer)
        .ok_or_else(|| anyhow!("{answer:?} isn't one of the choices"))?;
    locked(dir, || {
        let mut w = load(dir, id)?;
        if w.status != "open" {
            bail!("quick win {} is already {}", w.id, w.status);
        }
        let handoff =
            std::fs::read_to_string(dir.join(&w.id).join("handoff.md")).unwrap_or_default();
        let task = task_text(&w, &handoff);
        let notes = ticket_notes(&w);
        if *choice == OPTIONS[1] {
            let name = unique_name(engine, &w.key, 35);
            let lead = start_group(engine, &w, &name, &task, &notes)?;
            w.dispatched_group = name;
            w.dispatched_agent = lead;
            w.ticketed = true;
        } else {
            let ticket = *choice == OPTIONS[0];
            w.ticketed = ticket;
            let a = engine.start_agent(NewAgent {
                name: agent_name(engine, &w.key),
                role: "solo".into(),
                cwd: w.checkout.clone(),
                task,
                create_ticket: ticket,
                ticket_notes: if ticket { notes } else { String::new() },
                ..NewAgent::default()
            })?;
            w.dispatched_agent = a.name;
        }
        w.status = "dispatched".into();
        save(dir, &w)?;
        engine.store.resolve_item(
            item.id,
            "answered",
            &format!("{choice}: {}", w.dispatched_agent),
        )?;
        Ok(())
    })
}

/// A group with a lead that makes its own ticket. A failed start removes the
/// group again.
fn start_group(engine: &Engine, w: &Win, name: &str, task: &str, notes: &str) -> Result<String> {
    engine.create_group(NewGroup {
        name: name.into(),
        goal: task.into(),
        cwd: w.checkout.clone(),
        lead: false,
        ..NewGroup::default()
    })?;
    let started = engine
        .lead_spec(name, task, "", "", "", "")
        .and_then(|spec| {
            engine.start_agent(NewAgent {
                create_ticket: true,
                ticket_notes: notes.into(),
                ..spec
            })
        });
    match started {
        Ok(lead) => Ok(lead.name),
        Err(e) => {
            let _ = engine.store.remove_group(name);
            Err(e)
        }
    }
}

/// Dismisses an open win and resolves its Inbox item under one lock, so a
/// report can't reopen the win in between. A win that can't be read is logged
/// and the item resolved anyway: Dismiss is the way out.
fn dismiss_win(
    dir: &Path,
    id: &str,
    reason: &str,
    resolve: impl FnOnce() -> Result<()>,
) -> Result<()> {
    locked(dir, || {
        match load(dir, id) {
            Ok(mut w) => {
                if w.status == "open" {
                    w.status = "dismissed".into();
                    w.dismiss_reason = reason.into();
                    save(dir, &w)?;
                }
            }
            Err(e) => eprintln!("drovr: quick wins: dismissing {id}: {e:#}"),
        }
        resolve()
    })
}

/// The Inbox's own Dismiss on a quick win's item.
pub fn dismiss_item(engine: &Engine, item: &Item) -> Result<()> {
    dismiss_win(
        &dir(),
        item.payload["win_id"].as_str().unwrap_or(""),
        "",
        || {
            engine
                .store
                .resolve_item(item.id, "dismissed", "")
                .map(|_| ())
        },
    )
}

/// Runs `f` over each dispatched win under the lock; an error is logged, never
/// returned, so a hook can't break its caller.
fn update_dispatched(dir: &Path, what: &str, f: impl Fn(&mut Win) -> bool) {
    let result = locked(dir, || {
        for mut w in list_at(dir) {
            if w.status == "dispatched" && f(&mut w) {
                save(dir, &w)?;
            }
        }
        Ok(())
    });
    if let Err(e) = result {
        eprintln!("drovr: quick wins: {what}: {e:#}");
    }
}

/// The agent a dispatched win started, or one in its group, set a ticket.
pub fn on_ticket_set(_engine: &Engine, agent: &Agent, key: &str) {
    on_ticket_set_at(&dir(), agent, key)
}

fn on_ticket_set_at(dir: &Path, agent: &Agent, key: &str) {
    update_dispatched(dir, "recording a ticket", |w| {
        let mine = w.dispatched_agent == agent.name
            || (!agent.group_name.is_empty() && w.dispatched_group == agent.group_name);
        let set = mine && w.ticket.is_empty();
        if set {
            w.ticket = key.into();
        }
        set
    });
}

/// An agent finished: a dispatched win that wasn't asked for a ticket is done.
pub fn on_report_done(_engine: &Engine, agent: &Agent) {
    on_report_done_at(&dir(), agent)
}

fn on_report_done_at(dir: &Path, agent: &Agent) {
    update_dispatched(dir, "finishing a win", |w| {
        let done = w.dispatched_agent == agent.name && !w.ticketed;
        if done {
            w.status = "done".into();
        }
        done
    });
}

/// A ticket's PR merged: its dispatched wins are done.
pub fn on_pr_merged(_engine: &Engine, ticket: &str, pr: &str) {
    on_pr_merged_at(&dir(), ticket, pr)
}

fn on_pr_merged_at(dir: &Path, ticket: &str, pr: &str) {
    update_dispatched(dir, "finishing a win", |w| {
        let done = !w.ticket.is_empty() && w.ticket.eq_ignore_ascii_case(ticket);
        if done {
            w.status = "done".into();
            if !pr.is_empty() {
                w.pr = pr.into();
            }
        }
        done
    });
}

impl Engine {
    pub fn report_quick_win(&self, me: &Agent, a: &Value) -> Result<Value> {
        self.report_at(&dir(), me, a)
    }

    fn report_at(&self, dir: &Path, me: &Agent, a: &Value) -> Result<Value> {
        let r: Report = serde_json::from_value(a.clone()).context("bad quick win report")?;
        let mut tickets = ledger::tickets_in(&me.ticket);
        if tickets.is_empty() && !me.group_name.is_empty() {
            if let Ok(Some(g)) = self.store.group(&me.group_name) {
                tickets = ledger::tickets_in(&g.ticket);
            }
        }
        let finder = Finder {
            agent: me.name.clone(),
            ticket: tickets.into_iter().next().unwrap_or_default(),
            ts: now(),
        };
        let (win, outcome) = locked(dir, || {
            let (mut win, outcome) = add_in(dir, &r, &me.cwd, finder)?;
            let (title, body) = item_text(dir, &win);
            let pending = self
                .store
                .item(win.item)?
                .is_some_and(|i| i.status == "pending");
            if pending {
                self.store.update_item_text(win.item, &title, &body)?;
            } else if matches!(outcome, Outcome::New | Outcome::Reopened) {
                let payload =
                    json!({ "win_id": win.id, "default": default_choice(&win, &self.cfg) });
                let options: Vec<String> = OPTIONS.iter().map(|o| o.to_string()).collect();
                win.item = self
                    .store
                    .add_item(OWNER, KIND, &title, &body, &options, &payload)?;
                save(dir, &win)?;
            }
            Ok((win, outcome))
        })?;
        let merged = outcome != Outcome::New;
        self.record(
            &me.name,
            "quick_win_reported",
            json!({ "id": win.id, "key": win.key, "title": win.title, "merged": merged }),
        );
        Ok(json!({ "id": win.id, "merged": merged, "found_by": win.found_by.len() }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{valid_name, Engine};
    use crate::store::{Agent, Store};
    use serde_json::{json, Value};
    use std::process::Command;

    #[test]
    fn get_refuses_ids_that_leave_the_folder() {
        for id in ["", "../x", "a/b", "a\\b", ".."] {
            assert!(get(id).is_err(), "{id:?}");
        }
    }

    type Tweak = fn(&mut Report);

    fn tmp(label: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("drovr-qw-{label}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::canonicalize(d).unwrap()
    }

    fn run(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }

    /// A repo whose origin is `url`, and a worktree of it.
    fn repo(url: Option<&str>) -> (PathBuf, PathBuf, PathBuf) {
        let root = tmp("repo");
        let main = root.join("main");
        std::fs::create_dir_all(&main).unwrap();
        run(&main, &["init", "-q"]);
        if let Some(url) = url {
            run(&main, &["remote", "add", "origin", url]);
        }
        run(&main, &["commit", "-q", "--allow-empty", "-m", "i"]);
        let wt = root.join("wt");
        run(&main, &["worktree", "add", "-q", wt.to_str().unwrap()]);
        (root, main, wt)
    }

    fn api() -> (PathBuf, PathBuf, PathBuf) {
        repo(Some("https://github.com/acme/api.git"))
    }

    fn report(repo: &Path, key: &str, files: &[&str]) -> Report {
        Report {
            repo: repo.to_string_lossy().into(),
            key: key.into(),
            title: "Fix the thing".into(),
            files: files.iter().map(|s| s.to_string()).collect(),
            problem: "It is broken".into(),
            fix: "Mend it".into(),
            verify: "Run it".into(),
            size: "small".into(),
            ..Report::default()
        }
    }

    fn by(agent: &str, ticket: &str, ts: f64) -> Finder {
        Finder {
            agent: agent.into(),
            ticket: ticket.into(),
            ts,
        }
    }

    fn add(dir: &Path, main: &Path, r: &Report, f: Finder) -> (Win, Outcome) {
        add_at(dir, r, main.to_str().unwrap(), f).unwrap()
    }

    #[test]
    fn the_same_key_merges() {
        let (_r, main, _) = api();
        let dir = tmp("wins");
        let r = report(&main, "null-check", &[]);
        let (a, o) = add(&dir, &main, &r, by("a1", "SRE-1", 1.0));
        assert_eq!(o, Outcome::New);
        let (b, o) = add(&dir, &main, &r, by("a2", "SRE-2", 2.0));
        assert_eq!(o, Outcome::Merged);
        assert_eq!(b.id, a.id);
        assert_eq!(b.found_by.len(), 2);
        assert_eq!(list_at(&dir).len(), 1);
    }

    #[test]
    fn overlapping_files_merge() {
        let (_r, main, _) = api();
        let dir = tmp("wins");
        add(
            &dir,
            &main,
            &report(&main, "one", &["a.rs:3", "b.rs"]),
            by("a1", "T-1", 1.0),
        );
        let (w, o) = add(
            &dir,
            &main,
            &report(&main, "two", &["./a.rs", "c.rs"]),
            by("a2", "T-2", 2.0),
        );
        assert_eq!(o, Outcome::Merged);
        assert_eq!(w.files, ["a.rs", "b.rs"]);
    }

    #[test]
    fn files_under_half_overlap_dont_merge() {
        let (_r, main, _) = api();
        let dir = tmp("wins");
        add(
            &dir,
            &main,
            &report(&main, "one", &["a", "b", "c"]),
            by("a1", "T-1", 1.0),
        );
        let (_, o) = add(
            &dir,
            &main,
            &report(&main, "two", &["a", "d", "e", "f"]),
            by("a2", "T-2", 2.0),
        );
        assert_eq!(o, Outcome::New);
        assert_eq!(list_at(&dir).len(), 2);
    }

    #[test]
    fn absolute_paths_in_the_checkout_are_made_relative() {
        let (_r, main, wt) = api();
        let dir = tmp("wins");
        let abs = format!("{}/src/a.rs:9", wt.display());
        let (w, _) = add_at(
            &dir,
            &report(&main, "k", &[&abs]),
            wt.to_str().unwrap(),
            by("a", "T", 1.0),
        )
        .unwrap();
        assert_eq!(w.files, ["src/a.rs"]);
    }

    #[test]
    fn a_different_repo_doesnt_merge() {
        let (_r, main, _) = api();
        let (_r2, web, _) = repo(Some("git@github.com:acme/web.git"));
        let dir = tmp("wins");
        add(&dir, &main, &report(&main, "k", &[]), by("a1", "T-1", 1.0));
        let (w, o) = add(&dir, &web, &report(&web, "k", &[]), by("a2", "T-2", 2.0));
        assert_eq!(o, Outcome::New);
        assert_eq!(w.repo, "acme/web");
    }

    #[test]
    fn worktrees_of_one_repo_merge() {
        let (_r, main, wt) = api();
        let dir = tmp("wins");
        add(&dir, &main, &report(&main, "k", &[]), by("a1", "T-1", 1.0));
        let (w, o) = add(&dir, &main, &report(&wt, "k", &[]), by("a2", "T-2", 2.0));
        assert_eq!(o, Outcome::Merged);
        assert_eq!(w.repo, "acme/api");
        assert_eq!(w.checkout, main.to_string_lossy());
    }

    #[test]
    fn owner_name_keeps_cwds_checkout_only_when_origin_matches() {
        let (_r, main, wt) = api();
        let dir = tmp("wins");
        let mut r = report(&main, "k", &["src/a.rs"]);
        r.repo = "acme/web".into();
        let (w, _) = add_at(&dir, &r, wt.to_str().unwrap(), by("a", "T", 1.0)).unwrap();
        assert_eq!(w.repo, "acme/web");
        assert_eq!(w.checkout, "");

        r.repo = "Acme/API".into();
        r.key = "other".into();
        let (w, _) = add_at(&dir, &r, wt.to_str().unwrap(), by("a", "T", 2.0)).unwrap();
        assert_eq!(w.repo, "acme/api");
        assert_eq!(w.checkout, main.to_string_lossy());
    }

    #[test]
    fn a_repo_without_origin_is_its_main_checkout() {
        let (_r, main, wt) = repo(None);
        let dir = tmp("wins");
        let (w, _) = add(&dir, &main, &report(&wt, "k", &[]), by("a1", "T-1", 1.0));
        assert_eq!(w.repo, main.to_string_lossy());
    }

    #[test]
    fn a_path_that_isnt_a_repo_is_an_error() {
        let plain = tmp("plain");
        let dir = tmp("wins");
        let err = add_at(&dir, &report(&plain, "k", &[]), "", by("a", "T", 1.0)).unwrap_err();
        assert!(err.to_string().contains(plain.to_str().unwrap()), "{err}");
    }

    #[test]
    fn owner_slash_name_is_used_as_given() {
        let dir = tmp("wins");
        let mut r = report(Path::new("Acme/API"), "k", &[]);
        r.repo = "Acme/API".into();
        let (w, _) = add_at(&dir, &r, "", by("a", "T", 1.0)).unwrap();
        assert_eq!(w.repo, "acme/api");
    }

    #[test]
    fn a_dismissed_win_reopens_only_for_a_new_ticket() {
        let (_r, main, _) = api();
        let dir = tmp("wins");
        let r = report(&main, "k", &[]);
        let (mut w, _) = add(&dir, &main, &r, by("a1", "T-1", 1.0));
        w.status = "dismissed".into();
        w.dismiss_reason = "not now".into();
        save(&dir, &w).unwrap();

        let (w, o) = add(&dir, &main, &r, by("a2", "T-1", 2.0));
        assert_eq!(o, Outcome::MergedDismissed);
        assert_eq!(w.status, "dismissed");
        assert_eq!(w.found_by.len(), 2);

        let (w, o) = add(&dir, &main, &r, by("a3", "T-9", 3.0));
        assert_eq!(o, Outcome::Reopened);
        assert_eq!(w.status, "open");
        assert_eq!(w.found_by.len(), 3);
    }

    #[test]
    fn done_wins_dont_take_merges() {
        let (_r, main, _) = api();
        let dir = tmp("wins");
        let r = report(&main, "k", &[]);
        let (mut w, _) = add(&dir, &main, &r, by("a1", "T-1", 1.0));
        w.status = "done".into();
        save(&dir, &w).unwrap();
        let (n, o) = add(&dir, &main, &r, by("a2", "T-2", 2.0));
        assert_eq!(o, Outcome::New);
        assert_ne!(n.id, w.id);
    }

    #[test]
    fn handoff_gets_one_section_per_finder() {
        let (_r, main, _) = api();
        let dir = tmp("wins");
        let mut r = report(&main, "k", &["a.rs"]);
        r.notes = "careful".into();
        let (w, _) = add(&dir, &main, &r, by("a1", "SRE-1", 1.0));
        let path = dir.join(&w.id).join("handoff.md");
        let first = std::fs::read_to_string(&path).unwrap();
        assert!(first.starts_with("## Found by a1 (SRE-1), "), "{first}");
        for part in [
            "**Problem**",
            "**Fix**",
            "**Verify**",
            "**Files**",
            "- a.rs",
            "**Notes**",
        ] {
            assert!(first.contains(part), "{part} in {first}");
        }
        add(
            &dir,
            &main,
            &report(&main, "k", &[]),
            by("a2", "SRE-2", 2.0),
        );
        let all = std::fs::read_to_string(&path).unwrap();
        assert!(all.starts_with(&first));
        assert!(all.contains("## Found by a2 (SRE-2), "));
        assert_eq!(all.matches("## Found by").count(), 2);
    }

    #[test]
    fn bad_reports_are_refused() {
        let (_r, main, _) = api();
        let dir = tmp("wins");
        let good = report(&main, "k", &[]);
        let cases: [(&str, Tweak); 5] = [
            ("key", |r| r.key.clear()),
            ("title", |r| r.title.clear()),
            ("problem", |r| r.problem = "  ".into()),
            ("size", |r| r.size = "huge".into()),
            ("no size", |r| r.size.clear()),
        ];
        for (what, mutate) in cases {
            let mut r = good.clone();
            mutate(&mut r);
            assert!(add_at(&dir, &r, "", by("a", "T", 1.0)).is_err(), "{what}");
        }
        assert!(list_at(&dir).is_empty());
    }

    #[test]
    fn concurrent_reports_make_one_win() {
        let (_r, main, _) = api();
        let dir = tmp("wins");
        let handles: Vec<_> = ["a1", "a2"]
            .into_iter()
            .map(|agent| {
                let (dir, main) = (dir.clone(), main.clone());
                std::thread::spawn(move || {
                    let r = report(&main, "k", &[]);
                    add_at(&dir, &r, main.to_str().unwrap(), by(agent, agent, 1.0)).unwrap();
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        let wins = list_at(&dir);
        assert_eq!(wins.len(), 1);
        assert_eq!(wins[0].found_by.len(), 2);
    }

    #[test]
    fn list_is_newest_first_and_skips_unreadable() {
        let (_r, main, _) = api();
        let dir = tmp("wins");
        add(&dir, &main, &report(&main, "old", &[]), by("a", "T", 1.0));
        add(&dir, &main, &report(&main, "new", &[]), by("a", "T", 99.0));
        std::fs::create_dir_all(dir.join("broken")).unwrap();
        std::fs::write(dir.join("broken/win.json"), "{").unwrap();
        let keys: Vec<_> = list_at(&dir).into_iter().map(|w| w.key).collect();
        assert_eq!(keys, ["new", "old"]);
        assert!(list_at(&dir.join("missing")).is_empty());
    }

    #[test]
    fn remotes_parse_in_every_form() {
        for url in [
            "https://github.com/Acme/Api.git",
            "git@github.com:acme/api.git",
            "ssh://git@github.com/acme/api",
        ] {
            assert_eq!(parse_remote(url).as_deref(), Some("acme/api"), "{url}");
        }
        assert_eq!(parse_remote("nonsense"), None);
    }

    fn engine(label: &str, tweak: impl FnOnce(&mut crate::config::Config)) -> (PathBuf, Engine) {
        let d = tmp(label);
        let mut cfg = crate::config::Config::default();
        cfg.workflow.enabled = true;
        cfg.defaults.auto_wake = false;
        cfg.reports.dir = d.join("plans").display().to_string();
        tweak(&mut cfg);
        let store = Store::open(&d.join("t.db")).unwrap();
        for (name, ticket) in [("a1", "SRE-1"), ("a2", "SRE-2")] {
            store
                .add_agent(&Agent {
                    name: name.into(),
                    role: "solo".into(),
                    ticket: ticket.into(),
                    ..Agent::default()
                })
                .unwrap();
        }
        (d.clone(), Engine::with(store, cfg, "drovr".into()))
    }

    fn call(e: &Engine, dir: &Path, who: &str, r: &Report) -> Value {
        let me = e.store.agent(who).unwrap().unwrap();
        let a = json!({
            "repo": r.repo, "key": r.key, "title": r.title, "files": r.files,
            "problem": r.problem, "fix": r.fix, "size": r.size,
        });
        e.report_at(dir, &me, &a).unwrap()
    }

    #[test]
    fn a_new_win_posts_one_inbox_item() {
        let (_r, main, _) = api();
        let (_d, e) = engine("e", |_| {});
        let dir = tmp("wins");
        let out = call(&e, &dir, "a1", &report(&main, "k", &[]));
        assert_eq!(out["merged"], false);
        assert_eq!(out["found_by"], 1);
        let items = e.store.items(Some("pending"), 10).unwrap();
        assert_eq!(items.len(), 1);
        let i = &items[0];
        assert_eq!((i.kind.as_str(), i.agent.as_str()), (KIND, OWNER));
        assert_eq!(i.title, "Quick win: Fix the thing");
        assert_eq!(i.options, OPTIONS);
        let w = list_at(&dir).remove(0);
        assert_eq!(i.payload, json!({ "win_id": w.id, "default": OPTIONS[0] }));
        assert_eq!(w.item, i.id);
    }

    #[test]
    fn a_merge_updates_the_item_in_place() {
        let (_r, main, _) = api();
        let (_d, e) = engine("e", |_| {});
        let dir = tmp("wins");
        let r = report(&main, "k", &[]);
        call(&e, &dir, "a1", &r);
        let out = call(&e, &dir, "a2", &r);
        assert_eq!(
            (out["merged"].as_bool(), out["found_by"].as_u64()),
            (Some(true), Some(2))
        );
        let items = e.store.items(None, 10).unwrap();
        assert_eq!(items.len(), 1);
        assert!(
            items[0].body.contains("Found by 2 agents"),
            "{}",
            items[0].body
        );
        assert!(items[0].body.contains("SRE-2"));
    }

    #[test]
    fn a_reopened_win_gets_a_new_item() {
        let (_r, main, _) = api();
        let (_d, e) = engine("e", |_| {});
        let dir = tmp("wins");
        let r = report(&main, "k", &[]);
        call(&e, &dir, "a1", &r);
        let mut w = list_at(&dir).remove(0);
        let old = w.item;
        e.store.resolve_item(old, "answered", "Dismiss").unwrap();
        w.status = "dismissed".into();
        save(&dir, &w).unwrap();
        call(&e, &dir, "a2", &r);
        let w = list_at(&dir).remove(0);
        assert_eq!(w.status, "open");
        assert_ne!(w.item, old);
        assert_ne!(e.store.item(old).unwrap().unwrap().status, "pending");
        assert_eq!(e.store.item(w.item).unwrap().unwrap().status, "pending");
    }

    #[test]
    fn a_large_win_preselects_the_group() {
        let (_r, main, _) = api();
        let mut r = report(&main, "k", &[]);
        r.size = "large".into();
        for (setting, want) in [("group", OPTIONS[1]), ("solo", OPTIONS[0])] {
            let (_d, e) = engine("e", |c| c.quick_wins.large_default = setting.into());
            let dir = tmp("wins");
            call(&e, &dir, "a1", &r);
            let i = e.store.items(None, 10).unwrap().remove(0);
            assert_eq!(i.payload["default"], want, "{setting}");
        }
    }

    #[test]
    fn each_report_writes_a_ledger_event() {
        let (_r, main, _) = api();
        let (_d, e) = engine("e", |_| {});
        let dir = tmp("wins");
        let r = report(&main, "k", &[]);
        call(&e, &dir, "a1", &r);
        call(&e, &dir, "a1", &r);
        let events: Vec<Value> = ledger::timeline(&e.cfg, "SRE-1")
            .into_iter()
            .filter(|v| v["kind"] == "quick_win_reported")
            .collect();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["merged"], false);
        assert_eq!(events[1]["merged"], true);
        assert_eq!(events[0]["key"], "k");
        assert_eq!(events[0]["title"], "Fix the thing");
        assert_eq!(events[0]["id"], list_at(&dir)[0].id);
    }

    #[test]
    fn removing_the_finder_keeps_the_item() {
        let (_r, main, _) = api();
        let (_d, e) = engine("e", |_| {});
        let dir = tmp("wins");
        call(&e, &dir, "a1", &report(&main, "k", &[]));
        e.store.remove_agent("a1").unwrap();
        assert_eq!(e.store.items(Some("pending"), 10).unwrap().len(), 1);
    }

    fn qw_engine() -> (PathBuf, Engine) {
        let cwd = tmp("default-cwd");
        engine("qw", |c| {
            c.claude.command = "true".into();
            c.defaults.cwd = cwd.display().to_string();
        })
    }

    /// An open win in `main`'s repo, and its Inbox item.
    fn open_win(e: &Engine, dir: &Path, main: &Path, key: &str, size: &str) -> (Win, Item) {
        let mut r = report(main, key, &[]);
        r.size = size.into();
        let me = e.store.agent("a1").unwrap().unwrap();
        let a = json!({ "repo": r.repo, "key": r.key, "title": r.title, "problem": r.problem, "size": r.size });
        e.report_at(dir, &me, &a).unwrap();
        let w = list_at(dir)
            .into_iter()
            .find(|w| w.key == slug(key))
            .unwrap();
        let item = e.store.item(w.item).unwrap().unwrap();
        (w, item)
    }

    /// Everything the agent was prompted with.
    fn sent(name: &str) -> String {
        let dir = crate::config::home().join("agents").join(name).join("runs");
        let mut out = String::new();
        for f in std::fs::read_dir(dir).unwrap().flatten() {
            if f.path().extension().is_some_and(|x| x == "prompt") {
                out.push_str(&std::fs::read_to_string(f.path()).unwrap());
            }
        }
        out
    }

    fn pending(e: &Engine, w: &Win) -> bool {
        e.store.item(w.item).unwrap().unwrap().status == "pending"
    }

    #[test]
    fn ticket_and_solo_starts_one_agent_that_creates_its_ticket() {
        let (_r, main, _) = api();
        let (_d, e) = qw_engine();
        let dir = tmp("wins");
        let (w, item) = open_win(&e, &dir, &main, "tsolo", "small");
        answer_at(&e, &dir, &item, OPTIONS[0]).unwrap();
        let a = e.store.agent("qw-tsolo").unwrap().unwrap();
        assert_eq!(a.role, "solo");
        assert_eq!(a.cwd, w.checkout);
        let handoff = std::fs::read_to_string(dir.join(&w.id).join("handoff.md")).unwrap();
        assert_eq!(a.task, task_text(&w, &handoff));
        assert!(a.task.contains(handoff.trim_end()));
        assert!(a.task.ends_with(
            "This is a quick win found by other agents. Make it a separate branch and PR. Stay within the win's scope."
        ));
        let got = load(&dir, &w.id).unwrap();
        assert_eq!(
            (got.status.as_str(), got.dispatched_agent.as_str()),
            ("dispatched", "qw-tsolo")
        );
        assert_eq!(got.dispatched_group, "");
        assert!(!pending(&e, &w));
    }

    #[test]
    fn the_solo_agent_is_told_to_create_its_ticket() {
        let (_r, main, _) = api();
        let (_d, e) = qw_engine();
        let dir = tmp("wins");
        let (w, item) = open_win(&e, &dir, &main, "tsolo2", "small");
        let spec_notes = ticket_notes(&w);
        assert_eq!(
            spec_notes,
            "A quick win found while working on SRE-1: Fix the thing. It is broken"
        );
        answer_at(&e, &dir, &item, OPTIONS[0]).unwrap();
        let a = e.store.agent("qw-tsolo2").unwrap().unwrap();
        let sent = sent(&a.name);
        assert!(sent.contains("First: a Jira ticket"), "{sent}");
        assert!(sent.contains(&spec_notes), "{sent}");
    }

    #[test]
    fn ticket_and_group_starts_a_lead_that_creates_its_ticket() {
        let (_r, main, _) = api();
        let (_d, e) = qw_engine();
        let dir = tmp("wins");
        let (w, item) = open_win(&e, &dir, &main, "tgroup", "large");
        answer_at(&e, &dir, &item, OPTIONS[1]).unwrap();
        let g = e.store.group("qw-tgroup").unwrap().unwrap();
        assert_eq!(g.cwd, w.checkout);
        let lead = e.store.agent("qw-tgroup-lead").unwrap().unwrap();
        assert_eq!(
            (lead.role.as_str(), lead.group_name.as_str()),
            ("orchestrator", "qw-tgroup")
        );
        assert_eq!(lead.cwd, w.checkout);
        let handoff = std::fs::read_to_string(dir.join(&w.id).join("handoff.md")).unwrap();
        assert!(lead.task.contains(handoff.trim_end()));
        assert!(lead.task.contains("Stay within the win's scope."));
        let sent = sent(&lead.name);
        assert!(sent.contains("First: a Jira ticket"), "{sent}");
        assert!(sent.contains(&ticket_notes(&w)), "{sent}");
        let got = load(&dir, &w.id).unwrap();
        assert_eq!(got.status, "dispatched");
        assert_eq!(got.dispatched_group, "qw-tgroup");
        assert_eq!(got.dispatched_agent, "qw-tgroup-lead");
        assert!(!pending(&e, &w));
    }

    #[test]
    fn solo_without_a_ticket_doesnt_create_one() {
        let (_r, main, _) = api();
        let (_d, e) = qw_engine();
        let dir = tmp("wins");
        let (w, item) = open_win(&e, &dir, &main, "nosolo", "small");
        answer_at(&e, &dir, &item, OPTIONS[2]).unwrap();
        let a = e.store.agent("qw-nosolo").unwrap().unwrap();
        assert_eq!(a.role, "solo");
        assert!(!sent(&a.name).contains("First: a Jira ticket"));
        assert_eq!(load(&dir, &w.id).unwrap().status, "dispatched");
    }

    #[test]
    fn an_unknown_checkout_starts_in_the_default_cwd() {
        let (_d, e) = qw_engine();
        let dir = tmp("wins");
        let me = e.store.agent("a1").unwrap().unwrap();
        let a = json!({ "repo": "acme/web", "key": "nocheckout", "title": "T", "problem": "P", "size": "small" });
        e.report_at(&dir, &me, &a).unwrap();
        let w = list_at(&dir).remove(0);
        assert_eq!(w.checkout, "");
        let item = e.store.item(w.item).unwrap().unwrap();
        answer_at(&e, &dir, &item, OPTIONS[2]).unwrap();
        let cwd = e.store.agent("qw-nocheckout").unwrap().unwrap().cwd;
        assert_eq!(cwd, e.cfg.default_cwd());
    }

    #[test]
    fn dismiss_keeps_the_reason() {
        let (_r, main, _) = api();
        let (_d, e) = qw_engine();
        let dir = tmp("wins");
        let (w, item) = open_win(&e, &dir, &main, "dis1", "small");
        answer_at(&e, &dir, &item, "Dismiss: we vendor that chart").unwrap();
        let got = load(&dir, &w.id).unwrap();
        assert_eq!(got.status, "dismissed");
        assert_eq!(got.dismiss_reason, "we vendor that chart");
        assert_eq!(e.store.item(w.item).unwrap().unwrap().status, "dismissed");
        assert!(e.store.agent("qw-dis1").unwrap().is_none());

        let (w, item) = open_win(&e, &dir, &main, "dis2", "small");
        answer_at(&e, &dir, &item, "Dismiss").unwrap();
        let got = load(&dir, &w.id).unwrap();
        assert_eq!(
            (got.status.as_str(), got.dismiss_reason.as_str()),
            ("dismissed", "")
        );
    }

    #[test]
    fn the_inbox_dismiss_button_dismisses_the_win() {
        let (_r, main, _) = api();
        let (_d, e) = qw_engine();
        let me = e.store.agent("a1").unwrap().unwrap();
        let a = json!({ "repo": main.to_string_lossy(), "key": "btn", "title": "T", "problem": "P", "size": "small" });
        e.report_quick_win(&me, &a).unwrap();
        let w = list().into_iter().find(|w| w.key == "btn").unwrap();
        e.dismiss(w.item).unwrap();
        assert_eq!(load(&dir(), &w.id).unwrap().status, "dismissed");
        assert_eq!(e.store.item(w.item).unwrap().unwrap().status, "dismissed");
    }

    #[test]
    fn a_win_that_isnt_open_isnt_dispatched() {
        let (_r, main, _) = api();
        let (_d, e) = qw_engine();
        let dir = tmp("wins");
        let (mut w, item) = open_win(&e, &dir, &main, "notopen", "small");
        w.status = "dismissed".into();
        save(&dir, &w).unwrap();
        assert!(answer_at(&e, &dir, &item, OPTIONS[0]).is_err());
        assert!(e.store.agent("qw-notopen").unwrap().is_none());
        assert!(pending(&e, &w));
    }

    #[test]
    fn a_failed_start_leaves_the_item_pending() {
        let (_r, main, _) = api();
        let (_d, e) = qw_engine();
        let dir = tmp("wins");
        let (mut w, item) = open_win(&e, &dir, &main, "failstart", "small");
        w.checkout = "/nonexistent/drovr-qw".into();
        save(&dir, &w).unwrap();
        for choice in [OPTIONS[0], OPTIONS[1], OPTIONS[2]] {
            assert!(answer_at(&e, &dir, &item, choice).is_err(), "{choice}");
            assert_eq!(load(&dir, &w.id).unwrap().status, "open");
            assert!(pending(&e, &w));
            assert!(e.store.agent("qw-failstart").unwrap().is_none());
            assert!(e.store.group("qw-failstart").unwrap().is_none(), "{choice}");
        }
    }

    #[test]
    fn an_unknown_choice_is_refused() {
        let (_r, main, _) = api();
        let (_d, e) = qw_engine();
        let dir = tmp("wins");
        let (w, item) = open_win(&e, &dir, &main, "badchoice", "small");
        assert!(answer_at(&e, &dir, &item, "Maybe").is_err());
        assert!(pending(&e, &w));
    }

    #[test]
    fn names_are_unique_and_valid() {
        let (_r, main, _) = api();
        let (_r2, web, _) = repo(Some("git@github.com:acme/web.git"));
        let (_d, e) = qw_engine();
        let dir = tmp("wins");
        let other = tmp("wins");
        let (_, one) = open_win(&e, &dir, &main, "dup", "small");
        let (_, two) = open_win(&e, &other, &web, "dup", "small");
        answer_at(&e, &dir, &one, OPTIONS[2]).unwrap();
        answer_at(&e, &other, &two, OPTIONS[2]).unwrap();
        assert!(e.store.agent("qw-dup").unwrap().is_some());
        assert!(e.store.agent("qw-dup-2").unwrap().is_some());
        assert_eq!(agent_name(&e, "dup"), "qw-dup-3");

        let long = "a".repeat(60);
        let n = agent_name(&e, &long);
        assert!(valid_name(&n) && n.len() <= 40, "{n}");
        e.store
            .add_agent(&Agent {
                name: n.clone(),
                ..Agent::default()
            })
            .unwrap();
        let again = agent_name(&e, &long);
        assert!(
            valid_name(&again) && again.len() <= 40 && again != n,
            "{again}"
        );
        assert!(again.ends_with("-2"));
    }

    #[test]
    fn a_group_name_leaves_room_for_its_lead() {
        let (_r, main, _) = api();
        let (_d, e) = qw_engine();
        let dir = tmp("wins");
        let (_, item) = open_win(&e, &dir, &main, &"b".repeat(60), "large");
        answer_at(&e, &dir, &item, OPTIONS[1]).unwrap();
        let w = list_at(&dir).remove(0);
        assert!(valid_name(&format!("{}-lead", w.dispatched_group)));
        assert!(e.store.agent(&w.dispatched_agent).unwrap().is_some());
    }

    #[test]
    fn the_notes_name_every_finders_ticket() {
        let w = Win {
            title: "T".into(),
            problem: "P".into(),
            found_by: vec![
                by("a", "SRE-1", 1.0),
                by("b", "", 2.0),
                by("c", "SRE-1", 3.0),
                by("d", "SRE-2", 4.0),
            ],
            ..Win::default()
        };
        assert_eq!(
            ticket_notes(&w),
            "A quick win found while working on SRE-1, SRE-2: T. P"
        );
        let none = Win {
            found_by: vec![by("a", "", 1.0)],
            ..w
        };
        assert!(ticket_notes(&none).contains("working on no ticket:"));
    }

    fn found(id: &str, tech: &str, key: &str, repo: &str, finders: &[(&str, f64)]) -> Win {
        Win {
            id: id.into(),
            repo: repo.into(),
            key: key.into(),
            technology: tech.into(),
            title: format!("title {id}"),
            size: "small".into(),
            status: "open".into(),
            found_by: finders.iter().map(|(t, ts)| by("a", t, *ts)).collect(),
            ..Win::default()
        }
    }

    #[test]
    fn retro_evidence_lists_the_tickets_wins() {
        let mut mine = found(
            "re-mine",
            "helm",
            "k",
            "acme/api",
            &[("RE-1", 5.0), ("", 6.0)],
        );
        mine.status = "dismissed".into();
        mine.dismiss_reason = "not worth it".into();
        let other = found("re-other", "helm", "k", "acme/api", &[("RE-9", 5.0)]);
        let got = retro_evidence(&[mine, other], &["RE-1".to_string()], 0.0);
        let list = got["quick_wins"].as_array().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(
            list[0],
            json!({ "id": "re-mine", "repo": "acme/api", "key": "k", "title": "title re-mine",
                    "technology": "helm", "size": "small", "found_by": 2, "tickets": ["RE-1"],
                    "status": "dismissed", "dismiss_reason": "not worth it" })
        );
    }

    #[test]
    fn the_summary_groups_by_technology_and_key_since_the_last_retro() {
        let mut a = found("su-a", "helm", "probes", "acme/api", &[("SU-1", 10.0)]);
        a.status = "dismissed".into();
        a.dismiss_reason = "noise".into();
        let mut b = found("su-b", "helm", "probes", "acme/web", &[("", 11.0)]);
        b.status = "done".into();
        let old = found("su-old", "helm", "probes", "acme/api", &[("SU-1", 1.0)]);
        let blank = found("su-blank", "", "misc", "acme/api", &[("SU-2", 12.0)]);
        let got = retro_evidence(&[a, b, old, blank], &[], 5.0);
        assert_eq!(got["quick_wins"], json!([]));
        assert_eq!(
            got["quick_wins_since_last_retro"],
            json!({
                "helm": { "probes": {
                    "count": 2,
                    "repos": ["acme/api", "acme/web"],
                    "statuses": { "dismissed": 1, "done": 1 },
                    "dismiss_reasons": ["noise"],
                    "ids": ["su-a", "su-b"],
                } },
                "other": { "misc": {
                    "count": 1,
                    "repos": ["acme/api"],
                    "statuses": { "open": 1 },
                    "dismiss_reasons": [],
                    "ids": ["su-blank"],
                } },
            })
        );
    }

    fn dispatched(dir: &Path, id: &str, agent: &str, group: &str, ticket: &str) -> Win {
        let w = Win {
            id: id.into(),
            key: id.into(),
            status: "dispatched".into(),
            dispatched_agent: agent.into(),
            dispatched_group: group.into(),
            ticket: ticket.into(),
            ..Win::default()
        };
        save(dir, &w).unwrap();
        w
    }

    fn who(name: &str, group: &str) -> Agent {
        Agent {
            name: name.into(),
            group_name: group.into(),
            ..Agent::default()
        }
    }

    fn only(dir: &Path, id: &str) -> Win {
        load(dir, id).unwrap()
    }

    #[test]
    fn the_dispatched_agents_ticket_is_kept() {
        let dir = tmp("wins");
        dispatched(&dir, "w1", "qw-a", "", "");
        on_ticket_set_at(&dir, &who("qw-a", ""), "SRE-9");
        assert_eq!(only(&dir, "w1").ticket, "SRE-9");
    }

    #[test]
    fn a_groups_first_ticket_is_kept() {
        let dir = tmp("wins");
        dispatched(&dir, "w1", "qw-g-lead", "qw-g", "");
        on_ticket_set_at(&dir, &who("qw-g-worker", "qw-g"), "SRE-10");
        assert_eq!(only(&dir, "w1").ticket, "SRE-10");
        on_ticket_set_at(&dir, &who("qw-g-lead", "qw-g"), "SRE-11");
        assert_eq!(only(&dir, "w1").ticket, "SRE-10");
    }

    #[test]
    fn an_unrelated_agents_ticket_changes_nothing() {
        let dir = tmp("wins");
        dispatched(&dir, "w1", "qw-a", "qw-g", "");
        let mut open = dispatched(&dir, "w2", "", "", "");
        open.status = "open".into();
        open.dispatched_agent = "other".into();
        save(&dir, &open).unwrap();
        on_ticket_set_at(&dir, &who("other", ""), "SRE-1");
        on_ticket_set_at(&dir, &who("stranger", ""), "SRE-2");
        assert_eq!(only(&dir, "w1").ticket, "");
        assert_eq!(only(&dir, "w2").ticket, "");
    }

    #[test]
    fn a_ticketed_win_is_done_when_its_pr_merges() {
        let dir = tmp("wins");
        dispatched(&dir, "w1", "qw-a", "", "SRE-9");
        dispatched(&dir, "w2", "qw-b", "", "SRE-8");
        on_pr_merged_at(&dir, "sre-9", "https://github.com/o/r/pull/3");
        let w = only(&dir, "w1");
        assert_eq!(w.status, "done");
        assert_eq!(w.pr, "https://github.com/o/r/pull/3");
        assert_eq!(only(&dir, "w2").status, "dispatched");
    }

    #[test]
    fn report_done_finishes_only_a_win_that_wasnt_ticketed() {
        let dir = tmp("wins");
        dispatched(&dir, "plain", "qw-a", "", "");
        let mut t = dispatched(&dir, "ticketless", "qw-c", "", "");
        t.ticketed = true;
        save(&dir, &t).unwrap();
        let mut t = dispatched(&dir, "ticketed", "qw-b", "", "SRE-9");
        t.ticketed = true;
        save(&dir, &t).unwrap();
        on_report_done_at(&dir, &who("qw-a", ""));
        on_report_done_at(&dir, &who("qw-b", ""));
        on_report_done_at(&dir, &who("qw-c", ""));
        assert_eq!(only(&dir, "plain").status, "done");
        assert_eq!(only(&dir, "ticketed").status, "dispatched");
        assert_eq!(only(&dir, "ticketless").status, "dispatched");
    }

    #[test]
    fn a_win_saved_before_ticketed_existed_still_loads() {
        let dir = tmp("wins");
        std::fs::create_dir_all(dir.join("old")).unwrap();
        std::fs::write(
            dir.join("old").join("win.json"),
            r#"{"id":"old","status":"dispatched"}"#,
        )
        .unwrap();
        assert!(!only(&dir, "old").ticketed);
    }

    #[test]
    fn the_ticket_choices_mark_the_win_ticketed() {
        let (_r, main, _) = api();
        let (_d, e) = qw_engine();
        let dir = tmp("wins");
        for (key, choice, want) in [
            ("tk0", OPTIONS[0], true),
            ("tk1", OPTIONS[1], true),
            ("tk2", OPTIONS[2], false),
        ] {
            let (w, item) = open_win(&e, &dir, &main, key, "small");
            answer_at(&e, &dir, &item, choice).unwrap();
            assert_eq!(load(&dir, &w.id).unwrap().ticketed, want, "{choice}");
        }
    }

    #[test]
    fn a_ticket_already_recorded_isnt_overwritten_or_resaved() {
        let dir = tmp("wins");
        dispatched(&dir, "w1", "qw-a", "", "SRE-1");
        let path = dir.join("w1").join("win.json");
        let before = std::fs::metadata(&path).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        on_ticket_set_at(&dir, &who("qw-a", ""), "SRE-2");
        assert_eq!(only(&dir, "w1").ticket, "SRE-1");
        assert_eq!(
            std::fs::metadata(&path).unwrap().modified().unwrap(),
            before
        );
    }

    #[test]
    fn two_repos_reporting_one_key_in_one_second_get_two_wins() {
        let (_r, main_a, _) = api();
        let (_r2, main_b, _) = repo(Some("https://github.com/acme/web.git"));
        let dir = tmp("wins");
        let (a, _) = add(
            &dir,
            &main_a,
            &report(&main_a, "same", &[]),
            by("a1", "SRE-1", 5.0),
        );
        let (b, o) = add(
            &dir,
            &main_b,
            &report(&main_b, "same", &[]),
            by("a2", "SRE-2", 5.0),
        );
        assert_eq!(o, Outcome::New);
        assert_ne!(a.id, b.id);
        assert!(b.id.ends_with("-2"), "{}", b.id);
        for w in [&a, &b] {
            let h = std::fs::read_to_string(dir.join(&w.id).join("handoff.md")).unwrap();
            assert!(h.contains(&w.found_by[0].agent), "{}", w.id);
        }
        assert_eq!(only(&dir, &a.id).repo, a.repo);
        assert_eq!(list_at(&dir).len(), 2);
    }

    #[test]
    fn dismissing_a_win_with_no_win_json_still_resolves_the_item() {
        let (_r, main, _) = api();
        let (_d, e) = qw_engine();
        let dir = tmp("wins");
        let (w, item) = open_win(&e, &dir, &main, "gone", "small");
        std::fs::remove_file(dir.join(&w.id).join("win.json")).unwrap();
        answer_at(&e, &dir, &item, "Dismiss").unwrap();
        assert_eq!(e.store.item(w.item).unwrap().unwrap().status, "dismissed");
    }
}
