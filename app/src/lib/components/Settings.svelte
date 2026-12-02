<script lang="ts">
  import { onDestroy, onMount } from "svelte";
  import { api, type CliStatus, type LoginPathInfo, type RemoteInfo, type SelfImproveConfig, type SelfImproveSetup, type SkillsOverview } from "#lib/api.ts";
  import { app, act, toast } from "#lib/state.svelte.ts";
  import { theme, setTheme } from "#lib/theme.svelte.ts";
  import { THEME_SETTINGS, isThemeSetting } from "#lib/themes.ts";

  let info = $state<{ path: string; home: string; text: string; effective: string; self_improve: SelfImproveConfig } | null>(null);
  let text = $state("");

  // The personal key goes to the Keychain; drovr only ever says whether one is set.
  let setup = $state<SelfImproveSetup | null>(null);
  let skills = $state<SkillsOverview | null>(null);
  let key = $state("");
  let savingKey = $state(false);
  const keySet = $derived(setup ? setup.has_key : null);
  function loadSelfImprove() {
    api.selfImproveStatus().then((s) => (setup = s)).catch(() => (setup = null));
    api.skillsOverview().then((s) => (skills = s)).catch(() => {});
  }
  async function saveKey() {
    savingKey = true;
    try {
      await act(() => api.setPersonalKey(key), "Saved to the Keychain.");
    } finally {
      key = "";
      savingKey = false;
      loadSelfImprove();
    }
  }
  const SELF_IMPROVE_KEYS: (keyof SelfImproveConfig)[] = [
    "source_dir", "model", "max_budget_usd", "git_email", "signing_key", "signing_format", "claude_config_dir",
  ];
  const shown = (v: string | number) => (v === "" ? "(empty)" : String(v));

  let remote = $state<RemoteInfo | null>(null);
  let showQr = $state(false);

  let cli = $state<CliStatus | null>(null);
  let installing = $state(false);
  let pathInfo = $state<LoginPathInfo | null>(null);
  const noAnswer = (p: LoginPathInfo) => p.error?.includes("no answer") ?? false;
  const why = (p: LoginPathInfo, what: string) => (noAnswer(p) ? `${what} didn't answer` : `${what} failed`);
  const hint = (p: LoginPathInfo) =>
    noAnswer(p) ? ` Something in your shell's startup file may be waiting for input; run \`${p.shell} -l -i -c 'echo done'\` to see it.` : "";
  function pathLine(p: LoginPathInfo): string {
    const secs = (p.ms / 1000).toFixed(1);
    switch (p.source) {
      case "pending": return "PATH: asking your shell…";
      case "interactive": return `PATH: from your shell (${secs}s)`;
      case "login": return `PATH: from your login profile; ${why(p, "your interactive shell")}${noAnswer(p) ? " in 20s" : ""}${hint(p)}`;
      case "saved": return `PATH: saved from an earlier start; ${why(p, "your shell")}${hint(p)}`;
      case "system": return `PATH: macOS's default; ${why(p, "your shell")} and nothing was saved. Set full paths (watch.gh, opencode.command) or see USAGE.${hint(p)}`;
      case "kept": return "PATH: kept as launched (DROVR_KEEP_PATH)";
      default: return "";
    }
  }
  let pathTimer: ReturnType<typeof setTimeout> | undefined;
  function loadPath() {
    api.loginPathInfo().then((p) => {
      pathInfo = p;
      if (p.source === "pending") pathTimer = setTimeout(loadPath, 2000);
    }).catch(() => {});
  }
  const loadCli = () => api.cliStatus().then((c) => (cli = c)).catch(() => {});
  async function installCli() {
    installing = true;
    try {
      const msg = await act(() => api.installCli());
      if (msg) toast(msg);
    } finally {
      installing = false;
      loadCli();
    }
  }

  async function load() {
    loadCli();
    loadPath();
    loadSelfImprove();
    api.remoteInfo().then((r) => (remote = r)).catch(() => {});
    try {
      info = await api.configInfo();
      text = info.text || "";
    } catch (e) { toast(String(e)); }
  }
  onMount(load);
  onDestroy(() => clearTimeout(pathTimer));

  const dirty = $derived(!!info && text !== (info.text || ""));

  async function save() {
    let warnings: string[] = [];
    const ok = await act(async () => { warnings = await api.saveConfig(text); return true; }, "Saved. New agents and lookups use it immediately.");
    if (ok && warnings.length) toast(`Saved, but check these effort levels:\n${warnings.join("\n")}`);
    // The window's own settings (cost warning, the ticket workflow) too.
    if (ok) api.defaults().then((d) => { app.you = d.your_name; app.defaults = d; }).catch(() => {});
    // Show what the saved file now resolves to.
    if (ok) await load();
  }

  let cleaning = $state(false);
  async function cleanUp() {
    cleaning = true;
    try {
      const out = await act(() => api.cleanupNow());
      if (!out) return;
      const n = out.archived.length;
      const m = out.inbox_deleted;
      const bad = out.errors.length;
      toast(
        `Archived ${n} plan${n === 1 ? "" : "s"} and removed ${m} Inbox item${m === 1 ? "" : "s"}.` +
          (bad ? ` ${bad} problem${bad === 1 ? "" : "s"}: ${out.errors[0]}${bad > 1 ? " (and more)" : ""}` : ""),
      );
    } finally {
      cleaning = false;
    }
  }

  function onKey(e: KeyboardEvent) {
    if ((e.metaKey || e.ctrlKey) && e.key === "s") { e.preventDefault(); if (dirty) save(); }
  }
