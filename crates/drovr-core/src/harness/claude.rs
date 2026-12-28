//! Claude Code (`claude`): drovr's permission prompt, cost tracking, herdr
//! panes, forking and adopting existing sessions.

use super::{
    line, Costs, Event, Harness, Live, Lookup, LookupEvent, LookupStart, Run, Session, Transcript,
};
use crate::config::Config;
use crate::engine::truncate;
use crate::sessions::SavedSession;
use crate::shell::quote;
use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub struct Claude;

impl Harness for Claude {
    fn name(&self) -> &'static str {
        "claude"
    }

    fn label(&self) -> &'static str {
        "Claude Code"
    }

    fn command<'a>(&self, cfg: &'a Config) -> &'a str {
        &cfg.claude.command
    }

    /// A self-improvement builder gets only its own (`self_improve.effort`),
    /// never your work setup's.
    fn effort(&self, agent: &crate::store::Agent, cfg: &Config) -> (String, &'static str) {
        if agent.stage == crate::self_improve::STAGE {
            match agent.effort.trim() {
                "" => (String::new(), ""),
                e => (e.to_string(), "agent"),
            }
        } else {
            super::effort_of(self, agent, cfg)
        }
    }

    fn default_effort<'a>(&self, cfg: &'a Config) -> &'a str {
        &cfg.defaults.effort
    }

    fn model<'a>(&self, cfg: &'a Config) -> &'a str {
        &cfg.defaults.model
    }

    fn lookup_defaults(&self) -> (&'static str, &'static str) {
        ("haiku", "low")
    }

    fn picks_session_id(&self) -> bool {
        true
    }

    /// A self-improvement builder runs the plain `claude` on `PATH`.
    fn headless_command(&self, run: &Run) -> String {
        if builder(run) {
            return "claude".into();
        }
        self.command(run.cfg).to_string()
    }

    fn headless_args(&self, run: &Run) -> Result<Vec<String>> {
        let cfg = run.cfg;
        let mut args = headless_start(run);
        if builder(run) {
            args.extend(builder_args(run));
            return Ok(args);
        }
        if cfg.defaults.max_budget_usd > 0.0 {
            args.extend([
                "--max-budget-usd".into(),
                cfg.defaults.max_budget_usd.to_string(),
            ]);
        }
        args.extend(claude_common(run));
        Ok(args)
    }

    fn runs_in_herdr(&self) -> bool {
        true
    }

    fn herdr_args(&self, run: &Run) -> Result<Vec<String>> {
        let id = run.agent.session_id.clone();
        let mut args = match run.session {
            Session::New => vec!["--session-id".to_string(), id],
            _ => vec!["--resume".to_string(), id],
        };
        args.extend(["-n".into(), run.agent.name.clone()]);
        if run.session == Session::Fork {
            args.push("--fork-session".into());
        }
        args.extend(claude_common(run));
        add_status_line(&mut args, run)?;
        Ok(args)
    }

    fn live_status(&self, status: &Value) -> Option<Live> {
        let usage = &status["context_window"]["current_usage"];
        let tokens = |key: &str| usage[key].as_u64().unwrap_or(0);
        Some(Live {
            session: status["session_id"].as_str().unwrap_or("").to_string(),
            total_cost_usd: status["cost"]["total_cost_usd"].as_f64()?,
            context_tokens: tokens("input_tokens")
                + tokens("cache_creation_input_tokens")
                + tokens("cache_read_input_tokens"),
            context_window: status["context_window"]["context_window_size"]
                .as_u64()
                .filter(|w| *w > 0),
            model: status["model"]["id"].as_str().unwrap_or("").to_string(),
        })
    }

    fn parse(&self, v: &Value, _run: &mut Value) -> Event {
        claude_event(v)
    }

    fn run_cost(&self, end: &Value, costs: &mut Costs) -> Option<f64> {
        let total = end["total_cost_usd"].as_f64()?;
        Some(costs.added(end["session_id"].as_str().unwrap_or(""), total))
    }

    /// `modelUsage` covers the whole session, as `total_cost_usd` does.
    fn run_model_costs(&self, end: &Value, costs: &mut Costs) -> BTreeMap<String, f64> {
        let session = end["session_id"].as_str().unwrap_or("");
        end["model_totals"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(model, total)| {
                let added = costs.added(&format!("{session}\n{model}"), total.as_f64()?);
                (added > 0.0).then(|| (model.clone(), added))
            })
            .collect()
    }

    /// The `PostToolUse` hook gets the session's transcript: its last
    /// assistant message, read from the file's tail so a long session stays
    /// quick on every tool call.
    fn step_context(&self, hook_input: &Value) -> Option<(u64, Option<u64>)> {
        use std::io::{Read, Seek, SeekFrom};
        let path = hook_input["transcript_path"].as_str()?;
        let mut f = std::fs::File::open(path).ok()?;
        let len = f.metadata().ok()?.len();
        f.seek(SeekFrom::Start(len.saturating_sub(TRANSCRIPT_TAIL)))
            .ok()?;
        let mut tail = Vec::new();
        f.read_to_end(&mut tail).ok()?;
        let tokens = self.context_tokens(&String::from_utf8_lossy(&tail))?;
        Some((tokens, None))
    }

    /// The last assistant message's input: fresh, read from the cache and
    /// written to it, which is everything the model was given.
    fn context_tokens(&self, log: &str) -> Option<u64> {
        log.lines().rev().find_map(|l| {
            let v: Value = serde_json::from_str(l).ok()?;
            if v["type"] != "assistant" {
                return None;
            }
            let u = &v["message"]["usage"];
            let n = |k: &str| u[k].as_u64().unwrap_or(0);
            u.is_object().then(|| {
                n("input_tokens") + n("cache_read_input_tokens") + n("cache_creation_input_tokens")
            })
        })
    }

    /// An interactive session's transcript: the same messages as a
    /// headless run's log, plus the prompts typed into it.
    fn transcript(&self, cfg: &Config, id: &str) -> Option<Transcript> {
        let _ = cfg;
        self.session_file(id).map(Transcript::File)
    }

    fn parse_transcript(&self, v: &Value, run: &mut Value) -> Event {
        // A subagent's messages, and what Claude Code adds for itself
        // (command output, reminders), aren't the conversation.
        if v["isSidechain"] == true || v["isMeta"] == true {
            return Event::Skip;
        }
        if v["type"] == "user" {
            if let Some(text) = typed_prompt(&v["message"]["content"]) {
                return Event::Lines(vec![line("prompt", text)]);
            }
        }
        self.parse(v, run)
    }

    /// A one-shot `claude -p` with your own MCP servers. Claude Code has no
    /// wildcard for "every MCP server's tools", so tool permissions go to
    /// drovr's lookup policy, whatever the servers are called.
    fn lookup_start(&self, l: &Lookup) -> Result<LookupStart> {
        let mcp = l.dir.join("lookup-mcp.json");
        let servers = json!({
            "mcpServers": {
                "drovr": {
                    "type": "stdio",
                    "command": l.cli.display().to_string(),
                    "args": ["mcp", "--lookup"],
                    "env": { "DROVR_HOME": l.home.display().to_string() }
                }
            }
        });
        std::fs::write(&mcp, serde_json::to_string_pretty(&servers)?)?;
        let mut args: Vec<String> = [
            "-p",
            "--output-format",
            "stream-json",
            "--verbose",
            "--mcp-config",
            &mcp.display().to_string(),
            "--permission-prompt-tool",
            "mcp__drovr__approve",
        ]
        .map(String::from)
        .to_vec();
        for (flag, value) in [("--model", &l.model), ("--effort", &l.effort)] {
            if !value.is_empty() {
                args.extend([flag.into(), value.clone()]);
            }
        }
        Ok(LookupStart {
            args,
            env: vec![],
            check: None,
        })
    }

    fn lookup_event(&self, v: &Value, _state: &mut Value) -> LookupEvent {
        let progress = |text: &str| LookupEvent::Progress(text.into());
        match v["type"].as_str() {
            Some("result") if v["is_error"] == true => {
                LookupEvent::Failed(v["result"].as_str().unwrap_or("query failed").into())
            }
            Some("result") => LookupEvent::Answer(v["result"].as_str().unwrap_or("").into()),
            Some("system") if v["subtype"] == "init" => progress("Connecting to your MCP servers…"),
            Some("user") => progress("Reading results…"),
            Some("assistant") => v["message"]["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|b| b["type"] == "tool_use")
                .find_map(|b| b["name"].as_str())
                .map_or(LookupEvent::Skip, |name| {
                    match name.rsplit("__").next().unwrap_or(name) {
                        "ToolSearch" => progress("Loading tools…"),
                        short => progress(&format!("Calling {short}")),
                    }
                }),
            _ => LookupEvent::Skip,
        }
    }

    fn session_file(&self, id: &str) -> Option<PathBuf> {
        crate::sessions::file(id)
    }

    fn find_session(&self, id: &str) -> Result<SavedSession> {
        crate::sessions::find(id)
            .ok_or_else(|| anyhow!("no Claude Code session {id} under ~/.claude/projects"))
    }

    fn recent_sessions(&self, limit: usize) -> Vec<SavedSession> {
        crate::sessions::recent(limit)
    }

    fn attach_command(&self, run: &Run) -> Result<String> {
        use crate::shell::quote;
        if builder(run) {
            return Err(anyhow!(
                "a self-improvement builder's session is in its own Claude config, on the personal key, so drovr doesn't open it in your terminal"
            ));
        }
        let mut args = vec![
            self.command(run.cfg).to_string(),
            "--resume".into(),
            run.agent.session_id.clone(),
        ];
        args.extend(claude_common(run));
        Ok(args.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" "))
    }
}

