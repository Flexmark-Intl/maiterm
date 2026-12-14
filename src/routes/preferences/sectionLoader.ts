/** One cache per Preferences window. Revisiting a section shares its running
 * lookup. A failed probe can be retried by leaving and returning to the section. */
export function sectionLoader(loaders: Record<string, () => Promise<void>>) {
  const started = new Set<string>();
  return async (section: string) => {
    const load = loaders[section];
    if (!load || started.has(section)) return;
    started.add(section);
    try {
      await load();
    } catch {
      started.delete(section);
    }
  };
}
