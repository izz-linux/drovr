//! Releases agents wait for. An agent whose work depends on a release
//! (`wait_for_release`) is woken when that release is out. If a newer one
//! comes out first, the plan was probably overtaken, so you're asked in the
//! Inbox whether to wait on that one instead, keep waiting, or stop.

use crate::engine::{truncate, Engine};
use crate::shell::{self, quote};
use crate::store::{Item, ReleaseWait};
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use std::time::Duration;

/// A release as `gh release list --json tagName,isDraft,isPrerelease` has it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Release {
    pub tag: String,
    pub draft: bool,
    pub prerelease: bool,
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// The release it waits for is out, under this tag.
    Released(String),
    /// It isn't, but this newer one is, and you haven't been asked about it.
    Jumped(String),
    Waiting,
}

/// A tag as a package prefix and version numbers: `app-v1.10.0` is
/// (`app-`, [1, 10, 0]), `v1.10.0` and `1.10.0` are (``, [1, 10, 0]). None
/// for a tag that isn't a plain version (`nightly`, `v1.11.0-rc.1`).
fn version_of(tag: &str) -> Option<(&str, Vec<u64>)> {
    let i = tag.find(|c: char| c.is_ascii_digit())?;
    let prefix = tag[..i].strip_suffix('v').unwrap_or(&tag[..i]);
    let nums = tag[i..]
        .split('.')
        .map(|n| n.parse().ok())
        .collect::<Option<Vec<u64>>>()?;
    Some((prefix, nums))
}

/// `a` is newer than `b`, padding the shorter with zeros (`1.10` is `1.10.0`).
fn newer(a: &[u64], b: &[u64]) -> bool {
    let n = a.len().max(b.len());
    let pad = |v: &[u64]| {
        (0..n)
            .map(|i| v.get(i).copied().unwrap_or(0))
            .collect::<Vec<_>>()
    };
    pad(a) > pad(b)
}

/// What became of a wait, given a repo's releases.
pub fn decide(w: &ReleaseWait, releases: &[Release]) -> Outcome {
    let out: Vec<&Release> = releases.iter().filter(|r| !r.draft).collect();
    let want = version_of(&w.version);
    let same = |tag: &str| match (&want, version_of(tag)) {
        (Some((p, v)), Some((q, u))) => *p == q && !newer(v, &u) && !newer(&u, v),
        _ => tag == w.version,
    };
    if let Some(r) = out.iter().find(|r| same(&r.tag)) {
        return Outcome::Released(r.tag.clone());
    }
    let Some((prefix, target)) = want else {
        return Outcome::Waiting;
    };
    let latest = out
        .iter()
        .filter(|r| !r.prerelease)
        .filter_map(|r| version_of(&r.tag).map(|(p, v)| (r, p, v)))
        .filter(|(_, p, v)| *p == prefix && newer(v, &target))
        .max_by(|a, b| {
            if newer(&a.2, &b.2) {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Less
            }
        });
    match latest {
        Some((r, _, _)) if r.tag != w.asked => Outcome::Jumped(r.tag.clone()),
        _ => Outcome::Waiting,
    }
}

/// Wait for `version` of `repo`, replacing any wait `agent` had on it.
/// `by` is who set it: the agent, its lead, or you.
pub fn set(engine: &Engine, agent: &str, repo: &str, version: &str, by: &str) -> Result<()> {
    let (repo, version) = (repo.trim(), version.trim());
    engine.agent(agent)?;
    if !valid_repo(repo) {
        bail!("repo must be owner/repo, not {repo:?}");
    }
    if version.is_empty() {
        bail!("say which release to wait for, as it's tagged (e.g. v1.10.0)");
    }
    engine.store.set_release_wait(agent, repo, version)?;
    engine.record(
        agent,
        "release_wait",
        json!({ "repo": repo, "version": version, "by": by }),
    );
    Ok(())
}

