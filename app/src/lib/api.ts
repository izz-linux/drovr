import { invoke, convertFileSrc } from "@tauri-apps/api/core";
import { openUrl } from "@tauri-apps/plugin-opener";

export type Agent = {
  name: string; group_name: string; role: string; backend: string; harness: string; run_state: string; state: string;
  status: string; cwd: string; session_id: string; pane: string; ticket: string; task: string;
  runs: number; cost_usd: number; pending: number; created: number; updated: number;
  /** Its stage in the ticket workflow (triage, build, …); empty outside it. */
  stage: string;
  /** The model it runs on; empty for the configured default. */
  model: string;
  /** The context its session carries, in tokens, as of the last turn or step. */
  context_tokens: number;
  /** Its model's context window in tokens; 0 when unknown. */
  context_window: number;
  /** The context its current session started with. */
  context_baseline: number;
  /** Its context budget and warning line in tokens; null when the limits are off. */
  context_limit: number | null;
  context_warn: number | null;
  /** Its checkpoint is waiting for you to restart it (herdr leads and solo agents). */
  restart_pending: boolean;
  /** Its current session started over the warning line (a big prompt or checkpoint). */
  context_started_high: boolean;
  /** The effort picked for it (or its stage's or job's); empty for the default. */
  effort: string;
  /** The effort it runs at, and where that comes from; empty for its CLI's own. */
  run_effort: string;
  effort_source: "agent" | "effort" | "cli" | "model" | "";
  /** Why its CLI can't take that effort, if it can't. */
  effort_skipped: string | null;
  /** Your messages it hasn't read yet. */
  queued: Message[];
  /** The releases it waits for (wait_for_release, drovr wait). */
  waits: ReleaseWait[];
};
export type ReleaseWait = { agent: string; repo: string; version: string; asked: string; ts: number };
/** Runs and what they cost; `cost` leaves out the `unpriced` ones. */
export type InsightsTotal = { cost: number; runs: number; unpriced: number };
export type InsightsPart = InsightsTotal & { name: string };
export type InsightsWeek = InsightsTotal & { start: number; by_harness: InsightsPart[]; personal_usd: number; retros: number[] };
export type Insights = {
  weeks: InsightsWeek[]; total: InsightsTotal;
  by_stage: InsightsPart[]; by_harness: InsightsPart[]; by_model: InsightsPart[]; by_ticket: InsightsPart[];
  week_average: number | null; retro_average: number | null; weekly_target_usd: number;
  /** What drovr builds spent on the personal key; every other figure leaves it out. */
  personal: InsightsPart;
};
/** How PRs of one size, built by one model, turned out. */
export type ModelRow = {
  size: "small" | "medium" | "large" | "unknown"; model: string; reviewed: boolean; prs: number;
  /** Enough PRs to compare. */
  enough: boolean;
  /** A PR's average cost before rework, and in it. */
  first: number; rework: number; unpriced: number; reworked: number;
  /** Medians; null when nothing says. */
  hours: number | null; rounds: number | null;
};
export type InsightsModels = {
  rows: ModelRow[]; merged: number; whole: number; reworked: number; hours: number | null;
  /** Merged PRs the rows leave out, by why. */
  left_out: Record<string, number>;
};
export type Group = {
  name: string; goal: string; ticket: string; cwd: string; plans_dir: string; created: number;
  /** Created with the ticket workflow on: its lead runs the ticket in stages. */
  workflow: boolean;
};
export type NewGroup = { name: string; goal: string; ticket: string; cwd: string; backend: string; harness: string; plans_dir: string; lead: boolean; model?: string; effort?: string };
export type Defaults = {
  cwd: string; backend: string; harness: string; model: string; codex_model: string; opencode_model: string; permission_mode: string; worktrees: boolean; plans_dir: string; your_name: string;
  notify: boolean; cost_warning_usd: number; copy_on_select: boolean;
  /** workflow.enabled: the ticket record and timeline are on. */
  workflow: boolean;
  /** [review] has a Slack channel or a GitHub team: the PRs view shows. */
  review_enabled: boolean;
  /** jira.ticket_skill: how agents write a ticket for their own task. */
  ticket_skill: string;
};
export type PlansFolder = { name: string; prompts: string[] };
export type Item = {
  id: number; ts: number; agent: string; kind: string; title: string; body: string;
  options: string[]; payload: any; status: string; answer: string; delivered: boolean;
};
/** A PR waiting on your review. `status` is new or dispatched here (the snapshot lists open rows only). */
export type ReviewPr = {
  key: string; url: string; owner: string; repo: string; number: number; title: string; author: string;
  /** `#channel`, or `team org/slug`. */
  source: string; permalink: string; poster: string;
  status: "new" | "dispatched" | "dismissed" | "closed";
  /** Empty while status is dispatched means the reviewer is still starting. */
  agent: string;
  offered_ts: number; decided_ts: number; checked_ts: number;
  pr_state: string;
  /** success | failure | pending | none */
  ci: string;
  review_decision: string;
  /** APPROVED, CHANGES_REQUESTED, COMMENTED or empty. */
  my_review: string;
  draft: boolean;
};
export type Snapshot = { agents: Agent[]; groups: Group[]; inbox: Item[]; recent: Item[]; review_prs: ReviewPr[]; unseen_reports: number; herdr: boolean; codex: boolean; opencode: boolean };
export type ReportFile = { path: string; folder: string; title: string; modified: number; agent: string; summary: string; seen: boolean };
export type Line = { kind: string; text: string };
export type Message = { id: number; ts: number; sender: string; recipient: string; group_name: string; body: string };
/** A ticket with a record (`ledger.jsonl`) in the plans folder. */
/** A ticket's record: `last_retro` is when its last retro started (0 for never), `last_work` its latest event that isn't a retro's. */
export type TicketRecord = { ticket: string; folder: string; path: string; events: number; updated: number; last_retro: number; last_work: number };
/** One event in a ticket's record: `ts`, `at`, `ticket`, `kind`, `agent`, … */
export type RecordEvent = { ts: number; at: string; ticket: string; kind: string; agent?: string; group?: string; role?: string; [k: string]: any };
/** A quick win an agent reported (`win.json`). */
export type QuickWin = {
  id: string; repo: string; checkout: string; key: string; title: string; files: string[];
  problem: string; fix: string; verify: string; notes: string;
  size: "small" | "medium" | "large"; technology: string;
  status: "open" | "dispatched" | "dismissed" | "done";
  found_by: { agent: string; ticket: string; ts: number }[];
  dismiss_reason: string; dispatched_agent: string; dispatched_group: string; ticket: string; ticketed: boolean; pr: string;
  item: number; created: number;
};
/** A ticket in your sprint, as the watcher last saw it. */
export type SprintTicket = {
  key: string; summary: string; status: string; category: string; assignee: string; priority: string; issue_type: string;
  url: string; updated: string; comments: number; last_comment: string;
};
/** A pull request whose title names one of the sprint's tickets. */
export type WatchedPr = {
  url: string; repo: string; number: number; title: string; tickets: string[]; state: string; draft: boolean;
  ci: string; failing: string[]; failing_urls: string[]; review: string; mergeable: string; head: string; updated: string;
};
/** Polling that's waiting on GitHub's API quota: until when (0: it isn't), and whether the last poll was skipped. */
export type Hold = { until: number; paused: boolean };
/** PR review polling: when it last ran, when it last went through cleanly, and what went wrong. */
export type PrStatus = { last_poll: number; since: number; error: string; hold: Hold };
export type WatchState = {
  jira: { at: number; error: string }; github: { at: number; error: string; hold: Hold };
  tickets: Record<string, SprintTicket>; prs: Record<string, WatchedPr>;
};
/** One thing a retro proposes, with its evidence and what you decided. */
export type Proposal = {
  id: string; kind: string; title: string; why: string; evidence: string[]; change: any;
  /** A `drovr_change` moves on to `building`, then `pr_opened` (`result` is
   *  the PR's URL) or `failed` (`result` is why). */
  status: "pending" | "approved" | "dismissed" | "building" | "pr_opened" | "failed"; result: string;
};
/** What's still missing before a `drovr_change` can be approved. */
export type SelfImproveSetup = { ok: boolean; has_key: boolean; missing: string[] };
export type SelfImproveConfig = {
  source_dir: string; model: string; max_budget_usd: number; git_email: string;
  signing_key: string; signing_format: string; claude_config_dir: string;
};
export type SkillRow = { name: string; description: string; linked: boolean; chars: number };
/** Every skill, and what the standing instructions take against the cap. */
export type SkillsOverview = { skills: SkillRow[]; standing: number; cap: number };
/** A ticket a retro can be run on; `runs`, `cost` and `merged` are since its last retro. */
export type RetroTicket = {
  ticket: string; list: "not_covered" | "new_work" | "covered" | "hidden"; retros: number[]; last_work: number;
  runs: number; cost: number; merged: number;
};
export type Retro = { dir: string; tickets: string[]; started: number; agent: string; note: string; proposals: Proposal[] };
export type Note = { key: string; value: string; author: string; ts: number };
export type Ticket = {
  key: string; summary: string; status: string; assignee: string; priority: string; issue_type: string;
  url: string; description: string; comments: string[];
};
export type Page = { id: string; title: string; space: string; url: string; excerpt: string; body: string };
export type SlackMessage = { channel: string; user: string; ts: string; text: string; permalink: string };
export type Change = { path: string; status: string; uncommitted: boolean; is_html: boolean };
export type PushPreview = {
  unavailable: string | null; pushes: boolean; root: string; branch: string; remote: string; remote_branch: string;
  tracking: string | null; assumed_folder: boolean; notices: string[]; summary_line: string; commits: string[]; this_push: string; this_push_note: string | null;
  whole_branch: { base: string; text: string; marked: number[]; commits: number; files: number } | null;
  uncommitted: string | null; uncommitted_note: string | null; pr_summary: { text: string | null; note: string | null } | null;
};
export type Repo = {
  root: string; label: string; summary: string; base: string; changes: Change[]; html: string[];
  /** In a repo every agent's work shares (the plans folder's): the parts this agent worked in. Empty: all of it. */
  scope: string[];
};
export type NewAgent = {
  name: string; group?: string; role?: string; backend?: string; harness?: string; cwd?: string; ticket?: string; task: string;
  /** Start from this existing Claude Code session. */
  resume_session?: string;
  /** Continue in a copy of that session, leaving the original untouched. */
  fork?: boolean;
  /** With no ticket: the agent writes and creates one first (jira.ticket_skill), then takes it. */
  create_ticket?: boolean;
  /** What you want in that ticket. */
  ticket_notes?: string;
  /** The model to run on; empty for the configured default. */
  model?: string;
  /** The effort to run at; empty for the stage's, the model's or the CLI's. */
  effort?: string;
};
/** What a new agent's Effort picker offers: the model's levels (empty: it doesn't reason; null: unknown, type one), and what Default means. */
export type EffortChoices = { levels: string[] | null; default: string; source: "agent" | "effort" | "cli" | "" };
export type ClaudeSession = { id: string; cwd: string; first_prompt: string; modified: number };

