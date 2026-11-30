//! The personal profile the self-improvement builder runs under: its Keychain
//! entry, the setup check, PR branch names, and what it may touch.

use crate::config::{expand_tilde, Config};
use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

pub const STAGE: &str = "self_improve";
pub const KEYCHAIN_SERVICE: &str = "drovr-self-improve";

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
        let out = Command::new("security")
            .args(["find-generic-password", "-s", KEYCHAIN_SERVICE, "-w"])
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
        let out = Command::new("security")
            .args([
                "add-generic-password",
                "-U",
                "-s",
                KEYCHAIN_SERVICE,
                "-a",
                "drovr",
                "-w",
            ])
            .arg(key)
            .output()
            .map_err(|e| anyhow!("couldn't run security: {e}"))?;
        if !out.status.success() {
            bail!("couldn't save the personal key to the Keychain");
        }
        Ok(())
    }

    fn exists(&self) -> bool {
        self.get().is_ok()
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Setup {
    pub ok: bool,
    pub missing: Vec<String>,
}

fn is_git_repo(dir: &str) -> bool {
    if dir.trim().is_empty() {
        return false;
    }
    Command::new("git")
        .args(["-C", &expand_tilde(dir), "rev-parse", "--git-dir"])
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
    if !kc.exists() {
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
    Setup {
        ok: missing.is_empty(),
        missing,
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

fn normalize(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    Some(out)
}

fn path_inside(path: &str, root: &Path) -> bool {
    let p = Path::new(path);
    let full = if p.is_absolute() {
        p.to_path_buf()
    } else {
        root.join(p)
    };
    match (normalize(&full), normalize(root)) {
        (Some(f), Some(r)) => f.starts_with(r),
        _ => false,
    }
}

fn command_inside(cmd: &str, root: &Path) -> bool {
    let bytes = cmd.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'`' {
            return false;
        }
        if b == b'$' {
            if let Some(n) = bytes.get(i + 1) {
                if *n == b'(' || *n == b'{' || *n == b'_' || n.is_ascii_alphabetic() {
                    return false;
                }
            }
        }
    }
    let seps = |c: char| c.is_whitespace() || ";|&<>()=\"'".contains(c);
    for token in cmd.split(seps).filter(|t| !t.is_empty()) {
        if token.contains('~') || token.split('/').any(|seg| seg == "..") {
            return false;
        }
        if token.starts_with('/') && token != "/dev/null" && !path_inside(token, root) {
            return false;
        }
    }
    true
}

/// Whether a builder's tool call stays inside its worktree. When unsure, no.
pub fn inside_worktree(tool: &str, input: &Value, root: &Path) -> bool {
    match tool {
        "Edit" | "Write" | "Read" | "MultiEdit" => input
            .get("file_path")
            .and_then(Value::as_str)
            .is_some_and(|p| path_inside(p, root)),
        "Bash" => input
            .get("command")
            .and_then(Value::as_str)
            .is_some_and(|c| command_inside(c, root)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct FakeKeychain(Option<String>);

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

    fn repo() -> String {
        let dir = std::env::temp_dir().join(format!(
            "drovr-self-improve-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let ok = Command::new("git")
            .args(["init", "-q"])
            .arg(&dir)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        dir.to_string_lossy().into_owned()
    }

    fn configured(source_dir: &str) -> Config {
        let mut cfg = Config::default();
        cfg.self_improve.source_dir = source_dir.into();
        cfg.self_improve.git_email = "me@example.com".into();
        cfg.self_improve.signing_key = "~/.ssh/id_ed25519.pub".into();
        cfg
    }

    #[test]
    fn setup_names_whats_missing() {
        let good = repo();
        let mut no_email = configured(&good);
        no_email.self_improve.git_email.clear();
        let mut no_signing_key = configured(&good);
        no_signing_key.self_improve.signing_key.clear();
        let mut bad_format = configured(&good);
        bad_format.self_improve.signing_format = "x".into();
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
        ];
        for (name, cfg, kc, want) in cases {
            let s = setup(&cfg, &kc);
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
        assert_eq!(s.missing.len(), 5, "{:?}", s.missing);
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
            (file("MultiEdit", "/w/a/../b.rs"), true),
            (file("Edit", "/wx/a.rs"), false),
            (file("Edit", "a.rs"), true),
            (file("Edit", "../a.rs"), false),
            (file("Read", "/w/x"), true),
            (("Edit", json!({})), false),
            (bash("cargo test"), true),
            (bash("cd .. && ls"), false),
            (bash("cat ~/.ssh/id"), false),
            (bash("rm -rf /tmp/x"), false),
            (bash("git -C /w status"), true),
            (bash("git -C /w2 status"), false),
            (bash("gh pr create --fill"), true),
            (bash("cat --file=/etc/passwd"), false),
            (bash("cat \"/etc/passwd\""), false),
            (bash("ls /w/src; cat /etc/passwd"), false),
            (bash("echo $(cat /etc/passwd)"), false),
            (bash("echo `id`"), false),
            (bash("cat ${HOME}/x"), false),
            (bash("cat $HOME/x"), false),
            (bash("cargo test 2>/dev/null"), true),
            (("Bash", json!({})), false),
            (("WebFetch", json!({ "url": "https://x" })), false),
            (("Glob", json!({})), false),
        ];
        for ((tool, input), want) in cases {
            assert_eq!(inside_worktree(tool, &input, root), want, "{tool} {input}");
        }
    }
}