/// Stop waiting on `repo`.
pub fn clear(engine: &Engine, agent: &str, repo: &str, by: &str) -> Result<()> {
    if !engine.store.clear_release_wait(agent, repo.trim())? {
        bail!("{agent} isn't waiting on a release of {repo}");
    }
    engine.record(
        agent,
        "release_wait_cleared",
        json!({ "repo": repo.trim(), "by": by }),
    );
    Ok(())
}

fn valid_repo(repo: &str) -> bool {
    repo.split_once('/').is_some_and(|(o, r)| {
        let ok = |s: &str| {
            !s.is_empty()
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        };
        ok(o) && ok(r)
    })
}

fn gh_json(cmd: &str) -> Result<Value> {
    let out = shell::sh(cmd, None, None, Duration::from_secs(60))?.into_stdout(cmd)?;
    serde_json::from_str(out.trim()).map_err(|e| anyhow!("`{cmd}` didn't print JSON: {e}"))
}

fn releases_of(gh: &str, repo: &str) -> Result<Vec<Release>> {
    let v = gh_json(&format!(
        "{gh} release list --repo {} --json tagName,isDraft,isPrerelease --limit 50",
        quote(repo)
    ))?;
    Ok(v.as_array()
        .into_iter()
        .flatten()
        .map(|r| Release {
            tag: r["tagName"].as_str().unwrap_or("").to_string(),
            draft: r["isDraft"].as_bool().unwrap_or(false),
            prerelease: r["isPrerelease"].as_bool().unwrap_or(false),
        })
        .filter(|r| !r.tag.is_empty())
        .collect())
}

/// Look at the releases of every repo an agent waits on, and act. A repo
/// gh can't read is skipped until the next poll.
pub fn poll(engine: &Engine) {
    let waits = match engine.store.release_waits() {
        Ok(w) => w,
        Err(e) => {
            eprintln!("drovr: couldn't read release waits: {e:#}");
            return;
        }
    };
    let gh = &engine.cfg.watch.gh;
    let mut seen: std::collections::BTreeMap<String, Vec<Release>> = Default::default();
    for w in waits {
        if !seen.contains_key(&w.repo) {
            match releases_of(gh, &w.repo) {
                Ok(r) => seen.insert(w.repo.clone(), r),
                Err(e) => {
                    eprintln!("drovr: couldn't list {}'s releases: {e:#}", w.repo);
                    continue;
                }
            };
        }
        let Some(agent) = engine.agent(&w.agent).ok() else {
            let _ = engine.store.clear_release_wait(&w.agent, &w.repo);
            continue;
        };
        match decide(&w, &seen[&w.repo]) {
            Outcome::Released(tag) => released(engine, &agent, &w, &tag),
            Outcome::Jumped(tag) => jumped(engine, &w, &tag),
            Outcome::Waiting => {}
        }
    }
}

/// Wake the agent with the release's notes; a stopped one's comes to you.
fn released(engine: &Engine, agent: &crate::store::Agent, w: &ReleaseWait, tag: &str) {
    let gh = &engine.cfg.watch.gh;
    let view = gh_json(&format!(
        "{gh} release view {} --repo {} --json body,url",
        quote(tag),
        quote(&w.repo)
    ))
    .unwrap_or_default();
    let notes = truncate(view["body"].as_str().unwrap_or("").trim(), 3000);
    let mut text = format!(
        "[drovr] {} {tag} is out: the release you were waiting for.",
        w.repo
    );
    if let Some(url) = view["url"].as_str() {
        text += &format!(
            "
{url}"
        );
    }
    if !notes.is_empty() {
        text += &format!(
            "

Release notes:
{notes}"
        );
    }
    text += &format!(
        "

Check that what you depend on is in it (`gh release view {tag} --repo {}`), then carry on.",
        w.repo
    );
    let _ = engine.store.clear_release_wait(&w.agent, &w.repo);
    let data = json!({ "reason": "release", "repo": w.repo, "tag": tag, "by": "watcher" });
    if agent.run_state == "stopped" {
        let payload = json!({ "agent": agent.name, "text": text, "trigger": "release" });
        let body = text.trim_start_matches("[drovr] ").to_string();
        let title = format!("{} {tag} is out", w.repo);
        let options = [format!("Send to {}", agent.name)];
        match engine
            .store
            .add_item(&agent.name, "watch", &title, &body, &options, &payload)
        {
            Ok(id) => engine.record_item(id),
            Err(e) => eprintln!("drovr: couldn't add a release item: {e:#}"),
        }
        return;
    }
    engine.record(&agent.name, "wake", data);
    if let Err(e) = engine.prompt(&agent.name, &text) {
        eprintln!("drovr: couldn't wake {}: {e:#}", agent.name);
    }
}

