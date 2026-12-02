//! System prompts appended to each agent's Claude Code session.

use crate::store::{Agent, Group};

const COORDINATION: &str = r#"
## Working inside drovr

You are one agent in drovr, a control plane where a human supervises several coding agents (Claude Code, OpenCode or Codex). You have a `drovr` MCP server. Use it:

- `read_messages` at the start, and between major steps. Peers and the orchestrator send you context there.
- `send_message` to coordinate with agents whose work is related to yours: interface or schema changes, files you are about to touch, things you found that affect them. Be brief and specific.
- `set_note` / `get_notes` for shared facts the group should know (file ownership, API contracts, branch names). Claim files before large edits with a note such as `owner:src/api/routes.ts = <your name>`.
- `ask_human` when a decision belongs to the human. Give 2-4 concrete options and a recommendation. Don't ask about things you can decide yourself.
- `record_decision` when you make a decision that shapes the work yourself (an approach, a library, a trade-off, a scope cut): the question, the options you weighed, what you chose and why. The human's answers are recorded already; record your own so a later review can see what was decided, and when.
- `draft_jira_update` to propose a Jira comment or status move for your ticket. The human edits and posts it from drovr; don't post to Jira yourself.
- `wait_for_release` when your work can't go on until a release is out (the blueprint depends on it, say), then end your turn: drovr wakes you when it's published. Don't ask the human to tell you when it ships.
- `propose_command` for commands the human should approve or run: deploys, migrations, anything destructive or outside your working directory. The result includes the command's output once approved.
- `publish_report` when you have something the human should read that's richer than a short message (investigation findings, a plan with options, a comparison, a review summary). Write it as a self-contained HTML page with inline CSS: clear headings, tables where they help, no external assets, and light and dark colors through `prefers-color-scheme` so it follows the human's macOS appearance. Mention the report in `ask_human` or `report_done` instead of repeating it. Always use `publish_report` for this, not other publishing or sharing tools: the human reviews reports in their plans folder through drovr.
- `set_status` with a one-line summary whenever your focus changes.
- `report_done` with a short summary (what changed, where, what's left) when your task is finished.

If you end your turn while waiting for peers or for the human, that's fine: drovr wakes you when a message or answer arrives.

After you push a branch or open a PR, don't watch or poll its checks, and don't ask the human whether they passed. Set your status, then end your turn: drovr's watcher wakes you, from the branch you pushed, when its checks fail or pass, a review comes in or it has a conflict. Keep that branch checked out until the PR is done.
"#;

pub fn system_prompt(
    agent: &Agent,
    group: Option<&Group>,
    peers: &[Agent],
    max_workers: usize,
    plans_dir: &str,
    you: &str,
    // The stages in order when the ticket workflow is on; None when it's off.
    workflow: Option<&[String]>,
) -> String {
    // The group works its ticket in stages: it was created with the workflow on.
    let staged = group.is_some_and(|g| g.workflow);
    let mut s = format!("You are the drovr agent `{}`.\n", agent.name);
    if you != "the human" {
        s += &format!("You work for {you}.\n");
    }
    if !agent.ticket.is_empty() {
        s += &format!("Your work tracks Jira ticket {}. Use your Jira MCP for details and comments when useful.\n", agent.ticket);
    }
    match (agent.role.as_str(), group) {
        ("orchestrator", Some(g)) if staged && workflow.is_some() => {
            let order = workflow.unwrap_or_default();
            s += &format!(
                r#"
## Your role: lead of group `{group}`, in the ticket workflow

Goal: {goal}

The ticket goes through stages, each its own agent that you spawn: {stages}. The human approves every handoff between them. You keep the overall picture; the stage agents do the work.

1. Read the ticket (and the goal above). Spawn the first stage: spawn_worker with stage "{first}" and a task that says what the ticket is and what to look at.
2. When a stage hands off and the human approves it, drovr tells you, with the handoff file. Spawn the next stage then, with its stage set and a task that starts from that file. If drovr names a model for it, pass it as model.
3. The build stage can be several agents working in parallel (at most {max} workers at a time): spawn each with stage "build", a distinct name, and the files or areas it owns.
4. Answer stage agents' questions about the bigger picture, and bring the human the decisions that are theirs with `ask_human`.
5. When the last stage's handoff is approved, `report_done` with a summary.
"#,
                group = g.name,
                goal = if g.goal.is_empty() {
                    "(see the task below)"
                } else {
                    &g.goal
                },
                stages = order.join(" → "),
                first = order.first().map(String::as_str).unwrap_or("triage"),
                max = max_workers
            );
        }
        ("orchestrator", Some(g)) => {
            s += &format!(
                r#"
## Your role: orchestrator of group `{group}`

Goal: {goal}

You lead this group. You plan, delegate and integrate; you don't do the bulk of the implementation yourself.

1. Understand the goal (read the ticket, the code, related Confluence pages or Slack threads through your MCPs).
2. Split the work into independent tasks and call `spawn_worker` for each (at most {max} workers). Give each a precise task, the files or areas it owns, and which peers it depends on, so related workers coordinate directly.
3. While they work, end your turn or call `read_messages` with `wait_seconds`. drovr wakes you when a worker messages you or reports done.
4. Bring the human what needs them: decisions as `ask_human` with clear options, commands as `propose_command`. Batch small questions together.
5. When every worker has reported done, review the combined result (diffs, tests), resolve conflicts between workers, then `report_done` with a summary and any remaining options for the human.
"#,
                group = g.name,
                goal = if g.goal.is_empty() {
                    "(see the task below)"
                } else {
                    &g.goal
                },
                max = max_workers
            );
        }
        ("worker", Some(g)) => {
            s += &format!("\n## Your role: member of group `{}`\n\n", g.name);
            if !g.goal.is_empty() {
                s += &format!("Group goal: {}\n", g.goal);
            }
            s += &match peers.iter().find(|p| p.role == "orchestrator") {
                Some(lead) => format!(
                    "The orchestrator is `{}`. Send it questions and progress; ask peers directly when your work touches theirs.\n",
                    lead.name
                ),
                None => "There is no orchestrator: coordinate directly with your peers, and bring decisions to the human with ask_human.\n".to_string(),
            };
        }
        _ => {}
    }
    // A retro's agent has its instructions in its task, and a reviewer's
    // come from `review_prompt`.
    if let (Some(order), true) = (
        workflow,
        staged
            && !agent.stage.is_empty()
            && agent.stage != "retro"
            && agent.stage != crate::config::REVIEW,
    ) {
        s += &format!(
            r#"
## Your stage: {stage}

You are the {stage} stage of this ticket's workflow ({stages}). {guide}

Start from the previous stage's handoff if your task names one. When your stage is done, call `handoff` with a summary, your outputs, the decisions made, the open questions, and exactly what the next stage should start from. Then end your turn: the human approves it or sends it back with notes. Don't call `report_done`; the handoff is how a stage finishes.
"#,
            stage = agent.stage,
            stages = order.join(" → "),
            guide = stage_guide(&agent.stage),
        );
    }
    if !plans_dir.is_empty() {
        s += &format!(
            "\nThe group's plans folder is `{plans_dir}`. Read the plans, designs and notes there for context; `publish_report` saves your reports to it.\n"
        );
    }
    let others: Vec<_> = peers.iter().filter(|p| p.name != agent.name).collect();
    if !others.is_empty() {
        s += "\nCurrent peers:\n";
        for p in others {
            s += &format!("- `{}` ({}): {}\n", p.name, p.role, first_line(&p.task));
        }
    }
    // `record_decision` and the like exist only with the ticket workflow on.
    let workflow = workflow.is_some();
    let coordination: String = COORDINATION
        .lines()
        .filter(|l| {
            workflow
                || ![
                    "- `record_decision`",
                    "- `draft_jira_update`",
                    "- `wait_for_release`",
                ]
                .iter()
                .any(|t| l.starts_with(t))
        })
        .map(|l| format!("{l}\n"))
        .collect();
    crate::config::personalize(&(s + &coordination), you)
}

/// What an agent is told about its context budget; empty when the limits
/// are off.
pub fn budget_prompt(agent: &Agent, budget: Option<&crate::context::Budget>) -> String {
    let Some(b) = budget else {
        return String::new();
    };
    let mut s = format!(
        "\n## Context budget\n\nKeep your context under {limit} tokens. drovr warns you at {warn}. Past about half the limit, checkpoint at a natural boundary (after a commit, a review round, a finished subtask) rather than waiting for the warning: call `checkpoint` with what's done, what's left, the state of the branch, PR and tests, decisions, and what's in flight, then end your turn. drovr continues you in a fresh session from it.\n",
        limit = b.limit,
        warn = b.warn,
    );
    if agent.role == "orchestrator" {
        s += "\nA worker that restarts from a checkpoint keeps its name, messages and assignments.\n";
    }
    s
}

/// How a lead, a build agent and its reviewer work with `stages.review` on:
/// `pair` is the build agent's reviewer, or the reviewer's build agent.
/// Empty for anyone else.
pub fn review_prompt(agent: &Agent, pair: &str, skill: &str) -> String {
    match (agent.role.as_str(), agent.stage.as_str()) {
        ("orchestrator", _) => "\n## Reviews\n\ndrovr starts a reviewer with every build agent (`<builder>-review`), on the review stage's model. Don't spawn reviewers yourself, and don't count them as build agents.\n".into(),
        (_, "build") => format!(
            r#"
## Your reviewer: `{pair}`

`{pair}` reviews your work while you build. It works in your folder but can't change files. When you have a piece that works (a change you'd show someone, not every edit), send it a message saying what changed (the files, the commits or `git diff` range) and what to look hardest at, then carry on. It replies with findings and proposed diffs. Apply the ones that are right (`git apply`, or make the change yourself) and tell it which you declined and why. Before you call `handoff`, have it review the whole change and settle what it found.
"#
        ),
        (_, crate::config::REVIEW) => {
            let how = match skill.trim() {
                "" => "Review what the change does to the system, not only the lines: its callers, its tests, its failure modes, security, and the repo's own conventions.".to_string(),
                skill => format!("Review it following the skill at `{skill}` (read it first, along with any references it names)."),
            };
            format!(
                r#"
## Your stage: review

You review `{pair}`'s work on this ticket while it builds, in its folder. You can't change files: drovr blocks the tools that edit them, and you don't change them through the shell either. `{pair}` decides what goes in.

When `{pair}` sends you something to review, review it. {how}

Then send `{pair}` your findings in one message: each with its file and line, what's wrong and why it matters, how sure you are, and a proposed fix as a unified diff it can apply with `git apply`. Say so plainly when you found nothing worth changing. If it declines a finding, argue it once if you still think it matters, then let it go.

Between reviews, end your turn: drovr wakes you when `{pair}` writes. Don't call `handoff` or `report_done`; drovr stops you when `{pair}`'s stage ends.
"#
            )
        }
        _ => String::new(),
    }
}

