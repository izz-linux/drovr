//! `drovr` CLI: the MCP server agents talk to, the run-finished hook, and
//! scriptable commands for herdr panes, plugins and shell use.

use anyhow::{bail, Result};
use drovr_core::engine::NewGroup;
use drovr_core::sources::{ticket_task, Sources};
use drovr_core::store::ReviewPr;
use drovr_core::{Engine, NewAgent};
use serde_json::json;

const USAGE: &str = "drovr — orchestrate, monitor and share context across Claude Code, OpenCode and Codex agents

usage:
  drovr ls                                   list agents and their state
  drovr inbox                                pending decisions, commands, permissions
  drovr answer <id> <answer...>              answer a decision / allow|deny a permission
  drovr reject <id> [reason...]              reject an inbox item
  drovr run <id> [local|herdr]               run an approved command
  drovr ran <id> [output...]                 mark a command as run by you, with its output
  drovr new <name> <cwd> <task...>           start a solo agent
                                             (new, group and dispatch take --harness claude|codex|opencode)
  drovr adopt <session-id> <name> [--fork] [task...]
                                             start an agent from an existing Claude Code
                                             or OpenCode (ses_…) session
  drovr sessions [--harness opencode]        list recent Claude Code (or OpenCode) sessions
  drovr group <name> <cwd> <goal...>         start a group with an orchestrator
  drovr dispatch <TICKET> [solo|group] [cwd] hand a Jira ticket to a new agent or a new group
  drovr dispatch <TICKET> to <group> [agent] hand it to an existing group (its lead by default)
  drovr review <pr-url>                      start a read-only reviewer for a GitHub PR
  drovr review poll                          look now for PRs to review (see [review] in the config)
  drovr review list                          the PRs waiting on you (new) or being reviewed
  drovr review dismiss <pr-url>              hide a PR; its reviewer is removed
  drovr wait                                 the releases agents wait for
  drovr wait <agent> <owner/repo> <tag>      wait for that release instead (it replaces
                                             the agent's wait on the repo)
  drovr wait <agent> <owner/repo> --clear    stop waiting on the repo
  drovr prompt <agent> <text...>             send an agent a prompt
  drovr stop <agent> | resume <agent> [text] stop or resume an agent
  drovr checkpoint <agent>                   ask an agent for a checkpoint; it continues fresh from it
  drovr restart <agent>                      continue a herdr lead or solo agent fresh from its checkpoint
  drovr rm <agent>                           stop and forget an agent
  drovr log <agent> [lines] [--pane]         an agent's output (--pane: a herdr agent's
                                             pane as it is on screen)
  drovr attach <agent>                       print the command to open its session interactively
  drovr msgs [group]                         the message bus
  drovr ask <question...>                    ask an agent with your MCPs (Slack, Jira, …)
  drovr cleanup [--dry-run]                  archive old plans and prune resolved Inbox items
                                             (reports.archive_after_days, inbox.keep_days)
  drovr config                               where drovr reads its config and keeps its data
  drovr remote [--test]                      the phone page's sign-in link and QR code;
                                             --test sends a test push notification
  drovr serve                                run the phone page and push notifications
                                             without the app (see [remote] in the config)
  drovr mcp --agent <name>                   (internal) MCP server for an agent
  drovr hook finished <agent>                (internal) called when a headless run exits
  drovr hook guard <agent> <pid> <log>       (internal) stops a builder's run not billing its own key
  drovr hook permission <agent>              (internal) an OpenCode agent's permission prompt
  drovr hook lookup-permission [folder]      (internal) an OpenCode lookup's permission check
  drovr hook context <agent>                 (internal) after each tool call: keeps an agent's context, warns it near its limit";

/// How long the context hook may take before it lets the tool call go on.
const HOOK_DEADLINE: std::time::Duration = std::time::Duration::from_secs(2);

/// Run `f`, giving up after `limit`. The context hook runs on every tool
/// call, so it must never hold one up.
fn with_deadline<T: Send + 'static>(
    limit: std::time::Duration,
    f: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(limit).ok()
}

fn rest(args: &[String], from: usize) -> String {
    args.get(from..).map(|a| a.join(" ")).unwrap_or_default()
}

fn arg<'a>(args: &'a [String], i: usize, what: &str) -> Result<&'a str> {
    match args.get(i) {
        Some(a) => Ok(a),
        None => bail!("missing {what}\n\n{USAGE}"),
    }
}

