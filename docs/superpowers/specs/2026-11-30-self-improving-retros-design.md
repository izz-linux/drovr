# Retros that fix things themselves

## Why

Retros often end with a `process` proposal and `change: {}`: "a change you make yourself". When the human pushes back, an agent can usually find a way to do it without them, through a config key the retro isn't allowed to change, a skill, or a change to drovr itself. The retro should do that pushback on its own, and when only a code change will do, drovr should be able to make that change too.

Separately, every retro edits the same skill, `drovr-sre-standing-rules`. That's the only skill the retro knows reaches every agent, because it's in `defaults.instructions`. The prompt never says when a new skill is better (`retro.rs`, `skill_edit`/`new_skill`). So the standing skill keeps growing toward the 60,000-character cap on standing instructions, and lessons that only apply to one technology load for every agent.

This is the first of two projects. The second, learning patterns in the codebases drovr works on and offering quick wins alongside a task, will get its own design. Skills scoped by technology (below) are where it will put what it learns.

## Goals

1. **The retro pushes back on itself.** Before it submits a `process` proposal it can't apply, it must show it checked the config keys, rules, skills and MCP tools, and why none of them works.
2. **Code changes to drovr as proposals.** A new `drovr_change` kind holds a spec. Approving one starts a builder agent that works in the human's drovr checkout, **billed to their personal Anthropic API key and committing as their personal identity**, and opens a PR.
3. **Skills scoped by technology or function** (Terraform, Helm, Kubernetes, PR review, Jira), injected by drovr. Scoping by repo isn't the aim: the human runs agents from a folder above all their repos so they share one memory.
4. **Linked skills.** The standing skill can list other skills that drovr loads in full for every agent. **Only the human adds a link**: the retro proposes one with `skill_link` and never adds it itself.
5. **A wider allow-list** of config keys a retro may change.

## Non-goals

- Learning codebase patterns and quick wins (project 2).
- Skills scoped by repo.
- Merging or releasing anything automatically. A `drovr_change` stops at an open PR. release-please and the signed release flow stay the only way to ship.
- A direct Anthropic API client in drovr. The builder runs through the existing Claude Code harness.
- Running code changes on the work account or gateway.

## Anti-goals

- A code change billed to the work account, or committed with the work identity. If the personal profile isn't set up, `drovr_change` proposals can still be submitted and read, but **Approve** is disabled and says why.
- A retro that links skills, or edits the standing skill, to get around the human's say on what every agent loads.
- The standing skill and its linked skills silently going over the cap.

## Approaches

- **Chosen (A): the retro pushes back on itself, plus a code-change proposal.** The retro agent, on the human's normal account, gets read access to the drovr source and stricter instructions. Whatever still needs code becomes a `drovr_change` spec, and only approving it runs anything on the personal key. It reuses the retro, the proposals UI and the harnesses.
- Rejected (B): a separate challenger agent for each `process` proposal. It would mimic the human's pushback more closely, but it's an extra agent and an extra Inbox step for each item. Revisit if A's retro still gives up too easily.
- Deferred (C): a `propose_drovr_change` MCP tool for every agent, so friction gets reported during work and not only in retros. It can feed the same `drovr_change` pipeline once that pipeline exists, and it leads into project 2.
- For scoped skills, **drovr injection** was chosen over Claude Code's own matching on skill descriptions. Injection is predictable, visible, and works on Codex and OpenCode. Claude Code's matching only works for Claude Code and only when the description happens to match.

## Design

### 1. Self-pushback in the retro prompt

- New config key `self_improve.source_dir` (path, `~` allowed, empty by default): the human's drovr checkout. When it's set, the retro prompt includes it and tells the agent it may read it, to see which config keys, rules, MCP tools and prompts already exist.
- **Read-only is enforced, not just asked for** (my call):
  - On Claude Code, `source_dir` is passed with `--add-dir`, and Write and Edit there are denied, the same way workers are denied writes to shared memory.
  - On Codex and OpenCode, it's readable through their read-only sandbox or permission rules.
