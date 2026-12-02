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

/// A model's context window: what its CLI reports, else the longest prefix
/// of its id in `context.windows`.
pub fn window_for(cfg: &Config, model: &str, reported: Option<u64>) -> Option<u64> {
    if let Some(w) = reported.filter(|w| *w > 0) {
        return Some(w);
    }
    if model.is_empty() {
        return None;
    }
    cfg.context
        .windows
        .iter()
        .filter(|(prefix, _)| model.starts_with(prefix.as_str()))
        .max_by_key(|(prefix, _)| prefix.len())
        .map(|(_, w)| *w)
}

/// The lower of `limit_percent` of the window and `limit_tokens`, leaving
/// out either that's 0. None when neither applies.
pub fn budget(cfg: &Config, window: Option<u64>) -> Option<Budget> {
    let c = &cfg.context;
    let by_percent = window
        .filter(|_| c.limit_percent > 0)
        .map(|w| w * u64::from(c.limit_percent) / 100);
    let by_tokens = (c.limit_tokens > 0).then_some(c.limit_tokens);
    let limit = match (by_percent, by_tokens) {
        (Some(a), Some(b)) => a.min(b),
        (a, b) => a.or(b)?,
    };
    Some(Budget {
        limit,
        warn: limit * u64::from(c.warn_at_percent_of_limit) / 100,
        window,
    })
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
    fn a_models_window_comes_from_the_cli_or_the_longest_prefix() {
        let mut c = Config::default();
        assert_eq!(window_for(&c, "claude-opus-5-5", None), Some(1_000_000));
        assert_eq!(window_for(&c, "claude-haiku-5-5", None), Some(200_000));
        assert_eq!(
            window_for(&c, "claude-opus-5-5", Some(200_000)),
            Some(200_000)
        );
        assert_eq!(window_for(&c, "mystery", None), None);
        assert_eq!(window_for(&c, "", None), None);
        c.context.windows.insert("claude-opus-5".into(), 500_000);
        assert_eq!(window_for(&c, "claude-opus-5-5", None), Some(500_000));
        assert_eq!(window_for(&c, "claude-opus-4-1", None), Some(1_000_000));
    }

    #[test]
    fn percent_of_a_known_window() {
        assert_eq!(percent(184_000, Some(1_000_000)), Some(18));
        assert_eq!(percent(1, None), None);
        assert_eq!(percent(1, Some(0)), None);
    }
}