fn builder(run: &Run) -> bool {
    run.agent.stage == crate::self_improve::STAGE
}

/// How every headless run starts: stream JSON, the session, and drovr's
/// permission prompt.
fn headless_start(run: &Run) -> Vec<String> {
    let id = run.agent.session_id.clone();
    let mut args: Vec<String> = ["-p", "--output-format", "stream-json", "--verbose"]
        .map(String::from)
        .to_vec();
    match run.session {
        Session::New => args.extend(["--session-id".into(), id]),
        Session::Resume => args.extend(["--resume".into(), id]),
        Session::Fork => args.extend(["--resume".into(), id, "--fork-session".into()]),
    }
    args.extend([
        "--permission-prompt-tool".into(),
        "mcp__drovr__approve".into(),
    ]);
    args
}

/// How much of a transcript's end the context hook reads, in bytes.
const TRANSCRIPT_TAIL: u64 = 512 * 1024;

/// A builder's own flags, apart from your usual Claude Code setup: no
/// `claude.extra_args` or memory settings, only user settings, its own budget
/// and model, and every permission through drovr.
fn builder_args(run: &Run) -> Vec<String> {
    let si = &run.cfg.self_improve;
    let mut args = vec![
        "--mcp-config".to_string(),
        run.mcp_config.display().to_string(),
        "--strict-mcp-config".into(),
        "--append-system-prompt-file".into(),
        run.system_prompt.display().to_string(),
        "--permission-mode".into(),
        "default".into(),
        // Only $CLAUDE_CONFIG_DIR/settings.json, drovr's: never the
        // worktree's own project or local settings.
        "--setting-sources".into(),
        "user".into(),
    ];
    if si.max_budget_usd > 0.0 {
        args.extend(["--max-budget-usd".into(), si.max_budget_usd.to_string()]);
    }
    if !si.model.trim().is_empty() {
        args.extend(["--model".into(), si.model.trim().to_string()]);
    }
    if !run.agent.effort.trim().is_empty() {
        args.extend(["--effort".into(), run.agent.effort.trim().to_string()]);
    }
    let disallowed = super::disallowed(run.cfg, run.agent);
    if !disallowed.is_empty() {
        args.push("--disallowedTools".into());
        args.push(disallowed.join(","));
    }
    args
}

