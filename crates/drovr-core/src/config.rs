//! Configuration: `~/.config/drovr/config.toml` over built-in defaults.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub defaults: Defaults,
    pub claude: Claude,
    pub codex: Codex,
    pub opencode: OpenCode,
    pub permissions: Permissions,
    pub orchestrator: Orchestrator,
    pub commands: Commands,
    pub herdr: Herdr,
    pub jira: Source,
    pub confluence: Source,
    pub slack: Source,
    pub datadog: Datadog,
    pub memory: Memory,
    pub agent_queries: AgentQueries,
    pub reports: Reports,
    pub terminal: Terminal,
    pub notifications: Notifications,
    pub remote: Remote,
    pub workflow: Workflow,
    pub watch: Watch,
    pub review: Review,
    pub quick_wins: QuickWins,
    pub stages: Stages,
    pub retro: RetroConfig,
    pub insights: InsightsConfig,
    pub inbox: Inbox,
    pub self_improve: SelfImprove,
    pub context: Context,
    /// Effort by model: `"<model-id prefix>" = "<level>"`, the longest
    /// prefix winning, over each CLI's default effort.
    pub effort: std::collections::BTreeMap<String, String>,
}

/// How much context an agent may carry before drovr has it write a
/// checkpoint and continue in a fresh session.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Context {
    /// Checkpoint once context passes this share of the model's window, in
    /// percent (at most 90). 0 turns this limit off.
    pub limit_percent: u8,
    /// ...or this many tokens, whichever is first. 0 turns this limit off;
    /// both 0 turns automatic checkpoints off.
    pub limit_tokens: u64,
    /// Warn the agent mid-turn once it's this far toward the limit, in
    /// percent of the limit.
    pub warn_at_percent_of_limit: u8,
    /// Context windows, in tokens, for models a CLI doesn't report, by
    /// prefix of the model id. The longest matching prefix wins.
    pub windows: std::collections::BTreeMap<String, u64>,
    /// A ticket stage's own settings, by stage name. What a stage leaves out
    /// comes from the settings above; an agent with no stage uses those.
    pub stages: std::collections::BTreeMap<String, ContextOverride>,
}

/// One stage's context settings, each over `[context]`'s.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ContextOverride {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit_percent: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warn_at_percent_of_limit: Option<u8>,
}

impl Default for Context {
    fn default() -> Self {
        Context {
            limit_percent: 60,
            limit_tokens: 150_000,
            warn_at_percent_of_limit: 80,
            windows: Default::default(),
            stages: Default::default(),
        }
    }
}

/// Retros that turn into pull requests against drovr itself, built under a
/// separate personal profile.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SelfImprove {
    /// Your drovr checkout; empty turns `drovr_change` off.
    pub source_dir: String,
    /// The builder's model; empty for the harness default.
    pub model: String,
    /// The builder's effort; empty for its model's or Claude Code's.
    pub effort: String,
    /// The most one builder run may spend, in US dollars.
    pub max_budget_usd: f64,
    /// The commit author email for the builder.
    pub git_email: String,
    /// A path to an SSH key or a GPG key id.
    pub signing_key: String,
    /// `ssh` or `openpgp`.
    pub signing_format: String,
    /// The builder's own Claude config folder, apart from your work login.
    pub claude_config_dir: String,
}

impl Default for SelfImprove {
    fn default() -> Self {
        SelfImprove {
            source_dir: String::new(),
            model: String::new(),
            effort: String::new(),
            max_budget_usd: 10.0,
            git_email: String::new(),
            signing_key: String::new(),
            signing_format: "ssh".into(),
            claude_config_dir: "~/.local/share/drovr/self-improve/claude".into(),
        }
    }
}

/// The Insights view.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct InsightsConfig {
    /// What you mean to spend in a week, in US dollars; 0 for no target.
    pub weekly_target_usd: f64,
}

/// The retro you start from the timeline or Insights.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RetroConfig {
    /// The retro agent's model; empty for the default.
    pub model: String,
    /// The retro agent's effort; empty for its model's or its CLI's.
    pub effort: String,
    /// Where approved skill proposals are written.
    pub skills_dir: String,
    /// Hide a ticket from the picker once you've decided every proposal of
    /// its retros, until there's new work on it.
    pub hide_decided: bool,
}

impl Default for RetroConfig {
    fn default() -> Self {
        RetroConfig {
            model: String::new(),
            effort: String::new(),
            skills_dir: "~/.claude/skills".into(),
            hide_decided: true,
        }
    }
}

/// The ticket workflow's stages: each is an agent the group's lead spawns,
/// and you approve every handoff between them.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Stages {
    /// In order.
    pub order: Vec<String>,
    /// The model for each stage's agent; a stage that isn't listed (or is
    /// empty) uses the harness's default.
    pub models: std::collections::BTreeMap<String, String>,
    /// The effort for each stage's agent; a stage that isn't listed uses its
    /// model's or its CLI's.
    pub efforts: std::collections::BTreeMap<String, String>,
    /// The build stage also checkpoints once its session has cost this many
    /// dollars; its context limit is `[context]`. 0 turns this off.
    pub build_checkpoint_usd: f64,
    /// Remove stopped stage agents when the last stage's handoff is
    /// approved. Their sessions and the record stay.
    pub tidy_on_close: bool,
    /// Pair each build agent with a reviewer (`<builder>-review`) that runs
    /// alongside it in the same folder, can't edit files, and sends the
    /// builder its findings and proposed diffs. Its model is
    /// `models.review`.
    pub review: bool,
    /// A SKILL.md the reviewers follow; empty, they review on their own.
    pub review_skill: String,
}

