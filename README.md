<img src="docs/icon.png" alt="" width="96" align="right" />

<br>

# drovr - Multi-Agent Control Plane for Claude Code, OpenCode & Codex

A lightweight macOS desktop control plane (Rust, Tauri + Svelte) for orchestrating, monitoring and sharing context across Claude Code, OpenCode and OpenAI Codex agents. Pull up a Jira ticket, hand it to one agent or to a group led by an orchestrator, and review what they do.

- **One inbox:** agents bring you their decisions, proposed commands and permission requests there.
- **Agents coordinate:** they message each other directly when their work overlaps.
- **Reports:** agents save HTML reports for you to review in `~/.claude/plans/`.
- **Where agents run:** drovr runs them itself, or in [herdr](https://herdr.dev) panes next to your terminal.
- **Which CLI runs them:** Claude Code, OpenCode, or OpenAI's Codex CLI. See [Harnesses](#harnesses-claude-code-opencode-and-codex).
- **A ticket workflow (optional, off by default):** a record and timeline of each ticket's work, a watcher that follows your sprint and its PRs, stages with handoffs you approve, Jira and Confluence updates you review before they're posted, and a retro you start. One switch, `workflow.enabled`; see [The record](#the-record-timeline).

**[USAGE.md](USAGE.md)** covers the commands and everyday workflows: keyboard shortcuts, recipes for each task, and the full CLI reference.

![Reports](docs/reports.png)

## Contents

- [Status](#status)
- [Quick start](#quick-start)
- [Using drovr](#using-drovr)
- [How it works](#how-it-works)
- [Configuration](#configuration)
- [Files and data](#files-and-data)
- [CLI](#cli) (full reference in [USAGE.md](USAGE.md#cli-reference))
- [Building, signing and CI](#building-signing-and-ci)
- [Development](#development)
- [Troubleshooting](#troubleshooting)
- [Security](#security)
- [License](#license)

## Status

drovr is at version 0.21.4. <!-- x-release-please-version -->

**Tested so far:**

- **On a Mac:**
  - The app runs day to day with real agents and groups.
  - **Claude Code agents:** headless runs and live herdr panes, with the coordination tools, the permission prompt and reports.
  - **OpenCode agents** with a real `opencode` (2.x): runs, the permission plugin loading and asking drovr, attaching, and agents in live herdr panes.
  - Jira, Confluence and Slack lookups work through real MCP servers, and saving a Confluence draft with twg works against a real site.
- **Signing:** a signed and notarized build works, both built locally (`pnpm tauri:build:signed`) and from the release workflow on a `v*` tag.
- **CI:** PR CI runs the tests, the type-check and clippy (any warning fails it).
- **On Linux:**
  - **The app:** each view and the Inbox actions were clicked through on a virtual display.
  - **The real Claude Code CLI:** the coordination tools, the permission prompt, and `publish_report`.
  - **A logging stand-in for herdr:** it confirms the exact `herdr` commands, and the parsing was checked against real `herdr agent get` output.
  - **The app in WebKit** (WebKitGTK with `tauri-driver` on a virtual display): the content security policy, the asset protocol's scope, the Inbox keys, the shortcut list and the long-diff view.
  - **The Codex CLI** (0.164.0, not logged in): drovr's `-c` overrides, its MCP server starting under Codex, and resuming a Codex session.
  - **OpenCode's permission plugin** under Node and Bun, with a stand-in for OpenCode's plugin context: it asks `drovr hook permission` before each tool call, and refuses the call when drovr can't answer. drovr needs OpenCode 2.
  - **The ticket workflow in WebKit**, with stand-ins for `claude`, `twg` and `gh`: the record and timeline, the watcher and Pipeline, rules and Jira drafts, stages and handoffs, the retro, and Confluence pages (the diff, the sandboxed preview, a page that changed before you approved it).
- **twg's real output:** `jira workitem query` and `get` (with and without `-o json`) and `confluence content get --detail full`.
- **twg's write commands against a real site:** posting a Jira comment and moving a ticket.

**Not yet checked:**

- Codex agents with a logged-in Codex, doing real work.
- A self-improvement build with a real Claude Code and personal key: the `apiKeySource` the init line reports under `apiKeyHelper` (the check was written against a stand-in), whether `security find-generic-password` (the key helper) is blocked inside the Bash sandbox, the sandbox itself, and saving the key from Settings.
- drovr publishing a build to the real GitHub: pushing over SSH through your agent, and `gh pr create` (tested against a local origin and a stand-in `gh`).

## Quick start

**You need:**

- Xcode Command Line Tools: `xcode-select --install`
- Rust: `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh`
- Node 24+ and pnpm: `brew install node pnpm`
- Claude Code (`claude`), logged in, with your Jira, Confluence and Slack MCP servers set up
- herdr (optional): `brew install herdr`
- For the ticket workflow (optional): Atlassian's [twg](https://atlassian.github.io/twg-cli/) for Jira and Confluence, and the GitHub CLI (`gh`), both logged in
- For Datadog (optional): Datadog's [pup](https://github.com/datadog-labs/pup) CLI, logged in (see [Datadog](#datadog))

**Run it** (or download the signed, notarized `.dmg` from [Releases](https://github.com/izz-linux/drovr/releases)):

```sh
git clone https://github.com/izz-linux/drovr && cd drovr
mkdir -p ~/.config/drovr && cp config.example.toml ~/.config/drovr/config.toml
# edit ~/.config/drovr/config.toml: at least defaults.cwd (where new agents start)
cd app
pnpm install
pnpm tauri dev
```

The first build compiles the Rust side and takes a few minutes. After that, `pnpm tauri dev` starts in seconds.

**Optional:** put the CLI on your PATH, for scripting and for herdr panes. Choose **drovr → Install Command Line Tool…** (or Settings → Command line tool). It links `/usr/local/bin/drovr` to the CLI bundled in the app, so it updates with the app, and may ask for your password. If you build from source instead:

```sh
cargo install --path crates/drovr-cli
```

## Using drovr

### Views

| View | ⌘/Ctrl | What it's for |
| --- | --- | --- |
| Agents | 1 | Each agent's live state and streamed output, with a prompt box and controls |
| Inbox | 2 | Everything waiting on you |
| Reports | 3 | HTML reports in `~/.claude/plans/` |
| Jira | 4 | Find a ticket, read it, hand it off |
| Slack · Confluence | 5 | Search, read, send results to an agent, or ask a free-form question |
| Message bus | 6 | Agents' messages to each other, and each group's shared notes, with a filter |
| Code review | 7 | Changed files and diffs in each repo and worktree an agent worked in |
| PRs | 8 | PRs waiting on your review, from offer to merge (once `[review]` watches a channel or team) |
| Pipeline | 9 | Your sprint, its PRs and and the agents on each ticket (only with `workflow.enabled`) |
| Insights | 0 | What runs cost, day by day, and by harness, model, stage and ticket; and how PRs turned out, by model; and the retros |

Settings is ⌘/Ctrl+, (**drovr → Settings…**): theme, the phone page's sign-in link, and your config file.

A ticket's **Timeline** opens over any view, from an agent's header, a group, or Pipeline.

**Shortcuts** (⌘/Ctrl+/ lists them all in the app; [USAGE.md](USAGE.md#keyboard-shortcuts) has the table):

- **Anywhere:** ⌘/Ctrl+1 … 9 switch views and ⌘/Ctrl+, opens Settings. ⌘/Ctrl+N starts a new agent and ⌘/Ctrl+G a new group. ⌘/Ctrl+F (Edit → Find…) finds text in the selected agent's output, or focuses the filter on the Message bus. ⌃` shows or hides the terminal. Esc closes a dialog.
- **In an agent's prompt box:** Enter sends and Shift+Enter adds a new line.
- **In the Inbox:** ↓↑ or J K move, 1–9 pick an option, A allows or starts, D denies or declines (see [Inbox](#inbox)).
- **In Settings:** ⌘/Ctrl+S saves.

### Agents

Each agent has a state:

| State | Meaning |
| --- | --- |
| working | It's running. |
| blocked | Something of its is waiting in your Inbox. |
| idle | It ended its turn. It wakes up when a message or answer arrives for it. |
| done | It called `report_done`. |
| error | Its last run failed, or couldn't start (its working directory is gone, say): the run's output says why. Prompt it or **Resume** to try again. |
| stopped | You stopped it. |
| interrupted | Its run was killed before finishing (a reboot or crash). **Resume** or **Resume all** continues the same conversation. |

In the agent list, click a group's name to collapse or expand it; a collapsed group still shows how many of its agents are working or blocked. ⊟ collapses every group at once. Your choices are remembered, and filtering shows matching agents even inside collapsed groups. Each agent shows its name and state on the first line, with its stage, context and cost warnings on the line below. Drag the list's right edge to make it wider, or double-click the edge to reset it; the width is remembered.

The Agents view shows each agent's output as it runs: text, tool calls with their results, and the cost of each run. Costs are Claude Code's estimate at API list prices (`total_cost_usd`): what your plan actually charges may differ. Claude Code reports a running total for the whole conversation, so drovr counts only what each run added. OpenCode reports what each step cost, and drovr adds up each run's. The total next to an agent covers its headless runs and its herdr runs; Codex reports tokens rather than a cost. An agent that has cost more than `defaults.cost_warning_usd` ($10 by default) is flagged in yellow in the list and its header.

- **Context:** next to the cost, each agent shows the context its session carries now: `184k · 18%` in the list, `184k / 1M · 18%` in its header (tokens, then the share of its model's window when drovr knows it). It turns yellow at the warning line and red past the limit; hover for the limit and where it comes from. Each run's **finished** line in the output, and each run in the ticket's timeline, shows the context it ended at (`· 184k context (18%)`), so you can watch it grow turn by turn. **Checkpoint & restart** asks the agent for a checkpoint now and continues it fresh from it (`drovr checkpoint <agent>`); **Restart now** shows when a herdr lead or solo agent has written one and waits for you. See [Context budget](#context-budget).
- **Prompt:** type in the box and send. If the agent is busy, your text is queued: it shows above the box, marked **Queued**, until the agent reads it, either when it checks its messages or when its run ends. Each queued message has two buttons:
  - **Send now** stops the current run and starts a new one with that message, plus anything else waiting for the agent before it. The agent is told its last run was cut short.
  - **✕** takes the message back and puts its text in the box to edit.
- **Copy on select:** selecting text in the output copies it. Turn it off with `defaults.copy_on_select = false`.
- **Stop, Resume, Remove:** Stop ends the current run (it shows while the agent is working). Resume continues the same conversation. **✕** removes the agent and its output in drovr once you click it and then **Remove?**, and dismisses anything of its still in the Inbox; its Claude Code session is kept. If drovr made it a worktree, the worktree is removed too when nothing in it is uncommitted, and kept (with a note saying so) when something is. Its `drovr/<name>` branch always stays, and an agent started later under the same name picks up that branch, or the worktree if it's still there. A PR reviewer's worktree and branch are the exception: they're deleted with it, even with uncommitted files (see [Review PRs from Slack and GitHub](#review-prs-from-slack-and-github)).
- **Open in herdr:** opens the agent's session interactively in a new herdr pane. If the agent is already running in a herdr pane, it focuses that pane instead. Without herdr, **Copy attach cmd** copies a `cd … && claude --resume …` command for any terminal.
- **Terminal:** a terminal under the output. See below.

### Terminal

**Terminal** in an agent's header, **View → Toggle Terminal** or ⌃` shows and hides a terminal under the agent's output. Drag its top edge to resize it.

- **Which terminal you get:**
  - A group shares one terminal. It opens in your home folder, like a new iTerm2 window, and stays the same as you click between the lead and its workers.
  - A solo agent has its own terminal. It opens in the repo or worktree the agent worked in most recently, the same one Code review lists first, or else in its working directory.
- **Your shell setup:** it runs your shell (`$SHELL`, or `terminal.shell`) as a login shell, so `.zprofile` and `.zshrc` load and your aliases, functions, prompt and PATH are all there. `TERM` is `xterm-256color` with true color.
- **What it is:** a real terminal (xterm.js on a pseudo-terminal), so `vim`, `htop`, `git add -p` and `claude` work.
- **Keys:** Ctrl keys go to the shell (^C, ^R, ^N…). ⌘ shortcuts still work: ⌘C and ⌘V copy and paste, and ⌘1–⌘9 switch views.
- **Copy on select:** selecting text (a drag, or a double- or triple-click) copies it, like iTerm2. Turn it off with `terminal.copy_on_select = false`.
- **Lifetime:** hiding the panel or switching agents keeps the shell running with its scrollback. Quitting drovr ends the shells. If a shell exits, press Enter in the panel to start a new one.
- **When a command won't stop:** **Stop job** in the panel's bar force-stops whatever is running (the whole pipeline) when ^C doesn't, and keeps the shell. **Restart shell** ends the shell and everything in it and starts a new one, keeping the scrollback above a marker.
- **Inbox commands:** **Run in terminal** on an Inbox command types it into the agent's terminal, after a `cd` into the folder the agent proposed it for. If the terminal is just starting, drovr waits for your shell's prompt first (with zsh and fish, until its line editor is ready), so your startup files never see the command. If no prompt appears within 20 seconds, it tells you instead of typing. You check the command and press Enter. **Mark as run** then sends the agent what the command printed, unless you typed a note.

### Starting agents

**New agent** (⌘/Ctrl+N) opens with your configured defaults filled in: the working directory, the backend (headless or herdr), and a line showing the permission mode and worktree setting from your config.

- **Name:** lowercase letters, digits, `-` and `_`, starting with a letter. What you type is lowercased and spaces become dashes as you type, so macOS capitalizing the first letter doesn't matter. Other characters are flagged rather than guessed at. The CLI does the same.
- **Task:** the agent's first prompt. Type it, or pick a `.md` or `.txt` file under **Prompt from file** to load it into the box, where you can still edit it.
- **Jira ticket:** the ticket the agent's work tracks. Or check **Create a Jira ticket for this**, with optional notes ("a bug, assigned to me, in the current sprint"): the agent first writes a ticket for its task, following `jira.ticket_skill` if set, and creates it. Its create command comes to the Inbox for you to allow like any other. It then calls `set_ticket`, and the new key becomes its ticket (and its group's, when it leads a group without one).
- **Group:** putting the agent in a group means it coordinates with the group's other agents. Its prompt files and reports then come from the group's plans folder.
- **Run with:** Claude Code, OpenCode (when `opencode` is installed), or Codex (when `codex` is installed). See [Harnesses](#harnesses-claude-code-opencode-and-codex).
- **Model:** the model this agent runs on, e.g. `claude-opus-5-5`. Empty uses the default (`defaults.model`, `opencode.model` for OpenCode, or `codex.model` for Codex), shown as the placeholder. OpenCode models are `provider/model`, e.g. `anthropic/claude-sonnet-5-5`. **Effort**, beside it, lists that model's own levels (from models.dev); its first choice, **Default**, says what the config gives and from where. See [Effort](#effort). **New group** with a lead and **Dispatch** have the same box, as **Lead's model** when they start a group: it sets the lead's model. Workers that start without asking run on it too; workers you approve in the Inbox and stage agents get their own defaults, which you can change there.
- **Closing the dialog:** once you've typed a task, Esc or a click outside asks first: do it again within a few seconds to discard the typing. **Cancel** and **✕** close it straight away.

### Starting from an existing Claude Code session

In **New agent**, choose **Existing Claude session**:

1. Pick a recent session from the list, or paste a session ID, the one you'd give `claude --resume <id>`.
2. The working directory is filled in from the session, because `claude --resume` only finds a session from the folder it ran in.
3. Task is optional. Leave it empty and the agent is told it's now running in drovr and continues where it left off.

The agent continues that conversation with drovr's tools added. Turn on **Fork** if the session is still open in a terminal or a herdr pane: the agent then works in a copy (`claude --resume <id> --fork-session`), and the original is left alone. From the CLI, use `drovr sessions` to list sessions and `drovr adopt <session-id> <name> [--fork] [task…]` to start one.

### Groups

A group is a set of agents that coordinate with each other and share a plans folder in `~/.claude/plans/`.

**From plans you already have:**

1. **New group** (⌘/Ctrl+G) lists the subfolders of `~/.claude/plans/`, with how many prompt files each holds.
2. Pick the folder. Its name can have capitals or spaces; the group gets a drovr name from it, e.g. `Pay API` becomes `pay-api`.
3. Leave **Start an orchestrator** off and choose **Create, then add agents**.
4. New agent opens with the group preselected. Pick a prompt file from the folder and start the agent. Its name starts with the group's, e.g. `pay-api-coordinator`.
5. Add the rest of the group's agents with the group's **+ agent** button in the Agents view.

Every agent in the group knows its peers and its plans folder. They message each other directly and publish reports into that same folder. Without an orchestrator, they bring decisions to you through the Inbox.

### Groups with an orchestrator

Check **Start an orchestrator** when you create a group, hand off a Jira ticket as a group, or click a group's **+ lead** button. The group then gets a `<group>-lead` agent that works toward the goal. The lead:

1. Plans the work, then calls `spawn_worker` for each task. Workers are named `<group>-<task>`. There are at most `orchestrator.max_workers` of them, and they start without asking unless you set `orchestrator.auto_spawn = false`. A worker that starts without asking runs on the lead's model, unless the lead picks another. Stage agents run on the model from the handoff you approved (or `stages.models`).
2. Coordinates them. Workers message each other and the lead, and claim files on the group's shared notes board, e.g. `owner:src/api.ts = sre-123-api`.
3. Brings you decisions as options, commands to approve, and reports.
4. Reviews the combined result when every worker has reported done.

When a worker reports done, the lead is woken automatically.

### Inbox

Items are listed oldest first, whatever their kind, so new ones join the end of the queue.

| Item | Your options |
| --- | --- |
| **Decision** | Click an option, or write your own answer |
| **Command** | Edit it, then **Run & return output** (it runs in the agent's directory and the output goes back to the agent), **Run in terminal** (typed into the agent's terminal for you to check and run), **Run in herdr pane**, or **Copy** it. After running it yourself, **Mark as run** tells the agent, with your note or else the terminal's output. Or **Reject** with a reason. A command that pushes or edits a PR also has **View push** (see below). |
| **Permission** | A headless agent wants a tool that isn't auto-allowed: **Allow**, or **Deny** with a reason. A Bash command that pushes or edits a PR also has **View push** |
| **Spawn** | Approve or decline a new worker (only when `auto_spawn = false`), and pick its model: the box shows the lead's pick, or the default it gets if you leave it empty. Approving checks `orchestrator.max_workers` again, in case others started meanwhile. |
| **Finished** | An agent's `report_done` summary, with a link to its code review |
| **Watcher** | With `workflow.enabled`: something changed on a ticket or its PR, and `watch.rules` says to ask you. **Send to &lt;agent&gt;** passes it on with the details, or dismiss it |
| **Release** | With `workflow.enabled`: an agent waits for a release (`wait_for_release`) that isn't out, but a newer one is. **Wait on &lt;tag&gt;** moves the wait to it, **Keep waiting** asks again only for a still newer one, **Clear** drops the wait, or type the tag to wait on instead. See [Releases agents wait for](#releases-agents-wait-for) |
| **Jira draft** | With `workflow.enabled`: a comment or move drovr drafted (when a PR merges) or an agent drafted (`draft_jira_update`). Edit it, then **Post to Jira**, or **Discard**. Nothing is posted until you do |
| **Handoff** | In a group that works in stages: a stage finished. Read the handoff, then **Approve** (with the next stage's model in the box) or **Send back** with notes |
| **Confluence** | An agent wrote a page (`publish_confluence`): the diff against the live draft and the full page. **Save as draft in Confluence** or **Send back** with notes. It never publishes; see [Pages agents write](#pages-agents-write) |

Answering wakes the agent if it's idle.

**Reviewing a push:** a Command or Bash Permission item whose command runs `git push`, `gh pr create` or `gh pr edit` has a **View push** button (**View PR summary** if it only edits a PR). It opens inside the card and shows:

- **This push:** the commits GitHub doesn't have yet and their combined diff, plus what the command would commit first: staged changes, all tracked changes if it uses `git commit -a` or has no `git add`, and the files it adds. New files over 1 MiB aren't shown, and longer ones stop at 2000 lines with a note.
- **Whole branch:** the branch against its base (`--base` from the command, else the default branch), with this push's added lines highlighted, and earlier additions and all removed lines dimmed. It's hidden on a new branch, and a note says so if the diff can't be read, as in a partial clone missing older file versions.
- **PR summary:** the `--body-file` or `--body` text, rendered. A file the command writes itself can't be shown, since it would be the old text. A `gh pr create --repo …` that isn't paired with a `git push` pushes nothing, so it shows only this.
- **How it's read:** drovr only parses the command and compares local refs; it never runs the command and never fetches. A push to a URL is matched to the remote with that URL, and the card says so if none matches. It doesn't run hooks, signature checks or submodule commands from the repo's config. For a Permission item, unless the command gives a full path, the agent's working folder is assumed and the card says so. The card warns if the command changes the branch before pushing, and if GitHub has moved since the last fetch. **Refresh** recomputes an open preview. Run, Allow and the other buttons work with it open or closed, but the `A` key doesn't allow a Permission item while its preview is open.

- **Keyboard:** ↓↑ (or J K) move between items, 1–9 pick a decision's option (or a Watcher item's **Send to**), A allows a permission or starts a worker, and D denies or declines one, with the reason typed in its box. Keys don't fire while you're typing in a box.
- **Notifications:** when something new lands in the Inbox while you're in another app, drovr sends a macOS notification (turn it off with `notifications.enabled = false`). The Dock icon's badge shows how many items are waiting.

### Reports

Reports are everything you need to look at and review, saved as HTML in `~/.claude/plans/` (change with `reports.dir`). Links in reports, agent output and the Inbox open in your default browser, never inside drovr.

- **Where agents save:** agents publish with the `publish_report` tool. A group's reports go in `~/.claude/plans/<group>/`, so all the plans and designs for one piece of work stay together. A solo agent's go in the root folder. Agents are asked to give reports light and dark colors with `prefers-color-scheme`, so a report follows your macOS appearance rather than the theme chosen in drovr.
- **Revisions replace:** when any agent publishes a title that's already in that folder, the new version replaces the newest copy's file and shows as unread again, and any older copies of it are deleted. Titles match ignoring case and punctuation, on the title they were published under or the page's `<title>`. Files you put in the folder yourself are never replaced. An agent keeps the earlier version (`keep_versions`) only when you ask it to; those copies fold under the newest one as **earlier versions**.
- **Order:** newest first, in each folder and across folders.
- **What the view lists:** every `.html` file in the folder and its subfolders, including ones you or other tools put there. They're grouped by folder, newest first.
- **Folders:** click a folder to collapse or expand it; drovr remembers which are collapsed. When Reports opens an unread report in a collapsed folder, the folder opens to show it, without changing what's remembered.
- **Unread:** a report an agent published shows a dot until you open it, and the sidebar shows an unread count, which leaves out reports whose files are gone. Opening Reports while there's an unread report opens the newest one. **Mark all read** clears them.
- **On each report:** preview it, **Open in browser**, **Show folder** (in Finder), or send feedback to any agent.
- **Previews run as the page would in a browser:** its scripts, theme and saved settings (`localStorage`) work, and its own images and stylesheets load from next to it. It can load files only from the plans folder and the repos you've opened in Code review. The same goes for HTML previews in Code review. See [Security](#security).

Markdown files in the folder are ignored.

### Sharing a report as a claude.ai artifact

Claude Code publishes pages to claude.ai with its artifact tools (`Artifact`, `ArtifactComments` and `ArtifactData`), which only interactive sessions have. Headless agents run `claude -p`, which doesn't have them, so a headless agent can't publish an artifact and may tell you the tool or skill is missing. drovr doesn't block these tools: the same thing happens with `claude -p` outside drovr.

To publish a report, or any local HTML file, as a claude.ai artifact:

1. **Use an interactive session:**
   - **New agent or group:** set **Run in** to **herdr pane**, so it runs interactively in herdr.
   - **Headless agent:** if it's working, stop it, then click **Open in herdr**. That reopens the same conversation interactively, in a new herdr pane. Without herdr, run `drovr attach <agent>` and paste the command it prints into any terminal.
2. **Ask for it:** give the agent the file's path, such as `~/.claude/plans/<group>/<report>.html`, and ask it to publish the file as a claude.ai artifact.

### The record (timeline)

drovr keeps a record of everything that happens on a ticket, so you can look back at how the work went and, later, run a retro on it.

**It's off by default, as one switch:** `workflow.enabled = true` (in `[workflow]`) turns on the whole ticket workflow together: the record and timeline, agents' `record_decision` and `draft_jira_update` tools, the watcher and Pipeline (⌘9), stages in groups created from then on, and the retro. Set it back to `false` and drovr works as before: nothing more is recorded on tickets or polled (what runs cost still is; see [The spend log](#the-spend-log)), agents get the old tools from their next run, and the timeline buttons and Pipeline go away. Records already written stay on disk. The switch takes effect when you save it in Settings; agents pick it up on their next run.

The record is plain files: `ledger.jsonl` in the ticket's own folder, one JSON event per line, only ever appended to. The folder is in the group's plans folder (`~/.claude/plans/<group>/<TICKET>/`), or in the plans folder itself for a solo agent's ticket (`~/.claude/plans/<TICKET>/`). You can read the file in any editor, keep it in git, or hand it to an agent.

- **Which agents:** an agent's events go to its own tickets (its **Ticket** field, e.g. `SRE-3230, SRE-3253`), or to its group's ticket when it has none. An agent with no ticket has no record. Once a ticket's agents and group are gone, retros and what the watcher sees still go to its existing record (the one written to last).
- **What's recorded:**
  - **Agents:** agents starting and being removed.
  - **Runs:** each run's start (its prompt, the configured model, a new or resumed session) and its end (how it ended, cost, duration, turns, tokens in and out and from the cache, the models it used, and what each cost when the CLI says).
  - **The Inbox:** each item as it's asked (questions, commands, permissions, worker requests, done reports) and how it was resolved (answered, declined or dismissed, and how long it waited).
  - **Agent decisions:** what agents decided themselves, with `record_decision`.
  - **Messages:** messages between agents and from you.
  - **Your actions:** your prompts, stops, resumes, **Send now** and messages you took back.
  - **What agents report:** status lines, notes and published reports.
  - **Wakes:** wakes and paused wakes.
  - **Jira and PRs:** what the watcher sees (status, assignee and comment changes, PRs linked, CI, reviews, conflicts, merges), moves on dispatch, and a ticket an agent took with `set_ticket`.
  - **Stages:** handoffs, approvals and send-backs, checkpoints and fresh sessions.
  - **Retros:** retros started, proposals, and what you decided.
- **Secrets stay out:** anything that looks like a credential (GitHub, GitLab and Slack tokens, Anthropic and AWS keys, bearer tokens) is replaced with `[redacted]` before it's written.
- **Timeline:** **Timeline** in an agent's header, or **timeline** on a group, shows the record. It has a day-by-day list you can filter (runs, decisions and the Inbox, messages and prompts, status and reports, agents and wakes, Jira and PRs, stages, retro) with totals at the top: runs and cost, questions asked and declined, decisions, wakes. Click an event to see all of it. **Show folder** opens the ticket's folder in Finder, and **Start retro** starts a retro on the ticket.
- **Nothing else changes:** writing the record never stops the work. If a write fails, drovr logs it and carries on.

### The spend log

drovr records what each run cost, in its database (`drovr.db` in its state folder, `~/.local/share/drovr`), **whether or not `workflow.enabled` is on**. A row per run and model holds the time, the agent with its role, group, tickets and stage, the harness, the model, the cost, the token counts, how long it took and how it ended. It never holds a prompt, a message or a task, and it stays on your Mac.

- **Costs are what the CLI reports.** When it reports none (Codex, or a run that was killed), the cost is unknown, not zero.
- **Models go by one name,** however the run was started (`opus`, or a gateway's path in OpenCode); the name it was started with is kept too.
- **Earlier runs** are added once, from the tickets' records, the first time the app runs with the log. Records don't say whether a zero cost was reported, so those count as unknown.

### Effort

Each agent can run at a chosen effort: how hard its model thinks. You pick it from the model's own levels when you start the agent (**Effort** in New agent, New group, Dispatch, and beside the model when you approve a worker in the Inbox), or set it in the config. The most specific setting wins:

1. The agent's own pick, or its stage's (`stages.efforts.<stage>`), or its job's (`retro.effort`, `self_improve.effort`).
2. Its model's, from `[effort]` by prefix of the model id.
3. Its CLI's: `defaults.effort` (Claude Code), `opencode.effort`, `codex.effort`.
4. None: the CLI's own default, as before.

How each CLI takes it: Claude Code `--effort <level>`; Codex `-c model_reasoning_effort=<level>`; OpenCode as the model's variant, `-m provider/model#<level>` (in herdr, the same value as the `model` in the pane's `opencode.json`). An OpenCode agent with no model set in drovr has nothing to attach a variant to, so its effort is skipped, and its header says so. A model you write with its variant already (`…/gpt-6.2-sol#high`) is left as it is, and counts as the same model for context and Insights.

The levels come from [models.dev](https://models.dev)'s `reasoning_options`, in the same daily download as the context windows (`models.json`). A model that doesn't reason shows no Effort choice; one the catalogue doesn't know, or that reasons without listing levels, takes Claude Code's levels for Claude agents and a typed level otherwise. A model you write with its own variant (`#low`) runs at that one, and the header says so; a self-improvement builder runs only at `self_improve.effort`. drovr doesn't check levels when it passes them: a CLI that rejects one says so in the agent's output. Saving the config in **Settings** warns about levels a model doesn't have. The agent's header shows the effort it runs at (`effort high`).

### Context budget

Every step of a turn sends the agent's whole session to the model again, so an agent carrying 400k tokens of context pays for about 400k tokens on each tool call. drovr keeps each agent under a budget and has it continue in a fresh session before it gets there.

- **The budget** is `context.limit_percent` (60) of the model's context window or `context.limit_tokens` (150,000), whichever is lower; `0` turns either off. The window comes from the CLI when it reports one (Claude Code's status line and each run's result), then from your `context.windows`, then from [models.dev](https://models.dev), the public model catalogue OpenCode itself uses. The app downloads that catalogue once a day (a plain download that sends nothing about you or your agents), keeps each model's context window and effort levels in `models.json` in its data folder, and keeps using the last copy when it's offline. Models are found by their full id, such as `cloudflare-ai-gateway/openai/gpt-6.2-sol`, or by bare name; an OpenCode `#variant` on the end (its effort, `…/gpt-6.2-sol#high`) is ignored, here and in Insights. A model with no known window uses only `context.limit_tokens`.
- **Per stage:** a ticket stage can have its own `limit_percent`, `limit_tokens` and `warn_at_percent_of_limit` under `[context.stages.<stage>]`. What it leaves out comes from `[context]`, and agents with no stage (most workers and builders, leads, solo agents) use `[context]`. Setting both limits to `0` means agents in that stage are never warned or asked to checkpoint, and aren't told about a budget. Their context still shows, and **Checkpoint & restart** still works.
- **Agents know it.** Each agent's instructions give its limit and where it'll be warned, and ask it to checkpoint at a natural boundary (after a commit, a review round, a finished subtask) once it's past about half.
- **Warned mid-turn (Claude Code).** After every tool call, a `PostToolUse` hook (`drovr hook context`) reads the session's context. Past `context.warn_at_percent_of_limit` (80%) of the limit, the agent is told once to finish its step and checkpoint; past the limit, it's told on every step to checkpoint now. The hook never blocks a tool call: it gives up after 2 seconds (a locked database, say), and anything wrong goes to its stderr. It goes quiet once the agent has written its checkpoint. A `--settings` in `claude.extra_args`, or `disableAllHooks` in your Claude Code settings, can switch it off; self-improvement builders don't get it. OpenCode and Codex have no such hook in drovr: OpenCode agents are checked only when a run ends, and Codex agents aren't checked (below).
- **Checked when a run ends (Claude Code and OpenCode).** An agent past its limit is asked for a checkpoint, then continues in a fresh session from it. Codex agents aren't checked: `codex exec --json` doesn't report how much context the session holds (its token counts add up every request in the thread, which says nothing about the context), so their context doesn't show and they're never asked to checkpoint for it. **Checkpoint & restart** still works. A session that starts over the warning line (a huge prompt or checkpoint) shows **started high** in the agent list and is asked again only once it has grown another quarter of its limit, so it can't loop.
- **herdr leads and solo agents wait for you.** Their pane may be the one you're typing in, so after they checkpoint they show **Restart now** (or `drovr restart <agent>`) instead of restarting on their own. herdr workers and every headless agent restart straight away.
- **When the CLI compacts on its own,** for example because the limit is set close to the window, a sharp drop in context shows as **Compacted by the CLI** in the ticket's timeline (agents on a ticket, with `workflow.enabled`). `context.limit_percent` can be at most 90, so drovr acts first.

### Insights

**Insights** (⌘0) adds up the spend log, whether or not the workflow is on:

- **Totals:** what you spent, an average full week and day (weekends too), and an average retro (its agent's runs). Set `weekly_target_usd` under `[insights]` to show a target beside the week.
- **Spend by day:** stacked by harness, for the last 2, 4, 8, 12 or 26 weeks, which start on Mondays. A ◆ marks each day a retro was started. **Show table** gives the same numbers as a table.
- **By harness, model, stage and ticket:** each adds up to the total. A model run through OpenCode is marked `(OC)`, apart from the same model in Claude Code. A run on several tickets is split evenly between them.

Runs whose CLI reported no cost are counted separately, and the totals leave them out. Builder runs on your personal key (see [Self-improvement](#self-improvement)) show on their own line, **Personal (drovr builds)**, and every other figure leaves them out. A retro with no cost in the spend log, such as one from before the log, isn't in the average retro.

With the workflow on, the watcher also keeps what became of each PR it follows (`watch.github_repos`): when it was ready, merged or closed, pushes and failed CI once it was ready, how many of its heads others reviewed, and its size. The Overview shows the cost per merged PR (everything spent, divided by the PRs merged), the share reworked, and the median time from ready to merged.

**Models** compares what merged PRs cost by the model that built them, rework included:

- **Rework:** a PR took rework if, once it was ready for review, it was pushed to again, its CI failed or changes were requested, or if you sent its build handoff back while it was open. The builder's and its reviewer's runs that start after it was ready (or sent back) are the rework, and count against the model that built it, whichever model ran them.
- **Like with like:** PRs are grouped by size (added and deleted lines: up to 100, up to 500, over 500), by model, and by whether the builder had a reviewer. A group with fewer than 10 PRs says it's too small to compare.
- **Who built it:** the agent whose `drovr/<agent>` branch it is, else the one build agent with a worktree of that repo on the PR's branch, else its tickets' only build agent. It's never guessed. A builder's runs are shared evenly by its PRs that are still open, so costs of PRs built together are estimates.
- **Left out, and counted:** PRs not seen from the start (first seen over an hour after they were opened, or already merged), with no one certain builder, with no runs logged, or built by several models, a router or an alias whose version isn't known.

Earlier PRs are added once, from the tickets' records. Those don't say how big a PR was or how often it was reviewed.

### Stages

Part of the ticket workflow (`workflow.enabled`). A ticket goes through stages, each its own agent: by default **triage → research → blueprint → build → close** (`stages.order`). You approve every handoff between them.

- **Only groups made with the workflow on:** a group created while `workflow.enabled` is on is marked for stages ("in stages" under its ticket in the agent list), and only its lead and agents get the stage process and the `handoff` and `checkpoint` tools. Groups from before, or made with it off, keep working as they did, so turning the workflow on doesn't change a long-running group mid-task; they still get the record, the timeline and the watcher. Turning it off stops stages in every group.
- **A group and a lead per ticket:** with the workflow on, **Dispatch…** defaults to **New group + orchestrator**. The lead spawns each stage's agent (`spawn_worker` with a `stage`), named after the stage, and the build stage can be several agents in parallel. Each stage agent runs on its stage's model, `stages.models.<stage>`, or the default when that isn't set.
- **What each stage does:**
  - triage: scopes the ticket.
  - research: finds what the design needs.
  - blueprint: designs it, asking you the decisions that are yours.
  - build: implements it and keeps its PR green; the watcher wakes it with CI failures and reviews.
  - close: wraps up and drafts the Jira update.
- **Handoffs:** a stage ends with `handoff`. drovr writes it to `handoffs/NN-<stage>.md` in the ticket's folder (summary, outputs, decisions, open questions, and what the next stage starts from) and puts it in the Inbox. Your options:
  - **Approve:** the stage's agent stops, and the lead is told to start the next stage from that file. Change the model in the box first to run the next stage on another one.
  - **Send back** with notes: the agent gets them and hands off again. This counts as rework in the record.
  - **The last stage:** approving it removes the stopped stage agents (`stages.tidy_on_close`). Their sessions and the record stay.
- **Checkpoints:** every agent (leads, workers, reviewers, solo agents) has a context budget: `context.limit_percent` of its model's window or `context.limit_tokens`, whichever is lower (see [Context budget](#context-budget)). The build stage also checkpoints once its session has cost `stages.build_checkpoint_usd` ($15). Past the limit, drovr checks at the end of a run:
  1. It asks the agent for a checkpoint: done, left, branch/PR/test state, decisions, and what's in flight. A ticket's agents write `checkpoints/<stage>-NN.md` in the ticket's folder; others write `<group>/checkpoints/<agent>-NN.md` in the plans folder.
  2. It continues the agent in a fresh session that starts from that checkpoint (and, on a ticket, the handoffs, the decisions so far and the PR's status).

  A long run doesn't carry its whole history, and you're not paying to re-read it.
- **Reviews alongside the build:** with `stages.review` on, drovr starts a reviewer with every build agent, `<builder>-review`. It isn't a stage in `stages.order`: it runs at the same time as its builder, in the builder's folder, on `stages.models.review`, with the same harness, and doesn't count toward `orchestrator.max_workers`.
  - The builder sends it each piece that works. The reviewer reviews it, following `stages.review_skill` when that's set, and replies with findings and proposed diffs. The builder applies them or says why not, and gets a final review of the whole change before it hands off.
  - The reviewer can't change files. Claude Code runs it with `--disallowedTools Edit,Write,MultiEdit,NotebookEdit`. OpenCode gets a `deny` rule for edits in the agent's config, which holds in herdr panes too, and drovr's plugin refuses edits. Codex runs it in the `read-only` sandbox. On Claude Code and OpenCode the shell can still write files: the reviewer is told not to.
  - It never hands off. It stops when its builder does: its handoff approved, you or the lead stopping it, or its removal.
- **In the app:** stage agents show their stage in the agent list and Pipeline, and the timeline has a **Stages** filter.

### The retro

Part of the ticket workflow (`workflow.enabled`), and it runs only when you start one: **Start retro** in a ticket's timeline, or **Retro…** under **Retros** in Insights (⌘0) to pick several tickets. The picker has four lists: **Not covered** (no retro has read them), **New work** (agents, PRs or reviews moved since the last retro; Jira changes and cleanup don't count), **Covered**, and **Hidden**. The first two start out picked, and a retro on a ticket with new work starts from where the last one stopped. **Hide** takes a ticket out of its list, and **Show** puts it back. With `retro.hide_decided`, a covered ticket is hidden once you've decided every proposal of its retros. A hidden ticket comes back when there's new work on it, and its record is kept. Add a note if there's something to look at in particular.

1. **The numbers:** drovr works them out from the tickets' records itself and saves them as `evidence.json` in the retro's folder (`~/.claude/plans/retros/<when>/`). They cover runs, cost and tokens by stage, harness and model (a model has one name however it was started: `opus`, `claude-opus-5-5` or a gateway's `…/anthropic/claude-opus-5.5`), rework (handoffs sent back, CI failures, changes requested), dismissals (Inbox items declined or dismissed), misses (PRs closed unmerged), overrides (a stage's model changed at a handoff), wakes, checkpoints, how long the Inbox waited on you, and your stops and **Send now**s.
2. **The retro agent** (on `retro.model`) reads the records, the handoffs and those numbers. It gets your current stages, models, limits, rules and skills, and the last 50 proposals from earlier retros with what you decided, so it doesn't bring back one you dismissed without new evidence. It submits proposals, each with its evidence:
   - **model:** a stage's model (`stages.models.<stage>`): cheaper where rework stays low, stronger where rework costs more than it saves.
   - **threshold:** the build checkpoint limits.
   - **wake_rule:** a `watch.rules` entry.
   - **process:** a setting such as `stages.order`, or a change described for you to make.
   - **skill_edit / new_skill:** a whole `SKILL.md`.
   - **skill_link / skill_unlink:** load a skill in full for every agent, or stop loading it (see [Linked and scoped skills](#linked-and-scoped-skills)).
   - **drovr_change:** a change to drovr's own code: a Conventional Commit title and a spec. Approving it starts a builder that opens a PR (see [Self-improvement](#self-improvement)). Only offered when `self_improve.source_dir` is set.

   It also publishes a short report to Reports.
3. **You decide:** proposals appear under **Retros** in Insights. **Approve** one at a time, or **Approve all**, or **Dismiss**. **Approve all** skips `skill_link`, `skill_unlink` and `drovr_change`, which you approve one at a time. Approving applies it:
   - **Config changes:** written to your `config.toml` with its comments and layout kept. The file before the change is saved beside it as `config.toml.before-retro`. drovr only changes these keys: `stages.models.<stage>`, `stages.order`, `context.limit_tokens`, `stages.build_checkpoint_usd`, `stages.tidy_on_close`, `watch.rules.<rule>`, `watch.merged_transition`, `retro.model`, `watch.jira_poll_secs`, `watch.pr_poll_secs`, `agent_queries.model` and `reports.archive_after_days`. Anything else, such as `defaults.instructions` or `permissions.auto_allow`, is yours to change.
   - **Skills:** written to `retro.skills_dir/<name>/SKILL.md` (`~/.claude/skills`), with the one it replaces kept beside it.
   - **Links:** written under `## Always load` in the standing file, with the file before the change kept beside it.
   - **The record:** every approval and dismissal goes into the tickets' records and the retro's `decisions.jsonl`. Every later retro is told about them, whichever tickets it's on.

   Once its agent has finished and you've decided every proposal, a retro folds away under **N finished retros** at the bottom of **Retros**, one line each with what you approved and dismissed; click one to see it again. Tickets aren't removed once they've had a retro. You can run another on them later, and it sees the earlier one in their records.

**The retro pushes back on itself.** A `process` proposal with an empty `change` is "a change you make yourself". Before it submits one, the retro has to say in `why` what it checked (config keys, `watch.rules`, skills, drovr's MCP tools) and why none of them does it. `submit_proposals` refuses one whose `why` is too short to say that. When a code change would do it, the retro proposes a `drovr_change` instead.

**drovr's source, read-only.** With `self_improve.source_dir` set, the retro is told where your drovr checkout is and may read it, to see which config keys, rules, MCP tools and prompts exist:

- **Claude Code:** the folder is passed with `--add-dir`, and Edit and Write there are denied.
- **OpenCode:** a `deny` rule for edits there.
- **Codex:** its sandbox reads the whole disk, so the folder is readable and never a writable root. A retro with the folder set never runs in `danger-full-access`; it's moved to `workspace-write`.

These rules don't stop every write. The retro's Bash commands still go through the permission prompt, so one that writes there comes to your Inbox, unless `permissions.auto_allow` covers it. On Codex, the folder is writable if it's inside the retro's folder, or if `codex.extra_args` adds it as a writable root.

#### Linked and scoped skills

The standing skill in `defaults.instructions` reaches every agent, so it fills up with lessons that only fit one kind of work. The retro is told to keep standing rules for what applies to every agent on every task, and to put the rest in **scoped skills**, named after a technology or kind of work (`terraform-plans`, `helm-upgrades`, `pr-review`). It can propose moving a narrow rule out of the standing skill: a `skill_edit` of the standing skill and a `new_skill` (or `skill_edit`) of the scoped one, each naming the other in its `why`.

- **Linked skills** load in full for every agent. A file in `defaults.instructions` lists them under a `## Always load` heading, one `- <name>` per line, and each resolves to `retro.skills_dir/<name>/SKILL.md`. drovr adds each as its own `### <name>` section after the file that links it. Links go one level deep: a linked skill's own `## Always load` is ignored, and a skill already included is skipped. A missing skill is reported to the agent, which tells you.
- **Only you add a link.** The retro proposes one with `skill_link` and says in its evidence how many of the tickets it was relevant to. A `new_skill` can't have an `## Always load` section, and a `skill_edit` can't change the standing file's, so only `skill_link` and `skill_unlink` change links.
- **The cap:** standing instructions and the skills they link share one 60,000-character cap. Past 80% of it, **Retros** shows a warning with the total, and the retro is told the budget is tight. A `skill_link` or `skill_unlink` proposal shows the skill's description, its size, and the total once it's approved.
- **Other skills** are listed, not loaded. Every agent's prompt gets a `## Skills` index with one line for each skill in `retro.skills_dir` that nothing links (`- <name>: <description> (<path>)`), and is told to read a skill's file before working in its area. The index stops at about 4,000 characters, with a line saying how many more there are. It works on every harness, since the agent just reads a file.
- **In Settings:** **Self-improvement** lists every skill, linked or not, with its size and the standing total against the cap.

### Self-improvement

When the retro finds something only a code change to drovr would fix, it proposes a `drovr_change`. Approving one starts a **builder**, a Claude Code agent that makes the change in its own clone of drovr and commits it; drovr then signs it, pushes it and opens the PR. It's billed to your **personal** Anthropic API key, and it commits as your personal identity. It never uses your work login, your work settings or a gateway. Set it up under `[self_improve]`, and save the key in Settings → **Self-improvement** (see [USAGE.md](USAGE.md#set-up-self-improvement)). Until everything is set up, **Approve** on a `drovr_change` is disabled and lists what's missing.

**The key** is kept in the macOS Keychain (service `drovr-self-improve`, account `drovr`). Settings saves it and only ever says whether one is set. The builder's Claude Code gets it through its `apiKeyHelper` setting, which reads the Keychain item, so the key is never in the builder's environment or any process it starts.

**Why it's kept apart:** on a work Mac, Claude Code is signed in to your work account, and your settings may route it through a gateway. The builder starts from a blank Claude Code setup:

- **Its own folder:** a repository of its own under drovr's data folder, `self-improve/worktrees/<branch>`, with its `.git` inside. drovr runs `git fetch origin main` in your checkout, fetches that `origin/main` into the new folder (no hardlinks, and none of your other branches) and checks it out on a new `feat/<slug>` or `fix/<slug>` branch (from the title's type). The folder has **no remote**. Its git config has your `user.name`, `self_improve.git_email` and `commit.gpgsign = false`: the builder's commits stay unsigned until drovr signs them.
- **drovr's publish clone:** `self-improve/publish` in drovr's data folder, a normal clone of your checkout's `origin` URL, made on first use. drovr signs and pushes from there, as you, with your SSH agent and `gh`; the builder can't reach it. Before a builder starts, drovr checks there that your key can sign.
- **Its own Claude Code config:** `CLAUDE_CONFIG_DIR` is `<claude_config_dir>/<builder name>`, with no login in it. Its `settings.json` is yours from `<claude_config_dir>/settings.json`, if you keep one there, with drovr's on top. It runs the plain `claude` on `PATH` with `--setting-sources user` and `--strict-mcp-config`: not `claude.command` or `claude.extra_args`, no shared memory, no standing instructions or skills index, no project settings and no MCP servers but drovr's. The repo's `CLAUDE.md` still applies.
- **Its own environment:** it starts empty, with only `PATH`, `HOME`, `USER`, `LOGNAME`, `SHELL`, `TMPDIR`, `LANG`, `LC_ALL`, `LC_CTYPE` and `TERM` passed on, `DROVR_CONFIG` and `XDG_CONFIG_HOME` when they're set (so its MCP server and hooks read the config the app does), and drovr's `DROVR_HOME` and `DROVR_AGENT`. Your tokens, cloud credentials, SSH agent and `ANTHROPIC_*` variables don't reach it. Only its drovr MCP server, which publishes the build, gets `SSH_AUTH_SOCK`.
- **What it reads:** `Read` deny rules (which also cover Grep and Glob) shut off everything under your home folder and drovr's data folder, except its worktree and its caches.
- **Its commands:** Claude Code's Bash sandbox is on, with no unsandboxed fallback. Commands write only to the worktree and the builder's own caches, `self-improve/cache/<name>/{cargo,target,pnpm}` in drovr's data folder (through `CARGO_HOME`, `CARGO_TARGET_DIR` and `npm_config_store_dir`), and reach only crates.io and npm. Besides what the `Read` rules leave, they read only `~/.gitconfig`, `~/.config/git`, `~/.cargo/bin`, `~/.rustup` and each folder on `PATH` under your home, exactly (a `bin` from nvm, mise or asdf brings its whole toolchain version), and never a folder that holds or is inside drovr's data folder or `claude_config_dir`. Not GitHub, `gh`'s config, SSH files or the signing key. The builder's file tools can't write `.git`, `.claude` or `.mcp.json` in its folder, so it can't give itself permissions, hooks or MCP servers; git itself writes `.git` when the builder runs `git add` or `git commit`.
- **What runs without asking:** reading and editing inside the worktree, and Bash commands there that fit a fixed list (`cargo build`, `test`, `check`, `clippy`, `fmt` and `run`; `pnpm install` with `--frozen-lockfile` or `--offline`, and `pnpm check`, `build`, `test` and `cli`; plain file commands such as `ls`, `cat`, `cp` and `rm`; `git` `status`, `diff`, `log`, `add`, `commit` and a few more). `git push`, `git fetch` and `gh` aren't on it. Everything else comes to your Inbox, whatever `permissions.auto_allow` and `defaults.permission_mode` say. `rg` and `find` aren't on the list: the builder uses Claude Code's Grep and Glob.
- **Its tools:** only `ask_human`, `set_status`, `report_ready` and `report_done` from drovr, plus `approve` as its permission prompt.
- **Its messages:** only you and drovr can message it. Other agents can't message or wake it, and it isn't part of `@group` or a broadcast.
- **Its budget and model:** `--max-budget-usd` from `self_improve.max_budget_usd` ($10) for each run, and `self_improve.model`, or Claude Code's default.

**The billing check.** Every builder run starts a `drovr hook guard` beside it. The guard reads the run's first `system`/`init` line and stops the run unless its `apiKeySource` is `user`, `project`, `org`, `temporary` or `apiKeyHelper`: an API key. A missing value, `oauth` (a subscription login) or no init line within 30 seconds stops it too, and the build fails with "not billing to the personal key" and the reason. The check bounds what a wrong setup can spend; it doesn't prevent it, since the first request may already have gone out when it stops the run.

**States.** A `drovr_change` goes **pending → approved → building**, then **pr_opened** or **failed**:

- **building:** once the builder has started. It shows in the app like any other agent, named `self-<slug>`.
- **pr_opened:** once drovr has opened its PR. The builder commits its work and calls `report_ready` with the PR's title and description. drovr, outside the sandbox:
  1. checks the proposal is **building** and the title is a Conventional Commit;
  2. copies the builder's `.git` into `self-improve/snapshots/` in drovr's data folder without following anything: `.git` must be a real folder, and a symlink, a file with another hard link, or anything but plain files and folders anywhere in it refuses the build. Every file and folder is opened relative to its parent's handle with `O_NOFOLLOW` and copied from that handle, so a symlink swapped in while drovr copies is refused too. The copy stops at 512 MiB or 200,000 entries. The copy loses its alternates (and anything else that points outside it) and gets a plain config of drovr's, so only the builder's own objects can be read. In its publish clone drovr runs `git fetch origin main` and fetches the builder's branch from that copy, with `transfer.fsckObjects` on and `core.fsmonitor` and `core.hooksPath` off, then deletes the copy. A commit that needs objects from elsewhere can't be fetched, and the build stays **building**;
  3. checks the branch starts from the `origin/main` the builder started on, and that its commits since then are at least one, none a merge, and each a single-line message with no body or trailers;
  4. drops any `Co-Authored-By:` trailer and "Generated with Claude Code" line from the description;
  5. writes every commit again with `git commit-tree -S`: the same tree and message, authored and committed as your `user.name` and `self_improve.git_email` whoever the builder's commit claimed to be, and signed with `self_improve.signing_key`. It's plumbing only: the publish clone never checks anything out, so no filter, attribute or `.lfsconfig` in the builder's work runs. Then it pushes the branch with `git push origin <branch>` and runs `gh pr create --head <branch> --base main`;
  6. accepts only `https://github.com/<owner>/<repo>/pull/<n>` on your checkout's `origin` repo.

  If a step fails, the builder gets the error and the build stays **building**, so it can fix its commits and call `report_ready` again. If `gh` fails or prints no PR on your repo, drovr asks `gh pr list --head <branch>` whether it opened one anyway and records it if so (only a PR whose head is on your repo's owner, not a fork's branch of the same name); otherwise it deletes the branch it pushed (only while it's still the commit drovr pushed). drovr remembers what it pushed, so a retry replaces only that (`--force-with-lease`) and never a branch someone else pushed. **Retros** shows the PR link.
- **failed,** with the reason: the billing check, a run that errors or runs out of budget, `report_done` before drovr opened a PR, or you stopping or removing the builder before drovr opens its PR. **Approve again** starts a new builder on a new branch.

A proposal is approved once at a time: while one approval is starting a builder, another fails with "already being approved" and names the lock, `<retro>/.deciding-<id>.lock`, and **Retros** turns its buttons off until the first is back. drovr holds the lock with `flock`, which the system lets go of when its process ends: a lock file left by a drovr that quit mid-approval is simply taken by the next approval.

Each change of state is a line in the retro's `decisions.jsonl` and in its tickets' records. The builder's folder is kept when a build ends, for you to look at; its caches are removed.

**Spend:** builder runs are tagged personal in the spend log. Insights shows them on their own line, **Personal (drovr builds)**, and leaves them out of every other figure. Builders have no ticket, so retros don't count their runs either.

**Limits.** These are accepted risks:

- **Code the builder writes runs.** `build.rs`, tests and `package.json` scripts run through cargo and pnpm. The sandbox confines them, but they can write `$TMPDIR` and reach the allowed domains.
- **Any process running as you can read the personal key** from the Keychain without a prompt: drovr saves it with no access list.
- **The budget is per run.** Each run, including each time the builder is woken (by an answer or your message), gets a fresh `self_improve.max_budget_usd`.
- **Enterprise managed settings** (`/Library/Application Support/ClaudeCode/managed-settings.json`) still apply to the builder, and nothing can turn them off.
- **You review every PR before merging it.** Nothing merges or releases on its own; release-please and the signed release flow stay the only way to ship.

### Quick wins

Small problems an agent notices outside its own task (a bug, a flaky test, a missing check) are quick wins. Instead of fixing them in the PR it's working on, the agent calls `suggest_quick_win` and carries on. It needs `workflow.enabled` and `quick_wins.enabled`, and retro agents and self-improvement builders never get it.

Each win is a folder under `quick-wins/` in drovr's data folder, with `win.json` and a `handoff.md` of what the finder found. A win reported again (same key, or at least half the files in common, in the same repo) is merged: the finder is added and its notes are appended to `handoff.md`. Each new win posts a **Quick win** item to the Inbox, owned by `quick-wins` so removing the finder doesn't dismiss it; a merge updates that item in place. The options are **Ticket + solo agent**, **Ticket + group with lead**, **Solo agent, no ticket** and **Dismiss**, and a large win starts on the one `quick_wins.large_default` names. Nothing starts without your approval there: the first three start an agent (or a group with a lead) in the repo's checkout with the handoff as its task, and **Dismiss** (optionally `Dismiss: <reason>`) drops the win. See [From a quick win to a PR](USAGE.md#from-a-quick-win-to-a-pr). The card shows the repo, size, technology and how many agents found it (their tickets open the timeline), the files and the handoff, with the preselected option as the primary button and a reason box beside **Dismiss**. Pipeline lists every win in a **Quick wins** section under your sprint (with `workflow.enabled`), with its status, agent and PR, and filters by repo and technology. Each report is also written to the finder's ticket record as `quick_win_reported`. A dispatched win keeps the first ticket its agent (or anyone in its group) sets, and the watcher follows that ticket's PRs even when it isn't in your sprint. A win dispatched with a ticket is marked `done` only when that ticket's PR merges, even if the PR was opened and merged between two polls or while drovr was closed (if the agent never set one, it stays `dispatched`); a **Solo agent, no ticket** win is marked `done` when its agent reports done. Two wins reported in the same second never share a folder: the later one's id gets a `-2`, `-3`, … suffix.

The retro learns from them. Its `evidence.json` lists the quick wins found on the retro's tickets, and counts every win found since the last retro by technology and key, with the repos, outcomes and dismissal reasons. When the same convention shows up in two or more wins, the retro can propose a skill for that technology (a `new_skill` or `skill_edit`); when you dismissed the same kind of win twice or more, it can propose a "don't suggest" line in that skill, naming the repo if they all came from one. This is read-only history, so it's included even with `quick_wins.enabled` off.

### Pipeline (the watcher)

Part of the ticket workflow (`workflow.enabled`). **Pipeline** (⌘9) shows your sprint: each ticket's Jira status, the agents on it, its pull requests (CI ✓ ✗ ●, review state, conflicts, drafts), what's waiting for you in the Inbox, and what it's cost. Tickets no agent has picked up have **Dispatch…**; the rest have **Timeline**. Tickets agents are on that aren't in the sprint are listed too, and done tickets fold at the bottom.

drovr's watcher keeps it current without an agent, so it spends no tokens:

- **Jira:** every `watch.jira_poll_secs` (5 minutes) it runs the `watch.jql` query (by default your open sprint) through the Jira `command` provider (twg) or `rest`. It reads a ticket in full, with its comments, only when its `updated` time moved.
- **Pull requests:** every `watch.pr_poll_secs` (2 minutes, or 1 while checks run) it searches `watch.github_repos` with `gh` for PRs whose title has one of those ticket keys (`owner/repo`, or `owner/*` for all of an owner's repos), and looks closer at PRs that changed or whose checks are still running.
- **Into the record:** status moves, new comments, tickets joining or leaving the sprint, PRs linked, CI passing or failing, reviews, conflicts, merges and closes go to each ticket's record (for tickets an agent or group is on, or that already have a record). The first read only takes a baseline. After that, an open PR the watcher hasn't seen before (a new one, or one whose ticket just came into view) counts as changed from nothing: reviews, failing checks, a conflict, or being green and waiting on review already on it, draft or not, go through `watch.rules` once.
- **While the app is closed** nothing is read. drovr keeps what it last saw in `watch.json` in its data folder, so the first read after you open the app records what changed meanwhile.
- **GitHub's quota:** before each GitHub poll, drovr reads your API quota with `gh api rate_limit`, which doesn't count against it. Below 25% of the GraphQL quota it polls 4 times less often; below 5% of the GraphQL or search quota it waits for the reset. The header then shows "GitHub quota low, next check 11:09". **Refresh now** still reads GitHub unless a quota is empty. Jira keeps its own timing. The REST quota isn't counted, since these polls don't use it. PR review polling works the same way.
- **Refresh now** reads both at once. Errors (a missing `gh`, `twg` needing `twg login`, a search command whose JSON has no issue keys) show at the top. The search command can print a list of issues, Jira's `{"issues": […]}`, or either inside twg's `-o json` envelope (`"data"`).

With twg, set the Jira provider to it:

```toml
[jira]
provider = "command"
get_cmd = "twg jira workitem get {key} --comments -o json"
search_cmd = "twg jira workitem query --jql {query} -o json"

[watch]
github_repos = ["yourorg/*"]
```

drovr runs twg for the watcher with `DO_NOT_TRACK=1`, which turns off its analytics.

#### What the watcher does about a change

For each change, `watch.rules` says whether to **wake** the agent that owns the work, **ask** you in the Inbox first, or **ignore** it (it's still in the record). For a PR, the owner is the agent that pushed it: one that isn't stopped or a reviewer, and has the PR's branch checked out in a clone of its repo, whether or not it took the ticket. drovr remembers it, so the PR's events still go to it after it checks out another branch, until it's stopped. Otherwise, and for a ticket's changes in Jira, it's the ticket's worker or solo agent that isn't stopped (the most recently active), else its group's lead. If a PR has no such owner and two or more builders are on its ticket, its events go to the lead instead of a guess. With no owner, a wake rule asks you instead. Agents are told not to watch their own checks after a push, but to end their turn and wait for the watcher.

| Rule | When | Default | What the agent gets |
| --- | --- | --- | --- |
| `ci_failed` | A PR's checks have all finished and some failed | wake | The failing checks and the end of the failing GitHub Actions log (`gh run view --log-failed`, last 150 lines) |
| `ci_passed` | Its checks went from pending or failing to passing | wake | CI passed and a nudge to carry on |
| `changes_requested` | A reviewer requested changes | wake | Each reviewer's latest review and every unresolved review thread (file:line) |
| `new_review` | Each new review without a change request (fires for every review, not once per commit) | wake | The same |
| `ready_for_review` | Green, mergeable, no review decision yet; once per commit | ask | A "waiting on review" item for you |
| `conflict` | The PR has merge conflicts | wake | What to do: merge the base in, resolve, push |
| `approved_green` | Approved, checks green, no conflicts | ask | A "ready to merge" item for you |
| `merged` | The PR merged | ask | An item for you, plus Jira drafts (below). Sent on, the agent is asked to wrap up: what's left, and what you should know |
| `pr_closed` | Closed without merging | ask | An item for you |
| `jira_changed` | The ticket's status, assignee or comments changed, or it left the sprint. Not for changes drovr posted itself, or for a ticket no agent is on | ask | An item for you |

- **Reruns:** a check run more than once on a head (a rerun, or a new run that cancelled the last one) counts only by its latest run, and one still going is the latest. So a cancelled run with a passing rerun is green. A cancelled run with no rerun fails, listed as `<check> (cancelled)`.
- **Once per head:** a rule fires once per PR head commit (`new_review` once per review), so a failure that stays failed doesn't wake the agent again until it pushes.
- **One prompt per poll:** everything that fires on a PR in one poll reaches each agent as one prompt, not one run per trigger.
- **The lead's copy:** for the triggers in `watch.lead_copy` (by default `ci_passed`, `new_review`, `conflict`, `approved_green` and `merged`), the group's lead also gets a short status when another agent owns the PR: the triggers, the owner, the head, CI, mergeability, draft and review decision, with no instructions. Not when the lead is stopped. `ci_failed` is never copied unless you add it.
- **Busy agents:** if the agent is working, the wake waits as a queued message (with **Send now**).
- **Asked instead:** a stopped agent, or a PR nobody's on, is asked about instead of woken.
- **Only recorded:** a Jira change on a ticket no agent is on (one that's finished, say, or rolled to the next sprint) goes in its record and nowhere else.
- **drovr's own Jira changes:** a comment or move drovr posted (a draft you approved, or the move on dispatch) isn't reported back as news. Each post covers one change, so someone else's comment in the same poll still comes through.
- **Watcher items:** in the Inbox they say what changed, with the details, and what **Send to <agent>** would ask the agent to do. Sending passes all of it on.

#### Releases agents wait for

An agent whose work can't go on until a release is out (its blueprint depends on `o/lib` v1.10.0, say) calls `wait_for_release` and ends its turn. On each GitHub poll, the watcher lists the releases of every repo an agent waits on (`gh release list`, one call per repo, under the same API quota pause as PRs):

- **It's out:** the agent is woken with the release's notes and asked to check that what it depends on is in it. A stopped agent's comes to you as a Watcher item instead. Either way, the wait is done.
- **A newer one is out first** (v1.13.0, while v1.10.0 never shipped): nothing is woken. You get a **Release** item to move the wait to v1.13.0, keep waiting, clear it, or type the tag to wait on. You're asked once per newer release.
- **Matching:** a leading `v` doesn't matter (`1.10.0` is `v1.10.0`), and a prefix does (`app-v1.10.0` waits only on `app-` releases). Drafts aren't out, and prereleases and tags that aren't plain versions never count as newer.
- **Correcting a wait:** one wait per agent per repo, so setting it again replaces it. The agent's lead can call `wait_for_release` with `agent`; you can use `drovr wait <agent> <owner/repo> <tag>` (or `--clear`). The agent list shows each wait under the agent's status.

#### Jira drafts

drovr never writes to Jira by itself. Drafts wait in the Inbox, where you edit them and click **Post to Jira**. If posting fails, the draft stays. Drafts come from two places:

- **On dispatch:** with `watch.dispatch_transition` set, dispatching a ticket moves it in Jira straight away, say to In Progress, unless the watcher last saw it already started or done. The move is recorded in its timeline. If Jira refuses it, it waits in the Inbox as a Jira draft with the error.
- **On merge:** when a ticket's PR merges, drovr drafts a comment linking it, and a move with `watch.merged_transition` if that's set.
- **Transitions:** both settings are what `{transition}` becomes in `jira.transition_cmd`. For twg that's the transition's id, not the status name: `twg jira workitem transition --id SRE-123 -o json` lists them without moving anything.
- **From agents:** agents draft updates with `draft_jira_update`.

drovr posts with your Jira commands. With twg:

```toml
[jira]
comment_cmd = "twg jira workitem comment create --issue-id {id} --body-format markdown --body {body} -o json"
transition_cmd = "twg jira workitem transition --id {key} --transition-id {transition} -o json"
```

`{id}` is the issue's numeric ID (twg's comment command takes it), looked up with `get_cmd` when the template uses it. `{fields}` passes any fields a move needs, as JSON.

### Jira

The search box takes a ticket key (`SRE-123`), JQL (`project = SRE AND sprint in openSprints()`) or plain text. With an empty box, it lists your open tickets (`jira.default_query`).

Open a ticket to read its description and comments, then **Hand off to agents…**:

- **Single agent**, **New group + orchestrator**, or **Existing group**. For an existing group, the ticket goes to the group's lead, who is told to plan it with the agents already in the group. Or pick any member of the group to receive it. If that agent is busy, it gets the ticket as a message it reads next. An agent can work on several tickets (`SRE-3230, SRE-3253`).
- The working directory (repo), and whether agents run headless or in herdr
- Notes: your constraints, approach, or what not to touch

The agent's task includes the ticket's key, summary, description and recent comments, plus your notes under "Notes from Izz" (your name; see `defaults.your_name`). The ticket view also shows which agents are already working on it.

### Slack · Confluence

- **Slack:** search messages.
- **Confluence:** search pages and read them.
- **Ask:** a one-shot agent answers a free-form question using every MCP you have, e.g. "what did #payments decide about refund limits?".

**Send results to:** pick an agent, and each search's results (or Ask's answer) go to it as a message when the search finishes. **Send to agent** on a result sends just that one.

A search keeps running if you switch views. Its results are still there when you come back, and still go to the agent you picked.

#### Pages agents write

Agents can propose Confluence pages with `publish_confluence`: new content for an existing page, or a new page under a page or folder. Point them at where it goes, say a blank page or a folder you made for it.

- **What you review:** drovr reads the page's live draft and puts an Inbox item up with the diff against it, block by block, and the full page as it would look.
- **Approving:** **Save as draft in Confluence** reads the page again first. If someone changed it since your diff, the item shows the new diff and waits for you; otherwise drovr saves your copy as the page's draft (or creates a draft page). Nothing is ever published: you publish it in Confluence.
- **Sending back:** **Send back** with notes; the agent gets them, and gets told when a page is saved.

The tool only appears once the three commands are set. With twg:

```toml
[confluence]
page_get_cmd = "twg confluence content get {id} --draft --detail full --format html -o json"
page_update_cmd = "twg confluence content update {id} --draft --snapshot-token {token} --title {title} --body-file {file} --format html --ack-body-formats --yes -o json"
page_create_cmd = "twg confluence content create --space-id {space} --parent-id {parent} --content-type page --title {title} --body-file {file} --format html --ack-body-formats --draft --yes -o json"
```

`{id}` is the page's (or folder's) ID or URL; `{token}` comes from the read just before saving; `{space}` is the parent's space; `{file}` holds the page's HTML.

### Datadog

Agents query Datadog (logs, metrics, dashboards, APM services and traces, monitors, incidents) with Datadog's `pup` CLI, through Bash.

1. **Install and log in once:** `brew tap datadog-labs/pack && brew install datadog-labs/pack/pup`, then `pup auth login` in a terminal. It's OAuth in your browser: you pick the org there, and the token goes in your macOS keychain. Agents run as you, so they use it. `pup auth status` shows what you're logged into.
2. **Turn it on** in Settings:

   ```toml
   [datadog]
   pup = true
   site = "us5.datadoghq.com"   # only if your Datadog isn't US1 (app.datadoghq.com)
   ```

   drovr is a macOS app, so it doesn't get `DD_SITE` (or `DD_API_KEY`/`DD_APP_KEY`) from your shell's startup files. `site` passes `DD_SITE` to the agents and lookups drovr starts.

What changes when it's on:

- **Reads run without asking:** in a headless run, a Bash command that's a single `pup` command that only reads is approved, and drovr runs it with `--read-only` added, so pup itself refuses a write. Agents shape the output with pup's `--jq` and `-o` flags.
- **Everything else comes to the Inbox:** a pup command with a write in it (create, update, delete, mute, post, run, …), `pup auth` (which can print your token), and any command with a pipe, redirect, `&&`, `;`, a `$` or backticks in it. A query value that happens to contain a write word is fine; one that looks like a command word only costs an approval.
- **Agents are told** to use pup for Datadog rather than a Datadog MCP. To stop them reaching that MCP at all, block its tools: `defaults.disallowed_tools = ["mcp__datadog__*"]` (use the server's name from `claude mcp list`).
- **herdr agents** get Claude Code's own permission prompts in their pane, so pup reads ask there as any command does.

### Shared memory

Claude Code keeps an auto memory for each project, in `~/.claude/projects/<project>/memory/`. It picks the project from the folder a session starts in: its git repo, or the folder itself outside one. So by default, a drovr agent working in one repo doesn't see what you saved while working in another, and a retro's agent, which starts in a new folder each time, sees nothing.

Set `memory.dir` to a memory folder, and every Claude Code agent uses that one instead. It can be one Claude Code already keeps, such as `~/.claude/projects/<project>/memory` for the folder you start agents in (`ls ~/.claude/projects` shows them), or any folder of your own. drovr passes it to each agent as Claude Code's `autoMemoryDirectory` setting (with `--settings`), so it loads that `MEMORY.md` wherever it works. Sessions and resuming still go by the agent's own folder.

- **Who writes it:** leads and solo agents, retro agents included. Workers read it but don't write it: drovr denies their Write and Edit there. When a worker learns something worth keeping, it sends it to its lead with `send_message`, starting with "For memory:", and the lead decides what to save.
- **Two leads at once** can still write it at the same time. They're told to read a file just before changing it and to edit rather than rewrite, and Claude Code refuses an edit to a file that changed since it was read.
- **Keep the index short:** Claude Code loads only the first 200 lines (or 25 KB) of `MEMORY.md`, and with every agent saving into one, it fills up faster.
- **Codex and OpenCode agents** have no auto memory, so this doesn't change them.

### Code review

For any agent, this lists every git repo and worktree it worked in, so it works when you start agents in a folder above your repos.

- **Which repos:** the agent's starting folder if it's a repo, plus every repo it touched. drovr reads the agent's Claude Code session and run logs for:
  - the files it edited;
  - the folders it `cd`'d into or ran `git -C` on;
  - the worktrees it added with `git worktree add`.

  A Codex or OpenCode agent's run logs are read the same way: the commands it ran (and the `workdir` OpenCode ran them in) and the files it changed. The most recently touched repo comes first. Repos with no changes start collapsed.
- **What counts as a change:** everything on the branch since it left the default branch (`origin/HEAD`, else `origin/main`, `origin/master`, `main` or `master`), plus uncommitted and untracked files. Committed and pushed work still shows up. A green status letter is committed on the branch; a yellow one isn't committed yet.
- **Each repo** shows its branch, how many commits it's ahead, and its last commit, then the changed files with colored diffs and its HTML pages.
- **The plans folder's repo:** if the plans folder is in a git repo (often `~/.claude` itself), every agent's work is in it. There an agent's review shows only the folders it started in and the files it touched ("Only plans/release"), not the whole repo.

**Send feedback** prompts the agent with your comments about a file, naming the repo. Long diffs (a lockfile, generated code) stay fast: only the lines in view are drawn. An untracked file over 1 MiB isn't shown, and a longer one stops at 2000 lines with a note.

### Review PRs from Slack and GitHub

drovr can watch Slack channels for GitHub PR links and your GitHub teams for review requests, and list each PR in **PRs** (⌘8), from when it's found until it merges or closes. Set `review.slack_channels` (such as `"#sre-reviews"`) and `review.github_teams` (`"org/team"`), and drovr looks every `review.poll_secs` while the app runs. New PRs wait under **New**, where **Dispatch reviewer** starts a reviewer and **Dismiss** hides the PR; with `review.auto_dispatch` it starts without asking. A reviewed PR moves under **Reviewing**, with **Open reviewer**, **Report** and **Dismiss**, which removes the reviewer. Each row shows CI, GitHub's review decision and your own latest review, refreshed on every poll (**Refresh** polls now). New PRs raise a notification while drovr is in the background, show as a count on the PRs item, and add to the Dock badge; they don't go to the Inbox. The phone page doesn't show PRs yet.

- **Where it works:** each reviewer gets its own folder, `<home>/worktrees/<name>`, and the PR's head is checked out in `./pr` inside it. The reviewer runs in the folder, not in `pr`, so the PR's own agent config (`.claude/settings.json` hooks, `.mcp.json`, `opencode.json`, `.opencode/`, Codex config) is never loaded: the PR's own agent config can't run code when the reviewer starts. It reads the PR with `git -C pr …` and `gh pr diff`. The clone is `<review.repos_dir>/<repo>` (`defaults.cwd` when `repos_dir` is empty), and drovr clones it with `gh` if it's missing. It fetches from whichever remote points at the PR's repo, so a clone with `origin` as your fork and `upstream` as the base works. If no remote matches, the reviewer fails with an error that says so.
- **Read-only:** the reviewer doesn't change anything on GitHub until you tell it to post. That's enforced by its instructions, so to make it a hard stop, keep `gh pr review` and `gh pr comment` out of `permissions.auto_allow`. It doesn't run the PR's code, scripts or tests unless you ask.
- **Skill and model:** reviewers follow `stages.review_skill` (empty, they do a thorough review on their own) and run on `stages.models.review`, with the harness in `defaults.harness`.
- **Only some owners:** set `review.owners = ["my-org"]` to offer and dispatch only PRs in those GitHub orgs or users (case-insensitive); empty is any. `drovr review <url>` refuses other owners too.
- **What it produces:** a report titled "Review owner/repo#n" and a message with a summary. It stays running, so you can talk to it.
- **Removing it** deletes its worktree and its branch, even with uncommitted files. With `review.remove_when_closed`, a reviewer that isn't working is removed once its PR merges or closes, including ones you started with `drovr review <url>`, as long as `review.poll_secs` isn't 0.
- **What's skipped:** closed PRs and your own. While drovr can't tell your GitHub login it offers nothing, and tries again on the next poll. Your own PRs already under **New** are removed when they're refreshed. A draft requested from your team is offered once it's ready; one linked in Slack is skipped. Each PR is offered once. A PR you dismissed comes back if someone posts it in a watched channel after you dismissed it. The first poll looks back one day, and never more than 7.
- **GitHub's quota:** polls, including the Slack read, slow down and pause as your GitHub API quota runs low, as in [Pipeline](#pipeline-the-watcher). **Refresh** and `drovr review poll` still run unless a quota is empty.
- **Slack** is read through the configured [Slack provider](#jira-confluence-and-slack-lookups). With `provider = "agent"`, each poll is a short run of your lookup CLI (`agent_queries.harness`, else `defaults.harness`), so it costs a little each time. It asks only for each message's PR links, not the whole message, and runs at `agent_queries.effort`.
- **When a poll goes wrong:** the PRs header shows when polling last checked, and a line under it says what went wrong in the last poll (a Slack read, a `gh` lookup, your GitHub login) and when the last clean one ran. It clears after the next clean poll. The same problems go to the app's stderr as `drovr: …` lines.

### Phone access

drovr can serve a small web page for your phone, so you can check in and answer things while you're away from your Mac. It shows the same things the app does:

- **Inbox:** everything waiting on you, with the same actions as the app: allow or deny, answer a decision, run or reject a proposed command, start or decline a worker, approve or send back a handoff, post a Jira draft, save a Confluence page.
- **Agents:** each agent's state, cost and output. Prompt it (queued if it's busy), send a queued message now or take it back, stop or resume it.
- **Code review:** each repo an agent worked in, its changed files and their diffs.
- **Reports:** the plans folder, newest first. Opening one marks it read, as in the app.
- **Pipeline** (with `workflow.enabled`): your sprint as the watcher last read it, one card per ticket: its Jira status and latest comment, the agents on it (tap one to open it), its PRs with CI, review and conflict status and links to failing checks, what's waiting in your Inbox, and the cost so far. **Refresh** reads Jira and GitHub now. A ticket nobody's working on has **Dispatch…**, which hands it off as the app's Dispatch does: to a single agent, a new group with a lead, or an existing group, with your notes.

**Turn it on:**

1. In Settings (or `~/.config/drovr/config.toml`), set `[remote] enabled = true`, then restart drovr.
2. Settings → **Phone** shows a sign-in link and a QR code. Scan the code with your phone. The link carries the access token, and opening it once signs that phone in for a year. `drovr remote` prints the same link and QR code in a terminal.
3. Optionally, add the page to your home screen (Share → Add to Home Screen) so it opens like an app, with drovr's icon.

**Away from home:** the page listens on every network the Mac is on (`remote.bind = "0.0.0.0:7979"`), so it works on the same Wi-Fi as is. For anywhere else, install [Tailscale](https://tailscale.com) on the Mac and the phone, and set `remote.public_url` to the Mac's Tailscale name (e.g. `http://my-mac.tail1234.ts.net:7979`) so links and notifications use it. Setting `remote.bind` to the Mac's Tailscale address (`100.x.y.z:7979`) keeps the page off your other networks.

**HTTPS:** without a certificate the page is plain HTTP, so anyone on the same network could read the token. To use your own certificate (say a Let's Encrypt wildcard for `*.example.com`):

1. Point a name the certificate covers at the Mac, e.g. a DNS record `drovr.example.com` → the Mac's LAN or Tailscale address. It only needs to resolve where your phone looks it up, so a private DNS server or split DNS is fine.
2. Set `remote.tls_cert` to the certificate with its chain (`fullchain.pem`) and `remote.tls_key` to its private key (`privkey.pem`), and `remote.public_url` to `https://drovr.example.com:7979`. Restart drovr.

```toml
[remote]
enabled = true
public_url = "https://drovr.example.com:7979"
tls_cert = "~/certs/example.com/fullchain.pem"
tls_key = "~/certs/example.com/privkey.pem"
```

- **Keys:** PKCS#8, RSA and EC (SEC1) keys all work, whichever your ACME client (certbot, acme.sh, lego) writes. drovr has to be able to read both files: certbot keeps them under `/etc/letsencrypt/live/`, readable only by root, so copy them somewhere yours with a deploy hook, or point drovr at a copy.
- **Renewals:** drovr reads the files again when they change, so a renewed certificate is used from the next connection, with no restart. If a renewal leaves the files unreadable or mismatched, drovr keeps serving the certificate it had and says why on its output.
- **What it is:** TLS 1.2 and 1.3 through rustls (the same library drovr already uses for its outgoing requests). The TLS listener takes `remote.bind`, and the page's own server listens only on the Mac's loopback address behind it. The sign-in cookie is marked `Secure`, so it's only ever sent over HTTPS.
- `tailscale serve --bg 7979` is another way to get HTTPS, with Tailscale's certificate for your `ts.net` name.

**Push notifications** go through [ntfy](https://ntfy.sh). Install the ntfy app on your phone, subscribe to a topic name that's hard to guess, and set `remote.ntfy_topic` to it. drovr then notifies you of each new Inbox item and each new report, and tapping a notification opens that item on the page. More than three items at once arrive as one notification. Run `drovr remote --test` to check it works.

- **Privacy:** anyone who knows the topic can read what's posted to it on ntfy.sh. Notifications carry the agent's name and the item's title; `remote.push_details = false` sends only that something is waiting. You can also run your own ntfy server (`remote.ntfy_server`), or protect a topic and give drovr its access token through `remote.ntfy_token_env`.
- **Only one process notifies:** the page and notifications run in whichever process holds the port: the app, or `drovr serve` if you'd rather keep them going without the app open (say, from a launchd job). `drovr serve` also notices runs that died, as the app does, but it doesn't run the ticket workflow's watcher.

### Themes

Match System, Light, Dark, Darcula, Solarized Dark, Nord, Gilded, Deco Navy, Oxblood and Ink & Gold. The first five are the same set and colors as local-wiki. Gilded, Deco Navy, Oxblood and Ink & Gold add gold lettering on the sidebar wordmark, agent titles, lead agents in the list and run labels, and show drovr's messages and agents' tool calls in gold. Choose one from **View → Theme** or in Settings. Your choice is saved, and Match System follows macOS light/dark.

Themes are defined once, in `app/src/lib/themes.json`. Each has an `id`, a `name`, a `scheme` (`light` or `dark`) and its 17 `colors`, and may have `lettering` with a `color` and a `foil` gradient. Four of the colors, `chart-1` to `chart-4`, are for charts, in that order; tests fail if a theme lacks them, if one is hard to see on the background or the panel, or if neighbors look too alike, including with red-green color blindness. The UI and View → Theme both read that file.

## How it works

```
┌──────────── drovr.app (Tauri) ────────────┐
│ Svelte UI ── invoke ──> Rust commands     │
└──────────────────────┬────────────────────┘
                       │ drovr-core
          ┌────────────┼─────────────────────┐
          ▼            ▼                     ▼
   SQLite state   headless runs         herdr CLI
   (~/.local/     claude -p --resume    pane split / agent start /
    share/drovr)  stream-json → logs    agent prompt / read / get
          ▲            │
          │      each agent has the `drovr` MCP server
          └──────  (send_message, ask_izz, propose_command,
                    spawn_worker, publish_report, approve …)
```

- **drovr-core** (Rust) holds all the logic: shared SQLite state, the agent lifecycle, the coordination MCP server, and the Jira, Confluence and Slack lookups. The app, the CLI, and every agent's MCP server share one database, so agents coordinate even while the app is closed.
- **Headless agents** (`backend = "headless"`):
  - **Runs:** each prompt is a detached `claude -p --output-format stream-json --resume <session>` run. Runs keep going if you close the app.
  - **Waking:** when a run exits, a wrapper calls `drovr hook finished`, which wakes the agent again if a message or answer is waiting for it.
  - **Permissions:** prompts go to the Inbox through `--permission-prompt-tool mcp__drovr__approve`.
  - **No claude.ai artifacts:** `claude -p` doesn't have Claude Code's artifact tools. See [Sharing a report as a claude.ai artifact](#sharing-a-report-as-a-claudeai-artifact).
- **herdr agents** (`backend = "herdr"`):
  - **Runs:** an interactive Claude Code or OpenCode session in its own herdr tab, started with `herdr agent start <name> --kind claude --pane <id> -- <claude args>` (`--kind opencode` and OpenCode's TUI arguments for OpenCode) and driven with `herdr agent prompt` and `herdr agent read`.
  - **OpenCode in herdr:** before starting it, drovr exports `OPENCODE_CONFIG` in the pane's shell, pointing at the agent's `opencode.json` (drovr's MCP server, system prompt, `opencode.model` and `opencode.agent`, and no permission plugin), and starts the TUI with `--standalone` so it reads that config rather than joining OpenCode's background service. OpenCode names its session itself: drovr takes it from `herdr agent get` (`agent_session`) when herdr's OpenCode integration is installed (`herdr integration install opencode`, which also makes its working, idle and blocked states exact), and otherwise, when a run ends, from OpenCode's database: the newest session started in the agent's folder since its pane opened. Its cost, context and model come from OpenCode's database too, so the cost, run records and the build stage's checkpoint work as for Claude Code. OpenCode's TUI can't fork a session, so a fork runs headless.
  - **Costs and run records:** Claude Code only reports an interactive session's cost to its status line, so a herdr agent's status line is `drovr status-line <agent>`, which saves the figures and shows the agent's name. It replaces your own `statusLine` in that session only. drovr adds up the cost and records each run when herdr says the agent went from working to idle, so the app, retros and the build stage's checkpoint all see it. These sessions don't report tokens per run or turns, so retros show those as 0.
  - **State:** comes from `herdr agent get` (`.result.agent.agent_status`).
  - **Output:** the Agents view shows a herdr agent's session the way it shows a headless one: your prompts, its text, tool calls with their results, and for OpenCode each turn's cost. drovr reads the CLI's own record of the session: Claude Code's transcript in `~/.claude/projects`, or OpenCode's database, read-only, at the path `opencode debug paths db` prints. A prompt sent through a file shows the file's text. While the agent waits for you in its pane (herdr says `blocked`), the last line says so, with a button to the pane. **Pane** in the agent's header shows the pane's screen instead (`herdr agent read`), as does an agent whose session drovr doesn't know yet.
  - **Permissions:** you approve them in the pane, as usual.
  - **Long prompts:** macOS rejects typed terminal lines over about 1 KB, so long prompts (a whole Jira ticket, say) and long commands are written to a file, and the pane gets a short line pointing at it.
- **Choosing a backend:** you pick headless or herdr each time you start an agent or group; `defaults.backend` sets the preselected choice.
- **Coordination:** every agent gets the `drovr` MCP server (the `drovr` binary itself) next to the MCPs you already have, so Jira, Slack and Confluence keep working inside agents. The system prompt drovr appends (`crates/drovr-core/src/prompts.rs`) tells each agent its role, its peers, and when to use each tool.
- **Quitting, upgrading and rebooting:**
  - **Quitting or upgrading drovr:** headless runs keep going, because each one is a separate process that drovr doesn't own, along with its MCP server. Agents can still message each other and be woken while the app is closed. Permission requests time out after `permissions.wait_seconds`. herdr agents aren't affected at all.
  - **After a reboot:** headless runs are gone and show as **interrupted**. Resume them with one click, or set `defaults.auto_resume`. drovr also checks that a run's process ID still belongs to that run, because process IDs are reused after a reboot.
- **Cost guard:** auto-wake pauses after 15 runs in 10 minutes for one agent, so two agents messaging each other can't loop on your API bill. Prompt the agent yourself to carry on.

### Harnesses: Claude Code, OpenCode and Codex

The CLI that runs an agent is its harness. Everything that depends on one CLI is behind the `Harness` trait in `crates/drovr-core/src/harness/`: building its commands (headless, herdr, attach) and their environment, reading a line of its run log (with what it kept from the run's earlier lines), reading a run's cost, and finding its saved sessions. `claude.rs`, `opencode.rs` and `codex.rs` implement it. The database, the coordination MCP server, the Inbox, reports and the UI work the same with any of them, and supporting another CLI means one more implementation.

- **Claude Code** (`claude`, the default): everything above, including the permission prompt, costs, herdr panes, and starting from an existing session.
- **OpenCode** (`opencode`): choose **Run with → OpenCode** when starting an agent, group or hand-off, pass `--harness opencode` to the CLI, or set `defaults.harness = "opencode"`. An orchestrator's workers use its harness.
  - **Runs:** each prompt is a detached `opencode run --standalone --format json` run, and later ones `opencode run --session <session>`. drovr writes an OpenCode config for the agent, `opencode-run.json` in its folder under `agents/`, and points `OPENCODE_CONFIG` at it: drovr's MCP server (as `drovr`, with a one-hour timeout, since its tools can wait for you) and the system prompt as an `instructions` file. OpenCode merges it over your own config, so your `opencode.json`, providers, plugins and MCP servers still apply. `--standalone` gives the run a server of its own: OpenCode 2's background service was started before drovr's config existed, so a run that joined it wouldn't read the config.
    If Stop or **Send now** interrupts the first run, drovr uses the session ID OpenCode wrote to the run log. If OpenCode had yet to announce a session, the next prompt starts a new one.
  - **Permissions:** OpenCode's `run` rejects every permission prompt it can't show, so drovr answers them itself. The config loads a small plugin drovr writes next to it, the folder `opencode-plugin` (`server.js`, in OpenCode 2's plugin API); before each tool call it asks `drovr hook permission`, which answers as Claude Code's permission prompt is answered: OpenCode's tools are named as Claude Code's (`shell` is `Bash`, `edit`, `write` and `patch` are `Edit`/`Write`, `subagent` is `Task`, `drovr_send_message` is `mcp__drovr__send_message`, and another MCP server's `<server>_<tool>` is `mcp__<server>__<tool>`, split at the server's name, which the plugin asks OpenCode for, so a server named `my_docs` works; OpenCode's own tools, like `worktree_create`, keep their names), so `permissions.auto_allow`, `defaults.disallowed_tools` and `defaults.permission_mode` (`acceptEdits` allows edits inside the working directory and the plans folder, `reports.dir`, where agents keep their plans and reports; so does `auto`, since drovr has no judge like Claude Code's to decide the rest; `plan` refuses edits, `bypassPermissions` allows everything) apply as they are, and the rest comes to your Inbox. OpenCode's code mode (`execute`) isn't asked about itself: each tool its code calls is. A denial reaches the model as the tool's error, and so does a check that fails (drovr can't be started, say), so a broken check never lets a call through. **Refused by default:** the run's config asks about every tool, which OpenCode refuses when no one can answer, and the plugin lifts that when it checks the first call. So if the plugin doesn't load, nothing runs. `deny` rules in your OpenCode config still hold. Two things get around the default if the plugin doesn't load: an `allow` rule in a project's own `opencode.json`, and `--auto` in `opencode.extra_args`.
  - **Costs:** OpenCode reports each step's cost and tokens; a run's last line shows what the run cost, and the build stage's checkpoint reads the session's total.
  - **Sessions:** **Existing session** in **New agent** lists OpenCode's sessions when **Run with** is OpenCode (pasting a `ses_…` ID picks OpenCode for you), and `drovr adopt` takes them too. drovr reads OpenCode's database for them, read-only, where `opencode debug paths db` says it is. Fork continues in a copy (`--fork`), headless only. **Copy attach cmd** opens the session in OpenCode's TUI (`opencode --standalone --session <id>`) with drovr's MCP server and system prompt (from `opencode.json` in the agent's folder), where you answer its permission prompts yourself.
  - **Other settings:** `opencode.model` (`provider/model`, as `opencode models` lists it), `opencode.agent` (the OpenCode agent to run as) and `opencode.extra_args` (added to headless runs; the TUI takes the model and agent from its config). `defaults.max_budget_usd` is Claude Code's flag, so it doesn't cap OpenCode runs.
  - **herdr panes:** choose **Run in → herdr pane**, as for Claude Code. You answer OpenCode's permission prompts in the pane. **herdr agents** under [How it works](#how-it-works) says how drovr follows its session and cost.
- **Codex** (`codex`): choose **Run with → Codex** when starting an agent, group or hand-off, pass `--harness codex` to the CLI, or set `defaults.harness = "codex"`. An orchestrator's workers use its harness.
  - **Runs:** each prompt is a detached `codex exec --json` run, and later ones `codex exec … resume <session>`. drovr's MCP server and system prompt are passed with `-c` overrides, so your `~/.codex/config.toml` and its MCP servers still apply. drovr's server is marked required (`mcp_servers.drovr.required`), so if it can't start, the run fails at once with Codex's reason in its output, rather than carrying on without drovr's tools. Your own servers stay optional.
    If Stop or **Send now** interrupts the first run, drovr uses the thread ID Codex wrote to the run log. If Codex had yet to announce a thread, the next prompt starts a new one.
  - **Permissions:** Codex has no permission prompt drovr can answer, so it runs in its own sandbox (`codex.sandbox`, `workspace-write` by default) with approvals off. Anything outside the sandbox comes to your Inbox as a command, through `propose_command`.
  - **Costs:** Codex reports tokens, so each run's last line shows tokens in and out instead of a cost.
  - **Not yet:** herdr panes, and picking up existing sessions.
  - **Checked so far:** with Codex CLI 0.164.0, every override passes `--strict-config`, and a run through drovr starts drovr's MCP server, records the Codex session and resumes it on the next prompt. A full run with a logged-in Codex hasn't been tried yet.
- **Lookups** (Jira, Confluence, Slack, Ask) run on `agent_queries.harness`, else `defaults.harness`: Claude Code or OpenCode, not Codex yet. See [Jira, Confluence and Slack lookups](#jira-confluence-and-slack-lookups).

### Security

Agents read text other people write (tickets, pages, Slack messages), and that text can try to steer them. drovr limits what a misled agent, or a page it wrote, can do:

- **Files previews and the window can load:** the app's asset protocol serves only the plans folder and the repos you open in Code review, never the rest of your disk. Previews themselves aren't sandboxed, so a report's scripts can read other files in those places.
- **Content security policy:** the window loads only drovr's own scripts and styles, and no remote images, so Markdown in agent output (`![](https://…?data=…)`) can't send what an agent read to someone else's server.
- **Opening files:** **Open in browser** and **Show folder** open only HTML pages and plain folders in those places, never an app, a script or a `.command` file.
- **Agents' tools:** `WebFetch` isn't auto-allowed: with `Read` also allowed, an agent could otherwise send any file anywhere without asking.
- **Datadog reads:** with `datadog.pup` on, only a single plain `pup` command with no write words runs without asking, and always with `--read-only`. Anything that chains, pipes, redirects or substitutes comes to you.
- **Self-improvement builders:** they run on your personal key in a blank Claude Code setup, with an empty environment, Read deny rules, Claude Code's Bash sandbox and a fixed list of commands that run without asking. What that doesn't contain is under [Self-improvement](#self-improvement).
- **Lookups:** they run unattended, so they get only read-only tools that can't reach arbitrary web addresses: no fetchers, browsers or scrapers. `agent_queries.servers` can limit them further to named MCP servers.
- **The phone page** (off by default): every API call needs the access token, from the cookie the sign-in link sets or an `Authorization: Bearer` header, plus an `X-Drovr` header, which a page on another site can't send. The diff endpoint only reads repos Code review lists for that agent. Reports are served sandboxed, with no origin, so a report's scripts can't read the cookie or call the API; they're served under a key that changes each time the server starts, and only from the plans folder. Anyone with the token can do what you can in the Inbox, including run proposed commands, so keep the link private, and use HTTPS (`remote.tls_cert`) or Tailscale on any network you don't trust: over plain HTTP the token crosses the network readable. To sign every phone out, delete `remote-token` in drovr's data folder (or change `remote.token`) and restart drovr.

### MCP tools agents get

| Tool | Purpose |
| --- | --- |
| `whoami`, `list_agents` | Who they are, and who else is in the group |
| `send_message` | Message an agent, `@group`, `orchestrator`, or you (`izz`; `human`, `the_human`, `user` and `me` reach you too) |
| `read_messages` | Unread messages and answers; can wait for them |
| `set_note`, `get_notes` | The group's shared notes board (file ownership, API contracts, decisions) |
| `set_status` | The one-line status shown in the Agents view |
| `publish_confluence` | Propose a Confluence page; you review the diff and the full page, and approving saves it as a draft. Only once `confluence.page_*_cmd` are set |
| `set_ticket` | Take the Jira ticket its work tracks, such as one it just created |
| `ask_<your name>` (e.g. `ask_izz`), `check_answer` | A decision for you, with options. It's `ask_human` when drovr doesn't know your name, and agents started before the rename can still call `ask_human`. |
| `propose_command` | A command for you to approve; returns its output |
| `publish_report` | Save an HTML report to your plans folder; the same title again replaces it (`keep_versions` keeps the old one, only when the human asks) |
| `spawn_worker`, `stop_agent` | Orchestrators only. With `workflow.enabled`, in a group made with it on, `spawn_worker` takes a `stage` and a `model` |
| `handoff` | A stage agent ends its stage; you approve it or send it back. Only with `workflow.enabled`, in a group made with it on |
| `checkpoint` | Any agent writes down where it is (done, left, state, decisions, what's in flight), to continue in a fresh session: when drovr asks, when you press **Checkpoint & restart**, or on its own near its context limit |
| `submit_proposals` | A retro's agent submits its proposals, each with evidence. Only with `workflow.enabled` |
| `report_ready` | A self-improvement builder's work is committed: drovr checks its commits, signs them, pushes its branch and opens the PR with the given title and description. Needs the proposal **building**. Builders only |
| `report_done` | Mark the task finished, with a summary |
| `record_decision` | Record a decision the agent made itself (question, options, choice, why) in the ticket's record. Only with `workflow.enabled` |
| `draft_jira_update` | Draft a Jira comment or status move for you to edit and post. Only with `workflow.enabled` |
| `wait_for_release` | Wait for a release of `owner/repo` and be woken when it's published (see [Releases agents wait for](#releases-agents-wait-for)); `clear` stops waiting. Orchestrators can set a worker's wait with `agent`. Only with `workflow.enabled` |
| `suggest_quick_win` | Report a small problem found outside the agent's task, without fixing it in its PR (see [Quick wins](#quick-wins)). Only with `workflow.enabled` and `quick_wins.enabled`; never for retro agents or self-improvement builders |
| `approve` | The permission prompt used by headless runs (OpenCode's plugin reaches the same check through `drovr hook permission`) |

A self-improvement builder gets only `ask_human`, `set_status`, `report_ready` and `report_done`, plus `approve` as its permission prompt.

## Configuration

drovr reads `~/.config/drovr/config.toml`. Every key is optional, and [`config.example.toml`](config.example.toml) lists them all with their defaults. Settings in the app edits the same file and checks it before saving (**Save** or ⌘S); the effective configuration next to it updates when you save. Changes apply to new agents and lookups right away.

| Key | Default | What it does |
| --- | --- | --- |
| `defaults.backend` | `"headless"` | Preselected backend for new agents: `headless` or `herdr` |
| `defaults.harness` | `"claude"` | Preselected CLI for new agents: `claude`, `opencode` or `codex` |
| `defaults.cost_warning_usd` | `10` | Flag an agent in the app once its runs have cost more than this; `0` turns it off |
| `defaults.copy_on_select` | `true` | Selecting text in an agent's output copies it (`terminal.copy_on_select` covers the terminal) |
| `defaults.cwd` | home folder | Where new agents start when you don't give a directory |
| `defaults.model` | your Claude Code default | Model for agents |
| `defaults.effort` | `""` | Claude Code's `--effort` for its agents; empty for its own default. See [Effort](#effort) |
| `defaults.permission_mode` | `"acceptEdits"` | Claude Code permission mode for agents; OpenCode agents follow it too |
| `defaults.worktrees` | `false` | Give each agent its own `git worktree` on a `drovr/<name>` branch. Only when the working directory is a git repo; an agent started above your repos makes its own. A retro's agent always works in its retro's folder. |
| `defaults.auto_wake` | `true` | Re-prompt idle agents when a message or answer arrives |
| `defaults.max_budget_usd` | `0` (no cap) | Cost cap for each headless Claude Code run |
| `defaults.auto_resume` | `false` | Resume headless runs a reboot or crash interrupted, as soon as drovr notices, instead of waiting for you |
| `defaults.disallowed_tools` | `[]` | Tools agents may never use, e.g. `["Artifact"]` |
| `defaults.instructions` | `[]` | Files added to every agent's system prompt (lead, workers, stages, reviewers, solo; every harness), e.g. a standing-rules skill. Edits apply on the next run. |
| `defaults.your_name` | `""` | What agents call you: "Notes from Izz", "Izz answered #3", and the tool they ask you with, `ask_izz`. Their tool descriptions and instructions use the name instead of "the human". Empty, it's "the human" and `ask_human`, so a config you share names nobody. Agents that learned the tool under an earlier name can still call it. |
| `claude.command`, `claude.extra_args` | `"claude"`, `[]` | How agents are launched |
| `opencode.command`, `opencode.model`, `opencode.agent`, `opencode.extra_args` | `"opencode"`, `""`, `""`, `[]` | How OpenCode agents are launched (OpenCode 2); the model is `provider/model`, and empty ones are OpenCode's defaults. `extra_args` go to headless runs only |
| `opencode.effort`, `codex.effort` | `""` | Those CLIs' effort for their agents: OpenCode's as the model's variant (`model#variant`), Codex's as `model_reasoning_effort` |
| `codex.command`, `codex.model`, `codex.sandbox`, `codex.extra_args` | `"codex"`, `""`, `"workspace-write"`, `[]` | How Codex agents are launched; an empty model is Codex's default |
| `notifications.enabled` | `true` | A macOS notification when something new lands in the Inbox while drovr is in the background |
| `remote.enabled` | `false` | Serve the phone page while the app runs (see [Phone access](#phone-access)) |
| `remote.bind` | `"0.0.0.0:7979"` | The address and port it listens on; a Tailscale address keeps it to your tailnet |
| `remote.token` | `""` | The access token; empty means drovr makes one and keeps it in `remote-token` in its data folder |
| `remote.public_url` | `""` | How your phone reaches the page, for the sign-in link and notifications; empty means `http://<this Mac>.local:<port>` (`https://` with a certificate). With HTTPS, use a name the certificate covers. |
| `remote.ntfy_topic` | `""` | The ntfy topic push notifications go to; empty turns them off |
| `remote.ntfy_server` | `"https://ntfy.sh"` | The ntfy server |
| `remote.ntfy_token_env` | `""` | An environment variable holding an ntfy access token, for a protected topic |
| `remote.push_details` | `true` | Put the agent and the item's title in notifications; `false` says only that something is waiting |
| `remote.tls_cert` | `""` | Serve HTTPS with this certificate and its chain (a PEM file, like Let's Encrypt's `fullchain.pem`); set with `remote.tls_key` |
| `remote.tls_key` | `""` | The certificate's private key (a PEM file, like `privkey.pem`) |
| `workflow.enabled` | `false` | The ticket workflow: each ticket's record, the timeline, `record_decision`, the watcher and Pipeline. Off, drovr works as before (see [The record](#the-record-timeline)) |
| `quick_wins.enabled` | `true` | Offer agents `suggest_quick_win` (also needs `workflow.enabled`; see [Quick wins](#quick-wins)) |
| `quick_wins.large_default` | `"group"` | Which option a large quick win's Inbox item starts on: `"group"` (ticket + group with lead) or `"solo"` (ticket + solo agent) |
| `watch.jql` | your open sprint | The tickets the watcher follows |
| `watch.github_repos` | `[]` | Where to look for their PRs: `owner/repo` or `owner/*` |
| `watch.jira_poll_secs` | `300` | How often the watcher reads Jira. A retro can propose changing it |
| `watch.pr_poll_secs` | `120` | How often it reads PRs (at most 60 while checks run). A retro can propose changing it |
| `watch.gh` | `"gh"` | The GitHub CLI |
| `watch.rules.<rule>` | see [the table](#what-the-watcher-does-about-a-change) | `wake`, `ask` or `ignore` for `ci_failed`, `ci_passed`, `changes_requested`, `new_review`, `ready_for_review`, `conflict`, `approved_green`, `merged`, `pr_closed`, `jira_changed` |
| `watch.lead_copy` | `["ci_passed", "new_review", "conflict", "approved_green", "merged"]` | The PR triggers the group's lead also hears about, as a short status, when another agent owns the PR; `[]` for none |
| `watch.merged_transition` | `""` | When a ticket's PR merges, also draft moving the ticket with this transition (twg: its id) |
| `watch.dispatch_transition` | `""` | When you dispatch a ticket, move it with this transition straight away (twg: the id of the move to In Progress) |
| `jira.comment_cmd`, `jira.transition_cmd` | `""` | How drovr posts Jira drafts you approve (see [Jira drafts](#jira-drafts)) |
| `confluence.page_get_cmd`, `.page_update_cmd`, `.page_create_cmd` | `""` | How drovr reads a Confluence page and saves an agent's page as a draft once you approve it (see [Pages agents write](#pages-agents-write)) |
| `jira.ticket_skill` | `""` | The skill an agent follows to write a ticket for its own task (New agent → **Create a Jira ticket**), e.g. `"~/.claude/skills/ticket-writing/SKILL.md"`; empty asks for a summary, description and acceptance criteria |
| `stages.order` | triage, research, blueprint, build, close | The ticket workflow's stages, in order |
| `stages.models.<stage>` | none | The model a stage's agent runs on (e.g. `stages.models.triage = "claude-haiku-5-5"`); `stages.models.review` is also the model of build reviewers and PR reviewers |
| `stages.efforts.<stage>` | none | The effort a stage's agent runs at (e.g. `stages.efforts.blueprint = "xhigh"`) |
| `effort.<prefix>` | none | Effort by model, by prefix of the model id (the longest prefix wins; an OpenCode `provider/` in front is ignored), over each CLI's effort |
| `context.limit_percent` | `60` | Every agent writes a checkpoint and starts fresh once its context passes this share of its model's window; at most `90`, `0` turns it off |
| `context.limit_tokens` | `150000` | …or this many tokens, whichever comes first; `0` turns it off. Before `[context]` this was `stages.build_checkpoint_tokens`, which is still read when `context.limit_tokens` isn't set |
| `context.warn_at_percent_of_limit` | `80` | Warn the agent mid-turn this far toward its limit |
| `context.stages.<stage>.limit_percent`, `.limit_tokens`, `.warn_at_percent_of_limit` | none | A ticket stage's own budget; what it leaves out comes from `[context]`. Both limits `0` means that stage is never interrupted. Agents with no stage use `[context]` |
| `context.windows.<prefix>` | none | Your own context windows, by prefix of the model id (the longest prefix wins), over models.dev's. The CLI's own figure still wins. OpenCode's `provider/` in front of an id (`openai/gpt-6.2-sol`) is ignored when the whole id doesn't match |
| `stages.build_checkpoint_usd` | `15` | The build stage also checkpoints once its session has cost this much; `0` turns it off |
| `stages.tidy_on_close` | `true` | Remove stopped stage agents when the last stage's handoff is approved |
| `stages.review` | `false` | Pair each build agent with a reviewer that runs alongside it, can't edit files, and proposes diffs to it (see [Reviews alongside the build](#stages)); its model is `stages.models.review` |
| `stages.review_skill` | `""` | A SKILL.md the build reviewers and PR reviewers follow, e.g. `"~/.claude/skills/code-review/SKILL.md"`; empty, they review on their own |
| `retro.model` | `""` | The retro agent's model; empty for the default |
| `retro.effort` | `""` | The retro agent's effort; empty for its model's or its CLI's |
| `retro.skills_dir` | `"~/.claude/skills"` | Where approved skill proposals are written |
| `retro.hide_decided` | `true` | Hide a ticket from the retro picker once you've decided every proposal of its retros, until there's new work on it |
| `self_improve.source_dir` | `""` | Your drovr checkout. Retros may read it, and a `drovr_change` is built from its `origin/main` and published to its `origin`, which must be on GitHub. Empty turns `drovr_change` off (see [Self-improvement](#self-improvement)) |
| `self_improve.model` | `""` | The builder's model; empty for Claude Code's default |
| `self_improve.effort` | `""` | The builder's effort; empty for Claude Code's default (your `[effort]` and `defaults.effort` don't apply to it) |
| `self_improve.max_budget_usd` | `10` | The most one builder run may spend (`--max-budget-usd`); `defaults.max_budget_usd` doesn't apply to it |
| `self_improve.git_email` | `""` | The builder's commit email, set in its folder and drovr's publish clone only |
| `self_improve.signing_key` | `""` | The key drovr signs the builder's commits with, outside the sandbox: a path to an SSH key, or a GPG key id. Pushed commits are always signed |
| `self_improve.signing_format` | `"ssh"` | `ssh` or `openpgp` (git's `gpg.format`). Signing happens outside the sandbox, so `openpgp` works as it does for your own commits |
| `self_improve.claude_config_dir` | `"~/.local/share/drovr/self-improve/claude"` | The builder's own Claude Code config, apart from your work login. Each builder gets `<claude_config_dir>/<name>`, on top of a `settings.json` you may keep here. The personal key isn't here: it's in the Keychain, saved from Settings |
| `permissions.auto_allow` | read-only tools, `WebSearch` and `mcp__drovr__*` | Tools headless agents use without asking; a trailing `*` matches a prefix. `Tool(glob)` allows a tool only for files the glob matches, e.g. `Write(~/.claude/plans/**)`: `~` is your home, `*` matches within one path segment, `**` any number of them, relative paths are from the agent's folder, and every file a call touches (each one in a patch) must match. `WebFetch` asks in the Inbox: with `Read` allowed too, an agent misled by text in a ticket, page or Slack message could otherwise send your files to any URL. Add it back if you accept that. |
| `permissions.wait_seconds` | `900` | How long a permission request waits for you before it's denied |
| `orchestrator.auto_spawn` | `true` | Start workers without asking first |
| `orchestrator.max_workers` | `6` | Maximum number of workers per group |
| `commands.timeout_seconds` | `600` | Time limit for commands you approve |
| `reports.dir` | `"~/.claude/plans"` | Where reports are saved and listed |
| `reports.archive_after_days` | `0` | Move plans whose newest file is older than this many days into `<reports.dir>/archive/`, whole and never deleted; `0` turns it off. Runs daily and from Settings → **Clean up now**. A group's folder, `retros`, `archive` symlinks and anything starting with `.` stay. A retro can propose changing it |
| `inbox.keep_days` | `0` | Remove resolved Inbox items older than this many days, except an answer its agent hasn't received yet; `0` turns it off |
| `datadog.pup` | `false` | Agents query Datadog with `pup`: read-only pup commands run without asking (with `--read-only` added), writes come to the Inbox (see [Datadog](#datadog)) |
| `datadog.site` | `""` | Your Datadog site if it isn't US1, e.g. `"us5.datadoghq.com"`; passed to agents and lookups as `DD_SITE` |
| `review.slack_channels` | `[]` | Channels to watch for GitHub PR links, e.g. `["#sre-reviews"]` (see [Review PRs from Slack and GitHub](#review-prs-from-slack-and-github)) |
| `review.github_teams` | `[]` | Teams whose review requests to follow, as `org/team` |
| `review.poll_secs` | `600` | How often to look; `0` turns it off. Finding PRs needs a channel or a team; removing closed reviewers doesn't |
| `review.auto_dispatch` | `false` | Start a reviewer without asking |
| `review.remove_when_closed` | `true` | Remove a reviewer that isn't working, and its worktree, once its PR merges or closes |
| `review.repos_dir` | `""` | Where your local clones live, as `<repos_dir>/<repo>`; empty means `defaults.cwd` |
| `review.owners` | `[]` | Only review PRs in these GitHub orgs or users; empty is any |
| `memory.dir` | `""` | An auto memory folder every Claude Code agent reads, wherever it works; leads and solo agents write it, and workers send what's worth keeping to their lead (see [Shared memory](#shared-memory)). Empty: Claude Code's own memory per project |
| `[herdr]` | herdr's documented CLI | The herdr command templates (see below) |
| `jira`, `confluence`, `slack` | `provider = "agent"` | How lookups reach each service (see below) |
| `jira.default_query` | your open tickets | The JQL the Jira view lists when its search box is empty. Jira only: Confluence and Slack don't use it |
| `agent_queries.harness` | `""` | The CLI that runs lookups: `claude` or `opencode`. Empty follows `defaults.harness`. Codex can't run them yet |
| `agent_queries.model` | not set | The model lookups run on, as that CLI writes it. Not set: `haiku` on Claude Code, `opencode.model` on OpenCode. Empty: the CLI's own default. A retro can propose changing it |
| `agent_queries.effort` | not set | How hard lookups think. Not set: `low` on Claude Code, which skips thinking, and none on OpenCode, which takes it as the model's variant (`model#low`). Empty: none |
| `agent_queries.timeout_seconds` | `180` | How long a lookup may take |
| `terminal.shell` | `""` | The terminal's shell; empty means `$SHELL`, else `/bin/zsh`. It always runs as a login shell. |
| `terminal.font_family`, `.font_size` | `""`, `13` | The terminal's font; empty means the app's monospace font. Set a Nerd Font such as `"MesloLGS NF"` if your prompt (powerlevel10k, starship) uses its symbols. |
| `terminal.option_as_meta` | `false` | Option sends Esc+, like iTerm2's "Esc+" setting, for Option-arrow word jumps in zsh |
| `terminal.copy_on_select` | `true` | Selecting text in the terminal copies it, like iTerm2 |
| `agent_queries.auto_allow` | `[]` | Extra tools lookups may use, beyond the read-only MCP tools drovr recognizes by name |
| `agent_queries.servers` | `[]` (any) | MCP servers whose read-only tools lookups may use, matched as part of the name (`atlassian` matches `claude_ai_Atlassian`) |

### Jira, Confluence and Slack lookups

By default, lookups go through the MCP servers your agent CLI already has: drovr starts a one-shot run that uses them and answers in JSON.

- **CLI:** lookups run on `defaults.harness`, or on `agent_queries.harness` when it's set. That CLI needs its own Slack, Jira or Confluence MCP servers: one connected in Claude Code isn't available in OpenCode (`opencode mcp list` shows what is). `opencode.agent` and `opencode.extra_args` don't apply to lookups.
- **Codex can't run lookups yet:** drovr has no way to check each of its tool calls. With `defaults.harness = "codex"`, set `agent_queries.harness` to `"claude"` or `"opencode"`. Before `agent_queries.harness` existed, lookups always ran on Claude Code.

- **Model:** on Claude Code, lookups use Haiku whatever model your agents use, because fetching and formatting tickets doesn't need a large model, and a large one is many times slower at it. On OpenCode they use `opencode.model`. Set `agent_queries.model` to pick another, written as that CLI takes it: Claude Code doesn't know OpenCode's `provider/model` ids, nor OpenCode `haiku`.
- **Progress:** while a lookup runs, drovr shows what it's doing ("Calling searchJiraIssuesUsingJql") and how long it's taken, with a **Cancel** button.
- **Timeout:** a lookup gives up after `agent_queries.timeout_seconds`.
- **Log:** the last lookup's full output is saved to `~/.local/share/drovr/last-lookup.jsonl`.

Lookups run with no one to answer permission prompts, so drovr answers them itself, for MCP servers of any name:

- **Allowed:** tools whose names only read, such as `searchJiraIssuesUsingJql`, `getAccessibleAtlassianResources` and `slack_read_channel`.
- **Denied:** anything that writes, such as `createJiraIssue` or `slack_send_message`. A lookup can never change a ticket or post a message. Also denied: tools that can reach any web address (fetchers, browsers, scrapers, such as `mcp__fetch__fetch`), because a lookup reads text anyone can write and could be talked into sending what it read to an address in it.
- **Only some servers:** set `agent_queries.servers`, e.g. `["atlassian", "slack"]`, and lookups use only those servers' read-only tools.
- **Your additions:** if a read-only tool you rely on is denied because of its name, add it to `agent_queries.auto_allow`.
- **Don't add `Bash`:** a lookup reads text anyone can write in Slack or Jira, and with `auto_allow = ["Bash"]` that text could talk it into running any shell command, unattended.
- **On OpenCode:** a small plugin drovr writes for each lookup asks `drovr hook lookup-permission` before every tool call, and refuses the call when drovr can't answer. Every tool is refused by default, as for agents, so if the plugin doesn't load nothing runs, and drovr stops the lookup. OpenCode's edit tools are always refused, and lookups can't read your files.

If you later get API access, each source can switch `provider`:

| provider | how |
| --- | --- |
| `agent` (default) | your Jira / Confluence / Slack MCPs |
| `rest` | Atlassian Cloud REST or the Slack Web API, with `base_url`, `email`, and a token from the env var named by `token_env` |
| `command` | any CLI that prints JSON, through `get_cmd` / `search_cmd` templates with `{key}`, `{id}` or `{query}` |

With `command`, Jira reads Jira's own JSON and twg's (with or without `-o json`); see [Pipeline](#pipeline-the-watcher) for the twg templates. Confluence and Slack read only drovr's own shape: a page is `{id, title, space, url, excerpt, body}`, so twg's Confluence output doesn't work for lookups yet. (Pages agents write use twg through their own templates; see [Pages agents write](#pages-agents-write).)

### herdr command templates

The `[herdr]` keys are command templates. Values substituted into `{placeholders}` are shell-quoted for you.

| Key | Default |
| --- | --- |
| `command` | `herdr`: the herdr binary, which `{herdr}` stands for in the others |
| `split` | `{herdr} pane split --current --direction right --cwd {cwd} --no-focus` |
| `agent_pane` | `{herdr} tab create --cwd {cwd} --label {name} --no-focus`: opens the pane an agent starts in |
| `list` | `{herdr} pane list`: finds the focused pane (see below) |
| `start` | `{herdr} agent start {name} --kind {kind} --pane {pane} --timeout 60000 -- {args}`: `{kind}` is `claude` or `opencode`. A template that still says `--kind claude` gets the agent's kind in its place. |
| `run` | `{herdr} pane run {pane} {cmd}` |
| `prompt` | `{herdr} agent prompt {target} {text}` |
| `read` | `{herdr} agent read {target} --source recent-unwrapped --lines {lines}` |
| `get` | `{herdr} agent get {target}` |
| `focus` | `{herdr} agent focus {target}` |
| `stop` | `{herdr} pane close {pane}` |

Each agent starts in its own herdr tab, named after it, so it gets the full width and your focus stays where it is. To put agents side by side instead, set `agent_pane` to a `pane split` template, though each split halves the width that's left. `split` opens the panes you ask for, with **Run in herdr pane** and **Open in herdr**, next to your focused pane.

herdr's `--current` only works inside one of its own panes. When drovr wasn't started from a herdr pane, it runs the template against herdr's focused pane instead, so herdr has to be running. A template without `--current` runs as written.

If your herdr version takes different arguments, edit these templates instead of the code.

### Environment variables

| Variable | What it does |
| --- | --- |
| `DROVR_CONFIG` | Use another config file |
| `DROVR_HOME` | Use another state folder (default `~/.local/share/drovr`) |
| `DROVR_BIN` | Path to the `drovr` CLI that agents run (default: the copy bundled in the app) |
| `DROVR_KEEP_PATH` | Keep the PATH drovr was launched with instead of asking your login shell (the common folders, such as `/opt/homebrew/bin`, are still added) |
| `DROVR_AGENT` | Set by drovr inside each agent's process; you don't set this |

## Files and data

| What | Where |
| --- | --- |
| Config | `~/.config/drovr/config.toml` |
| State (agents, messages, inbox, notes) | `~/.local/share/drovr/drovr.db` |
| Each agent's run logs, prompts and MCP config | `~/.local/share/drovr/agents/<name>/` |
| Worktrees (if `defaults.worktrees`) | `~/.local/share/drovr/worktrees/<name>/` |
| Self-improvement builders' folders, kept after a build | `~/.local/share/drovr/self-improve/worktrees/<branch>/` |
| drovr's publish clone, where it signs and pushes builds | `~/.local/share/drovr/self-improve/publish/` |
| A builder's caches, removed when its build ends | `~/.local/share/drovr/self-improve/cache/<name>/` |
| A builder's Claude Code config | `<self_improve.claude_config_dir>/<name>/` |
| The personal API key | the macOS Keychain, service `drovr-self-improve`, account `drovr` |
| The phone page's access token (if `remote.token` is empty) | `~/.local/share/drovr/remote-token` |
| Reports | `~/.claude/plans/` (`<group>/` for groups) |
| A ticket's record | `~/.claude/plans/<group>/<TICKET>/ledger.jsonl` (`~/.claude/plans/<TICKET>/` for a solo agent) |
| Saved theme | `~/Library/Application Support/com.drovr.cockpit/session.json` (the app's identifier is `com.drovr.cockpit`; before 1.0.0 it was `com.drovr.app`, and drovr moves that folder's contents over on first launch) |

**Removing an agent** deletes its folder under `agents/`. It leaves its worktree, its branch, its reports and its tickets' records in place.

## CLI

Everything in the app is also scriptable with the `drovr` CLI, from a shell, a herdr pane or a herdr plugin:

```sh
drovr ls                                  # agents and their state
drovr dispatch SRE-3253 to pay-api        # hand a ticket to an existing group's lead
drovr inbox && drovr answer 7 "24h"       # see and answer what's waiting on you
drovr adopt <session-id> my-agent         # continue a Claude Code (or OpenCode ses_…) session as a drovr agent
drovr new --harness opencode fix-ci ~/code/api "Make CI green"   # an OpenCode agent
drovr new --harness codex fix-ci ~/code/api "Make CI green"   # a Codex agent
drovr cleanup --dry-run                   # what archiving old plans and pruning the Inbox would do
drovr review https://github.com/o/r/pull/7   # start a read-only reviewer for a PR
drovr review poll                         # look now for PRs to review
drovr wait api o/lib v1.13.0              # correct the release an agent waits for
drovr checkpoint pay-api-lead             # have an agent checkpoint and continue in a fresh session
drovr config                              # where drovr reads its config and keeps its data
drovr remote                              # the phone page's sign-in link and QR code
```

The full command list, with examples and the workflows they fit into, is in **[USAGE.md](USAGE.md#cli-reference)**.

## Building, signing and CI

```sh
cd app
pnpm tauri build --bundles app dmg   # unsigned → target/release/bundle/macos/drovr.app and bundle/dmg/
pnpm tauri:build:signed              # signed + notarized
```

**The bundled CLI:** the build compiles the `drovr` CLI and bundles it in `drovr.app/Contents/MacOS/`, as a Tauri sidecar. Agents' MCP configs point at that copy.

**Signed builds** work exactly like local-wiki's:

- **Credentials:** your Developer ID certificate and App Store Connect API key, from a git-ignored `.env.signing`. local-wiki's `.env.signing` works as-is.
- **What's signed:** the app and the bundled CLI. The app is then notarized, so Gatekeeper accepts it on any Mac.
- **Docs:** setup and the verification commands are in [docs/signing.md](docs/signing.md).

**Unsigned builds:** a build without credentials is unsigned. Open one the first time with right-click → Open.

**CI:** three workflows, with every action pinned to a full commit SHA.

- **Pull requests** (`.github/workflows/ci.yml`): fast checks on Apple Silicon: core tests, the type-check, the app tests and clippy (any warning fails it), using a debug build and no bundle. Its `check` job is required to merge, with no bypass. A PR that only touches docs skips the job, which counts as passing, and a newer push cancels the run in progress. It also runs on `main`, where it saves the Rust build cache that pull requests restore.
- **Release PR** (`.github/workflows/release-please.yml`): every push to `main` updates a release PR kept by [release-please](https://github.com/googleapis/release-please). It holds the next version, worked out from Conventional Commit messages (`fix:` bumps the patch, `feat:` the minor, `feat!:` or `BREAKING CHANGE:` the major, or the minor before 1.0), the new `CHANGELOG.md` entry, and that version in `tauri.conf.json`, `package.json`, the three `Cargo.toml` files, `Cargo.lock` and this README. Commits of other types (`docs:`, `chore:`, `ci:`) don't make a release on their own. The built-in token's PRs don't trigger CI, so the workflow starts CI on the release PR itself, which skips `check` there: the PR only bumps versions and the changelog, and everything in it was tested when it merged. The release build still compiles and verifies the app after the release PR merges.
- **Releases** (`.github/workflows/release.yml`): merging the release PR tags it and creates the GitHub Release, then this workflow builds a signed, notarized `drovr.app` and `.dmg`, verifies them, and attaches the `.dmg` to that release. The release is titled `drovr-<version>`. It's the only way to release: pushing a `v*` tag by hand builds nothing, and a ruleset stops anyone moving or deleting one. The secrets it needs are listed in [docs/signing.md](docs/signing.md#releasing-from-ci).

### Experimental builds

`.github/workflows/experimental.yml` builds a signed, notarized `.dmg` of any branch and publishes it as a GitHub prerelease, so you can try a change before it merges. It doesn't touch release-please, `CHANGELOG.md` or `v*` tags.

```sh
gh workflow run experimental.yml -f branch=<branch>
```

- **Where it runs:** always from `main`, because the `release` environment only allows `main`. The `branch` input is only what gets built, and the build uses the exact commit the branch pointed at when the run started.
- **Version:** `<base>-experimental.<run number>`, where `<base>` is the version in the branch's `tauri.conf.json`. It's stamped into the runner's checkout at build time and never committed. The app's bundle version (`CFBundleVersion`) is the run number.
- **Tag and title:** the tag is `experimental-<base>.<run number>` and the release is titled `drovr-<version>`, like a real release. The notes start with the branch and short commit it was built from, then list the changes since the last `v*` tag reachable from the branch.
- **Prerelease:** it's marked as a prerelease and is never "Latest". Nothing deletes old ones: remove a release and its tag by hand when you're done with it.

## Development

```
crates/drovr-core    state, engine, MCP server, sources, reports, review
crates/drovr-cli     the `drovr` binary (MCP server, run hook, scripting)
app/src              Svelte UI (views in src/lib/components/)
app/src/lib/themes.json   the themes: colors and lettering
app/src-tauri        Tauri shell: commands, menu, themes.rs; icons/ (icon.svg is the source)
scripts/             build-signed.sh
docs/                signing.md, screenshots, icon
USAGE.md             commands and workflows
```

**The app icon** is a shepherd's crook over a small flock of agents. To change it, edit `app/src-tauri/icons/icon.svg`, export it as a 1024×1024 PNG, and run `pnpm tauri icon <png>` in `app/`. That command also writes Android and iOS icons; delete those folders, since this is a macOS app. Copy the SVG to `app/static/drovr.svg` for the sidebar.

```sh
cargo test -p drovr-core          # core tests
cd app && pnpm check              # type-check the UI
cargo test -p drovr-app           # app tests (build the frontend first: cd app && pnpm build)
```

Repo rules, also in [CLAUDE.md](CLAUDE.md):

- Always use pnpm, never npm or npx.
- Pin GitHub Actions to commit SHAs, never to floating tags.
- Commit as Izz Noland <izz@linux.com>, with no trailers.
- Keep this README and [USAGE.md](USAGE.md) up to date with the code: a change to behavior, commands, configuration or the UI updates them in the same pull request.

## Troubleshooting

- **"claude: not found" from an app opened in Finder:**
  - **Why it happens:** macOS gives apps a minimal PATH. drovr loads PATH from your login shell (`$SHELL -l -i`) at startup, waiting up to 5 seconds.
  - **If your shell setup is slow or prints prompts:** set `claude.command` to an absolute path, e.g. `/opt/homebrew/bin/claude`.
- **An agent sits in `blocked`:** something of its is waiting in the Inbox. Permission requests are denied automatically after `permissions.wait_seconds`.
- **Every tool an OpenCode agent calls fails with "This non-interactive run cannot ask the user for permission":** drovr's permission plugin didn't load, so OpenCode refused everything. Update OpenCode (checked with 2.5.1), or see its log for why.
- **An agent's status says "auto-wake paused":** the cost guard tripped. Prompt the agent to continue.
- **Jira, Confluence or Slack lookups fail:** try `drovr ask "list my open Jira tickets"`.
  - **If that fails too:** the MCP server isn't available to the lookup CLI (`claude -p` or `opencode run`) from your home folder.
  - **If it names a model or says one doesn't exist:** `agent_queries.model` isn't one the lookup CLI knows. The error says which CLI and model it used; set `agent_queries.harness` and `agent_queries.model` to match.
  - **If it says a tool isn't allowed:** drovr didn't recognize the tool as read-only. Add its full name, e.g. `mcp__atlassian__getJiraIssue`, to `agent_queries.auto_allow`.
- **An agent can't publish a claude.ai artifact:** it's running headless, and `claude -p` doesn't have the artifact tools. See [Sharing a report as a claude.ai artifact](#sharing-a-report-as-a-claudeai-artifact).
- **herdr panes don't start:** check that herdr is running. A new pane's shell gets 15 seconds to reach its prompt, so if drovr says the pane wasn't ready, look for a slow shell startup. If they still fail, run the `start` template from `config.example.toml` by hand in a herdr pane, with an agent name and pane ID, and adjust the template to match what your herdr version accepts.
- **A report shows blank:** it must be a complete HTML file. Click **Open in browser** to see what the browser makes of it.

## Security

Please report vulnerabilities privately, not in an issue: see [SECURITY.md](SECURITY.md).

## License

[MIT](LICENSE) © 2026 Izz Noland

**drovr → About drovr** shows the version and the copyright line, with the license. **Help → drovr on GitHub** opens this repository. The copyright line is `bundle.copyright` in `app/src-tauri/tauri.conf.json`, and a test keeps it in step with `LICENSE`.
