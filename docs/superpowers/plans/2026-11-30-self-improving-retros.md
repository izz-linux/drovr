# Self-improving retros Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Retros push back on their own "do it yourself" proposals. They propose skills scoped by technology, and links from the standing skill that only the human approves. They can propose a code change to drovr, which a builder agent makes on the human's personal Anthropic key and opens as a PR.

**Architecture:**
- Two new modules in `drovr-core`:
  - `skills.rs`: links, the skills index, editing `## Always load`;
  - `self_improve.rs`: the personal profile, the Keychain, the setup check, the builder's worktree, environment and arguments, the billing guard and the proposal states.
- The engine's standing instructions expand linked skills.
- `retro.rs` gets the new proposal kinds and checks.
- The Claude harness, `spawn_headless`, the MCP tool list and `approve` each branch on `agent.stage == "self_improve"`, so the builder never sees the work setup.

**Tech Stack:** Rust (drovr-core, Tauri 2), Svelte 5, `toml_edit`, macOS `security` CLI, `git worktree`, `gh`.

**Spec:** `docs/superpowers/specs/2026-11-30-self-improving-retros-design.md`

## Global Constraints

- pnpm only (`pnpm check`, never npm or npx).
- Commits: one line, Conventional Commits, imperative, **no trailers or AI attribution**. **Commit only with the user's explicit go-ahead.** Work on the branch `feat/self-improving-retros`.
- README.md and USAGE.md are updated in the same PR (Task 11).
- Coverage must not drop below 80%. Prefer table-driven tests.
- The builder's stage name is exactly `"self_improve"`.
- Keychain service: `drovr-self-improve`. The key is never written to config, the ledger, logs or `decisions.jsonl`.
- Config defaults:
  - `self_improve.max_budget_usd = 10`
  - `self_improve.signing_format = "ssh"`
  - `self_improve.claude_config_dir = "~/.local/share/drovr/self-improve/claude"`
  - every other `self_improve` key `""`.
- Standing instructions cap: 60,000 characters, with linked skills included. The warning is at 80% (48,000).
- Proposal states: `pending`, `approved`, `dismissed`, `building`, `pr_opened`, `failed`.
- The builder's MCP tools are exactly `ask_human`, `set_status`, `report_ready` (it replaced `report_pr` in the final fix wave: drovr signs, pushes and opens the PR), `report_done`, plus `approve` for its permission prompts.
- Environment variables removed for the builder: every inherited variable starting with `ANTHROPIC_` or `CLAUDE_CODE_`, plus `datadog::env`, before `ANTHROPIC_API_KEY` and `CLAUDE_CONFIG_DIR` are set.

## Review Focus

1. **A `skill_edit` of the standing skill that reorders, reformats or drops its `## Always load` lines.** Any difference in the list of linked names is rejected. Whitespace and bullet style alone are not. Tested in Task 4.
2. **A builder that ends its turn waiting on `ask_human`.** It must stay `building`, not `failed`. Only an errored run, `report_done` without a PR, a failed billing check or a stop by the human mark it `failed`. Tested in Task 8.
3. **A `security` lookup that fails** (no Keychain item, or the Keychain is locked). The builder must not start, and the setup check must name the cause. No empty `ANTHROPIC_API_KEY` is ever passed. Tested in Tasks 6 and 7.
4. **A Bash command in the builder that reaches outside its worktree** (`cd ..`, an absolute path elsewhere, `~`). It goes to the Inbox and isn't auto-allowed. Tested in Task 6 (`inside_worktree`).
5. **A linked skill name that doesn't exist, or is listed twice, or links back to the standing file.** drovr reports it and doesn't loop or duplicate. Tested in Task 2.

---

### Task 1: The `self_improve` config and the wider allow-list

**Files:**
- Modify: `crates/drovr-core/src/config.rs`: add `SelfImprove`, plus a `self_improve` field on `Config`
- Modify: `crates/drovr-core/src/retro.rs:34-43`: `KEYS`
- Modify: `config.example.toml`: a commented `[self_improve]` section
- Test: `crates/drovr-core/src/config.rs`, `crates/drovr-core/src/retro.rs`

**Interfaces:**
- Produces:
  - `pub struct SelfImprove { pub source_dir: String, pub model: String, pub max_budget_usd: f64, pub git_email: String, pub signing_key: String, pub signing_format: String, pub claude_config_dir: String }`, with `Default` set to the values in Global Constraints and `#[serde(default)]`.
  - `cfg.self_improve`
  - `KEYS` gains `"watch.jira_poll_secs"`, `"watch.pr_poll_secs"`, `"agent_queries.model"`, `"reports.archive_after_days"`.
  - `defaults.disallowed_tools` and `permissions.auto_allow` are **not** added. They can widen what agents are allowed to do, and an "add-only" check isn't worth building now.