impl Default for Stages {
    fn default() -> Self {
        Stages {
            order: ["triage", "research", "blueprint", "build", "close"]
                .map(String::from)
                .to_vec(),
            models: Default::default(),
            efforts: Default::default(),
            build_checkpoint_usd: 15.0,
            tidy_on_close: true,
            review: false,
            review_skill: String::new(),
        }
    }
}

impl Stages {
    /// The stage after `stage`, if any.
    pub fn next(&self, stage: &str) -> Option<&str> {
        let i = self.order.iter().position(|s| s == stage)?;
        self.order.get(i + 1).map(String::as_str)
    }

    pub fn model(&self, stage: &str) -> &str {
        self.models.get(stage).map(String::as_str).unwrap_or("")
    }

    pub fn effort(&self, stage: &str) -> &str {
        self.efforts.get(stage).map(String::as_str).unwrap_or("")
    }
}

/// The stage of a build agent's reviewer. It isn't in `stages.order`: it
/// runs alongside the build stage and never hands off.
pub const REVIEW: &str = "review";

/// A build agent's reviewer's name: `<builder>-review`, the builder's part
/// cut so it fits the 40-character limit.
pub fn reviewer_name(builder: &str) -> String {
    let suffix = format!("-{REVIEW}");
    let keep = 40 - suffix.len();
    let base: String = builder.chars().take(keep).collect();
    format!("{}{suffix}", base.trim_end_matches(['-', '_']))
}

/// The ticket workflow, as a whole: the record of each ticket's work and
/// its timeline, and what's built on them. Off, drovr works as it did
/// before: nothing is recorded, agents don't get `record_decision`, and
/// the app shows no timeline. Records already written stay on disk.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Workflow {
    pub enabled: bool,
}

/// The watcher, part of the ticket workflow: it keeps the status of your
/// sprint's tickets (through the Jira `command` or `rest` provider) and of
/// their pull requests (through `gh`), without an agent.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Watch {
    /// The tickets to follow.
    pub jql: String,
    /// Where to look for PRs: `owner/repo`, or `owner/*` for all of an
    /// owner's repos. A PR belongs to a ticket when its title has the key.
    pub github_repos: Vec<String>,
    pub jira_poll_secs: u64,
    pub pr_poll_secs: u64,
    /// The GitHub CLI.
    pub gh: String,
    /// What to do when something changes: `wake` the agent that owns the
    /// work, `ask` you in the Inbox first, or `ignore` it (it's still in the
    /// record).
    pub rules: Rules,
    /// The PR triggers the group's lead also hears about, as a short status,
    /// when someone else owns the PR.
    pub lead_copy: Vec<String>,
    /// When a ticket's PR merges, also draft moving the ticket with this
    /// transition (`{transition}` in `jira.transition_cmd`; for twg, its
    /// id); empty drafts only a comment.
    pub merged_transition: String,
    /// When you dispatch a ticket, move it with this transition (e.g. the
    /// one to In Progress) straight away; empty leaves it where it is.
    pub dispatch_transition: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Rules {
    /// A PR's checks finished and some failed.
    pub ci_failed: String,
    /// A PR's checks went from pending or failing to passing.
    pub ci_passed: String,
    /// A reviewer requested changes.
    pub changes_requested: String,
    /// Green and mergeable with no review decision yet: waiting on a review.
    pub ready_for_review: String,
    /// A new review or review comments, without a change request.
    pub new_review: String,
    /// The PR has merge conflicts.
    pub conflict: String,
    /// Approved, checks green, no conflicts: ready to merge.
    pub approved_green: String,
    pub merged: String,
    /// Closed without merging.
    pub pr_closed: String,
    /// The ticket's status, assignee or comments changed, or it left the sprint.
    pub jira_changed: String,
}

impl Default for Rules {
    fn default() -> Self {
        let s = |v: &str| v.to_string();
        Rules {
            ci_failed: s("wake"),
            ci_passed: s("wake"),
            changes_requested: s("wake"),
            ready_for_review: s("ask"),
            new_review: s("wake"),
            conflict: s("wake"),
            approved_green: s("ask"),
            merged: s("ask"),
            pr_closed: s("ask"),
            jira_changed: s("ask"),
        }
    }
}

impl Rules {
    /// The action for a trigger: `wake`, `ask` or `ignore`.
    pub fn action(&self, trigger: &str) -> &str {
        match trigger {
            "ci_failed" => &self.ci_failed,
            "ci_passed" => &self.ci_passed,
            "changes_requested" => &self.changes_requested,
            "ready_for_review" => &self.ready_for_review,
            "new_review" => &self.new_review,
            "conflict" => &self.conflict,
            "approved_green" => &self.approved_green,
            "merged" => &self.merged,
            "pr_closed" => &self.pr_closed,
            "jira_changed" => &self.jira_changed,
            _ => "ignore",
        }
    }
}

impl Default for Watch {
    fn default() -> Self {
        Watch {
            jql: "assignee = currentUser() AND sprint in openSprints() ORDER BY updated DESC"
                .into(),
            github_repos: vec![],
            jira_poll_secs: 300,
            pr_poll_secs: 120,
            gh: "gh".into(),
            rules: Rules::default(),
            lead_copy: [
                "ci_passed",
                "new_review",
                "conflict",
                "approved_green",
                "merged",
            ]
            .map(String::from)
            .to_vec(),
            merged_transition: String::new(),
            dispatch_transition: String::new(),
        }
    }
}

