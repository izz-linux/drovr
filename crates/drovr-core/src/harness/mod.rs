//! The coding-agent CLIs drovr runs agents with ("harnesses"). Everything
//! that depends on one CLI's flags or output is behind [`Harness`]: building
//! its commands, reading its run logs and costs, finding its saved sessions,
//! and attaching to one. The rest of drovr (the database, the coordination
//! MCP server, the Inbox, reports, the UI) works the same whichever runs an
//! agent. Adding a CLI means one more implementation, here.

mod claude;
mod codex;
pub mod opencode;

pub use claude::Claude;
pub use codex::Codex;
pub use opencode::OpenCode;

use crate::config::Config;
use crate::engine::Line;
use crate::sessions::SavedSession;
use crate::store::Agent;
use anyhow::{bail, Result};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

/// Claude Code, the default.
pub static CLAUDE: Claude = Claude;
/// OpenAI's Codex CLI.
pub static CODEX: Codex = Codex;
/// OpenCode.
pub static OPENCODE: OpenCode = OpenCode;

/// Every harness, the default first.
pub fn all() -> [&'static dyn Harness; 3] {
    [&CLAUDE, &CODEX, &OPENCODE]
}

/// A harness by name; empty means the default (Claude Code).
pub fn named(name: &str) -> Result<&'static dyn Harness> {
    let name = name.trim();
    if name.is_empty() {
        return Ok(&CLAUDE);
    }
    match all().into_iter().find(|h| h.name() == name) {
        Some(h) => Ok(h),
        None => bail!("unknown harness {name:?}: use claude, codex or opencode"),
    }
}

/// The tools that change files, which a build agent's reviewer can't use.
pub const EDIT_TOOLS: &[&str] = &["Edit", "Write", "MultiEdit", "NotebookEdit"];

/// Whether the agent works next to code it hasn't reviewed (a PR reviewer),
/// so its CLI shouldn't load project-level config from there.
pub fn untrusted_workspace(agent: &Agent) -> bool {
    agent.role == "pr-reviewer"
}

/// Whether the agent is a build agent's reviewer, which only reads.
pub fn read_only(agent: &Agent) -> bool {
    agent.stage == crate::config::REVIEW
}

/// drovr's own source, which a retro agent may read but not change: set
/// when the agent is a retro and `self_improve.source_dir` is. Symlinks are
/// resolved when the folder exists, so deny rules match the real path.
pub fn retro_source(cfg: &Config, agent: &Agent) -> Option<PathBuf> {
    let dir = cfg.self_improve.source_dir.trim();
    (agent.stage == "retro" && !dir.is_empty()).then(|| {
        let path = PathBuf::from(crate::config::expand_tilde(dir));
        path.canonicalize().unwrap_or(path)
    })
}

/// The tools an agent can't use: `defaults.disallowed_tools`, and for a
/// reviewer, the ones that change files.
pub fn disallowed(cfg: &Config, agent: &Agent) -> Vec<String> {
    let mut tools = cfg.defaults.disallowed_tools.clone();
    if read_only(agent) {
        for t in EDIT_TOOLS {
            if !tools.iter().any(|x| x == t) {
                tools.push(t.to_string());
            }
        }
    }
    tools
}

/// The model an agent runs on: its own (a stage's, or one you chose), else
/// the harness's configured default; empty for the CLI's own default.
pub fn model_of(h: &dyn Harness, agent: &Agent, cfg: &Config) -> String {
    if agent.model.is_empty() {
        h.model(cfg).to_string()
    } else {
        agent.model.clone()
    }
}

/// An agent's effort and where it came from: its own (picked, or its
/// stage's or job's) as "agent"; else `[effort]` by the longest prefix of its
/// model (whole id, then without `provider/`s; a `#variant` ignored) as
/// "effort"; else its CLI's default as "cli"; else empty for none.
pub fn effort_of(h: &dyn Harness, agent: &Agent, cfg: &Config) -> (String, &'static str) {
    let own = agent.effort.trim();
    if !own.is_empty() {
        return (own.to_string(), "agent");
    }
    let model = model_of(h, agent, cfg);
    let model = model.split('#').next().unwrap_or("");
    let by_prefix = |id: &str| {
        cfg.effort
            .iter()
            .filter(|(prefix, level)| {
                !id.is_empty() && !level.trim().is_empty() && id.starts_with(prefix.as_str())
            })
            .max_by_key(|(prefix, _)| prefix.len())
            .map(|(_, level)| level.trim().to_string())
    };
    if let Some(level) =
        by_prefix(model).or_else(|| by_prefix(model.rsplit('/').next().unwrap_or("")))
    {
        return (level, "effort");
    }
    match h.default_effort(cfg).trim() {
        "" => (String::new(), ""),
        level => (level.to_string(), "cli"),
    }
}

