/** The setting search or a link is taking the human to, for the panes that keep some of their
 *  settings folded away: they open the fold that holds it. Null when nothing is being looked for. */
function createPrefsNav() {
  let wanted = $state<string | null>(null);
  return {
    get wanted() {
      return wanted;
    },
    set wanted(id: string | null) {
      wanted = id;
    },
  };
}

export const prefsNav = createPrefsNav();
