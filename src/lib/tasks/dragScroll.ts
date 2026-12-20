export interface DragScrollRect {
  top: number;
  bottom: number;
  left: number;
  right: number;
}

export interface DragScrollInput {
  clientX: number;
  clientY: number;
  rect: DragScrollRect;
  scrollTop: number;
  scrollHeight: number;
  clientHeight: number;
  /** Distance inside the top/bottom edges where auto-scroll engages (px). */
  edgePx?: number;
  /** Extra margin outside top/bottom edges that scrolls at peak speed (fallback for per-side overrides). */
  overshootPx?: number;
  /** Extra margin above `rect.top` (e.g. panel header height) that scrolls up at peak speed. */
  overshootTopPx?: number;
  /** Extra margin below `rect.bottom` (e.g. panel footer height) that scrolls down at peak speed. */
  overshootBottomPx?: number;
  /** Peak scroll speed in px per second. */
  maxPxPerSec?: number;
}

export const DEFAULT_EDGE_PX = 44;
export const DEFAULT_OVERSHOOT_PX = 40;
export const DEFAULT_MAX_PX_PER_SEC = 520;

/**
 * Signed vertical auto-scroll velocity (px/s) for a scrollable list during a pointer drag.
 * Returns `0` when the container can't scroll in that direction, when the pointer is outside
 * the horizontal bounds or overshoot band, or when the pointer sits in the middle dead zone.
 */
export function computeDragScrollVelocity(input: DragScrollInput): number {
  const {
    clientX,
    clientY,
    rect,
    scrollTop,
    scrollHeight,
    clientHeight,
    edgePx = DEFAULT_EDGE_PX,
    overshootPx = DEFAULT_OVERSHOOT_PX,
    overshootTopPx,
    overshootBottomPx,
    maxPxPerSec = DEFAULT_MAX_PX_PER_SEC,
  } = input;

  const height = rect.bottom - rect.top;
  if (height <= 0 || scrollHeight <= clientHeight + 0.5) return 0;
  if (clientX < rect.left || clientX > rect.right) return 0;

  // Keep a calm middle dead zone even when the panel is very short.
  const edge = Math.min(edgePx, height / 3);
  if (edge <= 0) return 0;

  const topOvershoot = Math.max(0, overshootTopPx ?? overshootPx);
  const bottomOvershoot = Math.max(0, overshootBottomPx ?? overshootPx);

  if (clientY < rect.top + edge && clientY >= rect.top - topOvershoot) {
    if (scrollTop <= 0.5) return 0;
    const t = Math.min(1, Math.max(0, (rect.top + edge - clientY) / edge));
    return -(0.15 + 0.85 * t * t) * maxPxPerSec;
  }

  if (clientY > rect.bottom - edge && clientY <= rect.bottom + bottomOvershoot) {
    const maxScroll = scrollHeight - clientHeight;
    if (scrollTop >= maxScroll - 0.5) return 0;
    const t = Math.min(1, Math.max(0, (clientY - (rect.bottom - edge)) / edge));
    return (0.15 + 0.85 * t * t) * maxPxPerSec;
  }

  return 0;
}
