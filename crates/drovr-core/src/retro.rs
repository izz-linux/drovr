//! The retro, part of the ticket workflow, run only when you start one.
//!
//! drovr works out the numbers from the tickets' records itself (cost and
//! tokens by stage and model, rework, dismissals, misses, overrides,
//! wakes) and writes them to `evidence.json`. A retro agent reads the
//! records and those numbers, and submits proposals with evidence:
//! a model per stage, thresholds, wake rules, process, skill edits and new
//! skills. You approve them one by one or all at once; approving one
//! applies it (to your config, keeping its comments, or to
//! `~/.claude/skills`), and every decision goes back into the records.
//! Each retro lives in `<plans>/retros/<when>/`.

use crate::engine::{Engine, NewAgent};
use crate::ledger;
use crate::models;
use crate::store::Agent;
use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// What a proposal may be.
pub const KINDS: &[&str] = &[
    "model",
    "threshold",
    "wake_rule",
    "process",
    "skill_edit",
    "new_skill",
    "skill_link",
    "skill_unlink",
    "drovr_change",
];

/// Config keys an approved proposal may change. Anything else is yours to
/// change by hand.
const KEYS: &[&str] = &[
    "stages.models.",
    "stages.efforts.",
    "stages.order",
    "context.limit_tokens",
    "stages.build_checkpoint_usd",
    "stages.tidy_on_close",
    "watch.rules.",
    "watch.merged_transition",
    "retro.model",
    "watch.jira_poll_secs",
    "watch.pr_poll_secs",
    "agent_queries.model",
    "reports.archive_after_days",
];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Proposal {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub why: String,
    pub evidence: Vec<String>,
    /// `{"config": {"key": …, "value": …}}`, `{"skill": {"name": …,
    /// "content": …}}`, `{"link": {"skill": …, "from": …}}`,
    /// `{"code": {"title": …, "spec": …}}`, or `{}` for a change you make
    /// yourself.
    pub change: Value,
    /// `pending`, `approved` or `dismissed`; a `drovr_change` then moves to
    /// `building`, and on to `pr_opened` or `failed`.
    pub status: String,
    /// What approving it did.
    pub result: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Retro {
    pub dir: String,
    pub tickets: Vec<String>,
    pub started: f64,
    pub agent: String,
    pub note: String,
    pub proposals: Vec<Proposal>,
}

/// A ticket a retro can be run on.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct RetroTicket {
    pub ticket: String,
    /// `not_covered`, `new_work`, `covered` or `hidden`.
    pub list: String,
    /// When each of its retros started, oldest first.
    pub retros: Vec<f64>,
    pub last_work: f64,
    /// Since its last retro, or ever.
    pub runs: u64,
    pub cost: f64,
    pub merged: u64,
}

fn retros_dir(cfg: &crate::config::Config) -> PathBuf {
    cfg.reports.path().join("retros")
}

/// The numbers a retro starts from, worked out from the records so the
/// agent doesn't have to count. A ticket in `since` is counted from then on.
pub fn evidence(
    cfg: &crate::config::Config,
    tickets: &[String],
    since: &BTreeMap<String, f64>,
) -> Value {
    let mut per_ticket = Map::new();
    #[derive(Default)]
    struct Row {
        runs: u64,
        cost: f64,
        tokens_in: u64,
        tokens_out: u64,
        cache_read: u64,
        started_as: BTreeSet<String>,
    }
    let mut by_stage_model: BTreeMap<(String, String, String), Row> = BTreeMap::new();
    for t in tickets {
        let all = ledger::timeline(cfg, t);
        let from = since.get(t).copied().unwrap_or(0.0);
        let first = all.partition_point(|e| e["ts"].as_f64().unwrap_or(0.0) <= from);
        let events = &all[first..];
        let mut stage_of: BTreeMap<String, String> = BTreeMap::new();
        let mut started: BTreeMap<(String, i64), (String, String)> = BTreeMap::new();
        let mut n: BTreeMap<&str, i64> = BTreeMap::new();
        let mut bump = |k: &'static str| *n.entry(k).or_default() += 1;
        let (mut cost, mut waits) = (0.0, vec![]);
        let mut next_model: BTreeMap<i64, String> = BTreeMap::new();
        for (i, e) in all.iter().enumerate() {
            // What was read before only says which run is which.
            let kind = e["kind"].as_str().unwrap_or("");
            if i < first && !matches!(kind, "agent_started" | "run_start") {
                continue;
            }
            let agent = e["agent"].as_str().unwrap_or("").to_string();
            match e["kind"].as_str().unwrap_or("") {
                "agent_started" => {
                    stage_of.insert(agent, e["stage"].as_str().unwrap_or("").to_string());
                }
                "run_start" => {
                    let s = |k: &str| e[k].as_str().unwrap_or("").to_string();
                    started.insert(
                        (agent, e["run"].as_i64().unwrap_or(0)),
                        (s("harness"), s("model")),
                    );
                }
                "run_end" => {
                    bump("runs");
                    let c = e["cost_usd"].as_f64().unwrap_or(0.0);
                    cost += c;
                    let (harness, asked) = started
                        .get(&(agent.clone(), e["run"].as_i64().unwrap_or(0)))
                        .cloned()
                        .unwrap_or_default();
                    let (model, split) = models::split(e, &asked);
                    let stage = stage_of
                        .get(&agent)
                        .cloned()
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "none".into());
                    for (m, usd) in split {
                        by_stage_model
                            .entry((stage.clone(), harness.clone(), m))
                            .or_default()
                            .cost += usd;
                    }
                    let row = by_stage_model.entry((stage, harness, model)).or_default();
                    if !asked.is_empty() {
                        row.started_as.insert(asked);
                    }
                    let tok = |k: &str| e["tokens"][k].as_u64().unwrap_or(0);
                    row.runs += 1;
                    row.tokens_in += tok("input");
                    row.tokens_out += tok("output");
                    row.cache_read += tok("cache_read");
                    if e["state"] == "error" {
                        bump("runs_failed");
                    }
                }
                "asked" => {
                    bump("asked");
                    if e["type"] == "handoff" {
                        if let Some(m) = e["payload"]["next_model"].as_str() {
                            next_model.insert(e["item"].as_i64().unwrap_or(0), m.to_string());
                        }
                    }
                }
                "answered" => {
                    match e["status"].as_str() {
                        Some("rejected") => bump("declined"),
                        Some("dismissed") => bump("dismissed"),
                        _ => bump("answered"),
                    }
                    if e["type"] == "decision" {
                        bump("decisions_yours");
                    }
                    if let Some(w) = e["waited_s"].as_f64() {
                        waits.push(w);
                    }
                }
                "decision" => bump("decisions_agents"),
                "handoff" => bump("handoffs"),
                "handoff_sent_back" => bump("rework_handoffs_sent_back"),
                "handoff_approved" => {
                    // You chose a different model for the next stage.
                    let chosen = e["model"].as_str().unwrap_or("");
                    if !chosen.is_empty() && !next_model.values().any(|m| m == chosen) {
                        bump("overrides_model");
                    }
                }
                "pr_status" => {
                    if e["changes"]["ci"][1] == "failure" {
                        bump("rework_ci_failures");
                    }
                    if e["changes"]["review"][1] == "CHANGES_REQUESTED" {
                        bump("rework_changes_requested");
                    }
                    if e["changes"]["mergeable"][1] == "CONFLICTING" {
                        bump("conflicts");
                    }
                }
                "pr_merged" => bump("prs_merged"),
                "pr_closed" => bump("misses_prs_closed_unmerged"),
                "wake" => bump("wakes"),
                "wake_paused" => bump("wakes_paused"),
                "checkpoint" => bump("checkpoints"),
                "stopped" if e["by"] == "you" => bump("stopped_by_you"),
                "send_now" => bump("interrupted_by_you"),
                _ => {}
            }
        }
        let span = match (events.first(), events.last()) {
            (Some(a), Some(b)) => {
                (b["ts"].as_f64().unwrap_or(0.0) - a["ts"].as_f64().unwrap_or(0.0)) / 3600.0
            }
            _ => 0.0,
        };
        let mut counts: Map<String, Value> = n
            .into_iter()
            .map(|(k, v)| (k.to_string(), json!(v)))
            .collect();
        counts.insert("cost_usd".into(), json!((cost * 100.0).round() / 100.0));
        counts.insert("hours".into(), json!((span * 10.0).round() / 10.0));
        counts.insert("events".into(), json!(events.len()));
        if from > 0.0 {
            counts.insert("since".into(), json!(ledger::iso(from)));
        }
        if !waits.is_empty() {
            counts.insert(
                "avg_inbox_wait_s".into(),
                json!((waits.iter().sum::<f64>() / waits.len() as f64).round()),
            );
        }
        per_ticket.insert(t.clone(), Value::Object(counts));
    }
    let rows: Vec<Value> = by_stage_model
        .into_iter()
        .map(|((stage, harness, model), r)| {
            json!({ "stage": stage, "harness": harness, "model": model, "started_as": r.started_as, "runs": r.runs, "cost_usd": (r.cost * 100.0).round() / 100.0,
                    "tokens_in": r.tokens_in, "tokens_out": r.tokens_out, "cache_read": r.cache_read })
        })
        .collect();
    json!({ "tickets": per_ticket, "by_stage_and_model": rows })
}

/// A record's folder, as the retro agent is told about it.
fn folder_line(r: &ledger::Record, since: &BTreeMap<String, f64>) -> String {
    match since.get(&r.ticket) {
        Some(ts) => format!(
            "- {} (an earlier retro read it up to {}; look at what's after that)",
            r.path,
            ledger::iso(*ts)
        ),
        None => format!("- {}", r.path),
    }
}