/// Finding PRs that need your review: links posted in Slack channels, and
/// GitHub review requests to your teams. Off until a channel or team is set.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Review {
    /// Channels to watch for GitHub PR links, e.g. `#sre-reviews`.
    pub slack_channels: Vec<String>,
    /// Teams whose review requests to follow, as `org/team`.
    pub github_teams: Vec<String>,
    /// How often to look, in seconds; 0 is off.
    pub poll_secs: u64,
    /// Start a reviewer without asking.
    pub auto_dispatch: bool,
    /// Remove a reviewer once its PR merges or closes.
    pub remove_when_closed: bool,
    /// Where local clones live; empty is `defaults.cwd`.
    pub repos_dir: String,
    /// Only offer and dispatch PRs in these GitHub owners (orgs or users),
    /// case-insensitive; empty is any.
    pub owners: Vec<String>,
}

impl Review {
    /// Whether PRs in this owner may be offered and reviewed.
    pub fn allows(&self, owner: &str) -> bool {
        self.owners.is_empty() || self.owners.iter().any(|o| o.eq_ignore_ascii_case(owner))
    }
}

impl Default for Review {
    fn default() -> Self {
        Review {
            slack_channels: vec![],
            github_teams: vec![],
            poll_secs: 600,
            auto_dispatch: false,
            remove_when_closed: true,
            repos_dir: String::new(),
            owners: vec![],
        }
    }
}

/// Small problems an agent spots outside its task and hands off.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct QuickWins {
    /// Offer the quick-win tool to agents (also needs `workflow.enabled`).
    pub enabled: bool,
    /// Where a large win goes by default: `group` or `solo`.
    pub large_default: String,
}

impl Default for QuickWins {
    fn default() -> Self {
        QuickWins {
            enabled: true,
            large_default: "group".into(),
        }
    }
}

/// One auto memory for every Claude Code agent (see `memory.rs`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Memory {
    /// The auto memory folder every Claude Code agent reads, wherever it
    /// works; leads and solo agents write it, and workers send theirs to
    /// their lead. Empty: Claude Code's own memory per project.
    pub dir: String,
}

/// Datadog through the `pup` CLI.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Datadog {
    /// Agents query Datadog with pup: a read-only pup command runs without
    /// asking (drovr adds `--read-only`), and writes come to you.
    pub pup: bool,
    /// Your Datadog site when it isn't US1, e.g. "us5.datadoghq.com". Passed
    /// to agents as `DD_SITE`, which the app doesn't get from your shell.
    pub site: String,
}

/// macOS notifications from the app.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Notifications {
    /// Notify when something new lands in the Inbox while drovr isn't the
    /// app you're using. The Dock badge shows the Inbox count either way.
    pub enabled: bool,
}

impl Default for Notifications {
    fn default() -> Self {
        Notifications { enabled: true }
    }
}

/// The phone page: a small web server for the Inbox, agents, reports and
/// code review, and push notifications through ntfy.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Remote {
    /// Serve the page while the app runs (or `drovr serve` without it).
    pub enabled: bool,
    /// The address and port it listens on. `0.0.0.0` is every network the
    /// Mac is on; a Tailscale address keeps it to your tailnet.
    pub bind: String,
    /// The access token. Empty: drovr makes one and keeps it in
    /// `remote-token` in its data folder.
    pub token: String,
    /// How your phone reaches the page, e.g. `http://my-mac.tail1234.ts.net:7979`.
    /// Used for the link `drovr remote` prints and in push notifications.
    /// Empty: this Mac's `.local` name and the port.
    pub public_url: String,
    /// The ntfy topic push notifications go to; empty turns them off. Anyone
    /// who knows it can read them, so make it hard to guess.
    pub ntfy_topic: String,
    /// The ntfy server.
    pub ntfy_server: String,
    /// An environment variable holding an ntfy access token, for a protected
    /// topic or your own server.
    pub ntfy_token_env: String,
    /// Put the agent and the item's title in notifications. False sends
    /// only that something is waiting.
    pub push_details: bool,
    /// Serve HTTPS with this certificate: a PEM file with the certificate
    /// and its chain (Let's Encrypt's `fullchain.pem`). Set with `tls_key`.
    pub tls_cert: String,
    /// The certificate's private key, a PEM file (`privkey.pem`).
    pub tls_key: String,
}

impl Remote {
    /// The certificate and key files when HTTPS is on: both set, `~` expanded.
    pub fn tls_files(&self) -> anyhow::Result<Option<(PathBuf, PathBuf)>> {
        match (self.tls_cert.trim(), self.tls_key.trim()) {
            ("", "") => Ok(None),
            ("", _) | (_, "") => {
                anyhow::bail!("set both remote.tls_cert and remote.tls_key, or neither")
            }
            (cert, key) => Ok(Some((expand_tilde(cert).into(), expand_tilde(key).into()))),
        }
    }

    /// `https` when a certificate is set, else `http`.
    pub fn scheme(&self) -> &'static str {
        if self.tls_cert.trim().is_empty() || self.tls_key.trim().is_empty() {
            "http"
        } else {
            "https"
        }
    }
}