- The `process` instructions in the retro prompt change. A `process` proposal with `change: {}` must include, in `why`, what it checked (config keys, `watch.rules`, skills, MCP tools) and why none of them can do it. If a code change would do it and `source_dir` is set, it proposes a `drovr_change` instead.
- `submit_proposals` rejects a `process` proposal with an empty `change` and no such explanation. The check is a rough one: `why` must be present and not trivially short. It's there to make the agent stop and think, not to judge the explanation.

### 2. A wider allow-list

Add to `KEYS` in `retro.rs`, each with a test that an approval writes it:

- `defaults.instructions` is **not** added. Linking goes through `skill_link` (below).
- Candidates for the builder to confirm against `config.rs`: `watch.*` poll intervals, `agent_queries.model`, `defaults.disallowed_tools`, `permissions.auto_allow`, `reports.archive_after_days`. *(Builder's call: include the keys whose wrong value can't leak secrets or widen what agents are allowed to do without the human seeing it. `defaults.disallowed_tools` may only be added to, not removed from. `permissions.auto_allow` is left out unless the change only narrows it.)*

### 3. Skills scoped by technology

- A scoped skill is an ordinary `retro.skills_dir/<name>/SKILL.md`, with `name` and `description` front matter. The name is the technology or function, e.g. `terraform-plans`, `helm-upgrades`, `pr-review`.
- **The retro prompt** says:
  - Standing rules are only for things that hold for every agent on every task.
  - A lesson that applies to one technology or kind of work becomes a new scoped skill (`new_skill`), or an edit to the scoped skill that already covers it.
  - It may propose moving a narrow rule out of the standing skill into a scoped one. That's two proposals, a `skill_edit` of the standing skill and a `new_skill`/`skill_edit` of the scoped one, and the `why` of each names the other.
  - It lists each skill with its description and whether it's linked, so the retro can see what exists.

### 4. Linked and unlinked skills

**Linked: loaded in full for every agent.** A file in `defaults.instructions` may have a section headed `## Always load`, listing skill names one per line as `- <name>`. When drovr builds the standing instructions (`engine.rs` `standing_instructions`):

- It appends each listed skill's `instruction_text` as its own `### <name>` subsection, after the file that links it.
- The name resolves to `retro.skills_dir/<name>/SKILL.md`. A missing skill adds `- drovr couldn't find skill <name> (linked from <file>). Tell {you}.`, the same as an unreadable file today.
- Links are followed one level deep only: a linked skill's own `## Always load` is ignored. A skill already included is skipped.
- Linked skills count toward the same 60,000-character cap. Above 80% of the cap, the Retros panel shows a warning with the total, and the retro prompt says the budget is tight.