/// Whether `drovr cleanup` is a dry run. Anything but `--dry-run` is refused.
fn cleanup_dry(args: &[String]) -> Result<bool> {
    let mut dry = false;
    for a in args.iter().skip(1) {
        if a == "--dry-run" {
            dry = true;
        } else {
            bail!("unknown option {a}\n\n{USAGE}");
        }
    }
    Ok(dry)
}

/// What `drovr cleanup` prints on stdout: a line per entry, then a summary.
fn cleanup_lines(out: &drovr_core::cleanup::Outcome, dry: bool) -> Vec<String> {
    let mut lines: Vec<String> = out
        .archived
        .iter()
        .map(|(from, to)| {
            let verb = if dry { "would archive" } else { "archived" };
            format!("{verb} {from} → archive/{to}")
        })
        .collect();
    let (a, r) = if dry {
        ("would archive", "remove")
    } else {
        ("archived", "removed")
    };
    lines.push(format!(
        "{a} {} plan(s) and {r} {} Inbox item(s)",
        out.archived.len(),
        out.inbox_deleted
    ));
    lines
}

#[derive(Debug, PartialEq)]
enum ReviewCmd {
    Poll,
    List,
    Dismiss(String),
    Url(String),
}

fn review_args(args: &[String]) -> Result<ReviewCmd> {
    match args.get(1).map(String::as_str) {
        Some("poll") if args.len() == 2 => Ok(ReviewCmd::Poll),
        Some("list") if args.len() == 2 => Ok(ReviewCmd::List),
        Some("dismiss") if args.len() == 3 && args[2].starts_with("http") => {
            Ok(ReviewCmd::Dismiss(args[2].clone()))
        }
        Some(url) if args.len() == 2 && url.starts_with("http") => Ok(ReviewCmd::Url(url.into())),
        _ => bail!("{USAGE}"),
    }
}

#[derive(Debug, PartialEq)]
enum WaitCmd {
    List,
    Set(String, String, String),
    Clear(String, String),
}

fn wait_args(args: &[String]) -> Result<WaitCmd> {
    match &args[1..] {
        [] => Ok(WaitCmd::List),
        [agent, repo, flag] if flag == "--clear" => Ok(WaitCmd::Clear(agent.clone(), repo.clone())),
        [agent, repo, tag] => Ok(WaitCmd::Set(agent.clone(), repo.clone(), tag.clone())),
        _ => bail!("{USAGE}"),
    }
}

/// One line of `drovr review list`.
fn review_line(p: &ReviewPr) -> String {
    let state = if p.status == "dispatched" {
        "reviewing"
    } else {
        "new"
    };
    let mut line = format!(
        "{state}  {}/{}#{}  {}  ({})",
        p.owner, p.repo, p.number, p.title, p.source
    );
    if !p.agent.is_empty() {
        line += &format!("  {}", p.agent);
    }
    line
}