impl Default for Remote {
    fn default() -> Self {
        Remote {
            enabled: false,
            bind: "0.0.0.0:7979".into(),
            token: String::new(),
            public_url: String::new(),
            ntfy_topic: String::new(),
            ntfy_server: "https://ntfy.sh".into(),
            ntfy_token_env: String::new(),
            push_details: true,
            tls_cert: String::new(),
            tls_key: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Defaults {
    /// "headless" runs `claude -p` processes drovr owns; "herdr" runs
    /// interactive Claude Code or OpenCode sessions in herdr panes.
    pub backend: String,
    /// The CLI new agents run with: "claude" (Claude Code), "opencode"
    /// (OpenCode) or "codex" (headless only).
    pub harness: String,
    /// Directory new agents and groups start in when none is given.
    pub cwd: String,
    pub model: String,
    /// Claude Code's effort (`--effort`); empty for its own default.
    pub effort: String,
    pub permission_mode: String,
    /// Give each agent its own git worktree so parallel agents don't collide.
    pub worktrees: bool,
    /// Re-prompt idle agents when a message or an answer arrives for them.
    pub auto_wake: bool,
    pub max_budget_usd: f64,
    /// Restart headless runs that a reboot or crash interrupted, as soon as
    /// drovr notices. Off: they wait for you as "interrupted".
    pub auto_resume: bool,
    /// Tools drovr agents may never use, e.g. ["Artifact"] so reports
    /// stay in drovr instead of being published elsewhere.
    pub disallowed_tools: Vec<String>,
    /// Files whose contents go into every agent's system prompt, after
    /// drovr's own instructions (`~` allowed). Edits apply on each agent's
    /// next run.
    pub instructions: Vec<String>,
    /// What agents call you ("Notes from Izz", "Izz answered #3"). Empty:
    /// "the human", so a shared config names nobody.
    pub your_name: String,
    /// Flag an agent in the app once its runs have cost more than this, in
    /// US dollars at API list prices. 0 turns it off.
    pub cost_warning_usd: f64,
    /// Copy text to the clipboard as soon as you select it in an agent's
    /// output. `terminal.copy_on_select` does the same for the terminal.
    pub copy_on_select: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Claude {
    pub command: String,
    pub extra_args: Vec<String>,
}

/// OpenAI's Codex CLI, for agents started with harness "codex".
/// Codex has no permission prompt drovr can answer, so its
/// agents run in Codex's sandbox and bring anything outside it to the Inbox
/// with `propose_command`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Codex {
    pub command: String,
    /// Empty: Codex's own default model.
    pub model: String,
    /// `model_reasoning_effort`; empty for Codex's own.
    pub effort: String,
    /// read-only, workspace-write or danger-full-access.
    pub sandbox: String,
    pub extra_args: Vec<String>,
}

impl Default for Codex {
    fn default() -> Self {
        Codex {
            command: "codex".into(),
            model: String::new(),
            effort: String::new(),
            sandbox: "workspace-write".into(),
            extra_args: vec![],
        }
    }
}

/// OpenCode (`opencode`), for agents started with harness "opencode".
/// drovr's MCP server, system prompt and permission prompt reach it through
/// an OpenCode config file and plugin drovr writes for each agent, so your
/// own `opencode.json` still applies.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct OpenCode {
    pub command: String,
    /// `provider/model`, e.g. `anthropic/claude-sonnet-5-5`. Empty:
    /// OpenCode's own default (`model` in its config).
    pub model: String,
    /// The model's variant (`-m model#variant`); empty for its default.
    pub effort: String,
    /// The OpenCode agent to run as (`--agent`). Empty: its default agent.
    pub agent: String,
    pub extra_args: Vec<String>,
}

impl Default for OpenCode {
    fn default() -> Self {
        OpenCode {
            command: "opencode".into(),
            model: String::new(),
            effort: String::new(),
            agent: String::new(),
            extra_args: vec![],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Permissions {
    /// Tools headless agents may use without asking. A trailing `*` matches a
    /// prefix, and `Tool(glob)` allows a tool only for the files the glob
    /// matches (`Write(~/.claude/plans/**)`). Anything else becomes a
    /// permission request in the Inbox.
    /// `WebFetch` isn't here by default: with `Read` it would let an agent
    /// misled by a ticket or Slack message send your files anywhere.
    pub auto_allow: Vec<String>,
    pub wait_seconds: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Orchestrator {
    /// Let orchestrators spawn workers without asking first.
    pub auto_spawn: bool,
    pub max_workers: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Commands {
    pub timeout_seconds: u64,
}

/// herdr CLI templates. `{name}` placeholders are shell-quoted on substitution,
/// so the templates can be adjusted to whatever herdr version is installed.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Herdr {
    pub command: String,
    /// With `--current`, drovr splits the pane it was started in, or else the
    /// focused pane, found with `list`.
    pub split: String,
    /// Opens the pane an agent starts in: `{cwd}` and the agent's `{name}`.
    pub agent_pane: String,
    /// Lists panes as JSON.
    pub list: String,
    /// Starts Claude Code in a pane. `{args}` is inserted already shell-quoted.
    pub start: String,
    pub run: String,
    pub prompt: String,
    pub read: String,
    pub stop: String,
    pub get: String,
    /// Shows a running agent's pane. `{target}` is the pane.
    pub focus: String,
    /// Starts herdr where you can see it, for when drovr needs a pane and no
    /// herdr is running: e.g. an iTerm window running herdr. drovr then waits
    /// for it and carries on. It has to return at once (`open`, `osascript`,
    /// or `&`): a command that runs herdr in the foreground blocks drovr until
    /// it times out. Empty: you start herdr yourself.
    pub launch: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Source {
    /// "agent" (ask Claude to use its MCP), "rest" (Atlassian / Slack API) or
    /// "command" (any CLI such as twg that prints JSON).
    pub provider: String,
    pub base_url: String,
    pub email: String,
    pub token_env: String,
    /// Command templates for the "command" provider: `{key}`, `{id}`, `{query}`.
    pub get_cmd: String,
    pub search_cmd: String,
    /// Jira only, for drafts you approve (ticket workflow): post a comment
    /// (`{key}`, `{id}`, `{body}`) and move a ticket (`{key}`,
    /// `{transition}`, `{fields}`).
    pub comment_cmd: String,
    pub transition_cmd: String,
    pub default_query: String,
    /// Confluence only: pages agents propose and you approve, saved as
    /// drafts. Read a page or folder (`{id}`: an ID or URL), update a page's
    /// draft (`{id}`, `{token}`, `{title}`, `{file}`) and create a draft page
    /// (`{space}`, `{parent}`, `{title}`, `{file}`).
    pub page_get_cmd: String,
    pub page_update_cmd: String,
    pub page_create_cmd: String,
    /// Jira only: the skill agents follow to write a ticket they create for
    /// their own task (the New agent dialog's "Create a Jira ticket").
    pub ticket_skill: String,
}

/// HTML reports for the human. A group's reports go in `<dir>/<group>/`,
/// a solo agent's in `<dir>` itself.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Reports {
    pub dir: String,
    /// Move top-level entries of the plans folder whose newest file is older
    /// than this many days into `archive/`; 0 never archives.
    pub archive_after_days: u32,
}

impl Default for Reports {
    fn default() -> Self {
        Reports {
            dir: "~/.claude/plans".into(),
            archive_after_days: 0,
        }
    }
}

/// The Inbox's housekeeping.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Inbox {
    /// Delete resolved items older than this many days; 0 never deletes.
    pub keep_days: u32,
}

/// The terminal panel under an agent's output.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Terminal {
    /// Shell to run; empty means `$SHELL`, else `/bin/zsh`.
    pub shell: String,
    /// CSS font family; empty means the app's monospace font. Set it to a
    /// Nerd Font (e.g. "MesloLGS NF") if your prompt uses its symbols.
    pub font_family: String,
    pub font_size: u32,
    /// Let the Option key send Meta (Esc+), like iTerm2's "Esc+" setting.
    pub option_as_meta: bool,
    /// Copy text to the clipboard as soon as you select it, like iTerm2's
    /// "Copy to pasteboard on selection".
    pub copy_on_select: bool,
}

impl Default for Terminal {
    fn default() -> Self {
        Terminal {
            shell: String::new(),
            font_family: String::new(),
            font_size: 13,
            option_as_meta: false,
            copy_on_select: true,
        }
    }
}

impl Terminal {
    pub fn shell(&self) -> String {
        if !self.shell.trim().is_empty() {
            return expand_tilde(self.shell.trim());
        }
        std::env::var("SHELL")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "/bin/zsh".into())
    }
}

impl Reports {
    pub fn path(&self) -> PathBuf {
        PathBuf::from(expand_tilde(&self.dir))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentQueries {
    /// The CLI lookups run with; empty follows `defaults.harness`.
    pub harness: String,
    /// Model for lookups. Fetching and formatting tickets doesn't need a big
    /// model, and a small one answers several times faster. Unset: Haiku on
    /// Claude Code, the CLI's configured model on others. Empty: the CLI's
    /// default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Effort for lookups. Unset: `low` on Claude Code, which skips the
    /// thinking a lookup doesn't need, and none on others. Empty: the CLI's
    /// default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub timeout_seconds: u64,
    /// Extra tools lookups may use without asking, beyond the read-only MCP
    /// tools drovr recognises by name. A trailing `*` matches a prefix.
    pub auto_allow: Vec<String>,
    /// MCP servers whose read-only tools lookups may use, matched as part of
    /// the server's name (`atlassian` matches `claude_ai_Atlassian`). Empty:
    /// any server.
    pub servers: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            defaults: Defaults::default(),
            claude: Claude::default(),
            codex: Codex::default(),
            opencode: OpenCode::default(),
            permissions: Permissions::default(),
            orchestrator: Orchestrator::default(),
            commands: Commands::default(),
            herdr: Herdr::default(),
            jira: Source {
                token_env: "JIRA_API_TOKEN".into(),
                default_query:
                    "assignee = currentUser() AND statusCategory != Done ORDER BY updated DESC"
                        .into(),
                ..Source::default()
            },
            confluence: Source {
                token_env: "JIRA_API_TOKEN".into(),
                ..Source::default()
            },
            slack: Source {
                token_env: "SLACK_USER_TOKEN".into(),
                ..Source::default()
            },
            agent_queries: AgentQueries::default(),
            reports: Reports::default(),
            terminal: Terminal::default(),
            notifications: Notifications::default(),
            remote: Remote::default(),
            datadog: Datadog::default(),
            memory: Memory::default(),
            workflow: Workflow::default(),
            watch: Watch::default(),
            review: Review::default(),
            quick_wins: QuickWins::default(),
            stages: Stages::default(),
            effort: Default::default(),
            retro: RetroConfig::default(),
            insights: InsightsConfig::default(),
            inbox: Inbox::default(),
            self_improve: SelfImprove::default(),
            context: Context::default(),
        }
    }
}

impl Default for Defaults {
    fn default() -> Self {
        Defaults {
            backend: "headless".into(),
            harness: "claude".into(),
            cwd: String::new(),
            model: String::new(),
            effort: String::new(),
            permission_mode: "acceptEdits".into(),
            worktrees: false,
            auto_wake: true,
            max_budget_usd: 0.0,
            disallowed_tools: vec![],
            instructions: vec![],
            auto_resume: false,
            your_name: String::new(),
            cost_warning_usd: 10.0,
            copy_on_select: true,
        }
    }
}

impl Default for Claude {
    fn default() -> Self {
        Claude {
            command: "claude".into(),
            extra_args: vec![],
        }
    }
}

impl Default for Permissions {
    fn default() -> Self {
        Permissions {
            auto_allow: [
                "Read",
                "Glob",
                "Grep",
                "LS",
                "TodoWrite",
                "WebSearch",
                "mcp__drovr__*",
            ]
            .map(String::from)
            .to_vec(),
            wait_seconds: 900,
        }
    }
}

impl Default for Orchestrator {
    fn default() -> Self {
        Orchestrator {
            auto_spawn: true,
            max_workers: 6,
        }
    }
}

impl Default for Commands {
    fn default() -> Self {
        Commands {
            timeout_seconds: 600,
        }
    }
}

impl Default for Herdr {
    fn default() -> Self {
        Herdr {
            command: "herdr".into(),
            split: "{herdr} pane split --current --direction right --cwd {cwd} --no-focus".into(),
            agent_pane: "{herdr} tab create --cwd {cwd} --label {name} --no-focus".into(),
            list: "{herdr} pane list".into(),
            start:
                "{herdr} agent start {name} --kind {kind} --pane {pane} --timeout 60000 -- {args}"
                    .into(),
            run: "{herdr} pane run {pane} {cmd}".into(),
            prompt: "{herdr} agent prompt {target} {text}".into(),
            read: "{herdr} agent read {target} --source recent-unwrapped --lines {lines}".into(),
            stop: "{herdr} pane close {pane}".into(),
            get: "{herdr} agent get {target}".into(),
            focus: "{herdr} agent focus {target}".into(),
            launch: String::new(),
        }
    }
}

impl Default for Source {
    fn default() -> Self {
        Source {
            provider: "agent".into(),
            base_url: String::new(),
            email: String::new(),
            token_env: String::new(),
            get_cmd: String::new(),
            search_cmd: String::new(),
            comment_cmd: String::new(),
            transition_cmd: String::new(),
            default_query: String::new(),
            page_get_cmd: String::new(),
            page_update_cmd: String::new(),
            page_create_cmd: String::new(),
            ticket_skill: String::new(),
        }
    }
}

impl Default for AgentQueries {
    fn default() -> Self {
        AgentQueries {
            harness: String::new(),
            model: None,
            effort: None,
            timeout_seconds: 180,
            auto_allow: vec![],
            servers: vec![],
        }
    }
}

fn env_path(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

pub fn user_home() -> PathBuf {
    env_path("HOME").unwrap_or_else(|| PathBuf::from("."))
}

/// Where drovr keeps its database and agent run logs.
pub fn home() -> PathBuf {
    let dir = data_dir();
    let _ = std::fs::create_dir_all(&dir);
    dir
}

#[cfg(not(test))]
fn data_dir() -> PathBuf {
    env_path("DROVR_HOME").unwrap_or_else(|| user_home().join(".local/share/drovr"))
}

/// Unit tests stay out of the real data folder, even with `DROVR_HOME` set.
#[cfg(test)]
fn data_dir() -> PathBuf {
    std::env::temp_dir().join(format!("drovr-test-home-{}", std::process::id()))
}

pub fn config_path() -> PathBuf {
    env_path("DROVR_CONFIG").unwrap_or_else(|| {
        env_path("XDG_CONFIG_HOME")
            .unwrap_or_else(|| user_home().join(".config"))
            .join("drovr/config.toml")
    })
}

pub fn parse(text: &str) -> anyhow::Result<Config> {
    let mut cfg: Config = toml::from_str(text)?;
    // Before `[context]`, the build stage's own token limit.
    let raw: toml::Value = toml::from_str(text)?;
    let set = |table: &str, key: &str| raw.get(table).and_then(|t| t.get(key)).cloned();
    if set("context", "limit_tokens").is_none() {
        if let Some(old) = set("stages", "build_checkpoint_tokens").and_then(|v| v.as_integer()) {
            cfg.context.limit_tokens = old.max(0) as u64;
        }
    }
    if cfg.context.limit_percent > 90 {
        anyhow::bail!(
            "context.limit_percent is {}; it can be at most 90, so drovr checkpoints before the CLI compacts",
            cfg.context.limit_percent
        );
    }
    for (stage, o) in &cfg.context.stages {
        if let Some(p) = o.limit_percent.filter(|p| *p > 90) {
            anyhow::bail!("context.stages.{stage}.limit_percent is {p}; it can be at most 90, so drovr checkpoints before the CLI compacts");
        }
    }
    Ok(cfg)
}

pub fn to_toml(v: &serde_json::Value) -> anyhow::Result<String> {
    Ok(toml::to_string_pretty(v)?)
}

impl Config {
    pub fn load() -> anyhow::Result<Config> {
        let path = config_path();
        if !path.exists() {
            return Ok(Config::default());
        }
        let text = std::fs::read_to_string(&path)?;
        parse(&text).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))
    }

    /// Whether `to` means you: `human` (how drovr stores it), `the_human`,
    /// `the human`, `the-human`, `me`, `user`, or your name, in any case.
    pub fn is_you(&self, to: &str) -> bool {
        let t = to
            .trim()
            .trim_start_matches('@')
            .to_lowercase()
            .replace(['_', '-'], " ");
        matches!(
            t.as_str(),
            "human" | "the human" | "me" | "user" | "the user"
        ) || t == self.your_name().to_lowercase()
    }

    /// How a stored sender or recipient reads: `human` becomes your name.
    pub fn display_name(&self, who: &str) -> String {
        if who == "human" {
            self.your_name()
        } else {
            who.to_string()
        }
    }

    /// The name agents use for you.
    pub fn your_name(&self) -> String {
        let configured = self.defaults.your_name.trim();
        if !configured.is_empty() {
            return configured.to_string();
        }
        "the human".into()
    }

    pub fn default_cwd(&self) -> String {
        if self.defaults.cwd.is_empty() {
            user_home().display().to_string()
        } else {
            expand_tilde(&self.defaults.cwd)
        }
    }
}

/// `~` and `~/…` are your home folder. `~name` is left alone: it means
/// another user's home, not a folder in yours.
pub fn expand_tilde(path: &str) -> String {
    match path.strip_prefix("~") {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            format!("{}{rest}", user_home().display())
        }
        _ => path.to_string(),
    }
}

/// The tool agents call to bring you a decision: `ask_izz` for "Izz", or
/// `ask_human` when drovr doesn't know your name.
pub fn ask_tool(you: &str) -> String {
    let mut slug = String::new();
    for c in you.trim().to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.ends_with('_') {
            slug.push('_');
        }
    }
    let slug: String = slug.trim_matches('_').chars().take(40).collect();
    if you == "the human" || slug.is_empty() {
        "ask_human".into()
    } else {
        format!("ask_{slug}")
    }
}

