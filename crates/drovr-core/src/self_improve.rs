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
        Command::new("security")
            .args(["find-generic-password", "-s", KEYCHAIN_SERVICE])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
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

/// Inside the worktree and not a `.git` entry or anything under one, at any
/// depth and in any case: a rewritten gitfile points git at another repo.
fn path_writable(path: &str, base: &Path, root: &Path) -> bool {
    if !path_inside(path, base, root) {
        return false;
    }
    match (resolve(&base.join(path)), resolve(root)) {
        (Some(full), Some(root)) => full.strip_prefix(&root).is_ok_and(|rel| {
            !rel.components()
                .any(|c| c.as_os_str().eq_ignore_ascii_case(".git"))
        }),
        _ => false,
    }
}

const CARGO_SUBS: &[&str] = &["build", "test", "check", "clippy", "fmt", "run"];
const PNPM_SCRIPTS: &[&str] = &["check", "build", "test", "cli"];
const PNPM_INSTALL_FLAGS: &[&str] = &["--frozen-lockfile", "--prefer-offline", "--offline"];
const PLAIN_CMDS: &[&str] = &[
    "ls", "cat", "head", "tail", "wc", "grep", "rg", "find", "diff", "mkdir", "touch", "mv", "cp",
    "rm", "true",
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
    "fetch",
    "push",
];
const FIND_DANGEROUS: &[&str] = &[
    "-exec", "-execdir", "-delete", "-ok", "-okdir", "-fprint", "-fprintf", "-fls",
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

/// `gh pr create` with a fixed set of flags, each at most once.
fn pr_create_ok(args: &[String]) -> bool {
    let mut seen: Vec<&str> = Vec::new();
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let flag = flag.as_str();
        if seen.contains(&flag) {
            return false;
        }
        seen.push(flag);
        match flag {
            "--draft" | "--fill" => {}
            "--title" | "--body" => match it.next() {
                Some(v) if text_ok(v) => {}
                _ => return false,
            },
            "--base" | "--head" => match it.next() {
                Some(v) if name_ok(v) => {}
                _ => return false,
            },
            _ => return false,
        }
    }
    true
}

/// `gh pr view [<number or branch>] [--json <fields>] [--web]`.
fn pr_view_ok(args: &[String]) -> bool {
    let mut positional = false;
    let (mut json, mut web) = (false, false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--web" if !web => web = true,
            "--json" if !json => match it.next() {
                Some(f)
                    if !f.is_empty() && f.chars().all(|c| c.is_ascii_alphabetic() || c == ',') =>
                {
                    json = true
                }
                _ => return false,
            },
            other if !other.starts_with('-') && !positional && name_ok(other) => positional = true,
            _ => return false,
        }
    }
    true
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

const PUSH_PREFIXES: &[&str] = &[
    "feat", "fix", "docs", "chore", "refactor", "test", "ci", "perf", "build",
];

/// `origin <name>` where the name is a Conventional Commit type branch.
fn push_ok(args: &[String]) -> bool {
    let rest = match args {
        [flag, rest @ ..] if flag == "-u" || flag == "--set-upstream" => rest,
        rest => rest,
    };
    let [remote, name] = rest else {
        return false;
    };
    let Some((prefix, tail)) = name.split_once('/') else {
        return false;
    };
    remote == "origin"
        && PUSH_PREFIXES.contains(&prefix)
        && !tail.is_empty()
        && !name.contains("..")
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "._/-".contains(c))
}

fn fetch_ok(args: &[String]) -> bool {
    match args {
        [] => true,
        [remote] => remote == "origin",
        [remote, name] => remote == "origin" && name_ok(name),
        _ => false,
    }
}

fn git_ok(sub: &str, rest: &[String]) -> bool {
    match sub {
        "commit" => commit_ok(rest),
        "push" => push_ok(rest),
        "fetch" => fetch_ok(rest),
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
                && (matches!(sub, "commit" | "push") || args_ok(cmd, args, cwd, root))
        }
        "gh" => {
            at_root
                && sub == "pr"
                && match rest {
                    [action, flags @ ..] if action == "create" => pr_create_ok(flags),
                    [action, flags @ ..] if action == "view" => pr_view_ok(flags),
                    _ => false,
                }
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
        "find" => !args.iter().any(|a| FIND_DANGEROUS.contains(&a.as_str())),
        "rg" => !args.iter().any(|a| a.starts_with("--pre")),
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
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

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

    struct Tmp(PathBuf);

    impl Tmp {
        fn new() -> Tmp {
            static N: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "drovr-self-improve-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Tmp(dir.canonicalize().unwrap())
        }

        fn repo() -> Tmp {
            let t = Tmp::new();
            let ok = Command::new("git")
                .args(["init", "-q"])
                .arg(&t.0)
                .status()
                .unwrap()
                .success();
            assert!(ok);
            t
        }

        fn s(&self) -> String {
            self.0.to_string_lossy().into_owned()
        }
    }

    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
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
        let good_dir = Tmp::repo();
        let good = good_dir.s();
        let plain_dir = Tmp::new();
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
            (bash("git push origin fix/a-b"), true),
            (
                bash("gh pr create --title \"feat: x\" --body \"y\" --base main"),
                true,
            ),
            (bash("gh pr create --fill --draft --head feat/x"), true),
            (bash("gh pr view 12 --json url"), true),
            (bash("gh pr view feat/x --web"), true),
            (bash("gh pr view"), true),
            (bash("git branch --show-current"), true),
            (bash("git branch"), true),
            (bash("git restore a.rs"), true),
            (bash("git push origin main"), false),
            (bash("git push -u origin HEAD"), false),
            (bash("git fetch --all"), false),
            (bash("git fetch origin main --upload-pack=x"), false),
            (bash("git fetch origin"), true),
            (bash("git fetch origin feat/x"), true),
            (bash("gh pr create --title=\"a b\" --body \"c d\""), false),
            (bash("git log -1"), true),
            (bash("cargo test --workspace"), true),
            (bash("cd app && pnpm check"), true),
            (bash("git commit -m \"feat: add x\""), true),
            (bash("git push -u origin feat/x"), true),
            (bash("git log HEAD~1"), true),
            (bash("gh pr create --title \"feat: x\" --body \"y\""), true),
            (bash("gh pr view 12"), true),
            (bash("ls /dev/null"), true),
            (bash("gh pr create --fill"), true),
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
}
