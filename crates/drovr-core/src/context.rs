//! The context budget: how much context an agent may carry before it writes
//! a checkpoint and continues in a fresh session (`[context]` in the config).

use crate::config::Config;

/// An agent's context limit and the line it's warned at, in tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    pub limit: u64,
    pub warn: u64,
    pub window: Option<u64>,
}

/// A model's context window: what its CLI reports, else your
/// `context.windows`, else models.dev's catalogue.
pub fn window_for(cfg: &Config, model: &str, reported: Option<u64>) -> Option<u64> {
    window_in(
        cfg,
        model,
        reported,
        &crate::catalogue::cached(&crate::config::home()),
    )
}

/// `window_for` against a given catalogue. Overrides match by the longest
/// prefix of the whole id, then of the id without OpenCode's `provider/`s.
pub fn window_in(
    cfg: &Config,
    model: &str,
    reported: Option<u64>,
    catalogue: &crate::catalogue::Models,
) -> Option<u64> {
    if let Some(w) = reported.filter(|w| *w > 0) {
        return Some(w);
    }
    let lookup = |id: &str| {
        cfg.context
            .windows
            .iter()
            .filter(|(prefix, _)| !id.is_empty() && id.starts_with(prefix.as_str()))
            .max_by_key(|(prefix, _)| prefix.len())
            .map(|(_, w)| *w)
    };
    lookup(model)
        .or_else(|| lookup(model.rsplit('/').next().unwrap_or("")))
        .or_else(|| crate::catalogue::window(catalogue, model))
}

/// The default budget, for an agent with no stage.
pub fn budget(cfg: &Config, window: Option<u64>) -> Option<Budget> {
    budget_for(cfg, "", window)
}

/// The lower of `limit_percent` of the window and `limit_tokens`, leaving
/// out either that's 0. None when neither applies. A stage's entry in
/// `context.stages` replaces only the settings it gives.
pub fn budget_for(cfg: &Config, stage: &str, window: Option<u64>) -> Option<Budget> {
    let c = &cfg.context;
    let o = c.stages.get(stage).cloned().unwrap_or_default();
    let percent = o.limit_percent.unwrap_or(c.limit_percent);
    let tokens = o.limit_tokens.unwrap_or(c.limit_tokens);
    let warn = o
        .warn_at_percent_of_limit
        .unwrap_or(c.warn_at_percent_of_limit);
    let by_percent = window
        .filter(|_| percent > 0)
        .map(|w| w * u64::from(percent) / 100);
    let by_tokens = (tokens > 0).then_some(tokens);
    let limit = match (by_percent, by_tokens) {
        (Some(a), Some(b)) => a.min(b),
        (a, b) => a.or(b)?,
    };
    Some(Budget {
        limit,
        warn: limit * u64::from(warn) / 100,
        window,
    })
}

/// The agent was warned it's near its limit, this session.
pub(crate) const WARNED: &str = "context-warned";

/// What the agent is told after a step: nothing below the warning line;
/// once, past it; every step, past the limit.
pub fn warning(tokens: u64, b: &Budget, already_warned: bool) -> Option<String> {
    let limit = b.limit;
    if tokens >= limit {
        Some(format!("[drovr] Your context is {tokens}, past your {limit}-token limit. Call `checkpoint` now and end your turn."))
    } else if tokens >= b.warn && !already_warned {
        Some(format!("[drovr] Your context is {tokens} of your {limit}-token limit. Finish the step you're on, then call `checkpoint` and end your turn."))
    } else {
        None
    }
}

/// `drovr hook context <agent>`, after each tool call: keep the agent's
/// context, and the text to warn it with, if any. Anything it can't read
/// is no warning: the hook must never get in a tool call's way.
pub fn hook(
    engine: &crate::Engine,
    name: &str,
    input: &serde_json::Value,
) -> anyhow::Result<Option<String>> {
    let Ok(Some(agent)) = engine.store.agent(name) else {
        return Ok(None);
    };
    // It has written its checkpoint, or waits for you to restart it: there's
    // nothing more to ask of it this session.
    let dir = engine.agent_dir(name);
    if dir.join(crate::stages::REHYDRATE).exists()
        || dir.join(crate::stages::RESTART_PENDING).exists()
    {
        return Ok(None);
    }
    let h = crate::harness::of(&agent);
    let Some((tokens, reported)) = h.step_context(input) else {
        return Ok(None);
    };
    if tokens.abs_diff(agent.context_tokens.max(0) as u64) >= 1000 {
        engine.note_context(&agent, tokens, reported)?;
    }
    // A fresh session's first figure has just become its starting point.
    let agent = engine.store.agent(name)?.unwrap_or(agent);
    let model = crate::harness::model_of(h, &agent, &engine.cfg);
    let known = reported.or((agent.context_window > 0).then_some(agent.context_window as u64));
    let Some(b) = budget_for(
        &engine.cfg,
        &agent.stage,
        window_for(&engine.cfg, &model, known),
    ) else {
        return Ok(None);
    };
    // A session that started over the warning line hears nothing until it
    // has grown a quarter of its limit (see `Engine::after_run`).
    let baseline = agent.context_baseline.max(0) as u64;
    if baseline >= b.warn && tokens < baseline + b.limit / 4 {
        return Ok(None);
    }
    let marker = engine.agent_dir(name).join(WARNED);
    let warned = marker.exists();
    let text = warning(tokens, &b, warned);
    if text.is_some() && !warned {
        std::fs::create_dir_all(engine.agent_dir(name))?;
        std::fs::write(&marker, "")?;
        engine.record(
            name,
            "context_warned",
            serde_json::json!({ "tokens": tokens, "limit": b.limit }),
        );
    }
    Ok(text)
}

