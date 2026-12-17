/**
 * §6 — handing an SSH tab the active account's identity.
 *
 * One helper shared by every path that starts a remote session, because there are five of them
 * (spawn/restore, reconnect, auto-resume replay, the bridge's live injection, and the manual
 * inject action) and a credential rule that holds in four places out of five is not a rule.
 *
 * All this does is ask Rust, and then say something when the answer is bad. The token itself
 * never reaches this file — see `RemoteTokenPrep`.
 */
import { error as logError, info as logInfo } from '@tauri-apps/plugin-log';
import {
  prepareRemoteAccountToken,
  discardRemoteAccountToken,
  bindRemoteAccount,
  getPtyInfo,
} from '$lib/tauri/commands';
import type { RemoteTokenPrep } from '$lib/tauri/commands';
import { canNotifyTab, dispatch } from '$lib/stores/notificationDispatch';

// One notice per pending Preferences row in this window, even across a long
// restore. Rust still records NotApplied and the reason for every affected tab.
const announcedMoves = new Set<string>();

export function acknowledgeDeferredMove(id: string) {
  announcedMoves.add(id);
}

export function clearMoveNotice(id: string) {
  announcedMoves.delete(id);
}

// One notice per account and reason, not per tab: a locked Keychain during a mass SSH
// reconnect failed every handoff the same way and sent 99 notices (2026-12-17). Re-armed
// when a handoff for that account succeeds. Each tab still records its own miss in Rust.
const announcedMisses = new Set<string>();
const missKey = (who: string | null, detail: string) => `${who ?? ''}\u0000${detail}`;

function clearMisses(who: string | null) {
  const prefix = `${who ?? ''}\u0000`;
  for (const key of announcedMisses) if (key.startsWith(prefix)) announcedMisses.delete(key);
}

/** Say that this host is about to be somebody else. Shared so the wording cannot drift. */
async function announceMiss(
  tabId: string,
  who: string | null,
  where: string | null,
  detail: string,
): Promise<void> {
  const key = missKey(who, detail);
  if (announcedMisses.has(key)) {
    logInfo(`accounts: ${where ?? 'a host'} is not running as ${who ?? 'the active account'} (already announced): ${detail}`);
    return;
  }
  announcedMisses.add(key);
  await dispatch(
    'Agent account not applied',
    `${where ?? 'This host'} is not running as ${who ?? 'the active account'}: ${detail}. ` +
      `The session will use whatever login that host already has. ` +
      `Other SSH tabs that miss the account for the same reason are not announced again until it works.`,
    'error',
    { tabId },
  );
}

/**
 * A token placed on a host, and the two things a caller may do with it.
 *
 * **Placing and using it are separate events, and that is the whole reason this exists.** The
 * push is an ssh round trip, so it is started in parallel with the work that decides whether to
 * inject — otherwise it would sit in front of a tab opening. The consequence is that by the time
 * a caller changes its mind, a standing one-year credential is already on that host's disk, and
 * nothing local can revoke it (§9.4). So a caller that does not `take()` must `abandon()`.
 */
export interface RemoteAccountHandoff {
  /** The fragment to splice into the remote command, or null for "inject nothing". */
  take(): Promise<string | null>;
  /**
   * Give up on it: remove the file from the host, and tell the user this tab is not running as
   * the account they chose. Safe to call after `take()`, and safe to call twice.
   */
  abandon(why: string): Promise<void>;
  /**
   * Take the file back off the host, taken or not, and say nothing: for a command that was
   * built and then NOT typed, so no session exists that could be running as the wrong account.
   */
  retract(): Promise<void>;
}

/**
 * Start placing the active account's token on this tab's ssh host.
 *
 * Returns a handoff even when nothing is placed — a host the account does not cover, the feature
 * switched off, no token minted — in which case both methods are no-ops. Rust answers those
 * without opening a connection, so calling this on every ssh spawn is free.
 *
 * Never throws: a remote session that cannot carry an account is still a remote session the user
 * asked for, and failing the ssh over this would be the wrong trade.
 */