/// The CLI lookups run with: `agent_queries.harness`, else
/// `defaults.harness`.
pub fn lookup_harness(cfg: &Config) -> Result<&'static dyn Harness> {
    match cfg.agent_queries.harness.trim() {
        "" => named(&cfg.defaults.harness),
        name => named(name),
    }
}

/// The model lookups run on: `agent_queries.model` as written, else the
/// harness's own choice for lookups, else its configured model.
pub fn lookup_model(h: &dyn Harness, cfg: &Config) -> String {
    match (&cfg.agent_queries.model, h.lookup_defaults().0) {
        (Some(model), _) => model.trim().to_string(),
        (None, "") => h.model(cfg).to_string(),
        (None, model) => model.to_string(),
    }
}

/// The effort lookups run at: `agent_queries.effort` as written, else the
/// harness's own choice for lookups.
pub fn lookup_effort(h: &dyn Harness, cfg: &Config) -> String {
    match &cfg.agent_queries.effort {
        Some(effort) => effort.trim().to_string(),
        None => h.lookup_defaults().1.to_string(),
    }
}

/// An agent's harness. Agents stored before harnesses existed have none:
/// they're Claude Code agents.
pub fn of(agent: &Agent) -> &'static dyn Harness {
    named(&agent.harness).unwrap_or(&CLAUDE)
}

/// One coding-agent CLI.
pub trait Harness: Sync {
    /// Its name in the config and the database: `claude`, `codex`, `opencode`.
    fn name(&self) -> &'static str;

