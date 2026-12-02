//! Stages, part of the ticket workflow: a group's lead spawns one agent per
//! stage (`stages.order`), each on its stage's model. A stage ends with a
//! handoff, a written summary the next stage starts from, and you approve
//! every one in the Inbox: approving stops the stage's agent and tells the
//! lead to start the next; sending it back returns it with your notes.
//!
//! Any agent checkpoints when its context passes its budget (`[context]`),
//! and the build stage also past `build_checkpoint_usd`: it writes down
//! where it is, and its next run starts a fresh session from the
//! checkpoint (and, on a ticket, the handoffs and decisions so far).

use crate::engine::{capitalize, truncate, Engine};
use crate::ledger;
use crate::store::{Agent, Item};
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const CHECKPOINTING: &str = "checkpointing";
pub(crate) const REHYDRATE: &str = "rehydrate";
const FRESH: &str = "fresh";
/// A herdr lead's or solo agent's checkpoint, waiting for you to restart it.
pub(crate) const RESTART_PENDING: &str = "restart-pending";
/// The current session started over the warning line; recorded once.
const STARTED_HIGH: &str = "context-started-high";
/// What an agent is asked to do when it's due a checkpoint.
pub(crate) const CHECKPOINT_ASK: &str = "Write a checkpoint now with the `checkpoint` tool: what's done, what's left, the state of your branch, PR and tests, decisions, and anything in flight. Then end your turn: drovr continues you in a fresh session that starts from it.";

impl Engine {
    /// Where an agent's ticket records are: its group's plans folder (or
    /// the plans folder itself) and its tickets, its own or else its group's.
    pub fn ticket_place(&self, agent: &Agent) -> (String, Vec<String>) {
        let g = match agent.group_name.as_str() {
            "" => None,
            g => self.store.group(g).ok().flatten(),
        };
        let mut keys = ledger::tickets_in(&agent.ticket);
        if keys.is_empty() {
            keys = g
                .as_ref()
                .map(|g| ledger::tickets_in(&g.ticket))
                .unwrap_or_default();
        }
        let folder = g.map(|g| g.plans_folder().to_string()).unwrap_or_default();
        (folder, keys)
    }

    /// A stage agent hands its stage off: drovr writes the handoff into the
    /// ticket's folder and asks you to approve it.
    pub fn handoff(&self, me: &Agent, a: &Value) -> Result<Value> {
        if me.stage.is_empty() {
            bail!("only a stage's agent hands off; you have no stage");
        }
        if me.stage == crate::config::REVIEW {
            bail!("a reviewer doesn't hand off: send your findings to your builder, and drovr stops you when its stage ends");
        }
        let text = |k: &str| a[k].as_str().unwrap_or("").trim().to_string();
        if text("summary").is_empty() || text("next_inputs").is_empty() {
            bail!("summary and next_inputs are required");
        }
        let (folder, keys) = self.ticket_place(me);
        let ticket = keys
            .first()
            .cloned()
            .ok_or_else(|| anyhow!("you have no ticket"))?;
        let next = self.cfg.stages.next(&me.stage).map(String::from);
        let doc = format!(
            "# {ticket} · {stage} handoff\n\nBy `{agent}`, {at}.\n\n## Summary\n{summary}\n\n## Outputs\n{outputs}\n\n## Decisions\n{decisions}\n\n## Open questions\n{questions}\n\n## Inputs for the next stage{next}\n{inputs}\n",
            stage = me.stage,
            agent = me.name,
            at = ledger::iso(crate::store::now()),
            summary = text("summary"),
            outputs = or_none(&text("outputs")),
            decisions = or_none(&text("decisions")),
            questions = or_none(&text("open_questions")),
            next = next.as_ref().map(|n| format!(" ({n})")).unwrap_or_default(),
            inputs = text("next_inputs"),
        );
        let dir = ledger::dir(&self.cfg, &folder, &ticket).join("handoffs");
        std::fs::create_dir_all(&dir)?;
        let n = std::fs::read_dir(&dir).map(|d| d.count()).unwrap_or(0) + 1;
        let file = dir.join(format!("{n:02}-{}.md", me.stage));
        std::fs::write(&file, ledger::redact(&doc))?;
        let lead = self.lead_of(&me.group_name).map(|l| l.name);
        self.record(
            &me.name,
            "handoff",
            json!({ "stage": me.stage, "next": next, "file": file, "summary": truncate(&text("summary"), 2000) }),
        );
        let title = match &next {
            Some(n) => format!("{ticket} · {} → {n}: approve the handoff?", me.stage),
            None => format!(
                "{ticket} · {}: approve, and the ticket's stages are done?",
                me.stage
            ),
        };
        let id = self.store.add_item(
            &me.name,
            "handoff",
            &title,
            &truncate(&doc, 12_000),
            &["Approve".into(), "Send back".into()],
            &json!({
                "ticket": ticket,
                "stage": me.stage,
                "next": next,
                "file": file,
                "lead": lead,
                "next_model": next.as_deref().map(|n| self.cfg.stages.model(n)).unwrap_or(""),
            }),
        )?;
        self.record_item(id);
        Ok(
            json!({ "handoff": file, "inbox": id, "note": format!("Waiting on {}'s approval. End your turn now; your stage is over once they approve.", self.cfg.your_name()) }),
        )
    }

    /// The group's lead, if it has one.
    pub fn lead_of(&self, group: &str) -> Option<Agent> {
        if group.is_empty() {
            return None;
        }
        self.store
            .agents(Some(group))
            .ok()?
            .into_iter()
            .find(|a| a.role == "orchestrator")
    }