impl Engine {
    /// Start a retro on `tickets`: work out the evidence, then start the
    /// retro agent on it.
    pub fn start_retro(&self, tickets: &[String], note: &str) -> Result<Agent> {
        if !self.cfg.workflow.enabled {
            bail!("the ticket workflow is off (workflow.enabled)");
        }
        let tickets: Vec<String> = tickets.iter().flat_map(|t| ledger::tickets_in(t)).collect();
        let records: Vec<ledger::Record> = ledger::list(&self.cfg)
            .into_iter()
            .filter(|r| tickets.contains(&r.ticket))
            .collect();
        if tickets.is_empty() || records.is_empty() {
            bail!("pick tickets that have a record");
        }
        let since: BTreeMap<String, f64> = self
            .retro_tickets()?
            .into_iter()
            .filter(|t| t.list == "new_work" && tickets.contains(&t.ticket))
            .filter_map(|t| Some((t.ticket, *t.retros.last()?)))
            .collect();
        let history = earlier_decisions(&self.retros());
        let now = crate::store::now();
        let stamp = ledger::iso(now)
            .replace([':', '-'], "")
            .replace('T', "-")
            .trim_end_matches('Z')
            .to_string();
        let dir = retros_dir(&self.cfg).join(&stamp);
        std::fs::create_dir_all(&dir)?;
        let last_retro = self.retros().iter().map(|r| r.started).fold(0.0, f64::max);
        let mut facts = evidence(&self.cfg, &tickets, &since);
        if let (Some(into), Some(wins)) = (
            facts.as_object_mut(),
            crate::quick_wins::retro_evidence(&crate::quick_wins::list(), &tickets, last_retro)
                .as_object(),
        ) {
            into.extend(wins.clone());
        }
        std::fs::write(
            dir.join("evidence.json"),
            serde_json::to_string_pretty(&facts)?,
        )?;
        let name = format!("retro-{}", stamp[..13].replace('-', ""));
        let meta = Retro {
            dir: dir.display().to_string(),
            tickets: tickets.clone(),
            started: now,
            agent: name.clone(),
            note: note.to_string(),
            proposals: vec![],
        };
        std::fs::write(dir.join("retro.json"), serde_json::to_string_pretty(&meta)?)?;
        let setup = json!({
            "stages": { "order": self.cfg.stages.order, "models": self.cfg.stages.models,
                        "build_checkpoint_usd": self.cfg.stages.build_checkpoint_usd },
            "context": { "limit_percent": self.cfg.context.limit_percent, "limit_tokens": self.cfg.context.limit_tokens },
            "watch.rules": self.cfg.watch.rules,
            "default_model": self.cfg.defaults.model,
        });
        let folders: Vec<String> = records.iter().map(|r| folder_line(r, &since)).collect();
        let you = self.cfg.your_name();
        let source = crate::config::expand_tilde(&self.cfg.self_improve.source_dir);
        let task = format!(
            r#"Run a retro on {tickets} for {you}, to make the next tickets go better and cost less.

Everything that happened is in these folders: `ledger.jsonl` (one JSON event per line: runs with model, tokens and cost; questions and answers; decisions; handoffs; wakes; PR and Jira changes), with `handoffs/` and `checkpoints/` beside it.
{folders}

drovr has already worked out the numbers from them: {dir}/evidence.json. Use those rather than recounting. Its model names are the same for every harness; `runs` and tokens count under a run's main model, and cost under each model it used. `started_as` is what those runs were started with.

The current setup: {setup}
Skills in {skills_dir}:
{skills}
{source}
{size}

Earlier retros' proposals and what {you} decided:
{history}
Don't propose again what {you} dismissed unless the evidence is new, and say what's new. What {you} approved is already in the setup above. Leave out what an earlier retro proposed that {you} hasn't decided yet.
{note}
Look for rework (handoffs sent back, CI failures, changes requested), dismissals (Inbox items declined or dismissed, drafts discarded), misses (problems found late, PRs closed unmerged, decisions reversed), overrides (a stage's model changed at a handoff), and cost by stage and model. Then call `submit_proposals` with what you'd change, each with its evidence:
- model: a stage's model, as {{"config": {{"key": "stages.models.<stage>", "value": "<model>"}}}}, written as the harness takes it (as in `started_as`). A cheaper model where rework stays low, a stronger one where rework costs more than it saves.
- threshold: {{"config": {{"key": "context.limit_tokens" or "stages.build_checkpoint_usd", "value": <number>}}}}
- wake_rule: {{"config": {{"key": "watch.rules.<rule>", "value": "wake" | "ask" | "ignore"}}}}
- process: a setting when it maps to one, else {{}} with, in why, what you checked (config keys, watch.rules, skills, drovr's MCP tools) and why none of them does it.{process_code}
- skill_edit: {{"skill": {{"name": "<an existing skill>", "content": "<the whole new SKILL.md>"}}}}
- new_skill: {{"skill": {{"name": "<new-skill-name>", "content": "<a whole SKILL.md, with name and description front matter>"}}}}
- skill_link: {{"link": {{"skill": "<a skill's name>", "from": "<an entry of defaults.instructions, exactly as written there>"}}}}: drovr loads the skill in full for every agent.
- skill_unlink: the same shape: drovr stops loading it for every agent.{code_kind}

Skills: Standing rules are only for what applies to every agent on every task. Anything that applies to one technology or kind of work goes in a scoped skill named after it (terraform-plans, helm-upgrades, pr-review): a new_skill, or a skill_edit of the one that already covers it. Never write `## Always load` in a skill: propose a skill_link instead, and in the evidence say how many of these tickets the skill was relevant to. To move a narrow rule out of the standing skill, make two proposals, a skill_edit of the standing skill and a new_skill or skill_edit of the scoped one, and have each why name the other.

Patterns: when the same convention or problem shows up in two or more wins (`evidence.json`'s `quick_wins` and `quick_wins_since_last_retro`), or in review comments or CI failures, propose a `new_skill` or `skill_edit` for that technology saying how this codebase does it, citing the win ids. When {you} dismissed the same kind of win twice or more, propose a "don't suggest" line in that technology's skill; it names the repo when every dismissal came from one repo. No new proposal kind.

Propose only what the evidence supports; proposing nothing is fine. {you} approves each one.

Then publish a short report with `publish_report` (title "Retro: {tickets}"): what went well, what didn't, and your proposals. Then `report_done`."#,
            tickets = tickets.join(", "),
            folders = folders.join("\n"),
            dir = dir.display(),
            setup = setup,
            skills_dir = self.cfg.retro.skills_dir,
            skills = skill_lines(&self.cfg),
            source = if source.is_empty() {
                String::new()
            } else {
                format!("drovr's source (read only): {source}\nYou may read it, to see which config keys, watch rules, MCP tools and prompts already exist.\n")
            },
            size = size_line(&self.cfg),
            process_code = if source.is_empty() {
                ""
            } else {
                " If a change to drovr's code would do it, and drovr's source is given above, propose drovr_change instead."
            },
            code_kind = if source.is_empty() {
                String::new()
            } else {
                format!("\n- drovr_change: {{\"code\": {{\"title\": \"<a Conventional Commit title>\", \"spec\": \"<markdown: what and why, files likely touched, tests to add, docs to update>\"}}}}: a change to drovr's own code, which {you} approves and drovr builds into a PR.")
            },
            note = if note.trim().is_empty() {
                String::new()
            } else {
                format!("\n{you}'s note: {}\n", note.trim())
            },
        );
        let agent = self.start_agent(NewAgent {
            name,
            role: "solo".into(),
            cwd: dir.display().to_string(),
            task,
            stage: "retro".into(),
            model: self.cfg.retro.model.clone(),
            effort: self.cfg.retro.effort.clone(),
            ..Default::default()
        })?;
        for t in &tickets {
            self.record_ticket(
                t,
                "retro_started",
                json!({ "dir": dir, "agent": agent.name, "tickets": tickets }),
            );
        }
        Ok(agent)
    }

    /// The retro agent submits its proposals.
    pub fn submit_proposals(&self, me: &Agent, a: &Value) -> Result<Value> {
        if me.stage != "retro" {
            bail!("only a retro's agent submits proposals");
        }
        let dir = PathBuf::from(&me.cwd);
        if !dir.starts_with(retros_dir(&self.cfg)) || !dir.join("retro.json").is_file() {
            bail!("your working directory isn't a retro's folder");
        }
        let list = a["proposals"]
            .as_array()
            .ok_or_else(|| anyhow!("proposals must be a list"))?;
        let mut out = vec![];
        for (i, p) in list.iter().enumerate() {
            let mut p: Proposal = serde_json::from_value(p.clone())
                .map_err(|e| anyhow!("proposal {}: {e}", i + 1))?;
            if !KINDS.contains(&p.kind.as_str()) {
                bail!(
                    "proposal {}: kind must be one of {}",
                    i + 1,
                    KINDS.join(", ")
                );
            }
            if p.title.trim().is_empty() || p.evidence.is_empty() {
                bail!("proposal {}: a title and evidence are required", i + 1);
            }
            check_proposal(&self.cfg, &p).map_err(|e| anyhow!("proposal {}: {e}", i + 1))?;
            p.id = format!("p{}", i + 1);
            p.status = "pending".into();
            p.result.clear();
            out.push(p);
        }
        std::fs::write(
            dir.join("proposals.json"),
            ledger::redact(&serde_json::to_string_pretty(&out)?),
        )?;
        let meta = read_meta(&dir)?;
        for t in &meta.tickets {
            self.record_ticket(
                t,
                "retro_proposals",
                json!({ "dir": dir, "count": out.len() }),
            );
        }
        Ok(
            json!({ "saved": out.len(), "note": format!("{} reviews them in drovr's Insights, under Retros.", crate::engine::capitalize(&self.cfg.your_name())) }),
        )
    }

    /// The tickets with a record, for the picker.
    pub fn retro_tickets(&self) -> Result<Vec<RetroTicket>> {
        let all = self.retros();
        let choices = self.store.retro_hidden()?;
        let mut events: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for r in ledger::list(&self.cfg) {
            let more = ledger::read(Path::new(&r.path));
            events.entry(r.ticket).or_default().extend(more);
        }
        let mut out = vec![];
        for (ticket, events) in events {
            let ts = |e: &Value| e["ts"].as_f64().unwrap_or(0.0);
            let on: Vec<&Retro> = all.iter().filter(|r| r.tickets.contains(&ticket)).collect();
            let known = |e: &Value| on.iter().any(|r| e["dir"] == r.dir.as_str());
            let mut retros: Vec<f64> = events
                .iter()
                .filter(|e| e["kind"] == "retro_started" && !known(e))
                .map(ts)
                .chain(on.iter().map(|r| r.started))
                .collect();
            retros.sort_by(f64::total_cmp);
            let last = retros.last().copied().unwrap_or(0.0);
            let last_work = events
                .iter()
                .filter(|e| ledger::is_work(e))
                .map(ts)
                .fold(0.0, f64::max);
            let decided = !on.is_empty() && on.iter().all(|r| self.is_decided(r));
            let list = if retros.is_empty() {
                "not_covered"
            } else if last_work > last {
                "new_work"
            } else {
                "covered"
            };
            let hidden = match choices.get(&ticket) {
                Some((hidden, at)) if *at >= last_work && *at >= last => *hidden,
                _ => list == "covered" && self.cfg.retro.hide_decided && decided,
            };
            let after = || events.iter().filter(|e| ts(e) > last);
            let runs = || after().filter(|e| e["kind"] == "run_end");
            out.push(RetroTicket {
                list: if hidden { "hidden" } else { list }.into(),
                runs: runs().count() as u64,
                cost: runs().filter_map(|e| e["cost_usd"].as_f64()).sum(),
                merged: after().filter(|e| e["kind"] == "pr_merged").count() as u64,
                ticket,
                retros,
                last_work,
            });
        }
        out.sort_by(|a, b| b.last_work.total_cmp(&a.last_work));
        Ok(out)
    }

    /// Its agent has submitted, or is gone, and you've decided every proposal.
    fn is_decided(&self, r: &Retro) -> bool {
        let submitted = Path::new(&r.dir).join("proposals.json").is_file();
        (submitted || !matches!(self.store.agent(&r.agent), Ok(Some(_))))
            && r.proposals.iter().all(|p| p.status != "pending")
    }

    /// Every retro, newest first, with its proposals and what you decided.
    pub fn retros(&self) -> Vec<Retro> {
        let mut out: Vec<Retro> = std::fs::read_dir(retros_dir(&self.cfg))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let mut r = read_meta(&e.path()).ok()?;
                r.proposals = proposals(&e.path());
                Some(r)
            })
            .collect();
        out.sort_by(|a, b| b.started.total_cmp(&a.started));
        out
    }

    /// Approve (and apply) or dismiss a proposal.
    pub fn decide_proposal(&self, dir: &str, id: &str, approve: bool) -> Result<String> {
        let dir = PathBuf::from(dir);
        if !dir.starts_with(retros_dir(&self.cfg)) {
            bail!("{} isn't a retro", dir.display());
        }
        let meta = read_meta(&dir)?;
        let find = || {
            proposals(&dir)
                .into_iter()
                .find(|p| p.id == id)
                .ok_or_else(|| anyhow!("no proposal {id}"))
        };
        let code = find()?.kind == "drovr_change";
        // One decision on a drovr change at a time, from reading its status
        // until its new one is written: two approvals would start two
        // builders.
        let _lock = code.then(|| DecideLock::take(&dir, id)).transpose()?;
        let p = find()?;
        match p.status.as_str() {
            "pending" => {}
            // A failed build can be tried again, on a new branch.
            "failed" if code => {}
            "building" => bail!("proposal {id} is already building"),
            other => bail!("proposal {id} was already {other}"),
        }
        let result = if approve {
            check_proposal(&self.cfg, &p)?;
            self.apply(&dir, &p)?
        } else {
            String::new()
        };
        // A builder writes its own states as it starts.
        if approve && code {
            return Ok(result);
        }
        let status = if approve { "approved" } else { "dismissed" };
        append_decision(&dir, id, status, &result)?;
        for t in &meta.tickets {
            self.record_ticket(
                t,
                &format!("proposal_{status}"),
                json!({ "id": id, "proposal_kind": p.kind, "title": p.title, "result": result, "by": "you" }),
            );
        }
        Ok(result)
    }

    fn apply(&self, dir: &Path, p: &Proposal) -> Result<String> {
        let change = &p.change;
        match p.kind.as_str() {
            "skill_link" | "skill_unlink" => {
                self.apply_link(&change["link"], p.kind == "skill_link")
            }
            "skill_edit" | "new_skill" => {
                let s = &change["skill"];
                let dir = crate::config::expand_tilde(&self.cfg.retro.skills_dir);
                write_skill(
                    Path::new(&dir),
                    s["name"].as_str().unwrap_or(""),
                    s["content"].as_str().unwrap_or(""),
                )
            }
            "drovr_change" => {
                let agent =
                    crate::self_improve::start_builder(self, self.keychain.as_ref(), dir, p)?;
                Ok(format!("Started {} in {}", agent.name, agent.cwd))
            }
            _ => match change.get("config") {
                Some(c) => set_config(c["key"].as_str().unwrap_or(""), &c["value"]),
                None => Ok("Noted; this one is yours to carry out.".into()),
            },
        }
    }

    fn apply_link(&self, link: &Value, add: bool) -> Result<String> {
        let from = link["from"].as_str().unwrap_or("");
        let skill = skill_name(link["skill"].as_str().unwrap_or(""))?;
        let file = PathBuf::from(crate::config::expand_tilde(from));
        let old = std::fs::read_to_string(&file)?;
        let new = crate::skills::set_link(&old, skill, add);
        let stem = format!(
            "{}.before-retro-{}",
            file.display(),
            crate::store::now() as i64
        );
        let mut backup = PathBuf::from(&stem);
        let mut n = 1;
        while backup.exists() {
            backup = PathBuf::from(format!("{stem}-{n}"));
            n += 1;
        }
        std::fs::write(&backup, &old)?;
        std::fs::write(&file, new)?;
        let verb = if add { "Linked" } else { "Unlinked" };
        Ok(format!(
            "{verb} {skill} in {} (the old one is {})",
            file.display(),
            backup.display()
        ))
    }
}

/// One line for each skill: its description, and whether every agent loads it.
fn skill_lines(cfg: &crate::config::Config) -> String {
    let linked: Vec<String> = crate::skills::linked(cfg)
        .into_iter()
        .map(|(_, n)| n)
        .collect();
    let lines: Vec<String> = crate::skills::all(cfg)
        .iter()
        .map(|s| {
            let state = if linked.contains(&s.name) || crate::skills::is_standing(cfg, &s.path) {
                "linked"
            } else {
                "not linked"
            };
            format!("- {}: {} ({state})", s.name, s.description)
        })
        .collect();
    if lines.is_empty() {
        "none".into()
    } else {
        lines.join("\n")
    }
}

/// How much of the standing budget is used.
fn size_line(cfg: &crate::config::Config) -> String {
    let size = crate::engine::standing_size(cfg);
    let cap = crate::engine::STANDING_CAP;
    let tight = if size * 100 > cap * 80 {
        " The standing budget is tight: prefer scoped skills and unlinking."
    } else {
        ""
    };
    format!("Standing instructions, linked skills included, are {size} / {cap} characters.{tight}")
}

/// The most earlier proposals a retro is told about.
const HISTORY: usize = 50;

/// Earlier retros' proposals and what you decided, newest first, one line
/// each: so a retro doesn't bring back what you've already turned down.
fn earlier_decisions(retros: &[Retro]) -> String {
    let lines: Vec<String> = retros
        .iter()
        .flat_map(|r| {
            r.proposals.iter().map(move |p| {
                let status = match p.status.as_str() {
                    "pending" | "" => "not decided yet",
                    s => s,
                };
                let change = match p.change.get("config") {
                    Some(c) => format!(": {} = {}", c["key"].as_str().unwrap_or(""), c["value"]),
                    None => match p.change["skill"]["name"].as_str() {
                        Some(name) => format!(": skill {name}"),
                        None => String::new(),
                    },
                };
                format!(
                    "- {} ({}), {status}: {} {:?}{change}",
                    &ledger::iso(r.started)[..10],
                    r.tickets.join(", "),
                    p.kind,
                    p.title
                )
            })
        })
        .take(HISTORY)
        .collect();
    if lines.is_empty() {
        "none".into()
    } else {
        lines.join("\n")
    }
}

/// `<retro>/.deciding-<id>.lock`, held with `flock` while a proposal is
/// being decided and removed when that's done, however it went. The kernel
/// drops the lock when its process dies, so a file left by a drovr that quit
/// mid-approval is just taken: there is no pid to check and no takeover race.
struct DecideLock(PathBuf, #[allow(dead_code)] std::fs::File);

impl DecideLock {
    fn take(dir: &Path, id: &str) -> Result<DecideLock> {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::MetadataExt;
        let safe: String = id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let path = dir.join(format!(".deciding-{safe}.lock"));
        loop {
            let f = std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(&path)
                .map_err(|e| anyhow!("couldn't lock proposal {id}: {e}"))?;
            if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
                bail!(
                    "proposal {id} is already being approved (lock {}; delete it if no approval is running)",
                    path.display()
                );
            }
            // The holder before us may have removed the file as we opened
            // it: then our lock is on a file nobody else will find.
            let ours = f.metadata()?;
            match std::fs::symlink_metadata(&path) {
                Ok(now) if now.ino() == ours.ino() && now.dev() == ours.dev() => {
                    return Ok(DecideLock(path, f));
                }
                _ => continue,
            }
        }
    }
}

impl Drop for DecideLock {
    fn drop(&mut self) {
        // Removed while still locked, so whoever opens it next makes a new one.
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Adds a decision to a retro's `decisions.jsonl`; the last line about a
/// proposal is its status.
pub(crate) fn append_decision(dir: &Path, id: &str, status: &str, result: &str) -> Result<()> {
    use std::io::Write;
    let line = json!({ "id": id, "status": status, "result": result, "ts": crate::store::now() });
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("decisions.jsonl"))?
        .write_all(format!("{}\n", ledger::redact(&line.to_string())).as_bytes())?;
    Ok(())
}

pub(crate) fn read_meta(dir: &Path) -> Result<Retro> {
    let text = std::fs::read_to_string(dir.join("retro.json"))?;
    let mut r: Retro = serde_json::from_str(&text)?;
    r.dir = dir.display().to_string();
    Ok(r)
}

/// A proposal's status: pending, approved, dismissed, building, pr_opened
/// or failed.
pub(crate) fn status_of(dir: &Path, id: &str) -> String {
    proposals(dir)
        .into_iter()
        .find(|p| p.id == id)
        .map(|p| p.status)
        .unwrap_or_default()
}

/// A retro's proposals, with what you decided about each.
fn proposals(dir: &Path) -> Vec<Proposal> {
    let mut list: Vec<Proposal> = std::fs::read_to_string(dir.join("proposals.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    for line in std::fs::read_to_string(dir.join("decisions.jsonl"))
        .unwrap_or_default()
        .lines()
    {
        let Ok(d) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if let Some(p) = list.iter_mut().find(|p| d["id"] == p.id.as_str()) {
            p.status = d["status"].as_str().unwrap_or("").to_string();
            p.result = d["result"].as_str().unwrap_or("").to_string();
        }
    }
    list
}

fn check_change(change: &Value) -> Result<()> {
    if let Some(c) = change.get("config") {
        let key = c["key"].as_str().unwrap_or("");
        let allowed = KEYS.iter().any(|k| match k.strip_suffix('.') {
            // A table: any key in it.
            Some(_) => key.starts_with(k) && key.len() > k.len(),
            None => key == *k,
        });
        if !allowed {
            bail!("drovr can only change {} (not {key:?})", KEYS.join(", "));
        }
        if c["value"].is_null() || c["value"].is_object() {
            bail!("config value must be a string, number, true/false or a list");
        }
    } else if change.get("link").is_some() || change.get("code").is_some() {
    } else if let Some(s) = change.get("skill") {
        skill_name(s["name"].as_str().unwrap_or(""))?;
        if s["content"].as_str().unwrap_or("").trim().is_empty() {
            bail!("a skill needs its whole SKILL.md as content");
        }
    }
    Ok(())
}

/// A conventional commit title: `type(scope)!: description`.
pub(crate) fn conventional(title: &str) -> bool {
    const TYPES: &[&str] = &[
        "feat", "fix", "docs", "chore", "refactor", "test", "ci", "perf", "build", "style",
        "revert",
    ];
    let Some((head, rest)) = title.split_once(':') else {
        return false;
    };
    let head = head.strip_suffix('!').unwrap_or(head);
    let kind = match head.split_once('(') {
        Some((k, scope)) => match scope.strip_suffix(')') {
            Some(s) if !s.is_empty() => k,
            _ => return false,
        },
        None => head,
    };
    TYPES.contains(&kind) && !rest.trim().is_empty()
}

fn has_always_load(text: &str) -> bool {
    text.lines().any(|l| l.trim() == crate::skills::ALWAYS_LOAD)
}

/// The checks on a whole proposal, beyond its change being well formed.
fn check_proposal(cfg: &crate::config::Config, p: &Proposal) -> Result<()> {
    let keys: Vec<&str> = p
        .change
        .as_object()
        .map(|o| o.keys().map(String::as_str).collect())
        .unwrap_or_default();
    let shape_ok = match p.kind.as_str() {
        "model" | "threshold" | "wake_rule" => keys == ["config"],
        "process" => keys == ["config"] || keys.is_empty(),
        "skill_edit" | "new_skill" => keys == ["skill"],
        "skill_link" | "skill_unlink" => keys == ["link"],
        "drovr_change" => keys == ["code"],
        _ => false,
    };
    if !shape_ok {
        bail!("a {} proposal's change has the wrong shape", p.kind);
    }
    check_change(&p.change)?;
    let empty = p.change.is_null() || p.change.as_object().is_some_and(|o| o.is_empty());
    match p.kind.as_str() {
        "process" if empty => {
            if p.why.trim().chars().count() < 40 {
                bail!(
                    "say what you checked in why (config keys, watch.rules, skills, drovr's MCP tools) and why none of them does it"
                );
            }
        }
        "skill_edit" | "new_skill" => {
            let s = &p.change["skill"];
            let name = skill_name(s["name"].as_str().unwrap_or(""))?;
            let content = s["content"].as_str().unwrap_or("");
            let file = crate::skills::skills_dir(cfg).join(name).join("SKILL.md");
            if p.kind == "skill_edit" && crate::skills::is_standing(cfg, &file) {
                let current = std::fs::read_to_string(&file).unwrap_or_default();
                if crate::skills::links(content) != crate::skills::links(&current) {
                    bail!(
                        "a skill_edit can't change the skills it links under ## Always load; propose skill_link or skill_unlink for that"
                    );
                }
            } else if has_always_load(content) {
                bail!(
                    "only the standing skill has an ## Always load section, and only skill_link and skill_unlink change it"
                );
            }
        }
        "skill_link" | "skill_unlink" => {
            let l = &p.change["link"];
            let skill = skill_name(l["skill"].as_str().unwrap_or(""))?;
            let from = l["from"].as_str().unwrap_or("");
            if !cfg.defaults.instructions.iter().any(|f| f == from) {
                bail!("from must be an entry of defaults.instructions, exactly as written there");
            }
            if p.kind == "skill_link" && !crate::skills::names(cfg).iter().any(|n| n == skill) {
                bail!("there's no skill {skill:?} in {}", cfg.retro.skills_dir);
            }
        }
        "drovr_change" => {
            if cfg.self_improve.source_dir.trim().is_empty() {
                bail!("drovr_change needs self_improve.source_dir to be set");
            }
            let c = &p.change["code"];
            if !conventional(c["title"].as_str().unwrap_or("").trim()) {
                bail!("code.title must be a Conventional Commit title, like feat: add x");
            }
            if c["spec"].as_str().unwrap_or("").trim().is_empty() {
                bail!("code.spec is required: what and why, files likely touched, tests, docs");
            }
        }
        _ => {}
    }
    Ok(())
}

fn skill_name(name: &str) -> Result<&str> {
    if !crate::skills::valid_name(name) {
        bail!("skill names are lowercase letters, digits and dashes (got {name:?})");
    }
    Ok(name)
}

/// Set `key` (dotted) in your config file, keeping its comments and layout.
pub fn set_config(key: &str, value: &Value) -> Result<String> {
    check_change(&json!({ "config": { "key": key, "value": value } }))?;
    let path = crate::config::config_path();
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let new = set_in(&text, key, value)?;
    crate::config::parse(&new)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if !text.is_empty() {
        std::fs::write(path.with_extension("toml.before-retro"), &text)?;
    }
    std::fs::write(&path, new)?;
    Ok(format!("Set {key} = {value} in {}", path.display()))
}

/// `text` with `key` set to `value`.
pub fn set_in(text: &str, key: &str, value: &Value) -> Result<String> {
    let mut doc: toml_edit::Document = text.parse()?;
    let parts: Vec<&str> = key.split('.').collect();
    let (last, tables) = parts.split_last().ok_or_else(|| anyhow!("empty key"))?;
    let mut item = doc.as_item_mut();
    for t in tables {
        if item.get(t).is_none() {
            let mut table = toml_edit::Table::new();
            table.set_implicit(true);
            item[t] = toml_edit::Item::Table(table);
        }
        item = &mut item[t];
    }
    item[last] = toml_edit::value(to_toml(value)?);
    Ok(doc.to_string())
}

fn to_toml(v: &Value) -> Result<toml_edit::Value> {
    Ok(match v {
        Value::String(s) => s.as_str().into(),
        Value::Bool(b) => (*b).into(),
        Value::Number(n) => match n.as_i64() {
            Some(i) => i.into(),
            None => n.as_f64().unwrap_or(0.0).into(),
        },
        Value::Array(items) => {
            let mut a = toml_edit::Array::new();
            for i in items {
                a.push(to_toml(i)?);
            }
            a.into()
        }
        _ => bail!("can't put {v} in the config"),
    })
}

/// Write a skill's SKILL.md, keeping the one it replaces beside it.
fn write_skill(dir: &Path, name: &str, content: &str) -> Result<String> {
    let name = skill_name(name)?;
    let skill = dir.join(name);
    std::fs::create_dir_all(&skill)?;
    let file = skill.join("SKILL.md");
    let note = if file.is_file() {
        let backup = skill.join(format!(
            "SKILL.md.before-retro-{}",
            crate::store::now() as i64
        ));
        std::fs::rename(&file, &backup)?;
        format!(" (the old one is {})", backup.display())
    } else {
        String::new()
    };
    std::fs::write(&file, content)?;
    Ok(format!("Wrote {}{note}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_config_keeping_comments() {
        let text =
            "# my config\n[defaults]\nmodel = \"\" # keep me\n\n[stages.models]\ntriage = \"x\"\n";
        let out = set_in(text, "stages.models.triage", &json!("claude-haiku-5-5")).unwrap();
        assert!(out.contains("# my config") && out.contains("# keep me"));
        assert!(out.contains("triage = \"claude-haiku-5-5\""));
        let out = set_in(&out, "watch.rules.ci_failed", &json!("ask")).unwrap();
        let cfg = crate::config::parse(&out).unwrap();
        assert_eq!(
            (
                cfg.watch.rules.ci_failed.as_str(),
                cfg.stages.model("triage")
            ),
            ("ask", "claude-haiku-5-5")
        );
        let out = set_in(&out, "context.limit_tokens", &json!(90000)).unwrap();
        assert_eq!(
            crate::config::parse(&out).unwrap().context.limit_tokens,
            90000
        );
        let out = set_in("", "stages.order", &json!(["triage", "build"])).unwrap();
        assert_eq!(
            crate::config::parse(&out).unwrap().stages.order,
            ["triage", "build"]
        );
    }

    #[test]
    fn only_some_changes_are_allowed() {
        assert!(check_change(
            &json!({ "config": { "key": "stages.efforts.build", "value": "high" } })
        )
        .is_ok());
        assert!(
            check_change(&json!({ "config": { "key": "stages.models.build", "value": "m" } }))
                .is_ok()
        );
        assert!(check_change(
            &json!({ "config": { "key": "watch.rules.conflict", "value": "ask" } })
        )
        .is_ok());
        assert!(check_change(
            &json!({ "config": { "key": "claude.command", "value": "rm -rf /" } })
        )
        .is_err());
        assert!(
            check_change(&json!({ "config": { "key": "stages.models.", "value": "m" } })).is_err()
        );
        // The context limit moved out of stages.
        assert!(check_change(
            &json!({ "config": { "key": "context.limit_tokens", "value": 90000 } })
        )
        .is_ok());
        assert!(check_change(
            &json!({ "config": { "key": "stages.build_checkpoint_tokens", "value": 90000 } })
        )
        .is_err());
        assert!(check_change(&json!({ "skill": { "name": "../evil", "content": "x" } })).is_err());
        assert!(
            check_change(&json!({ "skill": { "name": "release-risk", "content": "" } })).is_err()
        );
        assert!(check_change(&json!({})).is_ok());
        for key in [
            "watch.jira_poll_secs",
            "watch.pr_poll_secs",
            "agent_queries.model",
            "reports.archive_after_days",
        ] {
            assert!(
                check_change(&json!({ "config": { "key": key, "value": 1 } })).is_ok(),
                "{key}"
            );
        }
        for key in [
            "defaults.disallowed_tools",
            "permissions.auto_allow",
            "defaults.instructions",
            "self_improve.source_dir",
        ] {
            assert!(
                check_change(&json!({ "config": { "key": key, "value": 1 } })).is_err(),
                "{key}"
            );
        }
    }

    #[test]
    fn writes_skills_and_keeps_the_old_one() {
        let dir = std::env::temp_dir().join(format!("drovr-skills-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        write_skill(&dir, "release-risk", "v1").unwrap();
        let r = write_skill(&dir, "release-risk", "v2").unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("release-risk/SKILL.md")).unwrap(),
            "v2"
        );
        assert!(r.contains("before-retro"));
        assert_eq!(
            std::fs::read_dir(dir.join("release-risk")).unwrap().count(),
            2
        );
        assert!(write_skill(&dir, "Bad Name", "x").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_retro_works_in_its_folder_even_with_worktrees() {
        // Plans inside a git repo (a dotfiles repo, say) with worktrees on.
        let dir = std::env::temp_dir().join(format!("drovr-retro-wt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &str| {
            std::process::Command::new("sh")
                .args([
                    "-c",
                    &format!("git -c user.name=t -c user.email=t@t {args}"),
                ])
                .current_dir(&dir)
                .status()
                .unwrap()
        };
        git("init -q");
        git("commit -q --allow-empty -m x");
        let mut cfg = crate::config::Config::default();
        cfg.workflow.enabled = true;
        cfg.defaults.worktrees = true;
        cfg.claude.command = "true".into();
        cfg.reports.dir = dir.join("plans").display().to_string();
        let engine = Engine::with(
            crate::store::Store::open(&dir.join("t.db")).unwrap(),
            cfg,
            "drovr".into(),
        );
        engine
            .store
            .add_group("g", "", "SRE-1", "/tmp", "", false)
            .unwrap();
        ledger::append(&engine.cfg, "g", "SRE-1", &json!({ "kind": "status" })).unwrap();

        let a = engine.start_retro(&["SRE-1".into()], "").unwrap();
        let me = engine.agent(&a.name).unwrap();
        assert!(me.cwd.starts_with(&engine.cfg.reports.dir), "{}", me.cwd);
        let good = json!({ "proposals": [
            { "kind": "model", "title": "Triage on haiku", "evidence": ["SRE-1: 0 sent back"], "change": { "config": { "key": "stages.models.triage", "value": "claude-haiku-5-5" } } }
        ] });
        assert_eq!(engine.submit_proposals(&me, &good).unwrap()["saved"], 1);
        engine
            .decide_proposal(&engine.retros()[0].dir, "p1", false)
            .unwrap();
        // The next retro is told what you decided. (Retros' folders are by
        // the second, and agents' names by the minute.)
        std::thread::sleep(std::time::Duration::from_millis(1100));
        engine.store.remove_agent(&a.name).unwrap();
        let next = engine.start_retro(&["SRE-1".into()], "").unwrap();
        assert!(
            next.task.contains("dismissed: model \"Triage on haiku\""),
            "{}",
            next.task
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_retro_hears_what_you_decided_before() {
        let p = |kind: &str, title: &str, status: &str, change: Value| Proposal {
            kind: kind.into(),
            title: title.into(),
            status: status.into(),
            change,
            ..Proposal::default()
        };
        let older = Retro {
            tickets: vec!["SRE-1".into(), "SRE-2".into()],
            started: 0.0,
            proposals: vec![
                p(
                    "model",
                    "Triage on haiku",
                    "dismissed",
                    json!({ "config": { "key": "stages.models.triage", "value": "claude-haiku-5-5" } }),
                ),
                p(
                    "process",
                    "Pair research with blueprint",
                    "approved",
                    json!({}),
                ),
            ],
            ..Retro::default()
        };
        let newer = Retro {
            tickets: vec!["SRE-3".into()],
            started: 86_400.0,
            proposals: vec![p(
                "wake_rule",
                "Ask on CI failures",
                "pending",
                json!({ "config": { "key": "watch.rules.ci_failed", "value": "ask" } }),
            )],
            ..Retro::default()
        };
        assert_eq!(
            earlier_decisions(&[newer, older]),
            [
                r#"- 1970-01-02 (SRE-3), not decided yet: wake_rule "Ask on CI failures": watch.rules.ci_failed = "ask""#,
                r#"- 1970-01-01 (SRE-1, SRE-2), dismissed: model "Triage on haiku": stages.models.triage = "claude-haiku-5-5""#,
                r#"- 1970-01-01 (SRE-1, SRE-2), approved: process "Pair research with blueprint""#,
            ]
            .join("\n")
        );
        assert_eq!(earlier_decisions(&[]), "none");
    }

    #[test]
    fn takes_proposals_and_your_decisions() {
        let dir = std::env::temp_dir().join(format!("drovr-retro-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.workflow.enabled = true;
        cfg.reports.dir = dir.join("plans").display().to_string();
        let engine = Engine::with(
            crate::store::Store::open(&dir.join("t.db")).unwrap(),
            cfg,
            "drovr".into(),
        );
        engine
            .store
            .add_group("g", "", "SRE-1", "/tmp", "", false)
            .unwrap();
        ledger::append(&engine.cfg, "g", "SRE-1", &json!({ "kind": "status" })).unwrap();
        // A retro's folder, as start_retro leaves it.
        let rdir = retros_dir(&engine.cfg).join("20261029-0300");
        std::fs::create_dir_all(&rdir).unwrap();
        let meta = Retro {
            tickets: vec!["SRE-1".into()],
            started: 1.0,
            agent: "retro-x".into(),
            ..Retro::default()
        };
        std::fs::write(
            rdir.join("retro.json"),
            serde_json::to_string(&meta).unwrap(),
        )
        .unwrap();
        let me = Agent {
            name: "retro-x".into(),
            stage: "retro".into(),
            cwd: rdir.display().to_string(),
            ..Agent::default()
        };

        // Proposals are checked before they're kept.
        let bad = json!({ "proposals": [{ "kind": "model", "title": "t", "evidence": ["e"], "change": { "config": { "key": "claude.command", "value": "x" } } }] });
        assert!(engine.submit_proposals(&me, &bad).is_err());
        let other = Agent {
            stage: "build".into(),
            ..me.clone()
        };
        assert!(engine
            .submit_proposals(&other, &json!({ "proposals": [] }))
            .is_err());
        let good = json!({ "proposals": [
            { "kind": "model", "title": "Triage on haiku", "why": "No rework at half the cost", "evidence": ["SRE-1: 0 sent back"], "change": { "config": { "key": "stages.models.triage", "value": "claude-haiku-5-5" } } },
            { "kind": "process", "title": "Pair research with blueprint", "why": "Checked config keys, watch.rules, skills and the MCP tools; none sets who researches.", "evidence": ["SRE-1: blueprint redid research"], "change": {} }
        ] });
        assert_eq!(engine.submit_proposals(&me, &good).unwrap()["saved"], 2);

        let r = engine.retros();
        assert_eq!(r.len(), 1);
        assert_eq!(
            (
                r[0].proposals[0].id.as_str(),
                r[0].proposals[0].status.as_str()
            ),
            ("p1", "pending")
        );
        // A change you make yourself; then a dismissal.
        let done = engine.decide_proposal(&r[0].dir, "p2", true).unwrap();
        assert!(done.contains("yours to carry out"));
        engine.decide_proposal(&r[0].dir, "p1", false).unwrap();
        assert!(engine.decide_proposal(&r[0].dir, "p1", true).is_err());
        let r = engine.retros();
        let st: Vec<&str> = r[0].proposals.iter().map(|p| p.status.as_str()).collect();
        assert_eq!(st, ["dismissed", "approved"]);
        assert!(engine
            .decide_proposal(dir.to_str().unwrap(), "p1", true)
            .is_err());
        let kinds: Vec<String> = ledger::timeline(&engine.cfg, "SRE-1")
            .iter()
            .map(|e| e["kind"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(
            kinds,
            [
                "status",
                "retro_proposals",
                "proposal_approved",
                "proposal_dismissed"
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn records_on_tickets_with_no_live_agents() {
        let cases: [(&str, &[&str], &str, &[&str]); 5] = [
            ("in a group's folder", &["g"], "", &["g"]),
            ("in the plans folder", &[""], "", &[""]),
            ("in the one used last", &["old", "new"], "", &["new"]),
            ("nobody picked it up", &[], "", &[]),
            ("a live group's comes first", &["old"], "live", &["live"]),
        ];
        for (i, (name, existing, live, expected)) in cases.into_iter().enumerate() {
            let dir =
                std::env::temp_dir().join(format!("drovr-no-live-{}-{i}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let mut cfg = crate::config::Config::default();
            cfg.workflow.enabled = true;
            cfg.reports.dir = dir.join("plans").display().to_string();
            let engine = Engine::with(
                crate::store::Store::open(&dir.join("t.db")).unwrap(),
                cfg,
                "drovr".into(),
            );
            for (age, folder) in existing.iter().rev().enumerate() {
                ledger::append(&engine.cfg, folder, "SRE-1", &json!({ "kind": "run_end" }))
                    .unwrap();
                let file = ledger::dir(&engine.cfg, folder, "SRE-1").join(ledger::FILE);
                let when = std::time::SystemTime::now()
                    - std::time::Duration::from_secs(60 * (age as u64 + 1));
                std::fs::File::options()
                    .append(true)
                    .open(file)
                    .unwrap()
                    .set_modified(when)
                    .unwrap();
            }
            if !live.is_empty() {
                engine
                    .store
                    .add_group(live, "", "SRE-1", "/tmp", "", false)
                    .unwrap();
            }
            engine.record_ticket("sre-1", "retro_started", json!({}));
            let mut got: Vec<String> = ledger::list(&engine.cfg)
                .into_iter()
                .filter(|r| r.last_retro > 0.0)
                .map(|r| r.folder)
                .collect();
            got.sort();
            assert_eq!(got, expected, "{name}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn works_out_the_evidence() {
        let dir = std::env::temp_dir().join(format!("drovr-evidence-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut cfg = crate::config::Config::default();
        cfg.reports.dir = dir.display().to_string();
        let add = |e: Value| ledger::append(&cfg, "g", "SRE-1", &e).unwrap();
        add(json!({ "kind": "agent_started", "agent": "g-triage", "stage": "triage" }));
        add(json!({ "kind": "run_start", "agent": "g-triage", "run": 1, "model": "" }));
        add(
            json!({ "kind": "run_end", "agent": "g-triage", "run": 1, "cost_usd": 0.5, "models": ["claude-sonnet-5-5"], "tokens": { "input": 10, "output": 20 } }),
        );
        add(json!({ "kind": "handoff_sent_back", "agent": "g-triage" }));
        add(
            json!({ "kind": "asked", "agent": "g-triage", "type": "handoff", "item": 3, "payload": { "next_model": "" } }),
        );
        add(json!({ "kind": "handoff_approved", "agent": "g-triage", "model": "claude-opus-5-5" }));
        add(
            json!({ "kind": "answered", "agent": "g-triage", "type": "jira", "status": "dismissed", "waited_s": 40 }),
        );
        add(json!({ "kind": "pr_status", "changes": { "ci": ["pending", "failure"] } }));
        let own = |e: Value| ledger::append(&cfg, "g", "SELF-1", &e).unwrap();
        own(
            json!({ "kind": "agent_started", "agent": "self-b", "stage": crate::self_improve::STAGE }),
        );
        own(json!({ "kind": "run_start", "agent": "self-b", "run": 1, "model": "" }));
        own(
            json!({ "kind": "run_end", "agent": "self-b", "run": 1, "cost_usd": 9.0, "models": ["claude-opus-5-5"] }),
        );
        let e = evidence(&cfg, &["SRE-1".into()], &BTreeMap::new());
        assert!(!e.to_string().contains(crate::self_improve::STAGE), "{e}");
        let t = &e["tickets"]["SRE-1"];
        assert_eq!(
            (
                t["runs"].as_i64(),
                t["rework_handoffs_sent_back"].as_i64(),
                t["dismissed"].as_i64()
            ),
            (Some(1), Some(1), Some(1))
        );
        assert_eq!(
            (
                t["rework_ci_failures"].as_i64(),
                t["overrides_model"].as_i64(),
                t["cost_usd"].as_f64()
            ),
            (Some(1), Some(1), Some(0.5))
        );
        assert_eq!(
            e["by_stage_and_model"][0],
            json!({ "stage": "triage", "harness": "", "model": "claude-sonnet-5-5", "started_as": [], "runs": 1, "cost_usd": 0.5, "tokens_in": 10, "tokens_out": 20, "cache_read": 0 })
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn evidence_costs_each_model_under_one_name() {
        let dir = std::env::temp_dir().join(format!("drovr-ev-models-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut cfg = crate::config::Config::default();
        cfg.reports.dir = dir.display().to_string();
        let add = |e: Value| ledger::append(&cfg, "g", "SRE-1", &e).unwrap();
        let start = |run: i64, harness: &str, model: &str| {
            add(
                json!({ "kind": "run_start", "agent": "b", "run": run, "harness": harness, "model": model }),
            )
        };
        let end = |run: i64, cost: f64, models: Value, costs: Value| {
            add(
                json!({ "kind": "run_end", "agent": "b", "run": run, "cost_usd": cost, "models": models, "model_costs": costs }),
            )
        };
        add(json!({ "kind": "agent_started", "agent": "b", "stage": "build" }));
        // Split by model; what's left over is the main model's.
        start(1, "claude", "sonnet");
        end(
            1,
            3.0,
            json!(["claude-opus-5-5", "claude-sonnet-5-5"]),
            json!({ "claude-opus-5-5": 1.0, "claude-sonnet-5-5": 1.5 }),
        );
        // Recorded before costs were split: the model it was started on.
        start(2, "claude", "sonnet");
        end(
            2,
            2.0,
            json!(["claude-opus-5-5", "claude-sonnet-5-5"]),
            Value::Null,
        );
        // OpenCode reports no model. Its gateway's name is the same model.
        start(3, "opencode", "gw/anthropic/claude-sonnet-5.5");
        end(3, 4.0, Value::Null, Value::Null);
        // No model chosen: the one that cost the most.
        start(4, "claude", "");
        end(
            4,
            1.25,
            json!(["claude-haiku-5-5", "claude-opus-5-5"]),
            json!({ "claude-haiku-5-5": 0.25, "claude-opus-5-5": 1.0 }),
        );
        let e = evidence(&cfg, &["SRE-1".into()], &BTreeMap::new());
        let rows: Vec<Value> = e["by_stage_and_model"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                json!([
                    r["harness"],
                    r["model"],
                    r["runs"],
                    r["cost_usd"],
                    r["started_as"]
                ])
            })
            .collect();
        assert_eq!(
            rows,
            [
                json!(["claude", "claude-haiku-5-5", 0, 0.25, []]),
                json!(["claude", "claude-opus-5-5", 1, 2.0, []]),
                json!(["claude", "claude-sonnet-5-5", 2, 4.0, ["sonnet"]]),
                json!([
                    "opencode",
                    "claude-sonnet-5-5",
                    1,
                    4.0,
                    ["gw/anthropic/claude-sonnet-5.5"]
                ]),
            ]
        );
        assert_eq!(e["tickets"]["SRE-1"]["cost_usd"], 10.25);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn picker(case: &str) -> (Engine, PathBuf) {
        let dir = std::env::temp_dir().join(format!("drovr-picker-{}-{case}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.workflow.enabled = true;
        cfg.reports.dir = dir.join("plans").display().to_string();
        let store = crate::store::Store::open(&dir.join("t.db")).unwrap();
        (Engine::with(store, cfg, "drovr".into()), dir)
    }

    fn record(e: &Engine, folder: &str, ticket: &str, events: &[Value]) {
        let d = ledger::dir(&e.cfg, folder, ticket);
        std::fs::create_dir_all(&d).unwrap();
        let text: String = events.iter().map(|v| format!("{v}\n")).collect();
        std::fs::write(d.join(ledger::FILE), text).unwrap();
    }

    fn retro(e: &Engine, name: &str, ticket: &str, started: f64, proposals: Option<&[&str]>) {
        let d = retros_dir(&e.cfg).join(name);
        std::fs::create_dir_all(&d).unwrap();
        let meta = Retro {
            tickets: vec![ticket.into()],
            started,
            agent: format!("retro-{name}"),
            ..Retro::default()
        };
        std::fs::write(d.join("retro.json"), serde_json::to_string(&meta).unwrap()).unwrap();
        let Some(statuses) = proposals else { return };
        let list: Vec<Proposal> = statuses
            .iter()
            .enumerate()
            .map(|(i, s)| Proposal {
                id: format!("p{i}"),
                status: s.to_string(),
                ..Proposal::default()
            })
            .collect();
        std::fs::write(
            d.join("proposals.json"),
            serde_json::to_string(&list).unwrap(),
        )
        .unwrap();
    }

    fn list_of(e: &Engine) -> String {
        e.retro_tickets().unwrap()[0].list.clone()
    }

    #[test]
    fn sorts_tickets_by_what_a_retro_has_read() {
        let run = |ts: f64| json!({ "ts": ts, "kind": "run_end" });
        let retro_at = |ts: f64| json!({ "ts": ts, "kind": "retro_started" });
        let ev = |ts: f64, kind: &str| json!({ "ts": ts, "kind": kind });
        for (case, events, want) in [
            ("never", vec![run(1.0)], "not_covered"),
            ("nothing since", vec![run(1.0), retro_at(2.0)], "covered"),
            (
                "a run since",
                vec![run(1.0), retro_at(2.0), run(3.0)],
                "new_work",
            ),
            (
                "a PR since",
                vec![run(1.0), retro_at(2.0), ev(3.0, "pr_merged")],
                "new_work",
            ),
            (
                "only Jira since",
                vec![
                    run(1.0),
                    retro_at(2.0),
                    ev(3.0, "jira_status"),
                    ev(4.0, "sprint_left"),
                ],
                "covered",
            ),
            (
                "only cleanup since",
                vec![
                    run(1.0),
                    retro_at(2.0),
                    ev(3.0, "agent_removed"),
                    ev(4.0, "stopped"),
                ],
                "covered",
            ),
            (
                "an Inbox item dismissed since",
                vec![
                    run(1.0),
                    retro_at(2.0),
                    json!({ "ts": 3.0, "kind": "answered", "status": "dismissed" }),
                ],
                "covered",
            ),
            (
                "an Inbox item answered since",
                vec![
                    run(1.0),
                    retro_at(2.0),
                    json!({ "ts": 3.0, "kind": "answered", "status": "answered" }),
                ],
                "new_work",
            ),
        ] {
            let (e, dir) = picker(&format!("sort-{}", case.replace(' ', "-")));
            record(&e, "g", "SRE-1", &events);
            assert_eq!(list_of(&e), want, "{case}");
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn says_what_happened_since_the_last_retro() {
        let (e, dir) = picker("since");
        let run = |ts: f64, usd: f64| json!({ "ts": ts, "kind": "run_end", "cost_usd": usd });
        // Its record is in two folders, and the older retro only in retro.json.
        record(
            &e,
            "g",
            "SRE-1",
            &[
                run(1.0, 4.0),
                json!({ "ts": 20.0, "kind": "retro_started" }),
            ],
        );
        record(
            &e,
            "h",
            "SRE-1",
            &[run(30.0, 1.5), json!({ "ts": 31.0, "kind": "pr_merged" })],
        );
        retro(&e, "a", "SRE-1", 10.0, None);
        assert_eq!(
            e.retro_tickets().unwrap(),
            [RetroTicket {
                ticket: "SRE-1".into(),
                list: "new_work".into(),
                retros: vec![10.0, 20.0],
                last_work: 31.0,
                runs: 1,
                cost: 1.5,
                merged: 1,
            }]
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_retros_event_and_folder_are_one_retro() {
        let (e, dir) = picker("same");
        record(
            &e,
            "g",
            "SRE-1",
            &[
                json!({ "ts": 1.0, "kind": "run_end" }),
                json!({ "ts": 20.4, "kind": "retro_started", "dir": retros_dir(&e.cfg).join("a") }),
            ],
        );
        retro(&e, "a", "SRE-1", 20.0, None);
        assert_eq!(e.retro_tickets().unwrap()[0].retros.len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn decided_tickets_are_hidden_until_new_work() {
        for (case, proposals, auto, work, want) in [
            (
                "decided",
                Some(&["approved", "dismissed"][..]),
                true,
                1.0,
                "hidden",
            ),
            ("nothing proposed", Some(&[][..]), true, 1.0, "hidden"),
            (
                "one left",
                Some(&["approved", "pending"][..]),
                true,
                1.0,
                "covered",
            ),
            ("not submitted, agent gone", None, true, 1.0, "hidden"),
            ("turned off", Some(&["approved"][..]), false, 1.0, "covered"),
            ("new work", Some(&["approved"][..]), true, 9.0, "new_work"),
        ] {
            let (mut e, dir) = picker(&format!("auto-{}", case.replace([' ', ','], "-")));
            e.cfg.retro.hide_decided = auto;
            record(
                &e,
                "g",
                "SRE-1",
                &[json!({ "ts": work, "kind": "run_end" })],
            );
            retro(&e, "a", "SRE-1", 5.0, proposals);
            assert_eq!(list_of(&e), want, "{case}");
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn a_retro_still_looking_isnt_decided() {
        let (e, dir) = picker("looking");
        record(&e, "g", "SRE-1", &[json!({ "ts": 1.0, "kind": "run_end" })]);
        retro(&e, "a", "SRE-1", 5.0, None);
        e.store
            .add_agent(&Agent {
                name: "retro-a".into(),
                ..Agent::default()
            })
            .unwrap();
        assert_eq!(list_of(&e), "covered");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn what_you_hid_stays_hidden_until_new_work() {
        let (e, dir) = picker("hide");
        let run = |ts: f64| json!({ "ts": ts, "kind": "run_end" });
        record(&e, "g", "SRE-1", &[run(1.0)]);
        e.store.set_retro_hidden("SRE-1", true).unwrap();
        assert_eq!(list_of(&e), "hidden");
        e.store.set_retro_hidden("SRE-1", false).unwrap();
        assert_eq!(list_of(&e), "not_covered");
        e.store.set_retro_hidden("SRE-1", true).unwrap();
        record(
            &e,
            "g",
            "SRE-1",
            &[run(1.0), run(crate::store::now() + 60.0)],
        );
        assert_eq!(list_of(&e), "not_covered");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn what_you_showed_stays_shown_once_decided() {
        let (e, dir) = picker("show");
        record(&e, "g", "SRE-1", &[json!({ "ts": 1.0, "kind": "run_end" })]);
        retro(&e, "a", "SRE-1", 5.0, Some(&["approved"]));
        assert_eq!(list_of(&e), "hidden");
        e.store.set_retro_hidden("SRE-1", false).unwrap();
        assert_eq!(list_of(&e), "covered");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn evidence_starts_from_the_last_retro() {
        let (e, dir) = picker("evidence-since");
        record(
            &e,
            "g",
            "SRE-1",
            &[
                json!({ "ts": 1.0, "kind": "agent_started", "agent": "b", "stage": "build" }),
                json!({ "ts": 2.0, "kind": "run_start", "agent": "b", "run": 1, "model": "m" }),
                json!({ "ts": 3.0, "kind": "run_end", "agent": "b", "run": 1, "cost_usd": 5.0 }),
                json!({ "ts": 4.0, "kind": "run_start", "agent": "b", "run": 2, "model": "m" }),
                json!({ "ts": 4.5, "kind": "handoff_sent_back", "agent": "b" }),
                json!({ "ts": 6.0, "kind": "run_end", "agent": "b", "run": 2, "cost_usd": 2.0 }),
            ],
        );
        let got = evidence(
            &e.cfg,
            &["SRE-1".into()],
            &[("SRE-1".to_string(), 5.0)].into(),
        );
        let t = &got["tickets"]["SRE-1"];
        assert_eq!(
            (
                t["runs"].as_i64(),
                t["cost_usd"].as_f64(),
                t["events"].as_i64()
            ),
            (Some(1), Some(2.0), Some(1))
        );
        assert!(t["rework_handoffs_sent_back"].is_null());
        assert_eq!(t["since"], "1970-01-01T00:00:05Z");
        let row = &got["by_stage_and_model"][0];
        assert_eq!(
            (
                row["stage"].as_str(),
                row["model"].as_str(),
                row["cost_usd"].as_f64()
            ),
            (Some("build"), Some("m"), Some(2.0))
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_retro_is_told_where_the_last_one_stopped() {
        let (e, dir) = picker("told");
        record(&e, "g", "SRE-1", &[json!({ "ts": 1.0, "kind": "run_end" })]);
        let r = &ledger::list(&e.cfg)[0];
        assert_eq!(folder_line(r, &BTreeMap::new()), format!("- {}", r.path));
        let line = folder_line(r, &[("SRE-1".to_string(), 5.0)].into());
        assert!(line.contains("up to 1970-01-01T00:00:05Z"), "{line}");
        let _ = std::fs::remove_dir_all(dir);
    }

    const STANDING: &str = "---\nname: standing\n---\nRules.\n\n## Always load\n\n- a\n- b\n";

    fn skills_fixture(case: &str, source_dir: &str) -> (PathBuf, Engine) {
        let dir =
            std::env::temp_dir().join(format!("drovr-proposal-{}-{case}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let skills = dir.join("skills");
        for (name, body) in [
            ("a", "---\nname: a\ndescription: Alpha things\n---\nA\n"),
            ("b", "---\nname: b\ndescription: Beta things\n---\nB\n"),
            ("c", "---\nname: c\ndescription: Gamma things\n---\nC\n"),
            ("standing", STANDING),
        ] {
            std::fs::create_dir_all(skills.join(name)).unwrap();
            std::fs::write(skills.join(name).join("SKILL.md"), body).unwrap();
        }
        let mut cfg = crate::config::Config::default();
        cfg.workflow.enabled = true;
        cfg.reports.dir = dir.join("plans").display().to_string();
        cfg.retro.skills_dir = skills.display().to_string();
        cfg.defaults.instructions = vec![skills.join("standing/SKILL.md").display().to_string()];
        cfg.self_improve.source_dir = source_dir.into();
        let store = crate::store::Store::open(&dir.join("t.db")).unwrap();
        (dir, Engine::with(store, cfg, "drovr".into()))
    }

    fn prop(kind: &str, why: &str, change: Value) -> Proposal {
        Proposal {
            kind: kind.into(),
            title: "t".into(),
            why: why.into(),
            evidence: vec!["e".into()],
            change,
            ..Proposal::default()
        }
    }

    #[test]
    fn check_proposal_rules() {
        let standing =
            |content: &str| json!({ "skill": { "name": "standing", "content": content } });
        let link = |skill: &str, from: &str| json!({ "link": { "skill": skill, "from": from } });
        let code = |title: &str, spec: &str| json!({ "code": { "title": title, "spec": spec } });
        let long = "Checked config keys, watch.rules, skills and MCP tools; none does it.";
        let (dir, e) = skills_fixture("rules", "");
        let from = e.cfg.defaults.instructions[0].clone();
        let (dir2, with_src) = skills_fixture("rules-src", "/src/drovr");
        let rows: Vec<(&str, &Engine, Proposal, Option<&str>)> = vec![
            (
                "short why",
                &e,
                prop("process", "too short", json!({})),
                Some("say what you checked"),
            ),
            ("long why", &e, prop("process", long, json!({})), None),
            (
                "standing edit keeps links",
                &e,
                prop(
                    "skill_edit",
                    "",
                    standing("New text.\n\n## Always load\n* a\n\n* b\n"),
                ),
                None,
            ),
            (
                "standing edit drops a link",
                &e,
                prop(
                    "skill_edit",
                    "",
                    standing("Rules.\n\n## Always load\n\n- a\n"),
                ),
                Some("skill_link"),
            ),
            (
                "standing edit drops the section",
                &e,
                prop("skill_edit", "", standing("Rules.\n")),
                Some("skill_link"),
            ),
            (
                "standing edit reorders",
                &e,
                prop(
                    "skill_edit",
                    "",
                    standing("Rules.\n\n## Always load\n\n- b\n- a\n"),
                ),
                Some("skill_link"),
            ),
            (
                "scoped edit adds a section",
                &e,
                prop(
                    "skill_edit",
                    "",
                    json!({ "skill": { "name": "a", "content": "A\n## Always load\n- b\n" } }),
                ),
                Some("Always load"),
            ),
            (
                "new skill with a section",
                &e,
                prop(
                    "new_skill",
                    "",
                    json!({ "skill": { "name": "d", "content": "D\n## Always load\n- a\n" } }),
                ),
                Some("Always load"),
            ),
            (
                "link from elsewhere",
                &e,
                prop("skill_link", "", link("c", "/nope/SKILL.md")),
                Some("defaults.instructions"),
            ),
            (
                "link to a missing skill",
                &e,
                prop("skill_link", "", link("zzz", &from)),
                Some("zzz"),
            ),
            (
                "link ok",
                &e,
                prop("skill_link", "", link("c", &from)),
                None,
            ),
            (
                "unlink ok",
                &e,
                prop("skill_unlink", "", link("a", &from)),
                None,
            ),
            (
                "code without source_dir",
                &e,
                prop("drovr_change", "", code("feat: x", "do it")),
                Some("self_improve.source_dir"),
            ),
            (
                "code with empty spec",
                &with_src,
                prop("drovr_change", "", code("feat: x", " ")),
                Some("spec"),
            ),
            (
                "code ok",
                &with_src,
                prop("drovr_change", "", code("feat: x", "do it")),
                None,
            ),
            (
                "code scoped title ok",
                &with_src,
                prop("drovr_change", "", code("fix(retro)!: x", "do it")),
                None,
            ),
            (
                "process with a link",
                &e,
                prop("process", long, link("c", "/etc/hosts")),
                Some("wrong shape"),
            ),
            (
                "skill_link with a skill too",
                &e,
                prop(
                    "skill_link",
                    "",
                    json!({ "link": { "skill": "c", "from": from }, "skill": { "name": "standing", "content": "x" } }),
                ),
                Some("wrong shape"),
            ),
            (
                "process with a skill",
                &e,
                prop("process", long, standing("Rules.\n")),
                Some("wrong shape"),
            ),
            (
                "model with code",
                &with_src,
                prop("model", "", code("feat: x", "do it")),
                Some("wrong shape"),
            ),
            (
                "code bad title",
                &with_src,
                prop("drovr_change", "", code("Add a thing", "do it")),
                Some("Conventional"),
            ),
        ];
        for (case, engine, p, want) in rows {
            let got = check_proposal(&engine.cfg, &p);
            match want {
                None => assert!(got.is_ok(), "{case}: {got:?}"),
                Some(text) => {
                    let err = got.expect_err(case).to_string();
                    assert!(err.contains(text), "{case}: {err}");
                }
            }
        }
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_dir_all(dir2);
    }

    #[test]
    fn approving_a_link_edits_the_standing_file() {
        let (dir, e) = skills_fixture("apply-link", "");
        let from = e.cfg.defaults.instructions[0].clone();
        let rdir = retros_dir(&e.cfg).join("20261129-0300");
        std::fs::create_dir_all(&rdir).unwrap();
        let meta = Retro {
            tickets: vec!["SRE-1".into()],
            ..Retro::default()
        };
        std::fs::write(
            rdir.join("retro.json"),
            serde_json::to_string(&meta).unwrap(),
        )
        .unwrap();
        let mk = |id: &str, kind: &str, skill: &str| Proposal {
            id: id.into(),
            kind: kind.into(),
            title: "t".into(),
            status: "pending".into(),
            change: json!({ "link": { "skill": skill, "from": from } }),
            ..Proposal::default()
        };
        let list = [mk("p1", "skill_link", "c"), mk("p2", "skill_unlink", "a")];
        std::fs::write(
            rdir.join("proposals.json"),
            serde_json::to_string(&list).unwrap(),
        )
        .unwrap();
        let r = e
            .decide_proposal(&rdir.display().to_string(), "p1", true)
            .unwrap();
        assert!(r.contains(&from), "{r}");
        let text = std::fs::read_to_string(&from).unwrap();
        assert_eq!(crate::skills::links(&text), ["a", "b", "c"]);
        let r = e
            .decide_proposal(&rdir.display().to_string(), "p2", true)
            .unwrap();
        assert!(r.contains(&from), "{r}");
        let text = std::fs::read_to_string(&from).unwrap();
        assert_eq!(crate::skills::links(&text), ["b", "c"]);
        let mut backups: Vec<String> = std::fs::read_dir(PathBuf::from(&from).parent().unwrap())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.starts_with("SKILL.md.before-retro-"))
            .collect();
        backups.sort();
        assert_eq!(backups.len(), 2, "{backups:?}");
        let old =
            std::fs::read_to_string(PathBuf::from(&from).with_file_name(&backups[0])).unwrap();
        assert!(old.contains("- a") && old.contains("- b") && !old.contains("- c"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_retros_evidence_includes_quick_wins() {
        let (mut e, dir) = picker("qw-evidence");
        e.cfg.claude.command = "true".into();
        e.store
            .add_group("g", "", "QWR-1", "/tmp", "", false)
            .unwrap();
        ledger::append(&e.cfg, "g", "QWR-1", &json!({ "kind": "status" })).unwrap();
        let win = crate::quick_wins::Win {
            id: "qwr-win".into(),
            key: "qwr-key".into(),
            technology: "qwr-tech".into(),
            found_by: vec![crate::quick_wins::Finder {
                agent: "a".into(),
                ticket: "QWR-1".into(),
                ts: crate::store::now(),
            }],
            ..Default::default()
        };
        crate::quick_wins::save(&crate::quick_wins::dir(), &win).unwrap();
        let a = e.start_retro(&["QWR-1".into()], "").unwrap();
        let me = e.agent(&a.name).unwrap();
        let text = std::fs::read_to_string(Path::new(&me.cwd).join("evidence.json")).unwrap();
        let got: Value = serde_json::from_str(&text).unwrap();
        let ids: Vec<&str> = got["quick_wins"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|w| w["id"].as_str())
            .collect();
        assert_eq!(ids, ["qwr-win"]);
        assert_eq!(
            got["quick_wins_since_last_retro"]["qwr-tech"]["qwr-key"]["count"],
            1
        );
        let _ = std::fs::remove_dir_all(crate::quick_wins::dir().join("qwr-win"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_retro_prompt_asks_for_patterns() {
        let (mut e, dir) = picker("qw-prompt");
        e.cfg.claude.command = "true".into();
        e.store
            .add_group("g", "", "QWP-1", "/tmp", "", false)
            .unwrap();
        ledger::append(&e.cfg, "g", "QWP-1", &json!({ "kind": "status" })).unwrap();
        let task = e.start_retro(&["QWP-1".into()], "").unwrap().task;
        for want in [
            "Patterns:",
            "two or more wins",
            "quick_wins_since_last_retro",
            "don't suggest",
            "names the repo",
        ] {
            assert!(task.contains(want), "{want}\n{task}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_prompt_teaches_scoped_skills() {
        let task_for = |source_dir: &str, case: &str| {
            let (dir, mut e) = skills_fixture(case, source_dir);
            e.cfg.claude.command = "true".into();
            e.store
                .add_group("g", "", "SRE-1", "/tmp", "", false)
                .unwrap();
            ledger::append(&e.cfg, "g", "SRE-1", &json!({ "kind": "status" })).unwrap();
            let task = e.start_retro(&["SRE-1".into()], "").unwrap().task;
            let _ = std::fs::remove_dir_all(dir);
            task
        };
        let t = task_for("/src/drovr", "prompt-src");
        for want in [
            "Standing rules are only for",
            "- a: Alpha things (linked)",
            "- c: Gamma things (not linked)",
            "/ 60000",
            "drovr_change",
            "drovr's source (read only): /src/drovr",
            "which config keys, watch rules, MCP tools and prompts already exist",
            "skill_link",
            "skill_unlink",
        ] {
            assert!(t.contains(want), "{want}\n{t}");
        }
        assert!(!t.contains("The standing budget is tight"), "{t}");
        let t = task_for("", "prompt-nosrc");
        assert!(!t.contains("drovr's source"), "{t}");
        assert!(!t.contains("/src/drovr"), "{t}");
        assert!(!t.contains("propose drovr_change instead"), "{t}");
    }

    #[test]
    fn approving_rechecks_the_proposal() {
        let (dir, e) = skills_fixture("recheck", "");
        let from = e.cfg.defaults.instructions[0].clone();
        let rdir = retros_dir(&e.cfg).join("20261129-0300");
        std::fs::create_dir_all(&rdir).unwrap();
        let meta = Retro {
            tickets: vec!["SRE-1".into()],
            ..Retro::default()
        };
        std::fs::write(
            rdir.join("retro.json"),
            serde_json::to_string(&meta).unwrap(),
        )
        .unwrap();
        let mk = |id: &str, kind: &str, change: Value| Proposal {
            id: id.into(),
            kind: kind.into(),
            title: "t".into(),
            status: "pending".into(),
            change,
            ..Proposal::default()
        };
        let list = [
            mk(
                "p1",
                "skill_link",
                json!({ "link": { "skill": "c", "from": from } }),
            ),
            mk(
                "p2",
                "skill_edit",
                json!({ "skill": { "name": "standing", "content": STANDING } }),
            ),
        ];
        std::fs::write(
            rdir.join("proposals.json"),
            serde_json::to_string(&list).unwrap(),
        )
        .unwrap();
        let d = rdir.display().to_string();
        e.decide_proposal(&d, "p1", true).unwrap();
        let err = e.decide_proposal(&d, "p2", true).unwrap_err().to_string();
        assert!(err.contains("skill_link"), "{err}");
        let text = std::fs::read_to_string(&from).unwrap();
        assert_eq!(crate::skills::links(&text), ["a", "b", "c"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn decide_drovr_change_states() {
        use crate::self_improve::testing::*;
        use std::sync::Arc;
        let (src, _origin) = Tmp::with_origin();
        let scratch = Tmp::new();
        let Some(cfg) = builder_config(&src, &scratch) else {
            return;
        };
        let list = [
            code_proposal("p1", "fix: decide states"),
            code_proposal("p2", "fix: decide states missing"),
        ];
        let rdir = retro_with(&cfg, &list);
        let d = rdir.display().to_string();
        let db = scratch.0.join("t.db");
        let engine = |key: Option<&str>| {
            Engine::with(
                crate::store::Store::open(&db).unwrap(),
                cfg.clone(),
                "drovr".into(),
            )
            .with_keychain(Arc::new(FakeKeychain(key.map(String::from))))
        };
        let e = engine(Some("sk-ant-test"));
        let status = |id: &str| {
            proposals(&rdir)
                .into_iter()
                .find(|p| p.id == id)
                .unwrap()
                .status
        };

        let err = engine(None)
            .decide_proposal(&d, "p2", true)
            .unwrap_err()
            .to_string();
        assert!(err.contains("personal key"), "{err}");
        assert_eq!(status("p2"), "pending");
        let lock = |id: &str| rdir.join(format!(".deciding-{id}.lock"));
        assert!(!lock("p2").exists(), "a failed approval keeps its lock");

        // A second approval while the first is still going is refused.
        let path = lock("p1").display().to_string();
        let held = std::fs::File::create(lock("p1")).unwrap();
        {
            use std::os::fd::AsRawFd;
            assert_eq!(
                unsafe { libc::flock(held.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
                0
            );
        }
        for approve in [true, false] {
            let err = e
                .decide_proposal(&d, "p1", approve)
                .unwrap_err()
                .to_string();
            assert!(err.contains("already being approved"), "{err}");
            assert!(err.contains(&path), "{err}");
        }
        assert_eq!(status("p1"), "pending");
        assert!(lock("p1").exists(), "someone else's lock was removed");
        // Its process is gone, which drops the flock: the file left behind
        // is taken.
        drop(held);

        let started = e.decide_proposal(&d, "p1", true).unwrap();
        assert!(!lock("p1").exists(), "a finished approval keeps its lock");
        assert!(started.contains("self-decide-states"), "{started}");
        assert_eq!(states(&rdir), ["approved", "building"]);
        let builders = |e: &Engine| -> Vec<crate::store::Agent> {
            e.store
                .agents(None)
                .unwrap()
                .into_iter()
                .filter(|a| a.stage == crate::self_improve::STAGE)
                .collect()
        };
        assert_eq!(builders(&e).len(), 1);

        let err = e.decide_proposal(&d, "p1", true).unwrap_err().to_string();
        assert!(err.contains("already building"), "{err}");

        crate::self_improve::set_state(
            &e,
            &crate::self_improve::BuildMeta {
                retro_dir: d.clone(),
                proposal: "p1".into(),
                ..Default::default()
            },
            "failed",
            "the run stopped",
        )
        .unwrap();
        assert_eq!(status("p1"), "failed");
        e.decide_proposal(&d, "p1", true).unwrap();
        assert_eq!(status("p1"), "building");
        let mut branches: Vec<String> = builders(&e)
            .iter()
            .map(|a| run_git(Path::new(&a.cwd), &["branch", "--show-current"]))
            .collect();
        branches.sort();
        assert_eq!(branches.len(), 2);
        assert_eq!(branches[0], "fix/decide-states");
        assert!(
            branches[1].starts_with("fix/decide-states-"),
            "{branches:?}"
        );
        for a in builders(&e) {
            let _ = std::fs::remove_dir_all(&a.cwd);
            let _ = std::fs::remove_dir_all(e.agent_dir(&a.name));
            let _ = std::fs::remove_dir_all(crate::self_improve::cache_dir(&a.name));
        }
    }
}
