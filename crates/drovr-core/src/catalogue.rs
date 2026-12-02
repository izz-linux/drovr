//! Models from models.dev, the public catalogue OpenCode itself reads.
//! drovr keeps only each model's context window and effort levels, by
//! `provider/model`, in its data folder, and the app refreshes that once a
//! day.

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

pub const URL: &str = "https://models.dev/api.json";
pub const FILE: &str = "models.json";
const MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// What drovr keeps of one model.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Model {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<u64>,
    /// Its effort levels: None when the catalogue doesn't say, empty when
    /// it doesn't reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub efforts: Option<Vec<String>>,
}

pub type Models = BTreeMap<String, Model>;

/// `provider/model` for every model with a window or a word on reasoning.
pub fn models_from(api: &Value) -> Models {
    let mut out = Models::new();
    for (provider, p) in api.as_object().into_iter().flatten() {
        for (id, m) in p["models"].as_object().into_iter().flatten() {
            let context = m["limit"]["context"].as_u64().filter(|c| *c > 0);
            // No reasoning: no levels. Reasoning with levels: those. Reasoning
            // without (only a token budget, say): unknown, so it can be typed.
            let efforts = match m["reasoning"].as_bool() {
                Some(false) => Some(vec![]),
                Some(true) => {
                    let levels: Vec<String> = m["reasoning_options"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|o| o["type"] == "effort")
                        .flat_map(|o| o["values"].as_array().cloned().unwrap_or_default())
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect();
                    (!levels.is_empty()).then_some(levels)
                }
                None => None,
            };
            if context.is_some() || efforts.is_some() {
                out.insert(format!("{provider}/{id}"), Model { context, efforts });
            }
        }
    }
    out
}

/// A model by its full id (`gateway/maker/model`), else by its bare name,
/// preferring the entry under the model's own maker.
pub fn find<'a>(m: &'a Models, model: &str) -> Option<&'a Model> {
    // Claude Code's `[1m]` and OpenCode's `#variant` are the same model.
    let model = model.split(['[', '#']).next().unwrap_or("").trim();
    if model.is_empty() {
        return None;
    }
    if let Some(v) = m.get(model) {
        return Some(v);
    }
    let bare = model.rsplit('/').next().unwrap_or(model);
    let maker = |k: &str| {
        let k = k.to_lowercase();
        [
            "anthropic",
            "openai",
            "google",
            "xai",
            "deepseek",
            "moonshotai",
            "alibaba",
            "meta",
        ]
        .into_iter()
        .find(|mk| k.starts_with(mk))
    };
    let mut hits: Vec<(&String, &Model)> = m
        .iter()
        .filter(|(k, _)| k.rsplit('/').next() == Some(bare))
        .collect();
    hits.sort_by_key(|(k, _)| maker(k).is_none());
    hits.first().map(|(_, v)| *v)
}

pub fn window(m: &Models, model: &str) -> Option<u64> {
    find(m, model).and_then(|x| x.context)
}

pub fn efforts(m: &Models, model: &str) -> Option<Vec<String>> {
    find(m, model).and_then(|x| x.efforts.clone())
}

/// Levels set in the config that the model they're for doesn't have, as
/// lines to show when you save it. Only models whose levels the catalogue
/// knows are checked; `[effort]` prefixes against every model they match.
pub fn effort_warnings(cfg: &crate::config::Config, m: &Models) -> Vec<String> {
    let mut out = vec![];
    let bad = |levels: Vec<Vec<String>>, level: &str| {
        let known: Vec<&Vec<String>> = levels.iter().filter(|l| !l.is_empty()).collect();
        (!known.is_empty() && !known.iter().any(|l| l.iter().any(|x| x == level)))
            .then(|| known[0].join(", "))
    };
    for (prefix, level) in &cfg.effort {
        let matching: Vec<Vec<String>> = m
            .iter()
            .filter(|(id, _)| {
                id.starts_with(prefix.as_str())
                    || id
                        .rsplit('/')
                        .next()
                        .is_some_and(|b| b.starts_with(prefix.as_str()))
            })
            .filter_map(|(_, x)| x.efforts.clone())
            .collect();
        if let Some(have) = bad(matching, level.trim()) {
            out.push(format!(
                "[effort] \"{prefix}\" = \"{level}\": those models' levels are {have}"
            ));
        }
    }
    let mut one = |key: String, model: &str, level: &str| {
        if model.trim().is_empty() || level.trim().is_empty() {
            return;
        }
        if let Some(have) = bad(efforts(m, model).into_iter().collect(), level.trim()) {
            out.push(format!("{key} = \"{level}\": {model}'s levels are {have}"));
        }
    };
    for (stage, level) in &cfg.stages.efforts {
        one(
            format!("stages.efforts.{stage}"),
            cfg.stages.model(stage),
            level,
        );
    }
    one(
        "defaults.effort".into(),
        &cfg.defaults.model,
        &cfg.defaults.effort,
    );
    one(
        "opencode.effort".into(),
        &cfg.opencode.model,
        &cfg.opencode.effort,
    );
    one("codex.effort".into(), &cfg.codex.model, &cfg.codex.effort);
    out
}