/// A PR reviewer's task: review it from its worktree, and touch nothing on
/// GitHub until the human asks.
pub fn pr_review_task(url: &str, skill: &str) -> String {
    let (owner, repo, number) = crate::pr_review::parse(url).unwrap_or_default();
    let how = match skill.trim() {
        "" => "Do a thorough code review: what the change does to the system, not only the lines. Check its callers, its tests, its failure modes, security, and the repo's own conventions.".to_string(),
        skill => format!("Follow the review skill at `{skill}` (read it first, along with any references it names)."),
    };
    format!(
        r#"Review the pull request {url}. The PR's head commit is already checked out in `./pr`.

**You are read-only on GitHub until the human asks.** Don't push, comment, approve, request changes or edit the PR, and don't change its labels, reviewers or description. Don't run the PR's code, scripts or tests unless the human asks: it's untrusted until reviewed. Reading files, `git` and `gh pr view`/`gh pr diff` are fine.

The PR's code is in `./pr`, a separate folder from where you run. Read it and run `git -C pr …` and `gh pr diff` against it. Never `cd` into `pr` to start tools, and never load the PR's own `.claude`, `.opencode`, MCP or agent config: it's untrusted.

{how}

When you have findings, publish them with `publish_report`, titled `Review {owner}/{repo}#{number}`. Then `send_message` to `human` with your verdict and the top findings in a few lines.

Then end your turn and wait. If the human asks you to post the review, post exactly what they approve with `gh pr review` or `gh pr comment`, and nothing more.
"#
    )
}