    /// You approved a handoff (`answer` is "Approve", optionally with
    /// "model=<name>" for the next stage): the stage's agent stops, and the
    /// lead is told to start the next stage.
    pub(crate) fn approve_handoff(&self, item: &Item, answer: &str) -> Result<()> {
        let p = &item.payload;
        let stage = p["stage"].as_str().unwrap_or("");
        let file = p["file"].as_str().unwrap_or("");
        let model = crate::engine::picked_model(answer).or_else(|| {
            p["next_model"]
                .as_str()
                .filter(|m| !m.is_empty())
                .map(String::from)
        });
        let me = self.agent(&item.agent)?;
        let _ = self.stop(&me.name);
        self.stop_reviewer(&me.name);
        self.record(
            &me.name,
            "handoff_approved",
            json!({ "stage": stage, "next": p["next"], "model": model, "offered": p["next_model"], "by": "you" }),
        );
        let you = capitalize(&self.cfg.your_name());
        match p["next"].as_str() {
            Some(next) => {
                let text = format!(
                    "[drovr] {you} approved the {stage} handoff: {file}\n\nStart the {next} stage now: call spawn_worker with stage \"{next}\"{model}, and a task that starts from that handoff file (it should read it first). Add anything else it needs from the earlier stages.",
                    model = model.as_ref().map(|m| format!(", model \"{m}\"")).unwrap_or_default(),
                );
                match self.lead_of(&me.group_name) {
                    Some(lead) => {
                        self.prompt(&lead.name, &text)?;
                    }
                    // No lead: drovr starts the next stage itself.
                    None => {
                        self.start_agent(crate::engine::NewAgent {
                            name: format!("{}-{next}", me.name.trim_end_matches(&format!("-{stage}"))),
                            group: me.group_name.clone(),
                            role: me.role.clone(),
                            backend: me.backend.clone(),
                            harness: me.harness.clone(),
                            cwd: me.cwd.clone(),
                            ticket: me.ticket.clone(),
                            task: format!("You're the {next} stage. Start from the {stage} handoff: read {file} first."),
                            stage: next.into(),
                            model: model.unwrap_or_default(),
                            ..Default::default()
                        })?;
                    }
                }
            }
            None => {
                if self.cfg.stages.tidy_on_close {
                    for a in self.store.agents(Some(&me.group_name))? {
                        if !a.stage.is_empty() && a.run_state == "stopped" {
                            let _ = self.remove(&a.name);
                        }
                    }
                }
                if let Some(lead) = self.lead_of(&me.group_name) {
                    self.prompt(
                        &lead.name,
                        &format!("[drovr] {you} approved the last stage ({stage}): {file}\n\nThe ticket's stages are done. Wrap up with report_done."),
                    )?;
                }
            }
        }
        Ok(())
    }

    /// You sent a handoff back: the stage's agent gets your notes.
    pub(crate) fn send_back_handoff(&self, item: &Item, notes: &str) -> Result<()> {
        let stage = item.payload["stage"].as_str().unwrap_or("");
        self.record(
            &item.agent,
            "handoff_sent_back",
            json!({ "stage": stage, "notes": truncate(notes, 4000), "by": "you" }),
        );
        if stage == "build" {
            let now = crate::store::now();
            if let Err(e) = self.store.add_send_back(now, &item.agent) {
                eprintln!("drovr: couldn't log a handoff sent back: {e:#}");
            }
        }
        let notes = if notes.trim().is_empty() {
            "(no notes)"
        } else {
            notes
        };
        self.prompt(
            &item.agent,
            &format!(
                "[drovr] {} sent your {stage} handoff back:\n\n{notes}\n\nAddress it, then call handoff again.",
                capitalize(&self.cfg.your_name())
            ),
        )?;
        Ok(())
    }

    /// An agent writes down where it is; its next run starts fresh from it.
    /// A ticket's agents write into the ticket's folder; others into their
    /// group's plans folder (or the plans folder, solo).
    pub fn checkpoint(&self, me: &Agent, a: &Value) -> Result<Value> {
        let text = |k: &str| a[k].as_str().unwrap_or("").trim().to_string();
        if text("done").is_empty() || text("left").is_empty() {
            bail!("done and left are required");
        }
        let (folder, keys) = self.ticket_place(me);
        // A ticket's checkpoints are numbered together; elsewhere, per agent.
        let (dir, title, prefix, counted) = match keys.first() {
            Some(ticket) => {
                let stage = if me.stage.is_empty() {
                    "work"
                } else {
                    &me.stage
                };
                (
                    ledger::dir(&self.cfg, &folder, ticket).join("checkpoints"),
                    format!("{ticket} · {stage}"),
                    stage.to_string(),
                    String::new(),
                )
            }
            None => {
                let root = self.cfg.reports.path();
                let base = if folder.is_empty() {
                    root
                } else {
                    root.join(&folder)
                };
                (
                    base.join("checkpoints"),
                    me.name.clone(),
                    me.name.clone(),
                    format!("{}-", me.name),
                )
            }
        };
        std::fs::create_dir_all(&dir)?;
        let n = std::fs::read_dir(&dir)
            .map(|d| {
                d.flatten()
                    .filter(|e| e.file_name().to_string_lossy().starts_with(&counted))
                    .count()
            })
            .unwrap_or(0)
            + 1;
        let file = dir.join(format!("{prefix}-{n:02}.md"));
        let doc = format!(
            "# {title} checkpoint {n}\n\nBy `{}`, {}.\n\n## Done\n{}\n\n## Left\n{}\n\n## State (branch, PR, tests)\n{}\n\n## Decisions\n{}\n\n## Open\n{}\n",
            me.name,
            ledger::iso(crate::store::now()),
            text("done"),
            text("left"),
            or_none(&text("state")),
            or_none(&text("decisions")),
            or_none(&text("open")),
        );
        std::fs::write(&file, ledger::redact(&doc))?;
        let agent_dir = self.agent_dir(&me.name);
        let _ = std::fs::remove_file(agent_dir.join(CHECKPOINTING));
        std::fs::write(agent_dir.join(REHYDRATE), file.display().to_string())?;
        self.record(&me.name, "checkpoint", json!({ "file": file, "n": n }));
        Ok(
            json!({ "checkpoint": file, "note": "Saved. End your turn: drovr continues you in a fresh session that starts from it." }),
        )
    }

