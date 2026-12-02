/**
 * Dirty-tracked external synchronization controller for NotesPanel (tab & workspace notes).
 *
 * Why this exists:
 * Previously, NotesPanel copied workspace notes into local `wsValue` once on open and never
 * synced subsequent external updates (e.g. MCP `writeWorkspaceNote`), while unconditionally
 * saving `wsValue` on auto-save timers, Escape, Close, Back-to-list, and Preview/Edit toggle.
 * Opening a note while an agent edited it silently clobbered the agent's changes with old text.
 * Tab notes had a narrower form of the same bug: external updates re-triggered the debounced
 * auto-save effect and Close/Escape saved even when untouched.
 *
 * With this controller:
 * - Only explicit user edits mark the buffer dirty and arm the save timer.
 * - Clean buffers adopt external store updates immediately without scheduling a save.
 * - Our own in-flight saves are matched on echo so continued typing never triggers a false
 *   conflict or gets clobbered.
 * - If an external update arrives while the user has unsaved local edits, auto-save is cancelled
 *   and a conflict state is surfaced so neither side is silently overwritten.
 */

export interface SaveToken {
  id: number;
  content: string;
}

export interface ExternalSyncResult {
  /** Replace the local editor buffer with `content`. */
  applyContent: boolean;
  content: string;
  /** Cancel any pending debounced auto-save timer. */
  cancelPendingSave: boolean;
  /** Non-null when an external update arrived while local edits were unsaved. */
  conflict: string | null;
}

export function normalizeTabNoteContent(content: string): string {
  return content.trim() ? content : '';
}

export class NoteSyncController {
  private lastSyncedContent: string;
  private dirty = false;
  private conflict: string | null = null;
  private inFlight: SaveToken[] = [];
  private nextTokenId = 1;

  constructor(initialContent: string) {
    this.lastSyncedContent = initialContent;
  }

  get isDirty(): boolean {
    return this.dirty;
  }

  get externalConflict(): string | null {
    return this.conflict;
  }

  get syncedContent(): string {
    return this.lastSyncedContent;
  }

  /** Latest content currently being persisted by an in-flight local save, if any. */
  get pendingSaveContent(): string | null {
    return this.inFlight.length > 0 ? this.inFlight[this.inFlight.length - 1].content : null;
  }

  /** Reset state when switching to a different note or reopening from the store. */
  reset(content: string): void {
    this.lastSyncedContent = content;
    this.dirty = false;
    this.conflict = null;
    this.inFlight = [];
  }

  /** Record a user edit to the local buffer (pass normalized store representation). */
  markLocalEdit(normalizedLocalContent: string): void {
    if (this.conflict !== null) {
      this.dirty = true;
      return;
    }
    this.dirty = normalizedLocalContent !== this.lastSyncedContent || this.inFlight.length > 0;
  }

  /** True only when there are unsaved local edits and no unresolved external conflict. */
  shouldFlush(): boolean {
    return this.dirty && this.conflict === null;
  }

  /** Begin persisting `normalizedContent`; returns a token for `settleSave` / `failSave`. */
  beginSave(normalizedContent: string): SaveToken {
    const token: SaveToken = { id: this.nextTokenId++, content: normalizedContent };
    this.inFlight.push(token);
    this.dirty = false;
    return token;
  }

  /**
   * Clean up an in-flight token after Svelte has flushed its microtask effects.
   * Pass the store's current content so `lastSyncedContent` is never rolled back if a newer
   * external write already moved the store past `token.content` before `tick()` resolved.
   */
  settleSave(token: SaveToken, currentStoreContent: string): void {
    const idx = this.inFlight.findIndex(t => t.id === token.id);
    if (idx !== -1) {
      this.inFlight.splice(idx, 1);
      if (currentStoreContent === token.content) {
        this.lastSyncedContent = token.content;
      }
    }
  }

  /** Restore dirty state if the IPC save failed so the user's edit is not silently lost. */
  failSave(token: SaveToken, normalizedLocalContent: string): void {
    this.inFlight = this.inFlight.filter(t => t.id !== token.id);
    if (normalizedLocalContent !== this.lastSyncedContent) {
      this.dirty = true;
    }
  }

  /**
   * Process a content value observed from the store prop.
   * `normalizedLocalContent` should use the same normalization as `incoming`.
   */
  receiveFromStore(incoming: string, normalizedLocalContent: string): ExternalSyncResult {
    if (incoming === this.lastSyncedContent) {
      return {
        applyContent: false,
        content: normalizedLocalContent,
        cancelPendingSave: false,
        conflict: this.conflict,
      };
    }

    // Consume echo of one of our own in-flight saves without clobbering newer typing.
    const matchIdx = this.inFlight.findIndex(t => t.content === incoming);
    if (matchIdx !== -1) {
      this.inFlight.splice(0, matchIdx + 1);
      this.lastSyncedContent = incoming;
      const latestPending = this.pendingSaveContent;
      if (normalizedLocalContent === incoming && latestPending === null) {
        this.dirty = false;
      } else if (
        !this.dirty &&
        normalizedLocalContent !== incoming &&
        latestPending !== normalizedLocalContent
      ) {
        this.dirty = true;
      }
      return {
        applyContent: false,
        content: normalizedLocalContent,
        cancelPendingSave: false,
        conflict: this.conflict,
      };
    }

    // Genuine external update (e.g. MCP agent write).
    this.lastSyncedContent = incoming;

    if (normalizedLocalContent === incoming && this.inFlight.length === 0) {
      this.dirty = false;
      this.conflict = null;
      return {
        applyContent: false,
        content: incoming,
        cancelPendingSave: true,
        conflict: null,
      };
    }

    if (!this.dirty && this.conflict === null && this.inFlight.length === 0) {
      return {
        applyContent: true,
        content: incoming,
        cancelPendingSave: true,
        conflict: null,
      };
    }

    // User has unsaved or in-flight local edits — surface conflict and block auto-save overwrite.
    this.conflict = incoming;
    return {
      applyContent: false,
      content: normalizedLocalContent,
      cancelPendingSave: true,
      conflict: incoming,
    };
  }

  /** User chose "Load latest": discard local edits and adopt the latest external version. */
  acceptExternal(): string {
    const latest = this.conflict ?? this.lastSyncedContent;
    this.lastSyncedContent = latest;
    this.dirty = false;
    this.conflict = null;
    this.inFlight = [];
    return latest;
  }

  /** User chose "Keep mine": clear conflict and mark dirty so caller can immediately save. */
  keepLocal(): void {
    this.conflict = null;
    this.dirty = true;
  }
}
