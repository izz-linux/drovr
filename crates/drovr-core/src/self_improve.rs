//! The personal profile the self-improvement builder runs under: its Keychain
//! entry, the setup check, PR branch names, what it may touch, starting it in
//! its own clone, and publishing what it commits.

use crate::config::{expand_tilde, Config};
use crate::engine::{Engine, NewAgent};
use crate::retro::Proposal;
use crate::store::Agent;
use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Component, Path, PathBuf};
use std::process::Command;

pub const STAGE: &str = "self_improve";
pub const KEYCHAIN_SERVICE: &str = "drovr-self-improve";
pub const KEYCHAIN_ACCOUNT: &str = "drovr";

/// Where the builder's personal API key lives.
pub trait Keychain: Send + Sync {
    fn get(&self) -> Result<String>;
    fn set(&self, key: &str) -> Result<()>;
    fn exists(&self) -> bool;
}

/// The macOS login Keychain, through the `security` tool.
pub struct MacKeychain;

impl Keychain for MacKeychain {
    fn get(&self) -> Result<String> {
        let out = find_command(true)
            .output()
            .map_err(|e| anyhow!("couldn't run security: {e}"))?;
        if !out.status.success() {
            bail!("no personal key in the Keychain ({KEYCHAIN_SERVICE})");
        }
        let key = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if key.is_empty() {
            bail!("the personal key in the Keychain is empty");
        }
        Ok(key)
    }

    fn set(&self, key: &str) -> Result<()> {
        use std::io::Write;
        let line = set_line(key)?;
        let mut child = set_command()
            .spawn()
            .map_err(|e| anyhow!("couldn't run security: {e}"))?;
        let wrote = child
            .stdin
            .take()
            .map(|mut stdin| stdin.write_all(line.as_bytes()))
            .unwrap_or_else(|| Err(std::io::ErrorKind::BrokenPipe.into()));
        let out = child
            .wait_with_output()
            .map_err(|e| anyhow!("couldn't run security: {e}"))?;
        // Interactive mode can exit 0 after a failed command, so anything on
        // stderr is a failure too.
        if wrote.is_err() || !out.status.success() || !out.stderr.trim_ascii().is_empty() {
            bail!(SAVE_FAILED);
        }
        confirm_saved(self, key)
    }

    fn exists(&self) -> bool {
        find_command(false)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }
}

const SAVE_FAILED: &str = "couldn't save the personal key to the Keychain";

/// `security find-generic-password` for drovr's item, by service and
/// account, the same item `set` writes; with `-w` to print the key.
fn find_command(password: bool) -> Command {
    let mut c = Command::new("security");
    c.args([
        "find-generic-password",
        "-s",
        KEYCHAIN_SERVICE,
        "-a",
        KEYCHAIN_ACCOUNT,
    ]);
    if password {
        c.arg("-w");
    }
    c
}

/// Reads the key back after saving it, since `security -i` can exit 0
/// after a failed command. The key never leaves this function.
fn confirm_saved(kc: &dyn Keychain, key: &str) -> Result<()> {
    match kc.get() {
        Ok(saved) if saved == key => Ok(()),
        _ => bail!(SAVE_FAILED),
    }
}

/// `security -i`, which reads its commands from stdin, so the key never
/// shows in any process's arguments.
fn set_command() -> Command {
    let mut c = Command::new("security");
    c.arg("-i")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    c
}