/// Text agents read, with "the human" as your name and `ask_human` as your
/// ask tool. Unchanged when drovr doesn't know your name.
pub fn personalize(text: &str, you: &str) -> String {
    if you == "the human" {
        return text.to_string();
    }
    let handle = ask_tool(you).trim_start_matches("ask_").to_string();
    text.replace("ask_human", &ask_tool(you))
        .replace(
            "`human` to message the human you work for",
            &format!("`{handle}` to message {you}"),
        )
        .replace("a human supervises", &format!("{you} supervises"))
        .replace("the human's", &format!("{you}'s"))
        .replace("the human", you)
}

#[cfg(test)]
mod tests {
    use super::Config;

    #[test]
    fn quick_wins_config_defaults_and_parses() {
        let c = Config::default();
        assert!(c.quick_wins.enabled);
        assert_eq!(c.quick_wins.large_default, "group");
        let c: Config = toml::from_str("[quick_wins]\nlarge_default = \"solo\"").unwrap();
        assert!(c.quick_wins.enabled);
        assert_eq!(c.quick_wins.large_default, "solo");
    }

    #[test]
    fn context_defaults() {
        let c = Config::default();
        assert_eq!(c.context.limit_percent, 60);
        assert_eq!(c.context.limit_tokens, 150_000);
        assert_eq!(c.context.warn_at_percent_of_limit, 80);
    }