    /// The CLI to run, from the config.
    fn command<'a>(&self, cfg: &'a Config) -> &'a str;

    /// The model it's configured to use; empty for the CLI's own default.
    fn model<'a>(&self, cfg: &'a Config) -> &'a str;
    /// Its effort for agents with none of their own or by model.
    fn default_effort<'a>(&self, cfg: &'a Config) -> &'a str;

    /// The effort this agent's runs actually get, and where it comes from:
    /// what its header shows and its runs record.
    fn effort(&self, agent: &Agent, cfg: &Config) -> (String, &'static str);

    /// Why this agent's runs can't get its effort, when they can't.
    fn effort_skipped(&self, _agent: &Agent, _cfg: &Config) -> Option<String> {
        None
    }

    /// The model and effort lookups use when none is configured; empty for
    /// no preference.
    fn lookup_defaults(&self) -> (&'static str, &'static str) {
        ("", "")
    }

    /// Whether drovr picks the session ID before the first run. When it
    /// doesn't, the run reports one (`Event::Session`) and drovr keeps it.
    fn picks_session_id(&self) -> bool;

    // -- building the command -------------------------------------------------

    /// The CLI a headless run starts.
    fn headless_command(&self, run: &Run) -> String {
        self.command(run.cfg).to_string()
    }

    /// Arguments for a headless run, which reads its prompt from stdin and
    /// writes JSON lines to stdout.
    fn headless_args(&self, run: &Run) -> Result<Vec<String>>;

    /// Environment variables a headless run needs on top of drovr's own.
    fn headless_env(&self, run: &Run) -> Result<Vec<(String, String)>> {
        let _ = run;
        Ok(vec![])
    }

    /// Whether agents can run in herdr panes.
    fn runs_in_herdr(&self) -> bool {
        false
    }

    /// What the CLI's `status` output says about a live interactive session,
    /// or None when it doesn't report one.
    fn live_status(&self, status: &Value) -> Option<Live> {
        let _ = status;
        None
    }

    /// Arguments for starting the agent in a herdr pane.
    fn herdr_args(&self, run: &Run) -> Result<Vec<String>> {
        let _ = run;
        bail!(
            "{} agents run headless for now, not in herdr panes",
            self.label()
        )
    }

    /// The agent kind herdr knows it by (`herdr agent start --kind`).
    fn herdr_kind(&self) -> &'static str {
        self.name()
    }

    /// Environment variables the agent's pane needs before it starts; drovr
    /// exports them in the pane's shell, which herdr starts the agent from.
    fn herdr_env(&self, run: &Run) -> Result<Vec<(String, String)>> {
        let _ = run;
        Ok(vec![])
    }

    /// An interactive session's running figures, read from the CLI's own
    /// records, for CLIs with no status line to report them.
    fn session_live(&self, cfg: &Config, id: &str) -> Option<Live> {
        let _ = (cfg, id);
        None
    }

    /// Where an interactive session's record is, so a herdr agent's output
    /// shows as a headless one's does. None when the CLI keeps none drovr
    /// can read (or the session hasn't started): the pane is shown instead.
    fn transcript(&self, cfg: &Config, id: &str) -> Option<Transcript> {
        let _ = (cfg, id);
        None
    }

    /// What one entry of a session's record (`transcript`) means. Prompts
    /// you typed are `prompt` lines.
    fn parse_transcript(&self, event: &Value, run: &mut Value) -> Event {
        self.parse(event, run)
    }

    /// The newest session started in `cwd` since `since` (Unix seconds),
    /// for CLIs that name their sessions themselves: how drovr learns the
    /// session of an agent it started in a herdr pane.
    fn latest_session(&self, cfg: &Config, cwd: &str, since: f64) -> Option<String> {
        let _ = (cfg, cwd, since);
        None
    }

    // -- reading a run --------------------------------------------------------

    /// What one line of a run log means. `run` is what the harness kept
    /// from the earlier lines of the same run (null at its first line), for
    /// CLIs that report a run's figures piece by piece.
    fn parse(&self, event: &Value, run: &mut Value) -> Event;

    /// What the run that ended with `end` (an `Event::End`) cost, in US
    /// dollars, or None when the CLI doesn't report a cost. `costs` carries
    /// what earlier runs of the agent reported, in order.
    fn run_cost(&self, end: &Value, costs: &mut Costs) -> Option<f64> {
        let _ = (end, costs);
        None
    }

    /// What that run cost by model, by the names the CLI reported, or empty
    /// when it doesn't say.
    fn run_model_costs(&self, end: &Value, costs: &mut Costs) -> BTreeMap<String, f64> {
        let _ = (end, costs);
        BTreeMap::new()
    }

    /// How much context the session carried at the end of a run's `log`,
    /// in tokens, or None when the CLI doesn't say.
    fn context_tokens(&self, log: &str) -> Option<u64> {
        let _ = log;
        None
    }

    /// The context a session carries now, from what its CLI hands drovr's
    /// per-step hook (`drovr hook context`): tokens, and the window when it
    /// says. None when this CLI has no such hook or the input can't be read.
    fn step_context(&self, hook_input: &Value) -> Option<(u64, Option<u64>)> {
        let _ = hook_input;
        None
    }

    // -- lookups --------------------------------------------------------------

    /// Starts a one-off run that answers a lookup, reading its prompt from
    /// stdin. No one is there to answer prompts, so a CLI that can't check
    /// every tool call with drovr first (`Server::lookup`) must refuse.
    fn lookup_start(&self, lookup: &Lookup) -> Result<LookupStart> {
        let _ = lookup;
        bail!(
            "{} can't run lookups yet: set agent_queries.harness to claude or opencode",
            self.label()
        )
    }

    /// What one line of a lookup's output means. `state` is what the harness
    /// kept from its earlier lines (null at the first).
    fn lookup_event(&self, line: &Value, state: &mut Value) -> LookupEvent {
        let _ = (line, state);
        LookupEvent::Skip
    }

    // -- finding sessions -----------------------------------------------------

    /// The CLI's own transcript of a session, which Code review and the
    /// terminal read for the folders an agent worked in.
    fn session_file(&self, id: &str) -> Option<PathBuf> {
        let _ = id;
        None
    }

    /// A saved session by ID, to start an agent from.
    fn find_session(&self, id: &str) -> Result<SavedSession> {
        let _ = id;
        bail!(
            "{} agents can't start from an existing session",
            self.label()
        )
    }

    /// The most recently used saved sessions, newest first.
    fn recent_sessions(&self, limit: usize) -> Vec<SavedSession> {
        let _ = limit;
        vec![]
    }

    // -- attaching ------------------------------------------------------------

    /// The command line (without a `cd`) that opens the agent's session
    /// interactively, already shell-quoted.
    fn attach_command(&self, run: &Run) -> Result<String>;

    /// How the UI and messages name it.
    fn label(&self) -> &'static str;
}