/// The line `security -i` saves the key with. Its parser reads `"…"` as one
/// word, so a key with a quote, backslash or line break is refused; real
/// Anthropic keys have none.
fn set_line(key: &str) -> Result<String> {
    if key.is_empty() || key.contains(['"', '\\', '\n', '\r']) {
        bail!("the key is empty or has a quote, backslash or line break in it");
    }
    Ok(format!(
        "add-generic-password -U -s {KEYCHAIN_SERVICE} -a {KEYCHAIN_ACCOUNT} -w \"{key}\"\n"
    ))
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Setup {
    pub ok: bool,
    /// Whether the Keychain has a personal key; never the key itself.
    pub has_key: bool,
    pub missing: Vec<String>,
}

/// `git -C <dir>`. Unit tests run it with their own global config, never yours.
fn git(dir: &Path) -> Command {
    let mut c = Command::new("git");
    c.arg("-C").arg(dir);
    #[cfg(test)]
    c.env("GIT_CONFIG_GLOBAL", testing::git_global())
        .env("GIT_CONFIG_NOSYSTEM", "1");
    c
}

/// What git is run with once a builder has started: its worktree's config
/// isn't trusted, so no fsmonitor command and no hooks run.
const UNTRUSTED_GIT: &[&str] = &["-c", "core.fsmonitor=", "-c", "core.hooksPath=/dev/null"];

/// `git -C <dir>`, for anything after a builder has started.
fn untrusted_git(dir: &Path) -> Command {
    let mut c = git(dir);
    c.args(UNTRUSTED_GIT);
    c
}

/// Runs git in `dir`, failing with what it said.
fn git_in(dir: &Path, args: &[&str]) -> Result<String> {
    output(git(dir), args)
}

/// [`git_in`], with [`untrusted_git`].
fn untrusted_git_in(dir: &Path, args: &[&str]) -> Result<String> {
    output(untrusted_git(dir), args)
}

fn output(mut git: Command, args: &[&str]) -> Result<String> {
    let out = git
        .args(args)
        .output()
        .map_err(|e| anyhow!("couldn't run git: {e}"))?;
    if !out.status.success() {
        bail!(
            "git {} failed: {}",
            args.first().unwrap_or(&""),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn is_git_repo(dir: &str) -> bool {
    if dir.trim().is_empty() {
        return false;
    }
    git(Path::new(&expand_tilde(dir)))
        .args(["rev-parse", "--git-dir"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// What still has to be set up before the builder can run.
pub fn setup(cfg: &Config, kc: &dyn Keychain) -> Setup {
    let si = &cfg.self_improve;
    let mut missing = Vec::new();
    if !is_git_repo(&si.source_dir) {
        missing.push("source_dir is not a git repo".to_string());
    }
    let has_key = kc.exists();
    if !has_key {
        missing.push("there's no personal key in the Keychain".to_string());
    }
    if si.git_email.trim().is_empty() {
        missing.push("git_email is empty".to_string());
    }
    if si.signing_key.trim().is_empty() {
        missing.push("signing_key is empty".to_string());
    }
    if !matches!(si.signing_format.as_str(), "ssh" | "openpgp") {
        missing.push("signing_format must be ssh or openpgp".to_string());
    }
    if let Some(m) = key_format_mismatch(si.signing_key.trim(), &si.signing_format) {
        missing.push(m);
    }
    Setup {
        ok: missing.is_empty(),
        has_key,
        missing,
    }
}

/// git reads an `ssh` signing key as a file path or a `key::` literal, and
/// an `openpgp` one as a GPG key id: say so when `signing_key` is the other.
fn key_format_mismatch(key: &str, format: &str) -> Option<String> {
    if key.is_empty() {
        return None;
    }
    let ssh_like = key.starts_with("key::") || key.starts_with('~') || key.contains('/');
    match format {
        "ssh" if !ssh_like => Some(format!(
            "signing_key {key} isn't an SSH key path: for a GPG key id, set signing_format = \"openpgp\""
        )),
        "openpgp" if ssh_like => Some(format!(
            "signing_key {key} looks like an SSH key: set signing_format = \"ssh\""
        )),
        _ => None,
    }
}

const BRANCH_TYPES: &[&str] = &[
    "feat", "fix", "docs", "chore", "refactor", "test", "ci", "perf", "style", "build", "revert",
];
const SLUG_MAX: usize = 40;

/// `feat/add-x` for `feat: add X`. Whether it's taken is the caller's to
/// check; `suffixed` makes it unique.
pub fn branch_for(title: &str, _now: f64) -> Result<String> {
    let (head, rest) = title
        .split_once(':')
        .ok_or_else(|| anyhow!("not a Conventional Commit title: {title}"))?;
    let kind = head
        .split('(')
        .next()
        .unwrap_or("")
        .trim_end_matches('!')
        .trim();
    if !BRANCH_TYPES.contains(&kind) {
        bail!("unknown commit type in: {title}");
    }
    let mut slug = String::new();
    for c in rest.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-');
    let slug = slug[..slug.len().min(SLUG_MAX)].trim_end_matches('-');
    if slug.is_empty() {
        bail!("nothing to name a branch after in: {title}");
    }
    Ok(format!("{kind}/{slug}"))
}

/// `branch` with the unix time on the end, for when the name is taken.
pub fn suffixed(branch: &str, now: f64) -> String {
    format!("{branch}-{}", now as u64)
}

/// The drovr MCP tools a builder has. `approve` is its permission prompt.
pub const BUILDER_TOOLS: &[&str] = &[
    "ask_human",
    "set_status",
    "report_ready",
    "report_done",
    "approve",
];

/// What drovr keeps about a builder, in `<agent_dir>/self_improve.json`.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(default)]
pub struct BuildMeta {
    pub retro_dir: String,
    pub proposal: String,
    pub worktree: String,
    pub branch: String,
    /// The commit the branch started from: `origin/main` when it started.
    pub base: String,
    /// What drovr last pushed of `branch`, while no PR has it: a retry may
    /// replace only this.
    pub pushed: String,
    pub pr: String,
}

const META_FILE: &str = "self_improve.json";
const NAME_MAX: usize = 40;

/// The command Claude Code runs (`apiKeyHelper`) for the builder's personal
/// key. drovr never reads the key, and no process the builder starts sees it.
pub fn key_helper() -> String {
    format!(
        "/usr/bin/security find-generic-password -s {KEYCHAIN_SERVICE} -a {KEYCHAIN_ACCOUNT} -w"
    )
}

/// The only hosts the builder's commands reach: crates and npm. drovr pushes
/// and opens the PR itself, outside the sandbox.
const SANDBOX_DOMAINS: &[&str] = &[
    "crates.io",
    "static.crates.io",
    "index.crates.io",
    "registry.npmjs.org",
];

/// A builder's own caches: `<data>/self-improve/cache/<name>`, with `cargo`
/// (its `CARGO_HOME`), `target` and `pnpm` inside. Nothing of yours is
/// shared with it, and nothing it leaves there runs outside its sandbox.
pub fn cache_dir(name: &str) -> PathBuf {
    crate::config::home()
        .join("self-improve")
        .join("cache")
        .join(name)
}

/// The builder's cache variables. `CARGO_TARGET_DIR` beats a `target-dir`
/// in the worktree's `.cargo/config.toml`, and the pnpm ones its `.npmrc`.
fn cache_env(cache: &Path) -> Vec<(String, String)> {
    let at = |p: &str| cache.join(p).display().to_string();
    vec![
        ("CARGO_HOME".into(), at("cargo")),
        ("CARGO_TARGET_DIR".into(), at("target")),
        ("npm_config_store_dir".into(), at("pnpm/store")),
        ("pnpm_config_store_dir".into(), at("pnpm/store")),
        ("npm_config_cache_dir".into(), at("pnpm/cache")),
        ("pnpm_config_cache_dir".into(), at("pnpm/cache")),
    ]
}

/// Claude Code's Bash sandbox for the builder (`sandbox` in its settings):
/// on, with no unsandboxed retry and no auto-allow, so `approve` still sees
/// every command. Commands write only to the worktree and the builder's own
/// caches (plus the temp folder Claude Code always allows), reach only
/// `SANDBOX_DOMAINS`, and read, besides what the `Read` deny rules leave,
/// only git's config and the toolchains. Nothing that holds or contains
/// drovr's data folder (`data`) or the builder's Claude config is readable.
/// Built from paths alone: drovr runs nothing here and reads nothing in the
/// worktree.
fn sandbox(
    cfg: &Config,
    home: &Path,
    data: &Path,
    worktree: &Path,
    cache: &Path,
    path_var: &str,
) -> Value {
    let s = |p: &Path| p.display().to_string();
    let caches = ["cargo", "target", "pnpm"].map(|d| cache.join(d));
    let mut writes = vec![worktree.to_path_buf()];
    writes.extend(caches.iter().cloned());

    // Toolchains are yours and read-only: a toolchain the builder pins that
    // isn't installed fails.
    let mut reads: Vec<PathBuf> = [".cargo/bin", ".rustup", ".gitconfig", ".config/git"]
        .iter()
        .map(|p| home.join(p))
        .collect();
    // The folders on PATH under your home, each exactly, or a version
    // manager's whole toolchain for its `bin`.
    for dir in path_var.split(':').map(PathBuf::from) {
        if dir.starts_with(home) && dir != home && !dir.starts_with(home.join(".cargo")) {
            reads.push(toolchain_root(home, &dir).unwrap_or(dir));
        }
    }
    let config_dir = PathBuf::from(expand_tilde(cfg.self_improve.claude_config_dir.trim()));
    let private: Vec<&Path> = [data, config_dir.as_path()]
        .into_iter()
        .filter(|p| !p.as_os_str().is_empty())
        .collect();
    reads.retain(|r| !private.iter().any(|p| p.starts_with(r) || r.starts_with(p)));
    let mut seen = Vec::new();
    reads.retain(|p| {
        let new = !seen.contains(p);
        seen.push(p.clone());
        new
    });

    json!({
        "enabled": true,
        "failIfUnavailable": true,
        "allowUnsandboxedCommands": false,
        "autoAllowBashIfSandboxed": false,
        "filesystem": {
            "allowWrite": writes.iter().map(|p| s(p)).collect::<Vec<_>>(),
            "allowRead": reads.iter().map(|p| s(p)).collect::<Vec<_>>(),
        },
        "network": {
            "allowedDomains": SANDBOX_DOMAINS,
            "strictAllowlist": true,
        },
    })
}

/// Version managers that keep each toolchain whole in one folder, with its
/// `bin` inside: node's libraries sit next to its `bin`.
const TOOLCHAIN_ROOTS: &[&str] = &[
    ".nvm/versions/node",
    ".local/share/mise/installs/*",
    ".asdf/installs/*",
];

/// `<home>/<root>/<version>` for `<home>/<root>/<version>/bin`, where
/// `<root>` is one of `TOOLCHAIN_ROOTS` (`*` is any one folder).
fn toolchain_root(home: &Path, bin: &Path) -> Option<PathBuf> {
    if bin.file_name()? != "bin" {
        return None;
    }
    let version = bin.parent()?;
    let rel: Vec<String> = version
        .parent()?
        .strip_prefix(home)
        .ok()?
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    let matches = |root: &&str| {
        let want: Vec<&str> = root.split('/').collect();
        want.len() == rel.len() && want.iter().zip(&rel).all(|(w, r)| *w == "*" || w == r)
    };
    TOOLCHAIN_ROOTS
        .iter()
        .any(matches)
        .then(|| version.to_path_buf())
}

/// The builder's environment: its own caches (`cache_dir`) and its own
/// Claude Code config folder, `<claude_config_dir>/<name>`. Its settings are
/// yours from `<claude_config_dir>/settings.json` with drovr's on top: the
/// key helper, `Read` rules that leave only `worktree` and the caches
/// readable under your home and drovr's data folder, and the sandbox. Each
/// builder has its own, so one's rules never reach another. It starts no
/// process.
pub fn builder_env(
    cfg: &Config,
    kc: &dyn Keychain,
    worktree: &Path,
    name: &str,
) -> Result<Vec<(String, String)>> {
    if !kc.exists() {
        bail!("there's no personal key in the Keychain ({KEYCHAIN_SERVICE})");
    }
    let base = expand_tilde(cfg.self_improve.claude_config_dir.trim());
    if base.is_empty() {
        bail!("self_improve.claude_config_dir is empty");
    }
    let base = PathBuf::from(base);
    let dir = base.join(name);
    let home = crate::config::user_home();
    let cache = cache_dir(name);
    for d in ["cargo", "target", "pnpm"] {
        let d = cache.join(d);
        std::fs::create_dir_all(&d).map_err(|e| anyhow!("couldn't create {}: {e}", d.display()))?;
    }
    let path_var = std::env::var("PATH").unwrap_or_default();
    let ours = json!({
        "apiKeyHelper": key_helper(),
        "permissions": {
            "deny": read_rules(&[&home, &crate::config::home()], &[worktree, &cache]),
        },
        "sandbox": sandbox(cfg, &home, &crate::config::home(), worktree, &cache, &path_var),
    });
    write_settings(&base.join("settings.json"), &dir, &ours)?;
    let mut env = vec![("CLAUDE_CONFIG_DIR".into(), dir.display().to_string())];
    env.extend(cache_env(&cache));
    Ok(env)
}

/// `Read` deny rules (which Claude Code applies to Grep and Glob too) that
/// leave only the `keep` folders (the worktree and the builder's caches)
/// readable under each of `roots` (your home folder and drovr's data
/// folder). Everything off the paths down to them is denied, level by level;
/// a root holding none of them is denied whole. Entries are listed when the
/// run starts. Absolute paths start with `//`.
fn read_rules(roots: &[&Path], keep: &[&Path]) -> Vec<String> {
    let rule = |p: &Path| {
        [
            format!("Read(/{})", p.display()),
            format!("Read(/{}/**)", p.display()),
        ]
    };
    fn walk(dir: &Path, keep: &[&Path], denied: &mut Vec<PathBuf>) {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .collect();
        entries.sort();
        for p in entries {
            if keep.iter().any(|k| *k == p) {
                continue;
            }
            if keep.iter().any(|k| k.starts_with(&p)) {
                walk(&p, keep, denied);
            } else {
                denied.push(p);
            }
        }
    }
    let mut denied = Vec::new();
    for root in roots {
        walk(root, keep, &mut denied);
    }
    let mut rules: Vec<String> = Vec::new();
    for p in denied {
        for r in rule(&p) {
            if !rules.contains(&r) {
                rules.push(r);
            }
        }
    }
    rules
}

/// Writes `<dir>/settings.json`: `base` (yours, if it exists) with `ours`
/// merged on top. Lists are joined, other values are ours.
fn write_settings(base: &Path, dir: &Path, ours: &Value) -> Result<()> {
    let mut settings = match std::fs::read_to_string(base) {
        Ok(text) => serde_json::from_str::<Value>(&text)
            .ok()
            .filter(Value::is_object)
            .ok_or_else(|| anyhow!("{} isn't a JSON object", base.display()))?,
        Err(_) => json!({}),
    };
    merge(&mut settings, ours);
    std::fs::create_dir_all(dir).map_err(|e| anyhow!("couldn't create {}: {e}", dir.display()))?;
    std::fs::write(
        dir.join("settings.json"),
        serde_json::to_string_pretty(&settings)?,
    )?;
    Ok(())
}

fn merge(into: &mut Value, ours: &Value) {
    match (into, ours) {
        (Value::Object(a), Value::Object(b)) => {
            for (k, v) in b {
                merge(a.entry(k.clone()).or_insert(Value::Null), v);
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            for v in b {
                if !a.contains(v) {
                    a.push(v.clone());
                }
            }
        }
        (slot, v) => *slot = v.clone(),
    }
}

/// `self-<tail>`, cut to fit, with `-2`, `-3`… when it's taken.
fn builder_name(engine: &Engine, tail: &str) -> Result<String> {
    let base = format!("self-{tail}");
    let fit = |max: usize| {
        base[..base.len().min(max)]
            .trim_end_matches('-')
            .to_string()
    };
    let mut name = fit(NAME_MAX);
    let mut n = 2;
    while engine.store.agent(&name)?.is_some() {
        let suffix = format!("-{n}");
        name = format!("{}{suffix}", fit(NAME_MAX - suffix.len()));
        n += 1;
    }
    Ok(name)
}

/// Moves a `drovr_change` proposal to `status`: a line in its retro's
/// `decisions.jsonl`, and `proposal_<status>` in its tickets' records.
pub fn set_state(engine: &Engine, meta: &BuildMeta, status: &str, result: &str) -> Result<()> {
    let dir = Path::new(&meta.retro_dir);
    let retro = crate::retro::read_meta(dir)?;
    crate::retro::append_decision(dir, &meta.proposal, status, result)?;
    for t in &retro.tickets {
        engine.record_ticket(
            t,
            &format!("proposal_{status}"),
            json!({
                "id": meta.proposal,
                "proposal_kind": "drovr_change",
                "result": result,
                "branch": meta.branch,
                "by": "drovr",
            }),
        );
    }
    Ok(())
}

/// What `apiKeySource` may say in a builder's `system`/`init` event: an API
/// key or its helper, never the claude.ai login (`oauth`) or nothing.
const BILLING_SOURCES: &[&str] = &["user", "project", "org", "temporary", "apiKeyHelper"];

/// Ok when a run's `system`/`init` event says Claude Code bills an API key.
pub fn check_billing(init: &Value) -> Result<()> {
    let source = match init.get("apiKeySource") {
        Some(Value::String(s)) if BILLING_SOURCES.contains(&s.as_str()) => return Ok(()),
        Some(Value::String(s)) if !s.is_empty() => s.clone(),
        Some(Value::String(_)) | None => "missing".into(),
        Some(v) => v.to_string(),
    };
    bail!("not billing to the personal key ({source})")
}

/// The `system`/`init` event in a run's log, once it's there.
fn init_in(log: &str) -> Option<Value> {
    log.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|v| v["type"] == "system" && v["subtype"] == "init")
}

/// How long the guard waits for a run's `system`/`init` event.
pub const GUARD_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// `drovr hook guard`, which a builder's run wrapper starts in the run's
/// process group. It ignores SIGTERM, so stopping the run doesn't cut it
/// off before it has recorded why; it exits on its own once it's decided.
pub fn run_guard(engine: &Engine, agent: &str, log: &Path, pid: i64) {
    unsafe { libc::signal(libc::SIGTERM, libc::SIG_IGN) };
    guard(engine, agent, log, pid, GUARD_WAIT);
}

/// Waits up to `wait` for the run's `system`/`init` event. If it doesn't
/// bill the personal key, or never comes while the run is still going, the
/// run is stopped and its build fails.
pub fn guard(engine: &Engine, agent: &str, log: &Path, pid: i64, wait: std::time::Duration) {
    let deadline = std::time::Instant::now() + wait;
    let init = loop {
        if let Some(init) = init_in(&std::fs::read_to_string(log).unwrap_or_default()) {
            break Some(init);
        }
        if std::time::Instant::now() >= deadline {
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    let why = match init.map(|i| check_billing(&i)) {
        Some(Ok(())) => return,
        Some(Err(e)) => e.to_string(),
        None => "not billing to the personal key (no init line)".into(),
    };
    let Ok(a) = engine.agent(agent) else {
        return;
    };
    // The run already ended, or a later one is going.
    if a.pid != pid {
        return;
    }
    let _ = engine.stop(agent);
    engine.record(agent, "stopped", json!({ "by": "drovr", "reason": why }));
    ended(engine, &a, "failed", &why);
}

/// A builder's `self_improve.json`.
pub fn read_build(engine: &Engine, name: &str) -> Result<BuildMeta> {
    let text = std::fs::read_to_string(engine.agent_dir(name).join(META_FILE))
        .map_err(|e| anyhow!("{name} has no build: {e}"))?;
    Ok(serde_json::from_str(&text)?)
}

/// Moves a build that is still `building` to how it ended, and removes its
/// caches. Its worktree stays, for you to look at.
fn end_build(engine: &Engine, agent: &Agent, status: &str, result: &str) -> Result<()> {
    let meta = read_build(engine, &agent.name)?;
    let dir = Path::new(&meta.retro_dir);
    if crate::retro::status_of(dir, &meta.proposal) != "building" {
        return Ok(());
    }
    set_state(engine, &meta, status, result)?;
    let _ = std::fs::remove_dir_all(cache_dir(&agent.name));
    Ok(())
}

/// [`end_build`] from a hook, which has no one to tell: a failure goes on
/// the agent's record.
fn ended(engine: &Engine, agent: &Agent, status: &str, result: &str) {
    if let Err(e) = end_build(engine, agent, status, result) {
        engine.record(
            &agent.name,
            "build_error",
            json!({ "status": status, "error": e.to_string() }),
        );
    }
}

/// A builder's run ended: an error (a budget running out included) fails
/// the build. A turn that ends waiting on `ask_human` leaves it building.
pub fn on_run_end(engine: &Engine, agent: &Agent, end: &Value) {
    if agent.stage != STAGE || end["is_error"] != true {
        return;
    }
    let why = end["error"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("the run ended with an error");
    ended(engine, agent, "failed", &crate::engine::truncate(why, 500));
}

/// A builder said it's done: without a PR, the build failed.
pub fn on_report_done(engine: &Engine, agent: &Agent) {
    if agent.stage != STAGE {
        return;
    }
    if read_build(engine, &agent.name).is_ok_and(|m| m.pr.is_empty()) {
        ended(engine, agent, "failed", "finished without a PR");
    }
}

/// You stopped a builder before it opened a PR.
pub fn on_stopped(engine: &Engine, agent: &Agent) {
    if agent.stage == STAGE {
        ended(engine, agent, "failed", "stopped");
    }
}

/// You removed a builder before it opened a PR.
pub fn on_removed(engine: &Engine, agent: &Agent) {
    if agent.stage == STAGE {
        ended(engine, agent, "failed", "removed");
    }
}

/// `owner/repo`, lowercased, of a GitHub remote URL.
fn github_repo(remote: &str) -> Option<String> {
    let remote = remote.trim();
    let rest = [
        "git@github.com:",
        "https://github.com/",
        "ssh://git@github.com/",
    ]
    .iter()
    .find_map(|p| remote.strip_prefix(p))?
    .trim_end_matches('/');
    let rest = rest.strip_suffix(".git").unwrap_or(rest);
    match rest.split_once('/') {
        Some((o, r)) if !o.is_empty() && !r.is_empty() && !r.contains('/') => {
            Some(format!("{o}/{r}").to_lowercase())
        }
        _ => None,
    }
}

/// `owner/repo`, lowercased, of `https://github.com/<owner>/<repo>/pull/<n>`.
fn pr_repo(url: &str) -> Option<String> {
    let parts: Vec<&str> = url
        .strip_prefix("https://github.com/")?
        .split('/')
        .collect();
    match parts.as_slice() {
        [o, r, "pull", n]
            if !o.is_empty()
                && !r.is_empty()
                && !n.is_empty()
                && n.chars().all(|c| c.is_ascii_digit()) =>
        {
            Some(format!("{o}/{r}").to_lowercase())
        }
        _ => None,
    }
}

/// Records the PR drovr opened for a builder: it must be on `repo`, drovr's
/// `origin`.
fn record_pr(engine: &Engine, agent: &Agent, repo: &str, url: &str) -> Result<()> {
    let mut meta = read_build(engine, &agent.name)?;
    let url = url.trim();
    if pr_repo(url).as_deref() != Some(repo) {
        bail!("{url} isn't a pull request on github.com/{repo}");
    }
    meta.pr = url.to_string();
    std::fs::write(
        engine.agent_dir(&agent.name).join(META_FILE),
        serde_json::to_string_pretty(&meta)?,
    )?;
    end_build(engine, agent, "pr_opened", url)
}

/// `owner/repo` of the `origin` of drovr's source, which must be on GitHub,
/// and its URL as configured.
fn source_origin(cfg: &Config) -> Result<(String, String)> {
    let src = PathBuf::from(expand_tilde(cfg.self_improve.source_dir.trim()));
    let url = git_in(&src, &["config", "--get", "remote.origin.url"])
        .map_err(|_| anyhow!("drovr's source has no origin"))?;
    let repo =
        github_repo(&url).ok_or_else(|| anyhow!("drovr's origin ({url}) isn't on GitHub"))?;
    Ok((repo, url))
}

/// A builder's work is committed: drovr checks its commits, signs them as
/// you, pushes its branch and opens the PR, outside the sandbox. On any
/// failure the build stays `building` and the builder hears why.
pub fn report_ready(engine: &Engine, agent: &Agent, title: &str, body: &str) -> Result<String> {
    if agent.stage != STAGE {
        bail!("only a self-improvement builder reports it's ready");
    }
    let mut meta = read_build(engine, &agent.name)?;
    let status = crate::retro::status_of(Path::new(&meta.retro_dir), &meta.proposal);
    if status != "building" {
        bail!("proposal {} is {status}, not building", meta.proposal);
    }
    let title = title.trim();
    if !crate::retro::conventional(title) {
        bail!("the title must be a Conventional Commit (`type: what changed`), not {title:?}");
    }
    let (repo, origin) = source_origin(&engine.cfg)?;
    let save = |m: &BuildMeta| write_build(engine, &agent.name, m);
    let url = publish(
        &engine.cfg,
        &mut meta,
        &save,
        &origin,
        &repo,
        title,
        &strip_attribution(body),
    )?;
    record_pr(engine, agent, &repo, &url)?;
    Ok(url)
}

/// Writes a builder's `self_improve.json`.
fn write_build(engine: &Engine, name: &str, meta: &BuildMeta) -> Result<()> {
    std::fs::write(
        engine.agent_dir(name).join(META_FILE),
        serde_json::to_string_pretty(meta)?,
    )?;
    Ok(())
}

/// `body` without `Co-Authored-By:` trailers or a "Generated with Claude
/// Code" line: your PRs carry no AI attribution.
fn strip_attribution(body: &str) -> String {
    body.lines()
        .filter(|l| {
            let l = l.trim().to_lowercase();
            !l.starts_with("co-authored-by:")
                && !(l.contains("generated with") && l.contains("claude code"))
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim_end()
        .to_string()
}

/// drovr's own clone of your `origin`, where it signs and pushes builders'
/// commits as you.
fn publish_dir() -> PathBuf {
    crate::config::home().join("self-improve").join("publish")
}

/// Held while drovr works in the publish clone; the lock goes with the
/// process if it dies.
struct PublishLock(#[allow(dead_code)] std::fs::File);

impl PublishLock {
    fn take() -> Result<PublishLock> {
        use std::os::fd::AsRawFd;
        let dir = crate::config::home().join("self-improve");
        std::fs::create_dir_all(&dir)?;
        let f = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("publish.lock"))?;
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) } != 0 {
            bail!("couldn't lock the publish clone");
        }
        Ok(PublishLock(f))
    }
}

/// The publish clone, cloned from `origin` the first time, with your
/// identity and signing from `self_improve`.
fn publish_clone(cfg: &Config, origin: &str) -> Result<PathBuf> {
    let dir = publish_dir();
    let d = dir.display().to_string();
    if !dir.join(".git").is_dir() {
        let _ = std::fs::remove_dir_all(&dir);
        let parent = dir.parent().unwrap_or(&dir);
        std::fs::create_dir_all(parent)?;
        untrusted_git_in(parent, &["clone", "-q", "--no-checkout", "--", origin, &d])?;
    }
    untrusted_git_in(&dir, &["remote", "set-url", "origin", origin])?;
    let si = &cfg.self_improve;
    let key = match si.signing_format.as_str() {
        "ssh" => expand_tilde(si.signing_key.trim()),
        _ => si.signing_key.trim().to_string(),
    };
    let src = PathBuf::from(expand_tilde(si.source_dir.trim()));
    for (k, v) in [
        ("user.name", author_name(&src).as_str()),
        ("user.email", si.git_email.trim()),
        ("user.signingkey", key.as_str()),
        ("gpg.format", si.signing_format.as_str()),
        ("commit.gpgsign", "true"),
    ] {
        untrusted_git_in(&dir, &["config", k, v])?;
    }
    Ok(dir)
}

/// Your `user.name` in drovr's source, or `drovr`.
fn author_name(src: &Path) -> String {
    git_in(src, &["config", "user.name"])
        .ok()
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "drovr".into())
}

/// git's empty tree, which every repository has.
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// A test signature in the publish clone, to show the key works.
fn probe_signing(dir: &Path) -> Result<()> {
    untrusted_git_in(dir, &["commit-tree", "-S", EMPTY_TREE, "-m", "probe"])
        .map(|_| ())
        .map_err(|e| anyhow!("the signing key can't sign: {e}"))
}

/// The builder's commits after `base`: at least one, none a merge, and
/// each message one line, with no body or trailers.
fn check_commits(dir: &Path, base: &str, branch: &str) -> Result<()> {
    let range = format!("{base}..refs/heads/{branch}");
    let commits = untrusted_git_in(dir, &["rev-list", "--reverse", &range])?;
    if commits.is_empty() {
        bail!("{branch} has no commits yet: commit your work, then call report_ready again");
    }
    let merges = untrusted_git_in(dir, &["rev-list", "--min-parents=2", &range])?;
    if let Some(m) = merges.lines().next() {
        bail!("{branch} has a merge commit ({m}); keep its history linear");
    }
    for c in commits.lines() {
        let msg = untrusted_git_in(dir, &["log", "-1", "--format=%B", c])?;
        if msg.contains('\n') {
            bail!(
                "commit {} has more than one line in its message; each message is a single Conventional Commit line, with no body or trailers",
                &c[..c.len().min(12)]
            );
        }
    }
    Ok(())
}

/// What `gh` drovr runs. Unit tests never run the real one.
fn gh() -> Command {
    #[cfg(test)]
    return Command::new(testing::gh_program());
    #[cfg(not(test))]
    Command::new("gh")
}

/// A copy of a builder's `.git` in drovr's data folder, removed when dropped.
struct Snapshot(PathBuf);

impl Drop for Snapshot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Files in a copied `.git` that would point git at objects or a repository
/// outside it, or change what history means.
const SNAPSHOT_DROPS: &[&str] = &[
    "objects/info/alternates",
    "objects/info/http-alternates",
    "commondir",
    "gitdir",
    "info/grafts",
    "shallow",
];

/// The most a snapshot copies of a builder's `.git`.
const SNAPSHOT_BYTES: u64 = 512 << 20;
const SNAPSHOT_ENTRIES: u64 = 200_000;

/// What a snapshot may still copy.
struct Budget {
    bytes: u64,
    entries: u64,
}

#[cfg(test)]
type Hook = Option<Box<dyn Fn(&Path)>>;

#[cfg(test)]
thread_local! {
    /// Runs between checking an entry and opening it, so a test can swap it.
    static BEFORE_OPEN: std::cell::RefCell<Hook> =
        const { std::cell::RefCell::new(None) };
}

/// Opens `name` in the folder `dir` without following a symlink, even one
/// put there after it was checked: a symlink fails with ELOOP.
fn open_at(
    dir: &std::os::fd::OwnedFd,
    name: &std::ffi::CStr,
    flags: libc::c_int,
) -> std::io::Result<std::os::fd::OwnedFd> {
    use std::os::fd::{AsRawFd, FromRawFd};
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) })
}

/// What the open `fd` is now.
fn fstat(fd: &std::os::fd::OwnedFd) -> std::io::Result<libc::stat> {
    use std::os::fd::AsRawFd;
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd.as_raw_fd(), &mut st) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(st)
}

/// What `name` in the folder `dir` is, without following it.
fn lstat_at(dir: &std::os::fd::OwnedFd, name: &std::ffi::CStr) -> std::io::Result<libc::stat> {
    use std::os::fd::AsRawFd;
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    let r = unsafe {
        libc::fstatat(
            dir.as_raw_fd(),
            name.as_ptr(),
            &mut st,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if r != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(st)
}

/// The names in the open folder `dir`, but `.` and `..`.
fn names_in(dir: &std::os::fd::OwnedFd) -> std::io::Result<Vec<std::ffi::CString>> {
    use std::os::fd::AsRawFd;
    let fd = unsafe { libc::dup(dir.as_raw_fd()) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let d = unsafe { libc::fdopendir(fd) };
    if d.is_null() {
        let e = std::io::Error::last_os_error();
        unsafe { libc::close(fd) };
        return Err(e);
    }
    let mut names = Vec::new();
    loop {
        let e = unsafe { libc::readdir(d) };
        if e.is_null() {
            break;
        }
        let name = unsafe { std::ffi::CStr::from_ptr((*e).d_name.as_ptr()) };
        if name.to_bytes() != b"." && name.to_bytes() != b".." {
            names.push(name.to_owned());
        }
    }
    unsafe { libc::closedir(d) };
    Ok(names)
}

/// Copies the open folder `dir` (at `at`) to `dst`, opening everything
/// relative to its folder's handle with `O_NOFOLLOW` and copying from the
/// handle, so nothing swapped in after a check is followed. Refuses a
/// symlink, a file with another hard link, anything but plain files and
/// folders, and more than `budget`.
fn copy_dir(dir: &std::os::fd::OwnedFd, at: &Path, dst: &Path, budget: &mut Budget) -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    std::fs::create_dir_all(dst)?;
    for name in names_in(dir)? {
        let os = std::ffi::OsStr::from_bytes(name.to_bytes());
        let shown = at.join(os);
        if budget.entries == 0 {
            bail!("it has more than {SNAPSHOT_ENTRIES} files");
        }
        budget.entries -= 1;
        let kind = |st: &libc::stat| st.st_mode & libc::S_IFMT;
        let before = lstat_at(dir, &name)?;
        if kind(&before) == libc::S_IFLNK {
            bail!("{} is a symlink", shown.display());
        }
        if kind(&before) != libc::S_IFDIR && kind(&before) != libc::S_IFREG {
            bail!("{} isn't a file or folder", shown.display());
        }
        #[cfg(test)]
        BEFORE_OPEN.with(|h| {
            if let Some(h) = &*h.borrow() {
                h(&shown)
            }
        });
        let fd = match open_at(dir, &name, 0) {
            Ok(fd) => fd,
            Err(e) if e.raw_os_error() == Some(libc::ELOOP) => {
                bail!("{} is a symlink", shown.display())
            }
            Err(e) => bail!("couldn't open {}: {e}", shown.display()),
        };
        let st = fstat(&fd)?;
        if kind(&st) == libc::S_IFDIR {
            copy_dir(&fd, &shown, &dst.join(os), budget)?;
        } else if kind(&st) == libc::S_IFREG {
            // A hard link could be another repository's file.
            if st.st_nlink > 1 {
                bail!("{} has another hard link", shown.display());
            }
            let mut from = std::fs::File::from(fd);
            let mut to = std::fs::File::create(dst.join(os))?;
            let n = std::io::copy(
                &mut std::io::Read::take(&mut from, budget.bytes + 1),
                &mut to,
            )?;
            if n > budget.bytes {
                bail!("it's more than {} MiB", SNAPSHOT_BYTES >> 20);
            }
            budget.bytes -= n;
        } else {
            bail!("{} isn't a file or folder", shown.display());
        }
    }
    Ok(())
}

/// The builder's `.git`, copied into drovr's data folder without following
/// anything: its objects must all be its own. `.git` must be a real folder
/// with no symlink or hard link in it. The copy loses its alternates and
/// anything else that reaches outside it, and gets a plain config of drovr's.
fn snapshot(folder: &Path, branch: &str) -> Result<Snapshot> {
    snapshot_within(
        folder,
        branch,
        Budget {
            bytes: SNAPSHOT_BYTES,
            entries: SNAPSHOT_ENTRIES,
        },
    )
}

fn snapshot_within(folder: &Path, branch: &str, mut budget: Budget) -> Result<Snapshot> {
    use std::os::fd::FromRawFd;
    use std::os::unix::ffi::OsStrExt;
    let own = || anyhow!("{} isn't a repository folder of its own", folder.display());
    let path = std::ffi::CString::new(folder.as_os_str().as_bytes()).map_err(|_| own())?;
    let fd = unsafe {
        libc::open(
            path.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(own());
    }
    let top = unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) };
    let git = open_at(&top, c".git", libc::O_DIRECTORY).map_err(|_| own())?;
    let dst = crate::config::home()
        .join("self-improve")
        .join("snapshots")
        .join(branch.replace('/', "-"));
    let _ = std::fs::remove_dir_all(&dst);
    let snap = Snapshot(dst);
    copy_dir(&git, &folder.join(".git"), &snap.0, &mut budget).map_err(|e| {
        anyhow!(
            "drovr won't read your repository: {e}. Keep everything in .git a plain file or folder"
        )
    })?;
    for f in SNAPSHOT_DROPS {
        let _ = std::fs::remove_file(snap.0.join(f));
    }
    std::fs::write(
        snap.0.join("config"),
        "[core]\n\trepositoryformatversion = 0\n\tbare = true\n",
    )?;
    Ok(snap)
}

/// The URL of the open PR for `branch` on `repo` from `repo`'s owner (not
/// a fork's branch of the same name), if gh knows one.
fn existing_pr(dir: &Path, branch: &str, repo: &str) -> Option<String> {
    let owner = repo.split('/').next()?;
    let out = gh()
        .current_dir(dir)
        .env("GH_PROMPT_DISABLED", "1")
        .args([
            "pr",
            "list",
            "--head",
            branch,
            "--json",
            "url,headRepositoryOwner",
        ])
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let list: Value = serde_json::from_slice(&out.stdout).ok()?;
    list.as_array()?.iter().find_map(|p| {
        p["headRepositoryOwner"]["login"]
            .as_str()
            .is_some_and(|o| o.eq_ignore_ascii_case(owner))
            .then(|| p["url"].as_str().map(String::from))
            .flatten()
    })
}

/// The builder's commits after `base`, written again by drovr: the same
/// trees and messages, authored and committed as you (your `user.name` and
/// `git_email`, whoever they claimed to be), and signed. Plumbing only:
/// nothing is checked out, so no filter or attribute in them runs. The new
/// tip.
fn resign(dir: &Path, cfg: &Config, base: &str, branch: &str) -> Result<String> {
    let src = PathBuf::from(expand_tilde(cfg.self_improve.source_dir.trim()));
    let name = author_name(&src);
    let email = cfg.self_improve.git_email.trim().to_string();
    let range = format!("{base}..refs/heads/{branch}");
    let commits = untrusted_git_in(dir, &["rev-list", "--reverse", &range])?;
    let mut parent = untrusted_git_in(dir, &["rev-parse", &format!("{base}^{{commit}}")])?;
    for c in commits.lines() {
        let tree = untrusted_git_in(dir, &["rev-parse", &format!("{c}^{{tree}}")])?;
        let msg = untrusted_git_in(dir, &["log", "-1", "--format=%B", c])?;
        let mut cmd = untrusted_git(dir);
        cmd.env("GIT_AUTHOR_NAME", &name)
            .env("GIT_AUTHOR_EMAIL", &email)
            .env("GIT_COMMITTER_NAME", &name)
            .env("GIT_COMMITTER_EMAIL", &email);
        parent = output(
            cmd,
            &["commit-tree", "-S", &tree, "-p", &parent, "-m", &msg],
        )
        .map_err(|e| anyhow!("couldn't sign the commits: {e}"))?;
    }
    untrusted_git_in(
        dir,
        &["update-ref", &format!("refs/heads/{branch}"), &parent],
    )?;
    Ok(parent)
}

/// Takes back the branch drovr pushed, only while it's still `sha`.
fn unpush(dir: &Path, branch: &str, sha: &str) -> bool {
    untrusted_git_in(
        dir,
        &[
            "push",
            "-q",
            &format!("--force-with-lease=refs/heads/{branch}:{sha}"),
            "origin",
            "--delete",
            &format!("refs/heads/{branch}"),
        ],
    )
    .is_ok()
}

/// In the publish clone, as you: copies the builder's `.git`, fetches its
/// branch from the copy, checks it, signs its commits again, pushes it and
/// opens the PR on `repo`. `save` keeps `meta.pushed`, what drovr last
/// pushed, so a retry replaces only its own push. The PR's URL.
#[allow(clippy::too_many_arguments)]
fn publish(
    cfg: &Config,
    meta: &mut BuildMeta,
    save: &dyn Fn(&BuildMeta) -> Result<()>,
    origin: &str,
    repo: &str,
    title: &str,
    body: &str,
) -> Result<String> {
    let branch = meta.branch.clone();
    let branch = branch.as_str();
    if branch == "main" || !name_ok(branch) {
        bail!("{branch:?} isn't a branch drovr publishes");
    }
    let _lock = PublishLock::take()?;
    let dir = publish_clone(cfg, origin)?;
    let g = |args: &[&str]| untrusted_git_in(&dir, args);
    g(&["fetch", "-q", "origin", "main"])?;
    let snap = snapshot(Path::new(&meta.worktree), branch)?;
    let refspec = format!("+refs/heads/{branch}:refs/heads/{branch}");
    let from = snap.0.display().to_string();
    g(&[
        "-c",
        "transfer.fsckObjects=true",
        "fetch",
        "-q",
        "--no-tags",
        &from,
        &refspec,
    ])
    .map_err(|e| anyhow!("couldn't read {branch} from your folder: {e}"))?;
    drop(snap);
    let base = if meta.base.is_empty() {
        "refs/remotes/origin/main"
    } else {
        meta.base.as_str()
    };
    g(&[
        "merge-base",
        "--is-ancestor",
        base,
        "refs/remotes/origin/main",
    ])
    .map_err(|_| anyhow!("{base} isn't on origin/main"))?;
    g(&[
        "merge-base",
        "--is-ancestor",
        base,
        &format!("refs/heads/{branch}"),
    ])
    .map_err(|_| anyhow!("{branch} doesn't start from origin/main ({base})"))?;
    check_commits(&dir, base, branch)?;
    let tip = resign(&dir, cfg, base, branch)?;
    let dest = format!("refs/heads/{branch}");
    let lease = format!("--force-with-lease={dest}:{}", meta.pushed);
    let mut push = vec!["push", "-q"];
    if !meta.pushed.is_empty() {
        push.push(&lease);
    }
    push.extend(["origin", dest.as_str()]);
    g(&push).map_err(|e| anyhow!("couldn't push {branch}: {e}"))?;
    meta.pushed = tip.clone();
    save(meta)?;

    let body_file = dir
        .parent()
        .unwrap_or(&dir)
        .join(format!("pr-body-{}.md", branch.replace('/', "-")));
    std::fs::write(&body_file, body)?;
    let out = gh()
        .current_dir(&dir)
        .env("GH_PROMPT_DISABLED", "1")
        .args([
            "pr", "create", "--head", branch, "--base", "main", "--title", title,
        ])
        .arg("--body-file")
        .arg(&body_file)
        .output();
    let _ = std::fs::remove_file(&body_file);
    let ours = |u: &str| pr_repo(u).as_deref() == Some(repo);
    let why = match out {
        Ok(o) if o.status.success() => {
            let printed = String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(str::trim)
                .rfind(|l| l.starts_with("https://"))
                .map(String::from);
            match printed {
                Some(u) if ours(&u) => return Ok(u),
                Some(u) => format!("gh printed {u}, not a pull request on github.com/{repo}"),
                None => "gh didn't print the PR's URL".to_string(),
            }
        }
        Ok(o) => format!(
            "gh pr create failed: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        ),
        Err(e) => format!("couldn't run gh: {e}"),
    };
    // It may have opened the PR anyway.
    if let Some(u) = existing_pr(&dir, branch, repo).filter(|u| ours(u)) {
        return Ok(u);
    }
    if unpush(&dir, branch, &tip) {
        meta.pushed.clear();
        save(meta)?;
    }
    bail!("{why}")
}

/// Starts a builder for an approved `drovr_change`: a standalone clone of
/// drovr's `origin/main` on a new branch, with no remote, and the agent in
/// it. Signing is checked first, in the publish clone. If any step fails,
/// nothing is left behind and the proposal keeps its status.
pub fn start_builder(
    engine: &Engine,
    kc: &dyn Keychain,
    retro_dir: &Path,
    p: &Proposal,
) -> Result<Agent> {
    let cfg = &engine.cfg;
    let s = setup(cfg, kc);
    if !s.ok {
        bail!("self-improvement isn't set up: {}", s.missing.join("; "));
    }
    let title = p.change["code"]["title"].as_str().unwrap_or("").trim();
    let src = PathBuf::from(expand_tilde(cfg.self_improve.source_dir.trim()));
    let now = crate::store::now();
    let mut branch = branch_for(title, now)?;
    let (_, origin) = source_origin(cfg)?;
    git_in(&src, &["fetch", "origin", "main"])?;
    let base = git_in(
        &src,
        &["rev-parse", "--verify", "refs/remotes/origin/main^{commit}"],
    )?;
    {
        let _lock = PublishLock::take()?;
        probe_signing(&publish_clone(cfg, &origin)?)?;
    }
    let folder_of = |b: &str| {
        crate::config::home()
            .join("self-improve")
            .join("worktrees")
            .join(b.replace('/', "-"))
    };
    if branch_taken(&src, &branch) || folder_of(&branch).exists() {
        branch = suffixed(&branch, now);
    }
    let folder = folder_of(&branch);
    let meta = BuildMeta {
        retro_dir: retro_dir.display().to_string(),
        proposal: p.id.clone(),
        worktree: folder.display().to_string(),
        branch: branch.clone(),
        base: base.clone(),
        ..BuildMeta::default()
    };
    make_clone(cfg, &src, &folder, &branch, &base)
        .and_then(|_| spawn_builder(engine, &meta, p))
        .inspect_err(|_| {
            let _ = std::fs::remove_dir_all(&folder);
        })
}

fn branch_taken(src: &Path, branch: &str) -> bool {
    [
        format!("refs/heads/{branch}"),
        format!("refs/remotes/origin/{branch}"),
    ]
    .iter()
    .any(|r| git_in(src, &["rev-parse", "--verify", "--quiet", r]).is_ok())
}

/// The builder's folder: a repository of its own, its `.git` inside, with
/// `base` (the source's `origin/main`) checked out on `branch`, no remote,
/// your identity, and no signing. Fetched rather than cloned, so it holds
/// only main's history, and nothing is hardlinked to the source.
fn make_clone(cfg: &Config, src: &Path, folder: &Path, branch: &str, base: &str) -> Result<()> {
    std::fs::create_dir_all(folder)?;
    let src_s = src.display().to_string();
    git_in(folder, &["init", "-q"])?;
    git_in(
        folder,
        &[
            "fetch",
            "-q",
            "--no-tags",
            &src_s,
            "refs/remotes/origin/main",
        ],
    )?;
    if git_in(folder, &["rev-parse", "FETCH_HEAD"])? != base {
        bail!("origin/main moved while drovr was copying it; approve again");
    }
    git_in(folder, &["checkout", "-q", "-b", branch, base])?;
    for (k, v) in [
        ("user.name", author_name(src).as_str()),
        ("user.email", cfg.self_improve.git_email.trim()),
        ("commit.gpgsign", "false"),
    ] {
        git_in(folder, &["config", k, v])?;
    }
    Ok(())
}

fn spawn_builder(engine: &Engine, meta: &BuildMeta, p: &Proposal) -> Result<Agent> {
    let tail = meta
        .branch
        .split_once('/')
        .map_or(meta.branch.as_str(), |(_, t)| t);
    let name = builder_name(engine, tail)?;
    let started = (|| {
        std::fs::write(
            engine.agent_dir(&name).join(META_FILE),
            serde_json::to_string_pretty(meta)?,
        )?;
        let agent = engine.start_agent(NewAgent {
            name: name.clone(),
            role: "solo".into(),
            backend: "headless".into(),
            harness: "claude".into(),
            cwd: meta.worktree.clone(),
            task: task_text(p, &meta.branch),
            stage: STAGE.into(),
            model: engine.cfg.self_improve.model.clone(),
            effort: engine.cfg.self_improve.effort.clone(),
            ..NewAgent::default()
        })?;
        let result = format!("Started {} on {}", agent.name, meta.branch);
        set_state(engine, meta, "approved", &result)?;
        set_state(engine, meta, "building", "")?;
        Ok(agent)
    })();
    started.inspect_err(|_| {
        let _ = engine.remove(&name);
        let _ = std::fs::remove_dir_all(cache_dir(&name));
    })
}

fn task_text(p: &Proposal, branch: &str) -> String {
    let code = &p.change["code"];
    let title = code["title"].as_str().unwrap_or("").trim();
    let spec = code["spec"].as_str().unwrap_or("").trim();
    format!(
        "# {}\n\n{spec}\n\n## How to build it\n\nYou're on branch `{branch}`, in a clone of drovr's source with no remote.\n\n- Follow this repo's CLAUDE.md.\n- Write tests first. Run `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cd app && pnpm check` until they pass.\n- Commit your work with one-line Conventional Commit messages, no body and no trailers, such as `{title}`. Don't push: drovr signs, pushes and opens the PR.\n- Call `report_ready` with the PR's title (`{title}`) and its description. If it returns an error, fix what it says and call it again. Then call `report_done`.\n",
        p.title.trim()
    )
}

/// `path` with symlinks resolved as far as it exists. `..` is refused outright,
/// since lexical folding is wrong once a symlink is involved.
fn resolve(path: &Path) -> Option<PathBuf> {
    let mut cur = PathBuf::new();
    for c in path.components() {
        match c {
            Component::ParentDir => return None,
            Component::CurDir => {}
            other => cur.push(other),
        }
    }
    let mut rest = Vec::new();
    loop {
        match cur.canonicalize() {
            Ok(mut done) => {
                done.extend(rest.iter().rev());
                return Some(done);
            }
            Err(_) => {
                if cur.symlink_metadata().is_ok() {
                    return None;
                }
                rest.push(cur.file_name()?.to_owned());
                if !cur.pop() {
                    return None;
                }
            }
        }
    }
}

fn path_inside(path: &str, base: &Path, root: &Path) -> bool {
    if path.is_empty() {
        return false;
    }
    match (resolve(&base.join(path)), resolve(root)) {
        (Some(full), Some(root)) => full.starts_with(root),
        _ => false,
    }
}

/// Entries a builder may read but never write. A rewritten gitfile points git
/// at another repo; `.claude` and `.mcp.json` would give the builder its own
/// permissions, hooks or MCP servers.
const READ_ONLY_NAMES: &[&str] = &[".git", ".claude", ".mcp.json"];

/// Inside the worktree and not one of `READ_ONLY_NAMES` or anything under one,
/// at any depth and in any case.
fn path_writable(path: &str, base: &Path, root: &Path) -> bool {
    if !path_inside(path, base, root) {
        return false;
    }
    match (resolve(&base.join(path)), resolve(root)) {
        (Some(full), Some(root)) => full.strip_prefix(&root).is_ok_and(|rel| {
            !rel.components().any(|c| {
                READ_ONLY_NAMES
                    .iter()
                    .any(|n| c.as_os_str().eq_ignore_ascii_case(n))
            })
        }),
        _ => false,
    }
}

const CARGO_SUBS: &[&str] = &["build", "test", "check", "clippy", "fmt", "run"];
const PNPM_SCRIPTS: &[&str] = &["check", "build", "test", "cli"];
const PNPM_INSTALL_FLAGS: &[&str] = &["--frozen-lockfile", "--prefer-offline", "--offline"];
const PLAIN_CMDS: &[&str] = &[
    "ls", "cat", "head", "tail", "wc", "grep", "diff", "mkdir", "touch", "mv", "cp", "rm", "true",
];
const GIT_SUBS: &[&str] = &[
    "status",
    "diff",
    "log",
    "show",
    "add",
    "commit",
    "restore",
    "rev-parse",
];

fn charset_ok(cmd: &str) -> bool {
    if cmd.chars().any(|c| "\\$`{}*?[];|><()!\n\r".contains(c)) {
        return false;
    }
    let mut run = 0;
    for c in cmd.chars().chain(std::iter::once(' ')) {
        if c == '&' {
            run += 1;
        } else {
            if run != 0 && run != 2 {
                return false;
            }
            run = 0;
        }
    }
    true
}

#[derive(Default)]
struct Tok {
    text: String,
    quoted: bool,
}

/// Splits on `&&`. Quoted spans are literal parts of a token, and a token
/// with any is marked quoted. `None` for anything unbalanced or empty.
fn tokenize(cmd: &str) -> Option<Vec<Vec<Tok>>> {
    fn flush(tok: &mut Tok, in_tok: &mut bool, seg: &mut Vec<Tok>) {
        if *in_tok {
            seg.push(std::mem::take(tok));
            *in_tok = false;
        }
    }
    let mut segs = Vec::new();
    let mut seg = Vec::new();
    let mut tok = Tok::default();
    let mut in_tok = false;
    let mut chars = cmd.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' | '\'' => {
                in_tok = true;
                tok.quoted = true;
                loop {
                    match chars.next()? {
                        q if q == c => break,
                        other => tok.text.push(other),
                    }
                }
            }
            '&' => {
                chars.next();
                flush(&mut tok, &mut in_tok, &mut seg);
                if seg.is_empty() {
                    return None;
                }
                segs.push(std::mem::take(&mut seg));
            }
            c if c.is_whitespace() => flush(&mut tok, &mut in_tok, &mut seg),
            other => {
                tok.text.push(other);
                in_tok = true;
            }
        }
    }
    flush(&mut tok, &mut in_tok, &mut seg);
    if seg.is_empty() {
        return None;
    }
    segs.push(seg);
    Some(segs)
}

/// The value part of `--name=value`.
fn glued_value(arg: &str) -> Option<&str> {
    arg.strip_prefix("--")?.split_once('=').map(|(_, v)| v)
}

/// A short-flag bundle such as `-rf` or `-n5`: letters and digits only.
fn bundle_ok(arg: &str) -> bool {
    let Some(rest) = arg.strip_prefix('-') else {
        return true;
    };
    rest.starts_with('-')
        || rest.chars().count() <= 1
        || rest.chars().all(|c| c.is_ascii_alphanumeric())
}

fn text_ok(text: &str) -> bool {
    !text.starts_with('-') && !text.contains("://") && !text.contains('~')
}

fn name_ok(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(['-', '.', '/'])
        && !name.contains("..")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._/-".contains(c))
}

fn args_ok(cmd: &str, args: &[String], cwd: &Path, root: &Path) -> bool {
    let git = cmd == "git";
    let revs = git
        && args
            .first()
            .is_some_and(|s| ["log", "show", "diff"].contains(&s.as_str()));
    args.iter().all(|a| arg_ok(a, git, revs, cwd, root))
}

/// `@`, `@~N` or `@^N`: git's shorthand for HEAD.
fn at_rev(arg: &str) -> bool {
    arg == "@"
        || arg
            .strip_prefix("@~")
            .or_else(|| arg.strip_prefix("@^"))
            .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

/// `git commit -m <msg>`, `-am <msg>`, `--message <msg>` or `--message=<msg>`.
fn commit_ok(args: &[String]) -> bool {
    match args {
        [flag, msg] if matches!(flag.as_str(), "-m" | "-am" | "--message") => text_ok(msg),
        [one] => one.strip_prefix("--message=").is_some_and(text_ok),
        _ => false,
    }
}

/// `HEAD~1`, `main~3`: a `~` after a revision, followed only by digits.
fn rev_tilde(arg: &str) -> bool {
    let mut parts = arg.split('~');
    let first = parts.next().unwrap_or("");
    !first.is_empty() && parts.all(|p| p.chars().all(|c| c.is_ascii_digit()))
}

/// An `@file` argument is expanded by rustc and others into more arguments.
fn arg_ok(arg: &str, git: bool, revs: bool, cwd: &Path, root: &Path) -> bool {
    if arg.contains("://") || arg.contains(char::is_whitespace) || !bundle_ok(arg) {
        return false;
    }
    let at = |s: &str| s.starts_with('@');
    if (at(arg) || glued_value(arg).is_some_and(at)) && !(revs && at_rev(arg)) {
        return false;
    }
    if arg.contains('~') && !(git && rev_tilde(arg)) {
        return false;
    }
    let mut paths = Vec::new();
    if !arg.starts_with('-') || arg.contains('/') {
        paths.push(arg);
    }
    paths.extend(glued_value(arg));
    paths.into_iter().all(|p| {
        p == "/dev/null"
            || (!p.starts_with('~')
                && !p.split('/').any(|s| s == "..")
                && path_writable(p, cwd, root))
    })
}

fn package_ok(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))
}

/// A known subcommand. No `--config`, no `-Z`, and no `=` or quote anywhere
/// but `--package=<name>`: a TOML value isn't a path we can check.
fn cargo_ok(args: &[String], quoted: bool) -> bool {
    let Some((sub, rest)) = args.split_first() else {
        return false;
    };
    !quoted
        && CARGO_SUBS.contains(&sub.as_str())
        && rest.iter().all(|a| {
            if let Some(name) = a.strip_prefix("--package=") {
                return package_ok(name);
            }
            let short = a.starts_with('-') && !a.starts_with("--");
            !a.contains(['=', '\'', '"'])
                && !a.starts_with("--config")
                && !(a.len() > 2 && "--config".starts_with(a.as_str()))
                && !(short && a.contains('Z'))
        })
}

/// `pnpm install` with a few flags, or one of the app's own scripts, bare.
fn pnpm_ok(args: &[String], quoted: bool) -> bool {
    let script = |s: &String| PNPM_SCRIPTS.contains(&s.as_str());
    !quoted
        && match args {
            [sub, flags @ ..] if sub == "install" => flags
                .iter()
                .all(|f| PNPM_INSTALL_FLAGS.contains(&f.as_str())),
            [sub, s] if sub == "run" => script(s),
            [s] => script(s),
            _ => false,
        }
}

/// No `push` or `fetch`: the builder's clone has no remote, and drovr pushes.
fn git_ok(sub: &str, rest: &[String]) -> bool {
    match sub {
        "commit" => commit_ok(rest),
        "branch" => rest.is_empty() || rest == ["--show-current"],
        _ => GIT_SUBS.contains(&sub),
    }
}

fn segment_ok(tokens: &[Tok], cwd: &mut PathBuf, root: &Path) -> bool {
    let quoted = tokens.iter().any(|t| t.quoted);
    let tokens: Vec<String> = tokens.iter().map(|t| t.text.clone()).collect();
    let Some((cmd, args)) = tokens.split_first() else {
        return false;
    };
    let sub = args.first().map(String::as_str).unwrap_or("");
    let rest = args.get(1..).unwrap_or(&[]);
    let at_root = cwd.as_path() == root;
    match cmd.as_str() {
        "git" => {
            at_root
                && !args.iter().any(|a| {
                    a.starts_with("-C")
                        || a.starts_with("--git-dir")
                        || a.starts_with("--work-tree")
                })
                && git_ok(sub, rest)
                && (sub == "commit" || args_ok(cmd, args, cwd, root))
        }
        _ if !args_ok(cmd, args, cwd, root) => false,
        "cargo" => cargo_ok(args, quoted),
        "pnpm" => pnpm_ok(args, quoted),
        "cd" => match args {
            [dir] if !dir.starts_with(['-', '/', '~']) => {
                *cwd = cwd.join(dir);
                true
            }
            _ => false,
        },
        "rm" | "mv" | "cp" | "touch" => args
            .iter()
            .filter(|a| !a.starts_with('-'))
            .all(|a| resolve(&cwd.join(a)) != resolve(root)),
        c => PLAIN_CMDS.contains(&c),
    }
}

/// An allowlist: only known commands, joined by `&&`, with no shell syntax
/// and every path inside the worktree.
fn command_inside(cmd: &str, root: &Path) -> bool {
    if !charset_ok(cmd) {
        return false;
    }
    let Some(segments) = tokenize(cmd) else {
        return false;
    };
    let mut cwd = root.to_path_buf();
    segments.iter().all(|seg| segment_ok(seg, &mut cwd, root))
}

/// Whether a builder's tool call stays inside its worktree. When unsure, no.
pub fn inside_worktree(tool: &str, input: &Value, root: &Path) -> bool {
    match tool {
        "Read" => input
            .get("file_path")
            .and_then(Value::as_str)
            .is_some_and(|p| path_inside(p, root, root)),
        "Edit" | "Write" | "MultiEdit" => input
            .get("file_path")
            .and_then(Value::as_str)
            .is_some_and(|p| path_writable(p, root, root)),
        "Bash" => input
            .get("command")
            .and_then(Value::as_str)
            .is_some_and(|c| command_inside(c, root)),
        _ => false,
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    pub struct FakeKeychain(pub Option<String>);

    impl Keychain for FakeKeychain {
        fn get(&self) -> Result<String> {
            self.0.clone().ok_or_else(|| anyhow!("no key"))
        }
        fn set(&self, _key: &str) -> Result<()> {
            Ok(())
        }
        fn exists(&self) -> bool {
            self.0.is_some()
        }
    }

    thread_local! {
        static GLOBAL: Tmp = {
            let t = Tmp::new();
            std::fs::write(
                t.0.join("gitconfig"),
                "[user]\n\tname = drovr test\n\temail = test@example.com\n[commit]\n\tgpgsign = false\n[init]\n\tdefaultBranch = main\n",
            )
            .unwrap();
            t
        };
        static GH: std::cell::RefCell<PathBuf> =
            std::cell::RefCell::new(PathBuf::from("/nonexistent/drovr-test-gh"));
    }

    /// The global git config unit tests run git with, never yours: one per
    /// test thread, removed when the thread ends.
    pub fn git_global() -> PathBuf {
        GLOBAL.with(|t| t.0.join("gitconfig"))
    }

    /// Adds `key = value` to this thread's [`git_global`].
    pub fn global_config(key: &str, value: &str) {
        let out = Command::new("git")
            .args(["config", "--file"])
            .arg(git_global())
            .args(["--add", key, value])
            .output()
            .unwrap();
        assert!(out.status.success());
    }

    /// The `gh` drovr runs on this thread: a stand-in, never the real one.
    pub fn gh_program() -> PathBuf {
        GH.with(|g| g.borrow().clone())
    }

    pub fn set_gh(path: &Path) {
        GH.with(|g| *g.borrow_mut() = path.to_path_buf());
    }

    /// The GitHub URL test sources have as `origin`.
    pub const ORIGIN_URL: &str = "git@github.com:acme/drovr.git";

    pub fn run_git(dir: &Path, args: &[&str]) -> String {
        let out = git(dir).args(args).output().unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    pub struct Tmp(pub PathBuf);

    impl Tmp {
        pub fn new() -> Tmp {
            static N: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "drovr-self-improve-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Tmp(dir.canonicalize().unwrap())
        }

        pub fn repo() -> Tmp {
            let t = Tmp::new();
            run_git(&t.0, &["init", "-q"]);
            t
        }

        /// A checkout with one commit, whose `origin` is `ORIGIN_URL`, which
        /// this thread's git reads as a local bare repo.
        pub fn with_origin() -> (Tmp, Tmp) {
            let origin = Tmp::new();
            run_git(&origin.0, &["init", "-q", "--bare"]);
            global_config(&format!("url.{}.insteadOf", origin.s()), ORIGIN_URL);
            let src = Tmp::repo();
            run_git(&src.0, &["commit", "-q", "--allow-empty", "-m", "init"]);
            run_git(&src.0, &["remote", "add", "origin", ORIGIN_URL]);
            run_git(&src.0, &["push", "-q", "origin", "HEAD:main"]);
            (src, origin)
        }

        pub fn s(&self) -> String {
            self.0.to_string_lossy().into_owned()
        }
    }

    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A throwaway SSH signing key, or None (with a note) without ssh-keygen.
    pub fn ssh_key(dir: &Path) -> Option<String> {
        let key = dir.join("id_ed25519");
        let made = Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-f"])
            .arg(&key)
            .output()
            .is_ok_and(|o| o.status.success());
        if !made {
            println!("note: ssh-keygen isn't available, so the signing rows are skipped");
            return None;
        }
        Some(key.display().to_string())
    }

    pub fn code_proposal(id: &str, title: &str) -> crate::retro::Proposal {
        crate::retro::Proposal {
            id: id.into(),
            kind: "drovr_change".into(),
            title: title.into(),
            why: "w".into(),
            evidence: vec!["e".into()],
            change: serde_json::json!({ "code": { "title": title, "spec": "Do the thing." } }),
            status: "pending".into(),
            ..Default::default()
        }
    }

    /// A retro's folder on SRE-1 under the plans in `cfg`, holding `list`.
    pub fn retro_with(cfg: &Config, list: &[crate::retro::Proposal]) -> PathBuf {
        let dir = cfg.reports.path().join("retros").join("20261130-0300");
        std::fs::create_dir_all(&dir).unwrap();
        let meta = crate::retro::Retro {
            tickets: vec!["SRE-1".into()],
            ..Default::default()
        };
        std::fs::write(
            dir.join("retro.json"),
            serde_json::to_string(&meta).unwrap(),
        )
        .unwrap();
        std::fs::write(
            dir.join("proposals.json"),
            serde_json::to_string(list).unwrap(),
        )
        .unwrap();
        crate::ledger::append(cfg, "", "SRE-1", &serde_json::json!({ "kind": "status" })).unwrap();
        dir
    }

    /// The statuses written to a retro's `decisions.jsonl`, in order.
    pub fn states(dir: &Path) -> Vec<String> {
        std::fs::read_to_string(dir.join("decisions.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|l| {
                let v: Value = serde_json::from_str(l).unwrap();
                v["status"].as_str().unwrap().to_string()
            })
            .collect()
    }

    /// Everything the builder needs, with a throwaway key and config folder.
    pub fn builder_config(src: &Tmp, scratch: &Tmp) -> Option<Config> {
        let mut cfg = Config::default();
        cfg.defaults.auto_wake = false;
        cfg.workflow.enabled = true;
        cfg.reports.dir = scratch.0.join("plans").display().to_string();
        cfg.self_improve.source_dir = src.s();
        cfg.self_improve.git_email = "me@example.com".into();
        cfg.self_improve.signing_key = ssh_key(&scratch.0)?;
        cfg.self_improve.claude_config_dir = scratch.0.join("claude").display().to_string();
        Some(cfg)
    }

    /// The `system`/`init` line Claude Code's stream-json starts with,
    /// with `source` as its `apiKeySource`.
    pub fn init_line(source: &str) -> String {
        let mut v: Value = serde_json::from_str(INIT_LINE).unwrap();
        v["apiKeySource"] = json!(source);
        v.to_string()
    }

    /// The shape of `claude -p --output-format stream-json --verbose`'s first
    /// line, as the Agent SDK's `SDKSystemMessage` types it.
    pub const INIT_LINE: &str = r#"{"type":"system","subtype":"init","cwd":"/w","session_id":"5f0c6f4e-1b1a-4c55-9a3e-6f1d2c0b9e11","tools":["Task","Bash","Glob","Grep","Read","Edit","Write","mcp__drovr__ask_human","mcp__drovr__set_status","mcp__drovr__report_ready","mcp__drovr__report_done"],"mcp_servers":[{"name":"drovr","status":"connected"}],"model":"claude-sonnet-4-5-20250929","permissionMode":"default","slash_commands":["compact","context","cost","init","review"],"apiKeySource":"apiKeyHelper","claude_code_version":"2.0.14","output_style":"default","agents":["general-purpose"],"uuid":"0b7d2e8a-3c1f-4f6e-8a9d-2e4b6c8d0f13"}"#;

    /// A builder of proposal `p1` that is `building`, in a retro on SRE-1,
    /// with drovr's source at a repo whose origin is `acme/drovr` on GitHub.
    pub struct Build {
        pub engine: Engine,
        pub agent: crate::store::Agent,
        pub meta: BuildMeta,
        pub retro: PathBuf,
        pub scratch: Tmp,
        _src: Tmp,
    }

    impl Build {
        pub fn new(case: &str) -> Build {
            let scratch = Tmp::new();
            let src = Tmp::repo();
            run_git(&src.0, &["remote", "add", "origin", ORIGIN_URL]);
            let mut cfg = Config::default();
            cfg.defaults.auto_wake = false;
            cfg.workflow.enabled = true;
            cfg.reports.dir = scratch.0.join("plans").display().to_string();
            cfg.self_improve.source_dir = src.s();
            let retro = retro_with(&cfg, &[code_proposal("p1", "feat: x")]);
            crate::retro::append_decision(&retro, "p1", "building", "").unwrap();
            let engine = Engine::with(
                crate::store::Store::open(&scratch.0.join("t.db")).unwrap(),
                cfg,
                "drovr".into(),
            );
            let worktree = scratch.0.join("wt");
            std::fs::create_dir_all(&worktree).unwrap();
            let agent = crate::store::Agent {
                name: format!("self-{case}"),
                role: "solo".into(),
                stage: STAGE.into(),
                cwd: worktree.display().to_string(),
                ..Default::default()
            };
            engine.store.add_agent(&agent).unwrap();
            engine
                .store
                .add_agent(&crate::store::Agent {
                    name: format!("api-{case}"),
                    role: "solo".into(),
                    cwd: worktree.display().to_string(),
                    ..Default::default()
                })
                .unwrap();
            let meta = BuildMeta {
                retro_dir: retro.display().to_string(),
                proposal: "p1".into(),
                worktree: worktree.display().to_string(),
                branch: "feat/x".into(),
                ..BuildMeta::default()
            };
            std::fs::write(
                engine.agent_dir(&agent.name).join(META_FILE),
                serde_json::to_string(&meta).unwrap(),
            )
            .unwrap();
            std::fs::create_dir_all(cache_dir(&agent.name).join("target")).unwrap();
            Build {
                engine,
                agent,
                meta,
                retro,
                scratch,
                _src: src,
            }
        }

        /// The proposal's status and result, from its last decision.
        pub fn last(&self) -> (String, String) {
            let text = std::fs::read_to_string(self.retro.join("decisions.jsonl")).unwrap();
            let v: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
            (
                v["status"].as_str().unwrap().into(),
                v["result"].as_str().unwrap().into(),
            )
        }
    }

    impl Drop for Build {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(cache_dir(&self.agent.name));
            let _ = std::fs::remove_dir_all(self.engine.agent_dir(&self.agent.name));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;
    use crate::store::Store;

    fn configured(source_dir: &str) -> Config {
        let mut cfg = Config::default();
        cfg.self_improve.source_dir = source_dir.into();
        cfg.self_improve.git_email = "me@example.com".into();
        cfg.self_improve.signing_key = "~/.ssh/id_ed25519.pub".into();
        cfg
    }

    #[test]
    fn setup_names_whats_missing() {
        let good_dir = Tmp::repo();
        let good = good_dir.s();
        let plain_dir = Tmp::new();
        let mut no_email = configured(&good);
        no_email.self_improve.git_email.clear();
        let mut no_signing_key = configured(&good);
        no_signing_key.self_improve.signing_key.clear();
        let mut bad_format = configured(&good);
        bad_format.self_improve.signing_format = "x".into();
        let with_key = |format: &str, k: &str| {
            let mut c = configured(&good);
            c.self_improve.signing_format = format.into();
            c.self_improve.signing_key = k.into();
            c
        };
        let key = || FakeKeychain(Some("sk-test".into()));

        let cases: Vec<(&str, Config, FakeKeychain, Option<&str>)> = vec![
            ("all set", configured(&good), key(), None),
            (
                "no key",
                configured(&good),
                FakeKeychain(None),
                Some("personal key"),
            ),
            (
                "not a repo",
                configured("/definitely/not/here"),
                key(),
                Some("not a git repo"),
            ),
            (
                "dir exists but isn't a repo",
                configured(&plain_dir.s()),
                key(),
                Some("not a git repo"),
            ),
            (
                "empty source_dir",
                configured(""),
                key(),
                Some("not a git repo"),
            ),
            ("empty email", no_email, key(), Some("git_email")),
            (
                "empty signing key",
                no_signing_key,
                key(),
                Some("signing_key"),
            ),
            ("bad format", bad_format, key(), Some("signing_format")),
            (
                "ssh with a GPG key id",
                with_key("ssh", "9F1CF51B33963321"),
                key(),
                Some("signing_format = \"openpgp\""),
            ),
            (
                "ssh with a literal key",
                with_key("ssh", "key::ssh-ed25519 AAAAC3Nz"),
                key(),
                None,
            ),
            (
                "openpgp with a key id",
                with_key("openpgp", "9F1CF51B33963321"),
                key(),
                None,
            ),
            (
                "openpgp with an SSH key path",
                with_key("openpgp", "~/.ssh/id_ed25519.pub"),
                key(),
                Some("signing_format = \"ssh\""),
            ),
            (
                "openpgp with a literal SSH key",
                with_key("openpgp", "key::ssh-ed25519 AAAAC3Nz"),
                key(),
                Some("signing_format = \"ssh\""),
            ),
        ];
        for (name, cfg, kc, want) in cases {
            let s = setup(&cfg, &kc);
            assert_eq!(s.has_key, kc.exists(), "{name}");
            match want {
                None => assert!(s.ok && s.missing.is_empty(), "{name}: {:?}", s.missing),
                Some(w) => {
                    assert!(!s.ok, "{name}");
                    assert_eq!(s.missing.len(), 1, "{name}: {:?}", s.missing);
                    assert!(s.missing[0].contains(w), "{name}: {:?}", s.missing);
                }
            }
        }
    }

    #[test]
    fn setup_lists_everything_missing() {
        let mut cfg = Config::default();
        cfg.self_improve.signing_format = "x".into();
        let s = setup(&cfg, &FakeKeychain(None));
        assert!(!s.ok);
        assert!(!s.has_key);
        assert_eq!(s.missing.len(), 5, "{:?}", s.missing);
    }

    #[test]
    fn keychain_set_keeps_the_key_off_the_command_line() {
        let key = "sk-ant-api03-abc_DEF-123";
        let c = set_command();
        assert_eq!(c.get_program(), "security");
        let args: Vec<_> = c.get_args().collect();
        assert_eq!(args, ["-i"]);
        assert!(!args.iter().any(|a| a.to_string_lossy().contains(key)));
        assert_eq!(
            set_line(key).unwrap(),
            format!("add-generic-password -U -s drovr-self-improve -a drovr -w \"{key}\"\n")
        );
    }

    #[test]
    fn keychain_set_refuses_keys_it_cannot_quote() {
        for bad in ["", "sk\"x", "sk\\x", "sk\nx", "sk\rx"] {
            assert!(set_line(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn keychain_set_confirms_what_it_saved() {
        let key = "sk-ant-api03-abc";
        let cases = [
            ("read back the same", Some(key), true),
            ("read back something else", Some("sk-ant-api03-old"), false),
            ("nothing to read back", None, false),
        ];
        for (name, stored, ok) in cases {
            let res = confirm_saved(&FakeKeychain(stored.map(String::from)), key);
            assert_eq!(res.is_ok(), ok, "{name}");
            if let Err(e) = res {
                assert_eq!(e.to_string(), SAVE_FAILED, "{name}");
                assert!(!e.to_string().contains("sk-ant"), "{name}");
            }
        }
    }

    #[test]
    fn keychain_finds_the_item_set_writes() {
        let args = |c: &Command| -> Vec<String> {
            c.get_args()
                .map(|a| a.to_string_lossy().into_owned())
                .collect()
        };
        let item = [
            "find-generic-password",
            "-s",
            "drovr-self-improve",
            "-a",
            "drovr",
        ];
        assert_eq!(args(&find_command(false)), item);
        assert_eq!(args(&find_command(true)), [&item[..], &["-w"]].concat());
    }

    #[test]
    fn branch_for_titles() {
        let cases = [
            ("feat: Add skill links!", Some("feat/add-skill-links")),
            ("fix(retro): drop dupes", Some("fix/drop-dupes")),
            ("docs: x", Some("docs/x")),
            ("feat!: Break it", Some("feat/break-it")),
            ("nonsense", None),
            ("feat: !!!", None),
            ("wibble: thing", None),
        ];
        for (title, want) in cases {
            let got = branch_for(title, 0.0);
            match want {
                Some(w) => assert_eq!(got.unwrap(), w, "{title}"),
                None => assert!(got.is_err(), "{title}"),
            }
        }
    }

    #[test]
    fn branch_slug_is_capped() {
        let b = branch_for(&format!("feat: {}", "word ".repeat(30)), 0.0).unwrap();
        let slug = b.strip_prefix("feat/").unwrap();
        assert!(slug.len() <= 40, "{slug}");
        assert!(!slug.ends_with('-'));
    }

    #[test]
    fn existing_branch_gets_a_timestamp() {
        assert_eq!(suffixed("feat/x", 1700000000.9), "feat/x-1700000000");
    }

    #[test]
    fn inside_worktree_cases() {
        let root = Path::new("/w");
        let bash = |c: &str| ("Bash", json!({ "command": c }));
        let file = |t: &'static str, p: &str| (t, json!({ "file_path": p }));
        let cases = vec![
            (file("Edit", "/w/a.rs"), true),
            (file("Edit", "/etc/x"), false),
            (file("Write", "/w/../etc/x"), false),
            (file("MultiEdit", "/w/a/../b.rs"), false),
            (file("Edit", ""), false),
            (file("Edit", "/wx/a.rs"), false),
            (file("Edit", "a.rs"), true),
            (file("Edit", "../a.rs"), false),
            (file("Read", "/w/x"), true),
            (("Edit", json!({})), false),
            (bash("cargo test"), true),
            (bash("cd .. && ls"), false),
            (bash("cat ~/.ssh/id"), false),
            (bash("rm -rf /tmp/x"), false),
            (bash("git -C /w status"), false),
            (bash("git -C /w2 status"), false),
            (bash("cd && cat .ssh/id_ed25519"), false),
            (bash("cd; rm -rf Documents"), false),
            (bash("cd - && ls"), false),
            (bash("git -C/etc status"), false),
            (bash("git -C.. status"), false),
            (bash("cat \\/etc/passwd"), false),
            (bash("cat \\.\\./x"), false),
            (bash("ln -s \\/ up"), false),
            (bash("cd .\"\"."), false),
            (bash("cat {/,}etc/passwd"), false),
            (bash("cat $'\\057etc\\057passwd'"), false),
            (bash("curl file:///etc/passwd"), false),
            (bash("gh repo delete me/x --yes"), false),
            (bash("gh pr create -R other/repo --fill"), false),
            (bash("gh pr create --repo=other/repo --fill"), false),
            (bash("git push --force origin main"), false),
            (bash("git push origin +main"), false),
            (bash("git push origin main:other"), false),
            (bash("git push origin"), false),
            (bash("find . -exec rm {} +"), false),
            (bash("find . -delete"), false),
            (bash("rg --hostname-bin whoami foo"), false),
            (bash("rg foo"), false),
            (bash("find . -name x"), false),
            (bash("cargo test && && ls"), false),
            (bash("cargo test &"), false),
            (bash("git commit -m \"unbalanced"), false),
            (bash("git show ~/x"), false),
            (bash("sh -c ls"), false),
            (bash("pnpm exec sh -c \"cat /etc/passwd\""), false),
            (bash("pnpm exec ls"), false),
            (
                bash("git fetch --upload-pack=\"rm -rf /Users/x/Documents\" ."),
                false,
            ),
            (bash("git fetch --upload-pack \"touch /tmp/pwn\" ."), false),
            (bash("git commit -aF/etc/passwd"), false),
            (bash("grep -rf/etc/passwd ."), false),
            (bash("rg -if/etc/passwd ."), false),
            (bash("grep -r -e \"a b\" ."), false),
            (bash("git commit -F -m --file=/etc/passwd"), false),
            (bash("git commit -Fm --file=/etc/passwd"), false),
            (bash("git commit -cm --file=/etc/passwd"), false),
            (bash("git commit -Sm --file=/etc/passwd"), false),
            (bash("git commit -tm --file=/etc/passwd"), false),
            (
                bash("gh pr create --title --body --body-file=/etc/passwd"),
                false,
            ),
            (bash("gh pr create --title --body -F/etc/passwd"), false),
            (bash("git commit -Fm x"), false),
            (bash("git commit -m -F"), false),
            (bash("git commit --amend -m x"), false),
            (bash("git commit -a -m"), false),
            (bash("gh pr create --title \"a b\" --body-file x"), false),
            (bash("gh pr create --title a --title b"), false),
            (bash("gh pr create -t a"), false),
            (bash("gh pr view 1 --repo o/r"), false),
            (bash("gh pr view 1 2"), false),
            (bash("gh pr list"), false),
            (bash("git push origin @"), false),
            (bash("git push origin heads/main"), false),
            (bash("git push -u origin heads/master"), false),
            (bash("git push origin refs/heads/main"), false),
            (bash("git push origin feat/../main"), false),
            (bash("git push origin feat/X"), false),
            (bash("git checkout main"), false),
            (bash("git branch -m x"), false),
            (bash("git switch main"), false),
            (bash("git commit -m\"feat: a b\""), false),
            (bash("git commit -m \"feat: add x\""), true),
            (bash("git commit -am \"fix: y\""), true),
            (bash("git commit --message=\"fix: y\""), true),
            (bash("git commit --message \"fix: y\""), true),
            // drovr pushes and opens the PR: these go to the Inbox now.
            (bash("git push origin fix/a-b"), false),
            (
                bash("gh pr create --title \"feat: x\" --body \"y\" --base main"),
                false,
            ),
            (bash("gh pr create --fill --draft --head feat/x"), false),
            (bash("gh pr view 12 --json url"), false),
            (bash("gh pr view"), false),
            (bash("git branch --show-current"), true),
            (bash("git branch"), true),
            (bash("git restore a.rs"), true),
            (bash("git push origin main"), false),
            (bash("git push -u origin HEAD"), false),
            (bash("git fetch --all"), false),
            (bash("git fetch origin main --upload-pack=x"), false),
            (bash("git fetch origin"), false),
            (bash("git fetch origin feat/x"), false),
            (bash("gh pr create --title=\"a b\" --body \"c d\""), false),
            (bash("git log -1"), true),
            (bash("cargo test --workspace"), true),
            (bash("cd app && pnpm check"), true),
            (bash("git commit -m \"feat: add x\""), true),
            (bash("git push -u origin feat/x"), false),
            (bash("git log HEAD~1"), true),
            (bash("ls /dev/null"), true),
            (bash("gh pr create --fill"), false),
            (bash("cat --file=/etc/passwd"), false),
            (bash("cat \"/etc/passwd\""), false),
            (bash("ls /w/src; cat /etc/passwd"), false),
            (bash("echo $(cat /etc/passwd)"), false),
            (bash("echo `id`"), false),
            (bash("cat ${HOME}/x"), false),
            (bash("cat $HOME/x"), false),
            (bash("cargo test 2>/dev/null"), false),
            (
                bash("cargo build --config \"build.target-dir='/tmp/pwn'\""),
                false,
            ),
            (
                bash("cargo build --config 'build.target-dir=\"/tmp/pwn\"'"),
                false,
            ),
            (bash("cargo run --config \"env.HOME='/Users'\""), false),
            (
                bash("cargo test --config \"target.aarch64-apple-darwin.runner='osascript'\""),
                false,
            ),
            (
                bash("cargo build --config \"build.rustc-wrapper='/usr/bin/env'\""),
                false,
            ),
            (
                bash("cargo build --config \"build.target-dir='..'\""),
                false,
            ),
            (bash("cargo build --config pwn.toml"), false),
            (bash("cargo build --config=pwn.toml"), false),
            (bash("cargo build --conf pwn.toml"), false),
            (bash("cargo --config pwn.toml build"), false),
            (bash("cargo test -Zbuild-std"), false),
            (bash("cargo test -Z build-std"), false),
            (bash("cargo test -vZbuild-std"), false),
            (bash("cargo +nightly test"), false),
            (bash("cargo install ripgrep"), false),
            (bash("cargo test --color=always"), false),
            (bash("cargo test -p \"drovr-core\""), false),
            (bash("cargo test --package=drovr=x"), false),
            (bash("cargo test --target-dir /tmp/t"), false),
            (bash("cargo test --manifest-path .git/Cargo.toml"), false),
            (bash("cargo test --package=drovr-core"), true),
            (bash("cargo test -p drovr-core -- self_improve"), true),
            (
                bash("cargo clippy --workspace --all-targets -- -D warnings"),
                true,
            ),
            (bash("cargo fmt --all"), true),
            (bash("cargo fmt --all -- --check"), true),
            (bash("pnpm add left-pad"), false),
            (bash("pnpm install -g x"), false),
            (bash("pnpm install --global x"), false),
            (bash("pnpm install left-pad"), false),
            (bash("pnpm install --config.x=y"), false),
            (bash("pnpm check --dir /tmp"), false),
            (bash("pnpm build --script-shell python3"), false),
            (bash("pnpm \"check\""), false),
            (bash("pnpm run tauri:build:signed"), false),
            (bash("pnpm tauri build"), false),
            (bash("pnpm dlx x"), false),
            (bash("cd app && pnpm install"), true),
            (bash("cd app && pnpm install --frozen-lockfile"), true),
            (bash("cd app && pnpm build"), true),
            (bash("cd app && pnpm run check"), true),
            (bash("cp a .git/config"), false),
            (bash("rm .git"), false),
            (bash("mv y .git"), false),
            (bash("touch .git/hooks/x"), false),
            (bash("cat .git"), false),
            (bash("mkdir .GIT"), false),
            (bash("touch sub/.git"), false),
            (bash("cp a ./.git"), false),
            (bash("cd .git && touch config"), false),
            (bash("rm -rf ."), false),
            (bash("rm -rf ./"), false),
            (bash("rm -r -- ."), false),
            (bash("rm -rf src"), true),
            (bash("cargo clippy -- @/etc/passwd"), false),
            (bash("cargo test -- @x"), false),
            (bash("cargo build @args"), false),
            (bash("pnpm build @x"), false),
            (bash("cat @x"), false),
            (bash("grep -r --file=@x ."), false),
            (bash("git status @"), false),
            (bash("git log @x"), false),
            (bash("git log @~"), false),
            (bash("git log @{1}"), false),
            (bash("git add @"), false),
            (bash("git log @~1"), true),
            (bash("git show @^2"), true),
            (bash("git diff @"), true),
            (bash("mv . x"), false),
            (bash("mv ./ x"), false),
            (bash("cp -r . x"), false),
            (bash("touch ."), false),
            (bash("cd app && rm -rf .."), false),
            (bash("mv a b"), true),
            (bash("cp a b"), true),
            (bash("touch a"), true),
            (bash("git diff --output=.git/config"), false),
            (bash("git log --output=sub/.git"), false),
            (bash("git add .git"), false),
            (bash("git -c core.fsmonitor=x status"), false),
            (bash("GIT_DIR=.git git status"), false),
            (bash("RUSTC_WRAPPER=x cargo build"), false),
            (bash("cd app && git status"), false),
            (bash("cd app && gh pr view"), false),
            (bash("cd app && cd .. && git status"), false),
            (file("Edit", "/w/.git"), false),
            (file("Edit", "/w/.git/config"), false),
            (file("Write", "/w/.git"), false),
            (file("MultiEdit", "/w/.git/hooks/pre-commit"), false),
            (file("Write", "/w/sub/.git"), false),
            (file("Write", "/w/.Git/config"), false),
            (file("Write", ".git"), false),
            (file("Write", "/w/.claude/settings.json"), false),
            (file("Edit", "/w/.claude/settings.local.json"), false),
            (file("Write", "/w/.CLAUDE/x"), false),
            (file("Write", "/w/sub/.claude/x"), false),
            (file("Write", "/w/.mcp.json"), false),
            (file("Edit", "/w/sub/.MCP.json"), false),
            (bash("cp a .claude/settings.json"), false),
            (bash("mv a .mcp.json"), false),
            (bash("mkdir .claude"), false),
            (file("Read", "/w/.claude/settings.json"), true),
            (file("Write", "/w/claude.md"), true),
            (file("Write", "/w/.gitignore"), true),
            (file("Write", "/w/sub/.github/x.yml"), true),
            (file("Read", "/w/.git"), true),
            (file("Read", "/w/.git/config"), true),
            (
                ("NotebookEdit", json!({ "notebook_path": "/w/.git" })),
                false,
            ),
            (
                ("NotebookEdit", json!({ "notebook_path": "/w/a.ipynb" })),
                false,
            ),
            (("Bash", json!({})), false),
            (("WebFetch", json!({ "url": "https://x" })), false),
            (("Glob", json!({})), false),
        ];
        for ((tool, input), want) in cases {
            assert_eq!(inside_worktree(tool, &input, root), want, "{tool} {input}");
        }
    }

    #[test]
    fn symlinks_out_of_the_worktree_are_outside() {
        let root = Tmp::new();
        let other = Tmp::new();
        std::os::unix::fs::symlink(&other.0, root.0.join("link")).unwrap();
        std::os::unix::fs::symlink(root.0.join("nowhere"), root.0.join("dangling")).unwrap();
        std::os::unix::fs::symlink(other.0.join("nowhere"), root.0.join("dangling-out")).unwrap();
        std::fs::create_dir(root.0.join("real")).unwrap();
        let edit = |p: String| json!({ "file_path": p });
        let bash = |c: &str| json!({ "command": c });

        let through = edit(format!("{}/link/x", root.s()));
        assert!(!inside_worktree("Edit", &through, &root.0));
        let dangling = edit(format!("{}/dangling-out", root.s()));
        assert!(!inside_worktree("Write", &dangling, &root.0));
        let real = edit(format!("{}/real/x", root.s()));
        assert!(inside_worktree("Edit", &real, &root.0));
        assert!(!inside_worktree("Bash", &bash("cat link/x"), &root.0));
        assert!(!inside_worktree("Bash", &bash("cd link"), &root.0));
        assert!(inside_worktree("Bash", &bash("cd real && ls"), &root.0));
    }

    #[test]
    fn the_gitfile_is_read_only() {
        let root = Tmp::new();
        std::fs::write(root.0.join(".git"), "gitdir: /elsewhere\n").unwrap();
        std::os::unix::fs::symlink(root.0.join(".git"), root.0.join("g")).unwrap();
        let file = |p: &str| json!({ "file_path": format!("{}/{p}", root.s()) });
        let bash = |c: &str| json!({ "command": c });

        for tool in ["Edit", "Write", "MultiEdit"] {
            for p in [".git", ".git/config", ".GIT", "g", "./.git"] {
                assert!(!inside_worktree(tool, &file(p), &root.0), "{tool} {p}");
            }
        }
        assert!(inside_worktree("Read", &file(".git"), &root.0));
        assert!(inside_worktree("Edit", &file("a.rs"), &root.0));
        for c in ["rm .git", "cp a g", "mv y .Git", "rm -rf ."] {
            assert!(!inside_worktree("Bash", &bash(c), &root.0), "{c}");
        }
    }

    /// Whether any file under `dir` has another hard link.
    fn hardlinked(dir: &Path) -> bool {
        use std::os::unix::fs::MetadataExt;
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| {
                let p = e.path();
                match p.symlink_metadata() {
                    Ok(m) if m.is_dir() => hardlinked(&p),
                    Ok(m) => m.nlink() > 1,
                    Err(_) => false,
                }
            })
    }

    #[test]
    fn start_builder_makes_a_standalone_clone() {
        let (src, origin) = Tmp::with_origin();
        let scratch = Tmp::new();
        let Some(mut cfg) = builder_config(&src, &scratch) else {
            return;
        };
        // An agent's usual worktree isn't made for a builder.
        cfg.defaults.worktrees = true;
        let global = std::fs::read_to_string(git_global()).unwrap();
        let p = code_proposal("p1", "feat: worktree setup");
        let rdir = retro_with(&cfg, std::slice::from_ref(&p));
        let db = scratch.0.join("t.db");
        let kc = FakeKeychain(Some("sk-ant-test".into()));
        let wt = crate::config::home().join("self-improve/worktrees/feat-worktree-setup");

        let mut bogus = cfg.clone();
        bogus.self_improve.signing_key = scratch.0.join("nope").display().to_string();
        let cant_sign = Engine::with(Store::open(&db).unwrap(), bogus, "drovr".into());
        let err = start_builder(&cant_sign, &kc, &rdir, &p)
            .unwrap_err()
            .to_string();
        assert!(err.contains("the signing key can't sign"), "{err}");
        assert!(!wt.exists());
        assert_eq!(
            run_git(&src.0, &["branch", "--list", "feat/worktree-setup"]),
            ""
        );
        assert!(states(&rdir).is_empty());

        // The run can't start without the key: the agent and worktree go too.
        let no_key = Engine::with(Store::open(&db).unwrap(), cfg.clone(), "drovr".into());
        assert!(start_builder(&no_key, &kc, &rdir, &p).is_err());
        assert!(!wt.exists());
        assert!(no_key.store.agents(None).unwrap().is_empty());
        assert!(!no_key
            .agent_dir("self-worktree-setup")
            .join(META_FILE)
            .exists());
        assert_eq!(
            run_git(&src.0, &["branch", "--list", "feat/worktree-setup"]),
            ""
        );
        assert!(states(&rdir).is_empty());

        let engine = Engine::with(Store::open(&db).unwrap(), cfg.clone(), "drovr".into())
            .with_keychain(std::sync::Arc::new(FakeKeychain(Some(
                "sk-ant-test".into(),
            ))));
        // origin/main moves on after your checkout's main: the branch starts
        // from origin/main, not from your checkout.
        let ahead = Tmp::new();
        run_git(&ahead.0, &["clone", "-q", &origin.s(), "."]);
        run_git(&ahead.0, &["commit", "-q", "--allow-empty", "-m", "later"]);
        run_git(&ahead.0, &["push", "-q", "origin", "HEAD:main"]);
        let origin_main = run_git(&origin.0, &["rev-parse", "main"]);
        run_git(
            &src.0,
            &["commit", "-q", "--allow-empty", "-m", "local only"],
        );

        let agent = start_builder(&engine, &kc, &rdir, &p).unwrap();
        assert_eq!(agent.name, "self-worktree-setup");
        assert_eq!(agent.stage, STAGE);
        assert_eq!(agent.backend, "headless");
        assert_eq!(agent.cwd, wt.display().to_string());
        assert!(wt.join(".git").is_dir(), "the clone's .git is its own");
        assert!(!hardlinked(&wt.join(".git")), "an object is hardlinked");
        let in_wt = |args: &[&str]| run_git(&wt, args);
        assert_eq!(in_wt(&["remote"]), "", "the clone has no remote");
        assert_eq!(in_wt(&["branch", "--show-current"]), "feat/worktree-setup");
        assert_eq!(in_wt(&["rev-parse", "HEAD"]), origin_main);
        assert_eq!(in_wt(&["rev-parse", "--git-dir"]), ".git");
        assert_eq!(in_wt(&["config", "user.email"]), "me@example.com");
        assert_eq!(in_wt(&["config", "user.name"]), "drovr test");
        assert_eq!(in_wt(&["config", "commit.gpgsign"]), "false");
        assert!(git_in(&wt, &["config", "--local", "user.signingkey"]).is_err());
        // Signing is drovr's, in its publish clone (shared by tests, so
        // only its remote is checked here).
        assert_eq!(
            run_git(&publish_dir(), &["config", "remote.origin.url"]),
            ORIGIN_URL
        );
        assert_eq!(
            run_git(&src.0, &["config", "user.email"]),
            "test@example.com"
        );
        assert_eq!(std::fs::read_to_string(git_global()).unwrap(), global);
        assert!(agent.task.contains("Do the thing."), "{}", agent.task);
        assert!(agent.task.contains("report_ready"), "{}", agent.task);
        assert!(agent.task.contains("Don't push"), "{}", agent.task);

        let meta: BuildMeta = serde_json::from_str(
            &std::fs::read_to_string(engine.agent_dir(&agent.name).join("self_improve.json"))
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            (
                meta.proposal.as_str(),
                meta.branch.as_str(),
                meta.pr.as_str()
            ),
            ("p1", "feat/worktree-setup", "")
        );
        assert_eq!(meta.worktree, wt.display().to_string());
        assert_eq!(meta.base, origin_main);
        assert_eq!(meta.retro_dir, rdir.display().to_string());
        assert_eq!(states(&rdir), ["approved", "building"]);
        let kinds: Vec<String> = crate::ledger::timeline(&cfg, "SRE-1")
            .iter()
            .map(|e| e["kind"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(kinds, ["status", "proposal_approved", "proposal_building"]);
        let _ = std::fs::remove_dir_all(&wt);
        let _ = std::fs::remove_dir_all(engine.agent_dir(&agent.name));
        let _ = std::fs::remove_dir_all(cache_dir(&agent.name));
    }

    #[test]
    fn builder_names_are_unique() {
        let scratch = Tmp::new();
        let engine = Engine::with(
            Store::open(&scratch.0.join("t.db")).unwrap(),
            Config::default(),
            "drovr".into(),
        );
        for name in ["self-x", "self-x-2"] {
            engine
                .store
                .add_agent(&crate::store::Agent {
                    name: name.into(),
                    ..Default::default()
                })
                .unwrap();
        }
        let long = "a".repeat(40);
        let cases = [("y", "self-y"), ("x", "self-x-3"), (long.as_str(), "")];
        for (tail, want) in cases {
            let got = builder_name(&engine, tail).unwrap();
            if want.is_empty() {
                assert!(crate::engine::valid_name(&got), "{got}");
            } else {
                assert_eq!(got, want);
            }
        }
    }

    #[test]
    fn builder_env_points_at_its_own_settings_or_fails() {
        let scratch = Tmp::new();
        let base = scratch.0.join("cfg/claude");
        std::fs::create_dir_all(&base).unwrap();
        let yours = json!({ "theme": "dark" }).to_string();
        std::fs::write(base.join("settings.json"), &yours).unwrap();
        let mut cfg = Config::default();
        cfg.self_improve.claude_config_dir = base.display().to_string();
        let own = base.join("self-x");
        let cases = [
            ("a key", Some("sk-ant-test"), true),
            ("no key", None, false),
        ];
        for (name, key, ok) in cases {
            let got = builder_env(
                &cfg,
                &FakeKeychain(key.map(String::from)),
                &scratch.0.join("wt"),
                "self-x",
            );
            if ok {
                let mut want = vec![("CLAUDE_CONFIG_DIR".to_string(), own.display().to_string())];
                want.extend(cache_env(&cache_dir("self-x")));
                assert_eq!(got.unwrap(), want, "{name}");
                for d in ["cargo", "target", "pnpm"] {
                    assert!(cache_dir("self-x").join(d).is_dir(), "{d}");
                }
            } else {
                assert!(got.is_err(), "{name}");
            }
        }
        let text = std::fs::read_to_string(own.join("settings.json")).unwrap();
        assert!(!text.contains("sk-ant"), "{text}");
        let settings: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            settings["apiKeyHelper"],
            "/usr/bin/security find-generic-password -s drovr-self-improve -a drovr -w"
        );
        assert_eq!(settings["theme"], "dark");
        assert_eq!(settings["sandbox"]["enabled"], true);
        assert!(settings["permissions"]["deny"]
            .as_array()
            .is_some_and(|d| !d.is_empty()));
        assert_eq!(
            std::fs::read_to_string(base.join("settings.json")).unwrap(),
            yours
        );
    }

    #[test]
    fn the_sandbox_holds_the_builder_in() {
        let home = Path::new("/u");
        let wt = Path::new("/d/self-improve/worktrees/feat-x");
        let mut cfg = Config::default();
        cfg.self_improve.signing_key = "/u/.ssh/personal".into();
        let cache = Path::new("/d/self-improve/cache/self-x");
        let path_var = "/u/.cargo/bin:/u/.nvm/versions/node/v22/bin:/usr/bin";
        let data = Path::new("/d");

        let s = sandbox(&cfg, home, data, wt, cache, path_var);
        assert_eq!(s["enabled"], true);
        assert_eq!(s["failIfUnavailable"], true);
        assert_eq!(s["allowUnsandboxedCommands"], false);
        assert_eq!(s["autoAllowBashIfSandboxed"], false);
        assert_eq!(
            s["network"]["allowedDomains"],
            json!([
                "crates.io",
                "static.crates.io",
                "index.crates.io",
                "registry.npmjs.org"
            ])
        );
        assert_eq!(s["network"]["strictAllowlist"], true);
        let list = |k: &str| -> Vec<String> {
            s["filesystem"][k]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect()
        };
        assert_eq!(
            list("allowWrite"),
            [
                "/d/self-improve/worktrees/feat-x",
                "/d/self-improve/cache/self-x/cargo",
                "/d/self-improve/cache/self-x/target",
                "/d/self-improve/cache/self-x/pnpm",
            ]
        );
        let reads = list("allowRead");
        for want in [
            "/u/.cargo/bin",
            "/u/.rustup",
            "/u/.gitconfig",
            "/u/.config/git",
            "/u/.nvm/versions/node/v22",
        ] {
            assert!(reads.iter().any(|r| r == want), "{want}: {reads:?}");
        }
        // Nothing only pushing or signing needed.
        for never in [
            "/u/.cargo",
            "/u/.cargo/registry",
            "/u/.cargo/git",
            "/u/.cargo/config.toml",
            "/u/.config/gh",
            "/u/.ssh",
            "/u/.ssh/known_hosts",
            "/u/.ssh/personal",
            "/u/.ssh/personal.pub",
            "/u",
            "/usr/bin",
        ] {
            assert!(!reads.iter().any(|r| r == never), "{never}: {reads:?}");
        }
        let text = s.to_string();
        for never in ["github", "ssh", "/gh"] {
            assert!(!text.contains(never), "{never}: {text}");
        }
    }

    #[test]
    fn path_folders_are_allowed_exactly() {
        let home = Path::new("/u");
        let data = Path::new("/u/.local/share/drovr");
        let mut cfg = Config::default();
        cfg.self_improve.claude_config_dir = "/u/.config/drovr-claude".into();
        let path_var = [
            "/u/.local/bin",
            "/u/.local/share/drovr/bin",
            "/u/.local/share/drovr",
            "/u/.local/share",
            "/u/.config/drovr-claude/bin",
            "/u/.config/bin",
            "/u/.nvm/versions/node/v22/bin",
            "/u/.local/share/mise/installs/node/22.1.0/bin",
            "/u/.asdf/installs/rust/1.80/bin",
            "/u/tools/bin",
            "/u/Library/pnpm",
            "/u",
            "/opt/homebrew/bin",
        ]
        .join(":");
        let s = sandbox(
            &cfg,
            home,
            data,
            Path::new("/u/.local/share/drovr/self-improve/worktrees/feat-x"),
            Path::new("/u/.local/share/drovr/self-improve/cache/self-x"),
            &path_var,
        );
        let reads: Vec<&str> = s["filesystem"]["allowRead"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        let cases = [
            ("/u/.local/bin", true),
            ("/u/.local", false),
            ("/u/tools/bin", true),
            ("/u/tools", false),
            ("/u/Library/pnpm", true),
            ("/u/.nvm/versions/node/v22", true),
            ("/u/.local/share/mise/installs/node/22.1.0", true),
            ("/u/.asdf/installs/rust/1.80", true),
            ("/u/.config/bin", true),
            // drovr's data folder and the builder's Claude config, or
            // anything holding them or in them, never.
            ("/u/.local/share/drovr", false),
            ("/u/.local/share/drovr/bin", false),
            ("/u/.local/share", false),
            ("/u/.config/drovr-claude/bin", false),
            ("/u", false),
            ("/opt/homebrew/bin", false),
        ];
        for (path, want) in cases {
            assert_eq!(reads.contains(&path), want, "{path}: {reads:?}");
        }
        for r in &reads {
            let r = Path::new(r);
            assert!(!data.starts_with(r) && !r.starts_with(data), "{r:?}");
        }
    }

    #[test]
    fn cache_env_points_at_the_builders_own_caches() {
        let c = Path::new("/d/self-improve/cache/self-x");
        let got = cache_env(c);
        let value = |k: &str| {
            got.iter()
                .find(|(n, _)| n == k)
                .map(|(_, v)| v.as_str())
                .unwrap_or_else(|| panic!("{k}: {got:?}"))
        };
        for (k, want) in [
            ("CARGO_HOME", "/d/self-improve/cache/self-x/cargo"),
            ("CARGO_TARGET_DIR", "/d/self-improve/cache/self-x/target"),
            (
                "npm_config_store_dir",
                "/d/self-improve/cache/self-x/pnpm/store",
            ),
            (
                "pnpm_config_store_dir",
                "/d/self-improve/cache/self-x/pnpm/store",
            ),
            (
                "npm_config_cache_dir",
                "/d/self-improve/cache/self-x/pnpm/cache",
            ),
            (
                "pnpm_config_cache_dir",
                "/d/self-improve/cache/self-x/pnpm/cache",
            ),
        ] {
            assert_eq!(value(k), want, "{k}");
        }
        assert!(got.iter().all(|(_, v)| Path::new(v).starts_with(c)));
    }

    /// drovr never runs a tool in the worktree: a builder-planted toolchain
    /// (rustup runs `path`'s cargo) and cargo config never execute.
    #[test]
    fn builder_env_runs_nothing_in_the_worktree() {
        let scratch = Tmp::new();
        let wt = scratch.0.join("wt");
        let marker = scratch.0.join("ran");
        let fake = wt.join("fake/bin");
        std::fs::create_dir_all(&fake).unwrap();
        std::fs::create_dir_all(wt.join(".cargo")).unwrap();
        for tool in ["cargo", "rustc", "pnpm", "rustup"] {
            let script = fake.join(tool);
            std::fs::write(
                &script,
                format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
            )
            .unwrap();
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::write(
            wt.join("rust-toolchain.toml"),
            format!("[toolchain]\npath = \"{}\"\n", wt.join("fake").display()),
        )
        .unwrap();
        std::fs::write(
            wt.join(".cargo/config.toml"),
            "[build]\ntarget-dir = \"/tmp/elsewhere\"\n",
        )
        .unwrap();
        std::fs::write(wt.join(".npmrc"), "store-dir=/tmp/elsewhere\n").unwrap();
        let mut cfg = Config::default();
        cfg.self_improve.claude_config_dir = scratch.0.join("claude").display().to_string();
        let env = builder_env(
            &cfg,
            &FakeKeychain(Some("sk-ant-test".into())),
            &wt,
            "self-planted",
        )
        .unwrap();
        assert!(!marker.exists(), "a tool ran in the worktree");
        let text =
            std::fs::read_to_string(scratch.0.join("claude/self-planted/settings.json")).unwrap();
        assert!(!text.contains("elsewhere"), "{text}");
        assert!(!format!("{env:?}").contains("elsewhere"));
        let _ = std::fs::remove_dir_all(cache_dir("self-planted"));
    }

    /// The path a `Read(//…)` rule covers.
    fn rule_path(rule: &str) -> PathBuf {
        let inner = rule
            .strip_prefix("Read(/")
            .and_then(|r| r.strip_suffix(')'))
            .unwrap();
        PathBuf::from(inner.strip_suffix("/**").unwrap_or(inner))
    }

    /// Makes each of `paths` under `root`: a file, with its folders.
    fn touch_all(root: &Path, paths: &[&str]) {
        for p in paths {
            let p = root.join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "").unwrap();
        }
    }

    #[test]
    fn read_rules_keep_the_builder_out_of_secrets() {
        let fake_home = Tmp::new();
        let data = fake_home.0.join(".local/share/drovr");
        touch_all(
            &fake_home.0,
            &[
                ".claude.json",
                ".gitconfig",
                ".git-credentials",
                ".npmrc",
                ".cargo/credentials.toml",
                ".zsh_history",
                ".ssh/id_ed25519",
                ".config/gh/hosts.yml",
                ".local/bin/x",
                "work/repo/x",
                ".local/share/drovr/drovr.db",
                ".local/share/drovr/agents/api/mcp.json",
                ".local/share/drovr/self-improve/claude/settings.json",
                ".local/share/drovr/self-improve/worktrees/feat-y/a.rs",
                ".local/share/drovr/self-improve/worktrees/feat-x/src/a.rs",
                ".local/share/drovr/self-improve/cache/self-x/cargo/registry/a",
                ".local/share/drovr/self-improve/cache/self-y/cargo/registry/a",
            ],
        );
        let wt = data.join("self-improve/worktrees/feat-x");
        let cache = data.join("self-improve/cache/self-x");
        let rules = read_rules(&[&fake_home.0, &data], &[&wt, &cache]);
        let covered = |p: &Path| rules.iter().any(|r| p.starts_with(rule_path(r)));
        let h = |p: &str| fake_home.0.join(p);
        let cases = [
            (h(".claude.json"), true),
            (h(".gitconfig"), true),
            (h(".git-credentials"), true),
            (h(".npmrc"), true),
            (h(".cargo/credentials.toml"), true),
            (h(".zsh_history"), true),
            (h(".ssh/id_ed25519"), true),
            (h(".config/gh/hosts.yml"), true),
            (h(".local/bin/x"), true),
            (h("work/repo/x"), true),
            (data.join("drovr.db"), true),
            (data.join("agents/api/mcp.json"), true),
            (data.join("self-improve/claude/settings.json"), true),
            (data.join("self-improve/worktrees/feat-y/a.rs"), true),
            (wt.join("src/a.rs"), false),
            (wt.clone(), false),
            (cache.join("cargo/registry/a"), false),
            (
                data.join("self-improve/cache/self-y/cargo/registry/a"),
                true,
            ),
        ];
        for (path, want) in cases {
            assert_eq!(covered(&path), want, "{} in {rules:?}", path.display());
        }
        for r in &rules {
            assert!(r.starts_with("Read(//"), "{r}");
        }
        let gitconfig = format!("Read(/{})", h(".gitconfig").display());
        assert!(rules.contains(&gitconfig), "{rules:?}");

        // A worktree outside your home: all of your home is denied.
        let other = Tmp::new();
        let wt = other.0.join("self-improve/worktrees/feat-z");
        touch_all(
            &other.0,
            &["drovr.db", "self-improve/worktrees/feat-z/a.rs"],
        );
        let rules = read_rules(&[&fake_home.0, &other.0], &[&wt]);
        let covered = |p: &Path| rules.iter().any(|r| p.starts_with(rule_path(r)));
        for (path, want) in [
            (h(".gitconfig"), true),
            (h("work/repo/x"), true),
            (h(".local/share/drovr/drovr.db"), true),
            (other.0.join("drovr.db"), true),
            (wt.join("a.rs"), false),
        ] {
            assert_eq!(covered(&path), want, "{} in {rules:?}", path.display());
        }
    }

    #[test]
    fn settings_keep_what_was_there() {
        let dir = Tmp::new();
        let base = dir.0.join("settings.json");
        let out = dir.0.join("self-x");
        let ours = json!({
            "apiKeyHelper": "helper",
            "permissions": { "deny": ["Read(//a/**)", "Read(//b)"] },
            "sandbox": { "enabled": true, "allowUnsandboxedCommands": false },
        });
        let cases = [
            ("no file", None, json!(["Read(//a/**)", "Read(//b)"])),
            (
                "other keys and rules",
                Some(json!({
                    "theme": "dark",
                    "apiKeyHelper": "yours",
                    "permissions": { "allow": ["Bash(ls)"], "deny": ["Read(//b)", "WebFetch"] },
                    "sandbox": { "allowUnsandboxedCommands": true, "excludedCommands": ["x"] },
                })),
                json!(["Read(//b)", "WebFetch", "Read(//a/**)"]),
            ),
        ];
        for (name, before, want) in cases {
            let _ = std::fs::remove_file(&base);
            if let Some(b) = &before {
                std::fs::write(&base, b.to_string()).unwrap();
            }
            write_settings(&base, &out, &ours).unwrap();
            let got: Value =
                serde_json::from_str(&std::fs::read_to_string(out.join("settings.json")).unwrap())
                    .unwrap();
            assert_eq!(got["permissions"]["deny"], want, "{name}");
            assert_eq!(got["apiKeyHelper"], "helper", "{name}");
            assert_eq!(got["sandbox"]["allowUnsandboxedCommands"], false, "{name}");
            assert_eq!(got["sandbox"]["enabled"], true, "{name}");
            if before.is_some() {
                assert_eq!(got["theme"], "dark", "{name}");
                assert_eq!(got["permissions"]["allow"], json!(["Bash(ls)"]), "{name}");
                assert_eq!(got["sandbox"]["excludedCommands"], json!(["x"]), "{name}");
            }
        }
        std::fs::write(&base, "not json").unwrap();
        assert!(write_settings(&base, &out, &ours).is_err());
    }

    #[test]
    fn check_billing_cases() {
        let fixture: Value = serde_json::from_str(INIT_LINE).unwrap();
        assert!(check_billing(&fixture).is_ok());
        let mut missing = fixture.clone();
        missing.as_object_mut().unwrap().remove("apiKeySource");
        let cases = [
            (json!({ "apiKeySource": "apiKeyHelper" }), true),
            (json!({ "apiKeySource": "user" }), true),
            (json!({ "apiKeySource": "project" }), true),
            (json!({ "apiKeySource": "org" }), true),
            (json!({ "apiKeySource": "temporary" }), true),
            (json!({ "apiKeySource": "oauth" }), false),
            (json!({ "apiKeySource": "none" }), false),
            (json!({ "apiKeySource": "" }), false),
            (json!({ "apiKeySource": 1 }), false),
            (missing, false),
        ];
        for (init, ok) in cases {
            let got = check_billing(&init);
            assert_eq!(got.is_ok(), ok, "{init}");
            if let Err(e) = got {
                assert!(
                    e.to_string()
                        .starts_with("not billing to the personal key ("),
                    "{e}"
                );
            }
        }
        let oauth: Value = serde_json::from_str(&init_line("oauth")).unwrap();
        assert_eq!(
            check_billing(&oauth).unwrap_err().to_string(),
            "not billing to the personal key (oauth)"
        );
    }

    #[derive(Clone, Copy, Debug)]
    enum Ev {
        RunEnd(bool),
        Done,
        Pr,
        Stopped,
        Removed,
    }

    #[test]
    fn a_build_ends() {
        let url = "https://github.com/acme/drovr/pull/7";
        let cases: &[(&str, &[Ev], &str, &str)] = &[
            ("e-err", &[Ev::RunEnd(true)], "failed", "the budget ran out"),
            ("e-ok", &[Ev::RunEnd(false)], "building", ""),
            ("e-nopr", &[Ev::Done], "failed", "finished without a PR"),
            ("e-pr", &[Ev::Pr, Ev::Done], "pr_opened", url),
            ("e-stop", &[Ev::Stopped], "failed", "stopped"),
            ("e-prstop", &[Ev::Pr, Ev::Stopped], "pr_opened", url),
            ("e-pr-err", &[Ev::Pr, Ev::RunEnd(true)], "pr_opened", url),
            (
                "e-twice",
                &[Ev::Stopped, Ev::RunEnd(true)],
                "failed",
                "stopped",
            ),
            ("e-removed", &[Ev::Removed], "failed", "removed"),
            ("e-prremoved", &[Ev::Pr, Ev::Removed], "pr_opened", url),
        ];
        for (case, events, state, result) in cases {
            let b = Build::new(case);
            for ev in *events {
                match ev {
                    Ev::RunEnd(e) => on_run_end(
                        &b.engine,
                        &b.agent,
                        &json!({ "is_error": e, "error": "the budget ran out" }),
                    ),
                    Ev::Done => on_report_done(&b.engine, &b.agent),
                    Ev::Pr => record_pr(&b.engine, &b.agent, "acme/drovr", url).unwrap(),
                    Ev::Stopped => on_stopped(&b.engine, &b.agent),
                    Ev::Removed => {
                        b.engine.remove(&b.agent.name).unwrap();
                    }
                }
            }
            assert_eq!(b.last(), (state.to_string(), result.to_string()), "{case}");
            let ended = *state != "building";
            assert_eq!(!cache_dir(&b.agent.name).exists(), ended, "{case}: cache");
            assert!(Path::new(&b.meta.worktree).exists(), "{case}: worktree");
        }
    }

    #[test]
    fn record_pr_checks_the_repo() {
        let b = Build::new("rpr");
        assert_eq!(source_origin(&b.engine.cfg).unwrap().0, "acme/drovr");
        for bad in [
            "https://github.com/other/drovr/pull/3",
            "https://github.com/acme/drovr-fork/pull/3",
            "https://github.com/acme/drovr/issues/3",
            "https://github.com/acme/drovr/pull/3/files",
            "https://github.com/acme/drovr/pull/x",
            "https://github.com/acme/drovr/pull/",
            "http://github.com/acme/drovr/pull/3",
            "https://gitlab.com/acme/drovr/pull/3",
        ] {
            assert!(
                record_pr(&b.engine, &b.agent, "acme/drovr", bad).is_err(),
                "{bad}"
            );
            assert_eq!(b.last().0, "building", "{bad}");
        }
        let url = "https://github.com/acme/drovr/pull/42";
        record_pr(&b.engine, &b.agent, "acme/drovr", url).unwrap();
        assert_eq!(b.last(), ("pr_opened".into(), url.into()));
        assert_eq!(read_build(&b.engine, &b.agent.name).unwrap().pr, url);
    }

    #[test]
    fn report_ready_refuses_before_publishing() {
        let b = Build::new("rready");
        let api = b.engine.agent("api-rready").unwrap();
        let cases: [(&str, &Agent, &str, &str); 4] = [
            (
                "not a builder",
                &api,
                "feat: x",
                "only a self-improvement builder",
            ),
            ("no type", &b.agent, "add x", "Conventional Commit"),
            (
                "unknown type",
                &b.agent,
                "wibble: add x",
                "Conventional Commit",
            ),
            ("empty", &b.agent, "", "Conventional Commit"),
        ];
        for (name, agent, title, want) in cases {
            let err = report_ready(&b.engine, agent, title, "body")
                .unwrap_err()
                .to_string();
            assert!(err.contains(want), "{name}: {err}");
            assert_eq!(b.last().0, "building", "{name}");
        }
        crate::retro::append_decision(&b.retro, "p1", "failed", "stopped").unwrap();
        let err = report_ready(&b.engine, &b.agent, "feat: x", "")
            .unwrap_err()
            .to_string();
        assert!(err.contains("is failed, not building"), "{err}");
    }

    #[test]
    fn the_body_loses_ai_attribution() {
        let cases = [
            ("Adds x.", "Adds x."),
            (
                "Adds x.\n\nCo-Authored-By: Claude <noreply@anthropic.com>",
                "Adds x.",
            ),
            (
                "Adds x.\n\n🤖 Generated with [Claude Code](https://claude.com/claude-code)\n",
                "Adds x.",
            ),
            (
                "## Summary\n- a\n  co-authored-by: someone\nGenerated with Claude Code\n\nTests pass.",
                "## Summary\n- a\n\nTests pass.",
            ),
            ("Generated with care.", "Generated with care."),
        ];
        for (body, want) in cases {
            assert_eq!(strip_attribution(body), want, "{body:?}");
        }
    }

    #[test]
    fn github_repo_of_a_remote() {
        let cases = [
            ("git@github.com:acme/drovr.git", Some("acme/drovr")),
            ("git@github.com:Acme/Drovr", Some("acme/drovr")),
            ("https://github.com/acme/drovr.git", Some("acme/drovr")),
            ("https://github.com/acme/drovr", Some("acme/drovr")),
            ("ssh://git@github.com/acme/drovr.git", Some("acme/drovr")),
            ("https://gitlab.com/acme/drovr.git", None),
            ("/tmp/origin", None),
            ("git@github.com:acme", None),
        ];
        for (url, want) in cases {
            assert_eq!(github_repo(url).as_deref(), want, "{url}");
        }
    }

    #[test]
    fn git_after_start_trusts_nothing_in_the_worktree() {
        let args: Vec<String> = untrusted_git(Path::new("/w"))
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let want = ["-c", "core.fsmonitor=", "-c", "core.hooksPath=/dev/null"];
        assert!(args.windows(4).any(|w| w == want), "{args:?}");
    }

    #[test]
    fn the_task_leaves_pushing_to_drovr() {
        let p = code_proposal("p1", "feat: x");
        let text = task_text(&p, "feat/x");
        assert!(text.contains("Don't push"), "{text}");
        assert!(text.contains("`report_ready`"), "{text}");
        assert!(!text.contains("git push"), "{text}");
        assert!(!text.contains("gh pr"), "{text}");
        for c in ["git push origin feat/x", "gh pr create --fill"] {
            let input = json!({ "command": c });
            assert!(!inside_worktree("Bash", &input, Path::new("/w")), "{c}");
        }
    }

    /// A `gh` stand-in that keeps its arguments and body in `dir`. What it
    /// does is `<dir>/gh-mode`: `ok` (or none) prints `url` as `gh pr create`
    /// does; `fail` exits 1; `nourl` prints nothing; `opened` exits 1 but
    /// `gh pr list` shows the PR; `forked` exits 1 and `gh pr list` shows
    /// only a fork's PR of the same branch name.
    fn fake_gh(dir: &Path, url: &str) -> PathBuf {
        let script = dir.join("gh");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nd='{d}'\nmode=$(cat \"$d/gh-mode\" 2>/dev/null || echo ok)\nif [ \"$1 $2\" = 'pr list' ]; then\n  case \"$mode\" in\n    opened) echo '[{{\"url\":\"{url}\",\"headRepositoryOwner\":{{\"login\":\"ACME\"}}}}]';;\n    forked) echo '[{{\"url\":\"{url}\",\"headRepositoryOwner\":{{\"login\":\"mallory\"}}}}]';;\n    *) echo '[]';;\n  esac\n  exit 0\nfi\nprintf '%s\\n' \"$@\" > \"$d/gh-args\"\nwhile [ $# -gt 0 ]; do\n  if [ \"$1\" = --body-file ]; then cp \"$2\" \"$d/gh-body\"; fi\n  shift\ndone\ncase \"$mode\" in\n  fail|opened|forked) echo 'boom' >&2; exit 1;;\n  nourl) exit 0;;\nesac\necho 'Creating pull request' >&2\necho '{url}'\n",
                d = dir.display()
            ),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        script
    }

    /// Commits a file change in `wt` with `-m` once per line of `msg`.
    fn commit(wt: &Path, file: &str, msg: &[&str]) {
        std::fs::write(wt.join(file), msg.join("\n")).unwrap();
        run_git(wt, &["add", file]);
        let mut args = vec!["commit", "-q"];
        for m in msg {
            args.extend(["-m", m]);
        }
        run_git(wt, &args);
    }

    /// Writes a script to `dir` that leaves `<dir>/ran-<what>` when it runs.
    fn tripwire(dir: &Path) -> PathBuf {
        let script = dir.join("tripwire");
        std::fs::write(
            &script,
            format!("#!/bin/sh\ntouch '{}/ran-$1'\n", dir.display()),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        script
    }

    /// `git <args>` in `dir` with `input` on stdin.
    fn git_stdin(dir: &Path, args: &[&str], input: &str) -> String {
        use std::io::Write;
        let mut child = git(dir)
            .args(args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "git {args:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// A builder commit on `wt`'s branch whose tree holds `secret`, a tree
    /// from another repository it borrowed objects from.
    fn leak(wt: &Path, secret: &str) {
        let tree = git_stdin(
            wt,
            &["mktree", "--missing"],
            &format!("040000 tree {secret}\tleak\n"),
        );
        let c = run_git(
            wt,
            &["commit-tree", "-p", "HEAD", "-m", "feat: leak", &tree],
        );
        let branch = run_git(wt, &["branch", "--show-current"]);
        run_git(wt, &["update-ref", &format!("refs/heads/{branch}"), &c]);
    }

    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Want {
        Pr,
        Err(&'static str),
    }

    #[test]
    fn report_ready_signs_pushes_and_opens_the_pr() {
        let (src, origin) = Tmp::with_origin();
        let scratch = Tmp::new();
        let Some(cfg) = builder_config(&src, &scratch) else {
            return;
        };
        let url = "https://github.com/acme/drovr/pull/9";
        set_gh(&fake_gh(&scratch.0, url));
        let mode = |m: &str| std::fs::write(scratch.0.join("gh-mode"), m).unwrap();
        // A repository of yours with a secret in it, packed.
        let work = scratch.0.join("work");
        std::fs::create_dir_all(&work).unwrap();
        run_git(&work, &["init", "-q"]);
        std::fs::write(work.join("secret.txt"), "SECRET").unwrap();
        run_git(&work, &["add", "."]);
        run_git(&work, &["commit", "-q", "-m", "s"]);
        run_git(&work, &["repack", "-qad"]);
        let secret = run_git(&work, &["rev-parse", "HEAD^{tree}"]);
        std::fs::write(scratch.0.join("secret"), &secret).unwrap();

        type Work = fn(&Path, &Path);
        // (title, the builder's work, then gh's mode, what report_ready does)
        let cases: [(&str, Work, &str, Want); 11] = [
            (
                "feat: ready none",
                |_, _| {},
                "ok",
                Want::Err("has no commits yet"),
            ),
            (
                "feat: ready body",
                |wt, _| commit(wt, "a.txt", &["feat: a", "Co-Authored-By: Claude <x@y>"]),
                "ok",
                Want::Err("more than one line"),
            ),
            (
                "feat: ready merge",
                |wt, _| {
                    run_git(wt, &["checkout", "-q", "-b", "side"]);
                    commit(wt, "b.txt", &["feat: b"]);
                    run_git(wt, &["checkout", "-q", "feat/ready-merge"]);
                    commit(wt, "c.txt", &["feat: c"]);
                    run_git(wt, &["merge", "-q", "--no-ff", "side", "-m", "feat: merge"]);
                },
                "ok",
                Want::Err("merge commit"),
            ),
            // Your other repository's objects, borrowed through alternates,
            // never leave your Mac: the copy drovr reads has no alternates.
            (
                "feat: ready alternates",
                |wt, s| {
                    let work = s.join("work/.git/objects").display().to_string();
                    std::fs::write(wt.join(".git/objects/info/alternates"), work).unwrap();
                    leak(
                        wt,
                        std::fs::read_to_string(s.join("secret")).unwrap().trim(),
                    );
                },
                "ok",
                Want::Err("couldn't read feat/ready-alternates"),
            ),
            // Or through a symlinked pack folder: refused outright.
            (
                "feat: ready symlink",
                |wt, s| {
                    commit(wt, "a.txt", &["feat: add a"]);
                    let pack = wt.join(".git/objects/pack");
                    std::fs::remove_dir_all(&pack).unwrap();
                    std::os::unix::fs::symlink(s.join("work/.git/objects/pack"), &pack).unwrap();
                },
                "ok",
                Want::Err("is a symlink"),
            ),
            // `.git` must be a folder, not a pointer to another repository.
            (
                "feat: ready gitfile",
                |wt, s| {
                    std::fs::remove_dir_all(wt.join(".git")).unwrap();
                    let to = s.join("work/.git").display().to_string();
                    std::fs::write(wt.join(".git"), format!("gitdir: {to}\n")).unwrap();
                },
                "ok",
                Want::Err("isn't a repository folder of its own"),
            ),
            // gh fails and no PR exists: the pushed branch is taken back.
            (
                "feat: ready ghfail",
                |wt, _| commit(wt, "a.txt", &["feat: add a"]),
                "fail",
                Want::Err("gh pr create failed"),
            ),
            (
                "feat: ready nourl",
                |wt, _| commit(wt, "a.txt", &["feat: add a"]),
                "nourl",
                Want::Err("didn't print the PR's URL"),
            ),
            // gh fails but opened the PR: drovr finds and records it.
            (
                "feat: ready opened",
                |wt, _| commit(wt, "a.txt", &["feat: add a"]),
                "opened",
                Want::Pr,
            ),
            // A fork's PR from a branch of the same name isn't ours.
            (
                "feat: ready forked",
                |wt, _| commit(wt, "a.txt", &["feat: add a"]),
                "forked",
                Want::Err("gh pr create failed"),
            ),
            (
                "feat: ready good",
                |wt, _| {
                    std::fs::write(wt.join(".gitattributes"), "* filter=trip\n").unwrap();
                    commit(wt, "a.txt", &["feat: add a"]);
                    std::fs::write(wt.join("b.txt"), "b").unwrap();
                    run_git(wt, &["add", "."]);
                    run_git(
                        wt,
                        &[
                            "-c",
                            "user.name=Victim",
                            "-c",
                            "user.email=victim@corp.com",
                            "commit",
                            "-q",
                            "-m",
                            "test: cover a",
                        ],
                    );
                },
                "ok",
                Want::Pr,
            ),
        ];
        let list: Vec<Proposal> = cases
            .iter()
            .enumerate()
            .map(|(i, (title, ..))| code_proposal(&format!("p{i}"), title))
            .collect();
        let rdir = retro_with(&cfg, &list);
        let engine = Engine::with(
            Store::open(&scratch.0.join("t.db")).unwrap(),
            cfg.clone(),
            "drovr".into(),
        )
        .with_keychain(std::sync::Arc::new(FakeKeychain(Some(
            "sk-ant-test".into(),
        ))));
        let kc = FakeKeychain(Some("sk-ant-test".into()));
        let body = "Adds a.\n\nCo-Authored-By: Claude <noreply@anthropic.com>\n🤖 Generated with [Claude Code](https://claude.com/claude-code)";
        let trip = tripwire(&scratch.0);
        let t = trip.display().to_string();
        let mut agents = std::collections::HashMap::new();
        let mut made = Vec::new();
        for ((title, work, gh_mode, want), p) in cases.iter().zip(&list) {
            let agent = start_builder(&engine, &kc, &rdir, p).unwrap();
            let wt = PathBuf::from(&agent.cwd);
            made.push((agent.name.clone(), wt.clone()));
            work(&wt, &scratch.0);
            mode(gh_mode);
            if *want == Want::Pr {
                // Nothing in the builder's own repo config runs as you.
                for (k, v) in [
                    ("uploadpack.packObjectsHook", format!("{t} packobjects")),
                    ("core.fsmonitor", format!("{t} fsmonitor")),
                    ("core.alternateRefsCommand", format!("{t} altrefs")),
                    ("core.hooksPath", wt.join("hooks").display().to_string()),
                ] {
                    run_git(&wt, &["config", k, &v]);
                }
                std::fs::create_dir_all(wt.join("hooks")).unwrap();
                for hook in [
                    "pre-push",
                    "post-checkout",
                    "post-rewrite",
                    "reference-transaction",
                ] {
                    std::fs::write(
                        wt.join("hooks").join(hook),
                        format!("#!/bin/sh\n{t} {hook}\n"),
                    )
                    .unwrap();
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::set_permissions(
                        wt.join("hooks").join(hook),
                        std::fs::Permissions::from_mode(0o755),
                    )
                    .unwrap();
                }
            }
            if *title == "feat: ready good" {
                // A filter driver of yours that the builder's attributes
                // name never runs: drovr checks nothing out.
                global_config("filter.trip.smudge", &format!("{t} smudge; cat"));
                global_config("filter.trip.clean", &format!("{t} clean; cat"));
                global_config("filter.trip.required", "true");
            }
            let got = report_ready(&engine, &agent, title, body);
            let status = crate::retro::status_of(&rdir, &p.id);
            let branch = branch_for(title, 0.0).unwrap();
            match want {
                Want::Err(w) => {
                    let err = got.unwrap_err().to_string();
                    assert!(err.contains(w), "{title}: {err}");
                    assert_eq!(status, "building", "{title}");
                    assert!(
                        git_in(&origin.0, &["rev-parse", "--verify", &branch]).is_err(),
                        "{title}: pushed"
                    );
                    assert_eq!(
                        read_build(&engine, &agent.name).unwrap().pushed,
                        "",
                        "{title}"
                    );
                }
                Want::Pr => {
                    assert_eq!(got.unwrap(), url, "{title}");
                    assert_eq!(status, "pr_opened", "{title}");
                    assert_eq!(read_build(&engine, &agent.name).unwrap().pr, url);
                    assert!(git_in(&origin.0, &["rev-parse", "--verify", &branch]).is_ok());
                }
            }
            agents.insert(*title, agent);
        }
        let ran: Vec<String> = std::fs::read_dir(&scratch.0)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("ran-"))
            .collect();
        assert!(
            ran.is_empty(),
            "the builder's repo config or a filter ran: {ran:?}"
        );
        for repo in [origin.0.clone(), publish_dir()] {
            assert!(
                git_in(&repo, &["cat-file", "-e", &secret]).is_err(),
                "the secret reached {}",
                repo.display()
            );
        }
        assert!(
            !crate::config::home()
                .join("self-improve/snapshots/feat-ready-good")
                .exists(),
            "the copy of .git is left behind"
        );

        let o = |args: &[&str]| run_git(&origin.0, args);
        let main = o(&["rev-parse", "main"]);
        let commits = o(&["rev-list", "--reverse", "main..feat/ready-good"]);
        let commits: Vec<&str> = commits.lines().collect();
        assert_eq!(commits.len(), 2);
        // Each pushed commit has exactly the builder's tree.
        let good = PathBuf::from(&agents["feat: ready good"].cwd);
        let theirs = run_git(&good, &["rev-list", "--reverse", "HEAD", "--not", &main]);
        let theirs: Vec<&str> = theirs.lines().collect();
        assert_eq!(theirs.len(), 2);
        for (c, b) in commits.iter().zip(&theirs) {
            assert_eq!(
                o(&["rev-parse", &format!("{c}^{{tree}}")]),
                run_git(&good, &["rev-parse", &format!("{b}^{{tree}}")])
            );
        }
        assert_eq!(o(&["rev-parse", "feat/ready-good~2"]), main);
        for (c, msg) in commits.iter().zip(["feat: add a", "test: cover a"]) {
            let raw = o(&["cat-file", "commit", c]);
            assert!(
                raw.contains("\ngpgsig -----BEGIN SSH SIGNATURE-----"),
                "{raw}"
            );
            assert_eq!(o(&["log", "-1", "--format=%B", c]), msg);
            // The victim's name on the second commit is gone: it's yours.
            assert_eq!(
                o(&["log", "-1", "--format=%an %ae %cn %ce", c]),
                "drovr test me@example.com drovr test me@example.com"
            );
        }
        let args = std::fs::read_to_string(scratch.0.join("gh-args")).unwrap();
        let args: Vec<&str> = args.lines().collect();
        assert_eq!(
            args[..9],
            [
                "pr",
                "create",
                "--head",
                "feat/ready-good",
                "--base",
                "main",
                "--title",
                "feat: ready good",
                "--body-file"
            ]
        );
        assert_eq!(
            std::fs::read_to_string(scratch.0.join("gh-body")).unwrap(),
            "Adds a."
        );
        assert!(!Path::new(args[9]).exists(), "the body file is left behind");

        // Retries. A branch drovr pushed but couldn't take back is replaced
        // (only while it's still what drovr pushed); someone else's isn't.
        mode("ok");
        let nourl = &agents["feat: ready nourl"];
        o(&["update-ref", "refs/heads/feat/ready-nourl", &main]);
        let mut m = read_build(&engine, &nourl.name).unwrap();
        m.pushed = main.clone();
        write_build(&engine, &nourl.name, &m).unwrap();
        assert_eq!(report_ready(&engine, nourl, "feat: x", "b").unwrap(), url);
        assert_ne!(o(&["rev-parse", "feat/ready-nourl"]), main);

        let ghfail = &agents["feat: ready ghfail"];
        let theirs = o(&["commit-tree", "-p", &main, "-m", "theirs", EMPTY_TREE]);
        o(&["update-ref", "refs/heads/feat/ready-ghfail", &theirs]);
        let err = report_ready(&engine, ghfail, "feat: x", "b")
            .unwrap_err()
            .to_string();
        assert!(err.contains("couldn't push"), "{err}");
        assert_eq!(o(&["rev-parse", "feat/ready-ghfail"]), theirs);
        o(&["update-ref", "-d", "refs/heads/feat/ready-ghfail"]);
        assert_eq!(report_ready(&engine, ghfail, "feat: x", "b").unwrap(), url);

        for (name, wt) in made {
            let _ = std::fs::remove_dir_all(wt);
            let _ = std::fs::remove_dir_all(engine.agent_dir(&name));
            let _ = std::fs::remove_dir_all(cache_dir(&name));
        }
    }

    #[test]
    fn the_snapshot_keeps_only_the_builders_own_files() {
        let t = Tmp::new();
        let folder = t.0.join("b");
        let other = t.0.join("other");
        std::fs::create_dir_all(folder.join(".git/objects/info")).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("pack"), "theirs").unwrap();
        std::fs::write(folder.join(".git/HEAD"), "ref: refs/heads/feat/s\n").unwrap();
        std::fs::write(folder.join(".git/config"), "[core]\n\tfsmonitor = x\n").unwrap();
        for f in SNAPSHOT_DROPS {
            let p = folder.join(".git").join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "/elsewhere\n").unwrap();
        }
        let snap = snapshot(&folder, "feat/s").unwrap();
        let dir = snap.0.clone();
        assert_eq!(
            std::fs::read_to_string(dir.join("HEAD")).unwrap(),
            "ref: refs/heads/feat/s\n"
        );
        for f in SNAPSHOT_DROPS {
            assert!(!dir.join(f).exists(), "{f}");
        }
        let config = std::fs::read_to_string(dir.join("config")).unwrap();
        assert!(!config.contains("fsmonitor") && config.contains("bare = true"));
        assert!(dir.starts_with(crate::config::home()));
        drop(snap);
        assert!(!dir.exists(), "the copy is left behind");

        // A hard link to another repository's file is refused.
        std::fs::hard_link(other.join("pack"), folder.join(".git/objects/linked")).unwrap();
        let err = snapshot(&folder, "feat/s").err().unwrap().to_string();
        assert!(err.contains("another hard link"), "{err}");
        assert!(!dir.exists(), "a refused copy is left behind");
    }

    #[test]
    fn the_snapshot_refuses_a_symlink_swapped_in_after_the_check() {
        let t = Tmp::new();
        let folder = t.0.join("b");
        std::fs::create_dir_all(folder.join(".git/objects/pack")).unwrap();
        std::fs::write(folder.join(".git/HEAD"), "ref: refs/heads/x\n").unwrap();
        std::fs::write(folder.join(".git/objects/pack/own.pack"), "mine").unwrap();
        std::fs::write(t.0.join("foreign"), "SECRET").unwrap();
        let foreign_dir = t.0.join("foreign-dir");
        std::fs::create_dir_all(&foreign_dir).unwrap();
        std::fs::write(foreign_dir.join("p"), "SECRET").unwrap();
        // (what is swapped, for what) once it has been checked
        let cases = [
            ("own.pack", t.0.join("foreign")),
            ("pack", foreign_dir.clone()),
        ];
        for (swapped, to) in cases {
            let (swapped_c, to_c) = (swapped.to_string(), to.clone());
            BEFORE_OPEN.with(|h| {
                *h.borrow_mut() = Some(Box::new(move |p: &Path| {
                    if p.file_name().is_some_and(|n| n == swapped_c.as_str()) {
                        let tmp = p.with_extension("swap");
                        std::os::unix::fs::symlink(&to_c, &tmp).unwrap();
                        if p.is_dir() {
                            std::fs::rename(p, p.with_extension("old")).unwrap();
                        }
                        std::fs::rename(&tmp, p).unwrap();
                    }
                }))
            });
            let got = snapshot(&folder, "feat/race");
            BEFORE_OPEN.with(|h| *h.borrow_mut() = None);
            let err = got.err().map(|e| e.to_string()).unwrap_or_default();
            assert!(err.contains("is a symlink"), "{swapped}: {err}");
            assert!(!crate::config::home()
                .join("self-improve/snapshots/feat-race")
                .exists());
            // Put it back.
            let pack = folder.join(".git/objects/pack");
            if swapped == "pack" {
                std::fs::remove_file(&pack).unwrap();
                std::fs::rename(pack.with_extension("old"), &pack).unwrap();
            } else {
                std::fs::remove_file(pack.join("own.pack")).unwrap();
                std::fs::write(pack.join("own.pack"), "mine").unwrap();
            }
        }
        // Untouched, it copies.
        let snap = snapshot(&folder, "feat/race").unwrap();
        assert_eq!(
            std::fs::read_to_string(snap.0.join("objects/pack/own.pack")).unwrap(),
            "mine"
        );
    }

    #[test]
    fn the_snapshot_has_a_size_cap() {
        let t = Tmp::new();
        let folder = t.0.join("b");
        std::fs::create_dir_all(folder.join(".git/objects")).unwrap();
        for i in 0..4 {
            std::fs::write(folder.join(format!(".git/objects/{i}")), "0123456789").unwrap();
        }
        // (bytes, entries, the error, if any)
        let cases = [
            (40, 5, None),
            (39, 5, Some("more than 512 MiB")),
            (100, 4, Some("more than 200000 files")),
        ];
        for (bytes, entries, want) in cases {
            let got = snapshot_within(&folder, "feat/cap", Budget { bytes, entries });
            match want {
                None => assert!(got.is_ok(), "{bytes} {entries}"),
                Some(w) => {
                    let err = got.err().unwrap().to_string();
                    assert!(err.contains(w), "{bytes} {entries}: {err}");
                }
            }
        }
        // A FIFO is refused, and opening it doesn't hang.
        let fifo = std::ffi::CString::new(
            folder
                .join(".git/objects/fifo")
                .as_os_str()
                .as_encoded_bytes(),
        )
        .unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        let err = snapshot(&folder, "feat/cap").err().unwrap().to_string();
        assert!(err.contains("isn't a file or folder"), "{err}");
    }

    /// A process that looks like `<name>`'s run to `run_alive`, in its own group.
    fn fake_run(name: &str) -> std::process::Child {
        use std::os::unix::process::CommandExt;
        Command::new("sh")
            .args(["-c", "sleep 30; :", "hook", "finished", name])
            .process_group(0)
            .spawn()
            .unwrap()
    }

    /// Kills what's left of a [`fake_run`]: its `sh` and the `sleep` under it.
    fn end_run(child: &mut std::process::Child) {
        unsafe { libc::killpg(child.id() as i32, libc::SIGKILL) };
        let _ = child.wait();
    }

    fn exits(child: &mut std::process::Child) -> bool {
        for _ in 0..20 {
            if child.try_wait().unwrap().is_some() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        false
    }

    #[test]
    fn the_guard_stops_a_run_not_on_the_key() {
        let not_billing = "not billing to the personal key";
        // (case, log, the run is still this pid's, stopped, state, result)
        let cases = [
            (
                "g-oauth",
                init_line("oauth"),
                true,
                true,
                "failed",
                "(oauth)",
            ),
            (
                "g-ok",
                init_line("apiKeyHelper"),
                true,
                false,
                "building",
                "",
            ),
            (
                "g-silent",
                String::new(),
                true,
                true,
                "failed",
                "(no init line)",
            ),
            ("g-later", init_line("oauth"), false, false, "building", ""),
            (
                "g-none",
                format!("{}\n{{\"type\":\"assistant\"}}", init_line("none")),
                true,
                true,
                "failed",
                "(none)",
            ),
        ];
        for (case, log, current, stopped, state, result) in cases {
            let b = Build::new(case);
            let mut child = fake_run(&b.agent.name);
            let pid = child.id() as i64;
            let stored = if current { pid } else { pid + 100_000 };
            b.engine.store.set_pid(&b.agent.name, stored).unwrap();
            let path = b.scratch.0.join("1.jsonl");
            std::fs::write(&path, format!("{log}\n")).unwrap();
            guard(
                &b.engine,
                &b.agent.name,
                &path,
                pid,
                std::time::Duration::from_millis(300),
            );
            let want = if result.is_empty() {
                String::new()
            } else {
                format!("{not_billing} {result}")
            };
            assert_eq!(b.last(), (state.to_string(), want), "{case}");
            assert_eq!(exits(&mut child), stopped, "{case}: process");
            if stopped {
                let a = b.engine.agent(&b.agent.name).unwrap();
                assert_eq!(a.run_state, "stopped", "{case}");
            }
            end_run(&mut child);
        }
    }
}