/// The flags every Claude Code start shares: drovr's MCP server and system
/// prompt, the permission mode, model and tool limits.
fn claude_common(run: &Run) -> Vec<String> {
    let cfg = run.cfg;
    let mut args = vec![
        "--mcp-config".to_string(),
        run.mcp_config.display().to_string(),
        "--append-system-prompt-file".into(),
        run.system_prompt.display().to_string(),
        "--permission-mode".into(),
        cfg.defaults.permission_mode.clone(),
    ];
    let model = super::model_of(&Claude, run.agent, cfg);
    if !model.is_empty() {
        args.extend(["--model".into(), model]);
    }
    let (effort, _) = super::effort_of(&Claude, run.agent, cfg);
    if !effort.is_empty() {
        args.extend(["--effort".into(), effort]);
    }
    let disallowed = super::disallowed(cfg, run.agent);
    if !disallowed.is_empty() {
        args.push("--disallowedTools".into());
        args.push(disallowed.join(","));
    }
    if super::untrusted_workspace(run.agent) {
        args.extend(["--setting-sources".into(), "user".into()]);
    }
    if let Some(source) = super::retro_source(cfg, run.agent) {
        args.extend(["--add-dir".into(), source.display().to_string()]);
    }
    let mut settings = crate::memory::settings(cfg, run.agent).unwrap_or_else(|| json!({}));
    // After every tool call, drovr checks the context and warns the agent
    // as it nears its budget.
    settings["hooks"] = json!({
        "PostToolUse": [{
            "matcher": "*",
            "hooks": [{
                "type": "command",
                "command": format!(
                    "DROVR_HOME={} {} hook context {}",
                    quote(&run.home.display().to_string()),
                    quote(&run.cli.display().to_string()),
                    quote(&run.agent.name),
                ),
            }],
        }],
    });
    args.extend(["--settings".into(), settings.to_string()]);
    args.extend(cfg.claude.extra_args.iter().cloned());
    args
}