    #[test]
    fn the_old_build_checkpoint_tokens_sets_the_context_limit() {
        let c = super::parse("[stages]\nbuild_checkpoint_tokens = 90000\n").unwrap();
        assert_eq!(c.context.limit_tokens, 90_000);
        let c = super::parse(
            "[stages]\nbuild_checkpoint_tokens = 90000\n[context]\nlimit_tokens = 120000\n",
        )
        .unwrap();
        assert_eq!(c.context.limit_tokens, 120_000);
    }

    #[test]
    fn a_stage_can_override_the_context_budget() {
        let c = super::parse(
            "[context]\nlimit_tokens = 150000\n[context.stages.research]\nlimit_percent = 0\nlimit_tokens = 0\n[context.stages.build]\nlimit_tokens = 300000\n",
        )
        .unwrap();
        let research = &c.context.stages["research"];
        assert_eq!(
            (research.limit_percent, research.limit_tokens),
            (Some(0), Some(0))
        );
        let build = &c.context.stages["build"];
        assert_eq!(
            (
                build.limit_percent,
                build.limit_tokens,
                build.warn_at_percent_of_limit
            ),
            (None, Some(300_000), None)
        );
        let err = super::parse("[context.stages.build]\nlimit_percent = 95\n").unwrap_err();
        assert!(
            err.to_string()
                .contains("context.stages.build.limit_percent"),
            "{err}"
        );
    }

