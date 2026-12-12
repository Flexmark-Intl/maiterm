import type { OverlordTabFacts } from '$lib/tauri/commands';

/** Usage may stay high until the next turn. A completed compaction after
 * delivery also releases the wait, even without a fresh usage sample. */
export function contextBelowOrCompacted(
  facts: Pick<OverlordTabFacts, 'runtime' | 'context_pct' | 'last_compact_ts'> | undefined,
  threshold: number,
  directive: { sentAt: number; baselineCompactTs?: number },
): boolean {
  if (facts?.context_pct !== undefined && facts.context_pct < threshold) return true;
  const boundary = facts?.last_compact_ts;
  if (boundary === undefined) return false;
  if (facts?.runtime === 'codex') {
    return boundary > directive.sentAt && boundary > (directive.baselineCompactTs ?? 0);
  }
  // Antigravity records only whole seconds. Distinguish a new same-second
  // checkpoint from one we already observed before sending the directive.
  return boundary > directive.sentAt || (
    facts?.runtime === 'gemini' &&
    boundary >= Math.floor(directive.sentAt / 1000) * 1000 &&
    boundary !== directive.baselineCompactTs
  );
}
