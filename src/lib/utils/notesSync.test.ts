import { describe, expect, it } from 'vitest';
import {
  NoteSyncController,
  normalizeTabNoteContent,
  holdDraft,
  takeHeldDraft,
  dropHeldDraft,
} from './notesSync';

describe('NoteSyncController', () => {
  it('never flushes when opened cleanly and adopts external updates live', () => {
    const sync = new NoteSyncController('initial note');
    expect(sync.shouldFlush('initial note')).toBe(false);

    // Agent updates the note while user has it open without typing
    const res = sync.receiveFromStore('agent updated note', 'initial note');
    expect(res.applyContent).toBe(true);
    expect(res.content).toBe('agent updated note');
    expect(res.conflict).toBeNull();
    expect(res.cancelPendingSave).toBe(true);

    // Still clean after adopting external content: closing/escaping must NOT write back
    expect(sync.shouldFlush('agent updated note')).toBe(false);
    expect(sync.isDirty('agent updated note')).toBe(false);
    expect(sync.syncedContent).toBe('agent updated note');
  });

  it('ignores repeated external updates that match already-synced content', () => {
    const sync = new NoteSyncController('v1');
    const res = sync.receiveFromStore('v1', 'v1');
    expect(res.applyContent).toBe(false);
    expect(res.conflict).toBeNull();
    expect(sync.shouldFlush('v1')).toBe(false);
  });

  it('consumes own in-flight save echoes without clobbering continued typing', () => {
    const sync = new NoteSyncController('hello');

    // User types "hello world"
    expect(sync.shouldFlush('hello world')).toBe(true);

    // Debounce fires and begins IPC save for "hello world"
    const tok1 = sync.beginSave('hello world');
    expect(sync.shouldFlush('hello world')).toBe(false);

    // While IPC is in flight, user keeps typing "hello world!"
    expect(sync.shouldFlush('hello world!')).toBe(true);

    // First IPC save completes and updates the store prop to "hello world"
    const echo = sync.receiveFromStore('hello world', 'hello world!');
    expect(echo.applyContent).toBe(false);
    expect(echo.conflict).toBeNull();
    // Newer keystrokes remain dirty and ready to save
    expect(sync.shouldFlush('hello world!')).toBe(true);

    sync.settleSave(tok1, 'hello world');
    expect(sync.syncedContent).toBe('hello world');
  });

  it('never leaves dirty stuck true across overlapping or duplicate-content in-flight saves', () => {
    const sync = new NoteSyncController('a');

    // Two rapid edits plus toggleMode() queuing a duplicate-content token
    const tok1 = sync.beginSave('ab');
    const tok2 = sync.beginSave('abc');
    const tok3 = sync.beginSave('abc');
    expect(sync.pendingSaveContent).toBe('abc');
    expect(sync.isDirty('abc')).toBe(false);

    // Even if tok1 fails, tok2/tok3 still cover "abc", so dirty stays false
    sync.failSave(tok1);
    expect(sync.isDirty('abc')).toBe(false);

    // tok2 echoes while tok3("abc") is still in flight
    const echo2 = sync.receiveFromStore('abc', 'abc');
    expect(echo2.applyContent).toBe(false);
    expect(echo2.conflict).toBeNull();
    expect(sync.isDirty('abc')).toBe(false);

    // tok3 completes with identical content (receiveFromStore short-circuits, settleSave cleans up)
    const echo3 = sync.receiveFromStore('abc', 'abc');
    expect(echo3.applyContent).toBe(false);
    sync.settleSave(tok3, 'abc');
    expect(sync.isDirty('abc')).toBe(false);
    expect(sync.shouldFlush('abc')).toBe(false);

    // Next external MCP write syncs live without raising a false conflict
    const ext = sync.receiveFromStore('agent v4', 'abc');
    expect(ext.applyContent).toBe(true);
    expect(ext.content).toBe('agent v4');
    expect(ext.conflict).toBeNull();
  });

  it('surfaces a conflict and blocks auto-save when an external update arrives while dirty', () => {
    const sync = new NoteSyncController('v1');
    expect(sync.shouldFlush('user draft')).toBe(true);

    // Agent writes before the user's 1s debounce fires
    const res = sync.receiveFromStore('agent rewrite', 'user draft');
    expect(res.applyContent).toBe(false);
    expect(res.cancelPendingSave).toBe(true);
    expect(res.conflict).toBe('agent rewrite');
    expect(sync.externalConflict).toBe('agent rewrite');
    // Critical: closing/auto-save MUST NOT overwrite the agent's update while conflicted
    expect(sync.shouldFlush('user draft')).toBe(false);

    // Further typing keeps the conflict banner active and still blocks silent overwrite
    expect(sync.shouldFlush('user draft 2')).toBe(false);

    // User clicks "Load latest" (no racing save -> store already holds "agent rewrite")
    const loaded = sync.acceptExternal('agent rewrite');
    expect(loaded).toEqual({ content: 'agent rewrite', mustPersist: false });
    expect(sync.externalConflict).toBeNull();
    expect(sync.shouldFlush('agent rewrite')).toBe(false);
  });

  it('Load latest persists external content when racing save already overwrote store', () => {
    const sync = new NoteSyncController('A');
    const tokB = sync.beginSave('B');

    // External update "C" arrives while "B" is in flight
    const ext = sync.receiveFromStore('C', 'B');
    expect(ext.conflict).toBe('C');

    // Racing save "B" completes first and overwrites the store with "B"
    const echoB = sync.receiveFromStore('B', 'B');
    expect(echoB.conflict).toBe('C');
    sync.settleSave(tokB, 'B');

    // User clicks "Load latest": store holds "B" != "C", so mustPersist is true
    const acc = sync.acceptExternal('B');
    expect(acc).toEqual({ content: 'C', mustPersist: true });
    expect(sync.externalConflict).toBeNull();

    // Caller persists "C" back to store
    const tokC = sync.beginSave('C');
    const echoC = sync.receiveFromStore('C', 'C');
    expect(echoC.applyContent).toBe(false);
    expect(echoC.conflict).toBeNull();
    sync.settleSave(tokC, 'C');
    expect(sync.syncedContent).toBe('C');
    expect(sync.isDirty('C')).toBe(false);
  });

  it('Load latest before racing save completes queues accepted content behind in-flight save', () => {
    const sync = new NoteSyncController('A');
    const tokB = sync.beginSave('B');

    // External update "C" arrives while "B" is in flight
    const ext = sync.receiveFromStore('C', 'B');
    expect(ext.conflict).toBe('C');

    // User clicks "Load latest" BEFORE tokB resolves: mustPersist is true & tokB stays tracked
    const acc = sync.acceptExternal('C');
    expect(acc).toEqual({ content: 'C', mustPersist: true });
    const tokC = sync.beginSave('C');

    // Stale tokB resolves first and briefly sets store to "B": recognized as superseded echo!
    const echoB = sync.receiveFromStore('B', 'C');
    expect(echoB.applyContent).toBe(false);
    expect(echoB.conflict).toBeNull();
    expect(sync.isDirty('C')).toBe(false);

    // tokC resolves next and restores store to "C"
    const echoC = sync.receiveFromStore('C', 'C');
    expect(echoC.applyContent).toBe(false);
    expect(echoC.conflict).toBeNull();
    sync.settleSave(tokC, 'C');
    expect(sync.syncedContent).toBe('C');
    expect(sync.isDirty('C')).toBe(false);
  });

  it('never rolls back syncedContent when settleSave runs after a newer external write', () => {
    const sync = new NoteSyncController('A');
    const tokB = sync.beginSave('B');

    // External update "C" lands before tick() settles tokB
    sync.receiveFromStore('C', 'B');
    sync.settleSave(tokB, 'C');
    expect(sync.syncedContent).toBe('C');

    const acc = sync.acceptExternal('C');
    expect(acc).toEqual({ content: 'C', mustPersist: false });
    const backToB = sync.receiveFromStore('B', 'C');
    expect(backToB.applyContent).toBe(true);
    expect(backToB.content).toBe('B');
  });

  it('allows explicit keepLocal resolution on conflict', () => {
    const sync = new NoteSyncController('v1');
    sync.receiveFromStore('agent edit', 'user edit');
    expect(sync.shouldFlush('user edit')).toBe(false);

    sync.keepLocal();
    expect(sync.externalConflict).toBeNull();
    expect(sync.shouldFlush('user edit')).toBe(true);
  });

  it('restores dirty automatically if an IPC save fails', () => {
    const sync = new NoteSyncController('v1');
    const tok = sync.beginSave('v2');
    expect(sync.shouldFlush('v2')).toBe(false);

    sync.failSave(tok);
    expect(sync.shouldFlush('v2')).toBe(true);
  });

  it('normalizes whitespace-only tab notes consistently with store null representation', () => {
    expect(normalizeTabNoteContent('   \n\t  ')).toBe('');
    expect(normalizeTabNoteContent('keep me')).toBe('keep me');

    const sync = new NoteSyncController('old');
    const tok = sync.beginSave(normalizeTabNoteContent('   '));
    const echo = sync.receiveFromStore('', normalizeTabNoteContent('   '));
    expect(echo.applyContent).toBe(false);
    expect(echo.conflict).toBeNull();
    expect(sync.shouldFlush(normalizeTabNoteContent('   '))).toBe(false);
    sync.settleSave(tok, '');
  });
});