/// An interactive session's record.
pub enum Transcript {
    /// A file that only grows, read as JSON lines (Claude Code's).
    File(PathBuf),
    /// The whole record so far, as JSON events (OpenCode's, from its
    /// database).
    Events(Vec<Value>),
}

/// Whether a run starts a session, continues the agent's, or continues a
/// copy of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Session {
    New,
    Resume,
    Fork,
}

/// What starting a run needs.
pub struct Run<'a> {
    pub cfg: &'a Config,
    pub agent: &'a Agent,
    /// drovr's CLI, which is each agent's MCP server.
    pub cli: PathBuf,
    /// drovr's data folder, passed to the MCP server.
    pub home: PathBuf,
    /// The MCP config file drovr wrote for the agent (Claude Code reads it).
    pub mcp_config: PathBuf,
    /// The agent's own folder, where a harness can write the files its CLI
    /// reads (OpenCode's config and plugin).
    pub dir: PathBuf,
    /// The system prompt drovr wrote for the agent.
    pub system_prompt: PathBuf,
    /// Where a herdr start's Claude Code settings go.
    pub settings_file: PathBuf,
    pub session: Session,
}

/// What starting a lookup needs.
pub struct Lookup<'a> {
    pub cfg: &'a Config,
    /// drovr's CLI, which answers the lookup's permission prompts.
    pub cli: PathBuf,
    /// drovr's data folder.
    pub home: PathBuf,
    /// The lookup's own folder, for the files its CLI reads.
    pub dir: PathBuf,
    pub cwd: PathBuf,
    /// The folder an Ask is about, whose files it may read.
    pub folder: Option<PathBuf>,
    pub model: String,
    pub effort: String,
}

/// How a lookup's CLI starts.
#[derive(Debug)]
pub struct LookupStart {
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    /// A file that exists once drovr's permission check is in place, for a
    /// CLI that would run tools unchecked if it didn't load: a lookup that
    /// starts answering without it is stopped.
    pub check: Option<PathBuf>,
}

/// What one line of a lookup's output means.
#[derive(Debug, Clone, PartialEq)]
pub enum LookupEvent {
    /// The model has the prompt, and hasn't called a tool yet.
    Answering,
    /// What it's doing, to show while it runs.
    Progress(String),
    Answer(String),
    Failed(String),
    Skip,
}

/// What one line of a run log means.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// Lines to show in the agent's output.
    Lines(Vec<Line>),
    /// The session this run belongs to.
    Session(String),
    /// The run ended. `{is_error, session_id, total_cost_usd, duration_ms,
    /// num_turns, input_tokens, output_tokens, tokens: {input, output,
    /// cache_read, cache_write}, models: [..]}`, each null when the harness
    /// doesn't report it. `input_tokens`/`output_tokens` are shown in the
    /// run's last line; `tokens` and `models` go to the record.
    End(Value),
    /// Nothing to show.
    Skip,
}

/// What each session reported in total so far, for CLIs that report a
/// running total (Claude Code's `total_cost_usd` covers the whole session,
/// and every resumed run reports it again).
#[derive(Default)]
pub struct Costs(HashMap<String, f64>);

/// An interactive session's running figures.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Live {
    pub session: String,
    pub total_cost_usd: f64,
    pub context_tokens: u64,
    /// The model's context window, when the CLI says.
    pub context_window: Option<u64>,
    pub model: String,
}

impl Costs {
    /// What a run added to its session's running `total`.
    pub fn added(&mut self, session: &str, total: f64) -> f64 {
        match self.0.insert(session.to_string(), total) {
            // A lower total means a new count (a new or forked session).
            Some(before) if total >= before => total - before,
            _ => total,
        }
    }
}