/// Ask you whether a newer release should be waited on instead.
fn jumped(engine: &Engine, w: &ReleaseWait, tag: &str) {
    if engine
        .store
        .set_release_asked(&w.agent, &w.repo, tag)
        .is_err()
    {
        return;
    }
    let title = format!("{}: {} is out, not {}", w.agent, tag, w.version);
    let body = format!(
        "{} is waiting for {} {}, which isn't out, but {tag} is. If the work it waits on went out in {tag}, wait on that instead, or type the tag it will be in.",
        w.agent, w.repo, w.version
    );
    let options = [
        format!("Wait on {tag}"),
        "Keep waiting".to_string(),
        "Clear".to_string(),
    ];
    let payload = json!({ "agent": w.agent, "repo": w.repo, "version": w.version, "tag": tag });
    match engine
        .store
        .add_item("watcher", "release_wait", &title, &body, &options, &payload)
    {
        Ok(id) => engine.record_item(id),
        Err(e) => eprintln!("drovr: couldn't add a release item: {e:#}"),
    }
}

/// Your answer to a jumped release: `Wait on <tag>`, `Keep waiting`,
/// `Clear`, or another tag you typed to wait on instead.
pub fn answer(engine: &Engine, item: &Item, answer: &str) -> Result<()> {
    let p = &item.payload;
    let (agent, repo) = (
        p["agent"].as_str().unwrap_or(""),
        p["repo"].as_str().unwrap_or(""),
    );
    let answer = answer.trim();
    match answer {
        "Keep waiting" => {}
        "Clear" => {
            let _ = clear(engine, agent, repo, "you");
        }
        _ => {
            let tag = answer.strip_prefix("Wait on ").unwrap_or(answer);
            set(engine, agent, repo, tag, "you")?;
        }
    }
    engine.store.resolve_item(item.id, "answered", answer)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::store::{Agent, Store};

    fn wait(version: &str, asked: &str) -> ReleaseWait {
        ReleaseWait {
            agent: "api".into(),
            repo: "o/r".into(),
            version: version.into(),
            asked: asked.into(),
            ..ReleaseWait::default()
        }
    }

    fn rel(tag: &str) -> Release {
        Release {
            tag: tag.into(),
            ..Release::default()
        }
    }

    #[test]
    fn decides_what_a_wait_comes_to() {
        let draft = Release {
            draft: true,
            ..rel("v1.10.0")
        };
        let pre = Release {
            prerelease: true,
            ..rel("v1.11.0-rc.1")
        };
        let cases: Vec<(ReleaseWait, Vec<Release>, Outcome)> = vec![
            // Out, with or without a `v`.
            (
                wait("1.10.0", ""),
                vec![rel("v1.10.0")],
                Outcome::Released("v1.10.0".into()),
            ),
            (
                wait("v1.10.0", ""),
                vec![rel("1.10.0")],
                Outcome::Released("1.10.0".into()),
            ),
            // And with a monorepo's prefix.
            (
                wait("app-v1.10.0", ""),
                vec![rel("app-v1.10.0")],
                Outcome::Released("app-v1.10.0".into()),
            ),
            // A draft isn't out.
            (wait("1.10.0", ""), vec![draft], Outcome::Waiting),
            // Older ones don't count.
            (wait("1.10.0", ""), vec![rel("v1.9.4")], Outcome::Waiting),
            // A newer one: asked about, the highest, once.
            (
                wait("1.10.0", ""),
                vec![rel("v1.12.0"), rel("v1.13.0"), rel("v1.9.0")],
                Outcome::Jumped("v1.13.0".into()),
            ),
            (
                wait("1.10.0", "v1.13.0"),
                vec![rel("v1.13.0")],
                Outcome::Waiting,
            ),
            (
                wait("1.10.0", "v1.12.0"),
                vec![rel("v1.13.0")],
                Outcome::Jumped("v1.13.0".into()),
            ),
            // A newer major, too: 2.0.0 is past 1.10.0.
            (
                wait("1.10.0", ""),
                vec![rel("v2.0.0")],
                Outcome::Jumped("v2.0.0".into()),
            ),
            // Prereleases and other packages' tags don't overtake it.
            (wait("1.10.0", ""), vec![pre], Outcome::Waiting),
            (
                wait("app-v1.10.0", ""),
                vec![rel("cli-v3.0.0")],
                Outcome::Waiting,
            ),
            // A tag that isn't a version only matches as it's written.
            (
                wait("nightly", ""),
                vec![rel("nightly")],
                Outcome::Released("nightly".into()),
            ),
            (wait("nightly", ""), vec![rel("v9.0.0")], Outcome::Waiting),
        ];
        for (w, releases, want) in cases {
            assert_eq!(
                decide(&w, &releases),
                want,
                "{} with {releases:?}",
                w.version
            );
        }
    }

    fn setup(name: &str) -> (std::path::PathBuf, Engine) {
        let dir = std::env::temp_dir().join(format!("drovr-rel-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = Config::default();
        cfg.workflow.enabled = true;
        cfg.defaults.auto_wake = false;
        cfg.reports.dir = dir.join("plans").display().to_string();
        let engine = Engine::with(Store::open(&dir.join("t.db")).unwrap(), cfg, "drovr".into());
        engine
            .store
            .add_agent(&Agent {
                name: "api".into(),
                role: "solo".into(),
                run_state: "working".into(),
                ..Agent::default()
            })
            .unwrap();
        (dir, engine)
    }

    /// A gh that lists `tags` as o/r's releases and has notes for each.
    fn fake_gh(dir: &std::path::Path, engine: &mut Engine, tags: &[&str]) {
        use std::os::unix::fs::PermissionsExt;
        let list: Vec<Value> = tags
            .iter()
            .map(|t| json!({ "tagName": t, "isDraft": false, "isPrerelease": false }))
            .collect();
        std::fs::write(dir.join("list.json"), Value::Array(list).to_string()).unwrap();
        let d = dir.display();
        let gh = dir.join("gh");
        std::fs::write(
            &gh,
            format!("#!/bin/sh\ncase \"$2\" in\nlist) cat {d}/list.json;;\nview) echo '{{\"body\":\"Adds the flag\",\"url\":\"https://github.com/o/r/releases/tag/'$3'\"}}';;\nesac\n"),
        )
        .unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        engine.cfg.watch.gh = gh.display().to_string();
    }

    #[test]
    fn a_new_wait_replaces_the_old() {
        let (dir, engine) = setup("set");
        set(&engine, "api", "o/r", "1.10.0", "api").unwrap();
        set(&engine, "api", "o/r", "1.13.0", "you").unwrap();
        set(&engine, "api", "o/other", "2.0.0", "api").unwrap();
        let waits = engine.store.release_waits().unwrap();
        let got: Vec<(&str, &str)> = waits
            .iter()
            .map(|w| (w.repo.as_str(), w.version.as_str()))
            .collect();
        assert_eq!(got, [("o/other", "2.0.0"), ("o/r", "1.13.0")]);
        clear(&engine, "api", "o/other", "you").unwrap();
        assert_eq!(engine.store.release_waits().unwrap().len(), 1);
        // Waits are for agents drovr knows, on owner/repo.
        assert!(set(&engine, "nobody", "o/r", "1.0.0", "you").is_err());
        assert!(set(&engine, "api", "r", "1.0.0", "you").is_err());
        assert!(set(&engine, "api", "o/r", " ", "you").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wakes_the_agent_when_its_release_is_out() {
        let (dir, mut engine) = setup("out");
        set(&engine, "api", "o/r", "1.10.0", "api").unwrap();
        fake_gh(&dir, &mut engine, &["v1.9.0"]);
        poll(&engine);
        assert!(engine.store.queued("api").unwrap().is_empty());
        fake_gh(&dir, &mut engine, &["v1.10.0", "v1.9.0"]);
        poll(&engine);
        // Busy, so the wake is queued.
        let queued = engine.store.queued("api").unwrap();
        assert_eq!(queued.len(), 1);
        let text = &queued[0].body;
        assert!(text.contains("o/r v1.10.0 is out"), "{text}");
        assert!(text.contains("Adds the flag"), "{text}");
        assert!(engine.store.release_waits().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn asks_you_once_when_a_newer_release_overtakes_the_wait() {
        let (dir, mut engine) = setup("jump");
        set(&engine, "api", "o/r", "1.10.0", "api").unwrap();
        fake_gh(&dir, &mut engine, &["v1.13.0"]);
        poll(&engine);
        poll(&engine);
        let items: Vec<Item> = engine
            .store
            .items(Some("pending"), 50)
            .unwrap()
            .into_iter()
            .filter(|i| i.kind == "release_wait")
            .collect();
        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].options,
            ["Wait on v1.13.0", "Keep waiting", "Clear"]
        );
        assert!(items[0].body.contains("1.10.0"), "{}", items[0].body);
        assert!(engine.store.queued("api").unwrap().is_empty());
        // Wait on it: the next poll finds it out and wakes the agent.
        engine.answer(items[0].id, "Wait on v1.13.0").unwrap();
        assert_eq!(engine.store.release_waits().unwrap()[0].version, "v1.13.0");
        poll(&engine);
        assert_eq!(engine.store.queued("api").unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keep_waiting_or_clear() {
        let (dir, mut engine) = setup("keep");
        set(&engine, "api", "o/r", "1.10.0", "api").unwrap();
        fake_gh(&dir, &mut engine, &["v1.13.0"]);
        poll(&engine);
        let ask = |engine: &Engine| {
            engine
                .store
                .items(Some("pending"), 50)
                .unwrap()
                .into_iter()
                .find(|i| i.kind == "release_wait")
        };
        engine
            .answer(ask(&engine).unwrap().id, "Keep waiting")
            .unwrap();
        assert_eq!(engine.store.release_waits().unwrap()[0].version, "1.10.0");
        // A still newer one asks again.
        fake_gh(&dir, &mut engine, &["v1.14.0", "v1.13.0"]);
        poll(&engine);
        engine.answer(ask(&engine).unwrap().id, "Clear").unwrap();
        assert!(engine.store.release_waits().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_tag_you_type_is_waited_on() {
        let (dir, mut engine) = setup("typed");
        set(&engine, "api", "o/r", "1.10.0", "api").unwrap();
        fake_gh(&dir, &mut engine, &["v1.13.0"]);
        poll(&engine);
        let item = engine
            .store
            .items(Some("pending"), 50)
            .unwrap()
            .into_iter()
            .find(|i| i.kind == "release_wait")
            .unwrap();
        engine.answer(item.id, " v1.13.2 ").unwrap();
        assert_eq!(engine.store.release_waits().unwrap()[0].version, "v1.13.2");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_stopped_agents_release_comes_to_you() {
        let (dir, mut engine) = setup("stopped");
        engine
            .store
            .set_agent("api", "run_state", "stopped")
            .unwrap();
        set(&engine, "api", "o/r", "1.10.0", "api").unwrap();
        fake_gh(&dir, &mut engine, &["v1.10.0"]);
        poll(&engine);
        let item = engine
            .store
            .items(Some("pending"), 50)
            .unwrap()
            .into_iter()
            .find(|i| i.kind == "watch")
            .unwrap();
        assert_eq!(item.options, ["Send to api"]);
        assert!(engine.store.release_waits().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