/// Whether a fresh session started over its warning line (`baseline` is
/// the agent's `context_baseline`).
pub fn started_high(baseline: i64, warn: Option<u64>) -> bool {
    warn.is_some_and(|w| baseline > 0 && baseline as u64 >= w)
}

/// A token count the way the app shows it: `950`, `184k`, `1.2M`.
pub fn short(n: u64) -> String {
    if n >= 1_000_000 {
        let m = format!("{:.1}", n as f64 / 1_000_000.0);
        format!("{}M", m.trim_end_matches(".0"))
    } else if n >= 1000 {
        format!("{}k", n / 1000)
    } else {
        n.to_string()
    }
}

/// How full a known window is, in whole percent.
pub fn percent(tokens: u64, window: Option<u64>) -> Option<u8> {
    let w = window.filter(|w| *w > 0)?;
    Some((tokens * 100 / w).min(255) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn cfg(percent: u8, tokens: u64) -> Config {
        let mut c = Config::default();
        c.context.limit_percent = percent;
        c.context.limit_tokens = tokens;
        c
    }

    #[test]
    fn a_stage_overrides_only_what_it_sets() {
        let mut c = cfg(60, 150_000);
        c.context.stages.insert(
            "research".into(),
            crate::config::ContextOverride {
                limit_percent: Some(0),
                limit_tokens: Some(0),
                ..Default::default()
            },
        );
        c.context.stages.insert(
            "build".into(),
            crate::config::ContextOverride {
                limit_tokens: Some(300_000),
                warn_at_percent_of_limit: Some(50),
                ..Default::default()
            },
        );
        let w = Some(1_000_000);
        // No stage, or a stage with no override: the default.
        assert_eq!(budget_for(&c, "", w), budget(&c, w));
        assert_eq!(budget_for(&c, "blueprint", w).unwrap().limit, 150_000);
        // Both limits off: no budget at all.
        assert_eq!(budget_for(&c, "research", w), None);
        // Its own token limit and warning, the default percent.
        let b = budget_for(&c, "build", w).unwrap();
        assert_eq!((b.limit, b.warn), (300_000, 150_000));
        assert_eq!(
            budget_for(&c, "build", Some(400_000)).unwrap().limit,
            240_000
        );
    }

    #[test]
    fn the_budget_is_the_lower_of_the_two_limits() {
        let cases = [
            ((60, 150_000), Some(1_000_000), Some((150_000, 120_000))),
            ((60, 150_000), Some(200_000), Some((120_000, 96_000))),
            ((60, 150_000), None, Some((150_000, 120_000))),
            ((60, 0), Some(200_000), Some((120_000, 96_000))),
            ((60, 0), None, None),
            ((0, 0), Some(200_000), None),
        ];
        for ((percent, tokens), window, want) in cases {
            let got = budget(&cfg(percent, tokens), window).map(|b| (b.limit, b.warn));
            assert_eq!(got, want, "{percent}% {tokens} window {window:?}");
        }
    }

    #[test]
    fn the_budget_keeps_the_window() {
        let b = budget(&cfg(60, 150_000), Some(1_000_000)).unwrap();
        assert_eq!(b.window, Some(1_000_000));
    }

    #[test]
    fn a_models_window_comes_from_the_cli_then_your_overrides_then_models_dev() {
        let mut c = Config::default();
        assert!(c.context.windows.is_empty(), "no built-in guesses");
        let cat: crate::catalogue::Models = [
            ("cloudflare-ai-gateway/openai/gpt-6.2-sol", 1_050_000),
            ("anthropic/claude-haiku-5-5", 1_000_000),
        ]
        .into_iter()
        .map(|(k, v)| {
            let m = crate::catalogue::Model {
                context: Some(v),
                efforts: None,
            };
            (k.to_string(), m)
        })
        .collect();
        let w =
            |c: &Config, model: &str, reported: Option<u64>| window_in(c, model, reported, &cat);
        // The catalogue, by full id or bare name.
        assert_eq!(
            w(&c, "cloudflare-ai-gateway/openai/gpt-6.2-sol", None),
            Some(1_050_000)
        );
        assert_eq!(w(&c, "claude-haiku-5-5", None), Some(1_000_000));
        assert_eq!(w(&c, "mystery", None), None);
        assert_eq!(w(&c, "", None), None);
        // What the CLI reports wins over everything.
        assert_eq!(w(&c, "claude-haiku-5-5", Some(200_000)), Some(200_000));
        // Your overrides win over the catalogue, by prefix, with or without
        // OpenCode's provider in front.
        c.context.windows.insert("claude-haiku".into(), 300_000);
        assert_eq!(w(&c, "claude-haiku-5-5", None), Some(300_000));
        c.context.windows.insert("gpt-6.2".into(), 900_000);
        assert_eq!(
            w(&c, "cloudflare-ai-gateway/openai/gpt-6.2-sol", None),
            Some(900_000)
        );
        assert_eq!(
            w(&c, "cloudflare-ai-gateway/openai/gpt-6.2-sol#high", None),
            Some(900_000)
        );
        c.context.windows.insert("gpt-6.2-sol".into(), 800_000);
        assert_eq!(
            w(&c, "cloudflare-ai-gateway/openai/gpt-6.2-sol", None),
            Some(800_000)
        );
    }

    #[test]
    fn the_warning_depends_on_the_line_crossed() {
        let b = Budget {
            limit: 150_000,
            warn: 120_000,
            window: None,
        };
        assert_eq!(warning(110_000, &b, false), None);
        let first = warning(125_000, &b, false).unwrap();
        assert!(first.contains("Finish the step"), "{first}");
        assert!(
            first.contains("125000 of your 150000-token limit"),
            "{first}"
        );
        assert_eq!(warning(125_000, &b, true), None);
        let over = warning(151_000, &b, true).unwrap();
        assert!(over.contains("now"), "{over}");
    }

    fn hook_engine(case: &str) -> (crate::Engine, String, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("drovr-hook-{case}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = Config::default();
        cfg.workflow.enabled = true;
        cfg.reports.dir = dir.join("plans").display().to_string();
        let engine = crate::Engine::with(
            crate::Store::open(&dir.join("t.db")).unwrap(),
            cfg,
            "drovr".into(),
        );
        let name = format!("hook-{case}-{}", std::process::id());
        engine
            .store
            .add_agent(&crate::store::Agent {
                name: name.clone(),
                harness: "claude".into(),
                model: "claude-opus-5-5".into(),
                ticket: "SRE-1".into(),
                ..Default::default()
            })
            .unwrap();
        (engine, name, dir)
    }

    fn transcript(dir: &std::path::Path, tokens: u64) -> serde_json::Value {
        let path = dir.join(format!("t-{tokens}.jsonl"));
        let line = serde_json::json!({ "type": "assistant", "message": { "usage": { "input_tokens": 1, "cache_read_input_tokens": tokens - 1 } } });
        std::fs::write(&path, format!("{{\"type\":\"user\"}}\n{line}\n")).unwrap();
        serde_json::json!({ "hook_event_name": "PostToolUse", "transcript_path": path })
    }

    #[test]
    fn the_hook_follows_the_agents_stage() {
        let (mut engine, name, dir) = hook_engine("stage");
        engine.store.set_agent(&name, "stage", "research").unwrap();
        engine.cfg.context.stages.insert(
            "research".into(),
            crate::config::ContextOverride {
                limit_percent: Some(0),
                limit_tokens: Some(0),
                ..Default::default()
            },
        );
        assert_eq!(
            hook(&engine, &name, &transcript(&dir, 600_000)).unwrap(),
            None
        );
        let _ = std::fs::remove_dir_all(engine.agent_dir(&name));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_hook_uses_the_window_drovr_already_knows() {
        let (mut engine, name, dir) = hook_engine("known");
        engine.cfg.context.limit_tokens = 0;
        // Its last run said 200k: 60% is 120k, warned at 96k.
        engine
            .store
            .set_context(&name, 10_000, Some(200_000))
            .unwrap();
        let text = hook(&engine, &name, &transcript(&dir, 100_000)).unwrap();
        assert!(text.unwrap().contains("of your 120000-token limit"));
        let _ = std::fs::remove_dir_all(engine.agent_dir(&name));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_hook_warns_once_then_at_the_limit() {
        let (engine, name, dir) = hook_engine("warn");
        assert_eq!(
            hook(&engine, &name, &transcript(&dir, 50_000)).unwrap(),
            None
        );
        assert_eq!(engine.agent(&name).unwrap().context_tokens, 50_000);
        let first = hook(&engine, &name, &transcript(&dir, 125_000)).unwrap();
        assert!(first.unwrap().contains("Finish the step"));
        assert_eq!(
            hook(&engine, &name, &transcript(&dir, 130_000)).unwrap(),
            None
        );
        let over = hook(&engine, &name, &transcript(&dir, 155_000)).unwrap();
        assert!(over.unwrap().contains("now"));
        let warned: Vec<_> = crate::ledger::timeline(&engine.cfg, "SRE-1")
            .into_iter()
            .filter(|e| e["kind"] == "context_warned")
            .collect();
        assert_eq!(warned.len(), 1);
        let _ = std::fs::remove_dir_all(engine.agent_dir(&name));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_hook_says_nothing_without_a_readable_transcript() {
        let (engine, name, dir) = hook_engine("bad");
        let truncated = dir.join("cut.jsonl");
        std::fs::write(&truncated, "{\"type\":\"assistant\",\"message\":{\"us").unwrap();
        for input in [
            serde_json::json!({}),
            serde_json::json!({ "transcript_path": dir.join("missing.jsonl") }),
            serde_json::json!({ "transcript_path": truncated }),
        ] {
            assert_eq!(hook(&engine, &name, &input).unwrap(), None, "{input}");
        }
        assert_eq!(
            hook(&engine, "nobody", &serde_json::json!({})).unwrap(),
            None
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_hook_lets_a_fresh_session_that_starts_big_settle() {
        let (mut engine, name, dir) = hook_engine("fresh");
        engine.cfg.context.limit_tokens = 50_000;
        engine.store.reset_context(&name).unwrap();
        // Its first step is already past the limit: its prompt and checkpoint.
        assert_eq!(
            hook(&engine, &name, &transcript(&dir, 52_000)).unwrap(),
            None
        );
        assert!(!engine.agent_dir(&name).join(WARNED).exists());
        // Once it has grown a quarter of its limit, it hears about it.
        assert!(hook(&engine, &name, &transcript(&dir, 65_000))
            .unwrap()
            .is_some());
        let _ = std::fs::remove_dir_all(engine.agent_dir(&name));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_hook_is_quiet_once_the_agent_has_checkpointed() {
        let (engine, name, dir) = hook_engine("done");
        let me = engine.agent(&name).unwrap();
        engine
            .checkpoint(&me, &serde_json::json!({ "done": "d", "left": "l" }))
            .unwrap();
        assert_eq!(
            hook(&engine, &name, &transcript(&dir, 155_000)).unwrap(),
            None
        );
        // Nor while a herdr lead waits for you to restart it.
        let agent_dir = engine.agent_dir(&name);
        let _ = std::fs::remove_file(agent_dir.join("rehydrate"));
        std::fs::write(agent_dir.join("restart-pending"), "x").unwrap();
        assert_eq!(
            hook(&engine, &name, &transcript(&dir, 156_000)).unwrap(),
            None
        );
        let _ = std::fs::remove_dir_all(engine.agent_dir(&name));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_session_started_high_when_its_start_is_over_the_warning_line() {
        assert!(started_high(130_000, Some(120_000)));
        assert!(!started_high(0, Some(120_000)));
        assert!(!started_high(-1, Some(120_000)));
        assert!(!started_high(130_000, None));
    }

    #[test]
    fn the_hook_is_quiet_with_the_limits_off() {
        let (mut engine, name, dir) = hook_engine("off");
        engine.cfg.context.limit_percent = 0;
        engine.cfg.context.limit_tokens = 0;
        assert_eq!(
            hook(&engine, &name, &transcript(&dir, 900_000)).unwrap(),
            None
        );
        let _ = std::fs::remove_dir_all(engine.agent_dir(&name));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tokens_read_short() {
        for (n, want) in [
            (950, "950"),
            (184_000, "184k"),
            (184_499, "184k"),
            (1_000_000, "1M"),
            (1_200_000, "1.2M"),
        ] {
            assert_eq!(short(n), want, "{n}");
        }
    }

    #[test]
    fn percent_of_a_known_window() {
        assert_eq!(percent(184_000, Some(1_000_000)), Some(18));
        assert_eq!(percent(1, None), None);
        assert_eq!(percent(1, Some(0)), None);
    }
}
