//! Agent lifecycle: start, prompt, stop, wake, and read output.
//!
//! Two backends:
//! - `headless`: each prompt is a detached `claude -p --output-format stream-json`
//!   run that resumes the agent's session. Runs survive the app closing; a
//!   wrapper calls `drovr hook finished <agent>` when one exits.
//! - `herdr`: an interactive Claude Code session in a herdr pane, driven
//!   through the herdr CLI (templates in config).

use crate::config::{expand_tilde, home, Config};
use crate::harness::{self, Costs, Event, Harness, Run, Session, Transcript};
use crate::ledger;
use crate::prompts;
use crate::shell::{self, quote};
use crate::store::{Agent, Item, Store};
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Auto-wakes allowed per agent in ten minutes, so two agents messaging each
/// other can't loop forever on your API bill.
const WAKE_LIMIT: usize = 15;

/// Longest prompt typed straight into a herdr pane; longer ones go via a file.
const HERDR_INLINE_MAX: usize = 600;

/// How long a new herdr pane's shell gets to reach its prompt.
const HERDR_READY_WAIT: Duration = Duration::from_secs(15);
const HERDR_READY_POLL: Duration = Duration::from_millis(500);

/// How long herdr gets to answer after `herdr.launch` starts it.
#[cfg(not(test))]
const HERDR_LAUNCH_WAIT: Duration = Duration::from_secs(20);
#[cfg(test)]
const HERDR_LAUNCH_WAIT: Duration = Duration::from_secs(1);

/// herdr can still report an agent as idle just after it's been prompted, so
/// a run this new, in seconds, isn't over yet.
const HERDR_RUN_SETTLE: f64 = 5.0;

/// What drovr has counted of a herdr agent's cost.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct HerdrRun {
    session: String,
    total: f64,
    run_cost: f64,
    started: f64,
    /// When drovr last started the agent in a pane: a CLI that names its
    /// own sessions starts one after this.
    opened: f64,
    /// What herdr last said the agent was doing (`blocked`: waiting for
    /// you in its pane).
    status: String,
}

/// Save what an agent's status line was given, for `refresh_herdr` to read.
pub fn save_status_line(name: &str, status: &str) -> Result<()> {
    if !valid_name(name) {
        bail!("no agent named {name}");
    }
    let dir = home().join("agents").join(name);
    std::fs::create_dir_all(&dir)?;
    let partial = dir.join("status-line.json.tmp");
    std::fs::write(&partial, status)?;
    std::fs::rename(partial, dir.join("status-line.json"))?;
    Ok(())
}

pub struct Engine {
    pub store: Store,
    pub cfg: Config,
    cli: PathBuf,
    /// Where a self-improvement builder's personal key is read from.
    pub keychain: Arc<dyn crate::self_improve::Keychain>,
}

type EnvVars = Vec<(String, String)>;

/// The real Keychain, except in unit tests, which never reach it.
fn default_keychain() -> Arc<dyn crate::self_improve::Keychain> {
    #[cfg(test)]
    return Arc::new(crate::self_improve::testing::FakeKeychain(None));
    #[cfg(not(test))]
    Arc::new(crate::self_improve::MacKeychain)
}

/// The CLI a run starts. Unit tests never start a real agent CLI.
fn launchable(command: String) -> String {
    if cfg!(test) && matches!(command.as_str(), "claude" | "codex" | "opencode") {
        return "true".into();
    }
    command
}

/// What drovr's MCP server runs with, on top of the run's environment. A
/// builder's commands never see your SSH agent, but its MCP server, which
/// signs and pushes its commits as you, does.
fn mcp_env(agent: &Agent, ssh_auth_sock: Option<String>) -> Value {
    let mut env = json!({ "DROVR_HOME": home().display().to_string() });
    if let Some(sock) = ssh_auth_sock.filter(|_| agent.stage == crate::self_improve::STAGE) {
        env["SSH_AUTH_SOCK"] = json!(sock);
    }
    env
}

/// The only inherited variables a builder's run keeps; it starts from an
/// empty environment. `DROVR_CONFIG` and `XDG_CONFIG_HOME` let its MCP
/// server and hooks read the config the app does.
const BUILDER_PASS_THROUGH: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "TMPDIR",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TERM",
    "DROVR_CONFIG",
    "XDG_CONFIG_HOME",
];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct NewAgent {
    pub name: String,
    pub group: String,
    pub role: String,
    pub backend: String,
    /// `claude` or `codex`; empty for `defaults.harness`.
    pub harness: String,
    pub cwd: String,
    pub ticket: String,
    pub task: String,
    /// Start from this existing Claude Code session instead of a new one.
    pub resume_session: String,
    /// With `resume_session`: continue in a copy (`--fork-session`) and leave
    /// the original untouched.
    pub fork: bool,
    /// Its stage in the ticket workflow; empty outside it.
    pub stage: String,
    /// The model to run on; empty for the configured default (for a
    /// stage agent, `stages.models.<stage>`).
    pub model: String,
    /// The effort to run at; empty for the stage's, the model's or the CLI's.
    pub effort: String,
    /// With no ticket: the agent first writes and creates one for its task
    /// (with `jira.ticket_skill`), then takes it with `set_ticket`.
    pub create_ticket: bool,
    /// What you want in that ticket: "a bug, assigned to me, in the current
    /// sprint".
    pub ticket_notes: String,
}

/// How to hand a ticket off (see `Engine::dispatch`). Empty fields take
/// the defaults: the ticket's key as the name, `defaults.*` for the rest.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Dispatch {
    /// `solo`, `group` (a new group with a lead) or `existing`.
    pub mode: String,
    /// The new agent's or group's name.
    pub name: String,
    pub cwd: String,
    pub backend: String,
    pub harness: String,
    /// The agent's model (the lead's, for a group).
    pub model: String,
    /// The agent's effort (the lead's, for a group); empty for the default.
    pub effort: String,
    /// Your notes for the agent, added to the ticket.
    pub notes: String,
    /// With `existing`: the group, and the agent in it (empty: its lead).
    pub group: String,
    pub target: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct NewGroup {
    pub name: String,
    /// What the group is for. The orchestrator's task, when there is one.
    pub goal: String,
    pub ticket: String,
    pub cwd: String,
    pub backend: String,
    /// The orchestrator's harness; empty for `defaults.harness`.
    pub harness: String,
    /// Existing (or new) subfolder of the plans folder; defaults to `name`.
    pub plans_dir: String,
    /// Start a `<name>-lead` orchestrator.
    pub lead: bool,
    /// The orchestrator's model; empty for the harness's default.
    pub model: String,
    /// The orchestrator's effort; empty for its model's or its CLI's.
    pub effort: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Line {
    /// run | prompt | text | tool | result | final | error | raw
    pub kind: String,
    pub text: String,
}

/// The model a new agent runs on: the one picked for it, else its stage's
/// (`stages.models`), else empty for the harness's default.
fn agent_model(cfg: &Config, picked: &str, stage: &str) -> String {
    match (picked.trim(), stage) {
        ("", "") => String::new(),
        ("", stage) => cfg.stages.model(stage).to_string(),
        (m, _) => m.to_string(),
    }
}

/// A new agent's effort: the one picked for it, else its stage's
/// (`stages.efforts`), else empty for its model's or its CLI's.
fn agent_effort(cfg: &Config, picked: &str, stage: &str) -> String {
    match (picked.trim(), stage) {
        ("", stage) => cfg.stages.effort(stage).to_string(),
        (e, _) => e.to_string(),
    }
}

/// The model a lead's new worker asks for. One the lead names wins. A worker
/// that starts without your approval (`orchestrator.auto_spawn`) runs on the
/// lead's model; a stage agent, or one you approve in the Inbox, gets its
/// default unless you pick one there.
fn worker_model(lead: &Agent, auto_spawn: bool, stage: &str, asked: &str) -> String {
    let asked = asked.trim();
    if !asked.is_empty() {
        asked.to_string()
    } else if auto_spawn && stage.is_empty() {
        lead.model.clone()
    } else {
        String::new()
    }
}

/// `key=value` typed in an approval ("Approve model=<name> effort=<level>").
fn picked(answer: &str, key: &str) -> Option<String> {
    let (_, rest) = answer.split_once(&format!("{key}="))?;
    rest.split_whitespace()
        .next()
        .filter(|v| !v.contains('='))
        .map(String::from)
}

/// The model in an approval like "Approve model=<name>", if one was typed.
pub(crate) fn picked_model(answer: &str) -> Option<String> {
    picked(answer, "model")
}

/// The effort in an approval like "Approve effort=<level>", if one was typed.
pub(crate) fn picked_effort(answer: &str) -> Option<String> {
    picked(answer, "effort")
}

/// What a new agent's Effort picker offers.
#[derive(Debug, Clone, Default, Serialize)]
pub struct EffortChoices {
    /// The model's levels; empty when it doesn't reason; None when unknown
    /// (type one).
    pub levels: Option<Vec<String>>,
    /// What it runs at if you leave it on Default, and where that comes
    /// from (see `harness::effort_of`).
    pub default: String,
    pub source: String,
}

/// Claude Code's `--effort` levels, for Claude models the catalogue lacks.
const CLAUDE_EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// Find the `drovr` CLI that agents' MCP configs and run wrappers call.
pub fn locate_cli() -> PathBuf {
    if let Some(p) = std::env::var_os("DROVR_BIN") {
        return PathBuf::from(p);
    }
    if let Ok(exe) = std::env::current_exe() {
        if exe.file_name().is_some_and(|n| n == "drovr") {
            return exe;
        }
        if let Some(dir) = exe.parent() {
            for candidate in ["drovr", "drovr-cli"] {
                let p = dir.join(candidate);
                if p.exists() {
                    return p;
                }
            }
        }
    }
    PathBuf::from("drovr")
}

pub fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_lowercase())
        && name.len() <= 40
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// A typed name as drovr stores it: macOS capitalizes the first letter and
/// people type spaces, so lowercase it and turn runs of spaces into one `-`.
/// Anything else is left for `valid_name` to reject, not guessed at.
pub fn normalize_name(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join("-")
        .to_lowercase()
}

pub fn slug(text: &str) -> String {
    let s: String = text
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let s: String = s.chars().take(30).collect();
    if s.starts_with(|c: char| c.is_ascii_lowercase()) {
        s
    } else {
        format!("a-{s}")
    }
}

/// Inbox commands running in this process, so one can't start twice.
static RUNNING_COMMANDS: std::sync::Mutex<Vec<i64>> = std::sync::Mutex::new(Vec::new());

struct RunningCommand(i64);

impl RunningCommand {
    fn claim(id: i64) -> Result<RunningCommand> {
        let mut running = RUNNING_COMMANDS.lock().unwrap_or_else(|e| e.into_inner());
        if running.contains(&id) {
            bail!("command #{id} is already running");
        }
        running.push(id);
        Ok(RunningCommand(id))
    }
}

impl Drop for RunningCommand {
    fn drop(&mut self) {
        let mut running = RUNNING_COMMANDS.lock().unwrap_or_else(|e| e.into_inner());
        running.retain(|r| *r != self.0);
    }
}

fn pid_alive(pid: i64) -> bool {
    pid > 0 && unsafe { libc::kill(pid as i32, 0) } == 0
}

/// Whether `pid` is still this agent's run wrapper. After a reboot, process
/// IDs are reused, so a live pid alone could be some unrelated process.
fn run_alive(pid: i64, agent: &str) -> bool {
    if !pid_alive(pid) {
        return false;
    }
    match std::process::Command::new("ps")
        .args(["-o", "command=", "-p", &pid.to_string()])
        .output()
    {
        Ok(out) => String::from_utf8_lossy(&out.stdout).contains(&format!("hook finished {agent}")),
        // Can't tell; trust the pid.
        Err(_) => true,
    }
}

/// Wait up to 5 seconds for a stopped run's process group to exit, then
/// kill what's left, so the next run doesn't share its session with it.
fn wait_for_group(pid: i64) {
    let gone = || unsafe { libc::killpg(pid as i32, 0) } != 0;
    for _ in 0..50 {
        if gone() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    unsafe { libc::killpg(pid as i32, libc::SIGKILL) };
}

/// The first session a run's log announces, even if its last line was cut off.
fn announced_session(harness: &dyn harness::Harness, log: &Path) -> Option<String> {
    let log = std::fs::read_to_string(log).ok()?;
    let mut state = Value::Null;
    log.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find_map(|v| match harness.parse(&v, &mut state) {
            Event::Session(id) if !id.is_empty() => Some(id),
            _ => None,
        })
}

const RESUME_TEXT: &str = "[drovr] Your previous run was interrupted (drovr or the machine restarted). Pick up where you left off.";

/// Search a JSON value for the first string under any of `keys`.
pub fn find_key(v: &Value, keys: &[&str]) -> Option<String> {
    match v {
        Value::Object(map) => {
            for k in keys {
                if let Some(s) = map.get(*k).and_then(|x| {
                    x.as_str()
                        .map(String::from)
                        .or_else(|| (x.is_number()).then(|| x.to_string()))
                }) {
                    return Some(s);
                }
            }
            map.values().find_map(|x| find_key(x, keys))
        }
        Value::Array(items) => items.iter().find_map(|x| find_key(x, keys)),
        _ => None,
    }
}

fn git_in(dir: &Path, args: &str) -> Result<shell::Output> {
    shell::sh(
        &format!("git {args}"),
        Some(dir),
        None,
        Duration::from_secs(60),
    )
}

/// The repo's shared `.git` folder, the same for all its worktrees.
fn git_common_dir(dir: &Path) -> Option<PathBuf> {
    let out = git_in(dir, "rev-parse --path-format=absolute --git-common-dir").ok()?;
    out.ok()
        .then(|| PathBuf::from(out.stdout.trim()))
        .and_then(|p| std::fs::canonicalize(p).ok())
}

/// A worktree for agent `name` in `<root>/<name>`, on branch `drovr/<name>`.
/// An agent removed and started again under the same name picks up its old
/// branch, or its old worktree if that's still there. Outside a git repo the
/// agent just works in `cwd`.
fn make_worktree(root: &Path, cwd: &str, name: &str) -> Result<String> {
    let Some(repo) = git_common_dir(Path::new(cwd)) else {
        return Ok(cwd.to_string());
    };
    let dir = root.join(name);
    let shown = dir.display().to_string();
    if dir.exists() {
        if git_common_dir(&dir).as_ref() == Some(&repo) {
            return Ok(shown);
        }
        bail!("{shown} already exists and isn't a worktree of this repo; remove it or pick another name");
    }
    // Forget worktrees whose folders were deleted, so their branch is free.
    let _ = git_in(Path::new(cwd), "worktree prune");
    let branch = format!("drovr/{name}");
    let has_branch = git_in(
        Path::new(cwd),
        &format!(
            "rev-parse --verify --quiet {}",
            quote(&format!("refs/heads/{branch}"))
        ),
    )?
    .ok();
    let args = if has_branch {
        format!("worktree add {} {}", quote(&shown), quote(&branch))
    } else {
        format!("worktree add -b {} {}", quote(&branch), quote(&shown))
    };
    git_in(Path::new(cwd), &args)?.into_stdout("git worktree add")?;
    Ok(shown)
}

/// Remove an agent's worktree if it has nothing uncommitted (git refuses
/// otherwise). The branch stays either way. Returns what was left behind.
fn remove_worktree(dir: &Path, name: &str) -> String {
    let Some(main) = git_common_dir(dir).and_then(|c| c.parent().map(Path::to_path_buf)) else {
        return String::new();
    };
    let removed = git_in(
        &main,
        &format!("worktree remove {}", quote(&dir.display().to_string())),
    )
    .is_ok_and(|o| o.ok());
    if removed {
        format!("Its worktree was removed; branch drovr/{name} keeps its commits.")
    } else {
        format!(
            "Its worktree {} has uncommitted changes, so it was kept, with branch drovr/{name}.",
            dir.display()
        )
    }
}

/// Remove a PR reviewer's folder: its `pr` worktree and branch, uncommitted
/// files and all, then the folder around them. It never holds work worth
/// keeping.
fn remove_pr_worktree(dir: &Path, name: &str) -> String {
    let pr = dir.join("pr");
    if let Some(main) = git_common_dir(&pr).and_then(|c| c.parent().map(Path::to_path_buf)) {
        let _ = git_in(
            &main,
            &format!(
                "worktree remove --force {}",
                quote(&pr.display().to_string())
            ),
        );
        let _ = std::fs::remove_dir_all(dir);
        let _ = git_in(
            &main,
            &format!("branch -D {}", quote(&format!("drovr/{name}"))),
        );
        let _ = git_in(&main, "worktree prune");
    } else {
        let _ = std::fs::remove_dir_all(dir);
    }
    "Its worktree and branch were removed.".into()
}

/// Whether a git remote URL (https or ssh) points at GitHub's `owner/repo`.
pub(crate) fn remote_is(url: &str, owner: &str, repo: &str) -> bool {
    let url = url.trim().to_lowercase();
    let url = url.strip_suffix(".git").unwrap_or(&url);
    let Some(i) = url.find("github.com") else {
        return false;
    };
    let rest = &url[i + "github.com".len()..];
    let Some(path) = rest.strip_prefix('/').or_else(|| rest.strip_prefix(':')) else {
        return false;
    };
    path.trim_end_matches('/') == format!("{}/{}", owner.to_lowercase(), repo.to_lowercase())
}

/// The clone's first remote that points at `owner/repo`. The clone must be
/// a repo of its own, not a folder inside another one. Remote URLs are read
/// from the config as written, before any `insteadOf` rewriting.
fn pr_remote(clone: &Path, owner: &str, repo: &str) -> Result<String> {
    let top = git_in(clone, "rev-parse --show-toplevel")?;
    let same = top.ok()
        && std::fs::canonicalize(top.stdout.trim()).ok() == std::fs::canonicalize(clone).ok();
    if !same {
        bail!(
            "{} isn't a git clone; remove it or set review.repos_dir",
            clone.display()
        );
    }
    let out = git_in(clone, "config --get-regexp '^remote\\..*\\.url$'")?;
    for line in out.stdout.lines() {
        let Some((key, url)) = line.split_once(' ') else {
            continue;
        };
        let name = key
            .strip_prefix("remote.")
            .and_then(|k| k.strip_suffix(".url"));
        if let Some(name) = name.filter(|_| remote_is(url, owner, repo)) {
            return Ok(name.to_string());
        }
    }
    bail!(
        "{} has no remote for {owner}/{repo}; add one or set review.repos_dir",
        clone.display()
    )
}

/// A worker's name: `<group>-<name>`, cut to fit the 40-character limit.
fn worker_name(group: &str, name: &str) -> String {
    let base = slug(name);
    let full = if base.starts_with(&format!("{group}-")) {
        base
    } else {
        format!("{group}-{base}")
    };
    full.chars()
        .take(40)
        .collect::<String>()
        .trim_end_matches(['-', '_'])
        .to_string()
}

/// `v` as it is, or as a shortened JSON string when it's longer than `max`.
pub(crate) fn clip(v: &Value, max: usize) -> Value {
    let text = v.to_string();
    if text.len() <= max {
        v.clone()
    } else {
        Value::String(truncate(&text, max))
    }
}

/// The most the standing instructions and the skills they link may take.
pub const STANDING_CAP: usize = 60_000;
const STANDING_FILE_CAP: usize = 20_000;

/// One file in the standing instructions: an instruction file, or a skill it links.
struct StandingItem {
    name: String,
    path: String,
    /// The file name a skill is linked from; None for an instruction file.
    from: Option<String>,
    /// False for a link that can't name a skill.
    valid: bool,
}

impl StandingItem {
    fn read(&self) -> std::io::Result<String> {
        if !self.valid {
            return Err(std::io::ErrorKind::NotFound.into());
        }
        std::fs::read_to_string(&self.path)
    }
}

fn standing_items(cfg: &Config) -> Vec<StandingItem> {
    let linked = crate::skills::linked(cfg);
    let dir = crate::skills::skills_dir(cfg);
    let mut items = vec![];
    for file in &cfg.defaults.instructions {
        let path = crate::config::expand_tilde(file);
        let raw_name = std::path::Path::new(&path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.clone());
        // A skill's file is SKILL.md; its folder is the name that means something.
        let name = if raw_name == "SKILL.md" {
            std::path::Path::new(&path)
                .parent()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| raw_name.clone())
        } else {
            raw_name.clone()
        };
        items.push(StandingItem {
            name,
            path,
            from: None,
            valid: true,
        });
        for (_, skill) in linked.iter().filter(|(from, _)| from == file) {
            let valid = crate::skills::valid_name(skill);
            items.push(StandingItem {
                name: skill.clone(),
                path: dir.join(skill).join("SKILL.md").display().to_string(),
                from: Some(raw_name.clone()),
                valid,
            });
        }
    }
    items
}

/// The characters the instruction files and linked skills would take, each
/// capped as in the prompt.
pub fn standing_size(cfg: &Config) -> usize {
    standing_items(cfg)
        .iter()
        .filter_map(|i| i.read().ok())
        .map(|raw| {
            prompts::instruction_text(&raw)
                .chars()
                .count()
                .min(STANDING_FILE_CAP)
        })
        .sum()
}

pub(crate) fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        format!(
            "{}… ({} chars)",
            s.chars().take(max).collect::<String>(),
            s.chars().count()
        )
    }
}

impl Engine {
    pub fn open() -> Result<Engine> {
        Ok(Engine {
            store: Store::open_default()?,
            cfg: Config::load()?,
            cli: locate_cli(),
            keychain: default_keychain(),
        })
    }

    pub fn with(store: Store, cfg: Config, cli: PathBuf) -> Engine {
        Engine {
            store,
            cfg,
            cli,
            keychain: default_keychain(),
        }
    }

    pub fn with_keychain(self, keychain: Arc<dyn crate::self_improve::Keychain>) -> Engine {
        Engine { keychain, ..self }
    }

    pub fn agent(&self, name: &str) -> Result<Agent> {
        self.store
            .agent(name)?
            .ok_or_else(|| anyhow!("no agent named {name}"))
    }

