import type { Agent } from "./api";

/** A token count the way drovr shows it: `950`, `184k`, `1.2M` (as `context::short`). */
export function fmtTokens(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1).replace(/\.0$/, "")}M`;
  if (n >= 1000) return `${Math.floor(n / 1000)}k`;
  return String(n);
}

/** `184k / 1M · 18%`; without a known window, `184k`. */
export function contextLabel(tokens: number, window: number): string {
  if (window <= 0) return fmtTokens(tokens);
  return `${fmtTokens(tokens)} / ${fmtTokens(window)} · ${Math.floor((tokens * 100) / window)}%`;
}

/** Where an agent's context stands against its budget. */
export function contextLevel(a: Agent): "ok" | "warn" | "over" {
  if (a.context_limit != null && a.context_tokens >= a.context_limit) return "over";
  if (a.context_warn != null && a.context_tokens >= a.context_warn) return "warn";
  return "ok";
}

/** The tooltip: the budget, and which setting set it. */
export function contextTitle(a: Agent): string {
  if (a.context_limit == null) return "Context it carries now. No limit: context.limit_percent and context.limit_tokens are 0.";
  return `Context it carries now. Limit ${fmtTokens(a.context_limit)}; warned at ${fmtTokens(a.context_warn ?? 0)}. Set by context.limit_percent and context.limit_tokens, whichever is lower.`;
}