export interface CliStatus { installed: boolean; target: string; points_to: string | null; on_path: string | null; shadowed: boolean }

export interface LoginPathInfo { source: "interactive" | "login" | "saved" | "system" | "kept" | "pending"; ms: number; error: string | null; path: string; shell: string }

export const api = {
  snapshot: () => invoke<Snapshot>("snapshot"),
  /** `pane`: a herdr agent's pane as it is on screen, not its session's record. */
  output: (name: string, lines = 600, pane = false) => invoke<Line[]>("agent_output", { name, lines, pane }),
  newAgent: (spec: NewAgent) => invoke<Agent>("new_agent", { spec }),
  createGroup: (spec: NewGroup) => invoke<Agent | null>("create_group", { spec }),
  addLead: (group: string, goal: string, backend: string, harness = "") => invoke<Agent>("add_lead", { group, goal, backend, harness }),
  effortChoices: (harness: string, model: string, stage = "") => invoke<EffortChoices>("effort_choices", { harness, model, stage }),
  defaults: () => invoke<Defaults>("defaults"),
  /** Recent saved sessions of a harness (claude or opencode). */
  sessions: (harness: string) => invoke<ClaudeSession[]>("sessions", { harness }),
  findSession: (id: string, harness: string) => invoke<ClaudeSession | null>("find_session", { id, harness }),
  plansFolders: () => invoke<PlansFolder[]>("plans_folders"),
  readPrompt: (folder: string, file: string) => invoke<string>("read_prompt", { folder, file }),
  prompt: (name: string, text: string) => invoke<string>("prompt_agent", { name, text }),
  /** Stop the agent's run if it has one and deliver queued message `id` now. */
  sendNow: (name: string, id: number) => invoke<string>("send_now", { name, id }),
  /** Take a queued message back before the agent reads it; false if it already has. */
  unqueue: (name: string, id: number) => invoke<boolean>("unqueue", { name, id }),
  stop: (name: string) => invoke<void>("stop_agent", { name }),
  stopGroup: (group: string) => invoke<void>("stop_group", { group }),
  resume: (name: string, text = "") => invoke<string>("resume_agent", { name, text }),
  /** Ask it for a checkpoint now; it continues fresh from it. */
  checkpoint: (name: string) => invoke<string>("checkpoint_agent", { name }),
  /** Continue a herdr lead or solo agent fresh from the checkpoint it wrote. */
  restart: (name: string) => invoke<string>("restart_agent", { name }),
  /** Returns a note about anything left behind (a worktree with uncommitted changes). */
  remove: (name: string) => invoke<string>("remove_agent", { name }),
  removeGroup: (group: string) => invoke<string>("remove_group", { group }),
  attachCommand: (name: string) => invoke<string>("attach_command", { name }),
  openInHerdr: (name: string) => invoke<string>("open_in_herdr", { name }),
  answer: (id: number, answer: string) => invoke<void>("inbox_answer", { id, answer }),
  reject: (id: number, reason: string) => invoke<void>("inbox_reject", { id, reason }),
  termWorkspace: (name: string) => invoke<string>("term_workspace", { name }),
  termSettings: () => invoke<{ font_family: string; font_size: number; option_as_meta: boolean; copy_on_select: boolean; shell: string }>("term_settings"),
  termOpen: (key: string, cwd: string, cols: number, rows: number) => invoke<boolean>("term_open", { key, cwd, cols, rows }),
  termWrite: (key: string, data: string) => invoke<void>("term_write", { key, data }),
  termResize: (key: string, cols: number, rows: number) => invoke<void>("term_resize", { key, cols, rows }),
  termMark: (key: string) => invoke<number>("term_mark", { key }),
  termSince: (key: string, mark: number, max: number) => invoke<string>("term_since", { key, mark, max }),
  /** Force-stop the terminal's foreground job; false if nothing was running. */
  termStopJob: (key: string) => invoke<boolean>("term_stop_job", { key }),
  termClose: (key: string) => invoke<void>("term_close", { key }),
  markRan: (id: number, note: string) => invoke<void>("inbox_mark_ran", { id, note }),
  dismiss: (id: number) => invoke<void>("inbox_dismiss", { id }),
  prDispatch: (key: string) => invoke<void>("pr_dispatch", { key }),
  prDismiss: (key: string) => invoke<void>("pr_dismiss", { key }),
  /** A forced poll: look for new PRs and refresh the open ones now. */
  prRefresh: () => invoke<void>("pr_refresh"),
  prStatus: () => invoke<PrStatus>("pr_status"),
  runCommand: (id: number, target: string, command: string) => invoke<string>("run_command", { id, target, command }),
  bus: (group: string) => invoke<{ messages: Message[]; notes: Note[] }>("bus", { group }),
  send: (to: string, group: string, body: string) => invoke<void>("send_message", { to, group, body }),
  jiraSearch: (query: string) => invoke<Ticket[]>("jira_search", { query }),
  jiraGet: (key: string) => invoke<Ticket>("jira_get", { key }),
  dispatch: (ticket: Ticket, mode: string, name: string, cwd: string, backend: string, harness: string, notes: string, group = "", target = "", model = "", effort = "") =>
    invoke<Agent>("dispatch_ticket", { ticket, mode, name, cwd, backend, harness, notes, group, target, model, effort }),
  confluenceSearch: (query: string) => invoke<Page[]>("confluence_search", { query }),
  confluenceGet: (id: string) => invoke<Page>("confluence_get", { id }),
  cancelLookups: () => invoke<number>("cancel_lookups"),
  slackSearch: (query: string) => invoke<SlackMessage[]>("slack_search", { query }),
  ask: (question: string) => invoke<string>("ask", { question }),
  review: (name: string) => invoke<{ cwd: string; repos: Repo[] }>("review", { name }),
  diff: (root: string, path: string, scope: string[] = []) => invoke<string>("review_diff", { root, path, scope }),
  pushPreview: (command: string, cwd: string, namedCwd: boolean) =>
    invoke<PushPreview>("push_preview", { command, cwd, namedCwd }),
  pushGithubMoved: (root: string, branch: string, tracking: string | null) =>
    invoke<boolean | null>("push_github_moved", { root, branch, tracking }),
  cliStatus: () => invoke<CliStatus>("cli_status"),
  loginPathInfo: () => invoke<LoginPathInfo>("login_path_info"),
  installCli: () => invoke<string>("install_cli"),
  cleanupNow: () => invoke<{ archived: [string, string][]; inbox_deleted: number; errors: string[] }>("cleanup_now"),
  configInfo: () => invoke<{ path: string; home: string; text: string; effective: string; self_improve: SelfImproveConfig }>("config_info"),
  /** Returns effort levels the config sets that their model doesn't have (it's saved anyway). */
  saveConfig: (text: string) => invoke<string[]>("save_config", { text }),
  remoteInfo: () => invoke<RemoteInfo>("remote_info"),
  reports: () => invoke<{ dir: string; files: ReportFile[] }>("reports"),
  reportSeen: (path: string) => invoke<void>("report_seen", { path }),
  reportsAllSeen: () => invoke<void>("reports_all_seen"),
  openUrl: (url: string) => openUrl(url),
  /** A folder (in Finder) or an HTML page (in your browser), from the plans
   *  folder or a reviewed repo; drovr checks it won't run anything. */
  openPath: (path: string) => invoke<void>("open_path", { path }),
  records: () => invoke<TicketRecord[]>("records"),
  timeline: (ticket: string) => invoke<RecordEvent[]>("timeline", { ticket }),
  quickWins: () => invoke<QuickWin[]>("quick_wins"),
  quickWin: (id: string) => invoke<QuickWin>("quick_win", { id }),
  watchState: () => invoke<WatchState>("watch_state"),
  /** Read Jira and GitHub now (can take a while). */
  watchNow: () => invoke<WatchState>("watch_now"),
  startRetro: (tickets: string[], note = "") => invoke<Agent>("start_retro", { tickets, note }),
  retroTickets: () => invoke<RetroTicket[]>("retro_tickets"),
  setRetroHidden: (ticket: string, hidden: boolean) => invoke<void>("set_retro_hidden", { ticket, hidden }),
  retros: () => invoke<Retro[]>("retros"),
  selfImproveStatus: () => invoke<SelfImproveSetup>("self_improve_status"),
  /** Saves the key to the Keychain; nothing reads it back. */
  setPersonalKey: (key: string) => invoke<void>("set_personal_key", { key }),
  skillsOverview: () => invoke<SkillsOverview>("skills_overview"),
  insightsModels: (from: number, to: number) => invoke<InsightsModels>("insights_models", { from, to }),
  /** `bounds`: the starts of the weeks, and the end of the last. */
  insights: (bounds: number[]) => invoke<Insights>("insights", { bounds }),
  /** Approve (and apply) or dismiss a proposal; returns what approving did. */
  decideProposal: (dir: string, id: string, approve: boolean) => invoke<string>("decide_proposal", { dir, id, approve }),
  /** A preview URL for a local file. `convertFileSrc` encodes the slashes
   *  too, so a page's relative links (`style.css`, `img/chart.png`) resolved
   *  to the protocol's root; only the leading one is encoded here, which the
   *  protocol still reads as an absolute path. */
  fileSrc: (path: string) => convertFileSrc("") + path.split("/").map(encodeURIComponent).join("/").replace(/^\//, "%2F"),
};

/** "GitHub quota low, next check 11:09", or nothing when polling isn't held. */
export function holdText(h: Hold | null | undefined): string {
  if (!h || h.until * 1000 <= Date.now()) return "";
  return `GitHub quota low, next check ${new Date(h.until * 1000).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}`;
}

/** Ticket keys in `text`, uppercased and in order (the same rule drovr's record uses). */
export function ticketsIn(text: string): string[] {
  const keys = (text.match(/(?<![A-Za-z0-9-])[A-Za-z][A-Za-z0-9]+-\d+(?![A-Za-z0-9-])/g) ?? []).map((k) => k.toUpperCase());
  return [...new Set(keys)];
}

export function ago(ts: number): string {
  const s = Math.max(0, Date.now() / 1000 - ts);
  if (s < 60) return `${Math.floor(s)}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m`;
  if (s < 86400) return `${Math.floor(s / 3600)}h`;
  return `${Math.floor(s / 86400)}d`;
}

/** The phone page ([remote] in the config). */
export interface RemoteInfo {
  enabled: boolean;
  /** What the server in this app is doing; empty when it wasn't started. */
  status: string;
  /** The sign-in link, with the token; empty when the page is off. */
  link: string;
  qr_svg: string;
  push: boolean;
}
