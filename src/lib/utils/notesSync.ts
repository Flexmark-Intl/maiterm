/**
 * Dirty-tracked external synchronization controller for NotesPanel (tab & workspace notes).
 *
 * Invariant: `isDirty(local)` is derived directly from `local !== targetContent`, where
 * `targetContent` is the latest in-flight local save's content if any save is in flight, or
 * `lastSyncedContent` otherwise. Because `dirty` is never stored as a separate mutable flag,
 * overlapping saves, failed saves, mode toggles, and revert-to-original edits can never leave
 * `dirty` out of sync with the editor buffer.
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
  /** Non-null when an external update arrived while local edits were unsaved or in flight. */
  conflict: string | null;
}

export interface AcceptExternalResult {
  content: string;
  /**
   * True when a racing in-flight local save either already overwrote the store or is still in
   * flight to overwrite it — caller must persist `content` via `beginSave(content)` so the
   * accepted external version wins in FIFO IPC order instead of being silently reverted.
   */
  mustPersist: boolean;
}

export function normalizeTabNoteContent(content: string): string {
  return content.trim() ? content : '';
}

/**
 * Human drafts held across a close while an external-update conflict was unresolved.
 *
 * Under a conflict nothing auto-saves (that would overwrite the agent's write), so leaving the
 * editor — a tab switch remounts the panel, closing it, opening another workspace note — would
 * otherwise drop the human's typing silently. The draft is held here (in memory, keyed by note)
 * and the conflict comes back when that note is opened again, so neither side is lost.
 */
const heldDrafts = new Map<string, string>();

export function holdDraft(key: string, local: string): void {
  heldDrafts.set(key, local);
}

/** Take (and forget) a held draft for `key`, if one is waiting. */
export function takeHeldDraft(key: string): string | null {
  const draft = heldDrafts.get(key);
  if (draft === undefined) return null;
  heldDrafts.delete(key);
  return draft;
}

export function dropHeldDraft(key: string): void {
  heldDrafts.delete(key);
}

export class NoteSyncController {
  private lastSyncedContent: string;
  private conflict: string | null = null;
  private inFlight: SaveToken[] = [];
  private nextTokenId = 1;

  constructor(initialContent: string) {
    this.lastSyncedContent = initialContent;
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

  /** Content that will be stored once all currently in-flight local saves complete. */
  private get targetContent(): string {
    return this.pendingSaveContent ?? this.lastSyncedContent;
  }

  /** Derived: true iff the local buffer diverges from what is synced or already in flight. */
  isDirty(normalizedLocalContent: string): boolean {
    return normalizedLocalContent !== this.targetContent;
  }

  /** True only when there are unsaved local edits and no unresolved external conflict. */
  shouldFlush(normalizedLocalContent: string): boolean {
    return this.conflict === null && this.isDirty(normalizedLocalContent);
  }

  /** Reset state when switching to a different note or reopening from the store. */
  reset(content: string): void {
    this.lastSyncedContent = content;
    this.conflict = null;
    this.inFlight = [];
  }

  /**
   * True when leaving the editor now would lose the human's text: a conflict is unresolved
   * (so no flush will run) and the buffer differs from the stored version.
   */
  hasUnsavedConflictDraft(normalizedLocalContent: string): boolean {
    return this.conflict !== null && normalizedLocalContent !== this.lastSyncedContent;
  }

  /**
   * Reopen with a held draft over `storeContent`: the store's version is synced, and the draft
   * stands as unsaved local edits in conflict with it (unless the two now agree).
   */
  restoreHeldDraft(normalizedDraft: string, storeContent: string): void {
    this.reset(storeContent);
    this.conflict = normalizedDraft === storeContent ? null : storeContent;
  }

  /** Begin persisting `normalizedContent`; returns a token for `settleSave` / `failSave`. */
  beginSave(normalizedContent: string): SaveToken {
    const token: SaveToken = { id: this.nextTokenId++, content: normalizedContent };
    this.inFlight.push(token);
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

  /** Remove a failed save token; `isDirty(local)` automatically reflects unsaved edits. */
  failSave(token: SaveToken): void {
    this.inFlight = this.inFlight.filter(t => t.id !== token.id);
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

    // Consume echo of one of our own in-flight saves without clobbering newer typing or
    // dismissing an existing conflict surfaced while it was in flight.
    const matchIdx = this.inFlight.findIndex(t => t.content === incoming);
    if (matchIdx !== -1) {
      this.inFlight.splice(0, matchIdx + 1);
      this.lastSyncedContent = incoming;
      return {
        applyContent: false,
        content: normalizedLocalContent,
        cancelPendingSave: false,
        conflict: this.conflict,
      };
    }

    // Check dirty BEFORE advancing `lastSyncedContent` so we know whether the user had
    // unsaved edits relative to the previous synced/in-flight state.
    const hadLocalEdits = this.isDirty(normalizedLocalContent) || this.inFlight.length > 0;

    // Genuine external update (e.g. MCP agent write).
    this.lastSyncedContent = incoming;

    if (normalizedLocalContent === incoming && this.inFlight.length === 0) {
      this.conflict = null;
      return {
        applyContent: false,
        content: incoming,
        cancelPendingSave: true,
        conflict: null,
      };
    }

    if (!hadLocalEdits && this.conflict === null) {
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

  /**
   * User chose "Load latest": discard local edits and adopt the latest external version.
   * Keeps any still-in-flight local save tokens intact so their stale echoes are recognized as
   * superseded when `mustPersist` queues the accepted external content right behind them.
   */
  acceptExternal(currentStoreContent: string): AcceptExternalResult {
    const latest = this.conflict ?? this.lastSyncedContent;
    const mustPersist = latest !== currentStoreContent || this.inFlight.length > 0;
    this.conflict = null;
    if (!mustPersist) {
      this.lastSyncedContent = latest;
    }
    return { content: latest, mustPersist };
  }

  /** User chose "Keep mine": clear conflict so caller can immediately persist local edits. */
  keepLocal(): void {
    this.conflict = null;
  }
}