export function beginRemoteAccount(
  tabId: string,
  sshArgs: string,
  /** See `prepareRemoteAccountToken`: true only when the fragment goes into a RUNNING ssh. */
  bindNow = false,
): RemoteAccountHandoff {
  let taken = false;
  let abandoned = false;

  const prep: Promise<RemoteTokenPrep | null> = prepareRemoteAccountToken(tabId, sshArgs, bindNow)
    .then(async (p) => {
      if (p.status === 'ready') clearMisses(p.account_label);
      if (p.status === 'move_required' && p.move_id) {
        if (!announcedMoves.has(p.move_id) && canNotifyTab(tabId)) {
          // Claim before awaiting so simultaneous handoffs do not race.
          announcedMoves.add(p.move_id);
          try {
            await dispatch(
              'SSH setup token needs a Keychain move',
              `SSH tabs using ${p.account_label ?? 'the active account'} may use the host’s existing login. ` +
                'Move the setup token in Preferences → Accounts, then reopen affected SSH sessions.',
              'error',
              { tabId },
            );
          } catch (e) {
            clearMoveNotice(p.move_id);
            logError(`accounts: could not announce pending setup token move: ${e}`);
          }
        }
      } else if (p.status === 'missing_credential' || p.status === 'failed' || p.status === 'move_required') {
        // Announced here rather than at the call site, because this is the §6.1 state: nothing
        // downstream fails, the session just comes up as somebody else. If it is not said now it
        // is never said at all.
        await announceMiss(tabId, p.account_label, p.host, p.detail ?? 'the token could not be placed');
      }
      return p;
    })
    .catch((e) => {
      // The command itself failed (a webview teardown mid-spawn, a backend that has gone away).
      // Logged rather than announced: we cannot even name the account or the host here, so there
      // is nothing actionable to say.
      logError(`accounts: could not prepare the remote token for tab ${tabId}: ${e}`);
      return null;
    });

  return {
    async take() {
      const p = await prep;
      if (!p || p.status !== 'ready') return null;
      taken = true;
      logInfo(`accounts: ${p.host} will run as ${p.account_label}`);
      return p.export;
    },

    async abandon(why: string) {
      const p = await prep;
      // Only a `ready` prep put a file on the host, and only an untaken one is unused.
      if (!p || p.status !== 'ready' || taken || abandoned) return;
      abandoned = true;
      // Passing `why` lets Rust emit the tab error badge only when `p.handle` is still current
      // and SSH is still foreground (never clobbering a newer handoff or a local shell prompt).
      if (p.handle) await discardRemoteAccountToken(tabId, sshArgs, p.handle, why).catch(() => {});
      await announceMiss(tabId, p.account_label, p.host, why);
    },

    async retract() {
      const p = await prep;
      if (!p || p.status !== 'ready' || abandoned) return;
      abandoned = true;
      if (p.handle) await discardRemoteAccountToken(tabId, sshArgs, p.handle).catch(() => {});
    },
  };
}

/**
 * The common case: place the token and use it immediately.
 *
 * For callers that build one ssh command and send it — there is no branch between deciding and
 * doing, so there is nothing to abandon.
 */
export function remoteAccountExport(
  tabId: string,
  sshArgs: string,
  bindNow = false,
): Promise<string | null> {
  return beginRemoteAccount(tabId, sshArgs, bindNow).take();
}

/**
 * Bind this tab's account handoff to the ssh maiTerm just typed for it, once that ssh is up.
 *
 * maiLink §14 serves a remote account only for the one ssh process its handoff was bound to, and
 * binding has to happen on an edge the app always sees — this one — never lazily when a phone
 * happens to look, or an ssh that came and went unobserved leaves the record to be claimed by its
 * own Up+Enter re-run. For paths that do not already poll for the ssh (auto-resume replay); the
 * spawn and reconnect polls call `bindRemoteAccount` directly. Never throws.
 */
export async function bindRemoteAccountWhenUp(tabId: string, ptyId: string): Promise<void> {
  for (let i = 0; i < 30; i++) {
    await new Promise(r => setTimeout(r, 500));
    try {
      if ((await getPtyInfo(ptyId)).foreground_command) {
        await bindRemoteAccount(tabId);
        return;
      }
    } catch {
      return; // tab gone
    }
  }
}