    #[test]
    fn efforts_are_read_from_every_place_a_model_is_set() {
        let c = super::parse(
            "[defaults]\neffort = \"high\"\n[opencode]\neffort = \"low\"\n[codex]\neffort = \"medium\"\n\
             [stages.efforts]\nresearch = \"xhigh\"\n[retro]\neffort = \"max\"\n[self_improve]\neffort = \"low\"\n\
             [effort]\n\"gpt-6.2-sol\" = \"xhigh\"\n",
        )
        .unwrap();
        assert_eq!(
            (
                c.defaults.effort.as_str(),
                c.opencode.effort.as_str(),
                c.codex.effort.as_str()
            ),
            ("high", "low", "medium")
        );
        assert_eq!(c.stages.effort("research"), "xhigh");
        assert_eq!(c.stages.effort("build"), "");
        assert_eq!(
            (c.retro.effort.as_str(), c.self_improve.effort.as_str()),
            ("max", "low")
        );
        assert_eq!(c.effort["gpt-6.2-sol"], "xhigh");
        let d = super::parse("").unwrap();
        assert!(d.effort.is_empty() && d.defaults.effort.is_empty());
    }

    #[test]
    fn a_context_percent_over_90_is_refused() {
        let err = super::parse("[context]\nlimit_percent = 95\n").unwrap_err();
        assert!(err.to_string().contains("context.limit_percent"), "{err}");
        assert!(super::parse("[context]\nlimit_percent = 90\n").is_ok());
    }