fn main() {
    if let Err(e) = run() {
        eprintln!("drovr: {e:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    // `--harness codex` (or opencode) anywhere: what runs the agents new, group and
    // dispatch start. Empty for defaults.harness.
    let harness = match args.iter().position(|a| a == "--harness") {
        Some(i) => {
            let name = arg(&args, i + 1, "harness name (claude, codex or opencode)")?.to_string();
            drovr_core::harness::named(&name)?;
            args.drain(i..=i + 1);
            name
        }
        None => String::new(),
    };
    let cmd = args.first().map(String::as_str).unwrap_or("help");
    // Runs every few seconds for each herdr agent, so it stays off the database.
    if cmd == "status-line" {
        let name = arg(&args, 1, "agent")?;
        let mut status = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin(), &mut status)?;
        drovr_core::engine::save_status_line(name, &status)?;
        println!("{name}");
        return Ok(());
    }
    // Claude Code's PostToolUse hook, after every tool call: it never fails
    // the call or holds it up. Anything wrong goes to stderr; past its
    // deadline (a locked database, say) it gives up quietly.
    if cmd == "hook" && args.get(1).map(String::as_str) == Some("context") {
        let name = arg(&args, 2, "agent")?.to_string();
        let mut input = String::new();
        let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut input);
        let input: serde_json::Value = serde_json::from_str(&input).unwrap_or_default();
        let out = with_deadline(HOOK_DEADLINE, move || -> Result<Option<String>> {
            let engine = Engine::open()?;
            drovr_core::context::hook(&engine, &name, &input)
        });
        match out {
            Some(Ok(Some(text))) => println!(
                "{}",
                serde_json::json!({ "hookSpecificOutput": {
                    "hookEventName": "PostToolUse",
                    "additionalContext": text,
                } })
            ),
            Some(Ok(None)) => {}
            Some(Err(e)) => eprintln!("drovr: context hook: {e}"),
            None => eprintln!("drovr: context hook: gave up after {HOOK_DEADLINE:?}"),
        }
        return Ok(());
    }
    let engine = Engine::open()?;
    match cmd {
        "mcp" if args.iter().any(|a| a == "--lookup") => {
            drovr_core::mcp::Server::lookup(engine).serve()?
        }
        "mcp" => {
            let name = match args.iter().position(|a| a == "--agent") {
                Some(i) => arg(&args, i + 1, "agent name")?.to_string(),
                None => std::env::var("DROVR_AGENT")?,
            };
            drovr_core::mcp::Server::new(engine, name).serve()?;
        }
        "hook" => match args.get(1).map(String::as_str) {
            Some("finished") => engine.finished(arg(&args, 2, "agent")?)?,
            // Started by a builder's run wrapper, in the run's process group.
            Some("guard") => drovr_core::self_improve::run_guard(
                &engine,
                arg(&args, 2, "agent")?,
                std::path::Path::new(arg(&args, 4, "log")?),
                arg(&args, 3, "pid")?.parse()?,
            ),
            // Asked by an OpenCode agent's plugin before each tool call.
            Some("permission") => {
                let name = arg(&args, 2, "agent")?.to_string();
                let mut req = String::new();
                std::io::Read::read_to_string(&mut std::io::stdin(), &mut req)?;
                let req: serde_json::Value = serde_json::from_str(&req)?;
                let answer = drovr_core::harness::opencode::permission(engine, &name, &req)?;
                println!("{answer}");
            }
            // Asked by an OpenCode lookup's plugin before each tool call.
            Some("lookup-permission") => {
                let req = serde_json::from_reader(std::io::stdin())?;
                let folder = args.get(2).map(std::path::Path::new);
                let answer =
                    drovr_core::harness::opencode::lookup_permission(engine, folder, &req)?;
                println!("{answer}");
            }
            _ => bail!("unknown hook"),
        },
        "ls" => {
            engine.refresh()?;
            engine.refresh_herdr()?;
            for a in engine.store.agents(None)? {
                println!(
                    "{:<28} {:<12} {:<9} {:<9} ${:<7.2} {}",
                    a.name,
                    if a.group_name.is_empty() {
                        "-"
                    } else {
                        &a.group_name
                    },
                    a.role,
                    engine.display_state(&a),
                    a.cost_usd,
                    a.status
                );
            }
        }
        "inbox" => {
            for i in engine.store.items(Some("pending"), 200)? {
                println!("#{:<4} {:<10} {:<24} {}", i.id, i.kind, i.agent, i.title);
                if !i.options.is_empty() {
                    println!("      options: {}", i.options.join(" | "));
                }
            }
        }
        "answer" => engine.answer(arg(&args, 1, "id")?.parse()?, &rest(&args, 2))?,
        "reject" => engine.reject(arg(&args, 1, "id")?.parse()?, &rest(&args, 2))?,
        "ran" => engine.mark_ran(arg(&args, 1, "id")?.parse()?, &rest(&args, 2))?,
        "run" => println!(
            "{}",
            engine.run_command(
                arg(&args, 1, "id")?.parse()?,
                args.get(2).map(String::as_str).unwrap_or("local"),
                None
            )?
        ),
        "new" => {
            let a = engine.start_agent(NewAgent {
                name: arg(&args, 1, "name")?.into(),
                cwd: arg(&args, 2, "cwd")?.into(),
                task: rest(&args, 3),
                harness: harness.clone(),
                ..NewAgent::default()
            })?;
            println!("started {} in {}", a.name, a.cwd);
        }
        "wait" => match wait_args(&args)? {
            WaitCmd::List => {
                let waits = engine.store.release_waits()?;
                if waits.is_empty() {
                    println!("No agent is waiting on a release.");
                }
                for w in waits {
                    println!("{}  {} {}", w.agent, w.repo, w.version);
                }
            }
            WaitCmd::Set(agent, repo, tag) => {
                drovr_core::releases::set(&engine, &agent, &repo, &tag, "you")?;
                println!("{agent} waits for {repo} {tag}");
            }
            WaitCmd::Clear(agent, repo) => {
                drovr_core::releases::clear(&engine, &agent, &repo, "you")?;
                println!("{agent} no longer waits on {repo}");
            }
        },
        "review" => match review_args(&args)? {
            ReviewCmd::Url(url) => {
                let a = engine.review_url(&url)?;
                println!("started {} in {}", a.name, a.cwd);
            }
            ReviewCmd::List => {
                let rows = engine.store.review_prs(true)?;
                if rows.is_empty() {
                    println!("No PRs waiting on you.");
                }
                for p in &rows {
                    println!("{}", review_line(p));
                }
            }
            ReviewCmd::Dismiss(url) => {
                engine.dismiss_pr(&drovr_core::pr_review::key(&url))?;
                println!("dismissed {url}");
            }
            ReviewCmd::Poll => {
                let found = drovr_core::pr_review::poll(&engine, true);
                let r = &engine.cfg.review;
                if r.poll_secs == 0 || (r.slack_channels.is_empty() && r.github_teams.is_empty()) {
                    println!(
                        "review polling is off: set review.slack_channels or review.github_teams"
                    );
                } else if drovr_core::pr_review::hold().paused {
                    println!("GitHub API quota used up: not polled");
                } else if found.is_empty() {
                    println!("nothing new");
                }
                for f in found {
                    println!(
                        "offered {}/{}#{}: {} ({})",
                        f.owner, f.repo, f.number, f.title, f.source
                    );
                }
            }
        },
        "adopt" => {
            let fork = args.iter().any(|a| a == "--fork");
            let rest_args: Vec<String> = args
                .iter()
                .skip(3)
                .filter(|a| *a != "--fork")
                .cloned()
                .collect();
            let id = arg(&args, 1, "session id")?;
            // OpenCode's session IDs start with ses_.
            let harness = match harness.as_str() {
                "" if id.starts_with("ses_") => "opencode".to_string(),
                h => h.to_string(),
            };
            let a = engine.start_agent(NewAgent {
                resume_session: id.into(),
                name: arg(&args, 2, "name")?.into(),
                fork,
                task: rest_args.join(" "),
                harness,
                ..NewAgent::default()
            })?;
            println!(
                "started {} from session {} in {}",
                a.name,
                arg(&args, 1, "session id")?,
                a.cwd
            );
        }
        "sessions" => {
            // Claude Code's unless --harness says otherwise.
            for s in drovr_core::harness::named(&harness)?.recent_sessions(30) {
                println!("{}  {:<40}  {}", s.id, s.cwd, s.first_prompt);
            }
        }
        "group" => {
            let lead = engine.create_group(NewGroup {
                name: arg(&args, 1, "name")?.into(),
                cwd: arg(&args, 2, "cwd")?.into(),
                goal: rest(&args, 3),
                harness: harness.clone(),
                lead: true,
                ..NewGroup::default()
            })?;
            println!(
                "started group with orchestrator {}",
                lead.map(|a| a.name).unwrap_or_default()
            );
        }
        "dispatch" => {
            let key = arg(&args, 1, "ticket key")?;
            let mode = args.get(2).map(String::as_str).unwrap_or("solo");
            if mode == "to" {
                let group = arg(&args, 3, "group")?;
                let target = args.get(4).map(String::as_str).unwrap_or("");
                let ticket = Sources::new(&engine.cfg).jira_get(key)?;
                let a = engine.hand_off_to_group(
                    group,
                    &ticket.key,
                    &ticket_task(&ticket, "", &engine.cfg.your_name()),
                    target,
                )?;
                println!("{} → {} (group {group})", ticket.key, a.name);
                return Ok(());
            }
            let cwd = args.get(3).cloned().unwrap_or_default();
            let ticket = Sources::new(&engine.cfg).jira_get(key)?;
            let name = drovr_core::engine::slug(&ticket.key);
            let task = ticket_task(&ticket, "", &engine.cfg.your_name());
            let a = if mode == "group" {
                let spec = NewGroup {
                    name,
                    goal: task,
                    ticket: ticket.key.clone(),
                    cwd,
                    harness: harness.clone(),
                    lead: true,
                    ..NewGroup::default()
                };
                engine.create_group(spec)?.expect("lead requested")
            } else {
                engine.start_agent(NewAgent {
                    name,
                    cwd,
                    ticket: ticket.key.clone(),
                    task,
                    harness: harness.clone(),
                    ..NewAgent::default()
                })?
            };
            println!("{} → {}", ticket.key, a.name);
        }
        "prompt" => println!(
            "{}",
            engine.prompt_from_you(arg(&args, 1, "agent")?, &rest(&args, 2))?
        ),
        "stop" => engine.stop_by_you(arg(&args, 1, "agent")?)?,
        "checkpoint" => println!("{}", engine.request_checkpoint(arg(&args, 1, "agent")?)?),
        "restart" => println!(
            "{}",
            engine.restart_from_checkpoint(arg(&args, 1, "agent")?)?
        ),
        "resume" => println!(
            "{}",
            engine.resume_by_you(arg(&args, 1, "agent")?, &rest(&args, 2))?
        ),
        "rm" => {
            let note = engine.remove(arg(&args, 1, "agent")?)?;
            if !note.is_empty() {
                println!("{note}");
            }
        }
        "log" => {
            // --pane: a herdr agent's pane as it is on screen.
            let pane = args.iter().any(|a| a == "--pane");
            args.retain(|a| a != "--pane");
            let n = args.get(2).and_then(|n| n.parse().ok()).unwrap_or(200);
            for l in engine.output_view(arg(&args, 1, "agent")?, n, pane)? {
                println!("[{}] {}", l.kind, l.text);
            }
        }
        "attach" => println!("{}", engine.attach_command(arg(&args, 1, "agent")?)?),
        "msgs" => {
            for m in engine
                .store
                .messages(args.get(1).map(String::as_str), 100)?
            {
                println!("{} → {}: {}", m.sender, m.recipient, m.body);
            }
        }
        "ask" => {
            let progress = |text: &str| eprintln!("… {text}");
            println!(
                "{}",
                Sources::with_progress(&engine.cfg, &progress).ask(&rest(&args, 1), None)?
            );
        }
        "cleanup" => {
            let dry = cleanup_dry(&args)?;
            let now = drovr_core::store::now();
            let out = drovr_core::cleanup::run(&engine.cfg, &engine.store, now, dry)?;
            for line in cleanup_lines(&out, dry) {
                println!("{line}");
            }
            for err in &out.errors {
                eprintln!("error: {err}");
            }
            if !dry {
                drovr_core::cleanup::mark_ran(&drovr_core::config::home(), now)?;
            }
            if !out.errors.is_empty() {
                bail!("{} problem(s) during cleanup", out.errors.len());
            }
        }
        "config" => println!(
            "{}",
            json!({ "config": drovr_core::config::config_path(), "home": drovr_core::config::home() })
        ),
        "remote" => {
            let cfg = &engine.cfg;
            if args.iter().any(|a| a == "--test") {
                drovr_core::remote::test_push(cfg)?;
                println!(
                    "sent a test notification to ntfy topic {}",
                    cfg.remote.ntfy_topic.trim()
                );
                return Ok(());
            }
            let link = drovr_core::remote::link(cfg)?;
            println!("{}", drovr_core::remote::qr_text(&link));
            println!(
                "Open this on your phone (it signs the phone in; keep it private):\n  {link}\n"
            );
            if cfg.remote.scheme() == "https" && cfg.remote.public_url.trim().is_empty() {
                println!("HTTPS is on: set remote.public_url to the name on your certificate (e.g. https://drovr.example.com:7979), or phones will see a name mismatch.");
            }
            if !cfg.remote.enabled {
                println!("The page is off: set [remote] enabled = true and restart the app, or run `drovr serve`.");
            }
            if cfg.remote.ntfy_topic.trim().is_empty() {
                println!("Push notifications are off: set [remote] ntfy_topic.");
            } else {
                println!(
                    "Push notifications go to ntfy topic {}.",
                    cfg.remote.ntfy_topic.trim()
                );
            }
        }
        "serve" => {
            let cfg = engine.cfg.clone();
            // Notice runs that died, as the app does, in case it isn't open.
            std::thread::spawn(|| loop {
                if let Ok(e) = Engine::open() {
                    let _ = e.refresh();
                    let _ = e.refresh_herdr();
                }
                std::thread::sleep(std::time::Duration::from_secs(4));
            });
            eprintln!(
                "drovr: serving the phone page on {}; sign in with:\n  {}",
                cfg.remote.bind,
                drovr_core::remote::link(&cfg)?
            );
            drovr_core::remote::serve(&cfg)?;
        }
        "help" | "-h" | "--help" => println!("{USAGE}"),
        other => bail!("unknown command {other}\n\n{USAGE}"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use drovr_core::cleanup::Outcome;

    fn strings(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_slow_hook_gives_up_at_its_deadline() {
        let quick = with_deadline(std::time::Duration::from_secs(5), || 7);
        assert_eq!(quick, Some(7));
        let slow = with_deadline(std::time::Duration::from_millis(20), || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            7
        });
        assert_eq!(slow, None);
    }

    #[test]
    fn only_dry_run_is_accepted() {
        assert!(!cleanup_dry(&strings(&["cleanup"])).unwrap());
        assert!(cleanup_dry(&strings(&["cleanup", "--dry-run"])).unwrap());
        let e = cleanup_dry(&strings(&["cleanup", "--dry-runn"])).unwrap_err();
        assert!(e.to_string().starts_with("unknown option --dry-runn"));
        assert!(cleanup_dry(&strings(&["cleanup", "--dry-run", "x"])).is_err());
    }

    #[test]
    fn output_wording() {
        let out = Outcome {
            archived: vec![("a".into(), "a-2".into())],
            inbox_deleted: 2,
            errors: vec![],
        };
        assert_eq!(
            cleanup_lines(&out, true),
            vec![
                "would archive a → archive/a-2",
                "would archive 1 plan(s) and remove 2 Inbox item(s)"
            ]
        );
        assert_eq!(
            cleanup_lines(&out, false),
            vec![
                "archived a → archive/a-2",
                "archived 1 plan(s) and removed 2 Inbox item(s)"
            ]
        );
    }

    #[test]
    fn review_args_forms() {
        let url = "https://github.com/o/r/pull/1";
        assert_eq!(
            review_args(&strings(&["review", "poll"])).unwrap(),
            ReviewCmd::Poll
        );
        assert_eq!(
            review_args(&strings(&["review", url])).unwrap(),
            ReviewCmd::Url(url.into())
        );
        assert_eq!(
            review_args(&strings(&["review", "list"])).unwrap(),
            ReviewCmd::List
        );
        assert_eq!(
            review_args(&strings(&["review", "dismiss", url])).unwrap(),
            ReviewCmd::Dismiss(url.into())
        );
        for bad in [
            &["review"][..],
            &["review", "nope"],
            &["review", "poll", "x"],
            &["review", "list", "x"],
            &["review", "dismiss"],
            &["review", "dismiss", "nope"],
            &["review", "dismiss", url, "x"],
            &["review", url, "x"],
        ] {
            assert!(review_args(&strings(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn wait_args_forms() {
        assert_eq!(wait_args(&strings(&["wait"])).unwrap(), WaitCmd::List);
        assert_eq!(
            wait_args(&strings(&["wait", "api", "o/r", "v1.13.0"])).unwrap(),
            WaitCmd::Set("api".into(), "o/r".into(), "v1.13.0".into())
        );
        assert_eq!(
            wait_args(&strings(&["wait", "api", "o/r", "--clear"])).unwrap(),
            WaitCmd::Clear("api".into(), "o/r".into())
        );
        for bad in [
            &["wait", "api"][..],
            &["wait", "api", "o/r"],
            &["wait", "api", "o/r", "v1", "x"],
        ] {
            assert!(wait_args(&strings(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn review_list_lines() {
        let mut p = ReviewPr {
            owner: "acme".into(),
            repo: "api".into(),
            number: 5,
            title: "Fix it".into(),
            source: "#sre".into(),
            status: "new".into(),
            ..Default::default()
        };
        assert_eq!(review_line(&p), "new  acme/api#5  Fix it  (#sre)");
        p.status = "dispatched".into();
        p.agent = "review-api-5".into();
        assert_eq!(
            review_line(&p),
            "reviewing  acme/api#5  Fix it  (#sre)  review-api-5"
        );
    }
}