pub fn read(dir: &Path) -> Models {
    std::fs::read_to_string(dir.join(FILE))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// `read`, kept in memory until the file changes: the hook and the agent
/// list ask on every step and every refresh.
pub fn cached(dir: &Path) -> Models {
    use std::sync::Mutex;
    use std::time::SystemTime;
    static CACHE: Mutex<Option<(std::path::PathBuf, Option<SystemTime>, Models)>> =
        Mutex::new(None);
    let stamp = std::fs::metadata(dir.join(FILE))
        .and_then(|m| m.modified())
        .ok();
    let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    match &*c {
        Some((d, s, w)) if d == dir && *s == stamp => w.clone(),
        _ => {
            let w = read(dir);
            *c = Some((dir.to_path_buf(), stamp, w.clone()));
            w
        }
    }
}

/// No saved copy, or one over a day old.
pub fn due(dir: &Path) -> bool {
    std::fs::metadata(dir.join(FILE))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_none_or(|age| age > MAX_AGE)
}

/// Fetches the catalogue and saves its models. A failed or empty fetch
/// leaves the saved copy as it was.
pub fn refresh_with(dir: &Path, fetch: impl FnOnce() -> Result<Value>) -> Result<usize> {
    let w = models_from(&fetch()?);
    if w.is_empty() {
        bail!("models.dev returned no models");
    }
    let tmp = dir.join(format!("{FILE}.tmp"));
    std::fs::write(&tmp, serde_json::to_vec(&w)?)?;
    std::fs::rename(&tmp, dir.join(FILE))?;
    Ok(w.len())
}

pub fn refresh(dir: &Path) -> Result<usize> {
    refresh_with(dir, || {
        Ok(ureq::get(URL)
            .timeout(Duration::from_secs(30))
            .call()?
            .into_json()?)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn api() -> serde_json::Value {
        json!({
            "cloudflare-ai-gateway": { "models": {
                "openai/gpt-6.2-sol": { "limit": { "context": 1050000, "input": 922000, "output": 128000 },
                    "reasoning": true,
                    "reasoning_options": [{ "type": "toggle" }, { "type": "effort", "values": ["none", "low", "high", "xhigh"] }] },
                "openai/gpt-4o": { "limit": { "context": 128000 }, "reasoning": false },
                "anthropic/claude-opus-5.5": { "limit": { "context": 1000000, "output": 128000 } },
                "cloudflare/auto": { "limit": {} },
                "anthropic/budget-only": { "limit": { "context": 200000 }, "reasoning": true,
                    "reasoning_options": [{ "type": "budget_tokens" }] },
                "google/no-window": { "limit": {}, "reasoning": true,
                    "reasoning_options": [{ "type": "effort", "values": ["low", "high"] }] },
            } },
            "anthropic": { "models": {
                "claude-opus-5-5": { "limit": { "context": 1000000 } },
            } },
            "some-reseller": { "models": {
                "claude-opus-5-5": { "limit": { "context": 200000 } },
            } },
            "broken": "not an object",
        })
    }

    #[test]
    fn keeps_each_models_context_and_efforts_by_provider_and_id() {
        let m = models_from(&api());
        assert_eq!(
            m["cloudflare-ai-gateway/openai/gpt-6.2-sol"].context,
            Some(1_050_000)
        );
        assert_eq!(m["anthropic/claude-opus-5-5"].context, Some(1_000_000));
        assert!(!m.contains_key("cloudflare-ai-gateway/cloudflare/auto"));
        // Kept for its efforts though it has no window.
        assert_eq!(m["cloudflare-ai-gateway/google/no-window"].context, None);
        assert_eq!(m.len(), 7);
    }

    #[test]
    fn a_models_efforts_are_its_own_levels() {
        let m = models_from(&api());
        let levels = |s: &[&str]| Some(s.iter().map(|l| l.to_string()).collect::<Vec<_>>());
        assert_eq!(
            efforts(&m, "cloudflare-ai-gateway/openai/gpt-6.2-sol"),
            levels(&["none", "low", "high", "xhigh"])
        );
        assert_eq!(
            efforts(&m, "gpt-6.2-sol#high"),
            levels(&["none", "low", "high", "xhigh"])
        );
        // No reasoning: no levels to pick.
        assert_eq!(
            efforts(&m, "cloudflare-ai-gateway/openai/gpt-4o"),
            Some(vec![])
        );
        // Not said: unknown.
        assert_eq!(efforts(&m, "claude-opus-5-5"), None);
        // It reasons but names no levels: unknown too, not "doesn't reason".
        assert_eq!(
            efforts(&m, "cloudflare-ai-gateway/anthropic/budget-only"),
            None
        );
        assert_eq!(efforts(&m, "mystery"), None);
    }

    #[test]
    fn finds_a_model_by_its_full_id_or_its_bare_name() {
        let m = models_from(&api());
        assert_eq!(
            window(&m, "cloudflare-ai-gateway/openai/gpt-6.2-sol"),
            Some(1_050_000)
        );
        // Claude Code's ids have no provider: the model's maker wins.
        assert_eq!(window(&m, "claude-opus-5-5"), Some(1_000_000));
        assert_eq!(window(&m, "claude-opus-5-5[1m]"), Some(1_000_000));
        assert_eq!(
            window(&m, "cloudflare-ai-gateway/openai/gpt-6.2-sol#xhigh"),
            Some(1_050_000)
        );
        assert_eq!(window(&m, "cloudflare-ai-gateway/google/no-window"), None);
        assert_eq!(window(&m, "cloudflare-ai-gateway/openai/mystery"), None);
        assert_eq!(window(&m, "mystery"), None);
        assert_eq!(window(&m, ""), None);
    }

    fn temp() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("drovr-cat-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_refresh_writes_the_models_and_a_failed_one_keeps_them() {
        let dir = temp();
        assert!(due(&dir));
        assert_eq!(refresh_with(&dir, || Ok(api())).unwrap(), 7);
        assert!(!due(&dir));
        assert_eq!(
            window(&read(&dir), "anthropic/claude-opus-5-5"),
            Some(1_000_000)
        );
        assert!(refresh_with(&dir, || anyhow::bail!("offline")).is_err());
        assert_eq!(read(&dir).len(), 7);
        // An empty catalogue doesn't replace a good one.
        assert!(refresh_with(&dir, || Ok(json!({}))).is_err());
        assert_eq!(read(&dir).len(), 7);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn warns_about_effort_levels_a_model_doesnt_have() {
        let m = models_from(&api());
        let mut cfg = crate::config::Config::default();
        assert!(effort_warnings(&cfg, &m).is_empty());
        cfg.effort.insert("gpt-6.2".into(), "hihg".into());
        cfg.effort.insert("gpt-6.2-sol".into(), "xhigh".into());
        cfg.effort.insert("mystery".into(), "whatever".into());
        cfg.stages
            .models
            .insert("research".into(), "gw/openai/gpt-6.2-sol".into());
        cfg.stages.efforts.insert("research".into(), "max".into());
        cfg.stages.efforts.insert("build".into(), "max".into());
        cfg.opencode.model = "cloudflare-ai-gateway/openai/gpt-6.2-sol".into();
        cfg.opencode.effort = "low".into();
        let w = effort_warnings(&cfg, &m);
        assert_eq!(w.len(), 2, "{w:?}");
        assert!(
            w[0].contains("[effort] \"gpt-6.2\" = \"hihg\"")
                && w[0].contains("none, low, high, xhigh"),
            "{}",
            w[0]
        );
        assert!(
            w[1].contains("stages.efforts.research = \"max\""),
            "{}",
            w[1]
        );
    }

    #[test]
    fn nothing_saved_reads_as_empty() {
        let dir = temp();
        assert!(read(&dir).is_empty());
        std::fs::write(dir.join(FILE), "not json").unwrap();
        assert!(read(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