- [ ] **Step 1: Write failing tests**
  - `config.rs`: `self_improve_defaults()` parses `""` and asserts each default value above. `self_improve_parses()` parses a `[self_improve]` table and checks `source_dir` and `max_budget_usd = 2.5`.
  - `retro.rs`: extend `only_some_changes_are_allowed` with a table:
    - each of the four new keys → `check_change` is `Ok`;
    - `defaults.disallowed_tools`, `permissions.auto_allow`, `defaults.instructions` and `self_improve.source_dir` → `Err`.
- [ ] **Step 2: Run** `cargo test -p drovr-core self_improve only_some_changes`. Expected: FAIL (no field; the keys aren't allowed).
- [ ] **Step 3: Implement** the struct, the field and the `KEYS` entries. Add the commented example to `config.example.toml`, copying the block in the spec's §7 plus `max_budget_usd = 10`.
- [ ] **Step 4: Run** the same command. Expected: PASS.
- [ ] **Step 5: Commit** (with the user's go-ahead): `feat: add self_improve config and widen retro config keys`

---

### Task 2: `skills.rs`: links, the index, editing `## Always load`

**Files:**
- Create: `crates/drovr-core/src/skills.rs` (and `pub mod skills;` in `lib.rs`)
- Modify: `crates/drovr-core/src/retro.rs:272-283`: replace the private `skills()` with `skills::names`
- Test: `crates/drovr-core/src/skills.rs`

**Interfaces:**
- Produces:
  - `pub const ALWAYS_LOAD: &str = "## Always load";`
  - `pub fn links(text: &str) -> Vec<String>`: the `- <name>` lines under the `## Always load` heading, up to the next `#` heading. Trimmed, in order, deduplicated.
  - `pub fn set_link(text: &str, name: &str, add: bool) -> String`:
    - adding a link that's already there leaves the text unchanged;
    - adding creates the section at the end of the file if it's missing;
    - removing the last link removes the section heading too.
  - `pub fn names(cfg: &Config) -> Vec<String>`: what `retro::skills` returns today, sorted.
  - `pub struct Skill { pub name: String, pub description: String, pub path: PathBuf, pub chars: usize }`
  - `pub fn all(cfg: &Config) -> Vec<Skill>`: `description` is read from the front matter, `""` if there's none.
  - `pub fn linked(cfg: &Config) -> Vec<(String /*from file*/, String /*name*/)>`: the links from every `defaults.instructions` file. One level only. A name is listed once, from the first file that links it. A link to a skill whose `SKILL.md` *is* one of the instruction files is dropped.
  - `pub fn index(cfg: &Config, max_chars: usize) -> String`:
    - `""` when no skill is left unlinked;
    - otherwise `## Skills\n\nRead a skill's file before working in its area.\n` followed by one line per unlinked skill, `- <name>: <description> (<path>)`;
    - past `max_chars` it stops with `- and N more in <dir>`.

- [ ] **Step 1: Write failing tests** (table-driven where it fits):
  - `links_reads_the_section`, one case per row:
    - no section → `[]`;
    - two names → both;
    - a duplicate → once;
    - the section ends at the next heading;
    - `*` bullets and extra spaces still parse.
  - `set_link_adds_and_removes`, one case per row:
    - adding to a file with no section creates it at the end;
    - adding an existing name leaves the text unchanged;
    - removing one of two keeps the other;
    - removing the last drops the heading.
  - `linked_is_one_level`:
    - a standing file links `a`;
    - `a`'s own `## Always load` lists `b`, which is not followed;
    - a link to the standing skill itself is dropped.
  - `index_lists_only_unlinked`: three skills with one linked → two lines. With `max_chars = 60` → the `- and 1 more in` line.
- [ ] **Step 2: Run** `cargo test -p drovr-core skills::`. Expected: FAIL (the module doesn't exist).
- [ ] **Step 3: Implement** the functions above. Front matter parsing can reuse `prompts::instruction_text`'s frontmatter split. Read `description:` from the YAML lines with a simple `key: value` match.
- [ ] **Step 4: Run** the same command. Expected: PASS. `cargo test -p drovr-core retro` still passes.
- [ ] **Step 5: Commit**: `feat: read skill links and build a skills index`

---

### Task 3: Linked skills and the index in every prompt

**Files:**
- Modify: `crates/drovr-core/src/engine.rs:698-740`: `standing_instructions`; and `system_prompt_file` (from line 632) to append the index
- Test: `crates/drovr-core/src/engine.rs` (beside `standing_instructions_reach_every_agent`, line 3219)

**Interfaces:**
- Consumes: `skills::linked`, `skills::index`, `prompts::instruction_text`
- Produces:
  - `pub fn standing_size(cfg: &Config) -> usize`: the characters the instruction files and linked skills would take (each capped at 20,000), for the UI and the retro prompt.
  - `pub const STANDING_CAP: usize = 60_000;`

- [ ] **Step 1: Write failing tests:**
  - `linked_skills_follow_their_file`:
    - the standing file links `terraform-plans`;
    - the prompt contains `### drovr-sre-standing-rules`, then `### terraform-plans` with that skill's body, after it.
  - `a_missing_link_is_reported`: the prompt contains `drovr couldn't find skill nope (linked from SKILL.md). Tell`.
  - `linked_skills_share_the_cap`: a 50,000-character standing file plus a 15,000-character linked skill → the prompt contains the existing "left out the rest" line.
  - `unlinked_skills_are_indexed`: the prompt contains `## Skills` and `- helm-upgrades:`.
  - `the_builder_gets_no_standing_rules_or_index`: an agent with `stage = "self_improve"` → neither `## Standing instructions` nor `## Skills` is in its prompt.
- [ ] **Step 2: Run** `cargo test -p drovr-core linked_skills a_missing_link unlinked_skills the_builder_gets`. Expected: FAIL.
- [ ] **Step 3: Implement:**
  - After each instruction file's subsection, append its links' subsections (`### <name>`), using the same truncation and running total.
  - A missing skill adds `- drovr couldn't find skill <name> (linked from <file name>). Tell {you}.`
  - Append `skills::index(cfg, 4_000)` after the standing instructions.
  - Skip both when `agent.stage == "self_improve"`.
- [ ] **Step 4: Run** the same command, then `cargo test -p drovr-core standing`. Expected: PASS.
- [ ] **Step 5: Commit**: `feat: load linked skills for every agent and index the rest`

---

### Task 4: Retro proposal kinds, checks and prompt

**Files:**
- Modify: `crates/drovr-core/src/retro.rs`: `KINDS`, `check_change` (it gains the retro's context), `submit_proposals`, `apply`, and the prompt in `start_retro` (lines 330-375)
- Modify: `crates/drovr-core/src/mcp.rs:111-118`: the `kind` enum and the `change` description
- Test: `crates/drovr-core/src/retro.rs`

**Interfaces:**
- Consumes: `skills::{links, set_link, all, linked}`, `engine::standing_size`, `STANDING_CAP`, `cfg.self_improve.source_dir`
- Produces:
  - `KINDS` gains `"skill_link"`, `"skill_unlink"`, `"drovr_change"`.
  - The change shapes:
    - `{"link": {"skill", "from"}}`, where `from` is an entry of `defaults.instructions` exactly as written there;
    - `{"code": {"title", "spec"}}`.
  - `fn check_proposal(cfg: &Config, p: &Proposal) -> Result<()>` replaces the call to `check_change` in `submit_proposals`. `check_change` stays for `set_config`.

- [ ] **Step 1: Write failing tests.** `check_proposal_rules`, table-driven, with a temporary `skills_dir`, a standing file that links `a` and `b`, and an empty `source_dir` unless the row sets one:

  | case | expected |
  |---|---|
  | `process` with `change: {}` and `why` shorter than 40 characters | Err contains "say what you checked" |
  | `process` with `change: {}` and a `why` of 40 or more characters | Ok |
  | `skill_edit` of the standing skill keeping `a`, `b` with different bullets and spacing | Ok |
  | `skill_edit` of the standing skill with `b` dropped | Err contains "skill_link" |
  | `skill_edit` of the standing skill with the section removed | Err |
  | `new_skill` with an `## Always load` section | Err |
  | `skill_link` whose `from` isn't in `defaults.instructions` | Err |
  | `skill_link` to a skill that doesn't exist | Err |
  | `drovr_change` with `source_dir` empty | Err contains "self_improve.source_dir" |
  | `drovr_change` with `source_dir` set and an empty `spec` | Err |
  | `drovr_change` with `source_dir` set, a title of `feat: x` and a spec | Ok |
  | `drovr_change` with a title not in Conventional Commit form | Err |

  Also:
  - `approving_a_link_edits_the_standing_file`: after `decide_proposal(.., true)` the file links the skill, the old file is kept beside it as `<file>.before-retro-<ts>`, and `result` names the file. The same for `skill_unlink`.
  - `the_prompt_teaches_scoped_skills`: the task text contains:
    - "Standing rules are only for";
    - each skill's name with its description and `(linked)` or `(not linked)`;
    - the current standing size against 60,000;
    - `drovr_change` and the `source_dir` path when it's set, and neither when it's empty.
- [ ] **Step 2: Run** `cargo test -p drovr-core check_proposal_rules approving_a_link the_prompt_teaches`. Expected: FAIL.
- [ ] **Step 3: Implement:**
  - `check_proposal`.
  - In `apply`, `link` reads the file, runs `skills::set_link`, keeps the old copy and writes.
  - `code` is handled in Task 7. For now `apply` bails with "not yet".
  - In the prompt:
    - Add the `skill_link`, `skill_unlink` and `drovr_change` shapes to the list.
    - Replace the `process` line with: *"process: a setting when it maps to one, else {} with, in why, what you checked (config keys, watch.rules, skills, drovr's MCP tools) and why none of them does it. If a change to drovr's code would, and drovr's source is given below, propose drovr_change instead."*
    - Add a "Skills" paragraph:
      - standing rules only for what applies to every agent on every task;
      - otherwise a scoped skill named after the technology or function;
      - never write `## Always load` in a skill: propose `skill_link`, with how many tickets the skill was relevant to;
      - moving a narrow rule out is two proposals that name each other.
    - Add the size line, and when it's over 48,000: "The standing budget is tight: prefer scoped skills and unlinking."
    - Add `drovr's source (read only): <path>` when `source_dir` is set.
  - Update the `mcp.rs` enum and the `change` text.
- [ ] **Step 4: Run** the same command, then `cargo test -p drovr-core retro`. Expected: PASS.
- [ ] **Step 5: Commit**: `feat: let retros propose skill links and drovr changes, and push back on process items`

---

### Task 5: The retro reads drovr's source, read-only

**Files:**
- Modify: `crates/drovr-core/src/harness/claude.rs:181-208`: `claude_common`
- Modify: `crates/drovr-core/src/memory.rs:26-37`: `settings`, so it merges a deny list instead of owning the whole object
- Modify: `crates/drovr-core/src/harness/codex.rs` and `crates/drovr-core/src/harness/opencode.rs`: the retro's source access
- Test: `crates/drovr-core/src/harness/mod.rs` (beside `a_reviewer_cant_change_files_in_any_harness`, line 384)

**Interfaces:**
- Produces: `pub fn retro_source(cfg: &Config, agent: &Agent) -> Option<PathBuf>` in `harness/mod.rs`. It's `Some` when `agent.stage == "retro"` and `self_improve.source_dir` is set.

- [ ] **Step 1: Write the failing test** `a_retro_reads_but_cant_write_the_source_in_any_harness`, one case per harness:
  - **claude:** the arguments contain `--add-dir <source>`, and the `--settings` JSON has `permissions.deny` containing `Edit(/<source>/**)`.
  - **codex:** the source is readable under its read-only sandbox, and no writable root includes it.
  - **opencode:** its permission config denies edits under the source.
  - A non-retro agent gets none of these.
- [ ] **Step 2: Run** `cargo test -p drovr-core a_retro_reads`. Expected: FAIL.
- [ ] **Step 3: Implement.** `memory::settings` returns `Option<Value>` built from both sources (the memory folder and the retro's source deny). `claude_common` serializes it. For Codex and OpenCode, follow how `read_only` is applied to reviewers in each file.
- [ ] **Step 4: Run** the same command, then `cargo test -p drovr-core harness memory`. Expected: PASS.
- [ ] **Step 5: Commit**: `feat: give retros read-only access to drovr's source`

---

### Task 6: `self_improve.rs`: Keychain, setup check, branch and worktree rules

**Files:**
- Create: `crates/drovr-core/src/self_improve.rs` (and `pub mod self_improve;` in `lib.rs`)
- Test: same file

**Interfaces:**
- Produces:
  - `pub const STAGE: &str = "self_improve";` and `pub const KEYCHAIN_SERVICE: &str = "drovr-self-improve";`
  - `pub trait Keychain { fn get(&self) -> Result<String>; fn set(&self, key: &str) -> Result<()>; fn exists(&self) -> bool; }`
  - `pub struct MacKeychain;`, which uses:
    - `security find-generic-password -s drovr-self-improve -w` to read;
    - `security add-generic-password -U -s drovr-self-improve -a drovr -w <key>` to write, passing the key on the command line only, never through a shell.
  - `get` returns `Err` for an empty result.
  - `pub struct Setup { pub ok: bool, pub missing: Vec<String> }`
  - `pub fn setup(cfg: &Config, kc: &dyn Keychain) -> Setup`. Each missing item is one line naming what to fix:
    - `source_dir` isn't a git repo;
    - there's no personal key in the Keychain;
    - `git_email` is empty;
    - `signing_key` is empty;
    - `signing_format` isn't `ssh`/`openpgp`.
  - `pub fn branch_for(title: &str, now: f64) -> Result<String>`:
    - `feat: add X` → `feat/add-x`, and `fix(core): y` → `fix/y`;
    - the slug is lowercase, dashes only, at most 40 characters;
    - a branch that already exists gets the suffix `-<unix ts>` (the caller checks whether it exists).
  - `pub fn inside_worktree(tool: &str, input: &Value, root: &Path) -> bool`.

- [ ] **Step 1: Write failing tests** (with a `FakeKeychain` in tests):
  - `setup_names_whats_missing`, table:

    | case | expected |
    |---|---|
    | all set | `ok` |
    | no key | `missing` contains "personal key" |
    | `source_dir` not a repo | "not a git repo" |
    | empty email | "git_email" |
    | `signing_format = "x"` | "signing_format" |

  - `branch_for_titles`, table:
    - `feat: Add skill links!` → `feat/add-skill-links`;
    - `fix(retro): drop dupes` → `fix/drop-dupes`;
    - `docs: x` → `docs/x`;
    - `nonsense` → Err.
  - `inside_worktree_cases`, table, with root `/w`:

    | input | expected |
    |---|---|
    | `Edit {file_path: /w/a.rs}` | true |
    | `Edit {file_path: /etc/x}` | false |
    | `Bash {command: "cargo test"}` | true |
    | `Bash {command: "cd .. && ls"}` | false |
    | `Bash {command: "cat ~/.ssh/id"}` | false |
    | `Bash {command: "rm -rf /tmp/x"}` | false |
    | `Bash {command: "git -C /w status"}` | true |
    | `Bash {command: "gh pr create --fill"}` | true |
    | `Read {file_path: /w/x}` | true |
    | `WebFetch` | false |

- [ ] **Step 2: Run** `cargo test -p drovr-core self_improve::`. Expected: FAIL.
- [ ] **Step 3: Implement.** `inside_worktree`:
  - Edit, Write, Read and MultiEdit are allowed when `file_path`, once canonicalized lexically, starts with `root`.
  - Bash is allowed when the command has no `..` path segment, no `~`, and no absolute path that isn't under `root`. Find them by splitting the command on whitespace and shell operators.
  - Everything else is false.
- [ ] **Step 4: Run** the same command. Expected: PASS.
- [ ] **Step 5: Commit**: `feat: add the personal profile's Keychain and setup check`

---

### Task 7: Approving a `drovr_change` starts an isolated builder

**Files:**
- Modify: `crates/drovr-core/src/self_improve.rs`: `start_builder`, `set_state`, the meta file
- Modify: `crates/drovr-core/src/retro.rs:525-582`: `decide_proposal` and `apply` for `code`
- Modify: `crates/drovr-core/src/harness/claude.rs`: `command`, `headless_args` and `headless_env` for `STAGE`
- Modify: `crates/drovr-core/src/engine.rs:~1281-1330`: `spawn_headless` environment
- Modify: `crates/drovr-core/src/mcp.rs:31-60`: the tool list for the builder; `approve` (line 893) auto-allows `inside_worktree`
- Test: `self_improve.rs`, `harness/mod.rs`, `mcp.rs`, `retro.rs`

**Interfaces:**
- Consumes:
  - from Task 6: `Keychain`, `setup`, `branch_for`, `inside_worktree`;
  - `Engine::spawn` through `NewAgent { role: "solo", stage: STAGE, cwd: <worktree>, model: cfg.self_improve.model, task, harness: "claude", ticket: "" }`.
- Produces:
  - `pub struct BuildMeta { pub retro_dir: String, pub proposal: String, pub worktree: String, pub branch: String, pub pr: String }`, saved as `<agent_dir>/self_improve.json`.
  - `pub fn start_builder(engine: &Engine, kc: &dyn Keychain, retro_dir: &Path, p: &Proposal) -> Result<Agent>`
  - `pub fn set_state(engine: &Engine, meta: &BuildMeta, status: &str, result: &str) -> Result<()>`: appends a `decisions.jsonl` line `{id, status, result, ts}`, and `proposal_<status>` to the retro's tickets' ledgers.
  - `pub fn builder_env(cfg: &Config, kc: &dyn Keychain) -> Result<Vec<(String, String)>>`: `ANTHROPIC_API_KEY` and `CLAUDE_CONFIG_DIR`, the latter with `~` expanded and the folder created.
  - `pub const BUILDER_TOOLS: &[&str] = &["ask_human", "set_status", "report_pr", "report_done", "approve"];`

- [ ] **Step 1: Write failing tests:**
  - `decide_drovr_change_states`, table:
    - approving a `pending` one with setup OK → the states are `approved`, then `building`, and an agent with stage `self_improve` exists;
    - approving with setup missing → Err listing what's missing, and the status stays `pending`;
    - approving a `failed` one → allowed, and a new branch is made;
    - approving a `building` one → Err "already building".
  - `start_builder_sets_up_the_worktree` (in a temporary git repo as `source_dir`):
    - a worktree exists on `feat/<slug>`;
    - `git -C <wt> config user.email` is the configured email;
    - `commit.gpgsign` is `true`;
    - `gpg.format` is `ssh`;
    - the global git config is unchanged;
    - `self_improve.json` is written.
  - `the_builder_runs_clean` (harness, with `with_config`):
    - the command is `"claude"` even when `claude.command = "wrapper.sh"`;
    - the arguments have `--max-budget-usd 10`;
    - there's no `claude.extra_args` value, no `--settings` from memory, and no `--setting-sources`;
    - `--permission-mode` is `default`.
  - `builder_env_sets_the_key_or_fails`:
    - with a `FakeKeychain` holding `sk-ant-test` → both variables are set;
    - with an empty keychain → Err, and no `ANTHROPIC_API_KEY` is returned.
  - `spawn_drops_work_env`: the environment list `spawn_headless` builds for a builder contains no inherited `ANTHROPIC_BASE_URL`, `ANTHROPIC_AUTH_TOKEN`, `CLAUDE_CODE_USE_BEDROCK` or Datadog variable. Factor the environment building out into `fn child_env(&self, agent, harness_env) -> (Vec<(String,String)>, Vec<String> /*removed*/)` so it can be tested.
  - `builder_sees_only_its_tools`: the `tools/list` for a builder agent has exactly the names in `BUILDER_TOOLS` minus `approve`. `approve` is the permission tool, so it's left out of the list but still callable.
  - `approve_allows_inside_the_worktree`: for a builder, `Bash "cargo test"` → allow with no Inbox item; `Bash "cd .. && ls"` → an Inbox item is created. For a non-builder agent, nothing changes.
- [ ] **Step 2: Run** `cargo test -p drovr-core decide_drovr_change start_builder the_builder_runs builder_env spawn_drops builder_sees approve_allows`. Expected: FAIL.
- [ ] **Step 3: Implement:**
  - **`start_builder`:**
    - run `setup`, then `branch_for`;
    - `git -C <source_dir> worktree add <data>/self-improve/worktrees/<branch-slug> -b <branch> origin/main`, after `git fetch origin main`;
    - set the four per-worktree git config values (with `extensions.worktreeConfig=true` and `git config --worktree`);
    - check that signing works with `git -C <wt> commit-tree -S HEAD^{tree} -m probe`. On failure, remove the worktree and bail with "the signing key can't sign: <stderr>", leaving the proposal's status as it was. Add a row for this to `start_builder_sets_up_the_worktree`, with a bogus `signing_key` → Err, and no worktree left behind;
    - spawn the agent and write the meta file;
    - call `set_state(.., "building", "")`.
  - **The task text** is:
    - the proposal's title and spec;
    - "Follow this repo's CLAUDE.md";
    - "Write tests first. Run `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cd app && pnpm check` until they pass";
    - "Commit with the title as a one-line message, no trailers. Push the branch. Open a PR with `gh pr create` titled the same. Call `report_pr` with its URL, then `report_done`".
  - **`decide_proposal`** permits `failed` as well as `pending` for `drovr_change`. For `code`, `apply` calls `start_builder` with `MacKeychain`. In tests, inject `FakeKeychain` through an `Engine` field `keychain: Arc<dyn Keychain>` that defaults to `MacKeychain`.
  - **The Claude harness** branches on `run.agent.stage == STAGE`:
    - `command` returns `"claude"`;
    - `headless_args` uses `--permission-mode default`;
    - `--max-budget-usd` comes from `self_improve`;
    - `--model` comes from `self_improve.model`;
    - no `extra_args`, memory settings or `--setting-sources`.
- [ ] **Step 4: Run** the same command, then `cargo test -p drovr-core`. Expected: PASS.
- [ ] **Step 5: Commit**: `feat: start an isolated builder on the personal key for approved drovr changes`

---

### Task 8: Billing guard, `report_pr`, and how a build ends

**Files:**
- Modify: `crates/drovr-core/src/self_improve.rs`: `check_billing`, `on_run_end`, `on_report_done`, `on_stopped`
- Modify: `crates/drovr-core/src/mcp.rs`: the `report_pr` tool definition and handler; a `report_done` hook
- Modify: `crates/drovr-core/src/engine.rs`: call the guard while the run is live; call `on_run_end` where `run_end` is recorded (line 1427); call `on_stopped` from stopping an agent
- Test: `self_improve.rs`, `mcp.rs`

**Interfaces:**
- Produces:
  - `pub fn check_billing(init: &Value) -> Result<()>`: Ok only when `init["apiKeySource"] == "ANTHROPIC_API_KEY"`. *(Confirm the field and value against a real `claude -p --output-format stream-json --verbose` init line, and pin that line as a fixture in the test.)*
  - `pub fn guard(engine: &Engine, agent: &str, log: &Path, pid: i64)`: a thread that watches the run's log for up to 30 s for the `system`/`init` line. On `Err` it stops the agent and calls `set_state(.., "failed", "not billing to the personal key (<source>)")`.
  - `pub fn on_run_end(engine: &Engine, agent: &Agent, end: &Value)`: `failed` when `end["is_error"] == true` (budget errors included), with the error text. Otherwise it does nothing: a turn that ends waiting on `ask_human` stays `building`.
  - `pub fn on_report_done(engine: &Engine, agent: &Agent)`: `failed: "finished without a PR"` when `meta.pr` is empty, otherwise nothing.
  - `pub fn on_stopped(engine: &Engine, agent: &Agent)`: `failed: "stopped"` if the state is still `building`.
  - The MCP tool `report_pr {url}`, builders only:
    - it checks that the URL is `https://github.com/<owner>/<repo>/pull/<n>`, where `<owner>/<repo>` comes from `git -C <source_dir> remote get-url origin`;
    - it saves `meta.pr`;
    - it calls `set_state(.., "pr_opened", url)`.

- [ ] **Step 1: Write failing tests:**
  - `check_billing_cases`:
    - `ANTHROPIC_API_KEY` → Ok;
    - `none`, a missing field, or the claude.ai login value → Err.
  - `a_build_ends`, table, with a builder and its meta:

    | event | state |
    |---|---|
    | `on_run_end` with `is_error: true` | `failed` |
    | `on_run_end` with `is_error: false` | `building` |
    | `on_report_done` with no PR | `failed` |
    | `report_pr` then `on_report_done` | `pr_opened` |
    | `on_stopped` while building | `failed` |
    | `on_stopped` after `pr_opened` | `pr_opened` |

  - `report_pr_checks_the_repo`: a URL on another repo → Err; a URL on the right repo → Ok and `pr_opened`. A non-builder calling it → Err.
- [ ] **Step 2: Run** `cargo test -p drovr-core check_billing a_build_ends report_pr`. Expected: FAIL.
- [ ] **Step 3: Implement** them and wire the three engine calls. Start `guard` right after the child process is spawned in `spawn_headless` when `agent.stage == STAGE`.
- [ ] **Step 4: Run** the same command, then `cargo test -p drovr-core`. Expected: PASS.
- [ ] **Step 5: Commit**: `feat: stop builders not billing to the personal key and track how builds end`

---

### Task 9: Personal spend in Insights

**Files:**
- Modify: `crates/drovr-core/src/spend.rs`: `Row.billing`; set it where rows are built from an agent
- Modify: `crates/drovr-core/src/insights.rs`: leave personal rows out of every existing figure; add `personal`
- Test: both files

**Interfaces:**
- Produces:
  - `Row.billing: String`: `"personal"` for an agent whose stage is `self_improve`, `""` otherwise. It's `#[serde(default)]`, so old rows read as `""`.
  - `Insights.personal: Part`: the total, plus per week.
  - `Week.personal_usd: f64`

- [ ] **Step 1: Write failing tests:**
  - `builder_runs_are_personal`: a row from a `self_improve` agent has `billing == "personal"`.
  - `insights_keeps_personal_apart`:
    - one work row at $3 and one personal row at $2;
    - → `total` is $3, `by_harness` has $3, `personal.usd` is $2, and the week's `personal_usd` is 2.
- [ ] **Step 2: Run** `cargo test -p drovr-core builder_runs_are_personal insights_keeps_personal`. Expected: FAIL.
- [ ] **Step 3: Implement.** Retro evidence already reads the ticket ledgers, and builders have no ticket, so `evidence` needs no change. Add an assertion to `works_out_the_evidence` that a `self_improve` agent's runs don't appear in it.
- [ ] **Step 4: Run** the same command, then `cargo test -p drovr-core insights spend retro`. Expected: PASS.
- [ ] **Step 5: Commit**: `feat: show personal builder spend apart from work spend`

---

### Task 10: The app: Retros, Settings, Insights

**Files:**
- Modify: `app/src-tauri/src/lib.rs`: the commands `self_improve_status() -> Setup`, `set_personal_key(key: String) -> ()`, and `skills_overview() -> { skills: Vec<{name, description, linked, chars}>, standing: usize, cap: usize }`; register them beside `retros` (line 1045)
- Modify: `app/src/lib/api.ts`: their wrappers and types
- Modify: `app/src/lib/components/Retros.svelte`, `Settings.svelte`, `Insights.svelte`
- Test: `app/src-tauri/src/lib.rs` (command shapes, if the file has tests for others); `cd app && pnpm check`

**Interfaces:**
- Consumes: `self_improve::{setup, MacKeychain}`, `skills::all`, `skills::linked`, `engine::standing_size`, `STANDING_CAP`, and the new `Proposal` statuses.

- [ ] **Step 1: Retros.svelte:**
  - **`skill_link`/`skill_unlink`:** show the skill's description, its size, and `standing after: N / 60,000`.
  - **`drovr_change`:**
    - render the spec as markdown, reusing the renderer Reports or Timeline already use;
    - the status badge shows `building`, `pr_opened` (with the PR as a link) or `failed` (with the reason and an **Approve again** button);
    - **Approve** is disabled with the `missing` lines from `self_improve_status` when setup isn't OK.
  - **Approve all** skips `skill_link`, `skill_unlink` and `drovr_change`, and says how many it skipped.
  - When `standing > 48,000`, show a warning line at the top of Retros.
- [ ] **Step 2: Settings.svelte:**
  - A **Self-improvement** section, following the existing key/value rows, with the seven `self_improve` keys.
  - A password input with **Save key** that calls `set_personal_key` and then shows only "A key is set" or "No key set" (from `self_improve_status`). The value is never read back.
  - A read-only **Skills** list: name, linked/not linked, size, and the standing total against the cap.
- [ ] **Step 3: Insights.svelte:** a "Personal (drovr builds)" line under the totals, shown only when it's above 0.
- [ ] **Step 4: Run** `cd app && pnpm check`. Expected: 0 errors. Then `pnpm build`, `cargo test -p drovr-app`, and `cargo clippy --workspace --all-targets -- -D warnings`. Expected: PASS and no warnings.
- [ ] **Step 5: Run the app** (`cd app && pnpm tauri dev`) and check by hand:
  - a fake retro folder with one proposal of each new kind shows them as described;
  - Settings saves a test key, and `security find-generic-password -s drovr-self-improve` finds it;
  - delete the test item afterwards with `security delete-generic-password -s drovr-self-improve`, after confirming with the user.
- [ ] **Step 6: Commit**: `feat: show skill links, drovr changes and the personal profile in the app`

---

### Task 11: Docs

**Files:**
- Modify: `README.md`:
  - "The retro": the new kinds, self-pushback, scoped and linked skills;
  - a new "Self-improvement" subsection: what the personal profile is, why it's isolated (work login, wrapper, gateway), the billing check, the states, the spend shown apart;
  - the MCP tools table: `report_pr`;
  - the config table: the `self_improve.*` rows, plus the four new retro-changeable keys.
- Modify: `USAGE.md`:
  - "Run a retro": linking a skill, the `drovr_change` workflow;
  - set up self-improvement: the key, the email, the signing key and format, `source_dir`;
  - what to do when a build fails.

- [ ] **Step 1: Write** the sections, following each file's existing voice and layout.
- [ ] **Step 2: Check** that every config key in `SelfImprove` and every new MCP tool appears in README (`grep -c`).
- [ ] **Step 3: Commit**: `docs: document self-improving retros, skill links and the personal builder`
