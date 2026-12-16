import { cleanSshCommand, listKeychainMoves, type KeychainMove } from '$lib/tauri/commands';
import type { Tab } from '$lib/tauri/types';

/** Mirror TerminalPane's launch precedence. A local auto-resume directory
 * overrides even a saved SSH session. Reattached PTYs never need a handoff. */
export function restoreSshCommand(tab: Pick<Tab, 'auto_resume_enabled' | 'auto_resume_cwd' |
  'auto_resume_ssh_command' | 'restore_ssh_command' | 'hive_role'>): string | null {
  if (tab.hive_role) return null;
  if ((tab.auto_resume_enabled ?? true) && (tab.auto_resume_ssh_command || tab.auto_resume_cwd)) {
    return tab.auto_resume_ssh_command;
  }
  return tab.restore_ssh_command ? cleanSshCommand(tab.restore_ssh_command) : null;
}

/** Inspect metadata only. The normal handoff still checks the current account,
 * host policy, token and expiry, including if inspection itself fails. */
export async function pendingRestoreMove(commands: (string | null | undefined)[]): Promise<KeychainMove | null> {
  const ssh = [...new Set(commands.filter((cmd): cmd is string => !!cmd))];
  if (!ssh.length) return null;
  const rows = await listKeychainMoves(true, ssh);
  return rows.find(row => row.kind === 'setup') ?? null;
}
