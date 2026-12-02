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

    sync.settleSave(tok1);
    expect(sync.syncedContent).toBe('hello world');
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
    sync.settleSave(tok);
  });
});
