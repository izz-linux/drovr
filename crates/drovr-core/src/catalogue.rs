//! Models' context windows from models.dev, the public catalogue OpenCode
//! itself reads. drovr keeps only `provider/model → context` from it, in
//! its data folder, and the app refreshes that once a day.

use anyhow::{bail, Result};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

pub const URL: &str = "https://models.dev/api.json";
pub const FILE: &str = "model-windows.json";
const MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);

pub type Windows = BTreeMap<String, u64>;

/// `provider/model → context` for every model that gives one.
pub fn windows_from(api: &Value) -> Windows {
    let mut out = Windows::new();
    for (provider, p) in api.as_object().into_iter().flatten() {
        for (id, m) in p["models"].as_object().into_iter().flatten() {
            if let Some(ctx) = m["limit"]["context"].as_u64().filter(|c| *c > 0) {
                out.insert(format!("{provider}/{id}"), ctx);
            }
        }
    }
    out
}

/// A model's window by its full id (`gateway/maker/model`), else by its bare
/// name, preferring the entry under the model's own maker.
pub fn lookup(w: &Windows, model: &str) -> Option<u64> {
    // Claude Code's `[1m]` and OpenCode's `#variant` are the same model.
    let model = model.split(['[', '#']).next().unwrap_or("").trim();
    if model.is_empty() {
        return None;
    }
    if let Some(v) = w.get(model) {
        return Some(*v);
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
        .find(|m| k.starts_with(m))
    };
    let mut hits: Vec<(&String, &u64)> = w
        .iter()
        .filter(|(k, _)| k.rsplit('/').next() == Some(bare))
        .collect();
    hits.sort_by_key(|(k, _)| maker(k).is_none());
    hits.first().map(|(_, v)| **v)
}

pub fn read(dir: &Path) -> Windows {
    std::fs::read_to_string(dir.join(FILE))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// `read`, kept in memory until the file changes: the hook and the agent
/// list ask on every step and every refresh.
pub fn cached(dir: &Path) -> Windows {
    use std::sync::Mutex;
    use std::time::SystemTime;
    static CACHE: Mutex<Option<(std::path::PathBuf, Option<SystemTime>, Windows)>> =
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

/// Fetches the catalogue and saves its windows. A failed or empty fetch
/// leaves the saved copy as it was.
pub fn refresh_with(dir: &Path, fetch: impl FnOnce() -> Result<Value>) -> Result<usize> {
    let w = windows_from(&fetch()?);
    if w.is_empty() {
        bail!("models.dev returned no context windows");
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
                "openai/gpt-6.2-sol": { "limit": { "context": 1050000, "input": 922000, "output": 128000 } },
                "anthropic/claude-opus-5.5": { "limit": { "context": 1000000, "output": 128000 } },
                "cloudflare/auto": { "limit": {} },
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
    fn keeps_each_models_context_by_provider_and_id() {
        let w = windows_from(&api());
        assert_eq!(
            w.get("cloudflare-ai-gateway/openai/gpt-6.2-sol"),
            Some(&1_050_000)
        );
        assert_eq!(w.get("anthropic/claude-opus-5-5"), Some(&1_000_000));
        assert!(!w.contains_key("cloudflare-ai-gateway/cloudflare/auto"));
        assert_eq!(w.len(), 4);
    }

    #[test]
    fn finds_a_model_by_its_full_id_or_its_bare_name() {
        let w = windows_from(&api());
        assert_eq!(
            lookup(&w, "cloudflare-ai-gateway/openai/gpt-6.2-sol"),
            Some(1_050_000)
        );
        // Claude Code's ids have no provider: the model's maker wins.
        assert_eq!(lookup(&w, "claude-opus-5-5"), Some(1_000_000));
        assert_eq!(lookup(&w, "claude-opus-5-5[1m]"), Some(1_000_000));
        assert_eq!(
            lookup(&w, "cloudflare-ai-gateway/openai/gpt-6.2-sol#xhigh"),
            Some(1_050_000)
        );
        assert_eq!(lookup(&w, "cloudflare-ai-gateway/openai/mystery"), None);
        assert_eq!(lookup(&w, "mystery"), None);
        assert_eq!(lookup(&w, ""), None);
    }

    fn temp() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("drovr-cat-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_refresh_writes_the_windows_and_a_failed_one_keeps_them() {
        let dir = temp();
        assert!(due(&dir));
        assert_eq!(refresh_with(&dir, || Ok(api())).unwrap(), 4);
        assert!(!due(&dir));
        assert_eq!(
            read(&dir).get("anthropic/claude-opus-5-5"),
            Some(&1_000_000)
        );
        assert!(refresh_with(&dir, || anyhow::bail!("offline")).is_err());
        assert_eq!(read(&dir).len(), 4);
        // An empty catalogue doesn't replace a good one.
        assert!(refresh_with(&dir, || Ok(json!({}))).is_err());
        assert_eq!(read(&dir).len(), 4);
        let _ = std::fs::remove_dir_all(&dir);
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