    /// After any agent's run: ask it for a checkpoint when its context is
    /// past its budget (or, for the build stage, its session past
    /// `build_checkpoint_usd`), or continue it fresh from one it wrote.
    /// True when it was prompted, so nothing else should wake it now.
    pub(crate) fn after_run(&self, agent: &Agent, end: &Value, log: &str) -> Result<bool> {
        let dir = self.agent_dir(&agent.name);
        if let Ok(path) = std::fs::read_to_string(dir.join(REHYDRATE)) {
            let _ = std::fs::remove_file(dir.join(REHYDRATE));
            // A herdr lead or solo agent may be the pane you're typing in:
            // it waits for you to restart it.
            if agent.backend == "herdr" && matches!(agent.role.as_str(), "orchestrator" | "solo") {
                std::fs::write(dir.join(RESTART_PENDING), path.trim())?;
                self.store.set_agent(
                    &agent.name,
                    "status",
                    "checkpoint saved: restart when ready",
                )?;
                self.record(
                    &agent.name,
                    "restart_pending",
                    json!({ "file": path.trim() }),
                );
                return Ok(true);
            }
            std::fs::write(dir.join(FRESH), "")?;
            let text = self.rehydration(agent, Path::new(path.trim()));
            self.record(&agent.name, "rehydrated", json!({ "from": path.trim() }));
            self.prompt(&agent.name, &text)?;
            return Ok(true);
        }
        // Finished agents and ones waiting for you to restart them are left
        // alone.
        if dir.join(RESTART_PENDING).exists() || agent.status.starts_with("done:") {
            return Ok(false);
        }
        // Already asked: wait for the run that answers it. If that run ended
        // without a checkpoint, ask again after the next one, so an ignored
        // ask never switches the checks off (and never loops run to run).
        if let Ok(asked) = std::fs::read_to_string(dir.join(CHECKPOINTING)) {
            let asked: i64 = asked.trim().parse().unwrap_or(0);
            if self.agent(&agent.name)?.runs < asked + 2 {
                return Ok(false);
            }
            let _ = std::fs::remove_file(dir.join(CHECKPOINTING));
        }
        let tokens = end["context_tokens"]
            .as_u64()
            .or_else(|| crate::harness::of(agent).context_tokens(log));
        let stored = self.agent(&agent.name)?;
        if let Some(t) = tokens.filter(|t| *t != stored.context_tokens.max(0) as u64) {
            self.note_context(&stored, t, None)?;
        }
        let a = self.agent(&agent.name)?;
        let tokens = tokens.unwrap_or(a.context_tokens.max(0) as u64);
        let budget = self.budget_of(&a);
        let baseline = a.context_baseline.max(0) as u64;
        // A session that started over the warning line (a big prompt, a big
        // checkpoint) is asked again only once it has grown a quarter of
        // its limit, so it can't loop and can't grow without bound.
        let rearm = match budget {
            Some(b) if baseline >= b.warn => {
                if !dir.join(STARTED_HIGH).exists() {
                    std::fs::write(dir.join(STARTED_HIGH), "")?;
                    self.record(
                        &agent.name,
                        "context_started_high",
                        json!({ "baseline": baseline, "warn": b.warn }),
                    );
                }
                baseline + b.limit / 4
            }
            _ => 0,
        };
        let cost = end["total_cost_usd"].as_f64().unwrap_or(0.0);
        let usd = self.cfg.stages.build_checkpoint_usd;
        let reason = if budget.is_some_and(|b| tokens >= b.limit && tokens >= rearm) {
            "tokens"
        } else if agent.stage == "build" && usd > 0.0 && cost >= usd {
            "usd"
        } else {
            return Ok(false);
        };
        let limit = budget.map(|b| b.limit);
        std::fs::write(dir.join(CHECKPOINTING), a.runs.to_string())?;
        self.record(
            &agent.name,
            "checkpoint_due",
            json!({
                "context_tokens": tokens,
                "context_window": budget.and_then(|b| b.window),
                "limit": limit,
                "warn": budget.map(|b| b.warn),
                "session_usd": cost,
                "limit_usd": usd,
                "reason": reason,
            }),
        );
        let why = match (reason, limit) {
            ("tokens", Some(limit)) => {
                format!("Your context is {tokens} tokens, past your limit of {limit}.")
            }
            _ => format!("Your session has cost ${cost:.2}, past the build stage's ${usd:.2}."),
        };
        self.prompt(&agent.name, &format!("[drovr] {why} {CHECKPOINT_ASK}"))?;
        Ok(true)
    }