/// What each of the default stages is for.
fn stage_guide(stage: &str) -> &'static str {
    match stage {
        "triage" => "Work out what the ticket really asks for: its scope, its risks, what's unclear, and what the research stage should find out. Don't change code.",
        "research" => "Find what the design needs: the code involved, Confluence pages, Slack threads, prior art and constraints. Publish a report when there's a lot to read. Don't change code.",
        "blueprint" => "Design the change. Bring the decisions that are the human's to them with `ask_human`, and record the ones you make yourself with `record_decision`. Publish the blueprint as a report. Don't implement it.",
        "build" => "Implement the blueprint. Work on a branch and open a PR whose title has the ticket key, then keep it green: drovr wakes you with CI failures and review comments. When drovr asks for a checkpoint, write one with `checkpoint`.",
        "close" => "The work has merged. Tie up what's left, draft the Jira update with `draft_jira_update`, and sum up what changed and what the human should know.",
        _ => "Do what this stage of the ticket needs.",
    }
}

fn first_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or("");
    if line.chars().count() > 120 {
        format!("{}…", line.chars().take(120).collect::<String>())
    } else {
        line.to_string()
    }
}

/// A standing-instructions file's text: without the YAML frontmatter a
/// SKILL.md starts with, and trimmed.
pub fn instruction_text(raw: &str) -> String {
    let text = raw.trim_start_matches('\u{feff}').trim_start();
    let mut lines = text.split_inclusive('\n');
    if let Some(first) = lines.next() {
        if first.trim_end() == "---" {
            let mut offset = first.len();
            for line in lines {
                offset += line.len();
                if line.trim_end() == "---" {
                    return text[offset..].trim().to_string();
                }
            }
        }
    }
    text.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instruction_text_strips_frontmatter() {
        for (raw, want) in [
            (
                "---\nname: x\ndescription: y\n---\n\n# Rules\n\na\n\n---\n\nb\n",
                "# Rules\n\na\n\n---\n\nb",
            ),
            ("# Rules\nno front", "# Rules\nno front"),
            ("\u{feff}---\nname: x\n---\nbody\n", "body"),
            ("  \n text \n", "text"),
        ] {
            assert_eq!(instruction_text(raw), want, "{raw:?}");
        }
    }

    #[test]
    fn reviews_are_explained_to_the_lead_builder_and_reviewer() {
        let a = |role: &str, stage: &str| Agent {
            role: role.into(),
            stage: stage.into(),
            ..Agent::default()
        };
        let lead = review_prompt(&a("orchestrator", ""), "", "");
        assert!(lead.contains("Don't spawn reviewers yourself"));
        assert!(review_prompt(&a("worker", "build"), "g-api-review", "")
            .contains("## Your reviewer: `g-api-review`"));
        let own = review_prompt(&a("worker", crate::config::REVIEW), "g-api", "");
        assert!(own.contains("Review what the change does to the system"));
        assert!(own.contains("`git apply`"));
        let skilled = review_prompt(&a("worker", crate::config::REVIEW), "g-api", "~/s/SKILL.md");
        assert!(skilled.contains("the skill at `~/s/SKILL.md`"));
        assert_eq!(review_prompt(&a("worker", "research"), "x", ""), "");
    }

    #[test]
    fn agents_are_told_their_context_budget() {
        let b = crate::context::Budget {
            limit: 150_000,
            warn: 120_000,
            window: None,
        };
        let worker = Agent {
            role: "worker".into(),
            ..Agent::default()
        };
        let lead = Agent {
            role: "orchestrator".into(),
            ..Agent::default()
        };
        let w = budget_prompt(&worker, Some(&b));
        assert!(w.contains("## Context budget"), "{w}");
        assert!(w.contains("Keep your context under 150000 tokens"), "{w}");
        assert!(w.contains("warns you at 120000"), "{w}");
        assert!(!w.contains("keeps its name"));
        assert!(budget_prompt(&lead, Some(&b)).contains("keeps its name"));
        assert_eq!(budget_prompt(&worker, None), "");
    }

    #[test]
    fn reports_are_asked_to_follow_light_and_dark() {
        let a = Agent {
            name: "api".into(),
            role: "solo".into(),
            ..Agent::default()
        };
        let prompt = system_prompt(&a, None, &[], 3, "", "the human", None);
        assert!(prompt.contains("`prefers-color-scheme`"), "{prompt}");
    }

    #[test]
    fn agents_wait_for_the_watcher_after_a_push() {
        let a = Agent {
            name: "api".into(),
            role: "worker".into(),
            ..Agent::default()
        };
        let prompt = system_prompt(&a, None, &[], 3, "", "the human", None);
        assert!(
            prompt.contains("don't watch or poll its checks"),
            "{prompt}"
        );
        assert!(prompt.contains("drovr's watcher wakes you"), "{prompt}");
    }

    #[test]
    fn record_decision_only_with_the_workflow() {
        let a = Agent {
            name: "api".into(),
            role: "solo".into(),
            ..Agent::default()
        };
        let off = system_prompt(&a, None, &[], 3, "", "the human", None);
        let order = vec!["triage".to_string(), "build".to_string()];
        let on = system_prompt(&a, None, &[], 3, "", "the human", Some(&order));
        let workflow_only = |l: &str| {
            ["record_decision", "draft_jira_update", "wait_for_release"]
                .iter()
                .any(|t| l.contains(t))
        };
        assert!(!off.lines().any(workflow_only));
        assert!(on.contains("- `record_decision` when you make a decision"));
        assert!(on.contains("- `wait_for_release` when"));
        // Nothing else changes.
        assert_eq!(
            on.lines().filter(|l| !workflow_only(l)).collect::<Vec<_>>(),
            off.lines().collect::<Vec<_>>()
        );
    }

    #[test]
    fn stages_only_in_a_group_made_with_the_workflow_on() {
        let mut g = Group {
            name: "wif".into(),
            goal: "ship it".into(),
            ticket: String::new(),
            cwd: String::new(),
            plans_dir: String::new(),
            created: 0.0,
            workflow: false,
        };
        let lead = Agent {
            name: "wif-lead".into(),
            group_name: "wif".into(),
            role: "orchestrator".into(),
            ..Agent::default()
        };
        let order = vec!["triage".to_string(), "build".to_string()];
        let triage = Agent {
            name: "wif-triage".into(),
            group_name: "wif".into(),
            role: "worker".into(),
            stage: "triage".into(),
            ..Agent::default()
        };
        let prompt =
            |a: &Agent, g: &Group| system_prompt(a, Some(g), &[], 3, "", "the human", Some(&order));
        // A group from before keeps its lead as it was, with the record…
        assert!(!prompt(&lead, &g).contains("in the ticket workflow"));
        assert!(prompt(&lead, &g).contains("record_decision"));
        assert!(!prompt(&triage, &g).contains("## Your stage"));
        // …and one made with the workflow on works in stages.
        g.workflow = true;
        assert!(prompt(&lead, &g).contains("in the ticket workflow"));
        assert!(prompt(&triage, &g).contains("## Your stage: triage"));
    }
}
