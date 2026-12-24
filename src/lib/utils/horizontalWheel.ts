/** What one wheel "line" is worth, for devices that report lines instead of pixels. */
const LINE_PX = 16;

/**
 * How far a horizontal strip (a tab bar) should scroll itself for this wheel event, or null to
 * leave the event to the browser.
 *
 * Only mostly vertical movement is converted, so a plain mouse wheel scrolls the strip. A sideways
 * trackpad swipe is the browser's: every swipe carries a little vertical wobble, and scrolling by
 * that instead of by the swipe made the bar crawl and jump backwards. Once the browser owns a
 * gesture its later events can't be cancelled, and adding their wobble would fight it.
 */
export function stripScrollDelta(
  e: Pick<WheelEvent, 'deltaX' | 'deltaY' | 'deltaMode' | 'cancelable'>,
  pageWidth: number,
): number | null {
  if (!e.cancelable || Math.abs(e.deltaY) <= Math.abs(e.deltaX)) return null;
  const unit = e.deltaMode === 1 ? LINE_PX : e.deltaMode === 2 ? pageWidth : 1;
  return e.deltaY * unit;
}