    /// You ask an agent for a checkpoint now. A busy agent gets it as a
    /// message, like anything else you send it.
    pub fn request_checkpoint(&self, name: &str) -> Result<String> {
        let agent = self.agent(name)?;
        let dir = self.agent_dir(name);
        // Asking again is fine, so a request it didn't act on is never stuck;
        // once it has written one, there's nothing to ask.
        if dir.join(REHYDRATE).exists() || dir.join(RESTART_PENDING).exists() {
            bail!("{name} has already written its checkpoint; it continues fresh from it");
        }
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join(CHECKPOINTING), agent.runs.to_string())?;
        let window = self.known_window(&agent);
        let budget = self.budget_of(&agent);
        self.record(
            name,
            "checkpoint_due",
            json!({
                "context_tokens": agent.context_tokens,
                "context_window": window,
                "limit": budget.map(|b| b.limit),
                "warn": budget.map(|b| b.warn),
                "reason": "manual",
            }),
        );
        self.prompt(
            name,
            &format!(
                "[drovr] {} asked for a checkpoint. {CHECKPOINT_ASK}",
                self.cfg.your_name()
            ),
        )
    }

    /// Whether an agent's checkpoint is waiting for you to restart it.
    pub fn restart_pending(&self, name: &str) -> bool {
        self.agent_dir(name).join(RESTART_PENDING).exists()
    }

    /// Continue a herdr lead or solo agent in a fresh session from the
    /// checkpoint it wrote.
    pub fn restart_from_checkpoint(&self, name: &str) -> Result<String> {
        let dir = self.agent_dir(name);
        let path = std::fs::read_to_string(dir.join(RESTART_PENDING))
            .map_err(|_| anyhow!("{name} has no checkpoint waiting to restart from"))?;
        let _ = std::fs::remove_file(dir.join(RESTART_PENDING));
        let agent = self.agent(name)?;
        self.store.set_agent(name, "status", "")?;
        std::fs::write(dir.join(FRESH), "")?;
        let text = self.rehydration(&agent, Path::new(path.trim()));
        self.record(name, "rehydrated", json!({ "from": path.trim() }));
        self.prompt(name, &text)
    }

    /// A stage agent whose next run starts a fresh session (after a
    /// checkpoint): a new session ID, and no resumed-session marker.
    pub(crate) fn take_fresh(&self, agent: &Agent) -> Result<Option<Agent>> {
        let dir = self.agent_dir(&agent.name);
        if std::fs::remove_file(dir.join(FRESH)).is_err() {
            return Ok(None);
        }
        let _ = std::fs::remove_file(dir.join("resumed"));
        self.store.reset_context(&agent.name)?;
        let _ = std::fs::remove_file(dir.join(STARTED_HIGH));
        let _ = std::fs::remove_file(dir.join(crate::context::WARNED));
        let id = if crate::harness::of(agent).picks_session_id() {
            uuid::Uuid::new_v4().to_string()
        } else {
            String::new()
        };
        self.store.set_agent(&agent.name, "session_id", &id)?;
        Ok(Some(self.agent(&agent.name)?))
    }

    /// What a fresh build session starts from.
    pub(crate) fn rehydration(&self, agent: &Agent, checkpoint: &Path) -> String {
        let (folder, keys) = self.ticket_place(agent);
        let Some(ticket) = keys.first().cloned() else {
            return self.plain_rehydration(agent, checkpoint);
        };
        let dir = ledger::dir(&self.cfg, &folder, &ticket);
        let mut handoffs: Vec<PathBuf> = std::fs::read_dir(dir.join("handoffs"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .collect();
        handoffs.sort();
        let decisions: Vec<String> = ledger::read(&dir)
            .iter()
            .filter_map(|e| match e["kind"].as_str()? {
                "decision" => Some(format!(
                    "- {} → {}",
                    e["question"].as_str()?,
                    e["chosen"].as_str()?
                )),
                "answered" if e["type"] == "decision" => Some(format!(
                    "- {} → {} (answered by {})",
                    e["title"].as_str()?,
                    e["answer"].as_str()?,
                    self.cfg.your_name()
                )),
                _ => None,
            })
            .collect();
        let watch = crate::watch::load();
        let prs: Vec<String> = watch
            .prs
            .values()
            .filter(|p| p.tickets.contains(&ticket))
            .map(|p| {
                format!(
                    "- #{} {} ({}, checks {}, review {}): {}",
                    p.number,
                    p.title,
                    p.state,
                    p.ci,
                    if p.review.is_empty() {
                        "none"
                    } else {
                        &p.review
                    },
                    p.url
                )
            })
            .collect();
        let summary = watch
            .tickets
            .get(&ticket)
            .map(|t| format!(" ({}, {})", t.summary, t.status))
            .unwrap_or_default();
        let mut s = format!(
            "[drovr] You're continuing {ticket}{summary} as its {stage} stage, in a fresh session. Your last session was checkpointed. Read the files below before you carry on.\n\nYour checkpoint ({cp}):\n\n{body}\n",
            stage = agent.stage,
            cp = checkpoint.display(),
            body = std::fs::read_to_string(checkpoint).unwrap_or_default(),
        );
        if !handoffs.is_empty() {
            s += "\nThe handoffs so far (the blueprint is your spec):\n";
            for h in &handoffs {
                s += &format!("- {}\n", h.display());
            }
        }
        if !decisions.is_empty() {
            s += &format!("\nDecisions so far:\n{}\n", decisions.join("\n"));
        }
        if !prs.is_empty() {
            s += &format!("\nPull requests:\n{}\n", prs.join("\n"));
        }
        s
    }
}

impl Engine {
    /// What a fresh session starts from for an agent without a ticket: its
    /// checkpoint, its task, who it works with, and what's waiting for it.
    fn plain_rehydration(&self, agent: &Agent, checkpoint: &Path) -> String {
        let mut s = format!(
            "[drovr] You're continuing as `{}` in a fresh session. Your last session was checkpointed; carry on from it.\n\nYour checkpoint ({}):\n\n{}\n",
            agent.name,
            checkpoint.display(),
            std::fs::read_to_string(checkpoint).unwrap_or_default(),
        );
        if !agent.task.trim().is_empty() {
            s += &format!("\nYour task, as first given:\n\n{}\n", agent.task.trim());
        }
        if !agent.group_name.is_empty() {
            let lead = self
                .store
                .agents(Some(&agent.group_name))
                .unwrap_or_default()
                .into_iter()
                .find(|a| a.role == "orchestrator" && a.name != agent.name);
            s += &format!("\nYou're in group `{}`", agent.group_name);
            if let Some(lead) = lead {
                s += &format!(", led by `{}`", lead.name);
            }
            s += ".\n";
        }
        let unread = self
            .store
            .unread(&agent.name, &agent.group_name)
            .unwrap_or_default();
        if !unread.is_empty() {
            s += "\nMessages waiting for you:\n";
            for m in &unread {
                s += &format!("- From {}: {}\n", self.cfg.display_name(&m.sender), m.body);
            }
            if let Some(last) = unread.last() {
                let _ = self.store.mark_read(&agent.name, last.id);
            }
        }
        s
    }
}

fn or_none(s: &str) -> String {
    if s.is_empty() {
        "None.".into()
    } else {
        s.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::store::Store;

    /// An engine with a group on SRE-3229, its lead, and nothing that may
    /// start a run: every agent is "working", so prompts queue.
    fn setup(name: &str) -> (PathBuf, Engine, String) {
        setup_with(name, |_| {})
    }

    /// `setup`, with changes to its config.
    fn setup_with(name: &str, change: impl FnOnce(&mut Config)) -> (PathBuf, Engine, String) {
        let id = format!("{name}{}", std::process::id());
        let dir = std::env::temp_dir().join(format!("drovr-stages-{id}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = Config::default();
        cfg.workflow.enabled = true;
        cfg.defaults.auto_wake = false;
        cfg.orchestrator.auto_spawn = false;
        cfg.reports.dir = dir.join("plans").display().to_string();
        cfg.stages
            .models
            .insert("research".into(), "claude-haiku-5-5".into());
        change(&mut cfg);
        let engine = Engine::with(Store::open(&dir.join("t.db")).unwrap(), cfg, "drovr".into());
        engine
            .store
            .add_group("g", "", "SRE-3229", "/tmp", "", true)
            .unwrap();
        let lead = format!("lead-{id}");
        engine
            .store
            .add_agent(&Agent {
                name: lead.clone(),
                group_name: "g".into(),
                role: "orchestrator".into(),
                run_state: "working".into(),
                ..Agent::default()
            })
            .unwrap();
        (dir, engine, id)
    }

    /// A group with no ticket, and a worker in it; and a solo agent.
    fn ticketless(name: &str) -> (PathBuf, Engine, Agent, Agent) {
        let (dir, engine, id) = setup_with(name, |c| c.workflow.enabled = false);
        engine
            .store
            .add_group("plain", "", "", "/tmp", "", false)
            .unwrap();
        let worker = Agent {
            name: format!("w-{id}"),
            group_name: "plain".into(),
            role: "worker".into(),
            run_state: "working".into(),
            task: "migrate the billing jobs".into(),
            ..Agent::default()
        };
        let solo = Agent {
            name: format!("s-{id}"),
            role: "solo".into(),
            run_state: "working".into(),
            ..Agent::default()
        };
        engine.store.add_agent(&worker).unwrap();
        engine.store.add_agent(&solo).unwrap();
        (dir, engine, worker, solo)
    }

    #[test]
    fn an_agent_without_a_ticket_checkpoints_into_its_groups_plans() {
        let (dir, engine, worker, solo) = ticketless("cp-plain");
        let a = json!({ "done": "d", "left": "l", "open": "waiting on the lead" });
        let first = engine.checkpoint(&worker, &a).unwrap();
        let want = dir.join(format!("plans/plain/checkpoints/{}-01.md", worker.name));
        assert_eq!(first["checkpoint"], json!(want));
        let doc = std::fs::read_to_string(&want).unwrap();
        for part in ["## Done", "## Left", "## Open", "waiting on the lead"] {
            assert!(doc.contains(part), "{part}: {doc}");
        }
        engine.checkpoint(&worker, &a).unwrap();
        assert!(dir
            .join(format!("plans/plain/checkpoints/{}-02.md", worker.name))
            .exists());
        engine.checkpoint(&solo, &a).unwrap();
        assert!(dir
            .join(format!("plans/checkpoints/{}-01.md", solo.name))
            .exists());
    }

    #[test]
    fn an_agent_without_a_ticket_continues_from_its_checkpoint_task_and_messages() {
        let (_dir, engine, worker, _) = ticketless("cp-rehydrate");
        let out = engine
            .checkpoint(
                &worker,
                &json!({ "done": "half the jobs", "left": "the rest" }),
            )
            .unwrap();
        engine
            .store
            .send("lead", &worker.name, "also do cron", "plain")
            .unwrap();
        let text = engine.rehydration(&worker, Path::new(out["checkpoint"].as_str().unwrap()));
        for part in ["half the jobs", "migrate the billing jobs", "also do cron"] {
            assert!(text.contains(part), "{part}: {text}");
        }
        assert!(engine
            .store
            .unread(&worker.name, "plain")
            .unwrap()
            .is_empty());
    }

    fn kinds(engine: &Engine, kind: &str) -> Vec<Value> {
        ledger::timeline(&engine.cfg, "SRE-3229")
            .into_iter()
            .filter(|e| e["kind"] == kind)
            .collect()
    }

    /// A worker on the group's ticket, with no stage: how most workers run.
    fn plain_worker(engine: &Engine, id: &str) -> Agent {
        let w = Agent {
            name: format!("w-{id}"),
            group_name: "g".into(),
            role: "worker".into(),
            run_state: "working".into(),
            ..Agent::default()
        };
        engine.store.add_agent(&w).unwrap();
        w
    }

    #[test]
    fn a_worker_without_a_stage_is_asked_for_a_checkpoint_past_the_limit() {
        let (dir, engine, id) = setup("ctx-worker");
        let worker = plain_worker(&engine, &id);
        let end = |t: u64| json!({ "context_tokens": t });
        assert!(!engine.after_run(&worker, &end(100_000), "").unwrap());
        assert!(engine.after_run(&worker, &end(160_000), "").unwrap());
        let asked = engine.store.queued(&worker.name).unwrap();
        assert!(
            asked[0].body.contains("past your limit of 150000"),
            "{}",
            asked[0].body
        );
        let got = kinds(&engine, "checkpoint_due");
        assert_eq!(got.len(), 1);
        assert_eq!(got[0]["reason"], "tokens");
        assert_eq!(got[0]["limit"], 150_000);
        // Asked once until it writes one.
        assert!(!engine.after_run(&worker, &end(170_000), "").unwrap());
        cleanup(&dir, &engine);
    }

    #[test]
    fn a_stage_uses_its_own_budget() {
        let (dir, mut engine, id) = setup("ctx-stage");
        engine.cfg.context.stages.insert(
            "research".into(),
            crate::config::ContextOverride {
                limit_percent: Some(0),
                limit_tokens: Some(0),
                ..Default::default()
            },
        );
        engine.cfg.context.stages.insert(
            "build".into(),
            crate::config::ContextOverride {
                limit_tokens: Some(300_000),
                ..Default::default()
            },
        );
        let staged = |stage: &str| {
            let mut a = plain_worker(&engine, &format!("{id}-{stage}"));
            a.stage = stage.into();
            engine.store.set_agent(&a.name, "stage", stage).unwrap();
            a
        };
        let end = |t: u64| json!({ "context_tokens": t });
        // Off for research: never asked.
        let research = staged("research");
        assert!(!engine.after_run(&research, &end(900_000), "").unwrap());
        // Its own token limit for build.
        let build = staged("build");
        assert!(!engine.after_run(&build, &end(200_000), "").unwrap());
        assert!(engine.after_run(&build, &end(310_000), "").unwrap());
        // A stage with no entry gets the default.
        let blueprint = staged("blueprint");
        assert!(engine.after_run(&blueprint, &end(160_000), "").unwrap());
        // So does its system prompt.
        let prompt = |a: &Agent| crate::prompts::budget_prompt(a, engine.budget_of(a).as_ref());
        assert!(
            !prompt(&research).contains("token"),
            "{}",
            prompt(&research)
        );
        assert!(prompt(&build).contains("300000"), "{}", prompt(&build));
        cleanup(&dir, &engine);
    }

    #[test]
    fn no_limits_means_no_automatic_checkpoints() {
        let (_dir, mut engine, worker, _) = ticketless("ctx-off");
        engine.cfg.context.limit_percent = 0;
        engine.cfg.context.limit_tokens = 0;
        assert!(!engine
            .after_run(&worker, &json!({ "context_tokens": 900_000 }), "")
            .unwrap());
    }

    #[test]
    fn a_session_that_starts_big_is_asked_again_only_after_it_grows() {
        let (dir, engine, id) = setup("ctx-high");
        let worker = plain_worker(&engine, &id);
        // A fresh session whose first figure is over the warning line (120k).
        engine.store.reset_context(&worker.name).unwrap();
        engine
            .store
            .set_context(&worker.name, 130_000, None)
            .unwrap();
        let end = |t: u64| json!({ "context_tokens": t });
        assert!(!engine.after_run(&worker, &end(160_000), "").unwrap());
        assert!(!engine.after_run(&worker, &end(167_000), "").unwrap());
        assert!(engine.after_run(&worker, &end(170_000), "").unwrap());
        assert_eq!(kinds(&engine, "context_started_high").len(), 1);
        cleanup(&dir, &engine);
    }

    #[test]
    fn the_build_stage_still_checkpoints_on_cost_with_context_limits_off() {
        let (dir, mut engine, id) = setup("build-usd");
        engine.cfg.context.limit_percent = 0;
        engine.cfg.context.limit_tokens = 0;
        engine.cfg.stages.build_checkpoint_usd = 15.0;
        let build = stage_agent(&engine, &format!("build-{id}"), "build");
        let end = json!({ "context_tokens": 1000, "total_cost_usd": 16.0 });
        assert!(engine.after_run(&build, &end, "").unwrap());
        assert_eq!(kinds(&engine, "checkpoint_due")[0]["reason"], "usd");
        cleanup(&dir, &engine);
    }

    #[test]
    fn you_can_ask_any_agent_for_a_checkpoint_once_at_a_time() {
        let (dir, engine, id) = setup("cp-manual");
        let worker = plain_worker(&engine, &id);
        // It's working: the request waits for it like any message.
        engine.request_checkpoint(&worker.name).unwrap();
        let queued = engine.store.queued(&worker.name).unwrap();
        assert_eq!(queued.len(), 1);
        assert!(
            queued[0].body.contains("asked for a checkpoint"),
            "{}",
            queued[0].body
        );
        assert!(queued[0].body.contains("`checkpoint` tool"));
        assert_eq!(kinds(&engine, "checkpoint_due")[0]["reason"], "manual");
        // A request it didn't act on can be sent again: it's never stuck.
        engine.request_checkpoint(&worker.name).unwrap();
        assert_eq!(engine.store.queued(&worker.name).unwrap().len(), 2);
        // Not once it has written one and waits for you to restart it.
        std::fs::write(engine.agent_dir(&worker.name).join(RESTART_PENDING), "x").unwrap();
        assert!(engine.request_checkpoint(&worker.name).is_err());
        cleanup(&dir, &engine);
    }

    #[test]
    fn an_ignored_checkpoint_ask_is_repeated_after_another_run() {
        let (dir, engine, id) = setup("cp-ignored");
        let worker = plain_worker(&engine, &id);
        let end = |t: u64| json!({ "context_tokens": t });
        assert!(engine.after_run(&worker, &end(160_000), "").unwrap());
        // The run that answered the ask ended without a checkpoint.
        engine.store.set_agent(&worker.name, "runs", "1").unwrap();
        assert!(!engine.after_run(&worker, &end(165_000), "").unwrap());
        // A run later, it's asked again.
        engine.store.set_agent(&worker.name, "runs", "2").unwrap();
        assert!(engine.after_run(&worker, &end(170_000), "").unwrap());
        assert_eq!(kinds(&engine, "checkpoint_due").len(), 2);
        cleanup(&dir, &engine);
    }

    #[test]
    fn a_herdr_lead_waits_for_you_to_restart_it() {
        let (dir, engine, id) = setup("cp-lead");
        let lead = format!("lead-{id}");
        engine.store.set_agent(&lead, "backend", "herdr").unwrap();
        engine
            .store
            .set_agent(&lead, "session_id", "old-session")
            .unwrap();
        let me = engine.agent(&lead).unwrap();
        engine
            .checkpoint(
                &me,
                &json!({ "done": "planned the sprint", "left": "assign" }),
            )
            .unwrap();
        assert!(engine.after_run(&me, &json!({}), "").unwrap());
        assert!(engine.restart_pending(&lead));
        assert_eq!(kinds(&engine, "restart_pending").len(), 1);
        assert!(engine.store.queued(&lead).unwrap().is_empty());
        assert!(engine
            .agent(&lead)
            .unwrap()
            .status
            .contains("restart when ready"));
        // Its next run end doesn't restart it either.
        assert!(!engine.after_run(&me, &json!({}), "").unwrap());
        assert!(engine.store.queued(&lead).unwrap().is_empty());

        // Restarted by you (as headless here, so the prompt queues).
        engine
            .store
            .set_agent(&lead, "backend", "headless")
            .unwrap();
        engine.restart_from_checkpoint(&lead).unwrap();
        assert!(!engine.restart_pending(&lead));
        let queued = engine.store.queued(&lead).unwrap();
        assert!(queued[0].body.contains("planned the sprint"));
        let fresh = engine
            .take_fresh(&engine.agent(&lead).unwrap())
            .unwrap()
            .unwrap();
        assert_ne!(fresh.session_id, "old-session");
        assert!(engine.restart_from_checkpoint(&lead).is_err());
        cleanup(&dir, &engine);
    }

    /// `setup` for reviews, its agents' runs (and drovr's hook) `true`: they
    /// start and exit straight away.
    fn review_setup(name: &str, review: bool) -> (PathBuf, Engine, String) {
        let (dir, engine, id) = setup_with(name, |c| {
            c.stages.review = review;
            c.stages.review_skill = "~/.claude/skills/review/SKILL.md".into();
            c.stages
                .models
                .insert(crate::config::REVIEW.into(), "gpt-review".into());
            c.orchestrator.auto_spawn = true;
            c.orchestrator.max_workers = 2;
            c.defaults.worktrees = false;
            c.claude.command = "true".into();
        });
        let cfg = engine.cfg.clone();
        let engine = Engine::with(Store::open(&dir.join("t.db")).unwrap(), cfg, "true".into());
        (dir, engine, id)
    }

    #[test]
    fn each_build_agent_gets_a_reviewer_that_stops_with_it() {
        let (dir, engine, id) = review_setup("pair", true);
        let lead = format!("lead-{id}");
        let cwd = dir.display().to_string();
        let spawn = |name: &str, stage: &str| {
            engine.spawn_worker(&lead, name, "build the api", &cwd, stage, "")
        };
        let r = spawn("pair-api", "build").unwrap();
        let builder = engine.agent(r["spawned"].as_str().unwrap()).unwrap();
        let reviewer = engine
            .agent(&crate::config::reviewer_name(&builder.name))
            .unwrap();
        assert_eq!(reviewer.stage, crate::config::REVIEW);
        assert_eq!(reviewer.role, "worker");
        assert_eq!(reviewer.cwd, builder.cwd);
        assert_eq!(reviewer.harness, builder.harness);
        assert_eq!(reviewer.model, "gpt-review");
        assert!(reviewer.task.contains(&format!("`{}`", builder.name)));

        // What each is told.
        let system = |a: &Agent| {
            std::fs::read_to_string(engine.agent_dir(&a.name).join("system.md")).unwrap()
        };
        let b = system(&builder);
        assert!(
            b.contains(&format!("## Your reviewer: `{}`", reviewer.name)),
            "{b}"
        );
        let rv = system(&reviewer);
        assert!(rv.contains("## Your stage: review"), "{rv}");
        assert!(rv.contains(&format!("`{}`", builder.name)));
        assert!(rv.contains("~/.claude/skills/review/SKILL.md"));
        assert!(!rv.contains("call `handoff` with a summary"));

        // Reviewers don't count toward max_workers (2): a second builder
        // fits, a third doesn't.
        let web = engine
            .agent(
                spawn("pair-web", "build").unwrap()["spawned"]
                    .as_str()
                    .unwrap(),
            )
            .unwrap();
        let err = spawn("pair-db", "build").unwrap_err().to_string();
        assert!(err.contains("already has 2 workers"), "{err}");
        // Only drovr starts reviewers, and they don't hand off.
        let err = spawn("pair-rev", crate::config::REVIEW)
            .unwrap_err()
            .to_string();
        assert!(err.contains("there's no stage"), "{err}");
        let err = engine
            .handoff(&reviewer, &json!({ "summary": "s", "next_inputs": "n" }))
            .unwrap_err()
            .to_string();
        assert!(err.contains("doesn't hand off"), "{err}");

        // Approving the builder's handoff stops its reviewer, not web's.
        let r = engine
            .handoff(
                &builder,
                &json!({ "summary": "Built", "next_inputs": "PR #1" }),
            )
            .unwrap();
        engine
            .answer(r["inbox"].as_i64().unwrap(), "Approve")
            .unwrap();
        assert_eq!(engine.agent(&reviewer.name).unwrap().run_state, "stopped");
        let web_reviewer = crate::config::reviewer_name(&web.name);
        assert_ne!(engine.agent(&web_reviewer).unwrap().run_state, "stopped");
        // So does your stopping the builder.
        engine.stop_by_you(&web.name).unwrap();
        assert_eq!(engine.agent(&web_reviewer).unwrap().run_state, "stopped");
        cleanup(&dir, &engine);
    }

    #[test]
    fn no_reviewer_with_reviews_off() {
        let (dir, engine, id) = review_setup("nopair", false);
        let cwd = dir.display().to_string();
        let r = engine
            .spawn_worker(
                &format!("lead-{id}"),
                "nopair-api",
                "build it",
                &cwd,
                "build",
                "",
            )
            .unwrap();
        let builder = r["spawned"].as_str().unwrap();
        assert!(engine
            .store
            .agent(&crate::config::reviewer_name(builder))
            .unwrap()
            .is_none());
        let b = std::fs::read_to_string(engine.agent_dir(builder).join("system.md")).unwrap();
        assert!(!b.contains("## Your reviewer"));
        cleanup(&dir, &engine);
    }

    fn stage_agent(engine: &Engine, name: &str, stage: &str) -> Agent {
        engine
            .store
            .add_agent(&Agent {
                name: name.into(),
                group_name: "g".into(),
                role: "worker".into(),
                stage: stage.into(),
                run_state: "working".into(),
                ..Agent::default()
            })
            .unwrap();
        engine.agent(name).unwrap()
    }

    fn cleanup(dir: &Path, engine: &Engine) {
        for a in engine.store.agents(None).unwrap() {
            let _ = std::fs::remove_dir_all(engine.agent_dir(&a.name));
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_handoff_waits_for_you_then_the_lead_starts_the_next_stage() {
        let (dir, engine, id) = setup("approve");
        let triage = stage_agent(&engine, &format!("triage-{id}"), "triage");
        let r = engine.handoff(&triage, &json!({ "summary": "Scope is two repos", "next_inputs": "Look at acme-github kinds" })).unwrap();
        let file = PathBuf::from(r["handoff"].as_str().unwrap());
        assert!(file.ends_with("g/SRE-3229/handoffs/01-triage.md"));
        assert!(std::fs::read_to_string(&file)
            .unwrap()
            .contains("## Inputs for the next stage (research)"));
        let item = engine
            .store
            .item(r["inbox"].as_i64().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(
            (item.kind.as_str(), item.payload["next_model"].as_str()),
            ("handoff", Some("claude-haiku-5-5"))
        );

        engine.answer(item.id, "Approve").unwrap();
        assert_eq!(engine.agent(&triage.name).unwrap().run_state, "stopped");
        let told = engine.store.queued(&format!("lead-{id}")).unwrap();
        assert!(told[0].body.contains("Start the research stage now"));
        assert!(told[0].body.contains("model \"claude-haiku-5-5\""));
        let kinds: Vec<String> = ledger::timeline(&engine.cfg, "SRE-3229")
            .iter()
            .map(|e| e["kind"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(kinds, ["handoff", "asked", "answered", "handoff_approved"]);

        // The lead spawns the next stage on the stage's model.
        let spawned = engine
            .spawn_worker(
                &format!("lead-{id}"),
                "",
                "Start from the triage handoff",
                "",
                "research",
                "",
            )
            .unwrap();
        let req = engine
            .store
            .item(spawned["pending_approval"].as_i64().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(
            (req.payload["stage"].as_str(), req.payload["name"].as_str()),
            (Some("research"), Some("g-research"))
        );
        assert!(engine
            .spawn_worker(&format!("lead-{id}"), "", "x", "", "deploy", "")
            .is_err());
        cleanup(&dir, &engine);
    }

    /// The model drovr asks the lead to start the next stage on, from what
    /// the lead was told when you approved the triage handoff with `answer`.
    fn next_stage_model(engine: &Engine, id: &str, answer: &str) -> (String, Option<String>) {
        let triage = stage_agent(engine, &format!("triage-{id}"), "triage");
        let r = engine
            .handoff(&triage, &json!({ "summary": "s", "next_inputs": "n" }))
            .unwrap();
        let item = engine
            .store
            .item(r["inbox"].as_i64().unwrap())
            .unwrap()
            .unwrap();
        let offered = item.payload["next_model"].as_str().unwrap().to_string();
        engine.answer(item.id, answer).unwrap();
        let told = engine.store.queued(&format!("lead-{id}")).unwrap();
        let body = &told.last().unwrap().body;
        assert!(body.contains("Start the research stage now"), "{body}");
        let model = body
            .split_once("model \"")
            .map(|(_, rest)| rest.split('"').next().unwrap().to_string());
        (offered, model)
    }

    #[test]
    fn a_handoff_uses_the_model_you_type_over_the_configured_one() {
        let (dir, engine, id) = setup("override");
        assert_eq!(
            next_stage_model(&engine, &id, "Approve model=claude-opus-5-5"),
            ("claude-haiku-5-5".into(), Some("claude-opus-5-5".into()))
        );
        // The record keeps the model you chose.
        let approved = ledger::timeline(&engine.cfg, "SRE-3229")
            .into_iter()
            .find(|e| e["kind"] == "handoff_approved")
            .unwrap();
        assert_eq!(approved["model"], "claude-opus-5-5");
        assert_eq!(approved["offered"], "claude-haiku-5-5");
        cleanup(&dir, &engine);
    }

    #[test]
    fn a_handoff_with_no_stage_model_uses_the_default() {
        let (dir, engine, id) = setup_with("default", |cfg| cfg.stages.models.clear());
        // Nothing is offered or passed on, so the next stage runs on the default.
        assert_eq!(
            next_stage_model(&engine, &id, "Approve"),
            (String::new(), None)
        );
        cleanup(&dir, &engine);
    }

    #[test]
    fn sending_back_returns_your_notes_and_closing_tidies_up() {
        let (dir, engine, id) = setup("back");
        let close = stage_agent(&engine, &format!("close-{id}"), "close");
        let first = engine
            .handoff(&close, &json!({ "summary": "Done", "next_inputs": "-" }))
            .unwrap();
        engine
            .reject(first["inbox"].as_i64().unwrap(), "Add the rollout notes")
            .unwrap();
        let back = engine.store.queued(&close.name).unwrap();
        assert!(back[0].body.contains("Add the rollout notes"));
        // The last stage: approving stops it, removes it, and tells the lead.
        let second = engine
            .handoff(
                &close,
                &json!({ "summary": "Done, with notes", "next_inputs": "-" }),
            )
            .unwrap();
        assert!(PathBuf::from(second["handoff"].as_str().unwrap()).ends_with("02-close.md"));
        engine
            .answer(second["inbox"].as_i64().unwrap(), "Approve")
            .unwrap();
        assert!(engine.store.agent(&close.name).unwrap().is_none());
        assert!(engine.store.queued(&format!("lead-{id}")).unwrap()[0]
            .body
            .contains("stages are done"));
        let kinds: Vec<String> = ledger::timeline(&engine.cfg, "SRE-3229")
            .iter()
            .map(|e| e["kind"].as_str().unwrap().to_string())
            .collect();
        assert!(kinds.contains(&"handoff_sent_back".to_string()));
        assert!(kinds.contains(&"agent_removed".to_string()));
        cleanup(&dir, &engine);
    }

    #[test]
    fn a_build_sent_back_is_logged() {
        let (dir, engine, id) = setup("send-back-log");
        for stage in ["close", "build"] {
            let a = stage_agent(&engine, &format!("{stage}-{id}"), stage);
            let h = engine
                .handoff(&a, &json!({ "summary": "s", "next_inputs": "n" }))
                .unwrap();
            engine
                .reject(h["inbox"].as_i64().unwrap(), "Again")
                .unwrap();
        }
        let sent = engine.store.send_backs().unwrap();
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(sent[0].1, format!("build-{id}"));
        cleanup(&dir, &engine);
    }

    #[test]
    fn the_build_stage_checkpoints_and_continues_fresh() {
        let (dir, mut engine, id) = setup("build");
        engine.cfg.context.limit_tokens = 1000;
        engine.cfg.stages.build_checkpoint_usd = 0.0;
        let build = stage_agent(&engine, &format!("build-{id}"), "build");
        engine
            .store
            .set_agent(&build.name, "session_id", "old-session")
            .unwrap();
        let build = engine.agent(&build.name).unwrap();
        let small = r#"{"type":"assistant","message":{"usage":{"input_tokens":10,"cache_read_input_tokens":500}}}"#;
        let big = r#"{"type":"assistant","message":{"usage":{"input_tokens":10,"cache_read_input_tokens":900,"cache_creation_input_tokens":200}}}"#;
        assert!(!engine.after_run(&build, &json!({}), small).unwrap());
        assert!(engine.after_run(&build, &json!({}), big).unwrap());
        assert!(engine.store.queued(&build.name).unwrap()[0]
            .body
            .contains("Write a checkpoint now"));
        // Asked once until it writes one.
        assert!(!engine.after_run(&build, &json!({}), big).unwrap());

        engine.record(
            &build.name,
            "decision",
            json!({ "question": "Lib?", "chosen": "serde" }),
        );
        let cp = engine
            .checkpoint(
                &build,
                &json!({ "done": "API and tests", "left": "UI", "state": "PR #7 green" }),
            )
            .unwrap();
        assert!(
            PathBuf::from(cp["checkpoint"].as_str().unwrap()).ends_with("checkpoints/build-01.md")
        );
        // Its next end of run continues it fresh, from the checkpoint.
        assert!(engine.after_run(&build, &json!({}), small).unwrap());
        let rehydrate = &engine.store.queued(&build.name).unwrap()[1].body;
        assert!(rehydrate.contains("in a fresh session"));
        assert!(rehydrate.contains("API and tests"));
        assert!(rehydrate.contains("- Lib? → serde"));
        let fresh = engine.take_fresh(&build).unwrap().unwrap();
        assert_ne!(fresh.session_id, "old-session");
        assert!(engine.take_fresh(&fresh).unwrap().is_none());
        let kinds: Vec<String> = ledger::timeline(&engine.cfg, "SRE-3229")
            .iter()
            .map(|e| e["kind"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(
            kinds,
            ["checkpoint_due", "decision", "checkpoint", "rehydrated"]
        );
        cleanup(&dir, &engine);
    }
}