</script>

<div class="page scroll">
  <h2>Settings</h2>
  <div class="theme">
    <label for="theme-picker">Theme</label>
    <select id="theme-picker" value={theme.setting}
      onchange={(e) => isThemeSetting(e.currentTarget.value) && setTheme(e.currentTarget.value)}>
      {#each THEME_SETTINGS as t}<option value={t.id}>{t.name}</option>{/each}
    </select>
    <span class="muted">Also in View → Theme.</span>
  </div>
  <div class="phone">
    <label for="phone-link">Phone</label>
    {#if remote?.enabled}
      <div class="row">
        <input id="phone-link" readonly value={remote.link} />
        <button onclick={() => navigator.clipboard.writeText(remote!.link).then(() => toast("Copied. It signs a phone in, so keep it private."))}>Copy link</button>
        <button onclick={() => (showQr = !showQr)}>{showQr ? "Hide" : "Show"} QR code</button>
      </div>
      <p class="muted">
        {remote.status ? `The page is ${remote.status}.` : "The page starts when drovr does: restart drovr to start it."}
        Push notifications are {remote.push ? "on" : "off (set remote.ntfy_topic)"}.
      </p>
      <!-- The SVG is drovr's own QR code of the link above. -->
      {#if showQr}<div class="qr">{@html remote.qr_svg}</div>{/if}
    {:else}
      <p class="muted">To check in from your phone, set <code>[remote] enabled = true</code> below and restart drovr. README → Phone access has the rest.</p>
    {/if}
  </div>
  <div class="cli">
    <label for="cli-install">Command line tool</label>
    <div class="row">
      <button id="cli-install" onclick={installCli} disabled={installing}>{installing ? "Installing…" : cli?.installed ? "Reinstall" : "Install"}</button>
      <span class="muted">{cli?.installed ? `Installed at ${cli.target}.` : "Not installed."} Also in the drovr menu → Install Command Line Tool…</span>
    </div>
    {#if cli?.shadowed && cli.on_path}
      <p class="muted">Your shell runs <code>{cli.on_path}</code> first.</p>
    {/if}
  </div>
  <div class="cleanup">
    <div class="row">
      <button onclick={cleanUp} disabled={cleaning || dirty} title={dirty ? "Save first" : ""}>{cleaning ? "Cleaning up…" : "Clean up now"}</button>
    </div>
    <p class="muted">Archives plans whose newest file is older than <code>reports.archive_after_days</code> and removes resolved Inbox items older than <code>inbox.keep_days</code> (0 = off). Also runs daily.</p>
  </div>
  <div class="self-improve">
    <label for="personal-key">Self-improvement</label>
    <p class="muted">An approved <code>drovr_change</code> is built on your personal key, apart from your work login. Set these under <code>[self_improve]</code> in your config.toml below.</p>
    {#if info}
      <dl class="kv">
        {#each SELF_IMPROVE_KEYS as k}<dt><code>{k}</code></dt><dd class:muted={info.self_improve[k] === ""}>{shown(info.self_improve[k])}</dd>{/each}
      </dl>
    {/if}
    <div class="row">
      <input id="personal-key" type="password" autocomplete="off" spellcheck="false" placeholder="Personal Anthropic API key" bind:value={key}
        onkeydown={(e) => e.key === "Enter" && key.trim() && !savingKey && saveKey()} />
      <button onclick={saveKey} disabled={!key.trim() || savingKey}>{savingKey ? "Saving…" : "Save key"}</button>
      <span class="muted">{keySet === null ? "" : keySet ? "A key is set" : "No key set"}</span>
    </div>
    {#if setup && !setup.ok}
      <p class="muted">Still missing:</p>
      <ul class="missing">{#each setup.missing as m}<li>{m}</li>{/each}</ul>
    {/if}
    {#if skills}
      <h4>Skills</h4>
      <p class="muted">Standing instructions take {skills.standing.toLocaleString()} / {skills.cap.toLocaleString()} characters, linked skills included.</p>
      {#if skills.skills.length}
        <table class="skills">
          <thead><tr><th>Skill</th><th></th><th class="num">Size</th></tr></thead>
          <tbody>
            {#each skills.skills as s (s.name)}
              <tr title={s.description}><td>{s.name}</td><td class:muted={!s.linked}>{s.linked ? "linked" : "not linked"}</td><td class="num">{s.chars.toLocaleString()}</td></tr>
            {/each}
          </tbody>
        </table>
      {:else}<p class="muted">No skills in <code>retro.skills_dir</code>.</p>{/if}
    {/if}
  </div>
  {#if pathInfo && pathLine(pathInfo)}
    <p class="muted" title={pathInfo.error ?? pathInfo.path}>{pathLine(pathInfo)}</p>
  {/if}
  {#if info}
    <p class="muted">Config: <code>{info.path}</code> · State and run logs: <code>{info.home}</code></p>
    <div class="cols">
      <div>
        <label for="cfg">Your config.toml (overrides the defaults)</label>
        <textarea id="cfg" rows="28" bind:value={text} spellcheck="false" onkeydown={onKey}></textarea>
        <div class="row" style="margin-top: 8px">
          <button class="primary" disabled={!dirty} onclick={save} title="Save (⌘S)">Save</button>
          {#if dirty}<button onclick={() => (text = info!.text || "")}>Revert</button>{/if}
          <span class="muted">{dirty ? "Unsaved changes. " : ""}Validated before saving.</span>
        </div>
      </div>
      <div>
        <label for="eff">Effective configuration</label>
        <pre id="eff" class="eff">{info.effective}</pre>
      </div>
    </div>
  {/if}
</div>

<style>
  .page { padding: 14px 20px; height: 100%; }
  h2 { margin: 0 0 6px; font-size: 18px; }
  .theme { display: flex; align-items: center; gap: 10px; margin: 6px 0 14px; }
  .theme label { margin: 0; }
  .theme select { width: 200px; }
  .phone { margin: 0 0 14px; max-width: 900px; }
  .phone input { flex: 1; font-family: var(--mono); font-size: 12px; }
  .cli { margin: 0 0 14px; max-width: 900px; }
  .cleanup { margin: 0 0 14px; max-width: 900px; }
  .self-improve { margin: 0 0 14px; max-width: 900px; }
  .self-improve input { flex: 1; font-family: var(--mono); font-size: 12px; }
  .self-improve h4 { margin: 12px 0 4px; font-size: 13px; }
  .kv { display: grid; grid-template-columns: max-content minmax(0, 1fr); gap: 2px 12px; margin: 6px 0 10px; font-size: 12px; }
  .kv dd { margin: 0; font-family: var(--mono); overflow-wrap: anywhere; }
  .missing { margin: 0 0 6px 18px; font-size: 12px; }
  .skills { border-collapse: collapse; font-size: 12px; min-width: 360px; }
  .skills th { color: var(--muted); font-weight: 400; text-align: left; }
  .skills th, .skills td { padding: 3px 12px 3px 0; border-top: 1px solid var(--border); }
  .skills thead th { border-top: none; }
  .num { text-align: right; font-variant-numeric: tabular-nums; }
  .qr { background: #fff; padding: 12px; border-radius: 8px; width: fit-content; }
  .cols { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 1fr); gap: 16px; }
  .eff { background: var(--panel); border: 1px solid var(--border); border-radius: 6px; padding: 10px; max-height: 620px; overflow: auto; margin: 0; }
</style>