/// An interactive session reports its cost only to its status line, so that
/// runs `drovr status-line`. herdr types the start command into a shell, and
/// macOS limits how long a typed line can be, so the settings go in a file.
fn add_status_line(args: &mut Vec<String>, run: &Run) -> Result<()> {
    let inline = args.iter().position(|a| a == "--settings").and_then(|i| {
        let settings = serde_json::from_str::<Value>(&args[i + 1]).ok()?;
        settings.is_object().then(|| {
            args.drain(i..=i + 1);
            settings
        })
    });
    let mut settings = inline.unwrap_or_else(|| json!({}));
    settings["statusLine"] = json!({
        "type": "command",
        "command": format!(
            "DROVR_HOME={} {} status-line {}",
            quote(&run.home.display().to_string()),
            quote(&run.cli.display().to_string()),
            quote(&run.agent.name),
        ),
    });
    std::fs::write(&run.settings_file, settings.to_string())?;
    args.extend([
        "--settings".to_string(),
        run.settings_file.display().to_string(),
    ]);
    Ok(())
}

/// A prompt someone typed, from a transcript's user message: its text, as
/// a string or text blocks. Tool results and Claude Code's own messages
/// (`<command-name>…`, `<local-command-stdout>…`) aren't.
fn typed_prompt(content: &Value) -> Option<String> {
    let text = match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) if parts.iter().all(|p| p["type"] == "text") => parts
            .iter()
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => return None,
    };
    let t = text.trim();
    (!t.is_empty() && !t.starts_with("<command-") && !t.starts_with("<local-command"))
        .then(|| t.to_string())
}