fn line(kind: &str, text: String) -> Line {
    Line {
        kind: kind.into(),
        text,
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    pub fn agent(session: &str) -> Agent {
        Agent {
            name: "api".into(),
            session_id: session.into(),
            ..Agent::default()
        }
    }

    pub fn with<T>(a: &Agent, session: Session, f: impl FnOnce(&Run) -> T) -> T {
        with_config(a, session, Config::default(), f)
    }

    /// A lookup's start, with its own folder.
    pub fn lookup(
        h: &dyn Harness,
        cfg: &Config,
        folder: Option<&str>,
        model: &str,
        effort: &str,
    ) -> (Result<LookupStart>, PathBuf) {
        static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("drovr-lookup-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let start = h.lookup_start(&Lookup {
            cfg,
            cli: "/opt/drovr".into(),
            home: "/data/drovr".into(),
            dir: dir.clone(),
            cwd: folder.unwrap_or("/Users/you").into(),
            folder: folder.map(PathBuf::from),
            model: model.into(),
            effort: effort.into(),
        });
        (start, dir)
    }

    pub fn with_config<T>(
        a: &Agent,
        session: Session,
        cfg: Config,
        f: impl FnOnce(&Run) -> T,
    ) -> T {
        // Each call its own file: tests run in parallel, and a shared one
        // could be read while another test is rewriting it.
        static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("drovr-harness-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let system = dir.join(format!("system-{n}.md"));
        std::fs::write(&system, "You are \"api\".\nLine two.").unwrap();
        let run = Run {
            cfg: &cfg,
            agent: a,
            cli: "/opt/drovr".into(),
            home: "/data/drovr".into(),
            mcp_config: "/data/drovr/agents/api/mcp.json".into(),
            dir: dir.join(format!("agent-{n}")),
            system_prompt: system,
            settings_file: dir.join(format!("settings-{n}.json")),
            session,
        };
        f(&run)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::testing::{agent, with};

    #[test]
    fn an_agents_effort_comes_from_it_then_its_model_then_its_cli() {
        let mut cfg = Config::default();
        let on = |model: &str, effort: &str, harness: &str| Agent {
            model: model.into(),
            effort: effort.into(),
            harness: harness.into(),
            ..agent("s")
        };
        let gpt = "cloudflare-ai-gateway/openai/gpt-6.2-sol";
        // Nothing set: no effort, as before.
        assert_eq!(
            effort_of(of(&on(gpt, "", "opencode")), &on(gpt, "", "opencode"), &cfg),
            (String::new(), "")
        );
        // Each CLI's default.
        cfg.defaults.effort = "medium".into();
        cfg.opencode.effort = "low".into();
        cfg.codex.effort = "high".into();
        for (harness, want) in [("claude", "medium"), ("opencode", "low"), ("codex", "high")] {
            let a = on("", "", harness);
            assert_eq!(
                effort_of(of(&a), &a, &cfg),
                (want.to_string(), "cli"),
                "{harness}"
            );
        }
        // By model, over the CLI's: longest prefix, by the whole id or
        // without its provider/s, ignoring a #variant.
        cfg.effort.insert("gpt-6".into(), "high".into());
        cfg.effort.insert("gpt-6.2-sol".into(), "xhigh".into());
        cfg.effort
            .insert("cloudflare-ai-gateway/openai/gpt-6.2".into(), "max".into());
        for (model, want) in [
            (gpt, "max"),
            ("openai/gpt-6.2-sol#low", "xhigh"),
            ("gpt-6.1-sol", "high"),
            ("claude-haiku-5-5", "low"),
        ] {
            let a = on(model, "", "opencode");
            assert_eq!(effort_of(of(&a), &a, &cfg).0, want, "{model}");
        }
        let a = on("claude-haiku-5-5", "", "opencode");
        assert_eq!(effort_of(of(&a), &a, &cfg).1, "cli");
        let a = on(gpt, "", "opencode");
        assert_eq!(effort_of(of(&a), &a, &cfg).1, "effort");
        // The agent's own (picked, or from its stage or job) wins.
        let a = on(gpt, "none", "opencode");
        assert_eq!(effort_of(of(&a), &a, &cfg), ("none".to_string(), "agent"));
        // No model on the agent: the CLI's default model is matched.
        cfg.opencode.model = "x/gpt-6.2-sol".into();
        let a = on("", "", "opencode");
        assert_eq!(effort_of(of(&a), &a, &cfg).0, "xhigh");
    }

    #[test]
    fn a_reviewer_cant_change_files_in_any_harness() {
        let reviewer = Agent {
            stage: crate::config::REVIEW.into(),
            ..agent("s1")
        };
        let builder = Agent {
            stage: "build".into(),
            ..agent("s1")
        };
        let flag = |args: &[String], name: &str| {
            args.iter()
                .position(|a| a == name)
                .map(|i| args[i + 1].clone())
        };
        let claude = |a: &Agent| {
            with(a, Session::New, |r| {
                named("claude").unwrap().headless_args(r).unwrap()
            })
        };
        assert_eq!(
            flag(&claude(&reviewer), "--disallowedTools").as_deref(),
            Some("Edit,Write,MultiEdit,NotebookEdit")
        );
        assert_eq!(flag(&claude(&builder), "--disallowedTools"), None);
        let codex = |a: &Agent| {
            with(a, Session::New, |r| {
                named("codex").unwrap().headless_args(r).unwrap()
            })
        };
        assert_eq!(flag(&codex(&reviewer), "-s").as_deref(), Some("read-only"));
        assert_eq!(
            flag(&codex(&builder), "-s").as_deref(),
            Some("workspace-write")
        );
        let opencode = |a: &Agent| {
            with(a, Session::New, |r| {
                let env = named("opencode").unwrap().headless_env(r).unwrap();
                let text = std::fs::read_to_string(&env[0].1).unwrap();
                serde_json::from_str::<Value>(&text).unwrap()
            })
        };
        assert_eq!(
            opencode(&reviewer)["permissions"],
            serde_json::json!([{ "action": "*", "resource": "**", "effect": "ask" }, { "action": "edit", "resource": "*", "effect": "deny" }])
        );
        assert_eq!(
            opencode(&builder)["permissions"],
            serde_json::json!([{ "action": "*", "resource": "**", "effect": "ask" }])
        );
    }

    #[test]
    fn a_retro_reads_but_cant_write_the_source_in_any_harness() {
        use crate::harness::testing::with_config;
        let mut cfg = Config::default();
        cfg.self_improve.source_dir = "/src/drovr".into();
        let retro = Agent {
            stage: "retro".into(),
            ..agent("s1")
        };
        let other = agent("s1");
        let flag = |args: &[String], name: &str| {
            args.iter()
                .position(|a| a == name)
                .map(|i| args[i + 1].clone())
        };
        let claude = |a: &Agent| {
            with_config(a, Session::New, cfg.clone(), |r| {
                named("claude").unwrap().headless_args(r).unwrap()
            })
        };
        let args = claude(&retro);
        assert_eq!(flag(&args, "--add-dir").as_deref(), Some("/src/drovr"));
        let settings: Value = serde_json::from_str(&flag(&args, "--settings").unwrap()).unwrap();
        assert_eq!(
            settings["permissions"]["deny"],
            serde_json::json!(["Edit(//src/drovr/**)"])
        );
        let args = claude(&other);
        assert_eq!(flag(&args, "--add-dir"), None);
        let settings: Value = serde_json::from_str(&flag(&args, "--settings").unwrap()).unwrap();
        assert!(settings.get("permissions").is_none());

        let codex = |a: &Agent, sandbox: &str| {
            let mut cfg = cfg.clone();
            cfg.codex.sandbox = sandbox.into();
            with_config(a, Session::New, cfg, |r| {
                named("codex").unwrap().headless_args(r).unwrap()
            })
        };
        for sandbox in ["workspace-write", "danger-full-access"] {
            let args = codex(&retro, sandbox);
            assert_eq!(flag(&args, "-s").as_deref(), Some("workspace-write"));
            assert!(!args.iter().any(|a| a == "danger-full-access"), "{args:?}");
            assert!(!args.iter().any(|a| a == "--add-dir"), "{args:?}");
            assert!(
                !args
                    .iter()
                    .any(|a| a.contains("writable_roots") && a.contains("/src/drovr")),
                "{args:?}"
            );
        }
        assert_eq!(
            flag(&codex(&other, "danger-full-access"), "-s").as_deref(),
            Some("danger-full-access")
        );

        let opencode = |a: &Agent| {
            with_config(a, Session::New, cfg.clone(), |r| {
                let env = named("opencode").unwrap().headless_env(r).unwrap();
                let text = std::fs::read_to_string(&env[0].1).unwrap();
                serde_json::from_str::<Value>(&text).unwrap()
            })
        };
        assert_eq!(
            opencode(&retro)["permissions"],
            serde_json::json!([{ "action": "*", "resource": "**", "effect": "ask" }, { "action": "edit", "resource": "/src/drovr/**", "effect": "deny" }])
        );
        assert_eq!(
            opencode(&other)["permissions"],
            serde_json::json!([{ "action": "*", "resource": "**", "effect": "ask" }])
        );
    }

    #[test]
    fn a_retros_source_is_resolved_through_symlinks() {
        use crate::harness::testing::with_config;
        let base = std::env::temp_dir().join(format!("drovr-retro-src-{}", std::process::id()));
        let real = base.join("real");
        let link = base.join("link");
        std::fs::create_dir_all(&real).unwrap();
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let real = real.canonicalize().unwrap();
        let mut cfg = Config::default();
        cfg.self_improve.source_dir = link.display().to_string();
        let retro = Agent {
            stage: "retro".into(),
            ..agent("s1")
        };
        assert_eq!(retro_source(&cfg, &retro), Some(real.clone()));
        let args = with_config(&retro, Session::New, cfg, |r| {
            named("claude").unwrap().headless_args(r).unwrap()
        });
        let at = |name: &str| args.iter().position(|a| a == name).unwrap();
        assert_eq!(args[at("--add-dir") + 1], real.display().to_string());
        let settings: Value = serde_json::from_str(&args[at("--settings") + 1]).unwrap();
        assert_eq!(
            settings["permissions"]["deny"],
            serde_json::json!([format!("Edit(/{}/**)", real.display())])
        );
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn the_builder_runs_clean() {
        use crate::harness::testing::with_config;
        let mut cfg = Config::default();
        cfg.claude.command = "wrapper.sh".into();
        cfg.claude.extra_args = vec!["--work-flag".into()];
        cfg.defaults.permission_mode = "acceptEdits".into();
        cfg.defaults.max_budget_usd = 50.0;
        cfg.defaults.model = "work-model".into();
        cfg.memory.dir = "/work/memory".into();
        cfg.stages
            .models
            .insert(crate::self_improve::STAGE.into(), "retro-picked".into());
        let builder = Agent {
            stage: crate::self_improve::STAGE.into(),
            role: "pr-reviewer".into(),
            model: "retro-picked".into(),
            ..agent("s1")
        };
        let flag = |args: &[String], name: &str| {
            args.iter()
                .position(|a| a == name)
                .map(|i| args[i + 1].clone())
        };
        let run = |cfg: Config| {
            with_config(&builder, Session::New, cfg, |r| {
                (
                    CLAUDE.headless_command(r),
                    CLAUDE.headless_args(r).unwrap(),
                    CLAUDE.attach_command(r).is_err(),
                )
            })
        };
        let (command, args, no_attach) = run(cfg.clone());
        assert_eq!(command, "claude");
        assert!(no_attach);
        assert_eq!(flag(&args, "--max-budget-usd").as_deref(), Some("10"));
        assert_eq!(flag(&args, "--permission-mode").as_deref(), Some("default"));
        assert_eq!(
            flag(&args, "--permission-prompt-tool").as_deref(),
            Some("mcp__drovr__approve")
        );
        assert_eq!(flag(&args, "--model"), None);
        for absent in ["--work-flag", "--settings"] {
            assert!(!args.iter().any(|a| a == absent), "{absent}: {args:?}");
        }
        // Only $CLAUDE_CONFIG_DIR/settings.json: not the worktree's own.
        assert_eq!(
            args.iter().filter(|a| *a == "--setting-sources").count(),
            1,
            "{args:?}"
        );
        assert_eq!(flag(&args, "--setting-sources").as_deref(), Some("user"));
        assert_eq!(flag(&args, "--session-id").as_deref(), Some("s1"));
        assert!(args.iter().any(|a| a == "--mcp-config"), "{args:?}");
        assert!(args.iter().any(|a| a == "--strict-mcp-config"), "{args:?}");

        cfg.self_improve.model = "claude-personal".into();
        let (_, args, _) = run(cfg);
        assert_eq!(flag(&args, "--model").as_deref(), Some("claude-personal"));

        let other = with_config(&agent("s1"), Session::New, Config::default(), |r| {
            CLAUDE.headless_command(r)
        });
        assert_eq!(other, Config::default().claude.command);
    }

    #[test]
    fn a_reviewers_disallowed_tools_add_to_yours() {
        let mut cfg = Config::default();
        cfg.defaults.disallowed_tools = vec!["WebFetch".into(), "Write".into()];
        let reviewer = Agent {
            stage: crate::config::REVIEW.into(),
            ..agent("s1")
        };
        assert_eq!(
            disallowed(&cfg, &reviewer),
            ["WebFetch", "Write", "Edit", "MultiEdit", "NotebookEdit"]
        );
        assert_eq!(disallowed(&cfg, &agent("s1")), ["WebFetch", "Write"]);
    }

    #[test]
    fn finds_harnesses_by_name() {
        assert_eq!(named("").unwrap().name(), "claude");
        assert_eq!(named("codex").unwrap().name(), "codex");
        assert_eq!(named("opencode").unwrap().name(), "opencode");
        assert!(named("gemini").is_err());
        let old = Agent::default();
        assert_eq!(of(&old).name(), "claude");
    }

    #[test]
    fn lookups_follow_the_default_harness() {
        for (default, queries, opencode_model, want) in [
            ("claude", "", "", ("claude", "haiku", "low")),
            (
                "claude",
                "model = \"\"\neffort = \"\"",
                "",
                ("claude", "", ""),
            ),
            ("opencode", "", "x/y", ("opencode", "x/y", "")),
            (
                "opencode",
                "model = \"g/gpt-6-luna\"\neffort = \"medium\"",
                "x/y",
                ("opencode", "g/gpt-6-luna", "medium"),
            ),
            (
                "codex",
                "harness = \"claude\"",
                "",
                ("claude", "haiku", "low"),
            ),
            (
                "opencode",
                "harness = \"  \"",
                "x/y",
                ("opencode", "x/y", ""),
            ),
            (
                "claude",
                "harness = \" opencode \"",
                "x/y",
                ("opencode", "x/y", ""),
            ),
        ] {
            let cfg = crate::config::parse(&format!(
                "[defaults]\nharness = {default:?}\n[opencode]\nmodel = {opencode_model:?}\n[agent_queries]\n{queries}\n"
            ))
            .unwrap();
            let h = lookup_harness(&cfg).unwrap();
            assert_eq!(
                (
                    h.name(),
                    lookup_model(h, &cfg).as_str(),
                    lookup_effort(h, &cfg).as_str()
                ),
                want,
                "{default} {queries}"
            );
        }
        let mut cfg = Config::default();
        cfg.agent_queries.harness = "nope".into();
        let e = lookup_harness(&cfg).err().unwrap().to_string();
        assert!(e.contains("unknown harness"), "{e}");
    }

    #[test]
    fn codex_refuses_lookups() {
        let (start, _) = crate::harness::testing::lookup(&CODEX, &Config::default(), None, "", "");
        assert_eq!(
            start.err().unwrap().to_string(),
            "Codex can't run lookups yet: set agent_queries.harness to claude or opencode"
        );
    }

    #[test]
    fn counts_each_runs_own_cost() {
        let mut c = Costs::default();
        let r = |c: &mut Costs, s: &str, t: f64| {
            CLAUDE
                .run_cost(
                    &serde_json::json!({ "session_id": s, "total_cost_usd": t }),
                    c,
                )
                .unwrap()
        };
        // Resumed runs report the session's running total.
        assert!((r(&mut c, "a", 0.71) - 0.71).abs() < 1e-9);
        assert!((r(&mut c, "a", 0.80) - 0.09).abs() < 1e-9);
        assert!((r(&mut c, "a", 6.49) - 5.69).abs() < 1e-9);
        // A different session counts from its own start.
        assert!((r(&mut c, "b", 1.00) - 1.00).abs() < 1e-9);
        assert!((r(&mut c, "a", 6.50) - 0.01).abs() < 1e-9);
        // A total that went down started over.
        assert!((r(&mut c, "a", 0.20) - 0.20).abs() < 1e-9);
        // Codex reports tokens, not a cost.
        assert_eq!(
            CODEX.run_cost(&serde_json::json!({ "total_cost_usd": null }), &mut c),
            None
        );
    }
}
