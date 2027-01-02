/** A slow answer some page needs (the system's sounds, the shells installed on Windows), asked for
 *  once per Preferences window, the first time that page opens: opening the window waits on none
 *  of them. Visits share one answer, a failed one is asked again next time. */
export function lookup<T>(ask: () => Promise<T>): () => Promise<T> {
  let asked: Promise<T> | null = null;
  return () => {
    asked ??= ask().catch((e) => {
      asked = null;
      throw e;
    });
    return asked;
  };
}