    #[test]
    fn names_a_builders_reviewer_within_the_limit() {
        assert_eq!(super::reviewer_name("g-api"), "g-api-review");
        let long = "g-a-very-long-builder-name-that-hits-40c";
        assert_eq!(long.len(), 40);
        let r = super::reviewer_name(long);
        assert_eq!(r, "g-a-very-long-builder-name-that-h-review");
        // A cut that ends on a dash doesn't double it.
        assert_eq!(
            super::reviewer_name("g-a-very-long-builder-name-that-x-yyyyyy"),
            "g-a-very-long-builder-name-that-x-review"
        );
        assert_eq!(
            super::reviewer_name("g-a-very-long-builder-name-that--yyyyyy"),
            "g-a-very-long-builder-name-that-review"
        );
        assert!(r.len() <= 40 && r != long);
        let off = Config::default();
        assert!(!off.stages.review);
        assert!(!off.stages.order.iter().any(|s| s == super::REVIEW));
    }

    #[test]
    fn tests_never_use_the_real_data_folder() {
        let home = super::home();
        assert!(home.starts_with(std::env::temp_dir()), "{home:?}");
    }

    #[test]
    fn recognises_the_human() {
        let mut cfg = Config::default();
        // Unset, drovr names nobody.
        assert_eq!(cfg.your_name(), "the human");
        assert_eq!(super::ask_tool(&cfg.your_name()), "ask_human");
        cfg.defaults.your_name = "Izz".into();
        for to in [
            "human",
            "the_human",
            "the human",
            "The-Human",
            "@human",
            "me",
            "user",
            "Izz",
            "izz",
        ] {
            assert!(cfg.is_you(to), "{to}");
        }
        for to in ["humane", "pay-api-lead", "@group", "orchestrator"] {
            assert!(!cfg.is_you(to), "{to}");
        }
        assert_eq!(cfg.display_name("human"), "Izz");
        assert_eq!(cfg.display_name("pay-api-lead"), "pay-api-lead");
        assert!(cfg.is_you("izz"));
    }

    #[test]
    fn lookup_settings_tell_unset_from_empty() {
        let q = super::parse("").unwrap().agent_queries;
        assert_eq!((q.model, q.effort), (None, None));
        let q = super::parse("[agent_queries]\nmodel = \"\"\neffort = \"\"\n")
            .unwrap()
            .agent_queries;
        assert_eq!((q.model, q.effort), (Some("".into()), Some("".into())));
        // Settings shows the effective config as TOML, which has no null.
        let shown = serde_json::to_value(super::Config::default()).unwrap();
        super::to_toml(&shown).unwrap();
    }

    #[test]
    fn self_improve_defaults() {
        let c = super::parse("").unwrap().self_improve;
        assert_eq!(c.source_dir, "");
        assert_eq!(c.model, "");
        assert_eq!(c.max_budget_usd, 10.0);
        assert_eq!(c.git_email, "");
        assert_eq!(c.signing_key, "");
        assert_eq!(c.signing_format, "ssh");
        assert_eq!(
            c.claude_config_dir,
            "~/.local/share/drovr/self-improve/claude"
        );
    }

    #[test]
    fn self_improve_parses() {
        let c =
            super::parse("[self_improve]\nsource_dir = \"~/src/drovr\"\nmax_budget_usd = 2.5\n")
                .unwrap()
                .self_improve;
        assert_eq!(c.source_dir, "~/src/drovr");
        assert_eq!(c.max_budget_usd, 2.5);
        assert_eq!(c.signing_format, "ssh");
    }

    #[test]
    fn names_the_ask_tool_after_you() {
        use super::{ask_tool, personalize};
        assert_eq!(ask_tool("Izz"), "ask_izz");
        assert_eq!(ask_tool("Mary Jo"), "ask_mary_jo");
        assert_eq!(ask_tool("José"), "ask_jos");
        assert_eq!(ask_tool("the human"), "ask_human");
        assert_eq!(ask_tool("  "), "ask_human");
        assert_eq!(
            personalize("Use `ask_human` when the human must decide, or `human` to message the human you work for.", "Izz"),
            "Use `ask_izz` when Izz must decide, or `izz` to message Izz."
        );
        assert_eq!(
            personalize("ask_human for the human", "the human"),
            "ask_human for the human"
        );
    }
}
