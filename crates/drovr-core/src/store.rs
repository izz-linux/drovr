//! Shared SQLite state.
//!
//! The desktop app, the CLI and every agent's drovr MCP server open the same
//! database, so agents coordinate through it even when the app is closed.

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS groups (
    name TEXT PRIMARY KEY,
    goal TEXT NOT NULL DEFAULT '',
    ticket TEXT NOT NULL DEFAULT '',
    cwd TEXT NOT NULL DEFAULT '',
    plans_dir TEXT NOT NULL DEFAULT '',
    created REAL NOT NULL,
    workflow INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS agents (
    name TEXT PRIMARY KEY,
    group_name TEXT NOT NULL DEFAULT '',
    role TEXT NOT NULL DEFAULT 'solo',
    backend TEXT NOT NULL DEFAULT 'headless',
    harness TEXT NOT NULL DEFAULT 'claude',
    run_state TEXT NOT NULL DEFAULT 'idle',
    status TEXT NOT NULL DEFAULT '',
    cwd TEXT NOT NULL DEFAULT '',
    session_id TEXT NOT NULL DEFAULT '',
    pane TEXT NOT NULL DEFAULT '',
    ticket TEXT NOT NULL DEFAULT '',
    task TEXT NOT NULL DEFAULT '',
    pid INTEGER NOT NULL DEFAULT 0,
    runs INTEGER NOT NULL DEFAULT 0,
    cost_usd REAL NOT NULL DEFAULT 0,
    created REAL NOT NULL,
    updated REAL NOT NULL,
    stage TEXT NOT NULL DEFAULT '',
    model TEXT NOT NULL DEFAULT '',
    context_tokens INTEGER NOT NULL DEFAULT 0,
    context_window INTEGER NOT NULL DEFAULT 0,
    context_baseline INTEGER NOT NULL DEFAULT 0,
    effort TEXT NOT NULL DEFAULT ''
);
CREATE TABLE IF NOT EXISTS messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    ts REAL NOT NULL,
    sender TEXT NOT NULL,
    recipient TEXT NOT NULL,
    group_name TEXT NOT NULL DEFAULT '',
    body TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS cursors (
    agent TEXT PRIMARY KEY,
    last_message INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS inbox (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    ts REAL NOT NULL,
    agent TEXT NOT NULL,
    kind TEXT NOT NULL,
    title TEXT NOT NULL,
    body TEXT NOT NULL DEFAULT '',
    options TEXT NOT NULL DEFAULT '[]',
    payload TEXT NOT NULL DEFAULT '{}',
    status TEXT NOT NULL DEFAULT 'pending',
    answer TEXT NOT NULL DEFAULT '',
    delivered INTEGER NOT NULL DEFAULT 0,
    answered_ts REAL
);
CREATE TABLE IF NOT EXISTS report_meta (
    path TEXT PRIMARY KEY,
    ts REAL NOT NULL,
    agent TEXT NOT NULL DEFAULT '',
    summary TEXT NOT NULL DEFAULT '',
    seen INTEGER NOT NULL DEFAULT 0,
    title TEXT NOT NULL DEFAULT ''
);
CREATE TABLE IF NOT EXISTS notes (
    group_name TEXT NOT NULL,
    key TEXT NOT NULL,
    value TEXT NOT NULL,
    author TEXT NOT NULL,
    ts REAL NOT NULL,
    PRIMARY KEY (group_name, key)
);
CREATE TABLE IF NOT EXISTS review_prs (
    key TEXT PRIMARY KEY,
    url TEXT NOT NULL DEFAULT '',
    owner TEXT NOT NULL DEFAULT '',
    repo TEXT NOT NULL DEFAULT '',
    number INTEGER NOT NULL DEFAULT 0,
    title TEXT NOT NULL DEFAULT '',
    author TEXT NOT NULL DEFAULT '',
    source TEXT NOT NULL DEFAULT '',
    permalink TEXT NOT NULL DEFAULT '',
    poster TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'new',
    agent TEXT NOT NULL DEFAULT '',
    offered_ts REAL NOT NULL DEFAULT 0,
    decided_ts REAL NOT NULL DEFAULT 0,
    checked_ts REAL NOT NULL DEFAULT 0,
    pr_state TEXT NOT NULL DEFAULT '',
    ci TEXT NOT NULL DEFAULT '',
    review_decision TEXT NOT NULL DEFAULT '',
    my_review TEXT NOT NULL DEFAULT '',
    draft INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS spend (
    key TEXT PRIMARY KEY,
    ts REAL NOT NULL,
    agent TEXT NOT NULL,
    role TEXT NOT NULL DEFAULT '',
    group_name TEXT NOT NULL DEFAULT '',
    tickets TEXT NOT NULL DEFAULT '',
    stage TEXT NOT NULL DEFAULT '',
    harness TEXT NOT NULL DEFAULT '',
    started_as TEXT NOT NULL DEFAULT '',
    model TEXT NOT NULL DEFAULT '',
    run INTEGER NOT NULL DEFAULT 0,
    main INTEGER NOT NULL DEFAULT 1,
    cost_usd REAL,
    tokens_in INTEGER,
    tokens_out INTEGER,
    cache_read INTEGER,
    cache_write INTEGER,
    duration_ms INTEGER,
    state TEXT NOT NULL DEFAULT '',
    source TEXT NOT NULL DEFAULT 'run',
    billing TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS spend_ts ON spend (ts);
CREATE TABLE IF NOT EXISTS pr_outcomes (
    url TEXT PRIMARY KEY,
    data TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS build_send_backs (
    ts REAL NOT NULL,
    agent TEXT NOT NULL,
    PRIMARY KEY (ts, agent)
);
CREATE TABLE IF NOT EXISTS retro_hidden (
    ticket TEXT PRIMARY KEY,
    hidden INTEGER NOT NULL,
    ts REAL NOT NULL
);
CREATE TABLE IF NOT EXISTS done_once (
    what TEXT PRIMARY KEY,
    ts REAL NOT NULL
);
CREATE TABLE IF NOT EXISTS jira_echoes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    ticket TEXT NOT NULL,
    kind TEXT NOT NULL,
    ts REAL NOT NULL
);
CREATE TABLE IF NOT EXISTS release_waits (
    agent TEXT NOT NULL,
    repo TEXT NOT NULL,
    version TEXT NOT NULL,
    asked TEXT NOT NULL DEFAULT '',
    ts REAL NOT NULL,
    PRIMARY KEY (agent, repo)
);
"#;

pub fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Group {
    pub name: String,
    pub goal: String,
    pub ticket: String,
    pub cwd: String,
    /// Subfolder of the plans folder for this group's reports and prompts.
    /// Empty means the group's name.
    pub plans_dir: String,
    pub created: f64,
    /// Created with the ticket workflow on: its lead runs the ticket in
    /// stages. Groups from before (or made with it off) work as they did.
    pub workflow: bool,
}

impl Group {
    pub fn plans_folder(&self) -> &str {
        if self.plans_dir.is_empty() {
            &self.name
        } else {
            &self.plans_dir
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Agent {
    pub name: String,
    pub group_name: String,
    /// solo | orchestrator | worker
    pub role: String,
    /// headless | herdr
    pub backend: String,
    /// The CLI that runs it: claude | codex (see `harness`).
    pub harness: String,
    /// working | idle | done | error | stopped
    pub run_state: String,
    /// One-line status the agent reports about itself.
    pub status: String,
    pub cwd: String,
    pub session_id: String,
    pub pane: String,
    pub ticket: String,
    pub task: String,
    pub pid: i64,
    pub runs: i64,
    pub cost_usd: f64,
    pub created: f64,
    pub updated: f64,
    /// Its stage in the ticket workflow (`triage`, `build`, …); empty for
    /// agents outside it.
    pub stage: String,
    /// The model it runs on; empty for the harness's configured default.
    pub model: String,
    /// The context its session carried last time drovr looked, in tokens.
    pub context_tokens: i64,
    /// Its model's context window, in tokens; 0 when unknown.
    pub context_window: i64,
    /// The context its current session started with, in tokens: 0 for a
    /// session drovr didn't start fresh, -1 until a fresh one's first figure.
    pub context_baseline: i64,
    /// The effort picked for it, or its stage's or job's; empty for its
    /// model's or its CLI's (see `harness::effort_of`).
    pub effort: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub id: i64,
    pub ts: f64,
    pub sender: String,
    /// An agent name, `@group`, or `*`.
    pub recipient: String,
    pub group_name: String,
    pub body: String,
}

/// A release an agent waits for (`wait_for_release`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ReleaseWait {
    pub agent: String,
    /// `owner/repo`.
    pub repo: String,
    /// Its tag, as the agent or you gave it.
    pub version: String,
    /// The newer release you were last asked about, so you're asked once.
    pub asked: String,
    pub ts: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Item {
    pub id: i64,
    pub ts: f64,
    pub agent: String,
    /// decision | command | permission | spawn | done
    pub kind: String,
    pub title: String,
    pub body: String,
    pub options: Vec<String>,
    pub payload: Value,
    /// pending | answered | rejected | dismissed
    pub status: String,
    pub answer: String,
    pub delivered: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Note {
    pub key: String,
    pub value: String,
    pub author: String,
    pub ts: f64,
}

/// What drovr knows about an HTML file in the plans folder: who published
/// it and whether the human has opened it. Files nobody published have none.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ReportMeta {
    pub path: String,
    pub ts: f64,
    pub agent: String,
    /// The title it was published under; empty for reports from before titles were kept.
    pub title: String,
    pub summary: String,
    pub seen: bool,
}

/// A PR waiting on your review, from the poll to its merge.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ReviewPr {
    /// The lowercased canonical URL.
    pub key: String,
    pub url: String,
    pub owner: String,
    pub repo: String,
    pub number: i64,
    pub title: String,
    pub author: String,
    /// `#channel`, or `team org/slug`.
    pub source: String,
    pub permalink: String,
    pub poster: String,
    /// new | dispatched | dismissed | closed
    pub status: String,
    pub agent: String,
    pub offered_ts: f64,
    pub decided_ts: f64,
    pub checked_ts: f64,
    /// GitHub's state: OPEN, MERGED or CLOSED.
    pub pr_state: String,
    /// success | failure | pending | none
    pub ci: String,
    pub review_decision: String,
    /// The state of your own latest review, or empty.
    pub my_review: String,
    pub draft: bool,
}

fn review_pr_row(r: &Row) -> rusqlite::Result<ReviewPr> {
    Ok(ReviewPr {
        key: r.get("key")?,
        url: r.get("url")?,
        owner: r.get("owner")?,
        repo: r.get("repo")?,
        number: r.get("number")?,
        title: r.get("title")?,
        author: r.get("author")?,
        source: r.get("source")?,
        permalink: r.get("permalink")?,
        poster: r.get("poster")?,
        status: r.get("status")?,
        agent: r.get("agent")?,
        offered_ts: r.get("offered_ts")?,
        decided_ts: r.get("decided_ts")?,
        checked_ts: r.get("checked_ts")?,
        pr_state: r.get("pr_state")?,
        ci: r.get("ci")?,
        review_decision: r.get("review_decision")?,
        my_review: r.get("my_review")?,
        draft: r.get::<_, i64>("draft")? != 0,
    })
}

pub struct Store {
    db: Connection,
}

fn agent_row(r: &Row) -> rusqlite::Result<Agent> {
    Ok(Agent {
        name: r.get("name")?,
        group_name: r.get("group_name")?,
        role: r.get("role")?,
        backend: r.get("backend")?,
        harness: r.get("harness")?,
        run_state: r.get("run_state")?,
        status: r.get("status")?,
        cwd: r.get("cwd")?,
        session_id: r.get("session_id")?,
        pane: r.get("pane")?,
        ticket: r.get("ticket")?,
        task: r.get("task")?,
        pid: r.get("pid")?,
        runs: r.get("runs")?,
        cost_usd: r.get("cost_usd")?,
        created: r.get("created")?,
        updated: r.get("updated")?,
        stage: r.get("stage")?,
        model: r.get("model")?,
        context_tokens: r.get("context_tokens")?,
        context_window: r.get("context_window")?,
        context_baseline: r.get("context_baseline")?,
        effort: r.get("effort")?,
    })
}

fn item_row(r: &Row) -> rusqlite::Result<Item> {
    let options: String = r.get("options")?;
    let payload: String = r.get("payload")?;
    Ok(Item {
        id: r.get("id")?,
        ts: r.get("ts")?,
        agent: r.get("agent")?,
        kind: r.get("kind")?,
        title: r.get("title")?,
        body: r.get("body")?,
        options: serde_json::from_str(&options).unwrap_or_default(),
        payload: serde_json::from_str(&payload).unwrap_or(Value::Null),
        status: r.get("status")?,
        answer: r.get("answer")?,
        delivered: r.get::<_, i64>("delivered")? != 0,
    })
}

fn message_row(r: &Row) -> rusqlite::Result<Message> {
    Ok(Message {
        id: r.get("id")?,
        ts: r.get("ts")?,
        sender: r.get("sender")?,
        recipient: r.get("recipient")?,
        group_name: r.get("group_name")?,
        body: r.get("body")?,
    })
}

fn spend_row(r: &Row) -> rusqlite::Result<crate::spend::Row> {
    Ok(crate::spend::Row {
        key: r.get("key")?,
        ts: r.get("ts")?,
        agent: r.get("agent")?,
        role: r.get("role")?,
        group_name: r.get("group_name")?,
        tickets: r.get("tickets")?,
        stage: r.get("stage")?,
        harness: r.get("harness")?,
        started_as: r.get("started_as")?,
        model: r.get("model")?,
        run: r.get("run")?,
        main: r.get("main")?,
        cost_usd: r.get("cost_usd")?,
        tokens_in: r.get("tokens_in")?,
        tokens_out: r.get("tokens_out")?,
        cache_read: r.get("cache_read")?,
        cache_write: r.get("cache_write")?,
        duration_ms: r.get("duration_ms")?,
        state: r.get("state")?,
        source: r.get("source")?,
        billing: r.get("billing")?,
    })
}

impl Store {
    pub fn open_default() -> Result<Store> {
        Store::open(&crate::config::home().join("drovr.db"))
    }

    pub fn open(path: &Path) -> Result<Store> {
        let db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(30))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.execute_batch(SCHEMA)?;
        // Databases created before groups had a plans folder.
        let has_plans_dir = db
            .prepare("SELECT 1 FROM pragma_table_info('groups') WHERE name = 'plans_dir'")?
            .exists([])?;
        if !has_plans_dir {
            db.execute_batch("ALTER TABLE groups ADD COLUMN plans_dir TEXT NOT NULL DEFAULT ''")?;
        }
        // Databases from before groups were marked for the ticket workflow.
        let has_workflow = db
            .prepare("SELECT 1 FROM pragma_table_info('groups') WHERE name = 'workflow'")?
            .exists([])?;
        if !has_workflow {
            db.execute_batch("ALTER TABLE groups ADD COLUMN workflow INTEGER NOT NULL DEFAULT 0")?;
        }
        // Databases from before harnesses: all their agents ran Claude Code.
        let has_harness = db
            .prepare("SELECT 1 FROM pragma_table_info('agents') WHERE name = 'harness'")?
            .exists([])?;
        if !has_harness {
            db.execute_batch(
                "ALTER TABLE agents ADD COLUMN harness TEXT NOT NULL DEFAULT 'claude'",
            )?;
        }
        // Databases from before stages and per-agent models.
        for column in ["stage", "model", "effort"] {
            let has = db
                .prepare(&format!(
                    "SELECT 1 FROM pragma_table_info('agents') WHERE name = '{column}'"
                ))?
                .exists([])?;
            if !has {
                db.execute_batch(&format!(
                    "ALTER TABLE agents ADD COLUMN {column} TEXT NOT NULL DEFAULT ''"
                ))?;
            }
        }
        // Databases from before drovr kept each agent's context.
        for column in ["context_tokens", "context_window", "context_baseline"] {
            let has = db
                .prepare(&format!(
                    "SELECT 1 FROM pragma_table_info('agents') WHERE name = '{column}'"
                ))?
                .exists([])?;
            if !has {
                db.execute_batch(&format!(
                    "ALTER TABLE agents ADD COLUMN {column} INTEGER NOT NULL DEFAULT 0"
                ))?;
            }
        }
        // Databases from before builders' spend was kept apart.
        let has_billing = db
            .prepare("SELECT 1 FROM pragma_table_info('spend') WHERE name = 'billing'")?
            .exists([])?;
        if !has_billing {
            db.execute_batch("ALTER TABLE spend ADD COLUMN billing TEXT NOT NULL DEFAULT ''")?;
        }
        // Databases from before republishing a report replaced it.
        let has_title = db
            .prepare("SELECT 1 FROM pragma_table_info('report_meta') WHERE name = 'title'")?
            .exists([])?;
        if !has_title {
            db.execute_batch("ALTER TABLE report_meta ADD COLUMN title TEXT NOT NULL DEFAULT ''")?;
        }
        let store = Store { db };
        store.move_review_items()?;
        Ok(store)
    }

    /// Databases from before the PRs view: pending `review` Inbox items
    /// become `new` rows.
    fn move_review_items(&self) -> Result<()> {
        let any = self
            .db
            .prepare("SELECT 1 FROM inbox WHERE kind = 'review' AND status = 'pending' LIMIT 1")?
            .exists([])?;
        if !any {
            return Ok(());
        }
        for item in self.items(Some("pending"), i64::MAX)? {
            if item.kind != "review" {
                continue;
            }
            let p = &item.payload;
            let url = p["url"].as_str().unwrap_or("");
            let Some((owner, repo, number)) = crate::pr_review::parse(url) else {
                self.resolve_item(item.id, "answered", "Couldn't move to PRs")?;
                continue;
            };
            let text = |k: &str| p[k].as_str().unwrap_or("").to_string();
            let key = crate::pr_review::key(url);
            let url = crate::pr_review::canonical(url).unwrap_or_else(|| url.to_string());
            self.db.execute(
                "INSERT OR IGNORE INTO review_prs (key, url, owner, repo, number, title, author, source, status, offered_ts) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'new', ?9)",
                params![key, url, owner, repo, number as i64, text("title"), text("author"), text("source"), item.ts],
            )?;
            self.resolve_item(item.id, "answered", "Moved to PRs")?;
        }
        Ok(())
    }

    // -- groups ---------------------------------------------------------------

    pub fn add_group(
        &self,
        name: &str,
        goal: &str,
        ticket: &str,
        cwd: &str,
        plans_dir: &str,
        workflow: bool,
    ) -> Result<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO groups (name, goal, ticket, cwd, plans_dir, created, workflow) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![name, goal, ticket, cwd, plans_dir, now(), workflow],
        )?;
        Ok(())
    }

    pub fn groups(&self) -> Result<Vec<Group>> {
        let mut stmt = self.db.prepare(
            "SELECT name, goal, ticket, cwd, plans_dir, created, workflow FROM groups ORDER BY created",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(Group {
                name: r.get(0)?,
                goal: r.get(1)?,
                ticket: r.get(2)?,
                cwd: r.get(3)?,
                plans_dir: r.get(4)?,
                created: r.get(5)?,
                workflow: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn group(&self, name: &str) -> Result<Option<Group>> {
        Ok(self.groups()?.into_iter().find(|g| g.name == name))
    }

    pub fn set_group_ticket(&self, name: &str, ticket: &str) -> Result<()> {
        self.db.execute(
            "UPDATE groups SET ticket = ?1 WHERE name = ?2",
            params![ticket, name],
        )?;
        Ok(())
    }

    pub fn remove_group(&self, name: &str) -> Result<()> {
        self.db
            .execute("DELETE FROM groups WHERE name = ?1", [name])?;
        Ok(())
    }

    // -- agents ---------------------------------------------------------------

    pub fn add_agent(&self, a: &Agent) -> Result<()> {
        let t = now();
        self.db.execute(
            "INSERT INTO agents (name, group_name, role, backend, harness, run_state, status, cwd, session_id, pane, \
             ticket, task, pid, runs, cost_usd, created, updated, stage, model, effort) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, 0, 0, 0, ?13, ?13, ?14, ?15, ?16)",
            params![
                a.name, a.group_name, a.role, a.backend, a.harness, a.run_state, a.status, a.cwd, a.session_id, a.pane,
                a.ticket, a.task, t, a.stage, a.model, a.effort
            ],
        )?;
        Ok(())
    }

    pub fn agent(&self, name: &str) -> Result<Option<Agent>> {
        Ok(self
            .db
            .query_row("SELECT * FROM agents WHERE name = ?1", [name], agent_row)
            .optional()?)
    }

    pub fn agents(&self, group: Option<&str>) -> Result<Vec<Agent>> {
        let mut stmt = self.db.prepare(
            "SELECT * FROM agents WHERE (?1 IS NULL OR group_name = ?1) \
             ORDER BY group_name, role = 'orchestrator' DESC, created",
        )?;
        let rows = stmt.query_map([group], agent_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Set a text column on an agent. `column` is always a literal from our code.
    pub fn set_agent(&self, name: &str, column: &str, value: &str) -> Result<()> {
        self.db.execute(
            &format!("UPDATE agents SET {column} = ?1, updated = ?2 WHERE name = ?3"),
            params![value, now(), name],
        )?;
        Ok(())
    }

    /// The context an agent's session carries now, and its model's window
    /// when known (None keeps the one stored). After `reset_context`, the
    /// first figure is the fresh session's starting point.
    pub fn set_context(&self, name: &str, tokens: u64, window: Option<u64>) -> Result<()> {
        self.db.execute(
            "UPDATE agents SET context_tokens = ?1, \
             context_window = COALESCE(?2, context_window), \
             context_baseline = CASE WHEN context_baseline < 0 THEN ?1 ELSE context_baseline END \
             WHERE name = ?3",
            params![tokens as i64, window.map(|w| w as i64), name],
        )?;
        Ok(())
    }

    /// A fresh session: no context yet.
    pub fn reset_context(&self, name: &str) -> Result<()> {
        self.db.execute(
            "UPDATE agents SET context_tokens = 0, context_window = 0, context_baseline = -1 WHERE name = ?1",
            params![name],
        )?;
        Ok(())
    }

    pub fn set_pid(&self, name: &str, pid: i64) -> Result<()> {
        self.db.execute(
            "UPDATE agents SET pid = ?1, updated = ?2 WHERE name = ?3",
            params![pid, now(), name],
        )?;
        Ok(())
    }

    pub fn set_cost(&self, name: &str, usd: f64) -> Result<()> {
        self.db.execute(
            "UPDATE agents SET cost_usd = ?1 WHERE name = ?2",
            params![usd, name],
        )?;
        Ok(())
    }

    /// Atomically mark an agent as working and bump its run counter. Returns
    /// the new run number, or None when it was already working.
    pub fn claim_run(&self, name: &str) -> Result<Option<i64>> {
        let n = self.db.execute(
            "UPDATE agents SET run_state = 'working', runs = runs + 1, updated = ?1 \
             WHERE name = ?2 AND run_state != 'working'",
            params![now(), name],
        )?;
        if n == 0 {
            return Ok(None);
        }
        Ok(self.agent(name)?.map(|a| a.runs))
    }

    pub fn remove_agent(&self, name: &str) -> Result<()> {
        self.db
            .execute("DELETE FROM agents WHERE name = ?1", [name])?;
        self.db
            .execute("DELETE FROM cursors WHERE agent = ?1", [name])?;
        // Nothing is left to answer them.
        self.db.execute(
            "UPDATE inbox SET status = 'dismissed', answered_ts = ?2 WHERE agent = ?1 AND status = 'pending'",
            params![name, now()],
        )?;
        Ok(())
    }

    // -- spend ---------------------------------------------------------------

    /// Add rows to the spend log, leaving out any it has.
    pub fn add_spend(&self, rows: &[crate::spend::Row]) -> Result<usize> {
        let tx = self.db.unchecked_transaction()?;
        let n = self.insert_spend(rows)?;
        tx.commit()?;
        Ok(n)
    }

    fn insert_spend(&self, rows: &[crate::spend::Row]) -> Result<usize> {
        let mut stmt = self.db.prepare(
            "INSERT OR IGNORE INTO spend (key, ts, agent, role, group_name, tickets, stage, \
             harness, started_as, model, run, main, cost_usd, tokens_in, tokens_out, \
             cache_read, cache_write, duration_ms, state, source, billing) VALUES \
             (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, \
             ?18, ?19, ?20, ?21)",
        )?;
        let mut n = 0;
        for r in rows {
            n += stmt.execute(params![
                r.key,
                r.ts,
                r.agent,
                r.role,
                r.group_name,
                r.tickets,
                r.stage,
                r.harness,
                r.started_as,
                r.model,
                r.run,
                r.main,
                r.cost_usd,
                r.tokens_in,
                r.tokens_out,
                r.cache_read,
                r.cache_write,
                r.duration_ms,
                r.state,
                r.source,
                r.billing,
            ])?;
        }
        Ok(n)
    }

    /// The spend log from `ts` on, oldest first.
    pub fn spend_since(&self, ts: f64) -> Result<Vec<crate::spend::Row>> {
        let mut stmt = self
            .db
            .prepare("SELECT * FROM spend WHERE ts >= ?1 ORDER BY ts, key")?;
        let rows = stmt.query_map([ts], spend_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // -- Jira changes drovr made ----------------------------------------------

    /// Note that drovr posted a `comment` or a `status` move on `ticket`, so
    /// the watcher doesn't report it back as news.
    pub fn add_jira_echo(&self, ticket: &str, kind: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO jira_echoes (ticket, kind, ts) VALUES (?1, ?2, ?3)",
            params![ticket.to_uppercase(), kind, now()],
        )?;
        Ok(())
    }

    /// Use up to `max` of drovr's posts of `kind` on `ticket` from the last
    /// day, and say how many there were. Older ones are dropped: a change
    /// that old has been seen already, or never will be.
    pub fn take_jira_echoes(&self, ticket: &str, kind: &str, max: u64) -> Result<u64> {
        self.db
            .execute("DELETE FROM jira_echoes WHERE ts < ?1", [now() - 86_400.0])?;
        let n = self.db.execute(
            "DELETE FROM jira_echoes WHERE id IN (SELECT id FROM jira_echoes \
             WHERE ticket = ?1 AND kind = ?2 ORDER BY ts LIMIT ?3)",
            params![ticket.to_uppercase(), kind, max as i64],
        )?;
        Ok(n as u64)
    }

    // -- releases agents wait for -----------------------------------------------

    /// Every wait, by agent and repo.
    pub fn release_waits(&self) -> Result<Vec<ReleaseWait>> {
        let mut stmt = self.db.prepare(
            "SELECT agent, repo, version, asked, ts FROM release_waits ORDER BY agent, repo",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(ReleaseWait {
                agent: r.get(0)?,
                repo: r.get(1)?,
                version: r.get(2)?,
                asked: r.get(3)?,
                ts: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Wait for `version` of `repo`, in place of the agent's wait on it.
    pub fn set_release_wait(&self, agent: &str, repo: &str, version: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO release_waits (agent, repo, version, asked, ts) VALUES (?1, ?2, ?3, '', ?4) \
             ON CONFLICT (agent, repo) DO UPDATE SET version = ?3, asked = '', ts = ?4",
            params![agent, repo, version, now()],
        )?;
        Ok(())
    }

    /// Note the newer release you were asked about.
    pub fn set_release_asked(&self, agent: &str, repo: &str, tag: &str) -> Result<()> {
        self.db.execute(
            "UPDATE release_waits SET asked = ?3 WHERE agent = ?1 AND repo = ?2",
            params![agent, repo, tag],
        )?;
        Ok(())
    }

    /// Stop waiting; whether there was a wait.
    pub fn clear_release_wait(&self, agent: &str, repo: &str) -> Result<bool> {
        let n = self.db.execute(
            "DELETE FROM release_waits WHERE agent = ?1 AND repo = ?2",
            params![agent, repo],
        )?;
        Ok(n > 0)
    }

    /// Whether `what`, which is only done once per database, was done.
    pub fn done_once(&self, what: &str) -> Result<bool> {
        Ok(self
            .db
            .prepare("SELECT 1 FROM done_once WHERE what = ?1")?
            .exists([what])?)
    }

    /// Add imported rows, leaving out runs the log already has, and mark
    /// `what` done. Adds nothing if another process did it first.
    pub fn import_spend(&self, what: &str, rows: &[crate::spend::Row]) -> Result<usize> {
        let tx = rusqlite::Transaction::new_unchecked(
            &self.db,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        if self.done_once(what)? {
            return Ok(0);
        }
        let mut logged = self.db.prepare(
            "SELECT 1 FROM spend WHERE source = 'run' AND agent = ?1 AND run = ?2 \
             AND abs(ts - ?3) < 60",
        )?;
        let mut new = vec![];
        for r in rows {
            if !logged.exists(params![r.agent, r.run, r.ts])? {
                new.push(r.clone());
            }
        }
        drop(logged);
        let n = self.insert_spend(&new)?;
        self.db.execute(
            "INSERT INTO done_once (what, ts) VALUES (?1, ?2)",
            params![what, now()],
        )?;
        tx.commit()?;
        Ok(n)
    }

    // -- what became of PRs ---------------------------------------------------

    pub fn outcomes(&self) -> Result<Vec<crate::outcomes::Outcome>> {
        let mut stmt = self
            .db
            .prepare("SELECT data FROM pr_outcomes ORDER BY url")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        rows.map(|r| Ok(serde_json::from_str(&r?)?)).collect()
    }

    pub fn outcome(&self, url: &str) -> Result<Option<crate::outcomes::Outcome>> {
        let data: Option<String> = self
            .db
            .query_row("SELECT data FROM pr_outcomes WHERE url = ?1", [url], |r| {
                r.get(0)
            })
            .optional()?;
        Ok(data.map(|d| serde_json::from_str(&d)).transpose()?)
    }

    pub fn save_outcome(&self, o: &crate::outcomes::Outcome) -> Result<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO pr_outcomes (url, data) VALUES (?1, ?2)",
            params![o.url, serde_json::to_string(o)?],
        )?;
        Ok(())
    }

    /// Add imported outcomes and send-backs, leaving out any it has, and mark
    /// `what` done. Adds nothing if another process did it first.
    pub fn import_outcomes(
        &self,
        what: &str,
        outcomes: &[crate::outcomes::Outcome],
        send_backs: &[(f64, String)],
    ) -> Result<usize> {
        let tx = rusqlite::Transaction::new_unchecked(
            &self.db,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        if self.done_once(what)? {
            return Ok(0);
        }
        let mut n = 0;
        for o in outcomes {
            n += self.db.execute(
                "INSERT OR IGNORE INTO pr_outcomes (url, data) VALUES (?1, ?2)",
                params![o.url, serde_json::to_string(o)?],
            )?;
        }
        for (ts, agent) in send_backs {
            self.add_send_back(*ts, agent)?;
        }
        self.db.execute(
            "INSERT INTO done_once (what, ts) VALUES (?1, ?2)",
            params![what, now()],
        )?;
        tx.commit()?;
        Ok(n)
    }

    /// When you sent a build agent's handoff back, oldest first.
    pub fn send_backs(&self) -> Result<Vec<(f64, String)>> {
        let mut stmt = self
            .db
            .prepare("SELECT ts, agent FROM build_send_backs ORDER BY ts, agent")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn add_send_back(&self, ts: f64, agent: &str) -> Result<()> {
        self.db.execute(
            "INSERT OR IGNORE INTO build_send_backs (ts, agent) VALUES (?1, ?2)",
            params![ts, agent],
        )?;
        Ok(())
    }

    // -- tickets hidden from the retro picker --------------------------------

    /// What you last chose for each ticket, and when.
    pub fn retro_hidden(&self) -> Result<std::collections::BTreeMap<String, (bool, f64)>> {
        let mut stmt = self
            .db
            .prepare("SELECT ticket, hidden, ts FROM retro_hidden")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_retro_hidden(&self, ticket: &str, hidden: bool) -> Result<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO retro_hidden (ticket, hidden, ts) VALUES (?1, ?2, ?3)",
            params![ticket, hidden, now()],
        )?;
        Ok(())
    }

    // -- messages -------------------------------------------------------------

    pub fn send(&self, sender: &str, recipient: &str, body: &str, group: &str) -> Result<i64> {
        self.db.execute(
            "INSERT INTO messages (ts, sender, recipient, group_name, body) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![now(), sender, recipient, group, body],
        )?;
        Ok(self.db.last_insert_rowid())
    }

    /// Messages addressed to `agent` (directly, to its group, or to everyone)
    /// that it hasn't read yet. A self-improvement builder gets only what
    /// you or drovr sent it directly.
    pub fn unread(&self, agent: &str, group: &str) -> Result<Vec<Message>> {
        let last: i64 = self
            .db
            .query_row(
                "SELECT last_message FROM cursors WHERE agent = ?1",
                [agent],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(0);
        let mut stmt = self.db.prepare(
            "SELECT * FROM messages WHERE id > ?1 AND sender != ?2 AND \
             (recipient = ?2 OR recipient = '*' OR (recipient = '@group' AND group_name = ?3 AND ?3 != '')) AND \
             (NOT EXISTS (SELECT 1 FROM agents WHERE name = ?2 AND stage = ?4) \
              OR (recipient = ?2 AND sender IN ('human', 'drovr'))) \
             ORDER BY id",
        )?;
        let rows = stmt.query_map(
            params![last, agent, group, crate::self_improve::STAGE],
            message_row,
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Your messages to `agent` that it hasn't read yet: the ones waiting for
    /// its run to end.
    pub fn queued(&self, agent: &str) -> Result<Vec<Message>> {
        let mut stmt = self.db.prepare(
            "SELECT * FROM messages WHERE sender = 'human' AND recipient = ?1 AND \
             id > COALESCE((SELECT last_message FROM cursors WHERE agent = ?1), 0) ORDER BY id",
        )?;
        let rows = stmt.query_map([agent], message_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Take one of your queued messages back before `agent` reads it.
    pub fn unqueue(&self, agent: &str, id: i64) -> Result<bool> {
        let n = self.db.execute(
            "DELETE FROM messages WHERE id = ?1 AND sender = 'human' AND recipient = ?2 AND \
             id > COALESCE((SELECT last_message FROM cursors WHERE agent = ?2), 0)",
            params![id, agent],
        )?;
        Ok(n > 0)
    }

    pub fn mark_read(&self, agent: &str, upto: i64) -> Result<()> {
        self.db.execute(
            "INSERT INTO cursors (agent, last_message) VALUES (?1, ?2) \
             ON CONFLICT(agent) DO UPDATE SET last_message = MAX(last_message, excluded.last_message)",
            params![agent, upto],
        )?;
        Ok(())
    }

    pub fn messages(&self, group: Option<&str>, limit: i64) -> Result<Vec<Message>> {
        let mut stmt = self.db.prepare(
            "SELECT * FROM (SELECT * FROM messages WHERE (?1 IS NULL OR group_name = ?1) ORDER BY id DESC LIMIT ?2) \
             ORDER BY id",
        )?;
        let rows = stmt.query_map(params![group, limit], message_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // -- inbox ----------------------------------------------------------------

    pub fn add_item(
        &self,
        agent: &str,
        kind: &str,
        title: &str,
        body: &str,
        options: &[String],
        payload: &Value,
    ) -> Result<i64> {
        self.db.execute(
            "INSERT INTO inbox (ts, agent, kind, title, body, options, payload) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![now(), agent, kind, title, body, serde_json::to_string(options)?, payload.to_string()],
        )?;
        Ok(self.db.last_insert_rowid())
    }

    pub fn set_item_payload(&self, id: i64, payload: &Value) -> Result<()> {
        self.db.execute(
            "UPDATE inbox SET payload = ?1 WHERE id = ?2",
            params![payload.to_string(), id],
        )?;
        Ok(())
    }

    pub fn item(&self, id: i64) -> Result<Option<Item>> {
        Ok(self
            .db
            .query_row("SELECT * FROM inbox WHERE id = ?1", [id], item_row)
            .optional()?)
    }

    pub fn items(&self, status: Option<&str>, limit: i64) -> Result<Vec<Item>> {
        let mut stmt = self.db.prepare(
            "SELECT * FROM (SELECT * FROM inbox WHERE (?1 IS NULL OR status = ?1) ORDER BY id DESC LIMIT ?2) \
             ORDER BY id",
        )?;
        let rows = stmt.query_map(params![status, limit], item_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn pending_count(&self, agent: &str) -> Result<i64> {
        Ok(self.db.query_row(
            "SELECT COUNT(*) FROM inbox WHERE agent = ?1 AND status = 'pending' AND kind != 'done'",
            [agent],
            |r| r.get(0),
        )?)
    }

    /// Rewrite a pending item's title and body; one already answered keeps its text.
    pub fn update_item_text(&self, id: i64, title: &str, body: &str) -> Result<()> {
        self.db.execute(
            "UPDATE inbox SET title = ?1, body = ?2 WHERE id = ?3 AND status = 'pending'",
            params![title, body, id],
        )?;
        Ok(())
    }

    /// Resolve a pending item. False if it was already resolved.
    pub fn resolve_item(&self, id: i64, status: &str, answer: &str) -> Result<bool> {
        let n = self.db.execute(
            "UPDATE inbox SET status = ?1, answer = ?2, answered_ts = ?3 WHERE id = ?4 AND status = 'pending'",
            params![status, answer, now(), id],
        )?;
        Ok(n == 1)
    }

    // -- PRs to review --------------------------------------------------------

    /// Add a PR, or refresh what's known about it. A PR already there keeps
    /// its status, agent and timestamps.
    pub fn upsert_review_pr(&self, p: &ReviewPr) -> Result<()> {
        self.db.execute(
            "INSERT INTO review_prs (key, url, owner, repo, number, title, author, source, permalink, poster, status, agent, offered_ts) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13) \
             ON CONFLICT(key) DO UPDATE SET url = ?2, owner = ?3, repo = ?4, number = ?5, title = ?6, \
             author = ?7, source = ?8, permalink = ?9, poster = ?10",
            params![
                p.key, p.url, p.owner, p.repo, p.number, p.title, p.author, p.source, p.permalink,
                p.poster, p.status, p.agent, p.offered_ts
            ],
        )?;
        Ok(())
    }

    /// The rows still waiting (`new` or `dispatched`), or all of them; newest first.
    pub fn review_prs(&self, open_only: bool) -> Result<Vec<ReviewPr>> {
        let mut stmt = self.db.prepare(
            "SELECT * FROM review_prs WHERE (?1 = 0 OR status IN ('new', 'dispatched')) \
             ORDER BY offered_ts DESC, key",
        )?;
        let rows = stmt.query_map([open_only], review_pr_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn review_pr(&self, key: &str) -> Result<Option<ReviewPr>> {
        Ok(self
            .db
            .query_row(
                "SELECT * FROM review_prs WHERE key = ?1",
                [key],
                review_pr_row,
            )
            .optional()?)
    }

    /// Move a PR to a status, noting when; `agent` replaces the reviewer when given.
    pub fn set_review_pr_status(&self, key: &str, status: &str, agent: Option<&str>) -> Result<()> {
        self.db.execute(
            "UPDATE review_prs SET status = ?2, decided_ts = ?3, agent = COALESCE(?4, agent) WHERE key = ?1",
            params![key, status, now(), agent],
        )?;
        Ok(())
    }

    /// `set_review_pr_status`, but only for a row that's in one of the `from`
    /// statuses. Returns how many rows changed.
    pub fn set_review_pr_status_if(
        &self,
        key: &str,
        from: &[&str],
        to: &str,
        agent: Option<&str>,
    ) -> Result<usize> {
        let mut changed = 0;
        for status in from {
            changed += self.db.execute(
                "UPDATE review_prs SET status = ?3, decided_ts = ?4, agent = COALESCE(?5, agent) \
                 WHERE key = ?1 AND status = ?2",
                params![key, status, to, now(), agent],
            )?;
        }
        Ok(changed)
    }

    pub fn update_review_pr_live(
        &self,
        key: &str,
        pr_state: &str,
        draft: bool,
        ci: &str,
        review_decision: &str,
        my_review: &str,
    ) -> Result<()> {
        self.db.execute(
            "UPDATE review_prs SET pr_state = ?2, draft = ?3, ci = ?4, review_decision = ?5, my_review = ?6, checked_ts = ?7 WHERE key = ?1",
            params![key, pr_state, draft, ci, review_decision, my_review, now()],
        )?;
        Ok(())
    }

    /// A dismissed PR that's been posted again: back to `new`, with no
    /// reviewer and no decision. Returns how many rows changed.
    pub fn reoffer_review_pr(&self, key: &str) -> Result<usize> {
        Ok(self.db.execute(
            "UPDATE review_prs SET status = 'new', agent = '', offered_ts = ?2, decided_ts = 0 \
             WHERE key = ?1 AND status = 'dismissed'",
            params![key, now()],
        )?)
    }

    /// Set the title and author from GitHub; an empty one leaves what's there.
    pub fn update_review_pr_details(&self, key: &str, title: &str, author: &str) -> Result<()> {
        self.db.execute(
            "UPDATE review_prs SET title = COALESCE(NULLIF(?2, ''), title), author = COALESCE(NULLIF(?3, ''), author) WHERE key = ?1",
            params![key, title, author],
        )?;
        Ok(())
    }

    /// Forget dismissed and closed PRs decided before `before`.
    pub fn prune_review_prs(&self, before: f64) -> Result<()> {
        self.db.execute(
            "DELETE FROM review_prs WHERE status IN ('dismissed', 'closed') AND decided_ts < ?1",
            [before],
        )?;
        Ok(())
    }

    pub fn mark_delivered(&self, id: i64) -> Result<()> {
        self.db
            .execute("UPDATE inbox SET delivered = 1 WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Answers to an agent's questions and commands that it hasn't seen yet.
    pub fn undelivered_answers(&self, agent: &str) -> Result<Vec<Item>> {
        let mut stmt = self.db.prepare(
            "SELECT * FROM inbox WHERE agent = ?1 AND status IN ('answered', 'rejected') AND delivered = 0 \
             AND kind IN ('decision', 'command', 'jira', 'confluence') ORDER BY id",
        )?;
        let rows = stmt.query_map([agent], item_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Delete resolved items last touched before `before` (a Unix time), or
    /// just count them when `dry`. Answers a live agent can still collect stay.
    pub fn prune_items(&self, before: f64, dry: bool) -> Result<usize> {
        const WHERE: &str = "status != 'pending' AND COALESCE(answered_ts, ts) < ?1 \
             AND NOT (status IN ('answered', 'rejected') AND delivered = 0 \
             AND kind IN ('decision', 'command', 'jira', 'confluence') \
             AND agent IN (SELECT name FROM agents))";
        if dry {
            let n: i64 = self.db.query_row(
                &format!("SELECT COUNT(*) FROM inbox WHERE {WHERE}"),
                [before],
                |r| r.get(0),
            )?;
            return Ok(n as usize);
        }
        Ok(self
            .db
            .execute(&format!("DELETE FROM inbox WHERE {WHERE}"), [before])?)
    }

    // -- reports --------------------------------------------------------------

    /// Record that an agent published `path`; it shows as unread until opened.
    pub fn publish_report(
        &self,
        path: &str,
        agent: &str,
        title: &str,
        summary: &str,
    ) -> Result<()> {
        self.db.execute(
            "INSERT INTO report_meta (path, ts, agent, title, summary, seen) VALUES (?1, ?2, ?3, ?4, ?5, 0) \
             ON CONFLICT(path) DO UPDATE SET ts = excluded.ts, agent = excluded.agent, \
             title = excluded.title, summary = excluded.summary, seen = 0",
            params![path, now(), agent, title, summary],
        )?;
        Ok(())
    }

    pub fn report_meta(&self) -> Result<Vec<ReportMeta>> {
        let mut stmt = self
            .db
            .prepare("SELECT path, ts, agent, title, summary, seen FROM report_meta")?;
        let rows = stmt.query_map([], |r| {
            Ok(ReportMeta {
                path: r.get(0)?,
                ts: r.get(1)?,
                agent: r.get(2)?,
                title: r.get(3)?,
                summary: r.get(4)?,
                seen: r.get::<_, i64>(5)? != 0,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Record what's known about `from` under `to` instead. If `to` has a row
    /// too, it keeps the newer time and any text only `from` has, and it's
    /// unread if either was.
    pub fn move_report(&self, from: &str, to: &str) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO report_meta (path, ts, agent, title, summary, seen) \
             SELECT ?2, ts, agent, title, summary, seen FROM report_meta WHERE path = ?1 \
             ON CONFLICT(path) DO UPDATE SET ts = max(ts, excluded.ts), \
             agent = CASE WHEN excluded.agent != '' THEN excluded.agent ELSE agent END, \
             title = CASE WHEN excluded.title != '' THEN excluded.title ELSE title END, \
             summary = CASE WHEN excluded.summary != '' THEN excluded.summary ELSE summary END, \
             seen = min(seen, excluded.seen)",
            params![from, to],
        )?;
        tx.execute("DELETE FROM report_meta WHERE path = ?1", [from])?;
        tx.commit()?;
        Ok(())
    }

    /// Rewrite report paths starting with `from_prefix` to start with
    /// `to_prefix` instead, for files moved on disk.
    pub fn move_report_meta(&self, from_prefix: &str, to_prefix: &str) -> Result<()> {
        let len = from_prefix.chars().count() as i64;
        self.db.execute(
            "UPDATE OR REPLACE report_meta SET path = ?2 || substr(path, ?3 + 1) \
             WHERE substr(path, 1, ?3) = ?1",
            params![from_prefix, to_prefix, len],
        )?;
        Ok(())
    }

    /// Drop what drovr knows about a report whose file is gone.
    pub fn forget_report(&self, path: &str) -> Result<()> {
        self.db
            .execute("DELETE FROM report_meta WHERE path = ?1", [path])?;
        Ok(())
    }

    pub fn mark_report_seen(&self, path: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO report_meta (path, ts, seen) VALUES (?1, ?2, 1) ON CONFLICT(path) DO UPDATE SET seen = 1",
            params![path, now()],
        )?;
        Ok(())
    }

    pub fn mark_all_reports_seen(&self) -> Result<()> {
        self.db
            .execute("UPDATE report_meta SET seen = 1 WHERE seen = 0", [])?;
        Ok(())
    }

    // -- notes (a per-group blackboard) ---------------------------------------

    pub fn set_note(&self, group: &str, key: &str, value: &str, author: &str) -> Result<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO notes (group_name, key, value, author, ts) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![group, key, value, author, now()],
        )?;
        Ok(())
    }

    pub fn notes(&self, group: &str) -> Result<Vec<Note>> {
        let mut stmt = self.db.prepare(
            "SELECT key, value, author, ts FROM notes WHERE group_name = ?1 ORDER BY key",
        )?;
        let rows = stmt.query_map([group], |r| {
            Ok(Note {
                key: r.get(0)?,
                value: r.get(1)?,
                author: r.get(2)?,
                ts: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn updates_a_pending_items_text() {
        let dir = std::env::temp_dir().join(format!("drovr-item-text-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let st = Store::open(&dir.join("t.db")).unwrap();
        let a = st
            .add_item("x", "quick_win", "t", "b", &[], &serde_json::json!({}))
            .unwrap();
        let b = st
            .add_item("x", "quick_win", "t", "b", &[], &serde_json::json!({}))
            .unwrap();
        st.resolve_item(b, "answered", "ok").unwrap();
        st.update_item_text(a, "t2", "b2").unwrap();
        st.update_item_text(b, "t2", "b2").unwrap();
        let (a, b) = (st.item(a).unwrap().unwrap(), st.item(b).unwrap().unwrap());
        assert_eq!((a.title.as_str(), a.body.as_str()), ("t2", "b2"));
        assert_eq!((b.title.as_str(), b.body.as_str()), ("t", "b"));
    }

    fn temp_store(name: &str) -> (Store, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("drovr-{name}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        (Store::open(&dir.join("t.db")).unwrap(), dir)
    }

    #[test]
    fn a_database_from_before_context_gets_its_columns() {
        let dir = std::env::temp_dir().join(format!("drovr-old-ctx-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.db");
        {
            let db = rusqlite::Connection::open(&path).unwrap();
            db.execute_batch(
                "CREATE TABLE agents (name TEXT PRIMARY KEY, group_name TEXT NOT NULL DEFAULT '', \
                 role TEXT NOT NULL DEFAULT 'solo', backend TEXT NOT NULL DEFAULT 'headless', \
                 harness TEXT NOT NULL DEFAULT 'claude', run_state TEXT NOT NULL DEFAULT 'idle', \
                 status TEXT NOT NULL DEFAULT '', cwd TEXT NOT NULL DEFAULT '', session_id TEXT NOT NULL DEFAULT '', \
                 pane TEXT NOT NULL DEFAULT '', ticket TEXT NOT NULL DEFAULT '', task TEXT NOT NULL DEFAULT '', \
                 pid INTEGER NOT NULL DEFAULT 0, runs INTEGER NOT NULL DEFAULT 0, cost_usd REAL NOT NULL DEFAULT 0, \
                 created REAL NOT NULL, updated REAL NOT NULL, stage TEXT NOT NULL DEFAULT '', model TEXT NOT NULL DEFAULT ''); \
                 INSERT INTO agents (name, created, updated) VALUES ('old', 0, 0);",
            )
            .unwrap();
        }
        let st = Store::open(&path).unwrap();
        let a = st.agent("old").unwrap().unwrap();
        assert_eq!(
            (a.context_tokens, a.context_window, a.context_baseline),
            (0, 0, 0)
        );
        assert_eq!(a.effort, "");
        st.add_agent(&Agent {
            name: "new".into(),
            effort: "high".into(),
            ..Agent::default()
        })
        .unwrap();
        assert_eq!(st.agent("new").unwrap().unwrap().effort, "high");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn context_keeps_the_sessions_starting_point_until_reset() {
        let (st, dir) = temp_store("ctx");
        st.add_agent(&Agent {
            name: "api".into(),
            ..Default::default()
        })
        .unwrap();
        // A session drovr didn't start fresh has no starting point.
        st.set_context("api", 40_000, Some(1_000_000)).unwrap();
        st.set_context("api", 90_000, None).unwrap();
        let a = st.agent("api").unwrap().unwrap();
        assert_eq!(
            (a.context_tokens, a.context_window, a.context_baseline),
            (90_000, 1_000_000, 0)
        );
        // After a checkpoint, the fresh session's first figure is its start.
        st.reset_context("api").unwrap();
        let a = st.agent("api").unwrap().unwrap();
        assert_eq!((a.context_tokens, a.context_window), (0, 0));
        st.set_context("api", 12_000, Some(200_000)).unwrap();
        st.set_context("api", 50_000, None).unwrap();
        let a = st.agent("api").unwrap().unwrap();
        assert_eq!((a.context_tokens, a.context_baseline), (50_000, 12_000));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn queued_messages_until_read() {
        let dir = std::env::temp_dir().join(format!("drovr-queue-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let st = Store::open(&dir.join("t.db")).unwrap();
        let a = st.send("human", "api", "first", "g").unwrap();
        st.send("tests", "api", "from a peer", "g").unwrap();
        let b = st.send("human", "api", "second", "g").unwrap();
        st.send("human", "tests", "not for api", "g").unwrap();
        let bodies = |v: Vec<Message>| v.into_iter().map(|m| m.body).collect::<Vec<_>>();
        assert_eq!(bodies(st.queued("api").unwrap()), ["first", "second"]);

        // Taken back before it's read; another agent's can't be.
        assert!(st.unqueue("api", b).unwrap());
        assert!(!st.unqueue("tests", a).unwrap());
        assert_eq!(bodies(st.queued("api").unwrap()), ["first"]);

        // Once read it's no longer queued, and can't be taken back.
        st.mark_read("api", a).unwrap();
        assert!(st.queued("api").unwrap().is_empty());
        assert!(!st.unqueue("api", a).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn review_store(name: &str) -> (Store, std::path::PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("drovr-review-prs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        (Store::open(&dir.join("t.db")).unwrap(), dir)
    }

    fn pr(n: i64) -> ReviewPr {
        ReviewPr {
            key: format!("https://github.com/acme/api/pull/{n}"),
            url: format!("https://github.com/acme/api/pull/{n}"),
            owner: "acme".into(),
            repo: "api".into(),
            number: n,
            title: "T".into(),
            author: "alice".into(),
            source: "#c".into(),
            status: "new".into(),
            offered_ts: now(),
            ..Default::default()
        }
    }

    #[test]
    fn upserting_a_review_pr_keeps_its_status_and_agent() {
        let (st, dir) = review_store("upsert");
        st.upsert_review_pr(&pr(1)).unwrap();
        st.set_review_pr_status(&pr(1).key, "dispatched", Some("rv-1"))
            .unwrap();
        let before = st.review_pr(&pr(1).key).unwrap().unwrap();
        assert_eq!(
            (before.status.as_str(), before.agent.as_str()),
            ("dispatched", "rv-1")
        );
        assert!(before.decided_ts > 0.0);

        let mut again = pr(1);
        again.title = "Renamed".into();
        again.source = "team acme/sre".into();
        again.offered_ts = 1.0;
        st.upsert_review_pr(&again).unwrap();
        let after = st.review_pr(&pr(1).key).unwrap().unwrap();
        assert_eq!(after.title, "Renamed");
        assert_eq!(after.source, "team acme/sre");
        assert_eq!(
            (after.status.as_str(), after.agent.as_str()),
            ("dispatched", "rv-1")
        );
        assert_eq!(after.offered_ts, before.offered_ts);
        assert_eq!(after.decided_ts, before.decided_ts);
        assert!(st.review_pr("nope").unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_open_review_prs_are_listed() {
        let (st, dir) = review_store("open");
        for n in 1..=4 {
            st.upsert_review_pr(&pr(n)).unwrap();
        }
        st.set_review_pr_status(&pr(2).key, "dispatched", Some("a"))
            .unwrap();
        st.set_review_pr_status(&pr(3).key, "dismissed", None)
            .unwrap();
        st.set_review_pr_status(&pr(4).key, "closed", None).unwrap();
        let keys = |open| {
            st.review_prs(open)
                .unwrap()
                .into_iter()
                .map(|p| p.number)
                .collect::<Vec<_>>()
        };
        let mut open = keys(true);
        open.sort();
        assert_eq!(open, [1, 2]);
        assert_eq!(keys(false).len(), 4);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_state_is_written_without_touching_the_status() {
        let (st, dir) = review_store("live");
        st.upsert_review_pr(&pr(1)).unwrap();
        st.update_review_pr_live(&pr(1).key, "OPEN", true, "failure", "APPROVED", "COMMENTED")
            .unwrap();
        let p = st.review_pr(&pr(1).key).unwrap().unwrap();
        assert_eq!(
            (
                p.pr_state.as_str(),
                p.draft,
                p.ci.as_str(),
                p.review_decision.as_str(),
                p.my_review.as_str()
            ),
            ("OPEN", true, "failure", "APPROVED", "COMMENTED")
        );
        assert!(p.checked_ts > 0.0);
        assert_eq!(p.status, "new");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pruning_drops_only_old_decided_rows() {
        let (st, dir) = review_store("prune");
        for n in 1..=4 {
            st.upsert_review_pr(&pr(n)).unwrap();
        }
        st.set_review_pr_status(&pr(2).key, "dismissed", None)
            .unwrap();
        st.set_review_pr_status(&pr(3).key, "closed", None).unwrap();
        st.set_review_pr_status(&pr(4).key, "dispatched", Some("a"))
            .unwrap();
        // Nothing is older than a cutoff in the past.
        st.prune_review_prs(now() - 1000.0).unwrap();
        assert_eq!(st.review_prs(false).unwrap().len(), 4);
        // Open rows are never pruned, however old.
        st.prune_review_prs(now() + 1000.0).unwrap();
        let left: Vec<i64> = st
            .review_prs(false)
            .unwrap()
            .into_iter()
            .map(|p| p.number)
            .collect();
        assert_eq!(left.len(), 2);
        assert!(left.contains(&1) && left.contains(&4));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn guarded_transitions_only_move_matching_rows() {
        let (st, dir) = review_store("guard");
        st.upsert_review_pr(&pr(1)).unwrap();
        let k = pr(1).key;
        assert_eq!(
            st.set_review_pr_status_if(&k, &["dispatched"], "closed", None)
                .unwrap(),
            0
        );
        assert_eq!(st.review_pr(&k).unwrap().unwrap().status, "new");
        assert_eq!(
            st.set_review_pr_status_if(&k, &["new"], "dispatched", None)
                .unwrap(),
            1
        );
        assert_eq!(
            st.set_review_pr_status_if(&k, &["new"], "dispatched", None)
                .unwrap(),
            0
        );
        let r = st.review_pr(&k).unwrap().unwrap();
        assert_eq!((r.status.as_str(), r.agent.as_str()), ("dispatched", ""));
        assert_eq!(
            st.set_review_pr_status_if(&k, &["dispatched"], "dispatched", Some("rv"))
                .unwrap(),
            1
        );
        assert_eq!(st.review_pr(&k).unwrap().unwrap().agent, "rv");
        assert_eq!(
            st.set_review_pr_status_if(&k, &["new", "dispatched"], "closed", None)
                .unwrap(),
            1
        );
        assert_eq!(
            st.set_review_pr_status_if("nope", &["new"], "closed", None)
                .unwrap(),
            0
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unmovable_review_items_are_resolved_once() {
        let (st, dir) = review_store("badmigrate");
        let none = st
            .add_item("drovr", "review", "R", "", &[], &serde_json::json!({}))
            .unwrap();
        let bad = st
            .add_item(
                "drovr",
                "review",
                "R",
                "",
                &[],
                &serde_json::json!({"url": "https://example.com/x"}),
            )
            .unwrap();
        let good = st
            .add_item("drovr", "review", "R", "", &[], &serde_json::json!({"url": "https://github.com/Acme/Api/pull/5/files", "title": "t"}))
            .unwrap();
        drop(st);
        let st = Store::open(&dir.join("t.db")).unwrap();
        for id in [none, bad] {
            let i = st.item(id).unwrap().unwrap();
            assert_eq!(
                (i.status.as_str(), i.answer.as_str()),
                ("answered", "Couldn't move to PRs")
            );
        }
        assert_eq!(st.item(good).unwrap().unwrap().answer, "Moved to PRs");
        let rows = st.review_prs(false).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].url, "https://github.com/Acme/Api/pull/5");
        assert_eq!(rows[0].key, "https://github.com/acme/api/pull/5");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pending_review_items_become_new_rows_on_open() {
        let (st, dir) = review_store("migrate");
        let payload = serde_json::json!({
            "url": "https://github.com/Acme/Api/pull/5", "owner": "Acme", "repo": "Api",
            "number": 5, "title": "Fix", "author": "alice", "source": "#sre"
        });
        let opts = ["Dispatch reviewer".to_string(), "Dismiss".to_string()];
        let pending = st
            .add_item("drovr", "review", "Review", "b", &opts, &payload)
            .unwrap();
        let answered = st
            .add_item("drovr", "review", "Review", "b", &opts, &payload)
            .unwrap();
        st.resolve_item(answered, "answered", "Reviewer x started")
            .unwrap();
        let other = st
            .add_item("a", "decision", "Q", "b", &[], &serde_json::json!({}))
            .unwrap();
        drop(st);

        let st = Store::open(&dir.join("t.db")).unwrap();
        let rows = st.review_prs(false).unwrap();
        assert_eq!(rows.len(), 1);
        let r = &rows[0];
        assert_eq!(r.key, "https://github.com/acme/api/pull/5");
        assert_eq!(r.status, "new");
        assert_eq!(
            (r.title.as_str(), r.author.as_str(), r.source.as_str()),
            ("Fix", "alice", "#sre")
        );
        assert_eq!(r.number, 5);
        let item = st.item(pending).unwrap().unwrap();
        assert_eq!(
            (item.status.as_str(), item.answer.as_str()),
            ("answered", "Moved to PRs")
        );
        let item = st.item(answered).unwrap().unwrap();
        assert_eq!(item.answer, "Reviewer x started");
        assert_eq!(st.item(other).unwrap().unwrap().status, "pending");
        drop(st);

        // Opening again changes nothing.
        let st = Store::open(&dir.join("t.db")).unwrap();
        assert_eq!(st.review_prs(false).unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
