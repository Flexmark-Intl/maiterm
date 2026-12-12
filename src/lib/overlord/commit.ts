/** The first observation establishes a baseline. A replay, missing tail, or
 * older snapshot must never roll it back and re-arm a previously seen commit. */
export function observeCommit(
  seen: Map<string, number>,
  tabId: string,
  timestamp: number | undefined,
  now: number,
): boolean {
  const previous = seen.get(tabId);
  if (previous === undefined) {
    seen.set(tabId, timestamp ?? 0);
    return false;
  }
  if (timestamp === undefined || timestamp <= previous) return false;
  seen.set(tabId, timestamp);
  return now - timestamp < 15 * 60_000;
}
