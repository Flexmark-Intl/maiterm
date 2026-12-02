import { describe, expect, it } from 'vitest';
import { NoteSyncController, normalizeTabNoteContent } from './notesSync';

describe('NoteSyncController', () => {
  it('never flushes when opened cleanly and adopts external updates live', () => {
    const sync = new NoteSyncController('initial note');
    expect(sync.shouldFlush()).toBe(false);

    // Agent updates the note while user has it open without typing
    const res = sync.receiveFromStore('agent updated note', 'initial note');
    expect(res.applyContent).toBe(true);
    expect(res.content).toBe('agent updated note');
    expect(res.conflict).toBeNull();
    expect(res.cancelPendingSave).toBe(true);

    // Still clean after adopting external content: closing/escaping must NOT write back
    expect(sync.shouldFlush()).toBe(false);
    expect(sync.isDirty).toBe(false);
    expect(sync.syncedContent).toBe('agent updated note');
  });

  it('ignores repeated external updates that match already-synced content', () => {
    const sync = new NoteSyncController('v1');
    const res = sync.receiveFromStore('v1', 'v1');
    expect(res.applyContent).toBe(false);
    expect(res.conflict).toBeNull();
    expect(sync.shouldFlush()).toBe(false);
  });

  it('consumes own in-flight save echoes without clobbering continued typing', () => {
    const sync = new NoteSyncController('hello');

    // User types "hello world"
    sync.markLocalEdit('hello world');
    expect(sync.shouldFlush()).toBe(true);

    // Debounce fires and begins IPC save for "hello world"
    const tok1 = sync.beginSave('hello world');
    expect(sync.shouldFlush()).toBe(false);

    // While IPC is in flight, user keeps typing "hello world!"
    sync.markLocalEdit('hello world!');
    expect(sync.shouldFlush()).toBe(true);

    // First IPC save completes and updates the store prop to "hello world"
    const echo = sync.receiveFromStore('hello world', 'hello world!');
    expect(echo.applyContent).toBe(false);
    expect(echo.conflict).toBeNull();
    // Newer keystrokes remain dirty and ready to save
    expect(sync.shouldFlush()).toBe(true);

    sync.settleSave(tok1, 'hello world');
    expect(sync.syncedContent).toBe('hello world');
  });

  it('does not leave dirty stuck true across overlapping in-flight saves', () => {
    const sync = new NoteSyncController('a');

    // Rapid consecutive saves (e.g. two checkbox clicks or table cell commits)
    sync.markLocalEdit('ab');
    const tok1 = sync.beginSave('ab');
    sync.markLocalEdit('abc');
    const tok2 = sync.beginSave('abc');
    expect(sync.pendingSaveContent).toBe('abc');

    // tok1 echoes while tok2 ("abc") is still in flight
    const echo1 = sync.receiveFromStore('ab', 'abc');
    expect(echo1.applyContent).toBe(false);
    expect(echo1.conflict).toBeNull();
    expect(sync.isDirty).toBe(false);

    // tok2 echoes — controller must return cleanly to !dirty
    const echo2 = sync.receiveFromStore('abc', 'abc');
    expect(echo2.applyContent).toBe(false);
    expect(echo2.conflict).toBeNull();
    expect(sync.isDirty).toBe(false);
    expect(sync.shouldFlush()).toBe(false);

    sync.settleSave(tok1, 'abc');
    sync.settleSave(tok2, 'abc');

    // Next external MCP write must sync live without raising a false conflict
    const ext = sync.receiveFromStore('agent v4', 'abc');
    expect(ext.applyContent).toBe(true);
    expect(ext.content).toBe('agent v4');
    expect(ext.conflict).toBeNull();
  });

  it('surfaces conflict when external update races an in-flight save and never rolls back syncedContent', () => {
    const sync = new NoteSyncController('A');
    sync.markLocalEdit('B');
    const tok = sync.beginSave('B');

    // External update "C" arrives while "B" is still in flight
    const res = sync.receiveFromStore('C', 'B');
    expect(res.applyContent).toBe(false);
    expect(res.conflict).toBe('C');
    expect(sync.syncedContent).toBe('C');

    // If tick() settles tok while store is still "C", syncedContent must NOT roll back to "B"
    sync.settleSave(tok, 'C');
    expect(sync.syncedContent).toBe('C');

    // A later external update back to "B" must still be noticed (not dropped as a no-op)
    sync.acceptExternal();
    const backToB = sync.receiveFromStore('B', 'C');
    expect(backToB.applyContent).toBe(true);
    expect(backToB.content).toBe('B');
  });

  it('surfaces a conflict and blocks auto-save when an external update arrives while dirty', () => {
    const sync = new NoteSyncController('v1');
    sync.markLocalEdit('user draft');
    expect(sync.shouldFlush()).toBe(true);

    // Agent writes before the user's 1s debounce fires
    const res = sync.receiveFromStore('agent rewrite', 'user draft');
    expect(res.applyContent).toBe(false);
    expect(res.cancelPendingSave).toBe(true);
    expect(res.conflict).toBe('agent rewrite');
    expect(sync.externalConflict).toBe('agent rewrite');
    // Critical: closing/auto-save MUST NOT overwrite the agent's update while conflicted
    expect(sync.shouldFlush()).toBe(false);

    // Further typing keeps the conflict banner active and still blocks silent overwrite
    sync.markLocalEdit('user draft 2');
    expect(sync.shouldFlush()).toBe(false);
    expect(sync.externalConflict).toBe('agent rewrite');

    // User clicks "Load latest"
    const loaded = sync.acceptExternal();
    expect(loaded).toBe('agent rewrite');
    expect(sync.externalConflict).toBeNull();
    expect(sync.shouldFlush()).toBe(false);
  });

  it('allows explicit keepLocal resolution on conflict', () => {
    const sync = new NoteSyncController('v1');
    sync.markLocalEdit('user edit');
    sync.receiveFromStore('agent edit', 'user edit');
    expect(sync.shouldFlush()).toBe(false);

    sync.keepLocal();
    expect(sync.externalConflict).toBeNull();
    expect(sync.shouldFlush()).toBe(true);
  });

  it('restores dirty state if an IPC save fails', () => {
    const sync = new NoteSyncController('v1');
    sync.markLocalEdit('v2');
    const tok = sync.beginSave('v2');
    expect(sync.shouldFlush()).toBe(false);

    sync.failSave(tok, 'v2');
    expect(sync.shouldFlush()).toBe(true);
  });

  it('clears dirty when user reverts back to synced content', () => {
    const sync = new NoteSyncController('original');
    sync.markLocalEdit('original x');
    expect(sync.shouldFlush()).toBe(true);

    sync.markLocalEdit('original');
    expect(sync.shouldFlush()).toBe(false);
  });

  it('normalizes whitespace-only tab notes consistently with store null representation', () => {
    expect(normalizeTabNoteContent('   \n\t  ')).toBe('');
    expect(normalizeTabNoteContent('keep me')).toBe('keep me');

    const sync = new NoteSyncController('old');
    sync.markLocalEdit(normalizeTabNoteContent('   '));
    const tok = sync.beginSave(normalizeTabNoteContent('   '));
    const echo = sync.receiveFromStore('', normalizeTabNoteContent('   '));
    expect(echo.applyContent).toBe(false);
    expect(echo.conflict).toBeNull();
    expect(sync.shouldFlush()).toBe(false);
    sync.settleSave(tok, '');
  });
});