**Unlinked: listed, read on demand.** Every agent's prompt gets a short `## Skills` index with one line per unlinked skill in `retro.skills_dir`: `- <name>: <description> (<path>)`. The prompt tells the agent to read a skill's file before working in that area. The index is capped (builder's call; about 4,000 characters, with a "and N more in <dir>" line). It works on all three harnesses because the agent just reads a file.

- Only skills in `retro.skills_dir` are listed. *(Builder's call: skip skills whose front matter marks them as not for agents, if such a marker exists. Otherwise list them all.)*

### 5. New proposal kinds

Added to `KINDS`, to the `submit_proposals` schema in `mcp.rs`, and to the retro prompt:

- `skill_link`: `{"link": {"skill": "<name>", "from": "<a defaults.instructions file>"}}`. Approving adds `- <name>` under `## Always load` in that file, creating the section at the end if it's missing, and keeps the file's previous version beside it, as `skill_edit` does. The evidence should say how many of the retro's tickets the skill was relevant to. **A `skill_edit` or `new_skill` may not touch links.** `submit_proposals` rejects a `new_skill` whose content has an `## Always load` section. It also rejects a `skill_edit` whose `## Always load` section differs in any way from the current file's, including dropping it, because `skill_edit` replaces the whole file. Only `skill_link` and `skill_unlink` change links. (My call.)
- `skill_unlink`: the same shape, and approving removes the line.
- `drovr_change`: `{"code": {"title": "<conventional commit title>", "spec": "<markdown: what and why, files likely touched, tests to add, docs to update>"}}`. It's only accepted when `self_improve.source_dir` is set.

### 6. The builder on the personal profile

Approving a `drovr_change` starts one agent through the Claude Code harness. On the work machine, Claude Code is signed in with the human's work Claude account, a login stored in Claude Code's config folder and Keychain. The builder has to avoid it completely, so it **starts from a blank Claude Code setup and ignores the human's usual Claude configuration**:

- **Working directory:** a new git worktree of `self_improve.source_dir`, on a branch `feat/<slug>` or `fix/<slug>` taken from the title's Conventional Commit type. This follows the repo's branch naming.
- **Its own arguments.** These are built separately, not from the normal Claude Code run:
  - the plain `claude` binary on `PATH`, not `[claude] command`;
  - no `claude.extra_args`;
  - no `--settings` from `memory`;
  - no standing instructions and no skills index (the human's work rules don't apply to drovr's repo; the repo's `CLAUDE.md` does);
  - the drovr MCP server limited to `ask_human`, `set_status`, `report_ready` (new, below) and `report_done`.
- **Environment** (through `headless_env`, which already exists):
  - `ANTHROPIC_API_KEY`: the personal key, read from the macOS Keychain (service `drovr-self-improve`) when the run starts. It's never written to config, the ledger or logs, and the existing redaction already covers `sk-ant-` keys.
  - `CLAUDE_CONFIG_DIR`: a separate folder, `self_improve.claude_config_dir` (default `~/.local/share/drovr/self-improve/claude`), so the work login and the work `settings.json` don't apply.
  - `ANTHROPIC_BASE_URL`, `ANTHROPIC_AUTH_TOKEN` and other `ANTHROPIC_*`/`CLAUDE_CODE_*` variables inherited from the app are removed. The defense-in-depth is cheap.
- **Billing check.** In the run's first `system`/`init` event, drovr checks that Claude Code reports the API key as its source (`apiKeySource`). If it doesn't, drovr stops the run before any turn and marks the proposal `failed: not billing to the personal key`. *(Builder: confirm the field name against a real `stream-json` init event.)*
- **Permissions: unattended inside its worktree.**
  - Bash, Edit and Write within the worktree, plus `git` and `gh pr create`/`gh pr view` for that repo, are allowed without asking.
  - Anything outside the worktree goes through `approve` to the Inbox as usual.
  - `defaults.permission_mode` and `permissions.auto_allow` don't apply to this agent.
- **Spending cap:** `--max-budget-usd` from `self_improve.max_budget_usd` (default `10`), not `defaults.max_budget_usd`.
- **Git identity**, set as per-worktree config, not global:
  - `user.email` = `self_improve.git_email`
  - `user.signingkey` = `self_improve.signing_key`
  - `commit.gpgsign = true`
  - `gpg.format` from `self_improve.signing_format` (`ssh` or `openpgp`)

  The GitHub username is the same for work and personal, so `gh` needs no separate login.
- **Model:** `self_improve.model`, or the harness default when it's empty.
- **Task:** the spec, the repo's `CLAUDE.md` rules (pnpm only, SHA-pinned actions, Conventional Commits, README/USAGE kept up to date, one-line commit messages with no trailers), and these steps: write tests first, run `cargo test`, `cargo clippy --workspace --all-targets -- -D warnings` and `pnpm check`, commit, push, then open a PR with `gh pr create`.
- **States** (my call). A `drovr_change` proposal moves through these states:
  - `pending` → `approved`, written when the human approves it;
  - → `building`, once the builder starts;
  - → `pr_opened`, once drovr has opened the PR after the builder calls `report_ready`; the URL goes in `result`;
  - or → `failed` with the reason, if the builder stops, errors, runs out of budget, fails the billing check, or calls `report_done` without opening a PR.

  A `failed` proposal can be approved again, which starts a new builder on a new branch. Each transition is a line in `decisions.jsonl` and the tickets' ledgers. The builder shows up in the app like any other agent.
- **`report_ready`** is a new MCP tool, only for builder agents: `{title, body}`. (Final fix wave: it replaced `report_pr {url}`. The builder works in a standalone clone with no remote and only commits; drovr, outside the sandbox, checks the commits, signs them in its own publish clone, pushes the branch and runs `gh pr create`, then checks the URL is a PR on the `source_dir` repo's `origin`.)
- **Spend** (my call). Builder runs are tagged `billing: "personal"` in the spend log. Insights shows them as their own line, and the evidence later retros read leaves them out, so personal spend doesn't skew the cost proposals.

**Setup check, before Approve is enabled:** `source_dir` is a git repo; the Keychain item exists; `git_email` is set; the signing key is set and usable (`git` can sign a test object in the worktree, or the check reports it can't). The UI lists whatever is missing.

**Setting the key:** a Settings field that writes the Keychain item (`security add-generic-password -U`). It shows only whether a key is set, never the key.

### 7. Config

```toml
[self_improve]
source_dir = ""                 # your drovr checkout; empty disables drovr_change
model = ""
max_budget_usd = 10
git_email = ""
signing_key = ""                # path to an SSH key or a GPG key id
signing_format = "ssh"          # "ssh" or "openpgp"
claude_config_dir = "~/.local/share/drovr/self-improve/claude"
```

### 8. UI

- Under **Retros** in Insights:
  - `skill_link`/`skill_unlink` proposals show the skill's description and size, plus the new total against the cap.
  - `drovr_change` proposals show the spec rendered as markdown, and after approval the PR link.
  - **Approve all** skips `drovr_change` and `skill_link`, which have to be approved one at a time.
- **Settings:**
  - a **Self-improvement** section for the keys above and the Keychain field;
  - a read-only list of skills with linked/unlinked status and the total standing size against the cap.

### 9. Docs

- README: the retro section (new kinds, self-pushback, scoped and linked skills), a new "Self-improvement" subsection (the personal profile and why it's separate), and config table rows.
- USAGE: the workflow for approving a `drovr_change`, setting up the personal key and signing, and linking a skill.
- `config.example.toml`: the new section, commented out.

## Testing

Table-driven where it fits, in `retro.rs`, `engine.rs` and `mcp.rs`:

- Link expansion:
  - one level only;
  - duplicates skipped;
  - a missing skill reported;
  - the cap shared with linked skills;
  - the warning at 80%.
- The unlinked index: lists only unlinked skills, and respects its cap.
- `submit_proposals`:
  - rejects a `process` with an empty `change` and no explanation;
  - rejects a `new_skill`/`skill_edit` whose content adds lines under `## Always load`;
  - rejects a `drovr_change` without `source_dir`.
- Applying `skill_link`/`skill_unlink`: the section is created when missing, an existing link isn't added twice, and the previous file is kept.
- `submit_proposals` also:
  - rejects a `skill_edit` that changes or drops `## Always load`;
  - rejects a `new_skill` that contains it.
- Builder setup:
  - Environment:
    - the key comes from a stubbed Keychain lookup;
    - `CLAUDE_CONFIG_DIR` is set;
    - inherited `ANTHROPIC_*`/`CLAUDE_CODE_*` variables are removed.
  - Arguments: no `[claude] command`, `extra_args`, memory settings or standing instructions; `--max-budget-usd` from `self_improve`; the MCP tools limited.
  - git config is set on the worktree only.
- Billing check: an `apiKeySource` other than the API key stops the run and marks the proposal `failed`.
- `drovr_change` states:
  - `approved` → `building` → `pr_opened`;
  - each failure path leads to `failed`;
  - a failed proposal can be approved again;
  - `report_pr` rejects a URL from another repo.
- The retro's `source_dir` access: `--add-dir` is set, and Write/Edit there are denied.
- Spend: personal runs are tagged, and they're left out of retro evidence.
- Setup check: each missing piece shows up and disables Approve.
- Each new allow-listed key is written on approval.

Coverage must not drop below 80%.

## Left to the builder

- Exactly which extra keys go on the allow-list (§2, with the safety rule given).
- The size of the skills index and how it's cut off.
- How `drovr_change` work shows in the app: a group, or a solo agent named `self-<slug>`. Follow how retro agents are named.
- How the worktree-only Bash allowance is expressed: `--allowedTools` patterns, or the `approve` tool auto-allowing commands whose working directory is inside the worktree. Pick whichever the existing permission code makes simpler, as long as anything outside the worktree still asks.
- The exact wording of the prompt additions, following the existing prompt style.
