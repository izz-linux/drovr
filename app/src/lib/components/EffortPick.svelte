<script lang="ts">
  import { api, type EffortChoices } from "#lib/api.ts";

  // An agent's effort, picked from its model's own levels (models.dev). Empty
  // is Default: what the config gives. A model that doesn't reason shows
  // nothing; one the catalogue doesn't know takes a typed level.
  let { harness, model = "", stage = "", effort = $bindable(""), id, label = "Effort", compact = false }:
    { harness: string; model?: string; stage?: string; effort?: string; id: string; label?: string; compact?: boolean } = $props();

  let choices = $state<EffortChoices | null>(null);
  $effect(() => {
    const h = harness || "claude", m = model.trim(), s = stage;
    let stale = false;
    // After a pause in typing the model.
    const t = setTimeout(() => {
      api.effortChoices(h, m, s).then((c) => {
        if (stale) return;
        choices = c;
        // A level the new model doesn't have goes back to Default.
        if (effort && c.levels && !c.levels.includes(effort)) effort = "";
      }).catch(() => { if (!stale) choices = null; });
    }, 250);
    return () => { stale = true; clearTimeout(t); };
  });
  const from: Record<string, string> = { agent: "its stage or job", effort: "[effort]", cli: "the CLI's setting" };
  const cli: Record<string, string> = { claude: "Claude Code", opencode: "OpenCode", codex: "Codex" };
  const defaultLabel = $derived(
    choices?.default ? `Default: ${choices.default} (from ${from[choices.source] ?? choices.source})` : `Default: ${cli[harness] ?? "the CLI"}'s own`,
  );
</script>

{#if !(choices?.levels && choices.levels.length === 0)}
  {#if !compact}<label for={id}>{label}</label>{/if}
  {#if choices?.levels}
    <select {id} bind:value={effort} title={compact ? label : undefined} style={compact ? "max-width: 220px" : undefined}>
      <option value="">{defaultLabel}</option>
      {#each choices.levels as level (level)}<option value={level}>{level}</option>{/each}
    </select>
  {:else}
    <input {id} bind:value={effort} placeholder={defaultLabel} title={compact ? label : undefined} style={compact ? "max-width: 220px" : undefined} spellcheck="false" autocomplete="off" />
  {/if}
{/if}