/// What a failed run's `result` line says went wrong: its result text, its
/// errors, or else its subtype (`error_max_budget_usd`, …).
fn error_text(v: &Value) -> String {
    let errors: Vec<&str> = v["errors"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    [
        v["result"].as_str().unwrap_or("").trim().to_string(),
        errors.join("; "),
        v["subtype"].as_str().unwrap_or("").to_string(),
    ]
    .into_iter()
    .find(|s| !s.is_empty())
    .unwrap_or_default()
}

/// Claude Code's `--output-format stream-json`.
fn claude_event(v: &Value) -> Event {
    match v["type"].as_str() {
        Some("system") if v["subtype"] == "init" => match v["session_id"].as_str() {
            Some(id) => Event::Session(id.to_string()),
            None => Event::Skip,
        },
        Some("assistant") => {
            let mut out = vec![];
            for block in v["message"]["content"].as_array().into_iter().flatten() {
                match block["type"].as_str() {
                    Some("text") => out.push(line(
                        "text",
                        block["text"].as_str().unwrap_or("").to_string(),
                    )),
                    Some("tool_use") => {
                        let input = &block["input"];
                        let summary = [
                            "command",
                            "file_path",
                            "pattern",
                            "url",
                            "query",
                            "to",
                            "question",
                        ]
                        .iter()
                        .find_map(|k| input[*k].as_str().map(String::from))
                        .unwrap_or_else(|| truncate(&input.to_string(), 200));
                        out.push(line(
                            "tool",
                            format!(
                                "{} {}",
                                block["name"].as_str().unwrap_or("tool"),
                                truncate(&summary, 300)
                            ),
                        ));
                    }
                    _ => {}
                }
            }
            Event::Lines(out)
        }
        Some("user") => {
            let mut out = vec![];
            for block in v["message"]["content"].as_array().into_iter().flatten() {
                if block["type"] == "tool_result" {
                    let text = match &block["content"] {
                        Value::String(s) => s.clone(),
                        Value::Array(parts) => parts
                            .iter()
                            .filter_map(|p| p["text"].as_str())
                            .collect::<Vec<_>>()
                            .join("\n"),
                        other => other.to_string(),
                    };
                    let kind = if block["is_error"] == true {
                        "error"
                    } else {
                        "result"
                    };
                    out.push(line(kind, truncate(&text, 600)));
                }
            }
            Event::Lines(out)
        }
        Some("result") => Event::End(json!({
            "is_error": v["is_error"] == true,
            "error": (v["is_error"] == true).then(|| error_text(v)),
            "session_id": v["session_id"],
            "total_cost_usd": v["total_cost_usd"],
            "duration_ms": v["duration_ms"],
            "num_turns": v["num_turns"],
            "input_tokens": null,
            "output_tokens": null,
            "tokens": {
                "input": v["usage"]["input_tokens"],
                "output": v["usage"]["output_tokens"],
                "cache_read": v["usage"]["cache_read_input_tokens"],
                "cache_write": v["usage"]["cache_creation_input_tokens"],
            },
            "models": v["modelUsage"].as_object().map(|m| m.keys().cloned().collect::<Vec<_>>()),
            // The main model's: the one that read the most.
            "context_window": v["modelUsage"].as_object().and_then(|m| {
                m.values()
                    .max_by_key(|u| u["inputTokens"].as_u64().unwrap_or(0) + u["cacheReadInputTokens"].as_u64().unwrap_or(0))
                    .and_then(|u| u["contextWindow"].as_u64())
            }),
            "model_totals": v["modelUsage"].as_object().map(|m| {
                m.iter().map(|(k, u)| (k.clone(), u["costUSD"].clone())).collect::<serde_json::Map<_, _>>()
            }),
        })),
        _ => Event::Skip,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::testing::{agent, with};
    use crate::store::Agent;

    #[test]
    fn claude_gets_its_effort_and_a_builder_only_its_own() {
        use crate::harness::testing::with_config;
        let effort = |args: &[String]| {
            args.iter()
                .position(|a| a == "--effort")
                .map(|i| args[i + 1].clone())
        };
        let mut cfg = Config::default();
        let a = agent("s1");
        let args = with_config(&a, Session::New, cfg.clone(), |r| {
            Claude.headless_args(r).unwrap()
        });
        assert_eq!(effort(&args), None);
        cfg.defaults.effort = "high".into();
        let args = with_config(&a, Session::New, cfg.clone(), |r| {
            Claude.headless_args(r).unwrap()
        });
        assert_eq!(effort(&args).as_deref(), Some("high"));
        // A self-improvement builder keeps clear of your work setup: only
        // its own effort (self_improve.effort, stored on it).
        let builder = Agent {
            stage: crate::self_improve::STAGE.into(),
            ..agent("s1")
        };
        let args = with_config(&builder, Session::New, cfg.clone(), |r| {
            Claude.headless_args(r).unwrap()
        });
        assert_eq!(effort(&args), None);
        // What it's shown and recorded as matches what it gets.
        let mut work = Config::default();
        work.defaults.effort = "high".into();
        work.effort.insert("claude".into(), "max".into());
        assert_eq!(Claude.effort(&builder, &work), (String::new(), ""));
        let builder = Agent {
            effort: "low".into(),
            ..builder
        };
        assert_eq!(Claude.effort(&builder, &work), ("low".to_string(), "agent"));
        let args = with_config(&builder, Session::New, cfg, |r| {
            Claude.headless_args(r).unwrap()
        });
        assert_eq!(effort(&args).as_deref(), Some("low"));
    }

    #[test]
    fn a_runs_end_gives_its_main_models_context_window() {
        // Real modelUsage shape from Claude Code: the main model did most of
        // the reading; a subagent ran on another.
        let v = json!({ "type": "result", "session_id": "s", "modelUsage": {
            "claude-opus-5-5": { "inputTokens": 106, "cacheReadInputTokens": 4171450, "contextWindow": 1000000 },
            "claude-haiku-5-5": { "inputTokens": 900, "cacheReadInputTokens": 20000, "contextWindow": 200000 },
        } });
        let Event::End(end) = claude_event(&v) else {
            panic!("not an end")
        };
        assert_eq!(end["context_window"], 1_000_000);
        let Event::End(end) = claude_event(&json!({ "type": "result" })) else {
            panic!("not an end")
        };
        assert!(end["context_window"].is_null());
    }

    #[test]
    fn claude_args_match_what_drovr_always_ran() {
        let a = agent("s1");
        let args = with(&a, Session::Fork, |r| Claude.headless_args(r).unwrap());
        assert_eq!(
            args[..10],
            [
                "-p",
                "--output-format",
                "stream-json",
                "--verbose",
                "--resume",
                "s1",
                "--fork-session",
                "--permission-prompt-tool",
                "mcp__drovr__approve",
                "--mcp-config"
            ]
        );
        let cmd = with(&a, Session::Resume, |r| Claude.attach_command(r).unwrap());
        assert!(cmd.starts_with("claude --resume s1 --mcp-config"), "{cmd}");
    }

    #[test]
    fn agents_share_memory_when_asked() {
        let mut cfg = Config::default();
        let worker = Agent {
            role: "worker".into(),
            ..agent("s1")
        };
        let run = |cfg: &Config| {
            claude_common(&Run {
                cfg,
                agent: &worker,
                cli: "/opt/drovr".into(),
                home: "/data/drovr".into(),
                mcp_config: "/m.json".into(),
                dir: "/agent".into(),
                system_prompt: "/s.md".into(),
                settings_file: "/settings.json".into(),
                session: Session::New,
            })
        };
        // Without shared memory, only the context hook.
        let args = run(&cfg);
        let at = args.iter().position(|a| a == "--settings").unwrap();
        let s: Value = serde_json::from_str(&args[at + 1]).unwrap();
        assert!(s.get("autoMemoryDirectory").is_none());
        assert!(s["hooks"]["PostToolUse"].is_array());
        cfg.memory.dir = "/m/memory".into();
        let args = run(&cfg);
        let at = args.iter().position(|a| a == "--settings").unwrap();
        let s: Value = serde_json::from_str(&args[at + 1]).unwrap();
        assert_eq!(s["autoMemoryDirectory"], "/m/memory");
        assert_eq!(s["permissions"]["deny"], json!(["Edit(//m/memory/**)"]));
    }

    #[test]
    fn a_pr_reviewer_keeps_to_user_settings() {
        let cfg = Config::default();
        let args = |role: &str| {
            let a = Agent {
                role: role.into(),
                ..agent("s1")
            };
            claude_common(&Run {
                cfg: &cfg,
                agent: &a,
                cli: "/opt/drovr".into(),
                home: "/data/drovr".into(),
                mcp_config: "/m.json".into(),
                dir: "/agent".into(),
                system_prompt: "/s.md".into(),
                settings_file: "/settings.json".into(),
                session: Session::New,
            })
        };
        let at = |v: &[String]| v.iter().position(|a| a == "--setting-sources");
        let reviewer = args("pr-reviewer");
        assert_eq!(reviewer[at(&reviewer).unwrap() + 1], "user");
        assert!(at(&args("worker")).is_none());
        assert!(!args("pr-reviewer").contains(&"--strict-mcp-config".to_string()));
    }

    #[test]
    fn every_claude_run_gets_the_context_hook() {
        let a = Agent {
            name: "worker".into(),
            session_id: "s".into(),
            ..Agent::default()
        };
        with(&a, Session::New, |run| {
            let args = Claude.headless_args(run).unwrap();
            let at = args
                .iter()
                .position(|x| x == "--settings")
                .expect("--settings");
            let settings: Value = serde_json::from_str(&args[at + 1]).unwrap();
            let cmd = settings["hooks"]["PostToolUse"][0]["hooks"][0]["command"]
                .as_str()
                .unwrap();
            assert!(cmd.ends_with("hook context worker"), "{cmd}");
            assert_eq!(settings["hooks"]["PostToolUse"][0]["matcher"], "*");
        });
    }

    #[test]
    fn a_steps_context_comes_from_the_transcript_tail() {
        let dir = std::env::temp_dir().join(format!("drovr-step-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.jsonl");
        let filler = "{\"type\":\"user\",\"message\":{\"content\":\"x\"}}\n".repeat(20_000);
        let last = r#"{"type":"assistant","message":{"usage":{"input_tokens":5,"cache_read_input_tokens":995}}}"#;
        std::fs::write(&path, format!("{last}\n{filler}{last}\n")).unwrap();
        let got = Claude.step_context(&json!({ "transcript_path": path }));
        assert_eq!(got, Some((1000, None)));
        assert_eq!(Claude.step_context(&json!({})), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_a_live_status() {
        // Real status line input from Claude Code 2.1.319: before the first
        // prompt, and after one.
        for (status, want) in [
            (
                r#"{"session_id":"s1","cost":{"total_cost_usd":0},"model":{"id":"claude-haiku-5-5"},"context_window":{"total_input_tokens":0,"current_usage":null}}"#,
                Some(Live {
                    session: "s1".into(),
                    total_cost_usd: 0.0,
                    context_tokens: 0,
                    context_window: None,
                    model: "claude-haiku-5-5".into(),
                }),
            ),
            (
                r#"{"session_id":"s1","cost":{"total_cost_usd":0.25},"model":{"id":"claude-haiku-5-5"},"context_window":{"total_input_tokens":44738,"current_usage":{"input_tokens":2,"output_tokens":77,"cache_creation_input_tokens":22249,"cache_read_input_tokens":22487}}}"#,
                Some(Live {
                    session: "s1".into(),
                    total_cost_usd: 0.25,
                    context_tokens: 44738,
                    context_window: None,
                    model: "claude-haiku-5-5".into(),
                }),
            ),
            (
                r#"{"session_id":"s1","cost":{"total_cost_usd":0.25},"model":{"id":"claude-opus-5-5"},"context_window":{"context_window_size":1000000,"current_usage":{"input_tokens":10}}}"#,
                Some(Live {
                    session: "s1".into(),
                    total_cost_usd: 0.25,
                    context_tokens: 10,
                    context_window: Some(1_000_000),
                    model: "claude-opus-5-5".into(),
                }),
            ),
            (r#"{"session_id":"s1"}"#, None),
        ] {
            let v: Value = serde_json::from_str(status).unwrap();
            assert_eq!(Claude.live_status(&v), want, "{status}");
        }
    }

    #[test]
    fn a_herdr_start_keeps_its_settings_in_a_file() {
        let a = Agent {
            role: "worker".into(),
            ..agent("s1")
        };
        let mut cfg = Config::default();
        cfg.memory.dir = "/m/memory".into();
        let args = crate::harness::testing::with_config(&a, Session::New, cfg, |r| {
            Claude.herdr_args(r).unwrap()
        });
        assert_eq!(args.iter().filter(|x| *x == "--settings").count(), 1);
        let at = args.iter().position(|x| x == "--settings").unwrap();
        let s: Value =
            serde_json::from_str(&std::fs::read_to_string(&args[at + 1]).unwrap()).unwrap();
        assert_eq!(s["statusLine"]["type"], "command");
        assert_eq!(
            s["statusLine"]["command"],
            "DROVR_HOME=/data/drovr /opt/drovr status-line api"
        );
        assert_eq!(s["autoMemoryDirectory"], "/m/memory");
        assert_eq!(s["permissions"]["deny"], json!(["Edit(//m/memory/**)"]));
    }

    #[test]
    fn ends_carry_tokens_and_models() {
        let v: Value = serde_json::from_str(
            r#"{"type":"result","is_error":false,"session_id":"s1","total_cost_usd":0.5,
                "usage":{"input_tokens":12,"output_tokens":340,"cache_read_input_tokens":9000,"cache_creation_input_tokens":800},
                "modelUsage":{"claude-sonnet-5-5":{"costUSD":0.5}}}"#,
        )
        .unwrap();
        let Event::End(end) = claude_event(&v) else {
            panic!("not an end")
        };
        assert_eq!(
            end["tokens"],
            json!({ "input": 12, "output": 340, "cache_read": 9000, "cache_write": 800 })
        );
        assert_eq!(end["models"], json!(["claude-sonnet-5-5"]));
        // The run's last line still shows the cost, not tokens.
        assert!(end["input_tokens"].is_null());
    }

    #[test]
    fn starts_a_lookup() {
        use crate::harness::testing::lookup;
        let cfg = Config::default();
        let (start, dir) = lookup(&Claude, &cfg, None, "haiku", "low");
        let start = start.unwrap();
        // Claude Code itself denies what it can't ask about.
        assert_eq!(start.check, None);
        let args = start.args;
        let has = |a: &[&str]| args.windows(a.len()).any(|w| w == a);
        assert!(has(&["-p", "--output-format", "stream-json", "--verbose"]));
        assert!(has(&["--model", "haiku"]));
        assert!(has(&["--effort", "low"]));
        assert!(has(&["--permission-prompt-tool", "mcp__drovr__approve"]));
        let mcp = dir.join("lookup-mcp.json");
        assert!(has(&["--mcp-config", &mcp.display().to_string()]));
        let mcp: Value = serde_json::from_str(&std::fs::read_to_string(mcp).unwrap()).unwrap();
        let drovr = &mcp["mcpServers"]["drovr"];
        assert_eq!(drovr["command"], "/opt/drovr");
        assert_eq!(drovr["args"], json!(["mcp", "--lookup"]));
        assert_eq!(drovr["env"]["DROVR_HOME"], "/data/drovr");

        let args = lookup(&Claude, &cfg, None, "", "").0.unwrap().args;
        assert!(!args.iter().any(|a| a == "--effort" || a == "--model"));
    }

    #[test]
    fn reads_a_lookups_answer() {
        let read = |v: Value| Claude.lookup_event(&v, &mut Value::Null);
        assert_eq!(
            read(json!({ "type": "assistant", "message": { "content": [
                { "type": "text", "text": "Looking" },
                { "type": "tool_use", "name": "mcp__slack__slack_read_channel" }
            ] } })),
            LookupEvent::Progress("Calling slack_read_channel".into())
        );
        assert_eq!(
            read(json!({ "type": "result", "is_error": false, "result": "[]" })),
            LookupEvent::Answer("[]".into())
        );
        assert_eq!(
            read(json!({ "type": "result", "is_error": true, "result": "no such model" })),
            LookupEvent::Failed("no such model".into())
        );
        assert_eq!(
            read(json!({ "type": "rate_limit_event" })),
            LookupEvent::Skip
        );
    }

    #[test]
    fn an_error_end_says_what_went_wrong() {
        let cases = [
            (
                json!({ "type": "result", "subtype": "error_max_budget_usd", "is_error": true }),
                json!("error_max_budget_usd"),
            ),
            (
                json!({ "type": "result", "subtype": "error_during_execution", "is_error": true,
                        "errors": ["one", "two"] }),
                json!("one; two"),
            ),
            (
                json!({ "type": "result", "subtype": "success", "is_error": true,
                        "result": "API Error: 401" }),
                json!("API Error: 401"),
            ),
            (
                json!({ "type": "result", "subtype": "success", "is_error": false, "result": "done" }),
                Value::Null,
            ),
        ];
        for (v, want) in cases {
            let Event::End(end) = claude_event(&v) else {
                panic!("not an end")
            };
            assert_eq!(end["error"], want, "{v}");
        }
    }

    #[test]
    fn splits_a_runs_cost_by_model() {
        let end = |session: &str, models: Value| {
            let v = json!({ "type": "result", "session_id": session, "modelUsage": models });
            let Event::End(end) = claude_event(&v) else {
                panic!("not an end")
            };
            end
        };
        let mut costs = Costs::default();
        let mut split = |e: Value| Claude.run_model_costs(&e, &mut costs);
        let first = split(end("s1", json!({ "opus": { "costUSD": 1.0 } })));
        assert_eq!(first, [("opus".to_string(), 1.0)].into());
        // Resumed: the session's totals so far, so only what they grew by.
        let second = split(end(
            "s1",
            json!({ "haiku": { "costUSD": 0.25 }, "opus": { "costUSD": 1.5 } }),
        ));
        assert_eq!(
            second,
            [("haiku".to_string(), 0.25), ("opus".to_string(), 0.5)].into()
        );
        // A model the run didn't use isn't listed.
        let third = split(end(
            "s1",
            json!({ "haiku": { "costUSD": 0.5 }, "opus": { "costUSD": 1.5 } }),
        ));
        assert_eq!(third, [("haiku".to_string(), 0.25)].into());
        let fresh = split(end("s2", json!({ "opus": { "costUSD": 0.75 } })));
        assert_eq!(fresh, [("opus".to_string(), 0.75)].into());
        assert!(split(end("s2", Value::Null)).is_empty());
    }

    #[test]
    fn reads_an_interactive_transcript() {
        let parse =
            |s: &str| Claude.parse_transcript(&serde_json::from_str(s).unwrap(), &mut Value::Null);
        // Lines as Claude Code writes them to ~/.claude/projects.
        assert_eq!(
            parse(
                r#"{"type":"user","parentUuid":null,"sessionId":"s1","message":{"role":"user","content":"Fix the login bug"}}"#
            ),
            Event::Lines(vec![line("prompt", "Fix the login bug".into())])
        );
        assert_eq!(
            parse(
                r#"{"type":"user","message":{"role":"user","content":[{"type":"text","text":"and add a test"}]}}"#
            ),
            Event::Lines(vec![line("prompt", "and add a test".into())])
        );
        let Event::Lines(l) = parse(
            r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}}"#,
        ) else {
            panic!()
        };
        assert_eq!((l[0].kind.as_str(), l[0].text.as_str()), ("result", "ok"));
        let Event::Lines(l) =
            parse(r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Done."}]}}"#)
        else {
            panic!()
        };
        assert_eq!(l[0].text, "Done.");
        assert_eq!(
            parse(
                r#"{"type":"assistant","isSidechain":true,"message":{"content":[{"type":"text","text":"subagent"}]}}"#
            ),
            Event::Skip
        );
        assert_eq!(
            parse(r#"{"type":"ai-title","title":"Login bug"}"#),
            Event::Skip
        );
        assert_eq!(
            parse(r#"{"type":"user","isMeta":true,"message":{"content":"Caveat"}}"#),
            Event::Skip
        );
        assert_eq!(
            parse(r#"{"type":"user","message":{"content":"<command-name>/clear</command-name>"}}"#),
            Event::Lines(vec![])
        );
    }

    #[test]
    fn reads_claude_events() {
        let v: Value = serde_json::from_str(
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"hi"},{"type":"tool_use","name":"Bash","input":{"command":"ls"}}]}}"#,
        )
        .unwrap();
        let Event::Lines(l) = Claude.parse(&v, &mut Value::Null) else {
            panic!()
        };
        assert_eq!((l[0].text.as_str(), l[1].text.as_str()), ("hi", "Bash ls"));
        assert_eq!(
            Claude.parse(
                &json!({"type":"system","subtype":"init","session_id":"s9"}),
                &mut Value::Null
            ),
            Event::Session("s9".into())
        );
    }
}
