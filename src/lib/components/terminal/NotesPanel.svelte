<script lang="ts">
  import { workspacesStore } from '$lib/stores/workspaces.svelte';
  import { preferencesStore } from '$lib/stores/preferences.svelte';
  import { onDestroy, tick, untrack } from 'svelte';
  import { Marked, Renderer, type Tokens } from 'marked';
  import { open as shellOpen } from '@tauri-apps/plugin-shell';
  import { scanTables, displayCellText, encodeCellText, type TableSpan } from '$lib/utils/markdownTable';
  import {
    NoteSyncController,
    normalizeTabNoteContent,
    holdDraft,
    takeHeldDraft,
    dropHeldDraft,
  } from '$lib/utils/notesSync';
  import Icon from '$lib/components/Icon.svelte';
  import IconButton from '$lib/components/ui/IconButton.svelte';
  import type { WorkspaceNote } from '$lib/tauri/types';

  interface Props {
    tabId: string;
    workspaceId: string;
    paneId: string;
    notes: string | null;
    notesMode: string | null;
    workspaceNotes: WorkspaceNote[];
    onclose: () => void;
  }

  let { tabId, workspaceId, paneId, notes, notesMode, workspaceNotes, onclose }: Props = $props();

  // Scope is persisted in preferences so it survives app restarts
  const scope = $derived(preferencesStore.notesScope);
  // svelte-ignore state_referenced_locally -- props used as initial values; local state is source of truth after mount
  let value = $state(notes ?? '');
  // svelte-ignore state_referenced_locally
  let mode = $state<'source' | 'render'>((notesMode ?? 'source') as 'source' | 'render');
  let textareaEl = $state<HTMLTextAreaElement | null>(null);
  let saveTimer: ReturnType<typeof setTimeout> | null = null;
  // svelte-ignore state_referenced_locally
  const tabSync = new NoteSyncController(normalizeTabNoteContent(notes ?? ''));
  // svelte-ignore state_referenced_locally
  let lastSyncedTabMode: 'source' | 'render' = (notesMode ?? 'source') as 'source' | 'render';
  let tabConflict = $state<string | null>(null);
  // svelte-ignore state_referenced_locally -- the panel is keyed per tab, so tabId never changes
  const tabDraftKey = `tab:${tabId}`;
  {
    // A draft held when this tab's panel closed under an unresolved conflict comes back with it.
    const held = takeHeldDraft(tabDraftKey);
    if (held !== null) {
      // svelte-ignore state_referenced_locally
      tabSync.restoreHeldDraft(held, normalizeTabNoteContent(notes ?? ''));
      value = held;
      tabConflict = tabSync.externalConflict;
    }
  }

  // Workspace notes state
  let editingNoteId = $state<string | null>(null);
  let wsValue = $state('');
  let wsMode = $state<'source' | 'render'>('source');
  let wsSaveTimer: ReturnType<typeof setTimeout> | null = null;
  const wsSync = new NoteSyncController('');
  let lastSyncedWsMode: 'source' | 'render' = 'source';
  let wsConflict = $state<string | null>(null);
  let deletingNoteId = $state<string | null>(null);
  let confirmingTabClear = $state(false);

  const editingNote = $derived(
    editingNoteId ? workspaceNotes.find(n => n.id === editingNoteId) ?? null : null
  );

  const textareaStyle = $derived(
    `font-family: '${preferencesStore.fontFamily}', monospace; font-size: ${preferencesStore.fontSize}px; white-space: ${preferencesStore.notesWordWrap ? 'pre-wrap' : 'pre'}; overflow-x: ${preferencesStore.notesWordWrap ? 'hidden' : 'auto'};`
  );
  const renderStyle = $derived(
    `font-family: '${preferencesStore.notesFontFamily}', monospace; font-size: ${preferencesStore.notesFontSize}px; word-wrap: ${preferencesStore.notesWordWrap ? 'break-word' : 'normal'};`
  );

  // Notes-local marked instance — the custom renderer must not leak into
  // other marked consumers (changelog modal, editor markdown preview)
  const md = new Marked();
  const renderer = new Renderer();
  let checkboxIndex = 0;
  renderer.checkbox = function({ checked }) {
    const i = checkboxIndex++;
    return `<input type="checkbox" data-index="${i}"${checked ? ' checked=""' : ''}>`;
  };
  // Tag table cells with table/row/col indices so they can be edited in place
  // (mapped back to source byte ranges by scanTables). Row 0 is the header.
  let tableIndex = 0;
  renderer.table = function(token: Tokens.Table) {
    const t = tableIndex++;
    const cellHtml = (cell: Tokens.TableCell, r: number, c: number) => {
      const content = this.parser.parseInline(cell.tokens);
      const type = cell.header ? 'th' : 'td';
      const align = cell.align ? ` align="${cell.align}"` : '';
      return `<${type}${align} data-mdt="${t}" data-mdr="${r}" data-mdc="${c}">${content}</${type}>\n`;
    };
    let header = '<tr>\n';
    token.header.forEach((cell, c) => { header += cellHtml(cell, 0, c); });
    header += '</tr>\n';
    let body = '';
    token.rows.forEach((row, r) => {
      body += '<tr>\n';
      row.forEach((cell, c) => { body += cellHtml(cell, r + 1, c); });
      body += '</tr>\n';
    });
    if (body) body = `<tbody>${body}</tbody>`;
    return `<table>\n<thead>\n${header}</thead>\n${body}</table>\n`;
  };
  md.setOptions({ breaks: true, gfm: true, renderer });

  const renderedHtml = $derived.by(() => {
    checkboxIndex = 0;
    tableIndex = 0;
    const src = scope === 'tab' ? value : wsValue;
    return md.parse(src) as string;
  });

  // Sync external changes to tab notes mode (e.g. from MCP tools)
  $effect(() => {
    const propMode = (notesMode ?? 'source') as 'source' | 'render';
    if (propMode !== lastSyncedTabMode) {
      lastSyncedTabMode = propMode;
      mode = propMode;
    }
  });

  // Sync external changes to tab notes (e.g. from MCP tools) into local state.
  // Never schedules a write-back: clean buffers adopt external updates live; dirty buffers
  // cancel auto-save and surface a conflict banner instead of overwriting either side.
  $effect(() => {
    const propValue = normalizeTabNoteContent(notes ?? '');
    const res = tabSync.receiveFromStore(propValue, normalizeTabNoteContent(untrack(() => value)));
    if (res.cancelPendingSave && saveTimer) {
      clearTimeout(saveTimer);
      saveTimer = null;
    }
    if (res.applyContent) {
      if (editingCell && untrack(() => scope) === 'tab') {
        cancelCellEdit();
      }
      value = res.content;
    }
    tabConflict = res.conflict;
  });

  // Sync external changes to the currently open workspace note (e.g. MCP `writeWorkspaceNote`)
  // even while the user is temporarily viewing the Tab scope, so stale local text can never
  // overwrite an agent's updates when returning or closing.
  $effect(() => {
    const noteId = editingNoteId;
    const note = editingNote;
    if (!noteId) return;
    if (!note) {
      if (wsSaveTimer) {
        clearTimeout(wsSaveTimer);
        wsSaveTimer = null;
      }
      dropHeldDraft(wsDraftKey(noteId));
      wsSync.reset('');
      wsConflict = null;
      editingNoteId = null;
      wsView = 'list';
      return;
    }
    const nextMode = (note.mode ?? 'source') as 'source' | 'render';
    if (nextMode !== lastSyncedWsMode) {
      lastSyncedWsMode = nextMode;
      wsMode = nextMode;
    }
    const res = wsSync.receiveFromStore(note.content, untrack(() => wsValue));
    if (res.cancelPendingSave && wsSaveTimer) {
      clearTimeout(wsSaveTimer);
      wsSaveTimer = null;
    }
    if (res.applyContent) {
      if (editingCell && untrack(() => scope) === 'workspace') {
        cancelCellEdit();
      }
      wsValue = res.content;
    }
    wsConflict = res.conflict;
  });

  // Focus at end of content when entering source mode
  $effect(() => {
    if (scope === 'tab' && mode === 'source' && textareaEl) {
      textareaEl.focus();
      textareaEl.selectionStart = textareaEl.selectionEnd = textareaEl.value.length;
    }
  });

  function clearSaveTimer() {
    if (saveTimer) {
      clearTimeout(saveTimer);
      saveTimer = null;
    }
  }

  function clearWsSaveTimer() {
    if (wsSaveTimer) {
      clearTimeout(wsSaveTimer);
      wsSaveTimer = null;
    }
  }

  function onTabInput() {
    clearSaveTimer();
    if (tabSync.shouldFlush(normalizeTabNoteContent(value))) {
      saveTimer = setTimeout(() => flushTabSave(), 1000);
    }
  }

  function onWsInput() {
    clearWsSaveTimer();
    if (wsSync.shouldFlush(wsValue)) {
      wsSaveTimer = setTimeout(() => flushWsSave(), 1000);
    }
  }

  function flushTabSave(force = false) {
    clearSaveTimer();
    const content = untrack(() => value);
    const normalized = normalizeTabNoteContent(content);
    if (!force && !tabSync.shouldFlush(normalized)) return;
    const token = tabSync.beginSave(normalized);
    void workspacesStore
      .setTabNotes(workspaceId, paneId, tabId, normalized || null)
      .then(() => tick())
      .then(
        () => tabSync.settleSave(token, normalizeTabNoteContent(notes ?? '')),
        () => tabSync.failSave(token)
      );
  }

  function flushWsSave(force = false) {
    clearWsSaveTimer();
    const noteId = untrack(() => editingNoteId);
    if (!noteId) return;
    const content = untrack(() => wsValue);
    if (!force && !wsSync.shouldFlush(content)) return;
    const m = untrack(() => wsMode);
    lastSyncedWsMode = m;
    const token = wsSync.beginSave(content);
    void workspacesStore
      .updateWorkspaceNote(workspaceId, noteId, content, m)
      .then(() => tick())
      .then(
        () => {
          if (editingNoteId === noteId) {
            wsSync.settleSave(token, editingNote?.content ?? content);
          }
        },
        () => {
          if (editingNoteId === noteId) wsSync.failSave(token);
        }
      );
  }

  function acceptExternalConflict() {
    if (scope === 'tab') {
      clearSaveTimer();
      const { content, mustPersist } = tabSync.acceptExternal(normalizeTabNoteContent(notes ?? ''));
      value = content;
      tabConflict = null;
      if (mustPersist) {
        flushTabSave(true);
      }
    } else {
      clearWsSaveTimer();
      const currentStore = editingNote?.content ?? '';
      const { content, mustPersist } = wsSync.acceptExternal(currentStore);
      wsValue = content;
      wsConflict = null;
      if (mustPersist) {
        flushWsSave(true);
      }
    }
  }

  function keepLocalConflict() {
    if (scope === 'tab') {
      tabSync.keepLocal();
      tabConflict = null;
      flushTabSave(true);
    } else {
      wsSync.keepLocal();
      wsConflict = null;
      flushWsSave(true);
    }
  }

  function wsDraftKey(noteId: string): string {
    return `ws:${workspaceId}:${noteId}`;
  }

  /**
   * Under an unresolved conflict no flush runs, so leaving the open workspace note would drop
   * the human's text: hold it, and it returns (with the conflict) when the note is reopened.
   */
  function holdWsDraftIfConflicted() {
    const noteId = untrack(() => editingNoteId);
    const local = untrack(() => wsValue);
    if (noteId && wsSync.hasUnsavedConflictDraft(local)) {
      holdDraft(wsDraftKey(noteId), local);
    }
  }

  onDestroy(() => {
    const localTab = normalizeTabNoteContent(untrack(() => value));
    if (tabSync.hasUnsavedConflictDraft(localTab)) {
      holdDraft(tabDraftKey, localTab);
    }
    holdWsDraftIfConflicted();
    flushTabSave();
    flushWsSave();
    clearSaveTimer();
    clearWsSaveTimer();
  });

  function handleKeydown(e: KeyboardEvent) {
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      if (scope === 'tab') {
        flushTabSave();
      } else if (editingNoteId) {
        holdWsDraftIfConflicted();
        flushWsSave();
        editingNoteId = null;
        wsSync.reset('');
        wsConflict = null;
        wsView = 'list';
        return;
      }
      onclose();
    }
    if (e.key === 'Tab') {
      e.preventDefault();
      const target = e.target as HTMLTextAreaElement;
      const start = target.selectionStart;
      const end = target.selectionEnd;
      if (scope === 'tab') {
        value = value.substring(0, start) + '  ' + value.substring(end);
        onTabInput();
      } else {
        wsValue = wsValue.substring(0, start) + '  ' + wsValue.substring(end);
        onWsInput();
      }
      requestAnimationFrame(() => {
        target.selectionStart = target.selectionEnd = start + 2;
      });
    }
  }

  function toggleMode() {
    if (scope === 'tab') {
      mode = mode === 'source' ? 'render' : 'source';
      lastSyncedTabMode = mode;
      workspacesStore.setTabNotesMode(workspaceId, paneId, tabId, mode);
    } else {
      wsMode = wsMode === 'source' ? 'render' : 'source';
      if (!editingNoteId) return;
      if (wsConflict !== null) {
        // Don't overwrite a conflicting external update just to toggle preview mode, and leave
        // `lastSyncedWsMode` unchanged so a later content update won't spuriously reset `wsMode`.
        return;
      }
      lastSyncedWsMode = wsMode;
      if (wsSync.shouldFlush(wsValue)) {
        flushWsSave();
      } else {
        // Persist the mode change alongside the latest in-flight or synced content so toggling
        // mode while a save is still in flight never regresses to stale store content.
        const latest = wsSync.pendingSaveContent ?? editingNote?.content ?? wsValue;
        const noteId = editingNoteId;
        const token = wsSync.beginSave(latest);
        void workspacesStore
          .updateWorkspaceNote(workspaceId, noteId, latest, wsMode)
          .then(() => tick())
          .then(
            () => {
              if (editingNoteId === noteId) {
                wsSync.settleSave(token, editingNote?.content ?? latest);
              }
            },
            () => {
              if (editingNoteId === noteId) wsSync.failSave(token);
            }
          );
      }
    }
  }

  function currentMode(): 'source' | 'render' {
    return scope === 'tab' ? mode : wsMode;
  }

  // Drag-resize from left edge
  let dragging = $state(false);
  let dragStartX = 0;
  let dragStartWidth = 0;
  let panelEl = $state<HTMLElement | null>(null);

  function handleResizePointerDown(e: PointerEvent) {
    e.preventDefault();
    dragging = true;
    dragStartX = e.clientX;
    dragStartWidth = preferencesStore.notesWidth;
    (e.target as HTMLElement).setPointerCapture(e.pointerId);
  }

  function handleResizePointerMove(e: PointerEvent) {
    if (!dragging) return;
    const delta = dragStartX - e.clientX;
    const paneWidth = panelEl?.parentElement?.clientWidth ?? window.innerWidth;
    const maxWidth = Math.floor(paneWidth * 0.9);
    const newWidth = Math.max(200, Math.min(maxWidth, dragStartWidth + delta));
    preferencesStore.setNotesWidth(newWidth);
  }

  function handleResizePointerUp() {
    dragging = false;
  }

  function handleCheckboxToggle(src: string, idx: number): string {
    let count = 0;
    return src.replace(/- \[([ xX])\]/g, (match, ch) => {
      if (count++ === idx) {
        return ch === ' ' ? '- [x]' : '- [ ]';
      }
      return match;
    });
  }

  function handleRenderClick(e: MouseEvent) {
    const target = e.target as HTMLElement;

    const checkbox = target instanceof HTMLInputElement && target.type === 'checkbox'
      ? target
      : target.closest('li')?.querySelector('input[type="checkbox"]') as HTMLInputElement | null;
    if (checkbox?.dataset.index != null) {
      e.preventDefault();
      const idx = parseInt(checkbox.dataset.index, 10);
      if (scope === 'tab') {
        value = handleCheckboxToggle(value, idx);
        flushTabSave();
      } else {
        wsValue = handleCheckboxToggle(wsValue, idx);
        flushWsSave();
      }
      return;
    }

    const anchor = target.closest('a');
    if (anchor?.href) {
      e.preventDefault();
      shellOpen(anchor.href);
      return;
    }

    const cell = target.closest<HTMLElement>('td[data-mdt], th[data-mdt]');
    if (cell) void clickCell(cell);
  }

  // ---- In-place table cell editing (render mode) ----
  // Cells edit the markdown source surgically: only the bytes of the edited
  // cell's content change, so MCP edits (editTabNotes) stay byte-exact.
  let renderEl = $state<HTMLElement | null>(null);
  // Plain (non-reactive) — the DOM is managed manually while a cell is edited
  let editingCell: { t: number; r: number; c: number; raw: string; el: HTMLElement; prevHtml: string } | null = null;

  function currentSrc(): string {
    return scope === 'tab' ? value : wsValue;
  }

  function commitSrc(next: string) {
    if (scope === 'tab') {
      value = next;
      flushTabSave();
    } else {
      wsValue = next;
      flushWsSave();
    }
  }

  async function clickCell(cellEl: HTMLElement) {
    if (editingCell?.el === cellEl) return;
    const { mdt, mdr, mdc } = cellEl.dataset;
    if (editingCell) void commitCellEdit();
    // A pending commit (from focusout or above) may re-render the table —
    // re-resolve the clicked cell in the fresh DOM before editing it
    await tick();
    const el = renderEl?.querySelector<HTMLElement>(
      `td[data-mdt="${mdt}"][data-mdr="${mdr}"][data-mdc="${mdc}"], th[data-mdt="${mdt}"][data-mdr="${mdr}"][data-mdc="${mdc}"]`
    );
    if (el) startCellEdit(el);
  }

  function startCellEdit(el: HTMLElement) {
    if (editingCell) return;
    const t = Number(el.dataset.mdt);
    const r = Number(el.dataset.mdr);
    const c = Number(el.dataset.mdc);
    if (!Number.isInteger(t) || !Number.isInteger(r) || !Number.isInteger(c)) return;
    const table = scanTables(currentSrc())[t];
    const span = table?.rows[r]?.[c];
    if (!span) return;
    // Structural check: the rendered table must match the scanned one — tables
    // marked finds in nested contexts (blockquotes, lists) shift the indices,
    // in which case editing is silently disabled rather than risking the
    // wrong cell being rewritten.
    const tableDom = el.closest('table');
    if (!tableDom) return;
    if (
      tableDom.querySelectorAll('thead th').length !== table.rows[0].length ||
      tableDom.querySelectorAll('tbody tr').length !== table.rows.length - 1
    ) return;

    const prevHtml = el.innerHTML;
    el.classList.add('cell-editing');
    try {
      el.contentEditable = 'plaintext-only';
    } catch {
      el.contentEditable = 'true';
    }
    el.textContent = displayCellText(span.raw);
    editingCell = { t, r, c, raw: span.raw, el, prevHtml };
    el.focus();
    const range = document.createRange();
    range.selectNodeContents(el);
    const sel = window.getSelection();
    sel?.removeAllRanges();
    sel?.addRange(range);
  }

  function restoreCell(ec: NonNullable<typeof editingCell>) {
    ec.el.removeAttribute('contenteditable');
    ec.el.classList.remove('cell-editing');
    ec.el.innerHTML = ec.prevHtml;
  }

  function cancelCellEdit() {
    const ec = editingCell;
    if (!ec) return;
    editingCell = null;
    restoreCell(ec);
  }

  async function commitCellEdit(move?: 'next' | 'prev') {
    const ec = editingCell;
    if (!ec) return;
    editingCell = null;
    const newRaw = encodeCellText(ec.el.textContent ?? '');
    const src = currentSrc();
    const tables = scanTables(src);
    const span = tables[ec.t]?.rows[ec.r]?.[ec.c];
    if (!span || span.raw !== ec.raw || newRaw === ec.raw) {
      // Unchanged, or the source shifted under us (e.g. an MCP edit) — discard
      restoreCell(ec);
    } else {
      commitSrc(src.slice(0, span.start) + newRaw + src.slice(span.end));
    }
    if (!move) return;
    const target = adjacentCell(tables[ec.t], ec.r, ec.c, move);
    if (!target) return;
    await tick();
    const el = renderEl?.querySelector<HTMLElement>(
      `[data-mdt="${ec.t}"][data-mdr="${target.r}"][data-mdc="${target.c}"]`
    );
    if (el) startCellEdit(el);
  }

  function adjacentCell(table: TableSpan | undefined, r: number, c: number, dir: 'next' | 'prev') {
    if (!table) return null;
    const rows = table.rows;
    if (dir === 'next') {
      if (c + 1 < rows[r].length) return { r, c: c + 1 };
      for (let nr = r + 1; nr < rows.length; nr++) {
        if (rows[nr].length) return { r: nr, c: 0 };
      }
    } else {
      if (c > 0) return { r, c: c - 1 };
      for (let nr = r - 1; nr >= 0; nr--) {
        if (rows[nr].length) return { r: nr, c: rows[nr].length - 1 };
      }
    }
    return null;
  }

  function handleRenderKeydown(e: KeyboardEvent) {
    if (!editingCell) return;
    if (e.key === 'Enter') {
      e.preventDefault();
      e.stopPropagation();
      void commitCellEdit();
    } else if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      cancelCellEdit();
    } else if (e.key === 'Tab') {
      e.preventDefault();
      e.stopPropagation();
      void commitCellEdit(e.shiftKey ? 'prev' : 'next');
    }
  }

  function handleRenderFocusOut(e: FocusEvent) {
    if (editingCell && e.target === editingCell.el) void commitCellEdit();
  }

  function clearTabNotes() {
    clearSaveTimer();
    value = '';
    tabSync.keepLocal();
    tabConflict = null;
    const token = tabSync.beginSave('');
    void workspacesStore
      .setTabNotes(workspaceId, paneId, tabId, null)
      .then(() => tick())
      .then(
        () => tabSync.settleSave(token, normalizeTabNoteContent(notes ?? '')),
        () => tabSync.failSave(token)
      );
    confirmingTabClear = false;
    if (mode === 'render') {
      mode = 'source';
      lastSyncedTabMode = 'source';
      workspacesStore.setTabNotesMode(workspaceId, paneId, tabId, 'source');
    }
  }

  async function moveTabNoteToWorkspace() {
    if (!value.trim()) return;
    const contentToMove = value;
    const modeToMove = mode !== 'source' ? mode : null;
    const created = await workspacesStore.addWorkspaceNote(workspaceId, contentToMove, modeToMove);
    if (!created) return;
    clearSaveTimer();
    if (tabSync.externalConflict !== null) {
      // The human's text now lives in the workspace note; the tab keeps the external version
      // rather than having it cleared out from under the agent that wrote it.
      const { content, mustPersist } = tabSync.acceptExternal(normalizeTabNoteContent(notes ?? ''));
      value = content;
      tabConflict = null;
      if (mustPersist) flushTabSave(true);
      return;
    }
    value = '';
    tabSync.keepLocal();
    tabConflict = null;
    const token = tabSync.beginSave('');
    try {
      await workspacesStore.setTabNotes(workspaceId, paneId, tabId, null);
      await tick();
      tabSync.settleSave(token, normalizeTabNoteContent(notes ?? ''));
    } catch {
      tabSync.failSave(token);
      return;
    }
    if (mode === 'render') {
      mode = 'source';
      lastSyncedTabMode = 'source';
      workspacesStore.setTabNotesMode(workspaceId, paneId, tabId, 'source');
    }
  }

  // Workspace note helpers
  async function openNote(note: WorkspaceNote) {
    holdWsDraftIfConflicted();
    flushWsSave();
    clearWsSaveTimer();
    const m = (note.mode ?? 'source') as 'source' | 'render';
    const held = takeHeldDraft(wsDraftKey(note.id));
    if (held !== null) {
      wsSync.restoreHeldDraft(held, note.content);
    } else {
      wsSync.reset(note.content);
    }
    lastSyncedWsMode = m;
    wsConflict = wsSync.externalConflict;
    editingNoteId = note.id;
    wsValue = held ?? note.content;
    wsMode = m;
    wsView = 'editor';
  }

  async function createNewNote() {
    holdWsDraftIfConflicted();
    flushWsSave();
    clearWsSaveTimer();
    const note = await workspacesStore.addWorkspaceNote(workspaceId, '', null);
    if (note) {
      wsSync.reset('');
      lastSyncedWsMode = 'source';
      wsConflict = null;
      editingNoteId = note.id;
      wsValue = '';
      wsMode = 'source';
      wsView = 'editor';
    }
  }

  async function confirmDeleteNote(noteId: string) {
    dropHeldDraft(wsDraftKey(noteId));
    if (editingNoteId === noteId) {
      clearWsSaveTimer();
      wsSync.reset('');
      wsConflict = null;
      editingNoteId = null;
      wsView = 'list';
    }
    await workspacesStore.deleteWorkspaceNote(workspaceId, noteId);
    deletingNoteId = null;
  }

  function noteTitle(content: string): string {
    // Use the first REAL line as the title — skip hidden HTML-comment markers (e.g. a mesh
    // status marker) so the panel shows the heading, not "<!-- ... -->". Also strip a leading
    // markdown heading hash so "# Foo" / "### Foo" read as "Foo".
    const firstLine = content
      .split('\n')
      .map((l) => l.trim())
      .find((l) => l && !l.startsWith('<!--'))
      ?.replace(/^#+\s*/, '');
    if (!firstLine) return 'Untitled';
    return firstLine.length > 60 ? firstLine.slice(0, 60) + '...' : firstLine;
  }

  function relativeTime(isoDate: string): string {
    const diff = Date.now() - new Date(isoDate).getTime();
    const mins = Math.floor(diff / 60000);
    if (mins < 1) return 'just now';
    if (mins < 60) return `${mins}m ago`;
    const hours = Math.floor(mins / 60);
    if (hours < 24) return `${hours}h ago`;
    const days = Math.floor(hours / 24);
    if (days === 1) return 'yesterday';
    if (days < 30) return `${days}d ago`;
    return new Date(isoDate).toLocaleDateString();
  }

  // Workspace sub-view: 'list' or 'editor'
  let wsView = $state<'list' | 'editor'>('list');

  // Sort workspace notes by most recent first
  const sortedWorkspaceNotes = $derived.by(() => {
    return [...workspaceNotes].sort((a, b) =>
      new Date(b.updated_at).getTime() - new Date(a.updated_at).getTime()
    );
  });

  const showWsList = $derived(scope === 'workspace' && wsView === 'list');
  const showWsEditor = $derived(scope === 'workspace' && wsView === 'editor');

</script>

<div class="notes-panel" bind:this={panelEl} style:width="{preferencesStore.notesWidth}px" style:min-width="{preferencesStore.notesWidth}px">
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div
    class="resize-handle"
    onpointerdown={handleResizePointerDown}
    onpointermove={handleResizePointerMove}
    onpointerup={handleResizePointerUp}
  ></div>
  <div class="notes-header">
    <div class="scope-toggle">
      <button
        class="scope-btn"
        class:active={scope === 'tab'}
        onclick={() => {
          flushWsSave();
          preferencesStore.setNotesScope('tab');
        }}
        title="Tab notes"
      >Tab</button>
      <button
        class="scope-btn"
        class:active={scope === 'workspace'}
        onclick={() => {
          flushTabSave();
          preferencesStore.setNotesScope('workspace');
        }}
        title="Workspace notes"
      >Workspace</button>
    </div>
    <div class="header-actions">
      {#if showWsEditor}
        <IconButton
          tooltip="All workspace notes"
          onclick={() => {
            holdWsDraftIfConflicted();
            flushWsSave();
            editingNoteId = null;
            wsSync.reset('');
            wsConflict = null;
            wsView = 'list';
          }}
        >
          <Icon name="list" />
        </IconButton>
      {/if}
      {#if showWsList}
        <!-- No mode toggle in list view -->
      {:else}
        <IconButton
          tooltip={currentMode() === 'source' ? 'Preview' : 'Edit'}
          active={currentMode() === 'render'}
          onclick={toggleMode}
        >
          {#if currentMode() === 'source'}
            <Icon name="eye" />
          {:else}
            <Icon name="pencil" />
          {/if}
        </IconButton>
      {/if}
      {#if scope === 'tab' && value.trim()}
        <IconButton
          tooltip="Move to workspace notes"
          onclick={moveTabNoteToWorkspace}
        >
          <Icon name="arrow-right" size={14} />
        </IconButton>
        {#if confirmingTabClear}
          <span class="delete-confirm">
            Clear?
            <button class="confirm-yes" onclick={clearTabNotes}>Yes</button>
            <button class="confirm-no" onclick={() => confirmingTabClear = false}>No</button>
          </span>
        {:else}
          <IconButton
            tooltip="Clear notes"
            danger
            onclick={() => confirmingTabClear = true}
          >
            <Icon name="trash" />
          </IconButton>
        {/if}
      {/if}
      <IconButton
        tooltip="Close notes"
        style="font-size: 1.077rem"
        onclick={() => {
          flushTabSave();
          flushWsSave();
          onclose();
        }}
      >&times;</IconButton>
    </div>
  </div>

  {#if (scope === 'tab' && tabConflict !== null) || (showWsEditor && wsConflict !== null)}
    <div class="notes-conflict-banner" role="status">
      <span class="conflict-text">Updated externally while you were editing.</span>
      <div class="conflict-actions">
        <button class="conflict-btn primary" onclick={acceptExternalConflict}>Load latest</button>
        <button class="conflict-btn" onclick={keepLocalConflict}>Keep mine</button>
      </div>
    </div>
  {/if}

  {#if scope === 'tab'}
    {#if mode === 'source'}
      <textarea
        class="notes-textarea"
        bind:value={value}
        bind:this={textareaEl}
        oninput={onTabInput}
        onkeydown={handleKeydown}
        placeholder="Jot down commands, notes, connection details..."
        spellcheck="false"
        style={textareaStyle}
      ></textarea>
    {:else}
      <!-- svelte-ignore a11y_click_events_have_key_events -->
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div
        class="notes-render"
        bind:this={renderEl}
        onclick={handleRenderClick}
        onkeydown={handleRenderKeydown}
        onfocusout={handleRenderFocusOut}
        style={renderStyle}
      >{@html renderedHtml}</div>
    {/if}
  {:else if showWsList}
    <div class="ws-notes-list">
      <button class="new-note-btn" onclick={createNewNote}>+ New Note</button>
      {#each sortedWorkspaceNotes as note (note.id)}
        <div class="ws-note-card">
          <button class="ws-note-content" onclick={() => openNote(note)}>
            <span class="ws-note-title">{noteTitle(note.content)}</span>
            <span class="ws-note-date">{relativeTime(note.updated_at)}</span>
          </button>
          <div class="ws-note-actions">
            {#if deletingNoteId === note.id}
              <span class="delete-confirm">
                Delete?
                <button class="confirm-yes" onclick={() => confirmDeleteNote(note.id)}>Yes</button>
                <button class="confirm-no" onclick={() => deletingNoteId = null}>No</button>
              </span>
            {:else}
              <IconButton tooltip="Delete note" danger onclick={() => deletingNoteId = note.id} style="font-size: 1.077rem">&times;</IconButton>
            {/if}
          </div>
        </div>
      {/each}
    </div>
  {:else if showWsEditor}
    {#if wsMode === 'source'}
      <textarea
        class="notes-textarea"
        bind:value={wsValue}
        oninput={onWsInput}
        onkeydown={handleKeydown}
        placeholder="Write workspace notes..."
        spellcheck="false"
        style={textareaStyle}
      ></textarea>
    {:else}
      <!-- svelte-ignore a11y_click_events_have_key_events -->
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div
        class="notes-render"
        bind:this={renderEl}
        onclick={handleRenderClick}
        onkeydown={handleRenderKeydown}
        onfocusout={handleRenderFocusOut}
        style={renderStyle}
      >{@html renderedHtml}</div>
    {/if}
  {/if}
</div>

<style>
  .notes-panel {
    display: flex;
    flex-direction: column;
    background: var(--bg-medium);
    border-left: 1px solid var(--bg-light);
    position: relative;
  }

  .resize-handle {
    position: absolute;
    top: 0;
    left: -3px;
    width: 6px;
    height: 100%;
    cursor: col-resize;
    z-index: 10;
  }

  .resize-handle:hover,
  .resize-handle:active {
    background: var(--accent);
    opacity: 0.3;
  }

  .notes-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 6px 12px;
    border-bottom: 1px solid var(--bg-light);
    flex-shrink: 0;
  }

  .scope-toggle {
    display: flex;
    gap: 2px;
    background: var(--bg-dark);
    border-radius: 4px;
    padding: 2px;
  }

  .scope-btn {
    font-size: 0.846rem;
    padding: 2px 8px;
    border-radius: 3px;
    color: var(--fg-dim);
    background: transparent;
    transition: background 0.1s, color 0.1s;
    cursor: pointer;
    border: none;
  }

  .scope-btn:hover {
    color: var(--fg);
  }

  .scope-btn.active {
    background: var(--bg-light);
    color: var(--fg);
  }

  .header-actions {
    display: flex;
    align-items: center;
    gap: 4px;
  }


  .notes-textarea {
    flex: 1;
    resize: none;
    background: var(--bg-dark);
    color: var(--fg);
    border: none;
    padding: 12px;
    line-height: 1.5;
    outline: none;
  }

  .notes-textarea::placeholder {
    color: var(--fg-dim);
    opacity: 0.5;
  }

  .notes-render {
    flex: 1;
    overflow-y: auto;
    overflow-x: auto;
    padding: 12px;
    background: var(--bg-dark);
    color: var(--fg);
    line-height: 1.6;
    /* Override the global `user-select: none` so rendered notes can be selected/copied */
    -webkit-user-select: text;
    user-select: text;
    cursor: text;
  }

  .notes-render :global(h1),
  .notes-render :global(h2),
  .notes-render :global(h3),
  .notes-render :global(h4),
  .notes-render :global(h5),
  .notes-render :global(h6) {
    margin: 0.8em 0 0.4em;
    color: var(--fg);
    line-height: 1.3;
  }

  .notes-render :global(h1) { font-size: 1.3em; }
  .notes-render :global(h2) { font-size: 1.15em; }
  .notes-render :global(h3) { font-size: 1.05em; }
  .notes-render :global(h4),
  .notes-render :global(h5),
  .notes-render :global(h6) { font-size: 1em; }

  .notes-render :global(p) {
    margin: 0 0 0.6em;
  }

  .notes-render :global(code) {
    background: var(--bg-light);
    padding: 1px 5px;
    border-radius: 3px;
    font-family: var(--font-family, 'Menlo'), monospace;
    font-size: 0.9em;
  }

  .notes-render :global(pre) {
    background: var(--bg-medium);
    padding: 8px 10px;
    border-radius: 4px;
    overflow-x: auto;
    margin: 0 0 0.6em;
  }

  .notes-render :global(pre code) {
    background: none;
    padding: 0;
  }

  .notes-render :global(ul),
  .notes-render :global(ol) {
    margin: 0 0 0.6em;
    padding-left: 1.5em;
  }

  .notes-render :global(li) {
    margin-bottom: 0.2em;
  }

  .notes-render :global(li:has(> input[type="checkbox"])) {
    list-style: none;
    margin-left: -1.5em;
    cursor: pointer;
  }

  .notes-render :global(input[type="checkbox"]) {
    appearance: none;
    width: 1em;
    height: 1em;
    border: 2px solid var(--fg-dim);
    border-radius: 3px;
    background: transparent;
    vertical-align: middle;
    margin-right: 6px;
    position: relative;
    top: -1px;
    cursor: pointer;
  }

  .notes-render :global(input[type="checkbox"]:checked) {
    background: var(--accent);
    border-color: var(--accent);
  }

  .notes-render :global(input[type="checkbox"]:checked::after) {
    content: '';
    position: absolute;
    left: 50%;
    top: 45%;
    width: 5px;
    height: 9px;
    border: solid var(--bg-dark);
    border-width: 0 2px 2px 0;
    transform: translate(-50%, -60%) rotate(45deg);
  }

  .notes-render :global(blockquote) {
    border-left: 3px solid var(--bg-light);
    margin: 0 0 0.6em;
    padding: 4px 12px;
    color: var(--fg-dim);
  }

  .notes-render :global(a) {
    color: var(--accent);
    text-decoration: none;
  }

  .notes-render :global(a:hover) {
    text-decoration: underline;
  }

  .notes-render :global(hr) {
    border: none;
    border-top: 1px solid var(--bg-light);
    margin: 0.8em 0;
  }

  .notes-render :global(table) {
    border-collapse: collapse;
    margin: 0 0 0.6em;
    font-size: 0.9em;
    white-space: nowrap;
  }

  .notes-render :global(th),
  .notes-render :global(td) {
    border: 1px solid var(--bg-light);
    padding: 4px 8px;
    text-align: left;
  }

  .notes-render :global(th[data-mdt]),
  .notes-render :global(td[data-mdt]) {
    cursor: text;
  }

  .notes-render :global(.cell-editing) {
    outline: 1px solid var(--accent);
    outline-offset: -1px;
    background: var(--bg-dark);
  }

  .notes-render :global(th) {
    background: var(--bg-medium);
    font-weight: 600;
  }

  /* Workspace notes list */
  .ws-notes-list {
    flex: 1;
    overflow-y: auto;
    padding: 8px;
    background: var(--bg-dark);
  }

  .new-note-btn {
    width: 100%;
    padding: 8px;
    margin-bottom: 8px;
    background: transparent;
    color: var(--accent);
    border: 1px dashed var(--bg-light);
    border-radius: 6px;
    font-size: 0.923rem;
    cursor: pointer;
    transition: background 0.1s;
  }

  .new-note-btn:hover {
    background: var(--bg-medium);
  }

  .ws-note-card {
    display: flex;
    align-items: center;
    border: 1px solid var(--bg-light);
    border-radius: 6px;
    margin-bottom: 4px;
    overflow: hidden;
  }

  .ws-note-content {
    flex: 1;
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 8px 10px;
    background: transparent;
    border: none;
    text-align: left;
    cursor: pointer;
    color: var(--fg);
    min-width: 0;
    transition: background 0.1s;
  }

  .ws-note-content:hover {
    background: var(--bg-medium);
  }

  .ws-note-title {
    font-size: 0.923rem;
    color: var(--fg);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .ws-note-date {
    font-size: 0.769rem;
    color: var(--fg-dim);
  }

  .ws-note-actions {
    padding: 0 8px;
    flex-shrink: 0;
  }


  .delete-confirm {
    font-size: 0.846rem;
    color: var(--fg-dim);
    display: flex;
    align-items: center;
    gap: 4px;
  }

  .confirm-yes, .confirm-no {
    font-size: 0.846rem;
    padding: 1px 6px;
    border-radius: 3px;
    border: none;
    cursor: pointer;
  }

  .confirm-yes {
    background: #f7768e;
    color: var(--bg-dark);
  }

  .confirm-no {
    background: var(--bg-light);
    color: var(--fg);
  }

  .notes-conflict-banner {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 6px 10px;
    background: color-mix(in srgb, var(--accent) 14%, var(--bg-medium));
    border-bottom: 1px solid var(--bg-light);
    font-size: 0.846rem;
    color: var(--fg);
    flex-shrink: 0;
    flex-wrap: wrap;
  }

  .conflict-text {
    flex: 1;
    min-width: 140px;
  }

  .conflict-actions {
    display: flex;
    gap: 4px;
    flex-shrink: 0;
  }

  .conflict-btn {
    font-size: 0.769rem;
    padding: 2px 8px;
    border-radius: 3px;
    border: none;
    cursor: pointer;
    background: var(--bg-light);
    color: var(--fg);
  }

  .conflict-btn.primary {
    background: var(--accent);
    color: var(--bg-dark);
    font-weight: 600;
  }

</style>