describe('drafts held across a close under an unresolved conflict', () => {
  it('flags a conflicted draft as unsaved, and a clean or matching buffer as not', () => {
    const sync = new NoteSyncController('A');
    expect(sync.hasUnsavedConflictDraft('A')).toBe(false);
    expect(sync.hasUnsavedConflictDraft('mine')).toBe(false); // dirty, but no conflict: it flushes
    sync.receiveFromStore('agent', 'mine');
    expect(sync.externalConflict).toBe('agent');
    expect(sync.shouldFlush('mine')).toBe(false); // a close would NOT save it
    expect(sync.hasUnsavedConflictDraft('mine')).toBe(true);
    expect(sync.hasUnsavedConflictDraft('agent')).toBe(false);
  });

  it('restores the draft over the stored version with the conflict back up', () => {
    const sync = new NoteSyncController('ignored');
    sync.restoreHeldDraft('mine', 'agent');
    expect(sync.externalConflict).toBe('agent');
    expect(sync.isDirty('mine')).toBe(true);
    // The store prop echoing the same version on mount keeps the conflict
    const res = sync.receiveFromStore('agent', 'mine');
    expect(res.applyContent).toBe(false);
    expect(res.conflict).toBe('agent');
    // Load latest adopts the stored version without another write
    expect(sync.acceptExternal('agent')).toEqual({ content: 'agent', mustPersist: false });
  });

  it('restores without a conflict when the store already matches the draft', () => {
    const sync = new NoteSyncController('');
    sync.restoreHeldDraft('same', 'same');
    expect(sync.externalConflict).toBeNull();
    expect(sync.isDirty('same')).toBe(false);
  });

  it('a held draft is taken once, and can be dropped', () => {
    holdDraft('k1', 'draft');
    expect(takeHeldDraft('k1')).toBe('draft');
    expect(takeHeldDraft('k1')).toBeNull();
    holdDraft('k2', 'draft');
    dropHeldDraft('k2');
    expect(takeHeldDraft('k2')).toBeNull();
  });
});