    /// Where to read what an agent did: its Claude Code session, and the
    /// logs of drovr's headless runs.
    pub fn transcripts(&self, agent: &Agent) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = harness::of(agent)
            .session_file(&agent.session_id)
            .into_iter()
            .collect();
        let runs = home().join("agents").join(&agent.name).join("runs");
        out.extend(
            (1..=agent.runs)
                .map(|r| runs.join(format!("{r}.jsonl")))
                .filter(|p| p.is_file()),
        );
        out
    }

    /// Where a terminal for this agent should open: the repo or worktree it
    /// worked in most recently, else its working directory.
    pub fn workspace(&self, name: &str) -> Result<String> {
        let a = self.agent(name)?;
        Ok(crate::review::roots(&a.cwd, &self.transcripts(&a))
            .into_iter()
            .next()
            .unwrap_or(a.cwd))
    }

    /// The git repos an agent worked in, with their changes.
    pub fn review(&self, name: &str) -> Result<Vec<crate::review::Repo>> {
        let a = self.agent(name)?;
        // The repo holding the plans folder (often ~/.claude) is every
        // agent's: show only the part this one worked in.
        let shared = [
            self.cfg.reports.path(),
            crate::config::user_home().join(".claude"),
        ];
        Ok(crate::review::repos(&a.cwd, &self.transcripts(&a), &shared))
    }

    /// What an agent's headless runs cost, from their logs. Claude Code and
    /// OpenCode report a cost; Codex reports tokens.
    fn total_cost(&self, agent: &Agent) -> f64 {
        self.run_costs(agent)
            .into_iter()
            .map(|(_, cost)| cost)
            .sum()
    }

    /// Each headless run's session and what the run cost, in order.
    fn run_costs(&self, agent: &Agent) -> Vec<(String, f64)> {
        let harness = harness::of(agent);
        let dir = home().join("agents").join(&agent.name).join("runs");
        let mut costs = Costs::default();
        (1..=agent.runs)
            .filter_map(|r| std::fs::read_to_string(dir.join(format!("{r}.jsonl"))).ok())
            .filter_map(|log| run_end(&log, harness))
            .map(|end| {
                let cost = harness.run_cost(&end, &mut costs).unwrap_or(0.0);
                (end["session_id"].as_str().unwrap_or("").to_string(), cost)
            })
            .collect()
    }

    /// What the last headless run cost by model, where its CLI says.
    fn last_model_costs(&self, agent: &Agent) -> BTreeMap<String, f64> {
        let harness = harness::of(agent);
        let dir = home().join("agents").join(&agent.name).join("runs");
        let mut costs = Costs::default();
        let mut last = BTreeMap::new();
        for run in 1..=agent.runs {
            last = std::fs::read_to_string(dir.join(format!("{run}.jsonl")))
                .ok()
                .and_then(|log| run_end(&log, harness))
                .map(|end| harness.run_model_costs(&end, &mut costs))
                .unwrap_or_default();
        }
        last
    }

    pub(crate) fn agent_dir(&self, name: &str) -> PathBuf {
        let dir = home().join("agents").join(name);
        let _ = std::fs::create_dir_all(dir.join("runs"));
        dir
    }

    fn mcp_config(&self, agent: &Agent) -> Result<PathBuf> {
        let name = agent.name.as_str();
        let path = self.agent_dir(name).join("mcp.json");
        let cfg = json!({
            "mcpServers": {
                "drovr": {
                    "type": "stdio",
                    "command": self.cli.display().to_string(),
                    "args": ["mcp", "--agent", name],
                    "env": mcp_env(agent, std::env::var("SSH_AUTH_SOCK").ok()),
                }
            }
        });
        std::fs::write(&path, serde_json::to_string_pretty(&cfg)?)?;
        Ok(path)
    }

    /// Whether the agent works a ticket in stages: the workflow is on and its
    /// group was created with it on.
    pub(crate) fn staged(&self, agent: &Agent) -> bool {
        self.cfg.workflow.enabled
            && !agent.group_name.is_empty()
            && self
                .store
                .group(&agent.group_name)
                .ok()
                .flatten()
                .is_some_and(|g| g.workflow)
    }

    fn system_prompt_file(&self, agent: &Agent) -> Result<PathBuf> {
        let group = if agent.group_name.is_empty() {
            None
        } else {
            self.store.group(&agent.group_name)?
        };
        let peers = if agent.group_name.is_empty() {
            vec![]
        } else {
            self.store.agents(Some(&agent.group_name))?
        };
        let plans_dir = match &group {
            Some(g) => self
                .cfg
                .reports
                .path()
                .join(g.plans_folder())
                .display()
                .to_string(),
            None => String::new(),
        };
        let mut text = prompts::system_prompt(
            agent,
            group.as_ref(),
            &peers,
            self.cfg.orchestrator.max_workers,
            &plans_dir,
            &self.cfg.your_name(),
            self.cfg
                .workflow
                .enabled
                .then_some(self.cfg.stages.order.as_slice()),
        );
        if self.cfg.stages.review && self.staged(agent) {
            // A reviewer's name is its builder's, maybe cut short, so find
            // the builder the other way round.
            let pair = if agent.stage == crate::config::REVIEW {
                peers
                    .iter()
                    .find(|p| crate::config::reviewer_name(&p.name) == agent.name)
                    .map(|p| p.name.clone())
                    .unwrap_or_default()
            } else {
                crate::config::reviewer_name(&agent.name)
            };
            text += &crate::config::personalize(
                &prompts::review_prompt(agent, &pair, &self.cfg.stages.review_skill),
                &self.cfg.your_name(),
            );
        }
        text += &prompts::budget_prompt(agent, self.budget_of(agent).as_ref());
        // A builder hears nothing of your work setup.
        let builder = agent.stage == crate::self_improve::STAGE;
        if self.cfg.datadog.pup && !builder {
            text += &crate::config::personalize(crate::datadog::PROMPT, &self.cfg.your_name());
        }
        // Only Claude Code has auto memory.
        if harness::of(agent).name() == "claude" && !builder {
            text += &crate::config::personalize(
                &crate::memory::prompt(&self.cfg, agent),
                &self.cfg.your_name(),
            );
        }
        if !builder {
            text += &self.standing_instructions();
            let index = crate::skills::index(&self.cfg, 4_000);
            if !index.is_empty() {
                text += "\n";
                text += &index;
            }
        }
        let path = self.agent_dir(&agent.name).join("system.md");
        std::fs::write(&path, text)?;
        Ok(path)
    }

    /// `defaults.instructions` as a prompt section, read fresh on every run,
    /// each file followed by the skills it links.
    fn standing_instructions(&self) -> String {
        let items = standing_items(&self.cfg);
        if items.is_empty() {
            return String::new();
        }
        let you = self.cfg.your_name();
        let mut out = crate::config::personalize(
            &format!(
                "\n## Standing instructions\n\n{you} wants these followed in all your work. They override any general habits.\n"
            ),
            &you,
        );
        let mut used = 0;
        for item in items {
            let name = &item.name;
            match item.read() {
                Ok(raw) => {
                    let body = truncate(&prompts::instruction_text(&raw), STANDING_FILE_CAP);
                    used += body.chars().count();
                    if used > STANDING_CAP {
                        out += "\n- drovr left out the rest: standing instructions are capped at 60,000 characters.\n";
                        break;
                    }
                    out += &format!("\n### {name}\n\n{body}\n");
                }
                Err(e) => match &item.from {
                    Some(from) => {
                        out += &format!(
                            "\n### {name}\n\n- drovr couldn't find skill {name} (linked from {from}). Tell {you}.\n"
                        );
                    }
                    None => {
                        out += &format!(
                            "\n### {name}\n\n- drovr couldn't read {} ({e}). Tell {you}.\n",
                            item.path
                        );
                    }
                },
            }
        }
        out
    }

    fn make_worktree(&self, cwd: &str, name: &str) -> Result<String> {
        make_worktree(&home().join("worktrees"), cwd, name)
    }

    // -- lifecycle ------------------------------------------------------------

    pub fn start_agent(&self, mut spec: NewAgent) -> Result<Agent> {
        spec.name = normalize_name(&spec.name);
        if !valid_name(&spec.name) {
            bail!("agent names are up to 40 lowercase letters, digits, - and _, starting with a letter (got {:?})", spec.name);
        }
        if self.store.agent(&spec.name)?.is_some() {
            bail!("an agent named {} already exists", spec.name);
        }
        if !spec.group.is_empty() && self.store.group(&spec.group)?.is_none() {
            bail!("there's no group named {}", spec.group);
        }
        let backend = if spec.backend.is_empty() {
            self.cfg.defaults.backend.clone()
        } else {
            spec.backend.clone()
        };
        let harness = harness::named(if spec.harness.is_empty() {
            &self.cfg.defaults.harness
        } else {
            &spec.harness
        })?;
        if backend == "herdr" && !harness.runs_in_herdr() {
            bail!(
                "{} agents run headless for now, not in herdr panes",
                harness.label()
            );
        }
        let resumed = match spec.resume_session.trim() {
            "" => None,
            id => Some(harness.find_session(id)?),
        };
        // `claude --resume` only finds a session from the directory it ran in.
        let mut cwd = match (&resumed, spec.cwd.is_empty()) {
            (Some(s), true) => s.cwd.clone(),
            (_, true) => self.cfg.default_cwd(),
            (_, false) => expand_tilde(&spec.cwd),
        };
        if !Path::new(&cwd).is_dir() {
            bail!("working directory {cwd} does not exist");
        }
        // A retro works in its own folder under the plans, never a worktree;
        // a reviewer works in its builder's.
        if self.cfg.defaults.worktrees
            && resumed.is_none()
            && spec.stage != "retro"
            && spec.stage != crate::self_improve::STAGE
            && spec.stage != crate::config::REVIEW
            && spec.role != "pr-reviewer"
        {
            cwd = self.make_worktree(&cwd, &spec.name)?;
        }
        let agent = Agent {
            name: spec.name.clone(),
            group_name: spec.group.clone(),
            role: match (spec.role.as_str(), spec.group.is_empty()) {
                ("", true) => "solo".into(),
                ("", false) => "worker".into(),
                (role, _) => role.into(),
            },
            backend,
            harness: harness.name().into(),
            run_state: "idle".into(),
            cwd,
            // Codex and OpenCode name the session when the first run starts.
            session_id: match &resumed {
                Some(s) => s.id.clone(),
                None if harness.picks_session_id() => uuid::Uuid::new_v4().to_string(),
                None => String::new(),
            },
            ticket: spec.ticket.clone(),
            task: spec.task.clone(),
            stage: spec.stage.clone(),
            model: agent_model(&self.cfg, &spec.model, &spec.stage),
            effort: agent_effort(&self.cfg, &spec.effort, &spec.stage),
            ..Agent::default()
        };
        self.store.add_agent(&agent)?;
        self.record(
            &agent.name,
            "agent_started",
            json!({
                "backend": agent.backend,
                "harness": agent.harness,
                "stage": agent.stage,
                "model": harness::model_of(harness, &agent, &self.cfg),
                "cwd": agent.cwd,
                "task": truncate(&spec.task, 4000),
                "resumed_session": resumed.as_ref().map(|s| s.id.clone()),
            }),
        );
        if resumed.is_some() {
            // Marks the session as existing; "fork" makes the first run copy it.
            std::fs::write(
                self.agent_dir(&agent.name).join("resumed"),
                if spec.fork { "fork" } else { "same" },
            )?;
        }
        let task = match (&resumed, spec.task.trim().is_empty()) {
            (Some(_), true) => format!(
                "[drovr] You're now running inside drovr as agent `{}`, with drovr's MCP tools for coordinating with other agents and with me. Continue the work from this conversation.",
                agent.name
            ),
            _ => spec.task.clone(),
        };
        let task = if spec.create_ticket && agent.ticket.trim().is_empty() {
            format!("{}{task}", self.ticket_first(&spec.ticket_notes))
        } else {
            task
        };
        if agent.backend == "herdr" {
            if let Err(e) = self.start_herdr(&Agent {
                task: task.clone(),
                ..agent.clone()
            }) {
                self.store.set_agent(&agent.name, "run_state", "error")?;
                self.store.set_agent(
                    &agent.name,
                    "status",
                    &format!("herdr start failed: {e:#}"),
                )?;
                return Err(e);
            }
        } else {
            self.prompt(&agent.name, &task)?;
        }
        let agent = self.agent(&agent.name)?;
        if self.reviewed(&agent) {
            // The build agent is running either way; its lead hears if its
            // reviewer couldn't start.
            if let Err(e) = self.start_reviewer(&agent) {
                self.record(
                    &agent.name,
                    "reviewer_failed",
                    json!({ "error": e.to_string() }),
                );
                if let Some(lead) = self.lead_of(&agent.group_name) {
                    let _ = self.store.send(
                        "drovr",
                        &lead.name,
                        &format!("{}'s reviewer didn't start: {e}", agent.name),
                        "",
                    );
                }
            }
        }
        Ok(agent)
    }

    /// Whether a build agent gets a reviewer: `stages.review` is on and it
    /// works its ticket in stages.
    fn reviewed(&self, agent: &Agent) -> bool {
        self.cfg.stages.review
            && agent.stage == "build"
            && agent.role == "worker"
            && self.staged(agent)
    }

    /// Start a build agent's reviewer, in the builder's folder, on
    /// `stages.models.review`.
    fn start_reviewer(&self, builder: &Agent) -> Result<Agent> {
        let name = crate::config::reviewer_name(&builder.name);
        let task = format!(
            "You review `{builder}`'s work on this ticket as it builds. Read the ticket, the handoffs and the blueprint in the plans folder now so you know what it's building, then end your turn: `{builder}` messages you when it has something for you to review.\n\n`{builder}`'s task:\n\n{task}",
            builder = builder.name,
            task = builder.task,
        );
        self.start_agent(NewAgent {
            name,
            group: builder.group_name.clone(),
            role: "worker".into(),
            backend: builder.backend.clone(),
            harness: builder.harness.clone(),
            cwd: builder.cwd.clone(),
            ticket: builder.ticket.clone(),
            task,
            stage: crate::config::REVIEW.into(),
            ..NewAgent::default()
        })
    }

    /// Start a reviewer for a PR that's waiting in the PRs view, and mark
    /// it dispatched. The row stays `new` if the reviewer can't start.
    pub fn dispatch_pr(&self, key: &str) -> Result<Agent> {
        let row = self
            .store
            .review_pr(key)?
            .ok_or_else(|| anyhow!("no PR {key} to review"))?;
        let what = format!("{}/{}#{}", row.owner, row.repo, row.number);
        // Claim the row first, so two dispatches never start two reviewers.
        // `dispatched` with no agent yet means the reviewer is starting.
        if self
            .store
            .set_review_pr_status_if(key, &["new"], "dispatched", None)?
            == 0
        {
            bail!("{what} was already dispatched or dismissed");
        }
        let agent = match self.dispatch_review(&row.url) {
            Ok(agent) => agent,
            Err(e) => {
                let _ = self
                    .store
                    .set_review_pr_status_if(key, &["dispatched"], "new", None);
                return Err(e);
            }
        };
        let named = self.store.set_review_pr_status_if(
            key,
            &["dispatched"],
            "dispatched",
            Some(&agent.name),
        );
        if !matches!(named, Ok(1)) {
            // Dismissed while it started: nothing is left running.
            let _ = self.remove(&agent.name);
            bail!("{what} was dismissed while its reviewer started");
        }
        Ok(agent)
    }

    /// Hide a PR from the PRs view. Its reviewer, if it has one, is removed.
    pub fn dismiss_pr(&self, key: &str) -> Result<()> {
        let row = self
            .store
            .review_pr(key)?
            .ok_or_else(|| anyhow!("no PR {key} to dismiss"))?;
        if !row.agent.is_empty() && self.store.agent(&row.agent)?.is_some() {
            self.remove(&row.agent)?;
        }
        self.store.set_review_pr_status(key, "dismissed", None)
    }

    /// `dispatch_review` for a link you typed: the PR is tracked as dispatched too.
    pub fn review_url(&self, url: &str) -> Result<Agent> {
        let agent = self.dispatch_review(url)?;
        let key = crate::pr_review::key(url);
        if self.store.review_pr(&key)?.is_none() {
            let (owner, repo, number) = crate::pr_review::parse(url).unwrap_or_default();
            self.store.upsert_review_pr(&crate::store::ReviewPr {
                key: key.clone(),
                url: crate::pr_review::canonical(url).unwrap_or_else(|| url.to_string()),
                owner,
                repo,
                number: number as i64,
                source: crate::pr_review::BY_HAND.into(),
                status: "new".into(),
                offered_ts: crate::store::now(),
                ..Default::default()
            })?;
        }
        self.store
            .set_review_pr_status(&key, "dispatched", Some(&agent.name))?;
        Ok(agent)
    }

    /// Start a reviewer for a PR: a solo agent in its own worktree at the
    /// PR's head commit, in the local clone (cloned first if it's missing).
    pub fn dispatch_review(&self, url: &str) -> Result<Agent> {
        static DISPATCH: Mutex<()> = Mutex::new(());
        let (owner, repo, number) = crate::pr_review::parse(url).ok_or_else(|| {
            anyhow!("{url} isn't a GitHub PR link like https://github.com/o/r/pull/1")
        })?;
        let url = &format!("https://github.com/{owner}/{repo}/pull/{number}");
        for part in [&owner, &repo] {
            let plain = part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
            if part.is_empty() || !plain || part.starts_with(['-', '.']) {
                bail!("{url} has an owner or repo name drovr won't use as a folder");
            }
        }
        if !self.cfg.review.allows(&owner) {
            bail!("{owner} isn't in review.owners, so drovr won't review {url}");
        }
        let _one = DISPATCH.lock().unwrap_or_else(|e| e.into_inner());
        let repos = match self.cfg.review.repos_dir.trim() {
            "" => PathBuf::from(self.cfg.default_cwd()),
            dir => PathBuf::from(expand_tilde(dir)),
        };
        let clone = repos.join(&repo);
        if !clone.is_dir() {
            std::fs::create_dir_all(&repos)?;
            let cmd = format!(
                "{} repo clone {} {}",
                quote(&self.cfg.watch.gh),
                quote(&format!("{owner}/{repo}")),
                quote(&clone.display().to_string())
            );
            shell::sh(&cmd, None, None, Duration::from_secs(300))?.into_stdout("gh repo clone")?;
        }
        let remote = pr_remote(&clone, &owner, &repo)?;
        // `review-<repo>-<n>`, with room left for a `-NN` suffix.
        let digits = number.to_string();
        let room = 40 - "review-".len() - 1 - digits.len() - 3;
        let stem: String = slug(&repo).chars().take(room).collect();
        let base = format!("review-{}-{digits}", stem.trim_end_matches(['-', '_']));
        // Reserve `<home>/worktrees/<name>` by creating it: whoever creates
        // it owns the name, even against another drovr process.
        let worktrees = home().join("worktrees");
        std::fs::create_dir_all(&worktrees)?;
        let mut name = String::new();
        for i in 1..1000 {
            let n = if i == 1 {
                base.clone()
            } else {
                format!("{base}-{i}")
            };
            if self.store.agent(&n)?.is_some() {
                continue;
            }
            match std::fs::create_dir(worktrees.join(&n)) {
                Ok(()) => {
                    name = n;
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
        }
        if name.is_empty() {
            bail!("couldn't find a free name for {base}");
        }
        let cwd = worktrees.join(&name);
        let tidy = |clone: &Path| {
            let _ = git_in(
                clone,
                &format!(
                    "worktree remove --force {}",
                    quote(&cwd.join("pr").display().to_string())
                ),
            );
            let _ = git_in(
                clone,
                &format!("branch -D {}", quote(&format!("drovr/{name}"))),
            );
            let _ = git_in(clone, "worktree prune");
            let _ = std::fs::remove_dir_all(&cwd);
        };
        if let Err(e) = self.make_pr_worktree(&clone, &remote, &name, number) {
            tidy(&clone);
            return Err(e);
        }
        let started = self.start_agent(NewAgent {
            name: name.clone(),
            role: "pr-reviewer".into(),
            cwd: cwd.display().to_string(),
            ticket: url.to_string(),
            task: prompts::pr_review_task(url, &self.cfg.stages.review_skill),
            model: self.cfg.stages.model(crate::config::REVIEW).to_string(),
            ..NewAgent::default()
        });
        if started.is_err() {
            tidy(&clone);
        }
        started
    }

    /// The PR's head commit, fetched from `remote`, as a worktree at
    /// `<home>/worktrees/<name>/pr` on branch `drovr/<name>`. The agent runs
    /// in the folder around it, so the PR's own agent config never loads.
    fn make_pr_worktree(&self, clone: &Path, remote: &str, name: &str, number: u64) -> Result<()> {
        let dir = home().join("worktrees").join(name).join("pr");
        let tmp = format!("refs/drovr/pr/{name}-{}", std::process::id());
        git_in(
            clone,
            &format!(
                "fetch --quiet {} {}",
                quote(remote),
                quote(&format!("+pull/{number}/head:{tmp}"))
            ),
        )?
        .into_stdout("git fetch the PR")?;
        let _ = git_in(clone, "worktree prune");
        let added = git_in(
            clone,
            &format!(
                "worktree add {} -b {} {}",
                quote(&dir.display().to_string()),
                quote(&format!("drovr/{name}")),
                quote(&tmp)
            ),
        )
        .and_then(|o| o.into_stdout("git worktree add"));
        let _ = git_in(clone, &format!("update-ref -d {}", quote(&tmp)));
        added.map(|_| ())
    }

    /// Stop a build agent's reviewer, if it has one that's still going.
    pub(crate) fn stop_reviewer(&self, builder: &str) {
        let name = crate::config::reviewer_name(builder);
        if let Ok(Some(r)) = self.store.agent(&name) {
            if r.stage == crate::config::REVIEW
                && r.run_state != "stopped"
                && self.stop(&name).is_ok()
            {
                self.record(&name, "stopped", json!({ "by": builder }));
            }
        }
    }

    /// The start of a task whose agent creates its own Jira ticket first.
    fn ticket_first(&self, notes: &str) -> String {
        let how = match self.cfg.jira.ticket_skill.trim() {
            "" => "with a clear summary, a description and acceptance criteria".to_string(),
            skill => format!("following the ticket-writing skill at `{skill}` (read it first)"),
        };
        let notes = match notes.trim() {
            "" => String::new(),
            n => format!(" {} asks for: {n}.", capitalize(&self.cfg.your_name())),
        };
        format!(
            "## First: a Jira ticket for this\n\n\
             This work has no Jira ticket yet. Before starting it, write one {how}.{notes} \
             Create it in Jira (for example with `twg jira workitem create`), then call \
             `set_ticket` with its key: drovr records your work under it from then on. \
             Then do the task.\n\n## The task\n\n"
        )
    }

    /// Take a ticket for an agent's work, say one it just created: the
    /// agent's own, and its group's when it leads one that has none.
    pub fn set_ticket(&self, me: &Agent, key: &str) -> Result<String> {
        let key = match ledger::tickets_in(key).as_slice() {
            [k] => k.clone(),
            _ => bail!("give one ticket key, like SRE-123 (got {key:?})"),
        };
        self.store.set_agent(&me.name, "ticket", &key)?;
        if me.role == "orchestrator" {
            if let Some(g) = self.store.group(&me.group_name)? {
                if g.ticket.trim().is_empty() {
                    self.store.set_group_ticket(&g.name, &key)?;
                }
            }
        }
        self.record(
            &me.name,
            "ticket_set",
            json!({ "ticket": key, "before": me.ticket }),
        );
        crate::quick_wins::on_ticket_set(self, me, &key);
        Ok(format!("your ticket is {key}"))
    }

    /// "fork" while the first run should copy a resumed session, "same" when
    /// it continues it, None for a session drovr created.
    fn resume_mode(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.agent_dir(name).join("resumed"))
            .ok()
            .map(|s| s.trim().to_string())
    }

    /// Send text to an agent. Starts a run if it's idle; if it's busy the text
    /// is queued as a message from the human, which it reads (or is woken with).
    pub fn prompt(&self, name: &str, text: &str) -> Result<String> {
        let agent = self.agent(name)?;
        if agent.backend == "herdr" {
            // After a checkpoint, the run starts a fresh session.
            if let Some(fresh) = self.take_fresh(&agent)? {
                self.herdr_close_pane(&agent);
                self.store.set_agent(name, "pane", "")?;
                self.herdr_open_session(&fresh, Session::New, Some(text))?;
                return Ok("started".into());
            }
            self.herdr_prompt(&agent, text)?;
            self.record(
                name,
                "herdr_prompt",
                json!({ "prompt": truncate(text, 4000) }),
            );
            self.herdr_begin_run(name, "resume", text)?;
            return Ok("sent".into());
        }
        match self.store.claim_run(name)? {
            Some(run) => {
                if let Err(e) = self.spawn_headless(&self.agent(name)?, run, text) {
                    self.spawn_failed(name, run, &e);
                    return Err(e);
                }
                Ok("started".into())
            }
            None => {
                self.store.send("human", name, text, &agent.group_name)?;
                Ok("queued".into())
            }
        }
    }

    /// Whether the next run starts the agent's session, continues it, or
    /// continues a copy of an adopted one.
    fn session(&self, agent: &Agent) -> Session {
        match self.resume_mode(&agent.name).as_deref() {
            Some("fork") => Session::Fork,
            Some(_) => Session::Resume,
            // Codex and OpenCode name the session when the first run starts.
            None if !harness::of(agent).picks_session_id() => {
                if agent.session_id.is_empty() {
                    Session::New
                } else {
                    Session::Resume
                }
            }
            None if self.session_logged(&agent.name) => Session::Resume,
            None => Session::New,
        }
    }

    /// Whether a run of this agent has started its Claude Code session.
    fn session_logged(&self, name: &str) -> bool {
        let runs = self.agent_dir(name).join("runs");
        std::fs::read_dir(runs)
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| {
                e.path().extension().is_some_and(|x| x == "jsonl")
                    && std::fs::read_to_string(e.path()).is_ok_and(|s| s.contains("\"session_id\""))
            })
    }

    /// What a harness needs to start `agent`: drovr's MCP config and the
    /// system prompt, written fresh so they reflect the group as it is now.
    fn run_for<'a>(&'a self, agent: &'a Agent, session: Session) -> Result<Run<'a>> {
        Ok(Run {
            cfg: &self.cfg,
            agent,
            cli: self.cli.clone(),
            home: home(),
            mcp_config: self.mcp_config(agent)?,
            dir: self.agent_dir(&agent.name),
            system_prompt: self.system_prompt_file(agent)?,
            settings_file: self.agent_dir(&agent.name).join("herdr-settings.json"),
            session,
        })
    }

    /// A claimed run that never started: nothing will call the finish hook,
    /// so end it here, where the Agents view and the record show why, and
    /// free the agent for the next prompt.
    fn spawn_failed(&self, name: &str, run: i64, e: &anyhow::Error) {
        let why = format!("{e:#}");
        let runs = self.agent_dir(name).join("runs");
        let _ = std::fs::create_dir_all(&runs);
        let _ = std::fs::write(
            runs.join(format!("{run}.err")),
            format!("drovr couldn't start the run: {why}\n"),
        );
        let _ = self.store.set_pid(name, 0);
        let _ = self.store.set_agent(name, "run_state", "error");
        self.record(
            name,
            "run_end",
            json!({ "run": run, "state": "error", "error": why }),
        );
    }

    fn spawn_headless(&self, agent: &Agent, run: i64, text: &str) -> Result<()> {
        use std::os::unix::process::CommandExt;
        let dir = self.agent_dir(&agent.name).join("runs");
        let prompt_file = dir.join(format!("{run}.prompt"));
        std::fs::write(&prompt_file, text)?;
        let harness = harness::of(agent);
        // After a checkpoint, the run starts a fresh session.
        let fresh = self.take_fresh(agent)?;
        let agent = fresh.as_ref().unwrap_or(agent);
        let session = if fresh.is_some() {
            Session::New
        } else {
            self.session(agent)
        };
        let start = self.run_for(agent, session)?;
        let command = launchable(harness.headless_command(&start));
        let args = harness.headless_args(&start)?;
        let (env, clear_env) = self.child_env(agent, harness.headless_env(&start)?)?;
        self.record(
            &agent.name,
            "run_start",
            json!({
                "run": run,
                "harness": harness.name(),
                "model": harness::model_of(harness, agent, &self.cfg),
                "effort": harness.effort(agent, &self.cfg).0,
                "effort_skipped": harness.effort_skipped(agent, &self.cfg),
                "session": format!("{session:?}").to_lowercase(),
                "prompt": truncate(text, 4000),
            }),
        );

        // Otherwise the OS error blames the command, not the folder.
        if !Path::new(&agent.cwd).is_dir() {
            bail!("working directory {} does not exist", agent.cwd);
        }
        let script = self.run_script(agent, &dir, run);
        let mut cmd = Command::new("sh");
        if clear_env {
            cmd.env_clear();
        }
        let mut child = cmd
            .arg("-c")
            .arg(script)
            .arg(&command)
            .args(&args)
            .current_dir(&agent.cwd)
            .envs(env)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .with_context(|| format!("starting {command}"))?;
        self.store.set_pid(&agent.name, child.id() as i64)?;
        // Reap the wrapper so it doesn't linger as a zombie while we're alive.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }

    /// The `sh -c` script a headless run goes through: the CLI with its
    /// prompt and logs, then `drovr hook finished`. A builder's also starts
    /// `drovr hook guard` in the run's process group, so its billing is
    /// checked however long the process that started it lives.
    fn run_script(&self, agent: &Agent, dir: &Path, run: i64) -> String {
        let f = |ext: &str| quote(&dir.join(format!("{run}.{ext}")).display().to_string());
        let cli = quote(&self.cli.display().to_string());
        let name = quote(&agent.name);
        let guard = if agent.stage == crate::self_improve::STAGE {
            format!("{cli} hook guard {name} $$ {} & ", f("jsonl"))
        } else {
            String::new()
        };
        format!(
            "{guard}\"$0\" \"$@\" < {} > {} 2> {}; echo $? > {}; exec {cli} hook finished {name}",
            f("prompt"),
            f("jsonl"),
            f("err"),
            f("exit"),
        )
    }

    /// A headless run's environment, and whether it starts from an empty one
    /// rather than on top of what drovr inherited.
    fn child_env(&self, agent: &Agent, harness_env: EnvVars) -> Result<(EnvVars, bool)> {
        let inherited = std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
            .collect();
        self.child_env_from(agent, harness_env, inherited)
    }

    /// A builder starts from an empty environment: a few basics from
    /// `inherited`, drovr's own `DROVR_HOME` (where `drovr hook finished`
    /// finds its state) and `DROVR_AGENT`, and its own Claude config folder,
    /// whose key helper gives Claude Code the personal key. None of your work
    /// setup, and not the key, reaches it.
    fn child_env_from(
        &self,
        agent: &Agent,
        harness_env: EnvVars,
        inherited: EnvVars,
    ) -> Result<(EnvVars, bool)> {
        let mut env = vec![
            ("DROVR_AGENT".to_string(), agent.name.clone()),
            ("DROVR_HOME".to_string(), home().display().to_string()),
        ];
        if agent.stage != crate::self_improve::STAGE {
            env.extend(
                crate::datadog::env(&self.cfg)
                    .into_iter()
                    .map(|(k, v)| (k.to_string(), v)),
            );
            env.extend(harness_env);
            return Ok((env, false));
        }
        env.extend(
            inherited
                .into_iter()
                .filter(|(k, _)| BUILDER_PASS_THROUGH.contains(&k.as_str())),
        );
        env.extend(crate::self_improve::builder_env(
            &self.cfg,
            self.keychain.as_ref(),
            Path::new(&agent.cwd),
            &agent.name,
        )?);
        Ok((env, true))
    }

    /// An agent's context window: the one stored from its CLI, else its
    /// model's from your overrides or models.dev.
    pub fn known_window(&self, agent: &Agent) -> Option<u64> {
        (agent.context_window > 0)
            .then_some(agent.context_window as u64)
            .or_else(|| {
                crate::context::window_for(
                    &self.cfg,
                    &harness::model_of(harness::of(agent), agent, &self.cfg),
                    None,
                )
            })
    }

    /// What the Effort picker offers for a new agent on `harness` and
    /// `model` (empty: its stage's or its CLI's) in `stage`.
    pub fn effort_choices(&self, harness: &str, model: &str, stage: &str) -> EffortChoices {
        self.effort_choices_in(
            harness,
            model,
            stage,
            &crate::catalogue::cached(&crate::config::home()),
        )
    }

    pub(crate) fn effort_choices_in(
        &self,
        harness: &str,
        model: &str,
        stage: &str,
        models: &crate::catalogue::Models,
    ) -> EffortChoices {
        let h = harness::named(harness).unwrap_or(&harness::CLAUDE as &dyn harness::Harness);
        let would_be = Agent {
            harness: h.name().into(),
            stage: stage.into(),
            model: agent_model(&self.cfg, model, stage),
            effort: agent_effort(&self.cfg, "", stage),
            ..Agent::default()
        };
        let resolved = harness::model_of(h, &would_be, &self.cfg);
        let levels = crate::catalogue::efforts(models, &resolved)
            .or_else(|| (h.name() == "claude").then(|| CLAUDE_EFFORTS.map(String::from).to_vec()));
        let (default, source) = harness::effort_of(h, &would_be, &self.cfg);
        EffortChoices {
            levels,
            default,
            source: source.into(),
        }
    }

    /// An agent's budget: its stage's under `context.stages`, else the default.
    pub fn budget_of(&self, agent: &Agent) -> Option<crate::context::Budget> {
        crate::context::budget_for(&self.cfg, &agent.stage, self.known_window(agent))
    }

    /// Keep the context an agent's session carries now. A sharp drop within
    /// the same session means its CLI compacted it.
    pub fn note_context(
        &self,
        agent: &Agent,
        tokens: u64,
        reported_window: Option<u64>,
    ) -> Result<()> {
        let model = harness::model_of(harness::of(agent), agent, &self.cfg);
        let window = crate::context::window_for(&self.cfg, &model, reported_window);
        let before = agent.context_tokens.max(0) as u64;
        if before > 0 && tokens < before / 2 {
            self.record(
                &agent.name,
                "compacted",
                json!({ "from": before, "to": tokens }),
            );
        }
        self.store.set_context(&agent.name, tokens, window)
    }

    /// Called by the run wrapper when a headless run exits.
    pub fn finished(&self, name: &str) -> Result<()> {
        let agent = self.agent(name)?;
        let dir = self.agent_dir(name).join("runs");
        let exit: Option<i32> = std::fs::read_to_string(dir.join(format!("{}.exit", agent.runs)))
            .ok()
            .and_then(|s| s.trim().parse().ok());
        // No exit code means the run was killed before its wrapper finished:
        // a reboot, a crash, or the process being killed from outside.
        let interrupted = exit.is_none();
        let mut is_error = exit != Some(0);
        let mut end = None;
        let log = std::fs::read_to_string(dir.join(format!("{}.jsonl", agent.runs))).ok();
        if let Some(log) = &log {
            let harness = harness::of(&agent);
            let mut session = None;
            let mut state = Value::Null;
            for v in log
                .lines()
                .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            {
                match harness.parse(&v, &mut state) {
                    Event::Session(id) if session.is_none() => session = Some(id),
                    Event::End(e) => end = Some(e),
                    _ => {}
                }
            }
            // A forked session gets a new ID, and Codex and OpenCode name
            // their sessions when the first run starts: keep following it.
            let fork = self.resume_mode(name).as_deref() == Some("fork");
            if fork || !harness.picks_session_id() {
                if let Some(id) = session.filter(|id| !id.is_empty() && *id != agent.session_id) {
                    self.store.set_agent(name, "session_id", &id)?;
                    if fork {
                        std::fs::write(self.agent_dir(name).join("resumed"), "same")?;
                    }
                }
            }
            if let Some(end) = &end {
                is_error = end["is_error"].as_bool().unwrap_or(is_error);
            }
        }
        let total = self.total_cost(&agent);
        self.store.set_cost(name, total)?;
        self.store.set_pid(name, 0)?;
        let next = match agent.run_state.as_str() {
            "stopped" => "stopped",
            _ if interrupted => "interrupted",
            _ if is_error => "error",
            _ if agent.status.starts_with("done:") => "done",
            _ => "idle",
        };
        self.store.set_agent(name, "run_state", next)?;
        let priced = end.as_ref().is_some_and(|e| {
            harness::of(&agent)
                .run_cost(e, &mut Costs::default())
                .is_some()
        });
        let mut end = end.unwrap_or_default();
        // A CLI that reports each run's own cost (OpenCode) leaves the
        // session's running total to drovr: the stage checkpoint reads it.
        if end["total_cost_usd"].is_null() && end["cost_usd"].is_number() {
            if let Some(session) = end["session_id"].as_str().filter(|s| !s.is_empty()) {
                let total: f64 = self
                    .run_costs(&self.agent(name)?)
                    .into_iter()
                    .filter(|(s, _)| s == session)
                    .map(|(_, cost)| cost)
                    .sum();
                end["total_cost_usd"] = json!(total);
            }
        }
        let context = end["context_tokens"]
            .as_u64()
            .or_else(|| harness::of(&agent).context_tokens(log.as_deref().unwrap_or("")));
        if let Some(tokens) = context {
            self.note_context(&agent, tokens, end["context_window"].as_u64())?;
        }
        let stored = self.agent(name)?;
        let event = json!({
            "run": agent.runs,
            "state": next,
            "context_tokens": context,
            "context_window": (stored.context_window > 0).then_some(stored.context_window),
            "exit": exit,
            "cost_usd": (total - agent.cost_usd).max(0.0),
            "duration_ms": end["duration_ms"],
            "turns": end["num_turns"],
            "tokens": end["tokens"],
            "models": end["models"],
            "model_costs": self.last_model_costs(&agent),
        });
        self.log_spend(&agent, agent.runs, priced, &event);
        self.record(name, "run_end", event);
        // A stopped run is yours or the billing guard's to explain, and an
        // interrupted one may be resumed.
        let failed = next == "error" || (next == "interrupted" && !self.cfg.defaults.auto_resume);
        let mut builder_end = end.clone();
        builder_end["is_error"] = json!(failed);
        if failed && end["error"].as_str().unwrap_or("").is_empty() {
            let stderr = std::fs::read_to_string(dir.join(format!("{}.err", agent.runs)))
                .unwrap_or_default();
            let last = stderr.lines().map(str::trim).rfind(|l| !l.is_empty());
            builder_end["error"] = json!(match (exit, last) {
                (Some(code), Some(line)) => format!("the run exited with {code}: {line}"),
                (Some(code), None) => format!("the run exited with {code}"),
                (None, _) => "the run was interrupted".into(),
            });
        }
        crate::self_improve::on_run_end(self, &agent, &builder_end);
        // A stage agent may be asked for a checkpoint, or continued fresh.
        if (next == "idle" || next == "done")
            && self.after_run(&agent, &end, log.as_deref().unwrap_or(""))?
        {
            return Ok(());
        }
        if next == "idle" || next == "done" {
            self.maybe_wake(name)?;
        }
        if next == "interrupted" && self.cfg.defaults.auto_resume {
            self.record(name, "wake", json!({ "reason": "interrupted" }));
            self.resume(name, RESUME_TEXT)?;
        }
        Ok(())
    }

    /// Re-prompt an idle agent when messages or answers are waiting for it.
    pub fn maybe_wake(&self, name: &str) -> Result<()> {
        if !self.cfg.defaults.auto_wake {
            return Ok(());
        }
        let Some(agent) = self.store.agent(name)? else {
            return Ok(());
        };
        if !matches!(agent.run_state.as_str(), "idle" | "done") {
            return Ok(());
        }
        let unread = self.store.unread(name, &agent.group_name)?;
        let answers = self.store.undelivered_answers(name)?;
        if unread.is_empty() && answers.is_empty() {
            return Ok(());
        }
        if agent.backend == "headless" && self.recent_runs(name, 600) >= WAKE_LIMIT {
            self.store.set_agent(
                name,
                "status",
                "auto-wake paused: too many runs in 10 minutes; prompt it to continue",
            )?;
            self.record(name, "wake_paused", json!({ "runs_in_10_min": WAKE_LIMIT }));
            return Ok(());
        }
        // Deliver everything inline and mark it read, so an agent that ignores
        // it isn't woken again for the same messages.
        let mut text = String::from("[drovr] New activity while you were idle:\n");
        for m in &unread {
            text += &format!(
                "- Message from {} (to {}): {}\n",
                self.cfg.display_name(&m.sender),
                self.cfg.display_name(&m.recipient),
                m.body
            );
        }
        if let Some(last) = unread.last() {
            self.store.mark_read(name, last.id)?;
        }
        for item in &answers {
            text += &format!("- {}\n", answer_text(item, &self.cfg.your_name()));
            self.store.mark_delivered(item.id)?;
        }
        text += "Continue your task with this in mind.";
        self.record(
            name,
            "wake",
            json!({ "reason": "activity", "messages": unread.len(), "answers": answers.len() }),
        );
        self.prompt(name, &text)?;
        Ok(())
    }

    fn recent_runs(&self, name: &str, secs: u64) -> usize {
        let cutoff = std::time::SystemTime::now() - Duration::from_secs(secs);
        std::fs::read_dir(self.agent_dir(name).join("runs"))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "prompt"))
            .filter(|e| {
                e.metadata()
                    .and_then(|m| m.modified())
                    .is_ok_and(|t| t > cutoff)
            })
            .count()
    }

    pub fn stop(&self, name: &str) -> Result<()> {
        let agent = self.agent(name)?;
        if agent.backend == "herdr" {
            if agent.run_state == "working" {
                let _ = self.herdr_end_run(&agent, "stopped");
            }
            self.herdr_close_pane(&agent);
        } else {
            // Codex and OpenCode name their session when the first run starts,
            // and only the finish hook saves it.
            let harness = harness::of(&agent);
            let recover = !harness.picks_session_id() && agent.session_id.is_empty();
            if run_alive(agent.pid, name) {
                // After a reboot the pid may belong to an unrelated process group.
                unsafe { libc::killpg(agent.pid as i32, libc::SIGTERM) };
                if recover {
                    wait_for_group(agent.pid);
                }
            }
            // The finish hook was in the terminated group. Recover the ID from
            // this run before making the agent available for the next prompt.
            if recover {
                let log = self
                    .agent_dir(name)
                    .join(format!("runs/{}.jsonl", agent.runs));
                if let Some(id) = announced_session(harness, &log) {
                    self.store.set_agent(name, "session_id", &id)?;
                }
            }
        }
        self.store.set_agent(name, "run_state", "stopped")?;
        self.store.set_pid(name, 0)?;
        Ok(())
    }

    /// Deliver your queued message `id` now instead of when the run ends:
    /// stop the run if one is going, then start one with it, along with
    /// anything else that was waiting up to it.
    pub fn send_now(&self, name: &str, id: i64) -> Result<String> {
        let agent = self.agent(name)?;
        let unread: Vec<_> = self
            .store
            .unread(name, &agent.group_name)?
            .into_iter()
            .filter(|m| m.id <= id)
            .collect();
        if !unread.iter().any(|m| m.id == id) {
            bail!("{name} has already read that message");
        }
        let running = agent.backend == "headless" && run_alive(agent.pid, name);
        if running {
            self.stop(name)?;
            wait_for_group(agent.pid);
            self.store.set_cost(name, self.total_cost(&agent))?;
        }
        let mut text = String::new();
        if running {
            text += &format!(
                "[drovr] {} stopped your run to send this now, so it may have ended mid-step. \
                 Check where you were before carrying on.\n\n",
                self.cfg.your_name()
            );
        }
        let (yours, others): (Vec<_>, Vec<_>) = unread
            .iter()
            .partition(|m| m.sender == "human" && m.recipient == name);
        text += &yours
            .iter()
            .map(|m| m.body.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        if !others.is_empty() {
            text += "\n\n[drovr] Also waiting for you:\n";
            for m in others {
                text += &format!(
                    "- Message from {} (to {}): {}\n",
                    self.cfg.display_name(&m.sender),
                    self.cfg.display_name(&m.recipient),
                    m.body
                );
            }
        }
        self.store.mark_read(name, id)?;
        self.record(
            name,
            "send_now",
            json!({ "message": id, "stopped_run": running, "by": "you" }),
        );
        self.resume(name, &text)
    }

    // -- what you do -----------------------------------------------------------
    // The app and the CLI call these, so the record shows what you did.

    /// You prompt an agent.
    pub fn prompt_from_you(&self, name: &str, text: &str) -> Result<String> {
        // Before the run it starts, so the record reads in order. A busy
        // agent gets it queued.
        let busy = self.agent(name)?.run_state == "working";
        self.record(
            name,
            "you_prompt",
            json!({ "text": truncate(text, 4000), "queued": busy }),
        );
        self.prompt(name, text)
    }

    /// You stop an agent.
    pub fn stop_by_you(&self, name: &str) -> Result<()> {
        self.stop(name)?;
        self.record(name, "stopped", json!({ "by": "you" }));
        crate::self_improve::on_stopped(self, &self.agent(name)?);
        self.stop_reviewer(name);
        Ok(())
    }

    /// You resume an agent.
    pub fn resume_by_you(&self, name: &str, text: &str) -> Result<String> {
        self.record(
            name,
            "resumed",
            json!({ "by": "you", "text": truncate(text, 4000) }),
        );
        self.resume(name, text)
    }

    /// You take back a queued message.
    pub fn unqueue_by_you(&self, name: &str, id: i64) -> Result<bool> {
        let took = self.store.unqueue(name, id)?;
        if took {
            self.record(name, "unqueued", json!({ "message": id, "by": "you" }));
        }
        Ok(took)
    }

    /// You post on the message bus: to an agent, `@group` (with `group`),
    /// or `*` for everyone.
    pub fn send_from_you(&self, to: &str, group: &str, body: &str) -> Result<()> {
        self.store.send("human", to, body, group)?;
        let targets: Vec<String> = match to {
            "@group" => self
                .store
                .agents(Some(group))?
                .into_iter()
                .map(|a| a.name)
                .collect(),
            "*" => self
                .store
                .agents(None)?
                .into_iter()
                .map(|a| a.name)
                .collect(),
            name => vec![name.to_string()],
        };
        let event = json!({ "from": "you", "to": to, "body": truncate(body, 4000) });
        match to {
            "@group" => self.record_group(group, "message", event),
            "*" => {}
            name => self.record(name, "message", event),
        }
        for t in targets {
            self.maybe_wake(&t)?;
        }
        Ok(())
    }

    /// Bring a stopped or errored agent back by prompting it again.
    pub fn resume(&self, name: &str, text: &str) -> Result<String> {
        let agent = self.agent(name)?;
        if matches!(
            agent.run_state.as_str(),
            "stopped" | "error" | "interrupted"
        ) {
            self.store.set_agent(name, "run_state", "idle")?;
        }
        if agent.backend == "herdr" && agent.pane.is_empty()
            || agent.backend == "herdr" && agent.run_state == "stopped"
        {
            self.start_herdr(&agent)?;
        }
        let text = match (text.trim().is_empty(), agent.run_state.as_str()) {
            (false, _) => text,
            (true, "interrupted") => RESUME_TEXT,
            (true, _) => "[drovr] You were stopped. Pick up where you left off.",
        };
        self.prompt(name, text)
    }

    /// Stop and forget an agent. Its worktree goes too when it has nothing
    /// uncommitted; its `drovr/<name>` branch always stays. Returns a note
    /// about anything left behind.
    pub fn remove(&self, name: &str) -> Result<String> {
        // The name becomes a path below; `..` would delete far more than the agent.
        if !valid_name(name) {
            bail!("no agent named {name}");
        }
        let agent = self.store.agent(name)?;
        self.record(name, "agent_removed", json!({}));
        let _ = self.stop(name);
        // A builder's build ends while its `self_improve.json` is still there.
        if let Some(a) = &agent {
            crate::self_improve::on_removed(self, a);
        }
        // Its reviewer works in its folder, which may be about to go.
        self.stop_reviewer(name);
        self.store.remove_agent(name)?;
        let _ = std::fs::remove_dir_all(home().join("agents").join(name));
        let worktree = home().join("worktrees").join(name);
        match agent {
            Some(a) if a.role == "pr-reviewer" && Path::new(&a.cwd) == worktree => {
                Ok(remove_pr_worktree(&worktree, name))
            }
            Some(a) if Path::new(&a.cwd) == worktree => Ok(remove_worktree(&worktree, name)),
            _ => Ok(String::new()),
        }
    }

    /// Notice runs that died without reporting back (crash, reboot).
    pub fn refresh(&self) -> Result<()> {
        // drovr 0.9.0 and earlier added Claude Code's running session total,
        // so costs were counted many times over. Recount them once.
        let marker = home().join("costs-recounted");
        if !marker.exists() {
            for a in self.store.agents(None)? {
                self.store.set_cost(&a.name, self.total_cost(&a))?;
            }
            let _ = std::fs::write(&marker, "");
        }
        for agent in self.store.agents(None)? {
            if agent.backend == "headless"
                && agent.run_state == "working"
                && agent.pid > 0
                && !run_alive(agent.pid, &agent.name)
            {
                // The wrapper may have exited normally; let finished() decide.
                self.finished(&agent.name)?;
            }
        }
        Ok(())
    }

    /// State as shown to the human: `blocked` wins when the agent is waiting on them.
    pub fn display_state(&self, agent: &Agent) -> String {
        if self.store.pending_count(&agent.name).unwrap_or(0) > 0 {
            "blocked".into()
        } else {
            agent.run_state.clone()
        }
    }

    // -- groups and orchestration ---------------------------------------------

    /// Create a group; start its orchestrator when `spec.lead` is set.
    pub fn create_group(&self, spec: NewGroup) -> Result<Option<Agent>> {
        let name = &normalize_name(&spec.name);
        if !valid_name(name) {
            bail!("group names follow the same rules as agent names: up to 40 lowercase letters, digits, - and _, starting with a letter (got {name:?})");
        }
        if self.store.group(name)?.is_some() {
            bail!("a group named {name} already exists");
        }
        let plans_dir = spec.plans_dir.trim();
        if !plans_dir.is_empty() {
            crate::reports::check_folder(plans_dir)?;
        }
        let cwd = if spec.cwd.is_empty() {
            self.cfg.default_cwd()
        } else {
            expand_tilde(&spec.cwd)
        };
        self.store.add_group(
            name,
            &spec.goal,
            &spec.ticket,
            &cwd,
            plans_dir,
            self.cfg.workflow.enabled,
        )?;
        if !spec.lead {
            return Ok(None);
        }
        self.add_lead(
            name,
            &spec.goal,
            &spec.backend,
            &spec.harness,
            &spec.model,
            &spec.effort,
        )
        .map(Some)
    }

    /// Hand a Jira ticket off, as Dispatch does in the app and on the phone
    /// page: to a new solo agent, a new group with a lead, or an existing
    /// group (its lead, or `target`). With `watch.dispatch_transition` set,
    /// the ticket then moves (to In Progress).
    pub fn dispatch(&self, ticket: &crate::sources::Ticket, d: &Dispatch) -> Result<Agent> {
        let name = if d.name.trim().is_empty() {
            slug(&ticket.key)
        } else {
            d.name.trim().to_string()
        };
        let model = d.model.trim().to_string();
        let task = crate::sources::ticket_task(ticket, &d.notes, &self.cfg.your_name());
        let agent = match d.mode.as_str() {
            "existing" => self.hand_off_to_group(&d.group, &ticket.key, &task, &d.target),
            "group" => self
                .create_group(NewGroup {
                    name,
                    goal: task,
                    ticket: ticket.key.clone(),
                    cwd: d.cwd.clone(),
                    backend: d.backend.clone(),
                    harness: d.harness.clone(),
                    lead: true,
                    model,
                    effort: d.effort.trim().to_string(),
                    ..NewGroup::default()
                })?
                .ok_or_else(|| anyhow!("the orchestrator didn't start")),
            _ => self.start_agent(NewAgent {
                name,
                cwd: d.cwd.clone(),
                backend: d.backend.clone(),
                harness: d.harness.clone(),
                ticket: ticket.key.clone(),
                task,
                model,
                effort: d.effort.trim().to_string(),
                ..NewAgent::default()
            }),
        }?;
        crate::rules::move_on_dispatch(self, &ticket.key);
        Ok(agent)
    }

    /// Give a Jira ticket to an existing group: to `target` if named,
    /// otherwise to the group's orchestrator. The agent gets it as a prompt,
    /// or as a message it reads next if it's busy.
    pub fn hand_off_to_group(
        &self,
        group: &str,
        ticket: &str,
        task: &str,
        target: &str,
    ) -> Result<Agent> {
        self.store
            .group(group)?
            .ok_or_else(|| anyhow!("there's no group named {group}"))?;
        let members = self.store.agents(Some(group))?;
        let agent = if target.is_empty() {
            members
                .into_iter()
                .find(|a| a.role == "orchestrator")
                .ok_or_else(|| {
                    anyhow!("group {group} has no orchestrator; choose which agent gets the ticket")
                })?
        } else {
            members
                .into_iter()
                .find(|a| a.name == target)
                .ok_or_else(|| anyhow!("{target} isn't in group {group}"))?
        };
        // Track every ticket an agent works on, e.g. "SRE-3230, SRE-3253".
        let mut tickets: Vec<&str> = agent
            .ticket
            .split(',')
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .collect();
        if !ticket.is_empty() && !tickets.contains(&ticket) {
            tickets.push(ticket);
            self.store
                .set_agent(&agent.name, "ticket", &tickets.join(", "))?;
        }
        let how = if agent.role == "orchestrator" {
            "As the group's lead, plan this with the agents already in the group: hand parts to them with send_message, and spawn workers only if nobody fits."
        } else {
            "Coordinate with your peers in the group where this touches their work."
        };
        self.prompt(
            &agent.name,
            &format!("[drovr] New Jira ticket for group `{group}`.\n{how}\n\n{task}"),
        )?;
        self.agent(&agent.name)
    }

    /// Start an orchestrator for an existing group.
    pub fn add_lead(
        &self,
        group: &str,
        goal: &str,
        backend: &str,
        harness: &str,
        model: &str,
        effort: &str,
    ) -> Result<Agent> {
        self.start_agent(self.lead_spec(group, goal, backend, harness, model, effort)?)
    }

    /// The orchestrator `add_lead` starts. An empty `model` or `effort` is
    /// the default.
    pub(crate) fn lead_spec(
        &self,
        group: &str,
        goal: &str,
        backend: &str,
        harness: &str,
        model: &str,
        effort: &str,
    ) -> Result<NewAgent> {
        let g = self
            .store
            .group(group)?
            .ok_or_else(|| anyhow!("there's no group named {group}"))?;
        let goal = if goal.trim().is_empty() {
            g.goal.clone()
        } else {
            goal.to_string()
        };
        let task = format!(
            "{goal}

Plan the work, spawn workers with spawn_worker (or coordinate the agents already in the group), and bring me decisions and commands through the drovr inbox."
        );
        Ok(NewAgent {
            name: format!("{group}-lead"),
            group: group.into(),
            role: "orchestrator".into(),
            backend: backend.into(),
            harness: harness.into(),
            cwd: g.cwd,
            ticket: g.ticket,
            task,
            model: model.trim().into(),
            effort: effort.trim().into(),
            ..NewAgent::default()
        })
    }

    // -- the record ------------------------------------------------------------

    /// Add an event to the record of each ticket `agent` works on: its own
    /// tickets, else its group's. An agent with no ticket has no record, and
    /// nothing is recorded with the ticket workflow off (`workflow.enabled`).
    /// Never fails: a record that can't be written mustn't stop the work.
    pub fn record(&self, agent: &str, kind: &str, data: Value) {
        if let Ok(Some(a)) = self.store.agent(agent) {
            let who = json!({ "agent": a.name, "role": a.role });
            self.record_tickets(&a.group_name, &a.ticket, who, kind, data);
        }
    }

    /// Add an event to the record of a group's ticket.
    pub fn record_group(&self, group: &str, kind: &str, data: Value) {
        self.record_tickets(group, "", json!({}), kind, data);
    }

    fn record_tickets(&self, group: &str, tickets: &str, who: Value, kind: &str, data: Value) {
        if !self.cfg.workflow.enabled {
            return;
        }
        let g = match group {
            "" => None,
            g => self.store.group(g).ok().flatten(),
        };
        let mut keys = ledger::tickets_in(tickets);
        if keys.is_empty() {
            keys = g
                .as_ref()
                .map(|g| ledger::tickets_in(&g.ticket))
                .unwrap_or_default();
        }
        let folder = g
            .as_ref()
            .map(|g| g.plans_folder().to_string())
            .unwrap_or_default();
        let mut event = json!({ "group": group });
        if let Some(e) = event.as_object_mut() {
            for part in [who, data] {
                if let Value::Object(fields) = part {
                    e.extend(fields);
                }
            }
            // The event's kind wins over any `kind` in its data.
            e.insert("kind".into(), json!(kind));
        }
        for key in keys {
            if let Err(e) = ledger::append(&self.cfg, &folder, &key, &event) {
                eprintln!("drovr: couldn't add to {key}'s record: {e:#}");
            }
        }
    }

    /// Add an event to a ticket's record from outside any agent (the
    /// watcher), in every folder its agents and groups record to, or once
    /// they're gone, the folder written to last. A ticket nobody has picked
    /// up has no record.
    pub fn record_ticket(&self, key: &str, kind: &str, data: Value) {
        if !self.cfg.workflow.enabled {
            return;
        }
        let key = key.to_uppercase();
        let groups = self.store.groups().unwrap_or_default();
        let folder_of = |group: &str| {
            groups
                .iter()
                .find(|g| g.name == group)
                .map(|g| g.plans_folder().to_string())
                .unwrap_or_default()
        };
        let mut folders = std::collections::BTreeSet::new();
        for g in &groups {
            if ledger::tickets_in(&g.ticket).contains(&key) {
                folders.insert(g.plans_folder().to_string());
            }
        }
        for a in self.store.agents(None).unwrap_or_default() {
            if ledger::tickets_in(&a.ticket).contains(&key) {
                folders.insert(folder_of(&a.group_name));
            }
        }
        if folders.is_empty() {
            folders.extend(ledger::latest_folder(&self.cfg, &key));
        }
        let mut event = json!({ "source": "watcher" });
        if let (Some(e), Value::Object(fields)) = (event.as_object_mut(), data) {
            e.extend(fields);
            e.insert("kind".into(), json!(kind));
        }
        for folder in folders {
            if let Err(e) = ledger::append(&self.cfg, &folder, &key, &event) {
                eprintln!("drovr: couldn't add to {key}'s record: {e:#}");
            }
        }
    }

    /// Record an Inbox item: once when it's asked, again when it's resolved.
    pub fn record_item(&self, id: i64) {
        let Ok(Some(i)) = self.store.item(id) else {
            return;
        };
        let mut data = json!({ "item": i.id, "type": i.kind, "title": truncate(&i.title, 1000) });
        let more = if i.status == "pending" {
            json!({ "body": truncate(&i.body, 4000), "options": i.options, "payload": clip(&i.payload, 4000) })
        } else {
            json!({
                "status": i.status,
                "answer": truncate(&i.answer, 4000),
                "waited_s": (crate::store::now() - i.ts).round(),
            })
        };
        if let (Some(d), Value::Object(m)) = (data.as_object_mut(), more) {
            d.extend(m);
        }
        let kind = if i.status == "pending" {
            "asked"
        } else {
            "answered"
        };
        // The watcher's items have no agent; they belong to their ticket.
        match (self.store.agent(&i.agent), i.payload["ticket"].as_str()) {
            (Ok(None), Some(ticket)) => self.record_ticket(ticket, kind, data),
            _ => self.record(&i.agent, kind, data),
        }
    }

    /// The plans folder a group's reports and prompts live in.
    pub fn plans_folder(&self, group: &str) -> Result<String> {
        if group.is_empty() {
            return Ok(String::new());
        }
        Ok(self
            .store
            .group(group)?
            .map(|g| g.plans_folder().to_string())
            .unwrap_or_else(|| group.to_string()))
    }

    /// An orchestrator asks for a worker. Returns the worker, or the inbox item
    /// id when the human has to approve the spawn first.
    /// `stage` and `model` are the ticket workflow's: a stage's agent, named
    /// after its stage by default and run on the stage's model.
    pub fn spawn_worker(
        &self,
        from: &str,
        name: &str,
        task: &str,
        cwd: &str,
        stage: &str,
        model: &str,
    ) -> Result<Value> {
        let lead = self.agent(from)?;
        if lead.role != "orchestrator" || lead.group_name.is_empty() {
            bail!("only a group's orchestrator can spawn workers");
        }
        if !stage.is_empty() && !self.cfg.stages.order.iter().any(|s| s == stage) {
            bail!(
                "there's no stage {stage:?}; the stages are {}",
                self.cfg.stages.order.join(", ")
            );
        }
        let name = if name.trim().is_empty() { stage } else { name };
        if name.trim().is_empty() {
            bail!("name is required");
        }
        let group = lead.group_name.clone();
        // Stage agents that finished (stopped) don't count against the
        // limit, and nor do reviewers, which come with their builders.
        let workers = self
            .store
            .agents(Some(&group))?
            .into_iter()
            .filter(|a| {
                a.role == "worker"
                    && a.stage != crate::config::REVIEW
                    && !(!a.stage.is_empty() && a.run_state == "stopped")
            })
            .count();
        if workers >= self.cfg.orchestrator.max_workers {
            bail!(
                "group {group} already has {workers} workers (max {})",
                self.cfg.orchestrator.max_workers
            );
        }
        let name = worker_name(&group, name);
        let spec = NewAgent {
            name: name.clone(),
            group,
            role: "worker".into(),
            backend: lead.backend.clone(),
            harness: lead.harness.clone(),
            cwd: if cwd.is_empty() {
                lead.cwd.clone()
            } else {
                cwd.into()
            },
            ticket: lead.ticket.clone(),
            task: task.into(),
            stage: stage.into(),
            model: worker_model(&lead, self.cfg.orchestrator.auto_spawn, stage, model),
            ..NewAgent::default()
        };
        if self.cfg.orchestrator.auto_spawn {
            let a = self.start_agent(spec)?;
            return Ok(json!({ "spawned": a.name, "cwd": a.cwd }));
        }
        // What it runs on if you leave the Inbox's model box empty.
        let mut payload = serde_json::to_value(&spec)?;
        payload["default_model"] = match agent_model(&self.cfg, &spec.model, &spec.stage) {
            m if m.is_empty() => crate::harness::named(&spec.harness)
                .map(|h| h.model(&self.cfg).to_string())
                .unwrap_or_default(),
            m => m,
        }
        .into();
        let id = self.store.add_item(
            from,
            "spawn",
            &format!("Spawn worker {name}?"),
            task,
            &[],
            &payload,
        )?;
        self.record_item(id);
        Ok(json!({ "pending_approval": id, "name": name }))
    }

    // -- inbox actions --------------------------------------------------------

    pub fn answer(&self, id: i64, answer: &str) -> Result<()> {
        let item = self.pending_item(id)?;
        match item.kind.as_str() {
            // "approve", maybe with "model=…" for the worker.
            "spawn" => {
                let mut spec: NewAgent = serde_json::from_value(item.payload.clone())?;
                if let Some(model) = picked_model(answer) {
                    spec.model = model;
                }
                if let Some(effort) = picked_effort(answer) {
                    spec.effort = effort;
                }
                // Other workers may have started since the lead asked.
                let workers = self
                    .store
                    .agents(Some(&spec.group))?
                    .iter()
                    .filter(|a| a.role == "worker" && a.stage != crate::config::REVIEW)
                    .count();
                let max = self.cfg.orchestrator.max_workers;
                if workers >= max {
                    bail!("group {} already has {workers} workers (max {max}); remove one first, or raise orchestrator.max_workers", spec.group);
                }
                // Start first: if it fails, the request stays in the Inbox.
                self.start_agent(spec)?;
                self.store.resolve_item(id, "answered", "approved")?;
                self.store.send(
                    "drovr",
                    &item.agent,
                    &format!(
                        "{} approved spawning {}.",
                        capitalize(&self.cfg.your_name()),
                        item.title
                    ),
                    "",
                )?;
            }
            "command" => {
                self.store.resolve_item(id, "answered", answer)?;
            }
            // A stage's handoff: "Approve" (maybe "model=…" for the next
            // stage), or "Send back" with notes.
            "handoff" => {
                if let Some(notes) = answer.strip_prefix("Send back") {
                    let notes = notes.trim_start_matches([':', ' ']);
                    self.store.resolve_item(id, "rejected", notes)?;
                    self.record_item(id);
                    return self.send_back_handoff(&item, notes);
                }
                self.store.resolve_item(id, "answered", answer)?;
                self.record_item(id);
                return self.approve_handoff(&item, answer);
            }
            // The watcher asked: "Send to <agent>" passes what changed on.
            "watch" => {
                self.store.resolve_item(id, "answered", answer)?;
                if let (Some(agent), Some(text), true) = (
                    item.payload["agent"].as_str(),
                    item.payload["text"].as_str(),
                    answer.starts_with("Send to "),
                ) {
                    self.record(
                        agent,
                        "wake",
                        json!({ "reason": item.payload["trigger"], "ticket": item.payload["ticket"], "by": "you" }),
                    );
                    self.prompt(agent, text)?;
                }
            }
            // A newer release than an agent waits for: wait on it, keep
            // waiting, or stop.
            "release_wait" => crate::releases::answer(self, &item, answer)?,
            // A quick win: start it as a ticket and a solo agent or group, a
            // solo agent alone, or dismiss it. If it can't start, it stays.
            "quick_win" => crate::quick_wins::answer(self, &item, answer)?,
            // A PR to review: "Dispatch reviewer" starts one, anything else
            // dismisses it. If the reviewer can't start, the item stays.
            "review" => {
                if answer == "Dispatch reviewer" {
                    let url = item.payload["url"].as_str().unwrap_or("");
                    let agent = self.dispatch_review(url)?;
                    self.store.resolve_item(
                        id,
                        "answered",
                        &format!("Reviewer {} started", agent.name),
                    )?;
                } else {
                    self.store.resolve_item(id, "dismissed", answer)?;
                }
            }
            // A Jira update you approved, as you edited it: the comment's
            // text, or the status to move to. Posting first: if it fails,
            // the draft stays in the Inbox.
            "jira" => {
                let p = &item.payload;
                let key = p["ticket"].as_str().unwrap_or("");
                let sources = crate::sources::Sources::new(&self.cfg);
                match p["action"].as_str() {
                    Some("comment") => sources.jira_comment(key, answer)?,
                    _ => {
                        sources.jira_transition(key, answer, p["fields"].as_str().unwrap_or(""))?
                    }
                };
                let (echo, done) = match p["action"].as_str() {
                    Some("comment") => ("comment", format!("Posted:\n{answer}")),
                    _ => ("status", format!("Moved to {answer}")),
                };
                self.store.add_jira_echo(key, echo)?;
                self.store.resolve_item(id, "answered", &done)?;
            }
            // A page you approved: saved as a Confluence draft. If saving
            // fails, or the page changed since your diff, it stays here.
            "confluence" => {
                let done = crate::confluence::save(self, &item)?;
                self.store.resolve_item(id, "answered", &done)?;
            }
            _ => {
                self.store.resolve_item(id, "answered", answer)?;
            }
        }
        self.record_item(id);
        self.maybe_wake(&item.agent)
    }

    /// An inbox item that still waits on you.
    fn pending_item(&self, id: i64) -> Result<Item> {
        let item = self
            .store
            .item(id)?
            .ok_or_else(|| anyhow!("no inbox item {id}"))?;
        if item.status != "pending" {
            bail!("inbox item {id} was already resolved ({})", item.status);
        }
        Ok(item)
    }

    pub fn reject(&self, id: i64, reason: &str) -> Result<()> {
        let item = self.pending_item(id)?;
        self.store.resolve_item(id, "rejected", reason)?;
        self.record_item(id);
        if item.kind == "handoff" {
            return self.send_back_handoff(&item, reason);
        }
        self.maybe_wake(&item.agent)
    }

    /// You ran a proposed command yourself (copied it to a terminal). Tells the
    /// agent it ran, with whatever output or note you pasted.
    pub fn mark_ran(&self, id: i64, note: &str) -> Result<()> {
        let item = self.pending_item(id)?;
        if item.kind != "command" {
            return Err(anyhow!("item {id} is a {}, not a command", item.kind));
        }
        let command = item.payload["command"].as_str().unwrap_or_default();
        let note = note.trim();
        let result = format!(
            "{} ran `{command}` themselves, outside drovr.\n{}",
            capitalize(&self.cfg.your_name()),
            if note.is_empty() {
                "Output was not captured; ask them if you need it, or check the result yourself."
                    .to_string()
            } else {
                format!(
                    "Their note, or the output from their terminal:\n{}",
                    truncate(note, 20_000)
                )
            }
        );
        self.store.resolve_item(id, "answered", &result)?;
        self.record_item(id);
        self.maybe_wake(&item.agent)
    }

    pub fn dismiss(&self, id: i64) -> Result<()> {
        if let Some(item) = self.store.item(id)? {
            if item.kind == crate::quick_wins::KIND && item.status == "pending" {
                crate::quick_wins::dismiss_item(self, &item)?;
            }
        }
        self.store.resolve_item(id, "dismissed", "")?;
        self.record_item(id);
        Ok(())
    }

    /// Run an approved command. `where_` is "local" (output goes back to the
    /// agent) or "herdr" (opens a pane so the human can watch it).
    pub fn run_command(
        &self,
        id: i64,
        where_: &str,
        command_override: Option<&str>,
    ) -> Result<String> {
        // A command runs once: not again after it was answered, and not twice
        // at the same time (say, Run and Run in herdr pane clicked together).
        let item = self.pending_item(id)?;
        if item.kind != "command" {
            bail!("item {id} is a {}, not a command", item.kind);
        }
        let _running = RunningCommand::claim(id)?;
        let command = command_override
            .filter(|c| !c.trim().is_empty())
            .map(String::from)
            .or_else(|| item.payload["command"].as_str().map(String::from))
            .ok_or_else(|| anyhow!("item {id} has no command"))?;
        let cwd = item.payload["cwd"]
            .as_str()
            .map(String::from)
            .unwrap_or_else(|| self.cfg.default_cwd());
        let result = if where_ == "herdr" {
            let pane = self.herdr_split(&cwd)?;
            self.herdr_run_script(&pane, &format!("cd {} && {command}", quote(&cwd)))?;
            format!("{} ran `{command}` in herdr pane {pane}. Output was not captured; ask them if you need it.", capitalize(&self.cfg.your_name()))
        } else {
            let out = shell::sh(
                &command,
                Some(Path::new(&cwd)),
                None,
                Duration::from_secs(self.cfg.commands.timeout_seconds),
            )?;
            format!(
                "{} approved and ran `{command}` in {cwd}.\nexit: {}{}\nstdout:\n{}\nstderr:\n{}",
                capitalize(&self.cfg.your_name()),
                out.code,
                if out.timed_out { " (timed out)" } else { "" },
                truncate(&out.stdout, 20_000),
                truncate(&out.stderr, 5_000)
            )
        };
        self.store.resolve_item(id, "answered", &result)?;
        self.record_item(id);
        self.maybe_wake(&item.agent)?;
        Ok(result)
    }

    // -- output ---------------------------------------------------------------

    /// An agent's output. A herdr agent's is its session's record, shown
    /// as a headless run's is, unless `pane` asks for what's on its pane's
    /// screen (or there's no record to read yet).
    pub fn output_view(&self, name: &str, max_lines: usize, pane: bool) -> Result<Vec<Line>> {
        let agent = self.agent(name)?;
        if agent.backend == "herdr" {
            if !pane {
                if let Some(lines) = self.herdr_native(&agent, max_lines) {
                    return Ok(lines);
                }
            }
            return self.herdr_read(&agent, max_lines);
        }
        self.output(name, max_lines)
    }

    pub fn output(&self, name: &str, max_lines: usize) -> Result<Vec<Line>> {
        let agent = self.agent(name)?;
        if agent.backend == "herdr" {
            return self.output_view(name, max_lines, false);
        }
        let dir = self.agent_dir(name).join("runs");
        let harness = harness::of(&agent);
        // Each run: its number, prompt, rendered log and stderr.
        type Run = (i64, Option<String>, Arc<Vec<Rendered>>, Option<String>);
        let runs: Vec<Run> = (1..=agent.runs)
            .map(|run| {
                let prompt = std::fs::read_to_string(dir.join(format!("{run}.prompt"))).ok();
                let log = rendered_log(&dir.join(format!("{run}.jsonl")), harness);
                let err = std::fs::read_to_string(dir.join(format!("{run}.err")))
                    .ok()
                    .filter(|e| !e.trim().is_empty())
                    .map(|e| truncate(e.trim(), 4000));
                (run, prompt, log, err)
            })
            .collect();
        // Only the last `max_lines` are copied out, but every run is walked:
        // what a run cost depends on the runs before it.
        let total: usize = runs
            .iter()
            .map(|(_, p, log, e)| 1 + p.is_some() as usize + log.len() + e.is_some() as usize)
            .sum();
        let mut skip = total.saturating_sub(max_lines);
        let mut lines = Vec::with_capacity(total - skip);
        let mut costs = Costs::default();
        let window = self.known_window(&agent);
        let mut push = |line: &dyn Fn() -> Line| {
            if skip > 0 {
                skip -= 1;
            } else {
                lines.push(line());
            }
        };
        for (run, prompt, log, err) in &runs {
            push(&|| Line {
                kind: "run".into(),
                text: format!("run {run}"),
            });
            if let Some(p) = prompt {
                push(&|| Line {
                    kind: "prompt".into(),
                    text: p.clone(),
                });
            }
            for item in log.iter() {
                match item {
                    Rendered::Line(l) => push(&|| l.clone()),
                    Rendered::Result(v) => {
                        let line = result_line(v, harness, &mut costs, window);
                        push(&|| line.clone());
                    }
                }
            }
            if let Some(e) = err {
                push(&|| Line {
                    kind: "error".into(),
                    text: e.clone(),
                });
            }
        }
        Ok(lines)
    }

    /// Command that opens the agent's session interactively in a terminal.
    pub fn attach_command(&self, name: &str) -> Result<String> {
        let agent = self.agent(name)?;
        let run = self.run_for(&agent, Session::Resume)?;
        Ok(format!(
            "cd {} && DROVR_AGENT={} {}",
            quote(&agent.cwd),
            quote(name),
            harness::of(&agent).attach_command(&run)?
        ))
    }

    /// Open a headless agent's session interactively in a new herdr pane.
    pub fn open_in_herdr(&self, name: &str) -> Result<String> {
        let agent = self.agent(name)?;
        if let Some(pane) = self.focus_live_pane(&agent)? {
            return Ok(pane);
        }
        if agent.run_state == "working" {
            bail!("{name} is mid-run; stop it first so two sessions don't write to the same conversation");
        }
        let cmd = self.attach_command(name)?;
        let pane = self.herdr_split(&agent.cwd)?;
        self.herdr_run_script(&pane, &cmd)?;
        Ok(pane)
    }

    /// Show the pane a herdr agent is still running in, because resuming its
    /// session elsewhere would put two processes on one conversation.
    fn focus_live_pane(&self, agent: &Agent) -> Result<Option<String>> {
        if agent.backend != "herdr" || agent.pane.is_empty() {
            return Ok(None);
        }
        let target = [("target", agent.pane.as_str())];
        let get = self.herdr_fill(&self.cfg.herdr.get, &target);
        if !shell::sh(&get, None, None, Duration::from_secs(10))?.ok() {
            return Ok(None);
        }
        let focus = self.herdr_fill(&self.cfg.herdr.focus, &target);
        shell::sh(&focus, None, None, Duration::from_secs(10))?.into_stdout("herdr agent focus")?;
        Ok(Some(agent.pane.clone()))
    }

    // -- herdr ----------------------------------------------------------------

    fn herdr_fill(&self, template: &str, vars: &[(&str, &str)]) -> String {
        let mut all = vec![("herdr", self.cfg.herdr.command.as_str())];
        all.extend_from_slice(vars);
        shell::fill(template, &all, &["herdr", "lines", "args"])
    }

    fn herdr_split(&self, cwd: &str) -> Result<String> {
        self.herdr_split_from(cwd, std::env::var("HERDR_PANE_ID").ok().as_deref())
    }

    /// `--current` reads `HERDR_PANE_ID`, which only herdr's own panes have, and
    /// the app usually isn't started from one. There it means the focused pane.
    fn herdr_split_from(&self, cwd: &str, inherited: Option<&str>) -> Result<String> {
        let cmd = self.herdr_fill(&self.cfg.herdr.split, &[("cwd", cwd)]);
        self.herdr_new_pane(cmd, inherited)
    }

    /// The pane an agent starts in.
    fn herdr_agent_pane(&self, agent: &Agent) -> Result<String> {
        let cmd = self.herdr_fill(
            &self.cfg.herdr.agent_pane,
            &[("cwd", &agent.cwd), ("name", &agent.name)],
        );
        self.herdr_new_pane(cmd, std::env::var("HERDR_PANE_ID").ok().as_deref())
    }

    /// Open a pane, starting herdr first with `herdr.launch` if it isn't
    /// running.
    fn herdr_new_pane(&self, cmd: String, inherited: Option<&str>) -> Result<String> {
        match self.herdr_try_new_pane(cmd.clone(), inherited) {
            Err(e) if format!("{e:#}").contains("server_not_running") && self.herdr_launch()? => {
                self.herdr_try_new_pane(cmd, inherited)
                    .context("started herdr with herdr.launch, then opening the pane failed")
            }
            other => other,
        }
    }

    /// Run `herdr.launch` and wait for herdr to answer. False when it's not set.
    fn herdr_launch(&self) -> Result<bool> {
        if self.cfg.herdr.launch.trim().is_empty() {
            return Ok(false);
        }
        let list = self.herdr_fill(&self.cfg.herdr.list, &[]);
        // A file lock, not a Mutex: panes open on their own threads and in
        // agents' MCP servers, and only the first should launch herdr. The
        // rest wait here, then find it running.
        let lock = std::fs::File::create(home().join("herdr-launch.lock"))?;
        lock.lock()?;
        if shell::sh(&list, None, None, Duration::from_secs(10))?.ok() {
            return Ok(true);
        }
        // Output goes to a file: a `launch` that leaves something in the
        // background would otherwise hold the pipes open, and drovr with them.
        let log = home().join("herdr-launch.log");
        let launch = self.herdr_fill(&self.cfg.herdr.launch, &[]);
        let script = format!("{{ {launch}\n}} >{} 2>&1", quote(&log.to_string_lossy()));
        let mut out = shell::sh(&script, None, None, Duration::from_secs(30))?;
        out.stderr = std::fs::read_to_string(&log).unwrap_or_default();
        out.into_stdout("herdr.launch")?;
        let until = Instant::now() + HERDR_LAUNCH_WAIT;
        loop {
            // Each check gets only what's left of the wait, so it stays the
            // wait in all.
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            if shell::sh(&list, None, None, left)?.ok() {
                return Ok(true);
            }
            std::thread::sleep(HERDR_READY_POLL.min(left));
        }
        bail!(
            "started herdr with herdr.launch, but it didn't answer within {}s",
            HERDR_LAUNCH_WAIT.as_secs()
        )
    }

    fn herdr_try_new_pane(&self, mut cmd: String, inherited: Option<&str>) -> Result<String> {
        if cmd.contains("--current") {
            let pane = match inherited.filter(|pane| !pane.is_empty()) {
                Some(pane) => pane.to_string(),
                None => self.herdr_focused_pane()?,
            };
            cmd = format!("export HERDR_PANE_ID={}; {cmd}", quote(&pane));
        }
        let out = shell::sh(&cmd, None, None, Duration::from_secs(30))?
            .into_stdout("opening a herdr pane")?;
        split_pane_id(&out).ok_or_else(|| anyhow!("couldn't find a pane id in herdr output: {out}"))
    }

    fn herdr_focused_pane(&self) -> Result<String> {
        let cmd = self.herdr_fill(&self.cfg.herdr.list, &[]);
        let out = shell::sh(&cmd, None, None, Duration::from_secs(10))?
            .into_stdout("herdr pane list")
            .map_err(|e| {
                anyhow!("couldn't find a herdr pane to split. Is herdr running? Start it with `herdr`, or set herdr.launch so drovr starts it. {e}")
            })?;
        focused_pane(&out)
            .ok_or_else(|| anyhow!("herdr has no focused pane to split. Open herdr and try again."))
    }

    fn start_herdr(&self, agent: &Agent) -> Result<()> {
        let session = match self.resume_mode(&agent.name).as_deref() {
            Some("fork") => Session::Fork,
            Some(_) => Session::Resume,
            None if agent.runs > 0 => Session::Resume,
            None => Session::New,
        };
        let first = (agent.runs == 0 && !agent.task.is_empty()).then_some(agent.task.as_str());
        self.herdr_open_session(agent, session, first)
    }

    fn herdr_open_session(
        &self,
        agent: &Agent,
        session: Session,
        first: Option<&str>,
    ) -> Result<()> {
        let harness = harness::of(agent);
        let start_run = self.run_for(agent, session)?;
        let args = harness.herdr_args(&start_run)?;
        let env = harness.herdr_env(&start_run)?;
        let pane = self.herdr_agent_pane(agent)?;
        self.store.set_agent(&agent.name, "pane", &pane)?;
        let mut state = self.herdr_load_run(&agent.name);
        state.opened = crate::store::now();
        self.herdr_save_run(&agent.name, &state)?;
        // herdr starts the agent from the pane's shell, so what it needs
        // from the environment is exported there first.
        if !env.is_empty() {
            let line = env
                .iter()
                .map(|(k, v)| format!("{k}={}", quote(v)))
                .collect::<Vec<_>>()
                .join(" ");
            let export = self.herdr_fill(
                &self.cfg.herdr.run,
                &[("pane", &pane), ("cmd", &format!("export {line}"))],
            );
            self.herdr_start_when_ready(&agent.name, &export, &pane, HERDR_READY_WAIT)?;
        }
        let args: Vec<String> = args.iter().map(|a| quote(a)).collect();
        let start = self.herdr_fill(
            &herdr_start_template(&self.cfg.herdr.start),
            &[
                ("name", &herdr_name(&agent.name)),
                ("kind", harness.herdr_kind()),
                ("pane", &pane),
                ("args", &args.join(" ")),
            ],
        );
        self.herdr_start_when_ready(&agent.name, &start, &pane, HERDR_READY_WAIT)?;
        if let Some(text) = first {
            let name = format!("{session:?}").to_lowercase();
            self.herdr_begin_run(&agent.name, &name, text)?;
            self.herdr_prompt(&self.agent(&agent.name)?, text)?;
        }
        Ok(())
    }

    fn herdr_close_pane(&self, agent: &Agent) {
        if !agent.pane.is_empty() {
            let cmd = self.herdr_fill(&self.cfg.herdr.stop, &[("pane", &agent.pane)]);
            let _ = shell::sh(&cmd, None, None, Duration::from_secs(15));
        }
    }

    fn herdr_load_run(&self, name: &str) -> HerdrRun {
        std::fs::read_to_string(self.agent_dir(name).join("herdr-run.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    fn herdr_save_run(&self, name: &str, run: &HerdrRun) -> Result<()> {
        std::fs::write(
            self.agent_dir(name).join("herdr-run.json"),
            serde_json::to_string(run)?,
        )?;
        Ok(())
    }

    /// Add what the session has cost since this was last called to the
    /// agent's cost and the current run's.
    fn herdr_track_cost(&self, name: &str) -> Result<(HerdrRun, Option<harness::Live>)> {
        let agent = self.agent(name)?;
        let mut run = self.herdr_load_run(name);
        let harness = harness::of(&agent);
        // Claude Code's status line reports it; OpenCode's database has it.
        let live = std::fs::read_to_string(self.agent_dir(name).join("status-line.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .and_then(|v| harness.live_status(&v))
            .or_else(|| {
                (!agent.session_id.is_empty())
                    .then(|| harness.session_live(&self.cfg, &agent.session_id))
                    .flatten()
            });
        // Only the agent's current session: a stale status line from the one
        // before a checkpoint would undo the fresh start.
        let current = |l: &&harness::Live| {
            l.context_tokens > 0 && (l.session.is_empty() || l.session == agent.session_id)
        };
        if let Some(live) = live.as_ref().filter(current) {
            if live.context_tokens != agent.context_tokens.max(0) as u64 {
                let window = live
                    .context_window
                    .or_else(|| crate::context::window_for(&self.cfg, &live.model, None));
                self.note_context(&agent, live.context_tokens, window)?;
            }
        }
        if let Some(live) = &live {
            // A lower total means a new count (a new or forked session).
            let added = if live.session == run.session && live.total_cost_usd >= run.total {
                live.total_cost_usd - run.total
            } else {
                live.total_cost_usd
            };
            run.session = live.session.clone();
            run.total = live.total_cost_usd;
            run.run_cost += added;
            self.store.set_cost(name, agent.cost_usd + added)?;
            self.herdr_save_run(name, &run)?;
        }
        Ok((run, live))
    }

    /// A run starts, unless one already is going.
    fn herdr_begin_run(&self, name: &str, session: &str, prompt: &str) -> Result<()> {
        let (mut state, _) = self.herdr_track_cost(name)?;
        let Some(run) = self.store.claim_run(name)? else {
            return Ok(());
        };
        state.run_cost = 0.0;
        state.started = crate::store::now();
        self.herdr_save_run(name, &state)?;
        let agent = self.agent(name)?;
        let harness = harness::of(&agent);
        self.record(
            name,
            "run_start",
            json!({
                "run": run,
                "harness": harness.name(),
                "model": harness::model_of(harness, &agent, &self.cfg),
                "session": session,
                "prompt": truncate(prompt, 4000),
            }),
        );
        Ok(())
    }

    /// A run ended in `state`. Returns what `after_stage_run` reads: an
    /// interactive session gives no per-run tokens, turns or exit code.
    fn herdr_end_run(&self, agent: &Agent, state: &str) -> Result<Value> {
        let (mut run, live) = self.herdr_track_cost(&agent.name)?;
        let model = live.as_ref().map(|l| l.model.clone());
        // Context only from its current session, as in `herdr_track_cost`.
        let session = self.agent(&agent.name)?.session_id;
        let context = live
            .as_ref()
            .filter(|l| l.session.is_empty() || l.session == session);
        let n = self.agent(&agent.name)?.runs;
        let event = json!({
            "run": n,
            "state": state,
            "exit": null,
            "cost_usd": run.run_cost,
            "duration_ms": ((crate::store::now() - run.started) * 1000.0) as i64,
            "turns": null,
            "tokens": null,
            "models": model.filter(|m| !m.is_empty()).map(|m| vec![m]),
            "context_tokens": context.map(|l| l.context_tokens),
            "context_window": context.and_then(|l| l.context_window),
        });
        self.log_spend(agent, n, live.is_some(), &event);
        self.record(&agent.name, "run_end", event);
        run.run_cost = 0.0;
        self.herdr_save_run(&agent.name, &run)?;
        Ok(json!({
            "total_cost_usd": live.as_ref().map(|l| l.total_cost_usd),
            "context_tokens": context.map(|l| l.context_tokens),
        }))
    }

    /// Run `start`, which herdr refuses until the new pane's shell is at its
    /// prompt. A pane that never gets there is empty, so it's closed.
    fn herdr_start_when_ready(
        &self,
        name: &str,
        start: &str,
        pane: &str,
        wait: Duration,
    ) -> Result<()> {
        let began = std::time::Instant::now();
        loop {
            let out = shell::sh(start, None, None, Duration::from_secs(90))?;
            if out.ok() || !out.stderr.contains("agent_pane_busy") {
                out.into_stdout("herdr agent start")?;
                return Ok(());
            }
            if began.elapsed() >= wait {
                let stop = self.herdr_fill(&self.cfg.herdr.stop, &[("pane", pane)]);
                let _ = shell::sh(&stop, None, None, Duration::from_secs(10));
                self.store.set_agent(name, "pane", "")?;
                let reason = out.into_stdout("herdr agent start").unwrap_err();
                bail!("herdr's new pane wasn't ready, so drovr closed it: {reason}");
            }
            std::thread::sleep(HERDR_READY_POLL);
        }
    }

    /// herdr types prompts into the terminal, and macOS rejects any input
    /// line longer than its canonical limit (about 1 KB). Long or multi-line
    /// prompts go in a file and the agent is told to read it.
    fn herdr_prompt(&self, agent: &Agent, text: &str) -> Result<()> {
        if agent.pane.is_empty() {
            bail!("{} has no herdr pane", agent.name);
        }
        let text = if text.len() > HERDR_INLINE_MAX || text.contains('\n') {
            let dir = self.agent_dir(&agent.name).join("prompts");
            std::fs::create_dir_all(&dir)?;
            let file = dir.join(format!("{}.md", (crate::store::now() * 1000.0) as i64));
            std::fs::write(&file, text)?;
            format!("[drovr] Read {} and act on it.", file.display())
        } else {
            text.to_string()
        };
        let cmd = self.herdr_fill(
            &self.cfg.herdr.prompt,
            &[("target", &agent.pane), ("text", &text)],
        );
        shell::sh(&cmd, None, None, Duration::from_secs(30))?.into_stdout("herdr agent prompt")?;
        Ok(())
    }

    /// Run a shell command in a herdr pane via a script file, so the line
    /// typed into the pane stays short.
    fn herdr_run_script(&self, pane: &str, script: &str) -> Result<()> {
        let dir = home().join("scripts");
        std::fs::create_dir_all(&dir)?;
        let file = dir.join(format!("{}.sh", (crate::store::now() * 1000.0) as i64));
        std::fs::write(&file, script)?;
        let line = format!("sh {}", quote(&file.display().to_string()));
        let run = self.herdr_fill(&self.cfg.herdr.run, &[("pane", pane), ("cmd", &line)]);
        shell::sh(&run, None, None, Duration::from_secs(30))?.into_stdout("herdr pane run")?;
        Ok(())
    }

    /// A herdr agent's session, read from the CLI's own record of it, with
    /// a last line when it's waiting for you in its pane. None when there's
    /// no record to read.
    fn herdr_native(&self, agent: &Agent, max_lines: usize) -> Option<Vec<Line>> {
        if agent.session_id.is_empty() {
            return None;
        }
        let harness = harness::of(agent);
        let parse = |v: &Value, run: &mut Value| harness.parse_transcript(v, run);
        let items = match harness.transcript(&self.cfg, &agent.session_id)? {
            Transcript::File(path) => rendered_log_by(&path, &parse),
            Transcript::Events(events) => {
                let mut run = Value::Null;
                let mut items = vec![];
                for v in &events {
                    match parse(v, &mut run) {
                        Event::Lines(lines) => items.extend(lines.into_iter().map(Rendered::Line)),
                        Event::End(end) => items.push(Rendered::Result(end)),
                        Event::Session(_) | Event::Skip => {}
                    }
                }
                Arc::new(items)
            }
        };
        let prompts = self.agent_dir(&agent.name).join("prompts");
        let mut costs = Costs::default();
        let window = self.known_window(agent);
        let mut lines: Vec<Line> = items
            .iter()
            .map(|item| match item {
                Rendered::Line(l) if l.kind == "prompt" => Line {
                    kind: l.kind.clone(),
                    text: prompt_from_file(&l.text, &prompts).unwrap_or_else(|| l.text.clone()),
                },
                Rendered::Line(l) => l.clone(),
                Rendered::Result(v) => result_line(v, harness, &mut costs, window),
            })
            .collect();
        if self.herdr_load_run(&agent.name).status == "blocked" {
            lines.push(Line {
                kind: "waiting".into(),
                text: "Waiting for you in its herdr pane: a permission prompt or a question."
                    .into(),
            });
        }
        let skip = lines.len().saturating_sub(max_lines);
        Some(lines.split_off(skip))
    }

    fn herdr_read(&self, agent: &Agent, max_lines: usize) -> Result<Vec<Line>> {
        if agent.pane.is_empty() {
            return Ok(vec![]);
        }
        let n = max_lines.to_string();
        let cmd = self.herdr_fill(
            &self.cfg.herdr.read,
            &[("target", &agent.pane), ("lines", &n)],
        );
        let out = shell::sh(&cmd, None, None, Duration::from_secs(15))?
            .into_stdout("herdr agent read")?;
        let text = serde_json::from_str::<Value>(&out)
            .ok()
            .and_then(|v| find_key(&v, &["text", "content", "output"]))
            .unwrap_or(out);
        Ok(text
            .lines()
            .map(|l| Line {
                kind: "raw".into(),
                text: l.to_string(),
            })
            .collect())
    }

    /// For a CLI that names its own sessions (OpenCode), keep the session
    /// a herdr agent is in: the one herdr's integration reports, else, once
    /// a run ends and drovr doesn't know it yet (or the start forked one),
    /// the newest started in its folder since its pane opened.
    fn herdr_learn_session(&self, agent: &Agent, get: &str, ended: bool) -> Result<()> {
        let harness = harness::of(agent);
        if harness.picks_session_id() {
            return Ok(());
        }
        let fork = self.resume_mode(&agent.name).as_deref() == Some("fork");
        let id = herdr_session(get).or_else(|| {
            (ended && (agent.session_id.is_empty() || fork))
                .then(|| {
                    let opened = self.herdr_load_run(&agent.name).opened;
                    harness.latest_session(&self.cfg, &agent.cwd, opened)
                })
                .flatten()
        });
        if let Some(id) = id.filter(|id| *id != agent.session_id) {
            self.store.set_agent(&agent.name, "session_id", &id)?;
            if fork {
                std::fs::write(self.agent_dir(&agent.name).join("resumed"), "same")?;
            }
            self.record(&agent.name, "session", json!({ "session": id }));
        }
        Ok(())
    }

    /// Map herdr's view of agent states (working/blocked/done/idle) onto ours.
    pub fn refresh_herdr(&self) -> Result<()> {
        for agent in self.store.agents(None)? {
            if agent.backend != "herdr" || agent.pane.is_empty() || agent.run_state == "stopped" {
                continue;
            }
            let cmd = self.herdr_fill(&self.cfg.herdr.get, &[("target", &agent.pane)]);
            let Ok(out) = shell::sh(&cmd, None, None, Duration::from_secs(10)) else {
                continue;
            };
            if !out.ok() {
                // The pane, or the agent in it, is gone.
                if agent.run_state == "working" {
                    self.herdr_end_run(&agent, "stopped")?;
                }
                self.store.set_agent(&agent.name, "run_state", "stopped")?;
                continue;
            }
            let ended = agent.run_state == "working"
                && matches!(herdr_status(&out.stdout).as_deref(), Some("idle" | "done"));
            self.herdr_learn_session(&agent, &out.stdout, ended)?;
            let (mut run, _) = self.herdr_track_cost(&agent.name)?;
            let status = herdr_status(&out.stdout).unwrap_or_default();
            if run.status != status {
                run.status = status;
                self.herdr_save_run(&agent.name, &run)?;
            }
            let state = match herdr_status(&out.stdout).as_deref() {
                Some("working") | Some("blocked") => "working",
                Some("idle") | Some("done") => {
                    if agent.status.starts_with("done:") {
                        "done"
                    } else {
                        "idle"
                    }
                }
                _ => continue,
            };
            if state == agent.run_state {
                continue;
            }
            // You typed into the pane.
            if state == "working" {
                self.herdr_begin_run(&agent.name, "resume", "")?;
                continue;
            }
            let ended = agent.run_state == "working";
            if ended && crate::store::now() - run.started < HERDR_RUN_SETTLE {
                continue;
            }
            self.store.set_agent(&agent.name, "run_state", state)?;
            if ended {
                let end = self.herdr_end_run(&agent, state)?;
                if self.after_run(&self.agent(&agent.name)?, &end, "")? {
                    continue;
                }
            }
            self.maybe_wake(&agent.name)?;
        }
        Ok(())
    }
}

/// The new pane's id from `herdr pane split` output.
fn split_pane_id(stdout: &str) -> Option<String> {
    let v: Value = serde_json::from_str(stdout).unwrap_or(Value::String(stdout.trim().to_string()));
    // Each key searches the whole output: herdr's top-level "id" names the
    // request, so it mustn't win over a nested "pane_id".
    ["pane_id", "pane", "id"]
        .iter()
        .find_map(|key| find_key(&v, &[key]))
        .or_else(|| v.as_str().filter(|s| !s.is_empty()).map(String::from))
}

/// The focused pane's id from `herdr pane list` output:
/// `{"result":{"panes":[{"focused":true,"pane_id":"w1:p1", …}]}}`.
fn focused_pane(stdout: &str) -> Option<String> {
    let v: Value = serde_json::from_str(stdout).ok()?;
    v["result"]["panes"]
        .as_array()?
        .iter()
        .find(|pane| pane["focused"] == true)?["pane_id"]
        .as_str()
        .map(String::from)
}

/// The agent's status from `herdr agent get` output:
/// `{"result":{"agent":{"agent_status":"done", "pane_id":"w7:p1", …}}}`.
fn herdr_status(stdout: &str) -> Option<String> {
    let v: Value = serde_json::from_str(stdout).ok()?;
    v["result"]["agent"]["agent_status"]
        .as_str()
        .map(String::from)
        .or_else(|| find_key(&v, &["agent_status", "state", "status"]))
}

/// What a long prompt sent to a herdr pane said: `herdr_prompt` sends
/// `[drovr] Read <file> and act on it.` for a file in the agent's prompts
/// folder.
fn prompt_from_file(text: &str, prompts: &Path) -> Option<String> {
    let file = text
        .strip_prefix("[drovr] Read ")?
        .strip_suffix(" and act on it.")?;
    let file = Path::new(file);
    if file.parent()? != prompts {
        return None;
    }
    std::fs::read_to_string(file).ok()
}

/// The session herdr's integration reports for an agent in `herdr agent
/// get` output: `agent_session: {"agent": "opencode", "kind": "id",
/// "value": "ses_…"}`.
fn herdr_session(stdout: &str) -> Option<String> {
    let v: Value = serde_json::from_str(stdout).ok()?;
    let s = &v["result"]["agent"]["agent_session"];
    (s["kind"] == "id")
        .then(|| s["value"].as_str())
        .flatten()
        .filter(|id| !id.is_empty())
        .map(String::from)
}

/// The `herdr.start` template with the agent's kind as `{kind}`. A config
/// written before OpenCode ran in herdr says `--kind claude`.
fn herdr_start_template(template: &str) -> String {
    if template.contains("{kind}") {
        template.to_string()
    } else {
        template.replace("--kind claude", "--kind {kind}")
    }
}

/// herdr agent names: `[a-z][a-z0-9_-]{0,31}`.
fn herdr_name(name: &str) -> String {
    name.chars()
        .take(32)
        .collect::<String>()
        .trim_end_matches(['-', '_'])
        .to_string()
}

pub fn answer_text(item: &Item, you: &str) -> String {
    let you = capitalize(you);
    match (item.kind.as_str(), item.status.as_str()) {
        ("command", "rejected") => format!(
            "{you} rejected command #{} ({}): {}",
            item.id, item.title, item.answer
        ),
        ("command", _) => format!("Command #{} result:\n{}", item.id, item.answer),
        ("confluence", "rejected") => format!(
            "{you} sent back your Confluence page #{} ({}): {}",
            item.id, item.title, item.answer
        ),
        ("confluence" | "jira", _) => format!("#{} ({}): {}", item.id, item.title, item.answer),
        (_, "rejected") => format!(
            "{you} declined to answer #{} ({}): {}",
            item.id, item.title, item.answer
        ),
        _ => format!(
            "{you} answered #{} ({}): {}",
            item.id, item.title, item.answer
        ),
    }
}

/// "the human" → "The human" at the start of a sentence; names are unchanged.
pub fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// Turn one stream-json event into readable lines.
/// The line for the end of a run (a harness's `Event::End`): how it ended,
/// how long it took, and what it cost (which depends on the runs before it,
/// through `costs`) or the tokens it used, as far as the harness says.
/// `window` is the agent's known context window, for a run that doesn't
/// report its own.
fn result_line(v: &Value, harness: &dyn Harness, costs: &mut Costs, window: Option<u64>) -> Line {
    let mut text = String::from(if v["is_error"] == true {
        "failed"
    } else {
        "finished"
    });
    if let Some(ms) = v["duration_ms"].as_f64() {
        text += &format!(" in {:.0}s", ms / 1000.0);
    }
    if let Some(cost) = harness.run_cost(v, costs) {
        text += &format!(" · ${cost:.3}");
    }
    if let (Some(input), Some(output)) = (v["input_tokens"].as_u64(), v["output_tokens"].as_u64()) {
        text += &format!(" · {input} tokens in, {output} out");
    }
    if let Some(turns) = v["num_turns"].as_i64() {
        text += &format!(" · {turns} turns");
    }
    if let Some(ctx) = v["context_tokens"].as_u64().filter(|t| *t > 0) {
        text += &format!(" · {} context", crate::context::short(ctx));
        if let Some(p) = crate::context::percent(ctx, v["context_window"].as_u64().or(window)) {
            text += &format!(" ({p}%)");
        }
    }
    Line {
        kind: "final".into(),
        text,
    }
}

/// How a run ended (its last `Event::End`), from its whole log.
fn run_end(log: &str, harness: &dyn Harness) -> Option<Value> {
    let mut state = Value::Null;
    log.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter_map(|v| match harness.parse(&v, &mut state) {
            Event::End(end) => Some(end),
            _ => None,
        })
        .last()
}

/// One event of a run log, ready to show. The end of a run keeps what its
/// line needs, since its cost is worked out when the output is put together.
#[derive(Clone)]
enum Rendered {
    Line(Line),
    Result(Value),
}

/// A run log parsed up to `parsed_to`. Logs only grow while a run writes
/// them, so the next read starts there.
struct RunLog {
    /// The file's inode: a removed agent's logs can be replaced by a new
    /// agent's with the same name.
    ino: u64,
    parsed_to: u64,
    items: Arc<Vec<Rendered>>,
    /// What the harness kept from the lines parsed so far.
    state: Value,
}

/// Run logs already parsed in this process. The app asks for an agent's
/// output every 1.5 s; without this it re-read and re-parsed every log of
/// every run each time.
fn run_logs() -> &'static Mutex<HashMap<PathBuf, RunLog>> {
    static LOGS: OnceLock<Mutex<HashMap<PathBuf, RunLog>>> = OnceLock::new();
    LOGS.get_or_init(Default::default)
}

/// A run log's events, parsing only what was added since the last call.
fn rendered_log(path: &Path, harness: &dyn Harness) -> Arc<Vec<Rendered>> {
    // The harness keeps its own state under "h"; the context of the latest
    // step goes under "ctx", for the run's end when it doesn't say.
    rendered_log_by(path, &|v, run| {
        if let Some(t) = harness.context_tokens(&v.to_string()) {
            run["ctx"] = json!(t);
        }
        match harness.parse(v, &mut run["h"]) {
            Event::End(mut end) => {
                if end["context_tokens"].is_null() && run["ctx"].is_u64() {
                    end["context_tokens"] = run["ctx"].clone();
                }
                Event::End(end)
            }
            other => other,
        }
    })
}

/// A log of JSON lines read with `parse`, parsing only what was added
/// since the last call: a run log, or an interactive session's transcript.
fn rendered_log_by(path: &Path, parse: &dyn Fn(&Value, &mut Value) -> Event) -> Arc<Vec<Rendered>> {
    use std::io::{Read, Seek, SeekFrom};
    use std::os::unix::fs::MetadataExt;
    let Ok(meta) = std::fs::metadata(path) else {
        return Arc::default();
    };
    let mut logs = run_logs().lock().unwrap_or_else(|e| e.into_inner());
    if logs.len() > 4096 {
        logs.clear();
    }
    let fresh = || RunLog {
        ino: meta.ino(),
        parsed_to: 0,
        items: Arc::default(),
        state: Value::Null,
    };
    let log = logs.entry(path.to_path_buf()).or_insert_with(fresh);
    if log.ino != meta.ino() || meta.len() < log.parsed_to {
        *log = fresh();
    }
    if meta.len() > log.parsed_to {
        let mut buf = Vec::new();
        if let Ok(mut f) = std::fs::File::open(path) {
            if f.seek(SeekFrom::Start(log.parsed_to)).is_ok() {
                let _ = f.take(meta.len() - log.parsed_to).read_to_end(&mut buf);
            }
        }
        // Whole lines only: the run may be mid-way through writing the last
        // one. A last line without a newline counts once it's complete JSON.
        let mut end = buf.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
        if end < buf.len() && serde_json::from_slice::<Value>(&buf[end..]).is_ok() {
            end = buf.len();
        }
        let items = Arc::make_mut(&mut log.items);
        for line in String::from_utf8_lossy(&buf[..end]).lines() {
            let Ok(v) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            match parse(&v, &mut log.state) {
                Event::Lines(lines) => items.extend(lines.into_iter().map(Rendered::Line)),
                Event::End(end) => items.push(Rendered::Result(end)),
                Event::Session(_) | Event::Skip => {}
            }
        }
        log.parsed_to += end as u64;
    }
    log.items.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An engine with a group (lead and worker) and a solo agent, its
    /// standing instructions set to `files`.
    fn instructions_engine(case: &str, files: &[String]) -> (PathBuf, Engine) {
        let dir = std::env::temp_dir().join(format!("drovr-instr-{}-{case}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = Config::default();
        cfg.defaults.auto_wake = false;
        cfg.defaults.instructions = files.to_vec();
        let engine = Engine::with(
            Store::open(&dir.join("t.db")).unwrap(),
            cfg,
            PathBuf::from("drovr"),
        );
        engine
            .store
            .add_group("ig", "", "", "/tmp", "", true)
            .unwrap();
        for (name, group, role) in [
            (format!("{case}-lead"), "ig", "orchestrator"),
            (format!("{case}-api"), "ig", "worker"),
            (format!("{case}-solo"), "", "solo"),
        ] {
            engine
                .store
                .add_agent(&Agent {
                    name,
                    group_name: group.into(),
                    role: role.into(),
                    ..Agent::default()
                })
                .unwrap();
        }
        (dir, engine)
    }

    fn prompt_of(engine: &Engine, name: &str) -> String {
        let agent = engine.agent(name).unwrap();
        let path = engine.system_prompt_file(&agent).unwrap();
        std::fs::read_to_string(path).unwrap()
    }

    /// A temporary folder, removed when it's dropped.
    struct TempDir(PathBuf);

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A first headless run that announces its session (or not), then is
    /// interrupted by Stop or Send now before the finish hook can save it.
    fn interrupted_run(harness: &str, send_now: bool, started: bool) {
        use std::os::unix::fs::PermissionsExt;

        let name = format!("{harness}-interrupt-{send_now}-{started}");
        let dir = TempDir(home().join("agents").join(&name));
        std::fs::create_dir_all(&dir.0).unwrap();
        let fake = dir.0.join(harness);
        let session = uuid::Uuid::new_v4().to_string();
        let announce = match harness {
            "codex" => json!({ "type": "thread.started", "thread_id": session }),
            _ => json!({ "type": "step_start", "timestamp": 1, "sessionID": session,
                         "part": { "type": "step-start" } }),
        };
        std::fs::write(
            &fake,
            format!(
                r#"#!/bin/sh
if [ -f ready ]; then
    printf '%s\0' "$@" > next-args
    exit 0
fi
if [ "$(cat)" = started ]; then
    echo '{announce}'
fi
printf '{{"type":"'
touch ready
exec sleep 30
"#
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut cfg = Config::default();
        let command = fake.display().to_string();
        match harness {
            "codex" => cfg.codex.command = command,
            _ => cfg.opencode.command = command,
        }
        let engine = Engine::with(
            Store::open(&dir.0.join("test.db")).unwrap(),
            cfg,
            "/usr/bin/true".into(),
        );
        let agent = engine
            .start_agent(NewAgent {
                name: name.clone(),
                harness: harness.into(),
                cwd: dir.0.display().to_string(),
                task: if started { "started" } else { "starting" }.into(),
                ..Default::default()
            })
            .unwrap();

        let wait_for = |file: &str| {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while !dir.0.join(file).exists() {
                assert!(std::time::Instant::now() < deadline, "waiting for {file}");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        wait_for("ready");
        if send_now {
            let id = engine.store.send("human", &name, "next", "").unwrap();
            assert_eq!(engine.send_now(&name, id).unwrap(), "started");
        } else {
            engine.stop_by_you(&name).unwrap();
            assert_eq!(engine.prompt_from_you(&name, "next").unwrap(), "started");
        }
        wait_for("runs/2.exit");
        assert!(!dir.0.join("runs/1.exit").exists());
        assert!(!run_alive(agent.pid, &name));
        let argv = std::fs::read_to_string(dir.0.join("next-args")).unwrap();
        let args: Vec<_> = argv.split_terminator('\0').collect();
        let resume = match harness {
            "codex" => "resume",
            _ => "--session",
        };
        if started {
            assert!(
                args.windows(2).any(|w| w == [resume, session.as_str()]),
                "{harness}: missing {resume} {session} in {args:?}"
            );
            assert_eq!(engine.agent(&name).unwrap().session_id, session);
        } else {
            assert!(!args.contains(&resume), "{harness}: {args:?}");
            assert!(engine.agent(&name).unwrap().session_id.is_empty());
        }
    }

    #[test]
    fn stop_recovers_only_an_announced_session() {
        for harness in ["codex", "opencode"] {
            for started in [false, true] {
                interrupted_run(harness, false, started);
            }
        }
    }

    #[test]
    fn send_now_recovers_only_an_announced_session() {
        for harness in ["codex", "opencode"] {
            for started in [false, true] {
                interrupted_run(harness, true, started);
            }
        }
    }

    /// A standing file that links `links`, with skills under `skills/`.
    fn skills_engine(case: &str, standing: &str, skills: &[(&str, &str)]) -> (TempDir, Engine) {
        let dir = std::env::temp_dir().join(format!("drovr-skl-{}-{case}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (name, body) in skills {
            std::fs::create_dir_all(dir.join("skills").join(name)).unwrap();
            std::fs::write(dir.join("skills").join(name).join("SKILL.md"), body).unwrap();
        }
        let file = dir.join("skills/drovr-sre-standing-rules/SKILL.md");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, standing).unwrap();
        let mut cfg = Config::default();
        cfg.defaults.auto_wake = false;
        cfg.defaults.instructions = vec![file.display().to_string()];
        cfg.retro.skills_dir = dir.join("skills").display().to_string();
        let engine = Engine::with(
            Store::open(&dir.join("t.db")).unwrap(),
            cfg,
            PathBuf::from("drovr"),
        );
        for (name, stage) in [
            (format!("{case}-solo"), ""),
            (format!("{case}-builder"), "self_improve"),
        ] {
            engine
                .store
                .add_agent(&Agent {
                    name,
                    role: "solo".into(),
                    stage: stage.into(),
                    ..Agent::default()
                })
                .unwrap();
        }
        (TempDir(dir), engine)
    }

    #[test]
    fn linked_skills_follow_their_file() {
        let (_d, engine) = skills_engine(
            "follow",
            "Use pnpm.\n\n## Always load\n\n- terraform-plans\n",
            &[(
                "terraform-plans",
                "---\nname: tp\n---\n\nAlways plan first.\n",
            )],
        );
        let p = prompt_of(&engine, "follow-solo");
        let a = p.find("### drovr-sre-standing-rules").expect(&p);
        let b = p.find("### terraform-plans").expect(&p);
        assert!(a < b, "{p}");
        assert!(p[b..].contains("Always plan first."), "{p}");
    }

    #[test]
    fn a_missing_link_is_reported() {
        for name in [
            "nope",
            "../etc/passwd",
            "Has-Caps",
            "-lead",
            &"a".repeat(65),
        ] {
            let (_d, engine) = skills_engine(
                "missing-link",
                &format!("Rules.\n\n## Always load\n\n- {name}\n"),
                &[],
            );
            let p = prompt_of(&engine, "missing-link-solo");
            let want = format!("drovr couldn't find skill {name} (linked from SKILL.md). Tell");
            assert!(p.contains(&want), "{name}\n{p}");
        }
    }

    #[test]
    fn linked_skills_share_the_cap() {
        let (_d, engine) = skills_engine(
            "linkcap",
            &format!(
                "{}\n\n## Always load\n\n- big-a\n- big-b\n- big-c\n",
                "x".repeat(50_000)
            ),
            &[
                ("big-a", &"a".repeat(15_000)),
                ("big-b", &"b".repeat(15_000)),
                ("big-c", &"c".repeat(15_000)),
            ],
        );
        let p = prompt_of(&engine, "linkcap-solo");
        assert!(
            p.contains("drovr left out the rest"),
            "{}",
            &p[p.len() - 500..]
        );
    }

    #[test]
    fn unlinked_skills_are_indexed() {
        let (_d, engine) = skills_engine(
            "index",
            "Rules.\n",
            &[(
                "helm-upgrades",
                "---\ndescription: Upgrade charts\n---\nbody\n",
            )],
        );
        let p = prompt_of(&engine, "index-solo");
        assert!(p.contains("## Skills"), "{p}");
        assert!(p.contains("- helm-upgrades: Upgrade charts"), "{p}");
    }

    #[test]
    fn the_builder_gets_no_standing_rules_or_index() {
        let (_d, engine) = skills_engine(
            "builder",
            "Rules.\n",
            &[("helm-upgrades", "---\ndescription: d\n---\nbody\n")],
        );
        let p = prompt_of(&engine, "builder-builder");
        assert!(!p.contains("## Standing instructions"), "{p}");
        assert!(!p.contains("## Skills"), "{p}");
    }

    #[test]
    fn the_builder_hears_nothing_of_your_work_setup() {
        let (_d, mut engine) = skills_engine("worksetup", "Rules.\n", &[]);
        engine.cfg.memory.dir = "/work/memory".into();
        engine.cfg.datadog.pup = true;
        engine.cfg.datadog.site = "datadoghq.com".into();
        let p = prompt_of(&engine, "worksetup-solo");
        assert!(p.contains("## Memory") && p.contains("## Datadog"), "{p}");
        let p = prompt_of(&engine, "worksetup-builder");
        assert!(!p.contains("## Memory") && !p.contains("## Datadog"), "{p}");
        assert!(!p.contains("/work/memory"), "{p}");
    }

    #[test]
    fn only_a_builders_mcp_server_gets_your_ssh_agent() {
        let agent = |stage: &str| Agent {
            name: "a".into(),
            stage: stage.into(),
            ..Agent::default()
        };
        let sock = || Some("/tmp/agent.sock".to_string());
        let cases = [
            (crate::self_improve::STAGE, sock(), Some("/tmp/agent.sock")),
            (crate::self_improve::STAGE, None, None),
            ("", sock(), None),
            ("build", sock(), None),
        ];
        for (stage, given, want) in cases {
            let env = mcp_env(&agent(stage), given);
            assert_eq!(env["SSH_AUTH_SOCK"].as_str(), want, "{stage:?}");
            assert_eq!(env["DROVR_HOME"], home().display().to_string(), "{stage:?}");
        }
    }

    #[test]
    fn a_builders_run_starts_its_own_guard() {
        let tmp = TempDir(
            std::env::temp_dir().join(format!("drovr-guard-script-{}", std::process::id())),
        );
        std::fs::create_dir_all(&tmp.0).unwrap();
        let engine = Engine::with(
            Store::open(&tmp.0.join("t.db")).unwrap(),
            Config::default(),
            "/opt/drovr".into(),
        );
        let dir = Path::new("/d/runs");
        let agent = |stage: &str| Agent {
            name: "self-x".into(),
            stage: stage.into(),
            ..Agent::default()
        };
        let builder = engine.run_script(&agent(crate::self_improve::STAGE), dir, 3);
        assert!(
            builder.starts_with("/opt/drovr hook guard self-x $$ /d/runs/3.jsonl & "),
            "{builder}"
        );
        assert!(
            builder.ends_with("exec /opt/drovr hook finished self-x"),
            "{builder}"
        );
        let other = engine.run_script(&agent(""), dir, 3);
        assert!(!other.contains("hook guard"), "{other}");
        assert!(
            other.starts_with("\"$0\" \"$@\" < /d/runs/3.prompt"),
            "{other}"
        );
    }

    #[test]
    fn how_a_builders_runs_end_its_build() {
        use crate::self_improve::testing::Build;
        let b = Build::new("eng-stop");
        b.engine.stop_by_you(&b.agent.name).unwrap();
        assert_eq!(b.last(), ("failed".into(), "stopped".into()));

        // (case, log, stderr, exit, run_state before, state, result)
        let budget = r#"{"type":"result","subtype":"error_max_budget_usd","is_error":true}"#;
        let fine = r#"{"type":"result","subtype":"success","is_error":false,"result":"asked"}"#;
        let cases = [
            (
                "eng-budget",
                budget,
                "",
                Some("1"),
                "working",
                "failed",
                "error_max_budget_usd",
            ),
            (
                "eng-crash",
                "",
                "",
                Some("2"),
                "working",
                "failed",
                "the run exited with 2",
            ),
            (
                "eng-stderr",
                "",
                "warning: ignored\nError: MCP tool mcp__drovr__approve not found\n\n",
                Some("1"),
                "working",
                "failed",
                "the run exited with 1: Error: MCP tool mcp__drovr__approve not found",
            ),
            ("eng-fine", fine, "", Some("0"), "working", "building", ""),
            // `send_now` stops a run to start the next one.
            ("eng-killed", "", "", None, "stopped", "building", ""),
        ];
        for (case, log, err, exit, run_state, state, result) in cases {
            let b = Build::new(case);
            let name = &b.agent.name;
            b.engine
                .store
                .set_agent(name, "run_state", run_state)
                .unwrap();
            let runs = b.engine.agent_dir(name).join("runs");
            std::fs::write(runs.join("0.jsonl"), format!("{log}\n")).unwrap();
            std::fs::write(runs.join("0.err"), err).unwrap();
            let _ = std::fs::remove_file(runs.join("0.exit"));
            if let Some(code) = exit {
                std::fs::write(runs.join("0.exit"), code).unwrap();
            }
            b.engine.finished(name).unwrap();
            assert_eq!(b.last(), (state.into(), result.into()), "{case}");
        }
    }

    #[test]
    fn spawn_drops_work_env() {
        use crate::self_improve::testing::FakeKeychain;
        let dir = std::env::temp_dir().join(format!("drovr-child-env-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = Config::default();
        cfg.datadog.pup = true;
        cfg.datadog.site = "datadoghq.com".into();
        cfg.self_improve.claude_config_dir = dir.join("claude").display().to_string();
        let engine = Engine::with(Store::open(&dir.join("t.db")).unwrap(), cfg, "drovr".into())
            .with_keychain(std::sync::Arc::new(FakeKeychain(Some(
                "sk-ant-test".into(),
            ))));
        let agent = |stage: &str| Agent {
            name: "b".into(),
            stage: stage.into(),
            ..Agent::default()
        };
        let inherited: EnvVars = [
            ("PATH", "/usr/bin"),
            ("HOME", "/Users/me"),
            ("TERM", "xterm"),
            ("GITHUB_TOKEN", "ghp_x"),
            ("AWS_SECRET_ACCESS_KEY", "aws"),
            ("DD_API_KEY", "dd"),
            ("ANTHROPIC_BASE_URL", "https://work"),
            ("ANTHROPIC_API_KEY", "sk-ant-work"),
            ("CLAUDE_CONFIG_DIR", "/Users/me/.claude-work"),
            ("SSH_AUTH_SOCK", "/tmp/agent.sock"),
            ("DROVR_CONFIG", "/Users/me/drovr.toml"),
            ("XDG_CONFIG_HOME", "/Users/me/.xdg"),
        ]
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .to_vec();
        let harness_env = vec![("FROM_HARNESS".to_string(), "1".to_string())];
        let value = |env: &EnvVars, k: &str| {
            env.iter()
                .find(|(name, _)| name == k)
                .map(|(_, v)| v.clone())
        };

        let (env, clear) = engine
            .child_env_from(
                &agent(crate::self_improve::STAGE),
                harness_env.clone(),
                inherited.clone(),
            )
            .unwrap();
        assert!(clear);
        let config_dir = dir.join("claude/b").display().to_string();
        let cache = crate::self_improve::cache_dir("b");
        let at = |p: &str| cache.join(p).display().to_string();
        let (cache_cargo, cache_target, cache_store) =
            (at("cargo"), at("target"), at("pnpm/store"));
        let cases = [
            ("PATH", Some("/usr/bin")),
            ("HOME", Some("/Users/me")),
            ("TERM", Some("xterm")),
            ("DROVR_CONFIG", Some("/Users/me/drovr.toml")),
            ("XDG_CONFIG_HOME", Some("/Users/me/.xdg")),
            // Claude Code gets the key from its helper; no process sees it.
            ("ANTHROPIC_API_KEY", None),
            ("CLAUDE_CONFIG_DIR", Some(config_dir.as_str())),
            ("CARGO_HOME", Some(cache_cargo.as_str())),
            ("CARGO_TARGET_DIR", Some(cache_target.as_str())),
            ("pnpm_config_store_dir", Some(cache_store.as_str())),
            ("DROVR_AGENT", Some("b")),
            ("GITHUB_TOKEN", None),
            ("AWS_SECRET_ACCESS_KEY", None),
            ("DD_API_KEY", None),
            ("DD_SITE", None),
            ("ANTHROPIC_BASE_URL", None),
            ("FROM_HARNESS", None),
            ("SSH_AUTH_SOCK", None),
        ];
        for (k, want) in cases {
            assert_eq!(value(&env, k).as_deref(), want, "{k}");
        }
        assert!(value(&env, "DROVR_HOME").is_some());

        let (env, clear) = engine
            .child_env_from(&agent(""), harness_env, inherited)
            .unwrap();
        assert!(!clear);
        assert_eq!(value(&env, "DD_SITE").as_deref(), Some("datadoghq.com"));
        assert_eq!(value(&env, "FROM_HARNESS").as_deref(), Some("1"));
        assert_eq!(value(&env, "PATH"), None);

        let no_key = Engine::with(
            Store::open(&dir.join("t.db")).unwrap(),
            engine.cfg.clone(),
            "drovr".into(),
        )
        .with_keychain(std::sync::Arc::new(FakeKeychain(None)));
        assert!(no_key
            .child_env(&agent(crate::self_improve::STAGE), vec![])
            .is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn standing_size_counts_files_and_links_each_capped() {
        let (_d, engine) = skills_engine(
            "size",
            &format!(
                "{}\n\n## Always load\n\n- big\n- nope\n",
                "x".repeat(30_000)
            ),
            &[("big", &"y".repeat(5_000))],
        );
        let n = standing_size(&engine.cfg);
        assert!((24_900..=25_100).contains(&n), "{n}");
        let (_d, engine) = skills_engine("size2", "short", &[]);
        assert!(standing_size(&engine.cfg) < 100);
    }

    #[test]
    fn standing_instructions_reach_every_agent() {
        let dir = std::env::temp_dir().join(format!("drovr-instr-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("skills/drovr-sre-standing-rules")).unwrap();
        let a = dir.join("a.md");
        std::fs::write(&a, "Use pnpm.").unwrap();
        let skill = dir.join("skills/drovr-sre-standing-rules/SKILL.md");
        std::fs::write(
            &skill,
            "---\nname: rules\ndescription: d\n---\n\nNo cd prefixes.\n",
        )
        .unwrap();
        let files = [a.display().to_string(), skill.display().to_string()];
        let (_d, engine) = instructions_engine("all", &files);
        for name in ["all-lead", "all-api", "all-solo"] {
            let p = prompt_of(&engine, name);
            for want in [
                "## Standing instructions",
                "### a.md",
                "Use pnpm.",
                "### drovr-sre-standing-rules",
                "No cd prefixes.",
            ] {
                assert!(p.contains(want), "{name}: {want}\n{p}");
            }
            assert!(!p.contains("description:"), "{name}\n{p}");
            assert!(
                p.find("## Standing instructions").unwrap()
                    > p.find("You are the drovr agent").unwrap(),
                "{name}\n{p}"
            );
        }
    }

    #[test]
    fn missing_instruction_file_is_reported() {
        let (_d, engine) = instructions_engine("missing", &["/nonexistent/rules.md".into()]);
        let p = prompt_of(&engine, "missing-solo");
        assert!(
            p.contains("drovr couldn't read /nonexistent/rules.md"),
            "{p}"
        );
        assert!(p.contains("### rules.md"), "{p}");
    }

    #[test]
    fn tilde_instruction_paths_are_expanded() {
        let (_d, engine) = instructions_engine("tilde", &["~/drovr-nonexistent-xyz.md".into()]);
        let p = prompt_of(&engine, "tilde-solo");
        let want = crate::config::expand_tilde("~/drovr-nonexistent-xyz.md");
        assert!(p.contains(&format!("couldn't read {want}")), "{p}");
        assert!(!p.contains("couldn't read ~/"), "{p}");
    }

    #[test]
    fn instruction_contents_are_not_personalized() {
        let dir = std::env::temp_dir().join(format!("drovr-instr-pers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("rules.md");
        std::fs::write(&f, "ask the human first").unwrap();
        let (_d, mut engine) = instructions_engine("pers", &[f.display().to_string()]);
        engine.cfg.defaults.your_name = "Izz".into();
        let p = prompt_of(&engine, "pers-solo");
        assert!(p.contains("ask the human first"), "{p}");
        assert!(p.contains("Izz wants these followed"), "{p}");
    }

    #[test]
    fn instructions_are_capped_in_total() {
        let dir = std::env::temp_dir().join(format!("drovr-instr-cap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let files: Vec<String> = ["one", "two", "three"]
            .iter()
            .map(|n| {
                let f = dir.join(format!("{n}.md"));
                std::fs::write(&f, "x".repeat(25_000)).unwrap();
                f.display().to_string()
            })
            .collect();
        let (_d, engine) = instructions_engine("cap", &files);
        let p = prompt_of(&engine, "cap-solo");
        assert!(p.contains("### one.md") && p.contains("### two.md"), "{p}");
        assert!(!p.contains("### three.md"));
        assert!(p.contains(
            "- drovr left out the rest: standing instructions are capped at 60,000 characters."
        ));
    }

    #[test]
    fn no_instructions_no_section() {
        let (_d, engine) = instructions_engine("none", &[]);
        assert!(!prompt_of(&engine, "none-solo").contains("Standing instructions"));
    }

    #[test]
    fn edited_instructions_apply_next_run() {
        let dir = std::env::temp_dir().join(format!("drovr-instr-edit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("rules.md");
        std::fs::write(&f, "v1").unwrap();
        let (_d, engine) = instructions_engine("edit", &[f.display().to_string()]);
        assert!(prompt_of(&engine, "edit-solo").contains("v1"));
        std::fs::write(&f, "v2").unwrap();
        let p = prompt_of(&engine, "edit-solo");
        assert!(p.contains("v2") && !p.contains("v1"), "{p}");
    }

    #[test]
    fn an_agent_runs_on_its_model_then_its_stages_then_the_default() {
        let mut cfg = Config::default();
        cfg.stages
            .models
            .insert("research".into(), "claude-haiku-5-5".into());
        for (picked, stage, want) in [
            ("", "", ""),
            ("claude-opus-5-5", "", "claude-opus-5-5"),
            ("", "research", "claude-haiku-5-5"),
            ("claude-opus-5-5", "research", "claude-opus-5-5"),
            ("  claude-opus-5-5 ", "research", "claude-opus-5-5"),
            ("", "build", ""),
            ("   ", "research", "claude-haiku-5-5"),
        ] {
            assert_eq!(
                agent_model(&cfg, picked, stage),
                want,
                "{picked:?} {stage:?}"
            );
        }
    }

    #[test]
    fn a_new_agents_effort_is_the_picked_one_else_its_stages() {
        let mut cfg = Config::default();
        cfg.stages.efforts.insert("research".into(), "low".into());
        for (picked, stage, want) in [
            ("", "", ""),
            ("high", "", "high"),
            ("", "research", "low"),
            ("high", "research", "high"),
            (" high ", "build", "high"),
            ("  ", "research", "low"),
        ] {
            assert_eq!(
                agent_effort(&cfg, picked, stage),
                want,
                "{picked:?} {stage:?}"
            );
        }
    }

    #[test]
    fn workers_you_dont_approve_run_on_the_leads_model() {
        let lead = |model: &str| Agent {
            model: model.into(),
            ..Agent::default()
        };
        for (lead_model, auto, stage, asked, want) in [
            // Started without you: the lead's model, unless it names one.
            ("claude-opus-5-5", true, "", "", "claude-opus-5-5"),
            (
                "claude-opus-5-5",
                true,
                "",
                "claude-sonnet-5-5",
                "claude-sonnet-5-5",
            ),
            ("", true, "", "", ""),
            // A stage follows the handoff you approved: its own model or the default.
            ("claude-opus-5-5", true, "research", "", ""),
            (
                "claude-opus-5-5",
                true,
                "research",
                "claude-sonnet-5-5",
                "claude-sonnet-5-5",
            ),
            // You approve it in the Inbox, where you can pick one.
            ("claude-opus-5-5", false, "", "", ""),
            (
                "claude-opus-5-5",
                false,
                "",
                "claude-sonnet-5-5",
                "claude-sonnet-5-5",
            ),
        ] {
            assert_eq!(
                worker_model(&lead(lead_model), auto, stage, asked),
                want,
                "{lead_model:?} auto={auto} {stage:?} {asked:?}"
            );
        }
    }

    #[test]
    fn approving_a_worker_offers_its_default_model() {
        let dir = std::env::temp_dir().join(format!("drovr-spawn-model-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = Config::default();
        cfg.orchestrator.auto_spawn = false;
        cfg.defaults.auto_wake = false;
        cfg.defaults.model = "claude-sonnet-5-5".into();
        cfg.stages
            .models
            .insert("research".into(), "claude-haiku-5-5".into());
        let engine = Engine::with(
            Store::open(&dir.join("t.db")).unwrap(),
            cfg,
            PathBuf::from("drovr"),
        );
        engine
            .store
            .add_group("g", "", "", "/tmp", "", true)
            .unwrap();
        engine
            .store
            .add_agent(&Agent {
                name: "g-lead".into(),
                group_name: "g".into(),
                role: "orchestrator".into(),
                model: "claude-opus-5-5".into(),
                run_state: "working".into(),
                ..Agent::default()
            })
            .unwrap();
        let offered = |name: &str, stage: &str| {
            let r = engine
                .spawn_worker("g-lead", name, "do it", "", stage, "")
                .unwrap();
            let item = engine
                .store
                .item(r["pending_approval"].as_i64().unwrap())
                .unwrap()
                .unwrap();
            (
                item.payload["model"].as_str().unwrap().to_string(),
                item.payload["default_model"].as_str().unwrap().to_string(),
            )
        };
        assert_eq!(offered("api", ""), ("".into(), "claude-sonnet-5-5".into()));
        assert_eq!(
            offered("", "research"),
            ("".into(), "claude-haiku-5-5".into())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_model_you_type_when_approving() {
        for (answer, want) in [
            ("approve", None),
            ("Approve", None),
            ("approve model=claude-opus-5-5", Some("claude-opus-5-5")),
            ("Approve model= claude-opus-5-5 ", Some("claude-opus-5-5")),
            ("Approve model=  ", None),
            (
                "approve model=gw/openai/gpt-6.2-sol effort=high",
                Some("gw/openai/gpt-6.2-sol"),
            ),
        ] {
            assert_eq!(picked_model(answer).as_deref(), want, "{answer:?}");
        }
    }

    #[test]
    fn the_effort_you_pick_when_approving() {
        for (answer, want) in [
            ("approve", None),
            ("approve effort=high", Some("high")),
            ("approve model=x effort= xhigh ", Some("xhigh")),
            ("approve effort= ", None),
        ] {
            assert_eq!(picked_effort(answer).as_deref(), want, "{answer:?}");
        }
    }

    #[test]
    fn the_effort_choices_are_the_models_levels_and_what_the_config_gives() {
        let dir =
            std::env::temp_dir().join(format!("drovr-effort-choices-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = Config::default();
        cfg.effort.insert("gpt-6.2-sol".into(), "xhigh".into());
        cfg.stages.efforts.insert("research".into(), "low".into());
        cfg.stages
            .models
            .insert("research".into(), "gw/openai/gpt-6.2-sol".into());
        let engine = Engine::with(
            Store::open(&dir.join("t.db")).unwrap(),
            cfg,
            PathBuf::from("drovr"),
        );
        let models: crate::catalogue::Models = [
            ("gw/openai/gpt-6.2-sol", Some(vec!["low", "high", "xhigh"])),
            ("gw/openai/gpt-4o", Some(vec![])),
            ("gw/x/unsaid", None),
        ]
        .into_iter()
        .map(|(k, e)| {
            let efforts = e.map(|v| v.into_iter().map(String::from).collect());
            (
                k.to_string(),
                crate::catalogue::Model {
                    context: None,
                    efforts,
                },
            )
        })
        .collect();
        let c = |h: &str, m: &str, stage: &str| engine.effort_choices_in(h, m, stage, &models);
        let levels = |v: &[&str]| Some(v.iter().map(|l| l.to_string()).collect::<Vec<_>>());
        let got = c("opencode", "gw/openai/gpt-6.2-sol", "");
        assert_eq!(got.levels, levels(&["low", "high", "xhigh"]));
        assert_eq!(
            (got.default.as_str(), got.source.as_str()),
            ("xhigh", "effort")
        );
        // A stage's model and effort when none is picked.
        let got = c("opencode", "", "research");
        assert_eq!(got.levels, levels(&["low", "high", "xhigh"]));
        assert_eq!(
            (got.default.as_str(), got.source.as_str()),
            ("low", "agent")
        );
        // No reasoning: nothing to pick.
        assert_eq!(c("opencode", "gw/openai/gpt-4o", "").levels, Some(vec![]));
        // Unknown: Claude Code's own levels for Claude, else free text.
        assert_eq!(
            c("claude", "opus", "").levels,
            levels(&["low", "medium", "high", "xhigh", "max"])
        );
        assert_eq!(c("opencode", "gw/x/unsaid", "").levels, None);
        assert_eq!(c("opencode", "", "").default, "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_lead_runs_on_the_model_you_pick() {
        let dir = std::env::temp_dir().join(format!("drovr-lead-model-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let engine = Engine::with(
            Store::open(&dir.join("t.db")).unwrap(),
            Config::default(),
            PathBuf::from("drovr"),
        );
        engine
            .create_group(NewGroup {
                name: "pay".into(),
                goal: "ship refunds".into(),
                cwd: "/tmp".into(),
                ..NewGroup::default()
            })
            .unwrap();
        let spec = engine
            .lead_spec("pay", "", "headless", "", "claude-opus-5-5", "")
            .unwrap();
        assert_eq!(
            (spec.name.as_str(), spec.role.as_str(), spec.model.as_str()),
            ("pay-lead", "orchestrator", "claude-opus-5-5")
        );
        assert!(spec.task.starts_with("ship refunds"));
        // Empty keeps the configured default.
        assert_eq!(
            engine.lead_spec("pay", "", "", "", "", "").unwrap().model,
            ""
        );
        let spec = engine.lead_spec("pay", "", "", "", "", " high ").unwrap();
        assert_eq!(spec.effort, "high");
        assert!(engine.lead_spec("nope", "", "", "", "", "").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn names_and_slugs() {
        assert!(valid_name("pay-123-lead"));
        assert!(!valid_name("Pay"));
        assert!(!valid_name("1abc"));
        assert_eq!(
            slug("API: add /refunds endpoint"),
            "api-add-refunds-endpoint"
        );
        assert_eq!(slug("123 fix"), "a-123-fix");
        assert_eq!(normalize_name(" Fix   Login "), "fix-login");
        assert_eq!(normalize_name("Pay-API lead"), "pay-api-lead");
        // Not guessed at: these still fail validation.
        assert!(!valid_name(&normalize_name("1st try")));
        assert!(!valid_name(&normalize_name("fix/login")));
        assert_eq!(worker_name("pay", "API tests"), "pay-api-tests");
        assert_eq!(worker_name("pay", "pay-api"), "pay-api");
        let long = worker_name("payments-refund-rework", "integration tests for refunds");
        assert!(valid_name(&long), "{long}");
    }

    #[test]
    fn remove_refuses_paths() {
        let dir = std::env::temp_dir().join(format!("drovr-remove-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let engine = Engine::with(
            Store::open(&dir.join("t.db")).unwrap(),
            Config::default(),
            PathBuf::from("drovr"),
        );
        for name in ["..", "../..", "a/../..", ""] {
            assert!(engine.remove(name).is_err(), "{name:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn records_what_happens_on_a_ticket() {
        let dir = std::env::temp_dir().join(format!("drovr-record-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = Config::default();
        cfg.reports.dir = dir.join("plans").display().to_string();
        // Nothing here may start a run.
        cfg.defaults.auto_wake = false;
        // Off, nothing is recorded.
        let off = Engine::with(
            Store::open(&dir.join("off.db")).unwrap(),
            cfg.clone(),
            PathBuf::from("drovr"),
        );
        off.store
            .add_agent(&Agent {
                name: "api".into(),
                ticket: "SRE-9".into(),
                ..Agent::default()
            })
            .unwrap();
        off.record("api", "status", json!({}));
        off.send_from_you("api", "", "hi").unwrap();
        assert!(ledger::list(&off.cfg).is_empty());
        cfg.workflow.enabled = true;
        let engine = Engine::with(
            Store::open(&dir.join("t.db")).unwrap(),
            cfg,
            PathBuf::from("drovr"),
        );
        let st = &engine.store;
        st.add_group("wif", "", "SRE-3229", "/tmp", "sre-3229", false)
            .unwrap();
        let agent = |name: &str, group: &str, ticket: &str| Agent {
            name: name.into(),
            group_name: group.into(),
            role: if group.is_empty() { "solo" } else { "worker" }.into(),
            ticket: ticket.into(),
            ..Agent::default()
        };
        st.add_agent(&agent("api", "wif", "")).unwrap();
        st.add_agent(&agent("solo", "", "SRE-1, SRE-2")).unwrap();
        st.add_agent(&agent("scratch", "", "")).unwrap();

        // A group's agent writes to the group's ticket, in the group's folder.
        engine.record("api", "status", json!({ "status": "planning" }));
        let id = st
            .add_item(
                "api",
                "decision",
                "Per SA or all at once?",
                "",
                &["per SA".into(), "all".into()],
                &json!({}),
            )
            .unwrap();
        engine.record_item(id);
        engine.answer(id, "per SA").unwrap();
        engine.send_from_you("@group", "wif", "heads up").unwrap();
        // A solo agent writes to each of its tickets; one with none, nowhere.
        engine.record("solo", "status", json!({}));
        engine.record("scratch", "status", json!({}));

        let kinds = |ticket: &str| -> Vec<String> {
            ledger::timeline(&engine.cfg, ticket)
                .iter()
                .map(|e| {
                    format!(
                        "{}:{}",
                        e["kind"].as_str().unwrap(),
                        e["agent"].as_str().unwrap_or("")
                    )
                })
                .collect()
        };
        assert_eq!(
            kinds("SRE-3229"),
            ["status:api", "asked:api", "answered:api", "message:"]
        );
        let t = ledger::timeline(&engine.cfg, "SRE-3229");
        assert_eq!(
            (
                t[2]["status"].as_str(),
                t[2]["answer"].as_str(),
                t[2]["type"].as_str()
            ),
            (Some("answered"), Some("per SA"), Some("decision"))
        );
        assert_eq!(
            (
                t[3]["from"].as_str(),
                t[3]["to"].as_str(),
                t[3]["group"].as_str()
            ),
            (Some("you"), Some("@group"), Some("wif"))
        );
        assert!(dir.join("plans/sre-3229/SRE-3229/ledger.jsonl").is_file());
        assert_eq!(kinds("SRE-1"), ["status:solo"]);
        assert_eq!(kinds("SRE-2"), ["status:solo"]);
        assert_eq!(ledger::list(&engine.cfg).len(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_groups_made_with_the_workflow_on_work_in_stages() {
        let dir = std::env::temp_dir().join(format!("drovr-staged-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = Config::default();
        cfg.defaults.auto_wake = false;
        let db = dir.join("t.db");
        let group = |name: &str| NewGroup {
            name: name.into(),
            cwd: "/tmp".into(),
            ..NewGroup::default()
        };
        // A group from before the workflow was turned on…
        Engine::with(
            Store::open(&db).unwrap(),
            cfg.clone(),
            PathBuf::from("drovr"),
        )
        .create_group(group("old"))
        .unwrap();
        cfg.workflow.enabled = true;
        let engine = Engine::with(Store::open(&db).unwrap(), cfg, PathBuf::from("drovr"));
        // …and one made with it on.
        engine.create_group(group("new")).unwrap();
        let lead = |g: &str| Agent {
            name: format!("{g}-lead"),
            group_name: g.into(),
            role: "orchestrator".into(),
            ..Agent::default()
        };
        assert!(!engine.store.group("old").unwrap().unwrap().workflow);
        assert!(!engine.staged(&lead("old")));
        assert!(engine.staged(&lead("new")));
        assert!(!engine.staged(&Agent::default()));
        // Turned off, no group works in stages.
        let mut off = engine.cfg.clone();
        off.workflow.enabled = false;
        let engine = Engine::with(Store::open(&db).unwrap(), off, PathBuf::from("drovr"));
        assert!(!engine.staged(&lead("new")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_agent_writes_and_takes_its_own_ticket() {
        let dir = std::env::temp_dir().join(format!("drovr-ticket-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = Config::default();
        cfg.defaults.your_name = "Izz".into();
        let engine = Engine::with(
            Store::open(&dir.join("t.db")).unwrap(),
            cfg,
            PathBuf::from("drovr"),
        );
        // What the agent is told first: the generic way, then with your skill.
        let first = engine.ticket_first("a bug, assigned to me, in the current sprint");
        assert!(first.contains("acceptance criteria"));
        assert!(first.contains("Izz asks for: a bug, assigned to me, in the current sprint."));
        assert!(first.contains("`set_ticket`") && first.ends_with("## The task\n\n"));
        let mut engine = engine;
        engine.cfg.jira.ticket_skill = "~/.claude/skills/ticket-writing/SKILL.md".into();
        assert!(engine
            .ticket_first("")
            .contains("ticket-writing skill at `~/.claude/skills/ticket-writing/SKILL.md`"));
        // set_ticket: the agent's ticket, and its group's when it leads one without.
        engine
            .store
            .add_group("rel", "", "", "/tmp", "", false)
            .unwrap();
        let lead = Agent {
            name: "rel-lead".into(),
            group_name: "rel".into(),
            role: "orchestrator".into(),
            ..Agent::default()
        };
        engine.store.add_agent(&lead).unwrap();
        assert!(engine.set_ticket(&lead, "no key here").is_err());
        assert!(engine.set_ticket(&lead, "SRE-1 SRE-2").is_err());
        assert_eq!(
            engine.set_ticket(&lead, "sre-3401").unwrap(),
            "your ticket is SRE-3401"
        );
        assert_eq!(
            engine.store.agent("rel-lead").unwrap().unwrap().ticket,
            "SRE-3401"
        );
        assert_eq!(
            engine.store.group("rel").unwrap().unwrap().ticket,
            "SRE-3401"
        );
        // A group that has a ticket keeps it.
        engine.set_ticket(&lead, "SRE-3402").unwrap();
        assert_eq!(
            engine.store.group("rel").unwrap().unwrap().ticket,
            "SRE-3401"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn worktrees_come_back_and_go_cleanly() {
        let dir = std::env::temp_dir().join(format!("drovr-wt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let repo = dir.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let sh = |cwd: &Path, cmd: &str| {
            let o = shell::sh(cmd, Some(cwd), None, Duration::from_secs(30)).unwrap();
            assert!(o.ok(), "{cmd}: {}", o.stderr);
            o.stdout
        };
        sh(&repo, "git init -q -b main && git -c user.name=t -c user.email=t@t commit -q --allow-empty -m init");
        let root = dir.join("worktrees");
        let cwd = repo.display().to_string();

        let wt = make_worktree(&root, &cwd, "api").unwrap();
        assert_eq!(wt, root.join("api").display().to_string());
        // Starting again while the worktree is there reuses it.
        assert_eq!(make_worktree(&root, &cwd, "api").unwrap(), wt);
        // A commit on the branch, then a clean removal: the folder goes, the branch stays.
        sh(Path::new(&wt), "echo a > a.txt && git add a.txt && git -c user.name=t -c user.email=t@t commit -q -m a");
        assert!(remove_worktree(Path::new(&wt), "api").contains("removed"));
        assert!(!Path::new(&wt).exists());
        // The same name again picks up the old branch and its commit.
        let wt = make_worktree(&root, &cwd, "api").unwrap();
        assert!(Path::new(&wt).join("a.txt").exists());
        // Uncommitted work keeps the worktree.
        std::fs::write(Path::new(&wt).join("b.txt"), "b").unwrap();
        assert!(remove_worktree(Path::new(&wt), "api").contains("kept"));
        assert!(Path::new(&wt).join("b.txt").exists());
        // Outside a repo there's no worktree.
        let plain = dir.join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        let p = plain.display().to_string();
        assert_eq!(make_worktree(&root, &p, "web").unwrap(), p);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn finds_nested_pane_id() {
        let v: Value = serde_json::from_str(r#"{"result":{"pane":{"pane_id":"w1:p3"}}}"#).unwrap();
        assert_eq!(find_key(&v, &["pane_id"]).unwrap(), "w1:p3");
    }

    #[test]
    fn reads_herdr_agent_get() {
        // Real `herdr agent get w7:p1` output.
        let out = r#"{"id":"cli:agent:get","result":{"agent":{"agent":"claude","agent_session":{"agent":"claude","kind":"id","source":"herdr:claude","value":"225e9ac0-9c9c-4f7c-927e-49054bff82a0"},"agent_status":"done","cwd":"/Users/x/develop","focused":false,"pane_id":"w7:p1","revision":32,"state_change_seq":1578,"tab_id":"w7:t1","terminal_id":"term_65e3465ece130d","terminal_title":"✳ pay-api coordinator session restart","workspace_id":"w7"},"type":"agent_info"}}"#;
        assert_eq!(herdr_status(out).as_deref(), Some("done"));
        assert_eq!(herdr_status("not json"), None);
        assert_eq!(
            herdr_session(out).as_deref(),
            Some("225e9ac0-9c9c-4f7c-927e-49054bff82a0")
        );
        let opencode = r#"{"result":{"agent":{"agent":"opencode","agent_session":{"agent":"opencode","kind":"id","source":"herdr:opencode","value":"ses_4f2a1c"},"agent_status":"idle"}}}"#;
        assert_eq!(herdr_session(opencode).as_deref(), Some("ses_4f2a1c"));
        // Without herdr's integration there's no session to read.
        assert_eq!(
            herdr_session(r#"{"result":{"agent":{"agent_status":"idle"}}}"#),
            None
        );
    }

    #[test]
    fn starts_herdr_agents_as_their_kind() {
        let default = crate::config::Herdr::default().start;
        assert!(default.contains("--kind {kind}"), "{default}");
        // A config from before OpenCode ran in herdr.
        let old = "{herdr} agent start {name} --kind claude --pane {pane} -- {args}";
        assert_eq!(
            herdr_start_template(old),
            "{herdr} agent start {name} --kind {kind} --pane {pane} -- {args}"
        );
        let custom = "my-herdr start {name} --type {kind} -- {args}";
        assert_eq!(herdr_start_template(custom), custom);
    }

    /// An engine whose `herdr` is a stub that logs each call to the returned
    /// file, with `agent get` and `agent focus` exiting as asked.
    fn engine_with_logging_herdr(case: &str, get: i32, focus: i32) -> (Engine, PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("drovr-herdr-open-{}-{case}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("calls");
        let stub = dir.join("herdr");
        std::fs::write(
            &stub,
            format!(
                r#"echo "$1 $2 $3" >> {log}
case "$1 $2" in
"agent get") exit {get} ;;
"agent focus") exit {focus} ;;
esac
"#,
                log = log.display()
            ),
        )
        .unwrap();
        let mut cfg = Config::default();
        cfg.herdr.command = format!("sh {}", stub.display());
        let store = Store::open(&dir.join("t.db")).unwrap();
        (Engine::with(store, cfg, "drovr".into()), log)
    }

    #[test]
    fn a_herdr_agent_shows_its_session_natively() {
        use std::os::unix::fs::PermissionsExt;
        let (mut engine, _) = engine_with_logging_herdr("native", 0, 0);
        let name = "native-oc";
        let prompts = engine.agent_dir(name).join("prompts");
        std::fs::create_dir_all(&prompts).unwrap();
        let long = prompts.join("1.md");
        std::fs::write(&long, "A long ticket\nwith two lines").unwrap();
        // OpenCode 2's database, which `opencode debug paths db` names.
        let dir = long.parent().unwrap().parent().unwrap().to_path_buf();
        let db_file = dir.join("opencode.db");
        let _ = std::fs::remove_file(&db_file);
        let db = rusqlite::Connection::open(&db_file).unwrap();
        db.execute_batch(
            r#"
            CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT NOT NULL,
              type TEXT NOT NULL, seq INTEGER NOT NULL, time_created INTEGER NOT NULL,
              time_updated INTEGER NOT NULL, data TEXT NOT NULL);
            CREATE TABLE session_part (message_id TEXT NOT NULL, session_id TEXT NOT NULL,
              ordinal INTEGER NOT NULL, type TEXT NOT NULL, call_id TEXT,
              time_created INTEGER NOT NULL, time_updated INTEGER NOT NULL, data TEXT NOT NULL,
              PRIMARY KEY (message_id, ordinal));
            INSERT INTO session_message VALUES
              ('msg_1', 'ses_native_test', 'user', 1, 0, 0, '{"time":{"created":1000},"text":"Fix the login bug"}'),
              ('msg_2', 'ses_native_test', 'assistant', 2, 0, 0,
               '{"time":{"created":1100,"completed":3000},"finish":"stop","cost":0.25,
                 "tokens":{"input":20,"output":5,"reasoning":0,"cache":{"read":0,"write":0}}}');
            INSERT INTO session_part VALUES
              ('msg_2', 'ses_native_test', 0, 'tool', 'c1', 0, 0,
               '{"id":"c1","name":"shell","state":{"status":"completed","input":{"command":"ls"},
                 "content":[{"type":"text","text":"a.rs"}]},"time":{"created":1150,"completed":1200}}'),
              ('msg_2', 'ses_native_test', 1, 'text', NULL, 0, 0, '{"text":"Fixed."}');
            "#,
        )
        .unwrap();
        db.execute(
            "INSERT INTO session_message VALUES ('msg_3', 'ses_native_test', 'user', 3, 0, 0, ?1)",
            [json!({ "time": { "created": 5000 }, "text": format!("[drovr] Read {} and act on it.", long.display()) }).to_string()],
        )
        .unwrap();
        drop(db);
        let stub = dir.join("opencode");
        std::fs::write(&stub, format!("#!/bin/sh\necho {}\n", db_file.display())).unwrap();
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
        engine.cfg.opencode.command = stub.display().to_string();
        engine
            .store
            .add_agent(&Agent {
                name: name.into(),
                backend: "herdr".into(),
                harness: "opencode".into(),
                session_id: "ses_native_test".into(),
                cwd: "/tmp".into(),
                ..Agent::default()
            })
            .unwrap();
        engine.store.set_agent(name, "pane", "w1:p1").unwrap();
        let shown = |engine: &Engine, pane: bool| {
            engine
                .output_view(name, 100, pane)
                .unwrap()
                .into_iter()
                .map(|l| format!("{}: {}", l.kind, l.text))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            shown(&engine, false),
            [
                "prompt: Fix the login bug",
                "tool: shell ls",
                "result: a.rs",
                "text: Fixed.",
                "final: finished in 2s · $0.250 · 1 turns · 20 context",
                // A long prompt sent through a file shows what the file said.
                "prompt: A long ticket\nwith two lines",
            ]
        );
        // Waiting in its pane.
        let mut run = engine.herdr_load_run(name);
        run.status = "blocked".into();
        engine.herdr_save_run(name, &run).unwrap();
        assert_eq!(
            shown(&engine, false).last().unwrap().split(':').next(),
            Some("waiting")
        );
        // Pane: what herdr reads off the screen (the stub prints nothing).
        assert!(shown(&engine, true).is_empty());
        // No session yet: the pane.
        engine.store.set_agent(name, "session_id", "").unwrap();
        assert!(shown(&engine, false).is_empty());
    }

    fn add_herdr_test_agent(engine: &Engine, backend: &str, pane: &str, state: &str) -> Agent {
        engine
            .store
            .add_agent(&Agent {
                name: "a".into(),
                backend: backend.into(),
                cwd: "/tmp".into(),
                ..Agent::default()
            })
            .unwrap();
        engine.store.set_agent("a", "pane", pane).unwrap();
        engine.store.set_agent("a", "run_state", state).unwrap();
        engine.agent("a").unwrap()
    }

    #[test]
    fn opening_a_live_herdr_agent_focuses_its_pane() {
        for state in ["idle", "working"] {
            let (engine, log) = engine_with_logging_herdr(&format!("live-{state}"), 0, 0);
            add_herdr_test_agent(&engine, "herdr", "w1:p2", state);
            assert_eq!(engine.open_in_herdr("a").unwrap(), "w1:p2", "{state}");
            assert_eq!(
                std::fs::read_to_string(&log).unwrap(),
                "agent get w1:p2\nagent focus w1:p2\n",
                "{state}"
            );
        }
    }

    #[test]
    fn says_so_when_a_live_herdr_pane_wont_focus() {
        let (engine, log) = engine_with_logging_herdr("no-focus", 0, 1);
        add_herdr_test_agent(&engine, "herdr", "w1:p2", "idle");
        let err = engine.open_in_herdr("a").unwrap_err().to_string();
        assert!(err.contains("herdr agent focus"), "{err}");
        assert!(!std::fs::read_to_string(&log).unwrap().contains("split"));
    }

    #[test]
    fn only_a_live_herdr_pane_gets_focused() {
        for (case, backend, pane, get, want_calls) in [
            ("gone", "herdr", "w1:p2", 1, "agent get w1:p2\n"),
            ("no-pane", "herdr", "", 0, ""),
            ("headless", "headless", "w1:p2", 0, ""),
        ] {
            let (engine, log) = engine_with_logging_herdr(case, get, 0);
            let agent = add_herdr_test_agent(&engine, backend, pane, "idle");
            assert_eq!(engine.focus_live_pane(&agent).unwrap(), None, "{case}");
            assert_eq!(
                std::fs::read_to_string(&log).unwrap_or_default(),
                want_calls,
                "{case}"
            );
        }
    }

    #[test]
    fn opening_a_working_agent_without_a_live_pane_is_refused() {
        for (case, backend, get) in [("gone-busy", "herdr", 1), ("busy", "headless", 0)] {
            let (engine, log) = engine_with_logging_herdr(case, get, 0);
            add_herdr_test_agent(&engine, backend, "w1:p2", "working");
            let err = engine.open_in_herdr("a").unwrap_err().to_string();
            assert!(err.contains("mid-run"), "{case}: {err}");
            let calls = std::fs::read_to_string(&log).unwrap_or_default();
            assert!(!calls.contains("split"), "{case}: {calls}");
        }
    }

    #[test]
    fn reads_the_pane_id_from_herdr_pane_split() {
        // Real `herdr pane split` output from herdr 0.9.1 first: its top-level
        // "id" names the request, not the pane.
        for (out, want) in [
            (
                r#"{"id":"cli:pane:split","result":{"pane":{"agent_status":"unknown","cwd":"/private/tmp","focused":false,"pane_id":"w1:p4","tab_id":"w1:t1","workspace_id":"w1"},"type":"pane_info"}}"#,
                Some("w1:p4"),
            ),
            // Real `herdr tab create` output.
            (
                r#"{"id":"cli:tab:create","result":{"root_pane":{"agent_status":"unknown","cwd":"/private/tmp","focused":false,"pane_id":"w1:pP","tab_id":"w1:tD","workspace_id":"w1"},"tab":{"focused":false,"label":"zz-shape","number":13,"pane_count":1,"tab_id":"w1:tD","workspace_id":"w1"},"type":"tab_created"}}"#,
                Some("w1:pP"),
            ),
            (r#"{"pane":"w2:p1"}"#, Some("w2:p1")),
            (r#"{"id":"w3:p1"}"#, Some("w3:p1")),
            ("w4:p1\n", Some("w4:p1")),
            ("", None),
        ] {
            assert_eq!(split_pane_id(out).as_deref(), want, "{out}");
        }
    }

    /// An engine whose `herdr` is a stub: `pane list` runs `list`, and
    /// `pane split` behaves like the real one, needing `HERDR_PANE_ID` for
    /// `--current` and naming the pane it split from in the new pane's id.
    fn engine_with_herdr_stub(case: &str, list: &str, split: &str) -> Engine {
        let dir =
            std::env::temp_dir().join(format!("drovr-herdr-split-{}-{case}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let stub = dir.join("herdr");
        std::fs::write(
            &stub,
            format!(
                r#"case "$2" in
list) {list} ;;
split)
  if [ "$3" = --current ]; then
    [ -n "$HERDR_PANE_ID" ] || {{ echo '--current requires HERDR_PANE_ID' >&2; exit 2; }}
    from="$HERDR_PANE_ID"
  else
    from="$3"
  fi
  printf '{{"id":"cli:pane:split","result":{{"pane":{{"pane_id":"beside-%s"}}}}}}' "$from"
  ;;
esac
"#
            ),
        )
        .unwrap();
        let mut cfg = Config::default();
        cfg.herdr.command = format!("sh {}", stub.display());
        if !split.is_empty() {
            cfg.herdr.split = split.into();
        }
        Engine::with(Store::open(&dir.join("t.db")).unwrap(), cfg, "drovr".into())
    }

    #[test]
    fn splits_the_focused_pane_when_drovr_isnt_inside_herdr() {
        // Real `herdr pane list` shape: one workspace's pane is in the background.
        let two_panes = r#"printf '%s' '{"id":"cli:pane:list","result":{"panes":[{"focused":false,"pane_id":"w2:p1","workspace_id":"w2"},{"focused":true,"pane_id":"w1:p3","workspace_id":"w1"}],"type":"pane_list"}}'"#;
        let list_fails = "echo 'list must not run' >&2; exit 1";
        for (case, list, split, inherited, want) in [
            ("outside", two_panes, "", None, "beside-w1:p3"),
            ("empty-env", two_panes, "", Some(""), "beside-w1:p3"),
            ("inside", list_fails, "", Some("w5:p2"), "beside-w5:p2"),
            (
                "custom",
                list_fails,
                "{herdr} pane split w6:p1 --cwd {cwd}",
                None,
                "beside-w6:p1",
            ),
        ] {
            let engine = engine_with_herdr_stub(case, list, split);
            let pane = engine
                .herdr_split_from("/tmp", inherited)
                .unwrap_or_else(|e| panic!("{case}: {e}"));
            assert_eq!(pane, want, "{case}");
        }
    }

    #[test]
    fn says_so_when_there_is_no_herdr_pane_to_split() {
        let no_server = r#"echo '{"error":{"code":"server_not_running"}}' >&2; exit 1"#;
        let unfocused =
            r#"printf '%s' '{"result":{"panes":[{"focused":false,"pane_id":"w2:p1"}]}}'"#;
        let no_panes = r#"printf '%s' '{"result":{"panes":[]}}'"#;
        for (case, list, want) in [
            ("no-server", no_server, "server_not_running"),
            ("unfocused", unfocused, "no focused pane"),
            ("no-panes", no_panes, "no focused pane"),
        ] {
            let err = engine_with_herdr_stub(case, list, "")
                .herdr_split_from("/tmp", None)
                .unwrap_err()
                .to_string();
            assert!(err.contains("herdr"), "{case}: {err}");
            assert!(err.contains(want), "{case}: {err}");
            assert!(!err.contains("requires HERDR_PANE_ID"), "{case}: {err}");
        }
    }

    #[test]
    fn panes_opened_at_once_launch_herdr_once_and_dont_wait_on_its_background() {
        let up = std::env::temp_dir().join(format!("drovr-herdr-once-{}", std::process::id()));
        let count = up.with_extension("count");
        let _ = std::fs::remove_file(&up);
        let _ = std::fs::remove_file(&count);
        let list = format!(
            r#"if [ -e {up} ]; then printf '%s' '{{"result":{{"panes":[{{"focused":true,"pane_id":"w1:p1"}}]}}}}'; else echo '{{"error":{{"code":"server_not_running"}}}}' >&2; exit 1; fi"#,
            up = up.display()
        );
        // Leaves a process in the background, as `herdr &` would.
        let launch = format!(
            "echo x >> {}; touch {}; sleep 45 &",
            count.display(),
            up.display()
        );
        let started = Instant::now();
        let panes: Vec<_> = (0..3)
            .map(|i| {
                let mut engine = engine_with_herdr_stub(&format!("once-{i}"), &list, "");
                engine.cfg.herdr.launch = launch.clone();
                std::thread::spawn(move || engine.herdr_split_from("/tmp", None))
            })
            .collect();
        for pane in panes {
            assert_eq!(pane.join().unwrap().unwrap(), "beside-w1:p1");
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(std::fs::read_to_string(&count).unwrap().lines().count(), 1);
        let _ = std::fs::remove_file(&up);
        let _ = std::fs::remove_file(&count);
    }

    #[test]
    fn starts_herdr_with_launch_when_it_isnt_running() {
        // `list` fails as herdr does with no server until `launch` has run.
        let up = std::env::temp_dir().join(format!("drovr-herdr-up-{}", std::process::id()));
        let _ = std::fs::remove_file(&up);
        let list = format!(
            r#"if [ -e {up} ]; then printf '%s' '{{"result":{{"panes":[{{"focused":true,"pane_id":"w1:p1"}}]}}}}'; else echo '{{"error":{{"code":"server_not_running"}}}}' >&2; exit 1; fi"#,
            up = up.display()
        );
        let off = engine_with_herdr_stub("launch-off", &list, "");
        let err = off.herdr_split_from("/tmp", None).unwrap_err().to_string();
        assert!(err.contains("herdr.launch"), "{err}");

        let mut on = engine_with_herdr_stub("launch-on", &list, "");
        on.cfg.herdr.launch = format!("touch {}", up.display());
        assert_eq!(on.herdr_split_from("/tmp", None).unwrap(), "beside-w1:p1");
        let _ = std::fs::remove_file(&up);
    }

    #[test]
    fn a_new_agents_tab_starts_herdr_with_launch_too() {
        // New agents get a tab (`agent_pane`, `tab create`), not a split. With
        // no server, herdr 0.9.5 prints this on stderr and exits 1.
        let dir = std::env::temp_dir().join(format!("drovr-herdr-tab-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let up = dir.join("up");
        let stub = dir.join("herdr");
        std::fs::write(
            &stub,
            format!(
                r#"if [ ! -e {up} ]; then
  echo '{{"id":"cli:tab:create","error":{{"code":"server_not_running","message":"no herdr server is running"}}}}' >&2
  exit 1
fi
case "$1 $2" in
"tab create") printf '{{"id":"cli:tab:create","result":{{"pane":{{"pane_id":"w2:p1"}}}}}}' ;;
"pane list") printf '{{"result":{{"panes":[]}}}}' ;;
esac
"#,
                up = up.display()
            ),
        )
        .unwrap();
        let mut cfg = Config::default();
        cfg.herdr.command = format!("sh {}", stub.display());
        let agent = Agent {
            name: "api".into(),
            cwd: "/tmp".into(),
            ..Agent::default()
        };

        let off = Engine::with(
            Store::open(&dir.join("off.db")).unwrap(),
            cfg.clone(),
            "drovr".into(),
        );
        let err = format!("{:#}", off.herdr_agent_pane(&agent).unwrap_err());
        assert!(err.contains("server_not_running"), "{err}");

        cfg.herdr.launch = format!("touch {}", up.display());
        let on = Engine::with(
            Store::open(&dir.join("on.db")).unwrap(),
            cfg,
            "drovr".into(),
        );
        assert_eq!(on.herdr_agent_pane(&agent).unwrap(), "w2:p1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_launch_that_never_answers_gives_up_and_says_so() {
        let dir = std::env::temp_dir().join(format!("drovr-herdr-never-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let stub = dir.join("herdr");
        std::fs::write(
            &stub,
            "echo '{\"error\":{\"code\":\"server_not_running\"}}' >&2\nexit 1\n",
        )
        .unwrap();
        let mut cfg = Config::default();
        cfg.herdr.command = format!("sh {}", stub.display());
        cfg.herdr.launch = "true".into();
        let engine = Engine::with(Store::open(&dir.join("t.db")).unwrap(), cfg, "drovr".into());
        let started = Instant::now();
        let agent = Agent {
            name: "api".into(),
            cwd: "/tmp".into(),
            ..Agent::default()
        };
        let err = format!("{:#}", engine.herdr_agent_pane(&agent).unwrap_err());
        assert!(err.contains("didn't answer within"), "{err}");
        assert!(
            started.elapsed() < HERDR_LAUNCH_WAIT * 3,
            "{:?}",
            started.elapsed()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An engine whose `herdr` logs each call and answers like the real one,
    /// with `agent start` failing with `code` for its first `fails` tries.
    fn engine_with_slow_shell(case: &str, code: &str, fails: u32) -> (Engine, PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("drovr-herdr-ready-{}-{case}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("calls");
        let tries = dir.join("tries");
        let stub = dir.join("herdr");
        std::fs::write(
            &stub,
            format!(
                r#"echo "$*" >> {log}
case "$1 $2" in
"tab create") printf '%s' '{{"result":{{"root_pane":{{"pane_id":"w1:p7"}},"tab":{{"tab_id":"w1:t7"}}}}}}' ;;
"pane split") printf '%s' '{{"result":{{"pane":{{"pane_id":"w1:p8"}}}}}}' ;;
"agent start")
  echo x >> {tries}
  if [ "$(wc -l < {tries})" -le {fails} ]; then
    echo '{{"error":{{"code":"{code}"}}}}' >&2
    exit 1
  fi
  ;;
esac
"#,
                log = log.display(),
                tries = tries.display()
            ),
        )
        .unwrap();
        let mut cfg = Config::default();
        cfg.herdr.command = format!("sh {}", stub.display());
        let store = Store::open(&dir.join("t.db")).unwrap();
        let engine = Engine::with(store, cfg, "drovr".into());
        engine
            .store
            .add_agent(&Agent {
                name: "a".into(),
                backend: "herdr".into(),
                cwd: "/tmp".into(),
                ..Agent::default()
            })
            .unwrap();
        engine.store.set_agent("a", "pane", "w1:p7").unwrap();
        (engine, log)
    }

    #[test]
    fn an_agent_starts_in_its_own_tab_and_commands_stay_beside_you() {
        let (engine, log) = engine_with_slow_shell("tab", "", 0);
        let agent = engine.agent("a").unwrap();
        assert_eq!(engine.herdr_agent_pane(&agent).unwrap(), "w1:p7");
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            "tab create --cwd /tmp --label a --no-focus\n"
        );
        assert!(engine.cfg.herdr.split.contains("pane split"));
    }

    #[test]
    fn starting_in_a_new_pane_waits_for_its_shell() {
        let busy = "agent_pane_busy";
        for (case, code, fails, wait_ms, started, starts, closed, pane) in [
            ("ready", busy, 0, 5000, true, 1, false, "w1:p7"),
            ("slow", busy, 2, 5000, true, 3, false, "w1:p7"),
            ("never", busy, 99, 300, false, 2, true, ""),
            (
                "other",
                "agent_not_ready",
                99,
                5000,
                false,
                1,
                false,
                "w1:p7",
            ),
        ] {
            let (engine, log) = engine_with_slow_shell(case, code, fails);
            let start = engine.herdr_fill(
                &engine.cfg.herdr.start,
                &[("name", "a"), ("pane", "w1:p7"), ("args", "")],
            );
            let got =
                engine.herdr_start_when_ready("a", &start, "w1:p7", Duration::from_millis(wait_ms));
            assert_eq!(got.is_ok(), started, "{case}: {got:?}");
            if let Err(e) = got {
                assert!(e.to_string().contains(code), "{case}: {e}");
            }
            let calls = std::fs::read_to_string(&log).unwrap();
            assert_eq!(
                calls.matches("agent start").count(),
                starts,
                "{case}: {calls}"
            );
            assert_eq!(
                calls.contains("pane close w1:p7"),
                closed,
                "{case}: {calls}"
            );
            assert_eq!(engine.agent("a").unwrap().pane, pane, "{case}");
        }
    }

    /// An engine, in a group with a ticket, with one herdr agent in pane
    /// `w1:p1`. `herdr` is a stub that logs its calls to the returned file,
    /// and `agent get` reports the status in its `state` file, or fails
    /// when there's none.
    fn engine_with_herdr_agent(
        case: &str,
        change: impl FnOnce(&mut Agent),
    ) -> (Engine, String, PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("drovr-herdr-run-{}-{case}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("calls");
        let stub = dir.join("herdr");
        std::fs::write(
            &stub,
            format!(
                r#"echo "$*" >> {log}
case "$1 $2" in
"agent get")
  [ -f {state} ] || exit 1
  printf '{{"result":{{"agent":{{"agent_status":"%s"}}}}}}' "$(cat {state})"
  ;;
"tab create") printf '%s' '{{"result":{{"root_pane":{{"pane_id":"w1:p2"}},"tab":{{}}}}}}' ;;
esac
"#,
                log = log.display(),
                state = dir.join("state").display(),
            ),
        )
        .unwrap();
        let mut cfg = Config::default();
        cfg.herdr.command = format!("sh {}", stub.display());
        cfg.workflow.enabled = true;
        cfg.defaults.auto_wake = false;
        cfg.reports.dir = dir.join("plans").display().to_string();
        let store = Store::open(&dir.join("t.db")).unwrap();
        let engine = Engine::with(store, cfg, "drovr".into());
        engine
            .store
            .add_group("g", "", "SRE-1", "/tmp", "", true)
            .unwrap();
        let name = format!("run-{case}");
        let mut agent = Agent {
            name: name.clone(),
            group_name: "g".into(),
            backend: "herdr".into(),
            cwd: "/tmp".into(),
            ticket: "SRE-1".into(),
            session_id: "s1".into(),
            ..Agent::default()
        };
        change(&mut agent);
        engine.store.add_agent(&agent).unwrap();
        engine.store.set_agent(&name, "pane", "w1:p1").unwrap();
        engine.store.set_agent(&name, "run_state", "idle").unwrap();
        (engine, name, dir)
    }

    fn status_line(name: &str, session: &str, total: f64) {
        save_status_line(
            name,
            &json!({
                "session_id": session,
                "cost": { "total_cost_usd": total },
                "model": { "id": "claude-haiku-5-5" },
                "context_window": { "context_window_size": 200000, "current_usage": { "input_tokens": 1000 } },
            })
            .to_string(),
        )
        .unwrap();
    }

    /// Past the moment when herdr may still say a prompted agent is idle.
    fn settle_run(engine: &Engine, name: &str) {
        let mut run = engine.herdr_load_run(name);
        run.started -= HERDR_RUN_SETTLE + 1.0;
        engine.herdr_save_run(name, &run).unwrap();
    }

    fn events(engine: &Engine, kind: &str) -> Vec<Value> {
        ledger::timeline(&engine.cfg, "SRE-1")
            .into_iter()
            .filter(|e| e["kind"] == kind)
            .collect()
    }

    #[test]
    fn a_status_line_is_saved_only_for_a_real_agent_name() {
        assert!(save_status_line("../evil", "{}").is_err());
        save_status_line("saved-status", "{\"a\":1}").unwrap();
        let file = home().join("agents/saved-status/status-line.json");
        assert_eq!(std::fs::read_to_string(file).unwrap(), "{\"a\":1}");
    }

    #[test]
    fn a_herdr_agents_cost_counts_each_session_once() {
        let (engine, name, _) = engine_with_herdr_agent("count", |_| {});
        for (session, total, cost) in [
            ("s1", 1.0, 1.0),
            ("s1", 1.5, 1.5),
            // The same figure again, as on every refresh.
            ("s1", 1.5, 1.5),
            // A resumed session keeps counting.
            ("s1", 1.75, 1.75),
            // A new session, then a lower total for it.
            ("s2", 0.25, 2.0),
            ("s2", 0.125, 2.125),
        ] {
            status_line(&name, session, total);
            engine.herdr_track_cost(&name).unwrap();
            let got = engine.agent(&name).unwrap().cost_usd;
            assert!((got - cost).abs() < 1e-9, "{session} {total}: {got}");
        }
    }

    #[test]
    fn a_herdr_agents_context_follows_its_current_session_only() {
        let (engine, name, _) = engine_with_herdr_agent("ctx", |_| {});
        // The session before a checkpoint, still in the status line.
        status_line(&name, "old", 1.0);
        engine.herdr_track_cost(&name).unwrap();
        assert_eq!(engine.agent(&name).unwrap().context_tokens, 0);
        status_line(&name, "s1", 1.0);
        engine.herdr_track_cost(&name).unwrap();
        let a = engine.agent(&name).unwrap();
        assert_eq!((a.context_tokens, a.context_window), (1000, 200_000));
    }

    #[test]
    fn a_herdr_run_end_ignores_a_stale_sessions_context() {
        let (engine, name, _) = engine_with_herdr_agent("stale-end", |_| {});
        engine.store.reset_context(&name).unwrap();
        status_line(&name, "old", 1.0);
        let end = engine
            .herdr_end_run(&engine.agent(&name).unwrap(), "idle")
            .unwrap();
        assert!(end["context_tokens"].is_null(), "{end}");
        assert_eq!(engine.agent(&name).unwrap().context_baseline, -1);
    }

    #[test]
    fn a_herdr_run_is_recorded_with_its_cost_and_model() {
        let (engine, name, dir) = engine_with_herdr_agent("record", |_| {});
        status_line(&name, "s1", 1.0);
        engine.prompt(&name, "do it").unwrap();
        // A prompt while it's busy isn't another run.
        engine.prompt(&name, "and this").unwrap();
        status_line(&name, "s1", 1.5);
        std::fs::write(dir.join("state"), "idle").unwrap();
        settle_run(&engine, &name);
        engine.refresh_herdr().unwrap();

        let agent = engine.agent(&name).unwrap();
        assert_eq!(agent.run_state, "idle");
        assert_eq!(agent.runs, 1);
        assert!((agent.cost_usd - 1.5).abs() < 1e-9, "{}", agent.cost_usd);
        let starts = events(&engine, "run_start");
        assert_eq!(starts.len(), 1, "{starts:?}");
        assert_eq!(starts[0]["prompt"], "do it");
        let ends = events(&engine, "run_end");
        assert_eq!(ends.len(), 1, "{ends:?}");
        assert_eq!(ends[0]["run"], 1);
        assert_eq!(ends[0]["state"], "idle");
        assert_eq!(ends[0]["cost_usd"], 0.5);
        assert_eq!(ends[0]["models"], json!(["claude-haiku-5-5"]));
        let spent = engine.store.spend_since(0.0).unwrap();
        assert_eq!(spent.len(), 1, "{spent:?}");
        assert_eq!((spent[0].run, spent[0].cost_usd), (1, Some(0.5)));
        assert_eq!(spent[0].model, "claude-haiku-5-5");
    }

    #[test]
    fn a_just_prompted_herdr_agent_isnt_taken_for_finished() {
        let (engine, name, dir) = engine_with_herdr_agent("settle", |_| {});
        engine.prompt(&name, "do it").unwrap();
        std::fs::write(dir.join("state"), "idle").unwrap();
        engine.refresh_herdr().unwrap();
        assert_eq!(engine.agent(&name).unwrap().run_state, "working");
        assert!(events(&engine, "run_end").is_empty());
    }

    #[test]
    fn typing_into_a_herdr_pane_counts_as_a_run() {
        let (engine, name, dir) = engine_with_herdr_agent("typed", |_| {});
        std::fs::write(dir.join("state"), "working").unwrap();
        engine.refresh_herdr().unwrap();
        let agent = engine.agent(&name).unwrap();
        assert_eq!((agent.run_state.as_str(), agent.runs), ("working", 1));
        assert_eq!(events(&engine, "run_start").len(), 1);
    }

    #[test]
    fn a_herdr_run_ends_when_it_stops_or_its_pane_goes() {
        for (case, stop) in [("gone", false), ("stop", true)] {
            let (engine, name, dir) = engine_with_herdr_agent(case, |_| {});
            status_line(&name, "s1", 1.0);
            engine.prompt(&name, "do it").unwrap();
            status_line(&name, "s1", 1.25);
            if stop {
                std::fs::write(dir.join("state"), "working").unwrap();
                engine.stop(&name).unwrap();
            } else {
                engine.refresh_herdr().unwrap();
            }
            assert_eq!(engine.agent(&name).unwrap().run_state, "stopped", "{case}");
            let ends = events(&engine, "run_end");
            assert_eq!(ends.len(), 1, "{case}: {ends:?}");
            assert_eq!(ends[0]["state"], "stopped", "{case}");
            assert_eq!(ends[0]["cost_usd"], 0.25, "{case}");
        }
    }

    #[test]
    fn a_herdr_build_agent_is_asked_for_a_checkpoint() {
        for (case, stage, total, limit_tokens, asked) in [
            ("cost", "build", 20.0, 0, true),
            ("tokens", "build", 0.5, 1000, true),
            ("under", "build", 0.5, 2000, false),
            // Any agent past the context limit; cost only counts for build.
            ("research", "research", 0.5, 1000, true),
            ("research-cost", "research", 20.0, 2000, false),
        ] {
            let (mut engine, name, dir) =
                engine_with_herdr_agent(&format!("cp-{case}"), |a| a.stage = stage.into());
            engine.cfg.context.limit_tokens = limit_tokens;
            status_line(&name, "s1", 0.0);
            engine.prompt(&name, "do it").unwrap();
            status_line(&name, "s1", total);
            std::fs::write(dir.join("state"), "idle").unwrap();
            settle_run(&engine, &name);
            engine.refresh_herdr().unwrap();
            assert_eq!(
                events(&engine, "checkpoint_due").len() == 1,
                asked,
                "{case}"
            );
            let calls = std::fs::read_to_string(dir.join("calls")).unwrap();
            assert_eq!(
                calls.matches("agent prompt").count() == 2,
                asked,
                "{case}: {calls}"
            );
        }
    }

    #[test]
    fn a_fresh_herdr_session_replaces_the_pane_and_session() {
        let (engine, name, dir) = engine_with_herdr_agent("fresh", |a| a.stage = "build".into());
        std::fs::write(engine.agent_dir(&name).join("fresh"), "").unwrap();
        engine.prompt(&name, "start from the checkpoint").unwrap();
        let agent = engine.agent(&name).unwrap();
        assert_ne!(agent.session_id, "s1");
        assert_eq!(agent.pane, "w1:p2");
        assert_eq!(agent.run_state, "working");
        let calls = std::fs::read_to_string(dir.join("calls")).unwrap();
        assert!(calls.contains("pane close w1:p1"), "{calls}");
        assert!(calls.contains("--session-id"), "{calls}");
        assert!(calls.contains("agent prompt w1:p2"), "{calls}");
    }

    fn context_engine(case: &str, model: &str) -> (Engine, String, PathBuf) {
        let dir = std::env::temp_dir().join(format!("drovr-ctx-{case}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = Config::default();
        cfg.workflow.enabled = true;
        cfg.reports.dir = dir.join("plans").display().to_string();
        let engine = Engine::with(Store::open(&dir.join("t.db")).unwrap(), cfg, "drovr".into());
        let name = format!("ctx-{case}-{}", std::process::id());
        engine
            .store
            .add_agent(&Agent {
                name: name.clone(),
                role: "solo".into(),
                backend: "headless".into(),
                harness: "claude".into(),
                run_state: "idle".into(),
                ticket: "SRE-1".into(),
                model: model.into(),
                ..Agent::default()
            })
            .unwrap();
        (engine, name, dir)
    }

    #[test]
    fn a_headless_run_end_records_the_context() {
        let (engine, name, dir) = context_engine("end", "claude-opus-5-5");
        let runs = engine.agent_dir(&name).join("runs");
        let log = [
            json!({ "type": "assistant", "message": { "usage": { "input_tokens": 2, "cache_read_input_tokens": 22487, "cache_creation_input_tokens": 22249 } } }),
            // The window comes from the run's own report.
            json!({ "type": "result", "session_id": "s", "total_cost_usd": 0.5,
                    "modelUsage": { "claude-opus-5-5": { "inputTokens": 2, "contextWindow": 1000000 } } }),
        ]
        .map(|v| v.to_string())
        .join("\n");
        std::fs::write(runs.join("1.jsonl"), log).unwrap();
        std::fs::write(runs.join("1.exit"), "0").unwrap();
        assert_eq!(engine.store.claim_run(&name).unwrap(), Some(1));
        engine.finished(&name).unwrap();
        let a = engine.agent(&name).unwrap();
        assert_eq!((a.context_tokens, a.context_window), (44_738, 1_000_000));
        let end = ledger::timeline(&engine.cfg, "SRE-1")
            .into_iter()
            .find(|e| e["kind"] == "run_end")
            .unwrap();
        assert_eq!(end["context_tokens"], 44_738);
        assert_eq!(end["context_window"], 1_000_000);
        let _ = std::fs::remove_dir_all(engine.agent_dir(&name));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_sharp_drop_in_context_is_recorded_as_compacted() {
        let (engine, name, dir) = context_engine("compact", "claude-opus-5-5");
        let compacted = |e: &Engine| {
            ledger::timeline(&e.cfg, "SRE-1")
                .into_iter()
                .filter(|e| e["kind"] == "compacted")
                .collect::<Vec<_>>()
        };
        engine
            .note_context(&engine.agent(&name).unwrap(), 100_000, None)
            .unwrap();
        engine
            .note_context(&engine.agent(&name).unwrap(), 30_000, None)
            .unwrap();
        let got = compacted(&engine);
        assert_eq!(got.len(), 1);
        assert_eq!(
            (got[0]["from"].clone(), got[0]["to"].clone()),
            (json!(100_000), json!(30_000))
        );
        // A fresh session starts from nothing: no compaction to report.
        engine.store.reset_context(&name).unwrap();
        engine
            .note_context(&engine.agent(&name).unwrap(), 30_000, None)
            .unwrap();
        assert_eq!(compacted(&engine).len(), 1);
        let _ = std::fs::remove_dir_all(engine.agent_dir(&name));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_run_end_records_what_each_model_cost() {
        let dir = std::env::temp_dir().join(format!("drovr-model-costs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = Config::default();
        cfg.workflow.enabled = true;
        cfg.reports.dir = dir.join("plans").display().to_string();
        let engine = Engine::with(Store::open(&dir.join("t.db")).unwrap(), cfg, "drovr".into());
        let name = format!("model-costs-{}", std::process::id());
        engine
            .store
            .add_agent(&Agent {
                name: name.clone(),
                role: "solo".into(),
                backend: "headless".into(),
                harness: "claude".into(),
                run_state: "idle".into(),
                ticket: "SRE-1".into(),
                ..Agent::default()
            })
            .unwrap();
        let runs = engine.agent_dir(&name).join("runs");
        let end = |total: f64, models: Value| {
            json!({ "type": "result", "session_id": "s", "total_cost_usd": total, "modelUsage": models })
                .to_string()
        };
        let logs = [
            end(1.0, json!({ "claude-opus-5-5": { "costUSD": 1.0 } })),
            end(
                1.75,
                json!({ "claude-haiku-5-5": { "costUSD": 0.25 }, "claude-opus-5-5": { "costUSD": 1.5 } }),
            ),
        ];
        for (i, log) in logs.iter().enumerate() {
            let run = i as i64 + 1;
            std::fs::write(runs.join(format!("{run}.jsonl")), log).unwrap();
            std::fs::write(runs.join(format!("{run}.exit")), "0").unwrap();
            assert_eq!(engine.store.claim_run(&name).unwrap(), Some(run));
            engine.finished(&name).unwrap();
        }
        let got: Vec<Value> = ledger::timeline(&engine.cfg, "SRE-1")
            .into_iter()
            .filter(|e| e["kind"] == "run_end")
            .map(|e| e["model_costs"].clone())
            .collect();
        assert_eq!(
            got,
            [
                json!({ "claude-opus-5-5": 1.0 }),
                json!({ "claude-haiku-5-5": 0.25, "claude-opus-5-5": 0.5 })
            ]
        );
        let spent: Vec<_> = engine
            .store
            .spend_since(0.0)
            .unwrap()
            .into_iter()
            .map(|r| (r.run, r.model, r.cost_usd))
            .collect();
        assert_eq!(
            spent,
            [
                (1, "claude-opus-5-5".to_string(), Some(1.0)),
                (2, "claude-haiku-5-5".to_string(), Some(0.25)),
                (2, "claude-opus-5-5".to_string(), Some(0.5)),
            ]
        );
        // A killed run reports no cost: it's unknown, not zero.
        assert_eq!(engine.store.claim_run(&name).unwrap(), Some(3));
        engine.finished(&name).unwrap();
        let killed = engine.store.spend_since(0.0).unwrap().pop().unwrap();
        assert_eq!((killed.run, killed.cost_usd), (3, None));
        let _ = std::fs::remove_dir_all(engine.agent_dir(&name));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_codex_run_without_drovrs_mcp_server_fails_with_codexs_reason() {
        let (engine, name, dir) = context_engine("codex-mcp", "");
        engine.store.set_agent(&name, "harness", "codex").unwrap();
        let runs = engine.agent_dir(&name).join("runs");
        std::fs::create_dir_all(&runs).unwrap();
        // What codex 0.177.3 prints when a required server fails its handshake.
        let reason = "Error: thread/start: thread/start failed: error creating thread: Fatal error: \
             Failed to initialize session: required MCP servers failed to initialize: drovr: \
             handshaking with MCP server failed: connection closed: initialize response (code -32603)";
        std::fs::write(runs.join("1.jsonl"), "").unwrap();
        std::fs::write(runs.join("1.err"), format!("{reason}\n")).unwrap();
        std::fs::write(runs.join("1.exit"), "1").unwrap();
        assert_eq!(engine.store.claim_run(&name).unwrap(), Some(1));
        engine.finished(&name).unwrap();

        let a = engine.agent(&name).unwrap();
        assert_eq!(a.run_state, "error");
        assert!(a.session_id.is_empty());
        let shown = engine.output(&name, 100).unwrap();
        assert!(
            shown.iter().any(|l| l.text.contains(
                "required MCP servers failed to initialize: drovr: handshaking with MCP server failed"
            )),
            "{:?}",
            shown.iter().map(|l| (&l.kind, &l.text)).collect::<Vec<_>>()
        );
        let _ = std::fs::remove_dir_all(engine.agent_dir(&name));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Codex's cumulative token counts are never taken for its context, so
    /// a long thread isn't asked to checkpoint after every run.
    #[test]
    fn a_codex_runs_cumulative_tokens_are_not_its_context() {
        let (mut engine, name, dir) = context_engine("codex-ctx", "");
        engine.cfg.codex.command = "/usr/bin/true".into();
        engine.store.set_agent(&name, "harness", "codex").unwrap();
        let cwd = dir.display().to_string();
        engine.store.set_agent(&name, "cwd", &cwd).unwrap();
        assert!(engine.budget_of(&engine.agent(&name).unwrap()).is_some());
        let runs = engine.agent_dir(&name).join("runs");
        std::fs::create_dir_all(&runs).unwrap();
        let log = [
            r#"{"type":"thread.started","thread_id":"t-1"}"#,
            r#"{"type":"turn.completed","usage":{"input_tokens":5048530,"cached_input_tokens":4959104,"output_tokens":19557}}"#,
        ]
        .join("\n");
        std::fs::write(runs.join("1.jsonl"), log).unwrap();
        std::fs::write(runs.join("1.exit"), "0").unwrap();
        assert_eq!(engine.store.claim_run(&name).unwrap(), Some(1));
        engine.finished(&name).unwrap();

        let a = engine.agent(&name).unwrap();
        assert_eq!(a.context_tokens, 0);
        // Asked for a checkpoint, it would be working again.
        assert_eq!(a.run_state, "idle");
        assert_eq!(a.runs, 1);
        let _ = std::fs::remove_dir_all(engine.agent_dir(&name));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A run that can't start once it's claimed (its folder is gone) fails
    /// where you can see it, and the next prompt starts a run again.
    #[test]
    fn a_run_that_cannot_start_is_recorded_and_can_be_retried() {
        let (mut engine, name, dir) = context_engine("spawn-fail", "");
        engine.cfg.codex.command = "/usr/bin/true".into();
        engine.store.set_agent(&name, "harness", "codex").unwrap();
        let cwd = dir.join("gone");
        engine
            .store
            .set_agent(&name, "cwd", &cwd.display().to_string())
            .unwrap();
        let runs = engine.agent_dir(&name).join("runs");
        std::fs::create_dir_all(&runs).unwrap();

        let err = engine.prompt(&name, "first").unwrap_err();
        let a = engine.agent(&name).unwrap();
        assert_eq!(a.run_state, "error");
        assert_eq!(a.pid, 0);
        assert_eq!(a.runs, 1);
        let shown = std::fs::read_to_string(runs.join("1.err")).unwrap();
        assert!(shown.contains(&format!("{err:#}")), "{shown}");
        let output = engine.output(&name, 100).unwrap();
        assert!(
            output
                .iter()
                .any(|l| l.text.contains("drovr couldn't start the run")),
            "{output:?}"
        );
        let ended = events(&engine, "run_end");
        assert_eq!(ended.len(), 1, "{ended:?}");
        assert_eq!(ended[0]["run"], 1);
        assert_eq!(ended[0]["state"], "error");
        assert_eq!(
            ended[0]["error"],
            format!("working directory {} does not exist", cwd.display())
        );
        // A prompt isn't queued behind a run that never started.
        assert!(engine.store.unread(&name, "").unwrap().is_empty());

        std::fs::create_dir_all(&cwd).unwrap();
        assert_eq!(engine.prompt(&name, "again").unwrap(), "started");
        let a = engine.agent(&name).unwrap();
        assert_eq!((a.run_state.as_str(), a.runs), ("working", 2));
        assert!(a.pid > 0);
        let _ = std::fs::remove_dir_all(engine.agent_dir(&name));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_runs_result_line_shows_the_context_it_ended_at() {
        let dir = std::env::temp_dir().join(format!("drovr-ctxline-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("1.jsonl");
        let log = [
            json!({ "type": "assistant", "message": { "usage": { "input_tokens": 4000, "cache_read_input_tokens": 180_000 } } }),
            json!({ "type": "result", "total_cost_usd": 0.5, "session_id": "s" }),
        ]
        .map(|v| v.to_string())
        .join("\n");
        std::fs::write(&path, log + "\n").unwrap();
        let end = rendered_log(&path, &harness::CLAUDE)
            .iter()
            .find_map(|r| match r {
                Rendered::Result(v) => Some(v.clone()),
                _ => None,
            })
            .unwrap();
        let line = |v: &Value, window| {
            result_line(v, &harness::CLAUDE, &mut Costs::default(), window).text
        };
        // No window known: tokens only.
        assert!(
            line(&end, None).ends_with("· 184k context"),
            "{}",
            line(&end, None)
        );
        // The agent's known window gives the share of it.
        assert!(line(&end, Some(1_000_000)).ends_with("· 184k context (18%)"));
        // The run's own report wins.
        let mut reported = end.clone();
        reported["context_window"] = json!(200_000);
        assert!(line(&reported, Some(1_000_000)).ends_with("· 184k context (92%)"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_only_what_a_log_added() {
        let dir = std::env::temp_dir().join(format!("drovr-runlog-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("1.jsonl");
        let text = |t: &str| {
            json!({ "type": "assistant", "message": { "content": [{ "type": "text", "text": t }] } })
                .to_string()
        };
        let shown = |p: &Path| {
            rendered_log(p, &harness::CLAUDE)
                .iter()
                .map(|r| match r {
                    Rendered::Line(l) => l.text.clone(),
                    Rendered::Result(_) => "result".into(),
                })
                .collect::<Vec<_>>()
        };
        std::fs::write(&path, format!("{}\n{}", text("a"), &text("b")[..10])).unwrap();
        // The second line is still being written.
        assert_eq!(shown(&path), ["a"]);
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        writeln!(f, "{}", &text("b")[10..]).unwrap();
        writeln!(
            f,
            r#"{{"type":"result","total_cost_usd":0.5,"session_id":"s"}}"#
        )
        .unwrap();
        assert_eq!(shown(&path), ["a", "b", "result"]);
        // A complete last line without a newline counts.
        write!(f, "{}", text("c")).unwrap();
        assert_eq!(shown(&path), ["a", "b", "result", "c"]);
        // A new file at the same path (an agent removed and made again).
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, format!("{}\n", text("new"))).unwrap();
        assert_eq!(shown(&path), ["new"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
