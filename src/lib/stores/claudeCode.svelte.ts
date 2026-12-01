import type { ClaudeCodeToolRequest, DiffContext, Workspace, Pane, Tab, Task, TaskBlocker, TaskStatus, Service, ServiceRestart, WatchStatus } from '$lib/tauri/types';
import { LeaseHeldError, stackStore, type ServiceRuntime } from '$lib/stores/stack.svelte';
import { copyKey, parseCopyKey, pickCopy, refusedAgentEdits, runsManyCopies } from '$lib/stack/model';
import { isMaitermOwnedVar } from '$lib/triggers/shellInterpolate';
import { followUpsStore } from '$lib/stores/followUps.svelte';
import { hostLabel, isScriptKind, needsApproval, triggerText, type CreateArgs } from '$lib/followUps/model';
import * as commands from '$lib/tauri/commands';
import { workspacesStore, navigateToTab } from '$lib/stores/workspaces.svelte';
import { terminalsStore } from '$lib/stores/terminals.svelte';
import { getEditorByFilePath, getEditorByTabId, listEditors } from '$lib/stores/editorRegistry.svelte';
import { interpolateVariables, getVariables, setVariable, handleEnableAutoResume, getTriggerStats } from '$lib/stores/triggers.svelte';
import { preferencesStore } from '$lib/stores/preferences.svelte';
import { dispatch as dispatchNotification } from '$lib/stores/notificationDispatch';
import { claudeStateStore, resumeCommandFor } from '$lib/stores/agentState.svelte';
import { agentBridgeStore } from '$lib/stores/agentBridge.svelte';
import { agentMeshStore } from '$lib/stores/agentMesh.svelte';
import { meshKnowsName } from '$lib/stores/meshRouting';
import { overlordStore } from '$lib/stores/overlord.svelte';
import { agentRequestsStore } from '$lib/stores/agentRequests.svelte';
import { normalizeTabBatch } from '$lib/stores/tabBatch';
import { tasksStore } from '$lib/stores/tasks.svelte';
import { agentTaskDeleteRefusal, agentTaskWriteRefusal, appendNote, blockerNote, blocking, coerceStatus, effectiveStatus, findWorkstream, hasUnmetDeps, isDelegation, isInFlight, isReservedTaskTitle, isRetired, normalizeTitle, parseBlocker, resolveBlockers, resolveEdges, TASK_NOTE_CAP, type BlockerInput } from '$lib/tasks/model';
import { checkCreateTasksArgs, checkDeleteTasksArgs, checkListTasksArgs, checkUpdateTasksArgs, resolveCreateTaskWorkstream, validateOptionalStringArg, validateStringArrayArg } from '$lib/tasks/toolArgs';
import { isReviewerAsk, settleReviewer } from '$lib/tasks/reviewer';
import { activityStore } from '$lib/stores/activity.svelte';
import { programStatusStore } from '$lib/stores/programStatus.svelte';
import { toastStore } from '$lib/stores/toasts.svelte';
import { navHistoryStore } from '$lib/stores/navHistory.svelte';
import { getEditorRegistrySizes } from '$lib/stores/editorRegistry.svelte';
import { getListenerStats } from '$lib/utils/listenCounter';
import { editorFileInfo, localFileIdentities, openInEditor, sshCommandOfTab } from '$lib/utils/openInEditor';
import { editorTitleAfter } from '$lib/utils/editorTitle';
import { isWindows } from '$lib/utils/platform';
import { openBaselineDiff, openReadOnlyDiff } from '$lib/utils/openGitDiff';
import { fileTreeStore } from '$lib/stores/fileTree.svelte';
import { isServiceTab, isStripHidden } from '$lib/workspace/hiddenTabs';
import { moveStream, placeTask, runOrder, widensRun, type TaskPlace } from '$lib/tasks/runOrder';
import { autoContinueStore } from '$lib/stores/autoContinue.svelte';
import { HIVE_SUPERVISED_DETAIL } from '$lib/hive/model';
import { proposeHive } from '$lib/hive/proposeHive';
import { error as logError, info as logInfo } from '@tauri-apps/plugin-log';

export interface PendingSelection {
  startLine?: number;
  endLine?: number;
  startText?: string;
  endText?: string;
}

export interface SelectionInfo {
  text: string;
  filePath: string;
  selection: {
    start: { line: number; character: number };
    end: { line: number; character: number };
    isEmpty: boolean;
  };
}

function createClaudeCodeStore() {
  let connected = $state(false);
  let latestSelection = $state<SelectionInfo | null>(null);
  const pendingSelections = new Map<string, PendingSelection>();

  /** Resolve workspace + pane from a tabId, falling back to active workspace. */
  function resolvePane(tabId?: string) {
    if (tabId) {
      for (const ws of workspacesStore.workspaces) {
        for (const pane of ws.panes) {
          if (pane.tabs.some(t => t.id === tabId)) {
            return { ws, pane };
          }
        }
      }
    }
    const ws = workspacesStore.activeWorkspace;
    const pane = ws?.panes.find(p => p.id === ws.active_pane_id);
    if (ws && pane) return { ws, pane };
    return null;
  }

  async function handleToolRequest(req: ClaudeCodeToolRequest): Promise<void> {
    const { request_id, tool, arguments: args } = req;
    logInfo(`Claude Code tool request: ${tool} (${request_id})`);
    try {
      let result: unknown;
      switch (tool) {
        case 'getOpenEditors':
          result = handleGetOpenEditors();
          break;
        case 'getWorkspaceFolders':
          result = handleGetWorkspaceFolders();
          break;
        case 'getDiagnostics':
          result = await handleGetDiagnostics();
          break;
        case 'readLogs':
          result = await commands.readAppLogs(args as { lines?: number; level?: string; search?: string });
          break;
        case 'checkDocumentDirty':
          result = await handleCheckDocumentDirty(args as { filePath: string });
          break;
        case 'saveDocument':
          result = await handleSaveDocument(args as { filePath: string });
          break;
        case 'getCurrentSelection':
        case 'getLatestSelection':
          result = handleGetSelection();
          break;
        // Files (docs/file-tree.md §9.6). Rust routed the call to the caller's own window and
        // refused it when the human turned the tools off; both act on THIS window's column, so
        // they answer only a caller whose tab is in this window (Rust's fallback when it can't
        // place the tab is the first window, which may be another).
        // docs/hive.md §3.7: Rust routed it to the caller's window, refused it to Hive agents
        // and checked the caller is the tab it says it is.
        case 'proposeHive': {
          const a = args as Record<string, unknown> & { tabId?: string };
          const loc = a.tabId ? findTabLocation(a.tabId) : null;
          result = loc
            ? await proposeHive(loc.tab, a)
            : { error: "proposeHive works only in your own tab's window, and your tab isn't open in this one." };
          break;
        }
        case 'getTreeSelection':
        case 'revealInTree': {
          const a = args as { tabId?: string; path?: unknown; select?: unknown };
          if (!a.tabId || !findTabLocation(a.tabId)) {
            result = { error: `${tool} works only in your own tab's window, and your tab isn't open in this one.` };
          } else if (tool === 'getTreeSelection') {
            result = fileTreeStore.selectionForAgent();
          } else {
            // A relative path can't be placed: answering outside_root for it would tell the
            // agent its file isn't in the tree when it only spelled the path wrong.
            result = typeof a.path === 'string' && /^(\/|[A-Za-z]:[\\/]|\\\\)/.test(a.path)
              ? await fileTreeStore.agentReveal(a.tabId, a.path, a.select === true)
              : { error: 'path must be the absolute path of a file or folder.' };
          }
          break;
        }
        case 'openFile':
          result = await handleOpenFile(args as {
            filePath: string;
            tabId?: string;
            targetTabId?: string;
            startLine?: number;
            endLine?: number;
            startText?: string;
            endText?: string;
          });
          break;
        case 'openDiff':
          // openDiff is blocking -- do NOT respond here, DiffPane responds later
          await handleOpenDiff(request_id, args as {
            old_file_path?: string;
            new_file_path: string;
            new_file_contents: string;
            tab_name?: string;
            tabId?: string;
          });
          return;
        case 'showDiff':
          result = await handleShowDiff(args as { filePath: string; ref?: string; tabId?: string });
          break;
        case 'closeAllDiffTabs':
          await handleCloseAllDiffTabs(request_id);
          return;
        case 'listWorkspaces':
          result = handleListWorkspaces();
          break;
        case 'switchTab':
          result = await handleSwitchTab(args as { tabId: string });
          break;
        case 'getTabNotes':
          result = handleGetTabNotes(args as { tabId?: string });
          break;
        case 'setTabNotes':
          result = await handleSetTabNotes(args as { tabId?: string; notes: string | null; mode?: string });
          break;
        case 'editTabNotes':
          result = await handleEditTabNotes(args as { tabId?: string; old_string?: string; new_string?: string; edits?: { old_string: string; new_string: string }[] });
          break;
        case 'listWorkspaceNotes':
          result = handleListWorkspaceNotes(args as { workspaceId?: string; tabId?: string });
          break;
        case 'readWorkspaceNote':
          result = handleReadWorkspaceNote(args as { workspaceId?: string; tabId?: string; noteId: string });
          break;
        case 'writeWorkspaceNote':
          result = await handleWriteWorkspaceNote(args as { workspaceId?: string; tabId?: string; noteId?: string; content: string; mode?: string | null });
          break;
        case 'deleteWorkspaceNote':
          result = await handleDeleteWorkspaceNote(args as { workspaceId?: string; tabId?: string; noteId: string });
          break;
        case 'moveNote':
          result = await handleMoveNote(args as { direction: string; tabId?: string; workspaceId?: string; noteId?: string; force?: boolean });
          break;
        case 'getTabContext':
          result = await handleGetTabContext(args as { tabIds?: string[]; lines?: number });
          break;
        case 'openNotesPanel':
          result = handleOpenNotesPanel(args as { tabId?: string; open?: boolean });
          break;
        case 'setNotesScope':
          result = await handleSetNotesScope(args as { scope: string });
          break;
        case 'getActiveTab':
          result = handleGetActiveTab();
          break;
        case 'setTriggerVariable':
          result = await handleSetTriggerVariable(args as { tabId?: string; name: string; value: string | null });
          break;
        case 'getTriggerVariables':
          result = handleGetTriggerVariables(args as { tabId?: string });
          break;
        case 'setAutoResume':
          result = await handleSetAutoResume(args as { tabId?: string; enabled: boolean; command?: string; cwd?: string; sshCommand?: string; remoteCwd?: string });
          break;
        case 'getAutoResume':
          result = handleGetAutoResume(args as { tabId?: string });
          break;
        case 'findNotes':
          result = handleFindNotes();
          break;
        case 'sendNotification':
          result = await handleSendNotification(args as { tabId?: string; title: string; body?: string; type?: string });
          break;
        case 'setMuted':
          result = await handleSetMuted(args as { tabId?: string; muted?: boolean; scope?: string; target?: string });
          break;
        case 'listArchivedTabs':
          result = handleListArchivedTabs(args as { workspaceId?: string });
          break;
        case 'restoreArchivedTab':
          result = await handleRestoreArchivedTab(args as { workspaceId?: string; tabId: string });
          break;
        case 'sendToBridgedAgent':
          result = await handleSendToBridgedAgent(args as { tabId?: string; message: string; recipient?: string; topic?: string });
          break;
        case 'getBridgedAgent':
          result = handleGetBridgedAgent(args as { tabId?: string });
          break;
        case 'listBridgedPeers':
          result = handleListBridgedPeers(args as { tabId?: string });
          break;
        case 'listTopics':
          result = handleListTopics(args as { tabId?: string });
          break;
        case 'startTopic':
          result = handleStartTopic(args as { tabId?: string; label: string });
          break;
        case 'completeTopic':
          result = handleCompleteTopic(args as { tabId?: string; topicId: string });
          break;
        case 'listTasks':
          result = handleListTasks(args as { tabId?: string; scope?: 'tab' | 'workspace'; status?: string[]; ready?: boolean; limit?: number });
          break;
        case 'createTasks':
          result = handleCreateTasks(args as { tabId?: string; workstream?: string; tasks?: TaskToolInput[] });
          break;
        case 'updateTasks':
          result = await handleUpdateTasks(args as UpdateTasksArgs);
          break;
        case 'deleteTasks':
          result = handleDeleteTasks(args as { tabId?: string; ids?: string[]; workstreams?: string[] });
          break;
        // Workspace stack (docs/stack.md §6.1) — all resolve "this project" from the calling tab.
        case 'listStack':
          result = handleListStack(args as { tabId?: string });
          break;
        case 'getServiceOutput':
          result = await handleGetServiceOutput(args as { tabId?: string; service?: string; lines?: number; on?: string });
          break;
        case 'startService':
        case 'stopService':
        case 'restartService':
          result = await handleServiceVerb(tool as 'startService' | 'stopService' | 'restartService', args as { tabId?: string; service?: string; on?: string });
          break;
        case 'startStack':
        case 'stopStack':
          result = await handleStackVerb(tool as 'startStack' | 'stopStack', args as { tabId?: string });
          break;
        case 'waitForService':
          result = await handleWaitForService(args as { tabId?: string; service?: string; timeout?: number; on?: string });
          break;
        case 'updateService':
          result = await handleUpdateService(args as UpdateServiceArgs);
          break;
        case 'createService':
          result = await handleCreateService(args as CreateServiceArgs);
          break;
        case 'removeService':
          result = await handleRemoveService(args as { tabId?: string; service?: string });
          break;
        // Follow-ups (docs/follow-ups.md §4). Rust has already refused any tabId that isn't the
        // caller's own, so `tabId` here is always the calling tab.
        case 'createFollowUp':
          result = await handleCreateFollowUp(args as CreateArgs & { tabId?: string });
          break;
        case 'listFollowUps':
          result = await handleListFollowUps(args as { tabId?: string });
          break;
        case 'cancelFollowUp':
          result = await handleCancelFollowUp(args as { tabId?: string; id?: string });
          break;
        // getPreferences, setPreference, createBackup, listWindows handled directly on backend
        case 'replyToOverlord': {
          const a = args as { tabId?: string; kind: string; state: string; summary: string; task?: string; blockers?: string[]; next?: string; needs_human?: boolean };
          result = a.tabId
            ? overlordStore.handleAgentReply(a.tabId, a)
            : { error: 'No tab identity — call initSession first.' };
          break;
        }
        case 'listEscalations': {
          const a = args as { tabId?: string };
          result = a.tabId
            ? overlordStore.listEscalationsFor(a.tabId)
            : { error: 'No tab identity — call initSession first.' };
          break;
        }
        case 'driveTab': {
          const a = args as { tabId?: string; tab_id: string; kind: 'process' | 'slash'; text: string };
          if (!a.tabId) result = { error: 'No tab identity — call initSession first.' };
          else if (!overlordStore.isOverlordAgentTab(a.tabId)) result = { error: 'driveTab is available only to the Overlord agent tab.' };
          else if (!a.tab_id || !a.text) result = { error: 'tab_id and text are required.' };
          else if (a.tab_id === a.tabId) result = { sent: false, reason: 'cannot drive your own tab' };
          else result = await overlordStore.driveTab(a.tab_id, a.kind === 'slash' ? 'slash' : 'process', a.text);
          break;
        }
        case 'releaseDirective': {
          const a = args as { tabId?: string; tab_id: string };
          if (!a.tabId) result = { error: 'No tab identity — call initSession first.' };
          else if (!overlordStore.isOverlordAgentTab(a.tabId)) result = { error: 'releaseDirective is available only to the Overlord agent tab.' };
          else if (!a.tab_id) result = { error: 'tab_id is required.' };
          else if (overlordStore.isHiveTab(a.tab_id)) result = { released: false, reason: 'hive', detail: HIVE_SUPERVISED_DETAIL };
          else result = overlordStore.releaseDirective(a.tab_id);
          break;
        }
        case 'getTabPrompt': {
          const a = args as { tabId?: string; tab_id: string };
          if (!a.tabId) result = { error: 'No tab identity — call initSession first.' };
          else if (!overlordStore.isOverlordAgentTab(a.tabId)) result = { error: 'getTabPrompt is available only to the Overlord agent tab.' };
          else if (!a.tab_id) result = { error: 'tab_id is required.' };
          else if (overlordStore.isExemptTab(a.tab_id)) result = { error: 'That tab is exempt from Overlord — the human marked it, or its workspace, exempt. Leave it alone.' };
          else result = { prompt: await overlordStore.tabPrompt(a.tab_id) };
          break;
        }
        case 'answerTabPrompt': {
          const a = args as {
            tabId?: string;
            tab_id: string;
            prompt_id?: string;
            choice?: string;
            answers?: import('$lib/tauri/commands').PromptAnswer[];
          };
          if (!a.tabId) result = { error: 'No tab identity — call initSession first.' };
          else if (!overlordStore.isOverlordAgentTab(a.tabId)) result = { error: 'answerTabPrompt is available only to the Overlord agent tab.' };
          else if (!a.tab_id) result = { error: 'tab_id is required.' };
          // Answering your own prompt is a loop: the agent would resolve the very ask it
          // raised to reach the human, and the human would never see it.
          else if (a.tab_id === a.tabId) result = { ok: false, reason: 'cannot answer your own prompt' };
          else if (overlordStore.isExemptTab(a.tab_id)) result = { ok: false, reason: 'exempt', detail: 'That tab is exempt from Overlord — the human marked it, or its workspace, exempt. Leave it alone.' };
          else if (overlordStore.isHiveTab(a.tab_id)) result = { ok: false, reason: 'hive', detail: HIVE_SUPERVISED_DETAIL };
          else if (!a.choice && !a.answers?.length) result = { ok: false, reason: 'bad_request', detail: 'pass choice (permission) or answers (question)' };
          else result = await overlordStore.answerPrompt(a.tab_id, a.prompt_id ?? null, a.choice ?? null, a.answers ?? null);
          break;
        }
        case 'archiveTab':
        case 'closeTab': {
          const a = args as { tabId?: string; tab_id?: string; tab_ids?: string[] };
          const mode = tool === 'archiveTab' ? 'archive' : 'close';
          const targets = normalizeTabBatch(a.tab_id, a.tab_ids);
          if (!a.tabId) result = { error: 'No tab identity — call initSession first.' };
          else if (!overlordStore.isOverlordAgentTab(a.tabId)) result = { error: `${tool} is available only to the Overlord agent tab.` };
          else if ('error' in targets) result = { error: targets.error };
          // Retiring your own tab takes the supervisor out of the window mid-call. In a batch
          // that is one bad row, not a bad call — the other tabs the agent named are still
          // fine to retire, so it is refused in place rather than rejecting the whole list.
          else if (!targets.batch && targets.ids[0] === a.tabId) result = { ok: false, reason: 'cannot retire your own tab' };
          else {
            const ids = targets.ids.filter((id) => id !== a.tabId);
            const batched = await overlordStore.retireTabs(ids, mode);
            if (ids.length < targets.ids.length) {
              batched.results.unshift({ tab_id: a.tabId, ok: false, reason: 'cannot retire your own tab' });
              batched.refused += 1;
              batched.ok = false;
            }
            result = targets.batch ? batched : batched.results[0];
          }
          break;
        }
        case 'recoverTab': {
          const a = args as { tabId?: string; tab_id: string };
          if (!a.tabId) result = { error: 'No tab identity — call initSession first.' };
          else if (!overlordStore.isOverlordAgentTab(a.tabId)) result = { error: 'recoverTab is available only to the Overlord agent tab.' };
          else if (!a.tab_id) result = { error: 'tab_id is required.' };
          else if (a.tab_id === a.tabId) result = { sent: false, reason: 'cannot recover your own tab' };
          else result = await overlordStore.recoverTab(a.tab_id);
          break;
        }
        case 'deleteArchivedTab': {
          const a = args as { tabId?: string; tab_id?: string; tab_ids?: string[] };
          const targets = normalizeTabBatch(a.tab_id, a.tab_ids);
          if (!a.tabId) result = { error: 'No tab identity — call initSession first.' };
          else if (!overlordStore.isOverlordAgentTab(a.tabId)) result = { error: 'deleteArchivedTab is available only to the Overlord agent tab.' };
          else if ('error' in targets) result = { error: targets.error };
          else {
            const batched = await overlordStore.deleteArchivedTabsById(targets.ids);
            result = targets.batch ? batched : batched.results[0];
          }
          break;
        }
        case 'resumeTab': {
          const a = args as { tabId?: string; tab_id: string };
          if (!a.tabId) result = { error: 'No tab identity — call initSession first.' };
          else if (!overlordStore.isOverlordAgentTab(a.tabId)) result = { error: 'resumeTab is available only to the Overlord agent tab.' };
          else if (!a.tab_id) result = { error: 'tab_id is required.' };
          else result = await overlordStore.resumeTabById(a.tab_id);
          break;
        }
        case 'resumeWorkspace': {
          const a = args as { tabId?: string; workspace_id: string };
          if (!a.tabId) result = { error: 'No tab identity — call initSession first.' };
          else if (!overlordStore.isOverlordAgentTab(a.tabId)) result = { error: 'resumeWorkspace is available only to the Overlord agent tab.' };
          else if (!a.workspace_id) result = { error: 'workspace_id is required.' };
          else result = await overlordStore.resumeWorkspaceById(a.workspace_id);
          break;
        }
        case 'proposeRuleChanges': {
          const a = args as { tabId?: string; rationale: string; changes: import('$lib/stores/overlord.svelte').OverlordRuleChange[] };
          result = a.tabId
            ? await overlordStore.proposeRuleChanges(a.tabId, a.rationale, a.changes ?? [])
            : { error: 'No tab identity — call initSession first.' };
          break;
        }
        // Organisation, meshes and restart (agentRequests.svelte.ts): a move acts at once; a
        // change to who can message whom, or a restart, files a request the human approves.
        case 'moveTab':
          result = await agentRequestsStore.moveTab(args as Parameters<typeof agentRequestsStore.moveTab>[0]);
          break;
        case 'moveWorkspace':
          result = await agentRequestsStore.moveWorkspace(args as Parameters<typeof agentRequestsStore.moveWorkspace>[0]);
          break;
        case 'setMesh':
          result = await agentRequestsStore.setMesh(args as Parameters<typeof agentRequestsStore.setMesh>[0]);
          break;
        case 'linkMeshes':
          result = await agentRequestsStore.linkMeshes(args as Parameters<typeof agentRequestsStore.linkMeshes>[0]);
          break;
        case 'unlinkMesh':
          result = await agentRequestsStore.unlinkMesh(args as Parameters<typeof agentRequestsStore.unlinkMesh>[0]);
          break;
        case 'createTab':
          result = await agentRequestsStore.createTab(args as Parameters<typeof agentRequestsStore.createTab>[0]);
          break;
        case 'bridgeWith':
          result = await agentRequestsStore.bridgeWith(args as Parameters<typeof agentRequestsStore.bridgeWith>[0]);
          break;
        case 'disconnectBridge':
          result = await agentRequestsStore.disconnectBridge(args as Parameters<typeof agentRequestsStore.disconnectBridge>[0]);
          break;
        case 'restartMaiterm':
          result = await agentRequestsStore.restartMaiterm(args as Parameters<typeof agentRequestsStore.restartMaiterm>[0]);
          break;
        case 'reloadTab':
          result = await agentRequestsStore.reloadTab(args as Parameters<typeof agentRequestsStore.reloadTab>[0]);
          break;
        case 'reloadWindow':
          result = await agentRequestsStore.reloadWindow(args as Parameters<typeof agentRequestsStore.reloadWindow>[0]);
          break;
        case 'listMcpServers':
          result = await agentRequestsStore.listMcpServers();
          break;
        case 'addMcpServer':
          result = await agentRequestsStore.addMcpServer(args as Parameters<typeof agentRequestsStore.addMcpServer>[0]);
          break;
        default:
          result = { error: `Unknown tool: ${tool}` };
      }
      await commands.claudeCodeRespond(request_id, result);
    } catch (err) {
      logError(`Claude Code tool error: ${err}`);
      await commands.claudeCodeRespond(request_id, { error: String(err) });
    }
  }

  async function handleGetDiagnostics() {
    // Backend diagnostics: version, PTY count, orphans, state file, process stats
    const backend = await commands.getAppDiagnostics();

    // Frontend diagnostics: terminal instances, renderer state
    const instances = terminalsStore.instances;
    const terminalDetails: Record<string, unknown>[] = [];
    for (const [tabId, inst] of instances) {
      let scrollInfo = null;
      try {
        scrollInfo = await commands.getTerminalScrollbackInfo(inst.ptyId);
      } catch { /* terminal may have been killed */ }
      terminalDetails.push({
        tabId,
        ptyId: inst.ptyId,
        canvasRenderer: terminalsStore.isCanvasRenderer(tabId),
        bufferLines: scrollInfo?.total_lines ?? 0,
        viewportRows: scrollInfo?.viewport_rows ?? 0,
        altBufferActive: inst.terminal.buffer.active === inst.terminal.buffer.alternate,
      });
    }

    // Trigger engine stats
    const triggerStats = getTriggerStats();

    // FPS probe: measure render performance over ~1 second
    const fps = await new Promise<number>((resolve) => {
      let frames = 0;
      const start = performance.now();
      function tick() {
        frames++;
        if (performance.now() - start < 1000) {
          requestAnimationFrame(tick);
        } else {
          resolve(Math.round(frames / ((performance.now() - start) / 1000)));
        }
      }
      requestAnimationFrame(tick);
    });

    // Browser memory + DOM (WKWebView exposes performance.memory)
    const perfMem = (performance as unknown as { memory?: { usedJSHeapSize: number; totalJSHeapSize: number; jsHeapSizeLimit: number } }).memory;
    const domAll = document.getElementsByTagName('*').length;
    const detachedSlots = (() => {
      // Count any maiTerm portal slot divs whose parent isn't in the live DOM
      // (would indicate detached subtrees still retained somewhere).
      const slots = document.querySelectorAll('[data-terminal-slot]');
      let detached = 0;
      for (const s of slots) {
        if (!document.body.contains(s)) detached++;
      }
      return { slots: slots.length, detached };
    })();

    return {
      ...backend,
      frontend: {
        terminal_instances: instances.size,
        canvas_renderer_active: terminalDetails.filter(t => t.canvasRenderer).length,
        terminals: terminalDetails,
        trigger_engine: triggerStats,
        render_fps: fps,
        js_heap: perfMem ? {
          used_mb: Math.round(perfMem.usedJSHeapSize / 1048576),
          total_mb: Math.round(perfMem.totalJSHeapSize / 1048576),
          limit_mb: Math.round(perfMem.jsHeapSizeLimit / 1048576),
        } : null,
        dom: {
          total_nodes: domAll,
          terminal_slots: detachedSlots.slots,
          detached_terminal_slots: detachedSlots.detached,
        },
        store_sizes: {
          terminals: terminalsStore.getInternalSizes(),
          activity: activityStore.getInternalSizes(),
          program_status: programStatusStore.getInternalSizes(),
          claude_state: claudeStateStore.getInternalSizes(),
          toasts: toastStore.getInternalSizes(),
          nav_history: navHistoryStore.getInternalSizes(),
          editor_registry: getEditorRegistrySizes(),
        },
        tauri_listeners: getListenerStats(),
      },
    };
  }

  function handleGetOpenEditors() {
    const tabs: unknown[] = [];
    for (const ws of workspacesStore.workspaces) {
      for (const pane of ws.panes) {
        for (const tab of pane.tabs) {
          if (tab.tab_type === 'editor' && tab.editor_file) {
            const registryEntry = getEditorByTabId(tab.id);
            tabs.push({
              uri: `file://${tab.editor_file.file_path}`,
              isActive: tab.id === pane.active_tab_id && ws.id === workspacesStore.activeWorkspaceId,
              label: tab.name,
              languageId: tab.editor_file.language ?? 'plaintext',
              isDirty: registryEntry?.isDirty ?? false,
            });
          }
        }
      }
    }
    return { tabs };
  }

  function handleGetWorkspaceFolders() {
    const folders: { name: string; uri: string; path: string }[] = [];
    const seenPaths = new Set<string>();

    for (const ws of workspacesStore.workspaces) {
      for (const pane of ws.panes) {
        for (const tab of pane.tabs) {
          if (tab.tab_type === 'terminal' && tab.pty_id) {
            const oscState = terminalsStore.getOsc(tab.id);
            const cwd = oscState?.cwd;
            if (cwd && !seenPaths.has(cwd)) {
              seenPaths.add(cwd);
              folders.push({
                name: cwd.split('/').pop() || cwd,
                uri: `file://${cwd}`,
                path: cwd,
              });
            }
          }
        }
      }
    }

    const rootPath = folders[0]?.path ?? null;
    return { folders, rootPath };
  }

  /**
   * The editor showing the file an agent names. Its spelling first; failing that, a local editor
   * whose file is the same one on disk — a tab a terminal click opened as /private/tmp/… when the
   * agent says /tmp/…, or one opened through a symlinked folder or a wrong-case name.
   */
  async function findEditorForAgentPath(filePath: string) {
    const exact = getEditorByFilePath(filePath);
    if (exact) return exact;
    const locals = listEditors().filter(({ tabId }) => {
      const tab = workspacesStore._locateTab(tabId)?.tab;
      return !!tab?.editor_file && !tab.editor_file.is_remote;
    });
    if (locals.length === 0) return undefined;
    const ids = await localFileIdentities([filePath, ...locals.map((e) => e.entry.filePath)]);
    const want = ids?.get(filePath);
    if (want === undefined) return undefined;
    return locals.find((e) => ids?.get(e.entry.filePath) === want);
  }

  async function handleCheckDocumentDirty(args: { filePath: string }) {
    const found = await findEditorForAgentPath(args.filePath);
    if (!found) {
      return { success: false, filePath: args.filePath, message: 'Document not open' };
    }
    return { success: true, filePath: args.filePath, isDirty: found.entry.isDirty };
  }

  async function handleSaveDocument(args: { filePath: string }) {
    const found = await findEditorForAgentPath(args.filePath);
    if (!found) {
      return { success: false, filePath: args.filePath, message: 'Document not open' };
    }
    document.dispatchEvent(new CustomEvent('editor-save', { detail: { tabId: found.tabId } }));
    return { success: true, filePath: args.filePath, saved: true };
  }

  function handleGetSelection() {
    if (latestSelection) return latestSelection;
    return {
      text: '',
      filePath: '',
      selection: {
        start: { line: 0, character: 0 },
        end: { line: 0, character: 0 },
        isEmpty: true,
      },
    };
  }

  async function handleOpenFile(args: {
    filePath: string;
    tabId?: string;
    targetTabId?: string;
    startLine?: number;
    endLine?: number;
    startText?: string;
    endText?: string;
  }) {
    const { filePath, tabId, targetTabId, startLine, endLine, startText, endText } = args;

    // The session's terminal tab says which machine the path is on.
    const sshCommand = tabId ? await sshCommandOfTab(tabId) : null;
    const remote = sshCommand ? { sshCommand } : null;
    const fileInfo = editorFileInfo(filePath, remote);

    // Replace file in an existing tab if targetTabId is provided
    if (targetTabId) {
      let found = false;
      for (const ws of workspacesStore.workspaces) {
        for (const pane of ws.panes) {
          const tab = pane.tabs.find(t => t.id === targetTabId && t.tab_type === 'editor');
          if (tab) {
            // Same rule as a Files rename: a title the human typed stays on the tab.
            const title = editorTitleAfter(tab.name, tab.editor_file, fileInfo, isWindows());
            await workspacesStore.updateEditorTabFile(targetTabId, title, fileInfo);
            window.dispatchEvent(new CustomEvent('editor-replace-file', { detail: { tabId: targetTabId } }));
            await workspacesStore.setActiveTab(ws.id, pane.id, targetTabId);
            found = true;
            break;
          }
        }
        if (found) break;
      }
      if (!found) {
        return { success: false, message: `Editor tab ${targetTabId} not found` };
      }
      return { success: true, filePath, tabId: targetTabId };
    }

    // A new tab opens in the session tab's pane, falling back to the active workspace; a tab
    // already showing the file is brought forward instead.
    const target = resolvePane(tabId);
    if (!target) {
      return { success: false, message: 'No active pane' };
    }
    const { ws, pane } = target;

    // Insert after the session tab (tabId) if it's in this pane
    const afterTabId = tabId && pane.tabs.some(t => t.id === tabId) ? tabId : pane.active_tab_id ?? undefined;

    const opened = await openInEditor({ abs: filePath, remote, workspaceId: ws.id, paneId: pane.id, afterTabId });

    if (startLine !== undefined || startText) {
      pendingSelections.set(opened.tabId, { startLine, endLine, startText, endText });
    }

    return { success: true, filePath, tabId: opened.tabId };
  }

  async function handleOpenDiff(requestId: string, args: {
    old_file_path?: string;
    new_file_path: string;
    new_file_contents: string;
    tab_name?: string;
    tabId?: string;
  }) {
    const filePath = args.old_file_path ?? args.new_file_path;
    const tabName = args.tab_name ?? `Diff: ${filePath.split('/').pop()}`;
    const newContent = args.new_file_contents;

    // Read old content
    let oldContent = '';
    try {
      const result = await commands.readFile(filePath);
      oldContent = result.content;
    } catch {
      // File doesn't exist yet -- empty old content
    }

    // Open in the session tab's pane, falling back to active workspace
    const target = resolvePane(args.tabId);
    if (!target) {
      await commands.claudeCodeRespond(requestId, { error: 'No active pane' });
      return;
    }
    const { ws, pane } = target;

    const diffContext: DiffContext = {
      request_id: requestId,
      file_path: filePath,
      old_content: oldContent,
      new_content: newContent,
      tab_name: tabName,
    };

    const afterTabId = args.tabId && pane.tabs.some(t => t.id === args.tabId) ? args.tabId : pane.active_tab_id;
    await workspacesStore.createDiffTab(ws.id, pane.id, tabName, diffContext, afterTabId);
  }

  async function handleShowDiff(args: { filePath: string; ref?: string; tabId?: string; __maitermCallerTab?: string | null }) {
    const filePath = args.filePath;
    const gitRef = args.ref ?? 'HEAD';
    if (gitRef === '@turn' || gitRef === '@session') return showBaselineDiff(args, gitRef === '@turn' ? 'turn' : 'session');
    const fileName = filePath.split('/').pop() ?? filePath;
    const tabName = `Diff: ${fileName} (${gitRef})`;

    let oldContent: string;
    try {
      oldContent = await commands.gitShowFile(filePath, gitRef);
    } catch (err) {
      return { success: false, error: `Failed to get file at ${gitRef}: ${err}` };
    }

    let newContent = '';
    try {
      const result = await commands.readFile(filePath);
      newContent = result.content;
    } catch {
      // File may have been deleted in working tree
    }

    const target = resolvePane(args.tabId);
    if (!target) return { success: false, error: 'No active pane' };
    const { ws, pane } = target;

    const afterTabId = args.tabId && pane.tabs.some(t => t.id === args.tabId) ? args.tabId : pane.active_tab_id;
    await openReadOnlyDiff({ filePath, oldContent, newContent, tabName, workspaceId: ws.id, paneId: pane.id, afterTabId });

    return { success: true, filePath, ref: gitRef };
  }

  /** showDiff against the caller's turn baseline (docs/file-tree.md §14). Served from the
   *  caller's OWN baselines only: Rust passes the connection's stated tab as
   *  `__maitermCallerTab` (null when it was only inferred), and refuses a tabId naming another. */
  async function showBaselineDiff(args: { filePath: string; __maitermCallerTab?: string | null }, scope: 'turn' | 'session') {
    const caller = args.__maitermCallerTab;
    if (!caller) {
      return { success: false, error: 'showDiff with @turn/@session needs to know which tab is yours: run /maiterm init, then call it again without a tabId.' };
    }
    if (!preferencesStore.fileTreeTurnBaselines) {
      return { success: false, error: 'Turn baselines are turned off in this maiTerm (Preferences → Files → Turn Baselines).' };
    }
    const target = resolvePane(caller);
    if (!target) return { success: false, error: 'No active pane' };
    const { ws, pane } = target;
    const afterTabId = pane.tabs.some(t => t.id === caller) ? caller : pane.active_tab_id;
    const agentTabName = findTabLocation(caller)?.tab.name ?? 'this tab';
    try {
      const { turn } = await openBaselineDiff({ tabId: caller, agentTabName, abs: args.filePath, scope, workspaceId: ws.id, paneId: pane.id, afterTabId });
      return { success: true, filePath: args.filePath, ref: scope === 'turn' ? '@turn' : '@session', baselineTurn: turn };
    } catch (e) {
      return { success: false, error: e instanceof Error ? e.message : String(e) };
    }
  }

  async function handleCloseAllDiffTabs(requestId: string) {
    for (const ws of workspacesStore.workspaces) {
      for (const pane of ws.panes) {
        for (const tab of [...pane.tabs]) {
          if (tab.tab_type === 'diff' && tab.diff_context) {
            if (tab.diff_context.request_id && tab.diff_context.request_id !== requestId) {
              await commands.claudeCodeRespond(tab.diff_context.request_id, { result: 'DIFF_REJECTED' });
            }
            await workspacesStore.deleteTab(ws.id, pane.id, tab.id);
          }
        }
      }
    }
    await commands.claudeCodeRespond(requestId, { success: true });
  }

  // --- Helpers ---

  function findTabLocation(tabId: string): { workspace: Workspace; pane: Pane; tab: Tab } | null {
    for (const ws of workspacesStore.workspaces) {
      for (const pane of ws.panes) {
        const tab = pane.tabs.find(t => t.id === tabId);
        if (tab) return { workspace: ws, pane, tab };
      }
    }
    return null;
  }

  /** Archived tabs live outside the pane tree, so `findTabLocation` cannot see them. Read-only
   *  callers that legitimately want one use this instead. */
  function findArchivedTab(tabId: string): { workspace: Workspace; tab: Tab } | null {
    for (const ws of workspacesStore.workspaces) {
      const tab = (ws.archived_tabs ?? []).find(t => t.id === tabId);
      if (tab) return { workspace: ws, tab };
    }
    return null;
  }

  function resolveWorkspace(workspaceId?: string): Workspace | null {
    if (workspaceId) return workspacesStore.workspaces.find(ws => ws.id === workspaceId) ?? null;
    return workspacesStore.activeWorkspace;
  }

  /** Resolve the workspace for a NOTE operation. Precedence: explicit workspaceId, then the
   *  CALLER'S OWN workspace (from the connection-injected tabId), then the active workspace.
   *  Using the caller's tab — not the focused workspace — stops an agent in mesh B from
   *  writing its note into mesh A just because the human is looking at A (cross-workspace
   *  bleed). Human/UI callers have no tabId and correctly fall back to the active workspace. */
  function resolveWorkspaceForNote(args: { workspaceId?: string; tabId?: string }): Workspace | null {
    if (args.workspaceId) return workspacesStore.workspaces.find(ws => ws.id === args.workspaceId) ?? null;
    if (args.tabId) {
      const loc = findTabLocation(args.tabId);
      if (loc) return loc.workspace;
    }
    return workspacesStore.activeWorkspace;
  }

  /** Compute the display name for any tab type (terminal, editor, diff). */
  function tabDisplayName(tab: Tab): string {
    if (tab.tab_type === 'terminal') {
      const oscTitle = terminalsStore.getOsc(tab.id)?.title;
      if (tab.custom_name) {
        let result = tab.name;
        if (oscTitle) {
          if (result.includes('%title')) result = result.replace('%title', oscTitle);
        }
        if (result.includes('%')) {
          result = interpolateVariables(tab.id, result, true);
        }
        return result;
      }
      return oscTitle ?? tab.name;
    }
    return tab.name;
  }

  // --- Navigation tools ---

  function handleListWorkspaces() {
    return {
      windowId: workspacesStore.windowId,
      windowLabel: workspacesStore.windowLabel,
      workspaces: workspacesStore.workspaces.map(ws => ({
        id: ws.id,
        name: ws.name,
        isActive: ws.id === workspacesStore.activeWorkspaceId,
        suspended: ws.suspended ?? false,
        ...(ws.overlord_exempt ? { overlordExempt: true } : {}),
        // Muted (docs/mute.md): nothing from its tabs notifies the human. setMuted flips it.
        ...(ws.muted ? { muted: true } : {}),
        noteCount: ws.workspace_notes.length,
        archivedTabCount: ws.archived_tabs?.length ?? 0,
        panes: ws.panes.map(pane => ({
          id: pane.id,
          name: pane.name,
          isActive: pane.id === ws.active_pane_id,
          tabs: pane.tabs.map(tab => {
            const claude = claudeStateStore.getState(tab.id);
            const isAgent = (tab.tab_type ?? 'terminal') === 'terminal' && !!tab.runtime;
            return {
              id: tab.id,
              displayName: tabDisplayName(tab),
              tabType: tab.tab_type ?? 'terminal',
              isActive: tab.id === pane.active_tab_id,
              hasNotes: !!tab.notes,
              ...(tab.muted ? { muted: true } : {}),
              // A stack service's tab: real, running, readable with getTabContext — but
              // not in the human's tab strip, so `switchTab` cannot show it and nobody is
              // watching it. Say so, or an agent reads a silent tab as an idle colleague.
              ...(tab.service_id ? { service: stackStore.serviceForTab(tab.id)?.service.name ?? true } : {}),
              // `state` and `loaded` answer two different questions and are both needed to
              // choose an action: what the agent is doing, and whether anything can reach it.
              // A healthy `idle` agent in an unmounted pane is not drivable.
              ...(isAgent
                ? {
                    runtime: tab.runtime,
                    // Off limits to the engine and every Overlord tool — the human said so.
                    ...(overlordStore.isExemptTab(tab.id) ? { overlordExempt: true } : {}),
                    pty: overlordStore.tabPtyState(tab.id),
                    state: overlordStore.tabAgentState(tab.id),
                    loaded: overlordStore.tabLoaded(tab.id),
                    ...(tab.suspended_at && !overlordStore.tabLoaded(tab.id) ? { suspendedAt: tab.suspended_at } : {}),
                    // How old a live tab is. Without it the only way to judge a dormant tab's
                    // age was to grep months of maiTerm logs for its UUID — which bottoms out
                    // at the log floor, so everything older read as the same date.
                    ...(() => {
                      const f = overlordStore.facts.get(tab.id);
                      return {
                        ...(f?.last_turn_ts ? { lastTurnAt: new Date(f.last_turn_ts).toISOString() } : {}),
                        ...(f?.context_pct !== undefined ? { contextPct: Math.round(f.context_pct) } : {}),
                      };
                    })(),
                  }
                : {}),
              ...(claude?.toolName ? { claudeTool: claude.toolName } : {}),
            };
          }),
        })),
        // Listed separately because that is what they ARE: lifted out of the pane tree, not
        // parked inside it. Conflating these with a suspended workspace's tabs is the exact
        // confusion this shape exists to prevent.
        archivedTabs: (ws.archived_tabs ?? []).map(tab => ({
          id: tab.id,
          displayName: tab.archived_name ?? tab.name,
          archivedAt: tab.archived_at ?? null,
        })),
      })),
    };
  }

  function handleListArchivedTabs(args: { workspaceId?: string }) {
    const ws = args.workspaceId
      ? workspacesStore.workspaces.find(w => w.id === args.workspaceId)
      : workspacesStore.activeWorkspace;
    if (!ws) return { error: args.workspaceId ? `Workspace not found: ${args.workspaceId}` : 'No active workspace' };

    return {
      workspaceId: ws.id,
      workspaceName: ws.name,
      archivedTabs: (ws.archived_tabs ?? []).map(tab => ({
        id: tab.id,
        displayName: tab.archived_name ?? tab.name,
        archivedAt: tab.archived_at ?? null,
        restoreCwd: tab.restore_cwd ?? null,
        restoreSsh: tab.restore_ssh_command ?? null,
        hasNotes: !!tab.notes,
        hasAutoResume: tab.auto_resume_enabled,
        autoResumeCommand: tab.auto_resume_command ?? null,
      })),
    };
  }

  async function handleRestoreArchivedTab(args: { workspaceId?: string; tabId: string }) {
    const ws = args.workspaceId
      ? workspacesStore.workspaces.find(w => w.id === args.workspaceId)
      : workspacesStore.activeWorkspace;
    if (!ws) return { error: args.workspaceId ? `Workspace not found: ${args.workspaceId}` : 'No active workspace' };

    const archived = ws.archived_tabs?.find(t => t.id === args.tabId);
    if (!archived) return { error: `Archived tab not found: ${args.tabId}` };

    await workspacesStore.restoreArchivedTab(ws.id, args.tabId);
    return { success: true, tabId: args.tabId, displayName: archived.archived_name ?? archived.name };
  }

  async function handleSwitchTab(args: { tabId: string }) {
    const loc = findTabLocation(args.tabId);
    if (!loc) return { error: `Tab not found: ${args.tabId}` };
    if (loc.tab.service_id) {
      // A service tab is not in the strip, so there is nothing to switch to; navigateToTab
      // would silently do nothing (docs/stack.md §7). Point at the tool that does work.
      const name = stackStore.serviceForTab(loc.tab.id)?.service.name;
      return { error: `That tab runs the service ${name ?? ''}`.trim() + '. Service tabs are not in the tab strip — read it with getServiceOutput, or ask the human to open its console.' };
    }
    await navigateToTab(args.tabId);
    return { success: true, tabId: args.tabId, workspace: loc.workspace.name, displayName: tabDisplayName(loc.tab) };
  }

  // --- Tab notes tools ---

  // ── Workspace stack tools (docs/stack.md §6.1) ──────────────────────────────────
  // Every tool resolves the project from the calling tab (connection→tab affinity, like
  // the task tools); a tab cannot see or touch another project's stack. Write verbs are
  // additionally on the server's inferred-identity refusal list.

  type UpdateServiceArgs = {
    tabId?: string; service?: string; on?: string;
    port?: number | null; url?: string | null; ready?: boolean; note?: string | null;
    name?: string; command?: string; cwd?: string; env?: [string, string][];
    auto_start?: boolean; restart?: ServiceRestart; ready_pattern?: string | null;
  };
  type CreateServiceArgs = {
    tabId?: string; name?: string; command?: string; cwd?: string; env?: [string, string][];
    auto_start?: boolean; restart?: ServiceRestart; ready_pattern?: string; note?: string;
  };

  function resolveStackScope(tabId?: string): { workspace: Workspace; tab: Tab } | { error: string } {
    if (!preferencesStore.stackEnabled) return { error: 'The workspace stack is disabled in Preferences.' };
    const loc = resolveActiveTab(tabId);
    if ('error' in loc) return loc;
    if (loc.workspace.overlord_exempt) return { error: 'This workspace is exempt from agent tooling.' };
    return { workspace: loc.workspace, tab: loc.tab };
  }

  /** `service` is a name or an id; names match the same way the store dedups them. */
  function resolveService(ws: Workspace, ref?: string): Service | { error: string } {
    const stack = ws.stack ?? [];
    if (!ref?.trim()) return { error: 'service is required — a name or id from listStack' };
    const byId = stack.find((s) => s.id === ref);
    if (byId) return byId;
    const key = normalizeTitle(ref);
    const byName = stack.find((s) => s.normalized_name === key || normalizeTitle(s.name) === key);
    if (byName) return byName;
    return { error: `No service "${ref}" in this project. listStack names ${stack.length ? stack.map((s) => s.name).join(', ') : 'none'}.` };
  }

  /** Where the endpoint an agent is about to read came from. `endpointFrom` is the
   *  provenance of the CURRENT run, so an endpoint with none — a port persisted from a
   *  previous run — is stale no matter what the service is doing now. Previously this was
   *  inferred from `ready_pattern`, which made `observed` unreachable in practice. */
  function endpointSource(ep: { port: number | null; url: string | null }, r: ServiceRuntime): 'observed' | 'reported' | 'stale' | null {
    if (ep.port == null && !ep.url) return null;
    if (!r.endpointFrom) return 'stale';
    if (r.status === 'stopped' || r.status === 'crashed') return 'stale';
    return r.endpointFrom;
  }

  /** The `on` a caller would pass for a copy: `main` for the own folder. */
  function onOf(label: string, target: string): string {
    return target ? label : 'main';
  }

  /** Which copy a call means (docs/hive.md §6.9): the one `on` names (`main`, a branch, a worker
   *  of this Hive), else the only copy running, else the own folder when none is. Several
   *  running and no `on` is refused with their names — never a guess. */
  async function resolveCopyTarget(ws: Workspace, s: Service, on: string | undefined): Promise<{ target: string } | { error: string }> {
    let named: string | null = null;
    if (typeof on === 'string' && on.trim()) {
      try {
        named = await commands.stackTargetFor(ws.id, s.id, on.trim());
      } catch (e) {
        return { error: String(e) };
      }
    }
    const live = stackStore.liveCopies(ws.id, s.id).map((c) => ({ target: c.target, label: onOf(c.label, c.target) }));
    const picked = pickCopy(live, named);
    if ('ambiguous' in picked) {
      return { error: `${s.name} runs ${picked.ambiguous.length} copies (on: ${picked.ambiguous.join(', ')}). Say which one with on.` };
    }
    return picked;
  }

  /** One row per copy (docs/hive.md §6.9). The own folder's row is the service as it always
   *  was — its persisted endpoint and cwd — plus where it runs. */
  function serviceView(ws: Workspace, s: Service, target = '') {
    if (s.shared_from) {
      const src = stackStore.sharedStatus(s.id);
      const up = src?.status === 'running' || src?.status === 'ready';
      return {
        id: s.id,
        name: s.name,
        shared_from: src?.workspace_name ?? null,
        status: src?.status ?? 'stopped',
        port: src?.port ?? null,
        url: src?.url ?? null,
        // Hearsay from another workspace, live or not: never "observed" here.
        endpoint_source: src?.port == null && !src?.url ? null : up ? 'reported' : 'stale',
        note: src === null
          ? 'shared from a workspace that no longer has it'
          : `shared from ${src?.workspace_name ?? 'another workspace'}: started and stopped there, never from here`,
        origin: s.origin,
      };
    }
    const key = copyKey(s.id, target);
    const r = stackStore.runtime(key);
    const bound = stackStore.boundTab(ws.id, s.id, target);
    const ep = stackStore.endpoint(ws.id, s.id, target);
    const label = stackStore.copies(ws.id, s.id).find((c) => c.target === target)?.label ?? 'main';
    return {
      id: s.id,
      name: s.name,
      on: onOf(label, target),
      target,
      branch: r.copy?.branch ?? null,
      commit: r.copy?.commit ?? null,
      status: r.status,
      uptime_seconds: r.since ? Math.floor((Date.now() - r.since) / 1000) : null,
      port: ep.port,
      url: ep.url,
      endpoint_source: endpointSource(ep, r),
      cwd: target ? (r.copy?.cwd ?? null) : s.cwd,
      command: s.command,
      auto_start: s.auto_start ?? true,
      restart: s.restart ?? 'on_crash',
      ready_pattern: s.ready_pattern ?? null,
      last_exit_code: r.lastExitCode,
      tab_id: bound?.tab.id ?? null,
      note: r.note,
      origin: s.origin,
      // No `{port}`: one copy at a time, moved with restartService { on }.
      one_copy: !runsManyCopies(s),
    };
  }

  function handleListStack(args: { tabId?: string }) {
    const scope = resolveStackScope(args.tabId);
    if ('error' in scope) return scope;
    const ws = scope.workspace;
    const services = (ws.stack ?? []).flatMap((s) =>
      s.shared_from ? [serviceView(ws, s)] : stackStore.copies(ws.id, s.id).map((c) => serviceView(ws, s, c.target)),
    );
    return { workspace: ws.name, services, count: services.length };
  }

  async function handleGetServiceOutput(args: { tabId?: string; service?: string; lines?: number; on?: string }) {
    const scope = resolveStackScope(args.tabId);
    if ('error' in scope) return scope;
    const s = resolveService(scope.workspace, args.service);
    if ('error' in s) return s;
    if (s.shared_from) return { error: `${s.name} is shared from another workspace; its output is there.` };
    const copy = await resolveCopyTarget(scope.workspace, s, args.on);
    if ('error' in copy) return copy;
    const key = copyKey(s.id, copy.target);
    const bound = stackStore.boundTab(scope.workspace.id, s.id, copy.target);
    if (!bound) return { service: s.name, status: stackStore.status(key), output: null, note: 'no tab is running this service' };
    const lines = Math.min(Math.max(1, args.lines ?? 100), 1000);
    const output = await getTerminalText(bound.tab.id, lines);
    return { service: s.name, ...(copy.target ? { on: serviceView(scope.workspace, s, copy.target).on } : {}), status: stackStore.status(key), tab_id: bound.tab.id, output };
  }

  async function handleServiceVerb(verb: 'startService' | 'stopService' | 'restartService', args: { tabId?: string; service?: string; on?: string }) {
    const scope = resolveStackScope(args.tabId);
    if ('error' in scope) return scope;
    const s = resolveService(scope.workspace, args.service);
    if ('error' in s) return s;
    const wsId = scope.workspace.id;
    let target = '';
    try {
      if (verb === 'restartService' && typeof args.on === 'string' && args.on.trim()) {
        // `restartService { on }` is how an agent moves a service (docs/hive.md §6.8, §6.9):
        // the copy named restarts if it is up (or crashed); a one-copy service held elsewhere
        // is moved there; otherwise the named copy starts beside the others (`moveVerb`).
        const named = await resolveCopyTarget(scope.workspace, s, args.on);
        if ('error' in named) return named;
        target = named.target;
        await stackStore.runOn(wsId, s.id, target);
      } else {
        const picked = await resolveCopyTarget(scope.workspace, s, args.on);
        if ('error' in picked) return picked;
        target = picked.target;
        if (verb === 'startService') await stackStore.start(wsId, s.id, target);
        else if (verb === 'stopService') await stackStore.stop(wsId, s.id, target);
        else await stackStore.restart(wsId, s.id, target);
      }
      if (verb === 'restartService') await stackStore.waitFor(wsId, copyKey(s.id, target), 10_000);
    } catch (e) {
      // A copy a queued run depends on is never stopped or moved mid-run (docs/hive.md §6.8):
      // an agent's stop or move waits behind the job instead, and says so.
      if (e instanceof LeaseHeldError && verb !== 'startService') {
        const from = parseCopyKey(e.copyKey).target;
        const move = verb === 'restartService' && typeof args.on === 'string' && args.on.trim() && target !== from;
        try {
          const held = await stackStore.runWhenFree(wsId, s.id, from, verb === 'stopService' ? 'stop' : move ? 'retarget' : 'restart', move ? target : null, 'agent');
          logInfo(`stack: agent ${verb} ${s.name} waits behind job ${held.job} (tab ${scope.tab.id})`);
          return { service: s.name, queued_behind: e.lease.job, note: `${s.name} is in use by a queued run; this ${verb === 'stopService' ? 'stop' : 'restart'} happens when that run ends.` };
        } catch (holdErr) {
          return { error: String(holdErr) };
        }
      }
      return { error: String(e) };
    }
    logInfo(`stack: agent ${verb} ${s.name}${target ? ` on ${target}` : ''} (tab ${scope.tab.id})`);
    return { service: serviceView(scope.workspace, s, target) };
  }

  async function handleStackVerb(verb: 'startStack' | 'stopStack', args: { tabId?: string }) {
    const scope = resolveStackScope(args.tabId);
    if ('error' in scope) return scope;
    if (verb === 'startStack') await stackStore.startStack(scope.workspace.id);
    else await stackStore.stopStack(scope.workspace.id);
    logInfo(`stack: agent ${verb} in ${scope.workspace.name} (tab ${scope.tab.id})`);
    return handleListStack(args);
  }

  async function handleWaitForService(args: { tabId?: string; service?: string; timeout?: number; on?: string }) {
    const scope = resolveStackScope(args.tabId);
    if ('error' in scope) return scope;
    const s = resolveService(scope.workspace, args.service);
    if ('error' in s) return s;
    if (s.shared_from) return { service: serviceView(scope.workspace, s), up: stackStore.sharedStatus(s.id)?.status === 'ready' };
    const copy = await resolveCopyTarget(scope.workspace, s, args.on);
    if ('error' in copy) return copy;
    // The MCP server's own response timeout is 120s and starts before this handler runs;
    // a wait that long would answer "Tool response timeout" instead of the status.
    const timeout = Math.min(Math.max(1, args.timeout ?? 30), 100) * 1000;
    const status = await stackStore.waitFor(scope.workspace.id, copyKey(s.id, copy.target), timeout);
    const view = serviceView(scope.workspace, s, copy.target);
    const up = status === 'ready' || status === 'running';
    if (up) return { service: view, up: true };
    const bound = stackStore.boundTab(scope.workspace.id, s.id, copy.target);
    const output = bound ? await getTerminalText(bound.tab.id, 20) : null;
    return { service: view, up: false, output };
  }

  async function handleUpdateService(args: UpdateServiceArgs) {
    const scope = resolveStackScope(args.tabId);
    if ('error' in scope) return scope;
    const s = resolveService(scope.workspace, args.service);
    if ('error' in s) return s;
    if (s.shared_from) return { error: `${s.name} is shared from another workspace; report its endpoint there.` };
    // `on` only picks whose runtime an endpoint report goes to; a definition edit is the
    // service's, every copy's, so one alone never needs a copy picked.
    const reports = args.port !== undefined || args.url !== undefined || args.ready !== undefined || args.note !== undefined;
    const copy = reports || args.on ? await resolveCopyTarget(scope.workspace, s, args.on) : { target: '' };
    if ('error' in copy) return copy;
    // The human's own definition is theirs to change (Hive spike 15): refused whole, so nothing
    // half-applies, and named so the agent knows what it may still report.
    const refused = refusedAgentEdits(s, args);
    if (refused.length) {
      return { error: `"${s.name}" was defined by your human, so only they can change its ${refused.join(', ')}. You may still report its port, url, ready and note.` };
    }
    const patch: Partial<Service> = {};
    if (args.name !== undefined) patch.name = args.name;
    if (args.command !== undefined) patch.command = args.command;
    if (args.cwd !== undefined) patch.cwd = args.cwd;
    if (args.env !== undefined) patch.env = args.env;
    if (args.auto_start !== undefined) patch.auto_start = args.auto_start;
    if (args.restart !== undefined) patch.restart = args.restart;
    if (args.ready_pattern !== undefined) patch.ready_pattern = args.ready_pattern;
    // Every agent definition write is recorded, so the flag stays true of anything an agent wrote.
    if (Object.keys(patch).length) patch.agent_edited = true;
    try {
      if (Object.keys(patch).length) await stackStore.updateService(scope.workspace.id, s.id, patch);
      await stackStore.reportEndpoint(scope.workspace.id, s.id, { port: args.port, url: args.url, ready: args.ready, note: args.note }, 'reported', copy.target);
    } catch (e) {
      return { error: String(e) };
    }
    const fresh = resolveService(scope.workspace, s.id);
    return { service: 'error' in fresh ? serviceView(scope.workspace, s, copy.target) : serviceView(scope.workspace, fresh, copy.target) };
  }

  async function handleCreateService(args: CreateServiceArgs) {
    const scope = resolveStackScope(args.tabId);
    if ('error' in scope) return scope;
    const cwd = args.cwd?.trim() || scope.tab.last_cwd || scope.tab.restore_cwd || '';
    // No name and no command: the agent is asking what this project runs (docs/stack.md
    // §8) — the same list the human's Import checklist shows, from the same scanner.
    if (!args.name?.trim() && !args.command?.trim()) {
      if (!cwd) return { error: 'cwd is required — this tab has not reported a directory yet' };
      try {
        const suggestions = await commands.suggestStack(cwd);
        const existing = new Set((scope.workspace.stack ?? []).map((s) => normalizeTitle(s.name)));
        return {
          suggestions: suggestions.map((s) => ({ ...s, already_in_stack: existing.has(normalizeTitle(s.name)) })),
          note: suggestions.length
            ? 'Call createService with name + command for each one you want registered, then startService.'
            : `Nothing declared in ${cwd} (looked for maiterm.yml, solo.yml, package.json scripts, Procfile, compose, justfile, Makefile).`,
        };
      } catch (e) {
        return { error: String(e) };
      }
    }
    if (!args.name?.trim()) return { error: 'name is required' };
    if (!args.command?.trim()) return { error: 'command is required' };
    if (!cwd) return { error: 'cwd is required — this tab has not reported a directory yet' };
    const before = (scope.workspace.stack ?? []).length;
    try {
      const service = await stackStore.createService(scope.workspace.id, {
        name: args.name, command: args.command, cwd, env: args.env,
        auto_start: args.auto_start, restart: args.restart, ready_pattern: args.ready_pattern ?? null,
        origin: 'agent',
      });
      if (args.note) await stackStore.reportEndpoint(scope.workspace.id, service.id, { note: args.note });
      const created = (scope.workspace.stack ?? []).length > before;
      logInfo(`stack: agent ${created ? 'created' : 'reused'} service ${service.name} (tab ${scope.tab.id})`);
      return { service: serviceView(scope.workspace, service), created };
    } catch (e) {
      return { error: String(e) };
    }
  }

  /** The calling tab, while follow-ups are live. The handler re-checks the preference itself:
   *  the tool list is the first gate, but a client can hold a list from before it was
   *  switched off. */
  function resolveFollowUpTab(tabId?: string): { tab: Tab } | { error: string } {
    if (!preferencesStore.followUpsLive) {
      return { error: 'Follow-ups are off (Preferences → Overlord → Enable follow-ups, which needs the Overlord on).' };
    }
    const loc = resolveActiveTab(tabId);
    if ('error' in loc) return loc;
    return { tab: loc.tab };
  }

  async function handleCreateFollowUp(args: CreateArgs & { tabId?: string }) {
    const scope = resolveFollowUpTab(args.tabId);
    if ('error' in scope) return scope;
    try {
      const r = await followUpsStore.create(scope.tab.id, args, 'agent');
      if (!r.ok) return { error: r.detail, reason: r.reason };
      const trigger = triggerText(r.followUp);
      logInfo(`follow-ups: tab ${scope.tab.id.slice(0, 8)} scheduled ${r.followUp.id.slice(0, 8)} ${trigger ?? `for ${r.followUp.due.at}`}`);
      const script = isScriptKind(r.followUp.due.kind);
      const awaiting = needsApproval(r.followUp, preferencesStore.followUpsScriptsUnattended);
      return {
        scheduled: true,
        id: r.followUp.id,
        ...(trigger ? { trigger } : { due_at: r.followUp.due.at }),
        ...(script ? { approval: awaiting ? 'waiting_for_human' : 'approved', runs_in: r.followUp.due.cwd, ...(r.followUp.due.host ? { runs_on: hostLabel(r.followUp.due.host) } : {}) } : {}),
        expires_at: r.followUp.expires_at ?? null,
        note: awaiting
          ? 'Your human has been asked to approve the script; it does not run until they do. Carry on with other work, or end your turn — you are not woken until it passes. Cancel with cancelFollowUp if it stops mattering.'
          : script
            ? 'The script runs on its schedule without waking you; you are woken only when it passes (or breaks). Cancel with cancelFollowUp if it stops mattering.'
            : 'Delivered back into this tab when due, even mid-turn, framed as ⟦FOLLOW-UP⟧. Cancel with cancelFollowUp if it stops mattering.',
      };
    } catch (e) {
      return { error: String(e) };
    }
  }

  /** Each watch script carries how its runs have gone (Rust, since this launch), so an agent can
   *  see its alarm is actually running — and at what interval — instead of assuming it. */
  async function handleListFollowUps(args: { tabId?: string }) {
    const scope = resolveFollowUpTab(args.tabId);
    if ('error' in scope) return scope;
    const list = followUpsStore.list(scope.tab.id);
    const scripts = new Set((scope.tab.follow_ups ?? []).filter(f => isScriptKind(f.due.kind)).map(f => f.id));
    if (scripts.size === 0) return { follow_ups: list };
    let health: Record<string, WatchStatus> = {};
    try {
      health = await commands.followUpWatchStatus();
    } catch {
      // The list without health is still the list.
    }
    return {
      follow_ups: list.map(v => {
        if (!scripts.has(v.id)) return v;
        const h = health[v.id];
        return {
          ...v,
          runs: h
            ? {
                last_run_at: h.last_run_at,
                last_result: h.last_result,
                detail: h.detail,
                broken_runs_in_a_row: h.broken_runs,
                last_duration_ms: h.last_duration_ms,
                runs_last_hour: h.runs_last_hour,
                mean_interval_secs: h.mean_interval_secs,
                waited_for_a_run_slot: h.slot_waits,
                unreachable_since: h.unreachable_since,
              }
            : 'not run since maiTerm started',
        };
      }),
    };
  }

  async function handleCancelFollowUp(args: { tabId?: string; id?: string }) {
    const scope = resolveFollowUpTab(args.tabId);
    if ('error' in scope) return scope;
    if (!args.id?.trim()) return { error: 'id is required — from listFollowUps or createFollowUp.' };
    try {
      const done = await followUpsStore.cancel(scope.tab.id, args.id.trim());
      return done ? { cancelled: args.id.trim() } : { error: `No follow-up ${args.id.trim()} on this tab — listFollowUps shows what is pending.` };
    } catch (e) {
      return { error: String(e) };
    }
  }

  async function handleRemoveService(args: { tabId?: string; service?: string }) {
    const scope = resolveStackScope(args.tabId);
    if ('error' in scope) return scope;
    const s = resolveService(scope.workspace, args.service);
    if ('error' in s) return s;
    if (s.origin === 'human') return { error: `"${s.name}" was added by your human — only they can remove it.` };
    try {
      await stackStore.removeService(scope.workspace.id, s.id);
    } catch (e) {
      return { error: String(e) };
    }
    logInfo(`stack: agent removed service ${s.name} (tab ${scope.tab.id})`);
    return { removed: s.name };
  }

  function handleGetTabNotes(args: { tabId?: string }) {
    if (!args.tabId) {
      return { error: 'tabId is required. Call initSession first so the MCP server can auto-inject your session tab.' };
    }
    const loc = findTabLocation(args.tabId);
    // Archived tabs are readable. `hasNotes` was visible on them while the notes themselves
    // were not, so the only way to find out what was in one was to restore it — which is a
    // silly price for reading a note, and exactly backwards when the notes are how you decide
    // whether it is worth restoring. READ only: the write paths keep using findTabLocation,
    // since an archived tab has no pane to render an edit into.
    if (!loc) {
      const archived = findArchivedTab(args.tabId);
      if (archived) {
        return {
          tabId: archived.tab.id,
          displayName: archived.tab.archived_name ?? archived.tab.name,
          notes: archived.tab.notes ?? null,
          notesMode: archived.tab.notes_mode ?? null,
          archived: true,
          archivedAt: archived.tab.archived_at ?? null,
          workspaceId: archived.workspace.id,
          readOnly: 'This tab is archived — restoreArchivedTab first if you need to change its notes.',
        };
      }
      return { error: `Tab not found: ${args.tabId}` };
    }
    const tab = loc.tab;

    return {
      tabId: tab.id,
      displayName: tabDisplayName(tab),
      notes: tab.notes ?? null,
      notesMode: tab.notes_mode ?? null,
    };
  }

  async function handleSetTabNotes(args: { tabId?: string; notes: string | null; mode?: string }) {
    // tabId is auto-injected by the Rust MCP server from session affinity.
    // If it's missing here, the caller never initialised a session — do NOT
    // fall back to the currently-active tab, or a tab switch mid-call will
    // silently misroute notes to the wrong tab.
    if (!args.tabId) {
      return { error: 'tabId is required. Call initSession first so the MCP server can auto-inject your session tab.' };
    }
    const loc = findTabLocation(args.tabId);
    if (!loc) return { error: `Tab not found: ${args.tabId}` };
    const tab = loc.tab;
    const wsId = loc.workspace.id;
    const paneId = loc.pane.id;

    const notes = args.notes === '' ? null : args.notes;
    await workspacesStore.setTabNotes(wsId, paneId, tab.id, notes);
    if (args.mode) {
      await workspacesStore.setTabNotesMode(wsId, paneId, tab.id, args.mode);
    }

    // Auto-open notes panel so the user sees the written content
    if (notes !== null) {
      if (preferencesStore.notesScope !== 'tab') {
        await preferencesStore.setNotesScope('tab');
      }
      if (!workspacesStore.isNotesVisible(tab.id)) {
        workspacesStore.toggleNotes(tab.id);
      }
    }

    return { success: true, tabId: tab.id };
  }

  async function handleEditTabNotes(args: { tabId?: string; old_string?: string; new_string?: string; edits?: { old_string: string; new_string: string }[] }) {
    if (!args.tabId) {
      return { error: 'tabId is required. Call initSession first so the MCP server can auto-inject your session tab.' };
    }
    const loc = findTabLocation(args.tabId);
    if (!loc) return { error: `Tab not found: ${args.tabId}` };
    const tab = loc.tab;
    const wsId = loc.workspace.id;
    const paneId = loc.pane.id;

    let current = tab.notes ?? '';
    if (!current) return { error: 'Tab has no notes to edit. Use setTabNotes to create notes.' };

    // Build edits list from either single old_string/new_string or edits array
    const editList = args.edits ?? (args.old_string != null ? [{ old_string: args.old_string, new_string: args.new_string ?? '' }] : []);
    if (editList.length === 0) return { error: 'Provide old_string/new_string or an edits array.' };

    for (let i = 0; i < editList.length; i++) {
      const edit = editList[i];
      const idx = current.indexOf(edit.old_string);
      if (idx === -1) return { error: `Edit ${i + 1}/${editList.length}: old_string not found in notes.`, failed_edit: edit };
      const secondIdx = current.indexOf(edit.old_string, idx + 1);
      if (secondIdx !== -1) return { error: `Edit ${i + 1}/${editList.length}: old_string matches multiple locations. Provide more context.`, failed_edit: edit, applied: i };
      current = current.slice(0, idx) + edit.new_string + current.slice(idx + edit.old_string.length);
    }

    await workspacesStore.setTabNotes(wsId, paneId, tab.id, current || null);

    return { success: true, tabId: tab.id, edits_applied: editList.length };
  }

  // --- Workspace notes tools ---

  function handleListWorkspaceNotes(args: { workspaceId?: string; tabId?: string }) {
    const ws = resolveWorkspaceForNote(args);
    if (!ws) return { error: `Workspace not found${args.workspaceId ? `: ${args.workspaceId}` : ''}` };

    return {
      workspaceId: ws.id,
      workspaceName: ws.name,
      notes: ws.workspace_notes.map(note => ({
        id: note.id,
        preview: note.content.length > 100 ? note.content.slice(0, 100) + '...' : note.content,
        mode: note.mode ?? null,
        created_at: note.created_at,
        updated_at: note.updated_at,
      })),
    };
  }

  function handleReadWorkspaceNote(args: { workspaceId?: string; tabId?: string; noteId: string }) {
    const ws = resolveWorkspaceForNote(args);
    if (!ws) return { error: `Workspace not found${args.workspaceId ? `: ${args.workspaceId}` : ''}` };

    const note = ws.workspace_notes.find(n => n.id === args.noteId);
    if (!note) return { error: `Note not found: ${args.noteId}` };

    return {
      id: note.id,
      content: note.content,
      mode: note.mode ?? null,
      created_at: note.created_at,
      updated_at: note.updated_at,
    };
  }

  async function handleWriteWorkspaceNote(args: { workspaceId?: string; tabId?: string; noteId?: string; content: string; mode?: string | null }) {
    const ws = resolveWorkspaceForNote(args);
    if (!ws) return { error: `Workspace not found${args.workspaceId ? `: ${args.workspaceId}` : ''}` };

    let resultNoteId: string;
    let action: string;

    if (args.noteId) {
      // Update existing
      const note = ws.workspace_notes.find(n => n.id === args.noteId);
      if (!note) return { error: `Note not found: ${args.noteId}` };
      await workspacesStore.updateWorkspaceNote(ws.id, args.noteId, args.content, args.mode ?? note.mode ?? null);
      resultNoteId = args.noteId;
      action = 'updated';
    } else {
      // Create new
      const note = await workspacesStore.addWorkspaceNote(ws.id, args.content, args.mode ?? null);
      if (!note) return { error: 'Failed to create note' };
      resultNoteId = note.id;
      action = 'created';
    }

    // NOTE: do not auto-open the notes panel here. Workspace-note writes are
    // frequent (mesh agents emit status notes continuously), and the old
    // auto-open targeted the *active* workspace's tab rather than `ws`, so a
    // note written in one workspace would pop the panel open in whatever
    // workspace the user was currently looking at. Agents that genuinely want
    // to surface a note should call the openNotesPanel tool explicitly.

    return { success: true, noteId: resultNoteId, action };
  }

  async function handleDeleteWorkspaceNote(args: { workspaceId?: string; tabId?: string; noteId: string }) {
    const ws = resolveWorkspaceForNote(args);
    if (!ws) return { error: `Workspace not found${args.workspaceId ? `: ${args.workspaceId}` : ''}` };

    const note = ws.workspace_notes.find(n => n.id === args.noteId);
    if (!note) return { error: `Note not found: ${args.noteId}` };

    await workspacesStore.deleteWorkspaceNote(ws.id, args.noteId);
    return { success: true, noteId: args.noteId };
  }

  // --- Move note tool ---

  async function handleMoveNote(args: { direction: string; tabId?: string; workspaceId?: string; noteId?: string; force?: boolean }) {
    const force = args.force ?? false;

    if (args.direction === 'tab_to_workspace') {
      // Resolve tab
      let tab: Tab;
      let wsId: string;
      let paneId: string;
      if (args.tabId) {
        const loc = findTabLocation(args.tabId);
        if (!loc) return { error: `Tab not found: ${args.tabId}` };
        tab = loc.tab;
        wsId = args.workspaceId ?? loc.workspace.id;
        paneId = loc.pane.id;
      } else {
        const ws = workspacesStore.activeWorkspace;
        const pane = ws?.panes.find(p => p.id === ws.active_pane_id);
        tab = pane?.tabs.find(t => t.id === pane.active_tab_id) as Tab;
        if (!ws || !pane || !tab) return { error: 'No active tab' };
        wsId = args.workspaceId ?? ws.id;
        paneId = pane.id;
      }

      if (!tab.notes?.trim()) return { error: 'Tab has no notes to move' };

      // Create workspace note from tab content
      const note = await workspacesStore.addWorkspaceNote(wsId, tab.notes, tab.notes_mode ?? null);
      if (!note) return { error: 'Failed to create workspace note' };

      // Clear tab notes
      await workspacesStore.setTabNotes(wsId, paneId, tab.id, null);

      // Switch notes panel to workspace list view
      await preferencesStore.setNotesScope('workspace');

      return { success: true, direction: 'tab_to_workspace', noteId: note.id, tabId: tab.id };

    } else if (args.direction === 'workspace_to_tab') {
      if (!args.noteId) return { error: 'noteId is required for workspace_to_tab' };

      // Resolve workspace + note
      const ws = resolveWorkspace(args.workspaceId);
      if (!ws) return { error: `Workspace not found${args.workspaceId ? `: ${args.workspaceId}` : ''}` };
      const note = ws.workspace_notes.find(n => n.id === args.noteId);
      if (!note) return { error: `Note not found: ${args.noteId}` };

      // Resolve tab
      let tab: Tab;
      let paneId: string;
      const tabWsId = ws.id;
      if (args.tabId) {
        const loc = findTabLocation(args.tabId);
        if (!loc) return { error: `Tab not found: ${args.tabId}` };
        tab = loc.tab;
        paneId = loc.pane.id;
      } else {
        const pane = ws.panes.find(p => p.id === ws.active_pane_id);
        tab = pane?.tabs.find(t => t.id === pane.active_tab_id) as Tab;
        if (!pane || !tab) return { error: 'No active tab' };
        paneId = pane.id;
      }

      // Check for conflict
      if (tab.notes?.trim() && !force) {
        return {
          error: 'Tab already has notes. Set force: true to overwrite, or read both notes first to merge manually.',
          existingTabNotes: tab.notes.length > 100 ? tab.notes.slice(0, 100) + '...' : tab.notes,
        };
      }

      // Move: set tab notes from workspace note content, then delete workspace note
      await workspacesStore.setTabNotes(tabWsId, paneId, tab.id, note.content);
      if (note.mode) {
        await workspacesStore.setTabNotesMode(tabWsId, paneId, tab.id, note.mode);
      }
      await workspacesStore.deleteWorkspaceNote(ws.id, args.noteId);

      // Switch notes panel to tab view
      await preferencesStore.setNotesScope('tab');

      return { success: true, direction: 'workspace_to_tab', noteId: args.noteId, tabId: tab.id };

    } else {
      return { error: `Invalid direction: ${args.direction}. Must be 'tab_to_workspace' or 'workspace_to_tab'.` };
    }
  }

  // --- Tab context tool ---

  async function getTerminalText(tabId: string, lineCount: number): Promise<string | null> {
    const instance = terminalsStore.get(tabId);
    if (instance) {
      // Live terminal — read from Rust alacritty_terminal buffer
      try {
        const text = await commands.getTerminalRecentText(instance.ptyId, lineCount);
        return text.trimEnd() || null;
      } catch {
        // Terminal may have been killed, fall through to persisted scrollback
      }
    }

    // Unmounted terminal — read from SQLite via Rust
    try {
      const text = await commands.getSavedScrollbackText(tabId, lineCount);
      if (text) return text;
    } catch {
      // Tab may not have scrollback saved
    }
    return null;
  }

  function getEditorText(tabId: string, lineCount: number): string | null {
    const entry = getEditorByTabId(tabId);
    if (entry?.view) {
      const doc = entry.view.state.doc;
      const totalLines = doc.lines;
      const startLine = Math.max(1, totalLines - lineCount + 1);
      const from = doc.line(startLine).from;
      return doc.sliceString(from).trimEnd() || null;
    }
    return null;
  }

  async function handleGetTabContext(args: { tabIds?: string[]; lines?: number }) {
    const lineCount = args.lines ?? 50;

    // Collect all tabs across workspaces
    const allTabs: { tab: Tab; workspace: Workspace; pane: Pane }[] = [];
    for (const ws of workspacesStore.workspaces) {
      for (const pane of ws.panes) {
        for (const tab of pane.tabs) {
          allTabs.push({ tab, workspace: ws, pane });
        }
      }
    }

    // Decide which tabs to include
    let targetTabs: typeof allTabs;
    if (args.tabIds && args.tabIds.length > 0) {
      const idSet = new Set(args.tabIds);
      targetTabs = allTabs.filter(t => idSet.has(t.tab.id));
    } else if (allTabs.length < 10) {
      targetTabs = allTabs;
    } else {
      return {
        error: `Too many tabs (${allTabs.length}) to return all context. Use listWorkspaces to find candidates, then pass specific tabIds.`,
        totalTabs: allTabs.length,
      };
    }

    const results = await Promise.all(targetTabs.map(async ({ tab, workspace, pane }) => {
      const tabType = tab.tab_type ?? 'terminal';
      let content: string | null = null;

      if (tabType === 'terminal') {
        content = await getTerminalText(tab.id, lineCount);
      } else if (tabType === 'editor') {
        content = getEditorText(tab.id, lineCount);
      }
      // diff tabs: no context extraction needed

      const claude = claudeStateStore.getState(tab.id);
      return {
        tabId: tab.id,
        displayName: tabDisplayName(tab),
        tabType,
        workspace: workspace.name,
        workspaceId: workspace.id,
        pane: pane.name,
        isActive: tab.id === pane.active_tab_id && workspace.id === workspacesStore.activeWorkspaceId,
        hasNotes: !!tab.notes,
        ...(tab.editor_file ? { filePath: tab.editor_file.file_path } : {}),
        ...(claude ? { claudeState: claude.state, claudeTool: claude.toolName } : {}),
        content,
      };
    }));

    return { tabs: results, lineCount };
  }

  // --- Notes panel tools ---

  function handleOpenNotesPanel(args: { tabId?: string; open?: boolean }) {
    let tab: Tab | undefined;

    if (args.tabId) {
      const loc = findTabLocation(args.tabId);
      if (!loc) return { error: `Tab not found: ${args.tabId}` };
      tab = loc.tab;
    } else {
      const ws = workspacesStore.activeWorkspace;
      const pane = ws?.panes.find(p => p.id === ws.active_pane_id);
      tab = pane?.tabs.find(t => t.id === pane.active_tab_id);
    }
    if (!tab) return { error: 'No active tab' };

    const isVisible = workspacesStore.isNotesVisible(tab.id);
    const shouldOpen = args.open ?? !isVisible;

    if (shouldOpen !== isVisible) {
      workspacesStore.toggleNotes(tab.id);
    }

    return { success: true, tabId: tab.id, open: shouldOpen, scope: preferencesStore.notesScope };
  }

  async function handleSetNotesScope(args: { scope: string }) {
    if (args.scope !== 'tab' && args.scope !== 'workspace') {
      return { error: `Invalid scope: ${args.scope}. Must be 'tab' or 'workspace'.` };
    }
    await preferencesStore.setNotesScope(args.scope);
    return { success: true, scope: args.scope };
  }

  function handleGetActiveTab() {
    const ws = workspacesStore.workspaces.find(w => w.id === workspacesStore.activeWorkspaceId);
    if (!ws) return { error: 'No active workspace' };
    const pane = ws.panes.find(p => p.id === ws.active_pane_id);
    if (!pane) return { error: 'No active pane' };
    const tab = pane.tabs.find(t => t.id === pane.active_tab_id);
    if (!tab) return { error: 'No active tab' };
    const claude = claudeStateStore.getState(tab.id);
    return {
      windowId: workspacesStore.windowId,
      windowLabel: workspacesStore.windowLabel,
      workspace: { id: ws.id, name: ws.name },
      pane: { id: pane.id },
      tab: {
        id: tab.id,
        displayName: tabDisplayName(tab),
        tabType: tab.tab_type ?? 'terminal',
        hasNotes: !!tab.notes,
        notesOpen: !!tab.notes_open,
        ...(claude ? { claudeState: claude.state, claudeTool: claude.toolName } : {}),
      },
    };
  }

  /** `blocker.run_in` → the tab id the card's command is for (docs/tasks.md §3.1.3). Only a
   *  tab the caller can already message: a mesh peer (resolved as sendToBridgedAgent does) or
   *  its live bridge partner. Any other tab would let an agent aim a command, run with the
   *  human's click, at a session it has no business in. */
  function resolveRunIn(callerTabId: string, name: string): { ok: true; tabId: string } | { ok: false; detail: string } {
    const mesh = agentMeshStore.resolvePeer(callerTabId, name);
    if (mesh?.ok) return { ok: true, tabId: mesh.tabId };
    if (agentBridgeStore.isBridgedToLivePartner(callerTabId) && agentBridgeStore.matchesPartner(callerTabId, name)) {
      const partner = agentBridgeStore.getPartnerTabId(callerTabId);
      if (partner) return { ok: true, tabId: partner };
    }
    if (mesh && !mesh.ok) {
      return { ok: false, detail: mesh.error.startsWith('Cannot send to yourself') ? 'blocker.run_in names your own tab: leave it out for a command for your own tab.' : `blocker.run_in: ${mesh.error}` };
    }
    return { ok: false, detail: `blocker.run_in "${name}" is not one of your mesh peers or your bridge partner, the only tabs a card's command can be for.` };
  }

  /** Parse an agent's blocker and resolve its `run_in`. */
  function agentBlocker(raw: BlockerInput, callerTabId: string): { ok: true; blocker: TaskBlocker } | { ok: false; detail: string } {
    const parsed = parseBlocker(raw, 'agent');
    if (!parsed.ok) return parsed;
    const name = typeof raw.run_in === 'string' ? raw.run_in.trim() : '';
    if (!name) return parsed;
    const target = resolveRunIn(callerTabId, name);
    if (!target.ok) return target;
    return { ok: true, blocker: { ...parsed.blocker, run_in: target.tabId } };
  }

  // --- Agent Bridge tools ---

  /** Does `recipient` name one of this tab's mesh peers, by any name the mesh router resolves
   *  (`meshKnowsName`: handle, role, a linked mesh's bare tab name, former name, stale
   *  `Workspace/` prefix)? Used to keep the mesh ahead of the bridge when a name could mean
   *  either — one matcher, so the two can't drift apart. */
  function namesMeshPeer(tabId: string, recipient: string): boolean {
    return meshKnowsName(agentMeshStore.rosterForTab(tabId).filter((m) => m.tabId !== tabId), recipient);
  }

  /** A tab can hold a 1:1 bridge AND sit on a mesh, so the send is routed by what the
   *  caller ASKED for, not by where it sits: a recipient or topic names a mesh thread; a
   *  bare message goes to the bridge partner when there is one. Routing by membership
   *  alone (the old rule) sent every mesh member's bare reply to the mesh — in a 2-agent
   *  mesh that is a silent misroute, since the router accepts an omitted recipient there.
   *
   *  The mesh wins any name it can resolve. A recipient that names a mesh peer is a mesh
   *  send even when that peer is ALSO the bridge partner (a fork spawned beside a mesh
   *  caller is exactly that) — the mesh has the topics, the loop control and the cockpit,
   *  and the bridge has none of them. Only a recipient the mesh does NOT know, and that
   *  names the partner, is taken as the bridge (topic ignored). */
  async function handleSendToBridgedAgent(args: { tabId?: string; message: string; recipient?: string; topic?: string }) {
    const loc = resolveActiveTab(args.tabId);
    if ('error' in loc) return loc;
    const tabId = loc.tab.id;
    const bridged = agentBridgeStore.isBridgedToLivePartner(tabId);
    const inMesh = agentMeshStore.isMeshTab(tabId);
    const recipient = args.recipient?.trim() ?? '';
    if (
      bridged && recipient &&
      agentBridgeStore.matchesPartner(tabId, recipient) &&
      !(inMesh && namesMeshPeer(tabId, recipient))
    ) {
      const r = await agentBridgeStore.sendFromTab(tabId, args.message);
      return args.topic && r.ok ? { ...r, note: `${r.note} (Sent over your 1:1 bridge — it has no topics, so "${args.topic}" was ignored.)` } : r;
    }
    if (inMesh && (recipient || args.topic || !bridged)) {
      return agentMeshStore.sendFromTab(tabId, { recipient: args.recipient, topic: args.topic, message: args.message });
    }
    return agentBridgeStore.sendFromTab(tabId, args.message);
  }

  /** Both views at once: the 1:1 partner (if any) and the mesh roster (if any), so a tab
   *  that has both can see both. Shape is unchanged for a tab that has only one. The
   *  note must agree with the dispatch above, which keys on a LIVE partner: a bridge whose
   *  partner tab is gone still reports `bridged: true` (with `available: false`), but a bare
   *  send from a mesh tab then goes to the mesh — say so, or the agent talks to the wrong
   *  peer believing it reached its partner. */
  function handleGetBridgedAgent(args: { tabId?: string }) {
    const loc = resolveActiveTab(args.tabId);
    if ('error' in loc) return loc;
    const bridge = agentBridgeStore.getBridgeInfo(loc.tab.id);
    if (!agentMeshStore.isMeshTab(loc.tab.id)) return bridge;
    const mesh = agentMeshStore.listPeers(loc.tab.id);
    if (!bridge.bridged) return { ...mesh, bridged: false };
    const partnerOnMesh = !!bridge.partner && namesMeshPeer(loc.tab.id, bridge.partner.tabId);
    const note = !agentBridgeStore.isBridgedToLivePartner(loc.tab.id)
      ? 'Your 1:1 bridge partner is no longer available (its tab is gone), so sendToBridgedAgent routes to the mesh — a recipient and topic are required.'
      : partnerOnMesh
        ? 'Your 1:1 bridge partner is also a peer on this mesh. Address it with a recipient and topic like any mesh peer; only a message with NO recipient and NO topic goes over the bridge.'
        : 'You hold a 1:1 bridge AND sit on a mesh. sendToBridgedAgent with no recipient/topic (or recipient = your partner) goes over the bridge; a recipient/topic goes to the mesh.';
    return { ...bridge, mesh, note };
  }

  function handleListBridgedPeers(args: { tabId?: string }) {
    const loc = resolveActiveTab(args.tabId);
    if ('error' in loc) return loc;
    return agentMeshStore.listPeers(loc.tab.id);
  }

  function handleListTopics(args: { tabId?: string }) {
    const loc = resolveActiveTab(args.tabId);
    if ('error' in loc) return loc;
    return agentMeshStore.listTopics(loc.tab.id);
  }

  function handleStartTopic(args: { tabId?: string; label: string }) {
    const loc = resolveActiveTab(args.tabId);
    if ('error' in loc) return loc;
    if (!args.label || !args.label.trim()) return { error: 'label is required to start a topic.' };
    return agentMeshStore.startTopic(loc.tab.id, args.label);
  }

  function handleCompleteTopic(args: { tabId?: string; topicId: string }) {
    const loc = resolveActiveTab(args.tabId);
    if ('error' in loc) return loc;
    if (!args.topicId) return { error: 'topicId is required.' };
    return agentMeshStore.completeTopic(loc.tab.id, args.topicId, false);
  }

  // --- maiTerm task tools (docs/tasks.md §5) ---
  //
  // Every call resolves "this project" from the CALLING TAB's workspace, so a tab can
  // neither read nor write another project's list. The tools are also listed in
  // PEER_ADDRESSING_TOOLS server-side, so a deduced (rather than stated) identity is
  // refused outright before reaching here.

  interface TaskToolInput {
    title?: string;
    detail?: string | null;
    /** Optional per-task workstream name; overrides the call-level `workstream` (empty/null leaves loose). */
    workstream?: string | null;
    /** Declared as an enum in the schema, but nothing enforces it at runtime — typed as a
     *  plain string so the coercion is visibly required rather than assumed. */
    status?: string;
    blocked_by?: string[];
    assign_to_me?: boolean;
    /** Files the task straight into Blocked with this reason (docs/tasks.md §3.1). */
    blocker?: BlockerInput;
    /** Who judges it in Review: "human" | "agent" (docs/tasks-run-order.md §6.2). */
    reviewer?: string;
  }

  interface TaskToolUpdate {
    id?: string;
    status?: string;
    title?: string;
    detail?: string | null;
    workstream?: string | null;
    blocked_by?: string[];
    /** Incremental dependency edits. `blocked_by` replaces the whole array, which is
     *  last-write-wins against any concurrent edit (docs/tasks.md §8.2 — the store persists
     *  a WHOLE workspace list per write); these two add and remove single edges instead. */
    block_on?: string[];
    unblock_from?: string[];
    /** A tab id, the literal "me", or null to release. Absent means leave the assignee
     *  alone — `null` and absent are different answers and must stay so. */
    assign_to?: string | null;
    /** One line appended to the task's log. Never replaces `detail`. */
    note?: string;
    /** Sets the reason a task is Blocked (and moves it there), or null to clear it. */
    blocker?: BlockerInput | null;
    /** Who judges it in Review: "human" | "agent". Moving into review without one stamps
     *  "agent" (docs/tasks-run-order.md §6.2, `settleReviewer`). */
    reviewer?: string;
    /** Where it goes in its tab's run order: "top", "bottom", or a task id to sit right above. */
    position?: string;
  }

  /** The shape agents see. Deliberately not the raw Task: `normalized_title` is an
   *  internal dedup key and would only invite an agent to try to set it. */
  /** Names a prerequisite parked with an archived tab, and says which tab holds it.
   *
   *  `Tab.archived_tasks` is off every list the tools read, so such a blocker arrived as a
   *  bare id that resolved to nothing in the payload — an agent was told it was waiting on
   *  something it could neither see nor act on. It can act: `restoreArchivedTab` takes the
   *  tab id this carries. */
  const parkedLookup = (id: string) => {
    const held = workspacesStore.parkedTasks.get(id);
    return held
      ? { title: held.task.title, status: held.task.status, tab_id: held.tabId, tab_name: held.tabName }
      : undefined;
  };

  function taskForAgent(t: Task, all: Task[], selfTabId: string, workstream?: string, noteTail = 3) {
    const parked = workspacesStore.parkedTaskIds;
    // Blockers RESOLVED, not raw ids. An agent handed `["a3f8…"]` had to scan the whole
    // list to learn what it was waiting on — and on a `scope: 'tab'` list the prerequisite
    // is frequently on another tab and not in the payload at all, so the id resolved to
    // nothing it could see. `state` is the part that decides anything: `met` is finished,
    // `waiting` is live, `parked` is off-list with an archived tab (still blocks), `gone`
    // is deleted (does not). A `waiting` blocker sitting in `dropped` is the case worth
    // reading — nobody intends to do it, and this task is waiting anyway.
    const blockers = resolveBlockers(t, all, parked, parkedLookup);
    // The reverse edge: who is waiting on THIS. Nothing answered it before, and it is what
    // an agent needs before it goes idle — "who did I just unblock". Empty for almost every
    // row, so it costs nothing on the rows that don't block anything.
    const waiters = blocking(t, all);
    return {
      id: t.id,
      title: t.title,
      ...(workstream ? { workstream } : {}),
      ...(t.detail ? { detail: t.detail } : {}),
      status: effectiveStatus(t, all, parked),
      assignee: t.tab_id === selfTabId ? 'you' : (t.tab_id ?? 'unassigned'),
      ...(blockers.length ? { blocked_by: blockers } : {}),
      ...(waiters.length ? { blocking: waiters.map((w) => ({ id: w.id, title: w.title })) } : {}),
      ...(t.blocker ? { blocker: t.blocker } : {}),
      // Omitted when empty, like the other optional fields.
      ...(t.reviewer ? { reviewer: t.reviewer } : {}),
      ...(t.awaiting_check && t.status === 'done' ? { awaiting_check: true } : {}),
      // The tail of the log, not all of it. A workspace-scope list carries every row, and
      // the newest few notes are what says why a task is where it is — the older ones are
      // history the agent can ask for by narrowing to `scope: 'tab'`.
      ...(t.notes?.length
        ? { notes: t.notes.slice(-noteTail).map((n) => ({ at: n.at, by: n.by, text: n.text })) }
        : {}),
      origin: t.origin,
      updated_at: t.updated_at,
    };
  }

  /** Truncation order: what a caller can least afford to lose comes first.
   *
   *  A list that grows without bound has to be cut somewhere, and cutting in stored order
   *  drops whatever happens to be last — routinely the task the agent is working on, while
   *  a year of finished rows survives above it. Ranked instead, so `limit` eats history. */
  const LANE_RANK: Record<TaskStatus, number> = {
    active: 0, blocked: 1, review: 2, todo: 3, backlog: 4, done: 5, dropped: 6,
  };

  function handleListTasks(args: {
    tabId?: string;
    scope?: 'tab' | 'workspace';
    status?: string[];
    ready?: boolean;
    limit?: number;
  }) {
    const loc = resolveActiveTab(args.tabId);
    if ('error' in loc) return loc;
    const warnings = checkListTasksArgs(args);
    const warnField = warnings.length ? { warnings } : {};
    const statusErr = validateStringArrayArg(args.status, 'status', '["active", "blocked"]');
    if (statusErr) return { error: statusErr, ...warnField };
    const statusFilter = args.status ?? [];

    const all = tasksStore.forWorkspace(loc.workspace.id);
    const parked = workspacesStore.parkedTaskIds;
    const tabScope = args.scope === 'tab';
    let scoped = tabScope ? all.filter((t) => t.tab_id === loc.tab.id) : all;
    const total = scoped.length;

    // Lane is matched on the EFFECTIVE status, the one the board and this tool both show —
    // filtering on the stored value would omit a task the same call reports as `blocked`.
    const laneOf = (t: Task) => effectiveStatus(t, all, parked);
    if (statusFilter.length) {
      const want = new Set(statusFilter.map((s) => coerceStatus(s)));
      scoped = scoped.filter((t) => want.has(laneOf(t)));
    }
    // "What can I pick up right now", which is the question `listTasks` was always being
    // asked and could only answer by returning everything. Unmet dependencies are the part
    // an agent cannot work out for itself when the prerequisite is on another tab.
    if (args.ready) {
      scoped = scoped.filter(
        (t) =>
          isInFlight(t) &&
          !hasUnmetDeps(t, all, parked) &&
          (t.tab_id === loc.tab.id || !t.tab_id),
      );
    }

    // A workspace list carries every row in the project, so it gets the tail of each log —
    // enough to say why a task sits where it does. Narrowing to your own tab is the way to
    // ask for the whole log, and it costs nothing there.
    const noteTail = tabScope ? TASK_NOTE_CAP : 3;
    const nameOf = (id: string | null | undefined) =>
      tasksStore.workstream(loc.workspace.id, id)?.name;

    const matched = scoped.length;
    const rawLimit = typeof args.limit === 'number' && Number.isFinite(args.limit) ? Math.floor(args.limit) : 100;
    const limit = Math.min(Math.max(1, rawLimit), 500);
    if (matched > limit) {
      scoped = [...scoped].sort((a, b) => LANE_RANK[laneOf(a)] - LANE_RANK[laneOf(b)]).slice(0, limit);
    }

    // Grouped by workstream, because that is the structure the agent is meant to work in:
    // a flat list would invite it to treat two separate jobs as one.
    const groups = new Map<string, { workstream: string | null; tasks: unknown[] }>();
    for (const t of scoped) {
      const key = t.workstream_id ?? '';
      if (!groups.has(key)) groups.set(key, { workstream: nameOf(t.workstream_id) ?? null, tasks: [] });
      groups.get(key)!.tasks.push(taskForAgent(t, all, loc.tab.id, nameOf(t.workstream_id), noteTail));
    }
    // Groups in the run order the panel shows (docs/tasks-run-order.md §2): workstreams in their
    // stored order, loose tasks last — so "the order of your list is the order to work in" holds
    // for what the agent reads, not only for what the human sees.
    const streamRank = new Map(tasksStore.workstreams(loc.workspace.id).map((w, i) => [w.id, i]));
    const rankOf = (key: string) => (key ? (streamRank.get(key) ?? streamRank.size) : streamRank.size + 1);
    const orderedGroups = [...groups.entries()].sort(([a], [b]) => rankOf(a) - rankOf(b)).map(([, g]) => g);
    return {
      workspace: loc.workspace.name,
      scope: tabScope ? 'tab' : 'workspace',
      workstreams: orderedGroups,
      // Only when something was left out, and always with the way to get at it. A silently
      // short list is indistinguishable from a project with fewer tasks in it.
      ...(matched > scoped.length
        ? {
            truncated: {
              shown: scoped.length,
              matched,
              detail: `${matched - scoped.length} more match. Rows are ordered active → blocked → review → todo → backlog → done → dropped, so what is missing is the tail of that. Narrow with status, ready, or scope 'tab', or raise limit (max 500).`,
            },
          }
        : {}),
      // Every job in this project, including ones whose tasks are all outside the filter or
      // on another tab — so an agent naming a workstream on createTasks can reuse a spelling
      // that exists rather than minting a near-duplicate it cannot see.
      ...(tabScope || statusFilter.length || args.ready
        ? { all_workstreams: tasksStore.workstreams(loc.workspace.id).map((w) => w.name) }
        : {}),
      ...(matched !== total ? { filtered_from: total } : {}),
      ...warnField,
    };
  }

  function handleCreateTasks(args: { tabId?: string; workstream?: string; tasks?: TaskToolInput[] }) {
    const loc = resolveActiveTab(args.tabId);
    if ('error' in loc) return loc;
    const rawTasks = Array.isArray(args.tasks) ? args.tasks : [];
    const indexedInputs = rawTasks
      .map((t, rawIdx) => ({ t, rawIdx }))
      .filter((x): x is { t: TaskToolInput; rawIdx: number } => Boolean(x.t && typeof x.t === 'object' && typeof x.t.title === 'string' && x.t.title.trim()));
    const warnings = checkCreateTasksArgs(args, { reportSkipped: indexedInputs.length > 0 });
    const warnField = warnings.length ? { warnings } : {};
    if (!indexedInputs.length) {
      return { error: 'tasks must be a non-empty array of { title }.', ...warnField };
    }
    const reserved = indexedInputs.find(({ t }) => isReservedTaskTitle(t.title!));
    if (reserved) {
      return { error: `"${reserved.t.title!.trim()}" is a title maiTerm keeps for its own questions to your human. Nothing was created.`, ...warnField };
    }
    const callWsErr = validateOptionalStringArg(args.workstream, 'workstream', { allowNull: true });
    if (callWsErr) {
      return { error: `${callWsErr} Nothing was created.`, ...warnField };
    }
    // Validated before anything is written, so a bad field on the third item doesn't leave
    // the first two created and the agent unsure which of its list landed.
    const blockers = new Map<number, TaskBlocker>();
    for (const [i, { t, rawIdx }] of indexedInputs.entries()) {
      const fieldErr =
        validateOptionalStringArg(t.detail, 'detail', { allowNull: true }) ??
        validateOptionalStringArg(t.status, 'status') ??
        validateOptionalStringArg(t.workstream, 'workstream', { allowNull: true }) ??
        validateStringArrayArg(t.blocked_by, 'blocked_by', '["<task-id>"]') ??
        (t.assign_to_me !== undefined && typeof t.assign_to_me !== 'boolean'
          ? 'assign_to_me must be a boolean.'
          : null) ??
        (t.reviewer !== undefined && !isReviewerAsk(t.reviewer)
          ? 'reviewer must be "human" or "agent".'
          : null);
      if (fieldErr) {
        return { error: `tasks[${rawIdx}] "${t.title!.trim()}": ${fieldErr} Nothing was created.`, ...warnField };
      }
      if (!t.blocker) continue;
      const parsed = agentBlocker(t.blocker, loc.tab.id);
      if (parsed.ok && parsed.blocker.run_in && t.assign_to_me === false) {
        return { error: `tasks[${rawIdx}] "${t.title!.trim()}": a card whose command is for another tab (blocker.run_in) stays on the tab that asked, so it can't go on an unassigned task. Nothing was created.`, ...warnField };
      }
      if (!parsed.ok) return { error: `tasks[${rawIdx}] "${t.title!.trim()}": ${parsed.detail} Nothing was created.`, ...warnField };
      blockers.set(i, parsed.blocker);
    }
    // Agents pass a workstream NAME, not an id — requiring a round trip just to record
    // work would make the common case worse. Reused if it exists, created if not.
    // Resolved per task (per-task overrides call-level) AFTER validation so a rejected call
    // or an overridden call-level name never leaves an empty workstream behind.
    const resolvedStreams = indexedInputs.map(({ t }) => {
      const name = resolveCreateTaskWorkstream(t.workstream, args.workstream);
      return name ? tasksStore.ensureWorkstream(loc.workspace.id, name) : null;
    });
    const priorRows = new Map(tasksStore.forWorkspace(loc.workspace.id).map((t) => [t.id, t]));
    const before = new Set(priorRows.keys());
    const rows = tasksStore.addMany(
      loc.workspace.id,
      indexedInputs.map(({ t }, i) => ({
        title: t.title!.trim(),
        detail: t.detail ?? null,
        // Left undefined when the agent sent none, rather than coerced to 'todo': a re-sent
        // item that reclaims a released row keeps that row's lane (`addMany` takes
        // `input.status ?? dup.status`). Coercing here reclaimed a Blocked row as todo, and
        // the settle rule then deleted the question it was carrying. New rows still default
        // to todo in `makeTask`.
        status: typeof t.status === 'string' && t.status ? coerceStatus(t.status) : undefined,
        // Assigned to the caller unless it explicitly leaves the task unassigned.
        tab_id: t.assign_to_me === false ? null : loc.tab.id,
        blocked_by: t.blocked_by ?? [],
        origin: 'agent' as const,
        workstream_id: resolvedStreams[i]?.id ?? null,
        // Applies to NEW rows only. A re-sent item matching an existing row leaves that row's
        // blocker alone, so re-sending a list after a compact doesn't re-ask the question.
        blocker: blockers.get(i) ?? null,
      })),
    );
    // Review kinds (docs/tasks-run-order.md §6.2), the same rule as updateTasks: a row filed
    // straight into review defaults to the agent's own review. `addMany` returns one row per
    // input, in order; a re-sent item whose row didn't change lane only takes an explicit ask.
    const reviewPatches = new Map<string, Partial<Task>>();
    const reviewNotices: { id: string; status: string; detail: string }[] = [];
    rows.forEach((row, i) => {
      const ask = indexedInputs[i]?.t.reviewer;
      const prior = priorRows.get(row.id) ?? { status: '' };
      if (!ask && !(row.status === 'review' && prior.status !== 'review')) return;
      const r = settleReviewer(prior, row.status, isReviewerAsk(ask) ? ask : undefined);
      reviewPatches.set(row.id, {
        status: r.status,
        reviewer: r.reviewer,
        review_rounds: r.review_rounds,
        awaiting_check: r.awaiting_check,
        ...(r.blocker ? { blocker: r.blocker } : {}),
      });
      if (r.notice) reviewNotices.push({ id: row.id, status: r.status, detail: r.notice });
    });
    if (reviewPatches.size) {
      tasksStore.mutate(loc.workspace.id, (list) => {
        let changed = false;
        for (let k = 0; k < list.length; k++) {
          const p = reviewPatches.get(list[k].id);
          if (!p) continue;
          list[k] = { ...list[k], ...p };
          changed = true;
        }
        return changed ? list : null;
      });
    }
    // Report duplicates honestly rather than silently: an agent re-sending its list after
    // a compact should be able to tell that nothing new was recorded. De-duplicated by id
    // because two entries in ONE batch can collapse onto the same row ("Add the auth
    // guard" and "add auth guard.") — reporting that id twice under `created` would tell
    // the agent it made two tasks, and an agent reconciling counts would retry forever.
    const created = [...new Set(rows.filter((r) => !before.has(r.id)).map((r) => r.id))];
    const existing = [...new Set(rows.filter((r) => before.has(r.id)).map((r) => r.id))];
    const dedupedRows = [...new Map(rows.map((r) => [r.id, r])).values()];
    const nameOf = (id: string | null | undefined) => tasksStore.workstream(loc.workspace.id, id)?.name;
    const rowStreams = new Set(dedupedRows.map((r) => nameOf(r.workstream_id) ?? null));
    const singleStream = rowStreams.size === 1 ? [...rowStreams][0] : null;
    return {
      created,
      ...(singleStream ? { workstream: singleStream } : {}),
      ...(existing.length ? { already_tracked: existing } : {}),
      tasks: dedupedRows.map((r) => {
        const ws = nameOf(r.workstream_id);
        return {
          id: r.id,
          title: r.title,
          status: r.status,
          ...(ws ? { workstream: ws } : {}),
          ...(reviewPatches.get(r.id)?.status ? { status: reviewPatches.get(r.id)!.status } : {}),
          ...(reviewPatches.get(r.id)?.reviewer ? { reviewer: reviewPatches.get(r.id)!.reviewer } : {}),
          ...(reviewPatches.get(r.id)?.awaiting_check ? { awaiting_check: true } : {}),
        };
      }),
      ...(reviewNotices.length ? { review_moved: reviewNotices } : {}),
      ...warnField,
    };
  }

  /** Tab ids in the calling tab's workspace, which is the only place an assignee may point.
   *
   *  Reaching outside it would put a row on a tab whose own panel cannot show it (the panel
   *  reads one workspace's list) and whose close would never release it, since `releaseTab`
   *  walks lists looking for the tab that closed — the row would be attributed to a tab that
   *  is not there and reachable from nowhere. Exactly the state `archive_tab`'s
   *  cross-workspace release exists to prevent. */
  /** Tabs that can carry work: a stack service's tab runs a dev server, not an agent, so
   *  assigning a task to it parks that task forever (docs/stack.md §7). A Hive tab is hidden
   *  but an agent, so it owns its task (docs/hive.md §5). */
  function tabIdsInWorkspace(ws: Workspace): Set<string> {
    return new Set(ws.panes.flatMap((p) => p.tabs.filter((t) => !isServiceTab(t)).map((t) => t.id)));
  }

  async function handleUpdateTasks(args: UpdateTasksArgs) {
    const loc = resolveActiveTab(args.tabId);
    if ('error' in loc) return loc;
    const rawUpdates = Array.isArray(args.updates) ? args.updates : [];
    const updates = rawUpdates.filter((u): u is TaskToolUpdate => Boolean(u && typeof u === 'object' && typeof u.id === 'string' && u.id.trim()));
    const warnings = checkUpdateTasksArgs(args, { reportSkipped: updates.length > 0 });
    const warnField = warnings.length ? { warnings } : {};
    const streamOps = Array.isArray(args.workstreams) ? args.workstreams : [];
    const wantsQueue = args.auto_continue !== undefined || args.stop_after !== undefined;
    if (!updates.length && !streamOps.length && !wantsQueue) {
      return { error: 'Nothing to do: send updates (an array of { id, ... }), workstreams, or auto_continue.', ...warnField };
    }
    const updated: string[] = [];
    const missing: string[] = [];
    /** Updates that named a real row but asked for something we would not do. Reported
     *  rather than silently dropped: an agent that hands work to a tab and is told nothing
     *  believes the hand-off happened and stops tracking the task. */
    const refused: { id: string; reason: string; detail: string }[] = [];
    /** Rows that did not land where the agent asked: review for the human became Done awaiting
     *  their check, a second agent review became a decision (docs/tasks-run-order.md §6.5). */
    const reviewNotices: { id: string; status: string; detail: string }[] = [];
    /** Task id → the tab that owned it when this call began.
     *
     *  Hand-offs are DERIVED from this against the committed list after the batch, never
     *  accumulated during it. Two rounds of review found bugs in the accumulating version,
     *  both the same class — a record written under one condition and read under another:
     *  a refused update left a stale entry, then a later `assign_to: null` in the same
     *  batch left one the write had undone, because the recording branch had no `else`
     *  clearing it. A diff of before against after has nothing to go stale.
     *
     *  Built HERE, in one pass before the mutate, rather than inside the loop behind an
     *  `if (!has)` guard. Same answer, but the guard was the one line standing between this
     *  and the intermediate owner — and reading the intermediate owner is exactly how the
     *  previous revision announced a hand-off for a batch that netted back to where it
     *  started. Outside the loop there is no intermediate state to read by accident. */
    const entryOwner = new Map<string, string | null>();
    for (const u of updates) {
      const row = tasksStore.find(loc.workspace.id, u.id!);
      if (row) entryOwner.set(u.id!, row.tab_id ?? null);
    }
    const known = tabIdsInWorkspace(loc.workspace);
    tasksStore.mutate(loc.workspace.id, (list) => {
      let changed = false;
      for (const u of updates) {
        const idx = list.findIndex((t) => t.id === u.id);
        // Scoped to this workspace on purpose: an id from another project is "missing"
        // here, not an invitation to reach across.
        if (idx < 0) {
          missing.push(u.id!);
          continue;
        }
        // maiTerm's reserved rows and a standing Budget: question are the human's (§10.3).
        const guard = agentTaskWriteRefusal(list[idx], {
          title: typeof u.title === 'string' ? u.title : undefined,
          changesBlocker: u.blocker !== undefined || (typeof u.status === 'string' && !!u.status),
        });
        if (guard) {
          refused.push({ id: u.id!, reason: 'reserved', detail: guard });
          continue;
        }
        // Validate optional text fields BEFORE touching anything so a non-string title/detail/
        // note/status/workstream is refused rather than silently skipped or poisoning Rust
        // `set_workspace_tasks` deserialization (`Task.detail: Option<String>`).
        const textArgErr =
          validateOptionalStringArg(u.title, 'title') ??
          validateOptionalStringArg(u.detail, 'detail', { allowNull: true }) ??
          validateOptionalStringArg(u.note, 'note') ??
          validateOptionalStringArg(u.status, 'status') ??
          validateOptionalStringArg(u.workstream, 'workstream', { allowNull: true }) ??
          (u.reviewer !== undefined && !isReviewerAsk(u.reviewer)
            ? 'reviewer must be "human" or "agent".'
            : null);
        if (textArgErr) {
          refused.push({
            id: u.id!,
            reason: 'invalid_argument',
            detail: `${textArgErr} Nothing in this update was applied.`,
          });
          continue;
        }
        // Resolve the assignee BEFORE touching anything, so a refused hand-off doesn't half
        // apply the rest of the same update — the agent would then be told the row was
        // refused while its title had already changed.
        let assignTo: string | null | undefined;
        if (u.assign_to !== undefined) {
          const want = u.assign_to === 'me' ? loc.tab.id : u.assign_to;
          if (want !== null && !known.has(want)) {
            refused.push({
              id: u.id!,
              reason: 'unknown_tab',
              detail: `No tab ${want} in this project. Assignees must be a tab in this workspace — use listWorkspaces to find one, "me" for your own tab, or null to release the task to whoever picks it up.`,
            });
            continue;
          }
          assignTo = want;
        }
        // Same reason as the assignee: resolved before anything is touched.
        let blocker: Task['blocker'] | undefined;
        if (u.blocker === null) blocker = null;
        else if (u.blocker !== undefined) {
          const parsed = agentBlocker(u.blocker, loc.tab.id);
          if (!parsed.ok) {
            refused.push({ id: u.id!, reason: 'bad_blocker', detail: `${parsed.detail} Nothing in this update was applied.` });
            continue;
          }
          if (typeof u.status === 'string' && u.status && coerceStatus(u.status) !== 'blocked') {
            refused.push({
              id: u.id!,
              reason: 'bad_blocker',
              detail: 'A blocker is the reason a task is Blocked, so it cannot go with another status. Omit status (setting a blocker moves the task to blocked), or send blocker: null to clear it. Nothing in this update was applied.',
            });
            continue;
          }
          blocker = parsed.blocker;
        }
        // A new run_in is resolved against the caller, the agent that will be told: only on a
        // row it carries (or takes in this update). Later moves of the row are judged at use
        // (`runInTarget`, docs/tasks.md §3.1.3).
        if (blocker?.run_in && (assignTo !== undefined ? assignTo : list[idx].tab_id) !== loc.tab.id) {
          refused.push({
            id: u.id!,
            reason: 'bad_blocker',
            detail: 'blocker.run_in names one of YOUR peers, so it goes only on a task you carry (or take with assign_to "me" in the same update). Nothing in this update was applied.',
          });
          continue;
        }
        // Validate dependency edges BEFORE calling ensureWorkstream or mutating anything:
        // a refused update must not leave a newly ensured workstream stranded in memory.
        const edgeArgErr =
          validateStringArrayArg(u.blocked_by, 'blocked_by', '[]') ??
          validateStringArrayArg(u.block_on, 'block_on', '["<task-id>"]') ??
          validateStringArrayArg(u.unblock_from, 'unblock_from', '["<task-id>"]');
        if (edgeArgErr) {
          refused.push({
            id: u.id!,
            reason: 'invalid_edges',
            detail: `${edgeArgErr} Nothing in this update was applied.`,
          });
          continue;
        }
        let nextBlockedBy: string[] | undefined;
        if (u.blocked_by !== undefined || u.block_on !== undefined || u.unblock_from !== undefined) {
          // `blocked_by` is the base (whole-array replace, kept for the caller that knows
          // the full set), then the incremental edits apply on top. Which ids get validated
          // and why is `resolveEdges`, where it is unit-testable.
          //
          // Parked ids count as existing: off the list with an archived tab, still blocking.
          const edges = resolveEdges(u.id!, list[idx].blocked_by ?? [], u, (b) =>
            list.some((t) => t.id === b) || workspacesStore.parkedTaskIds.has(b),
          );
          if (!edges.ok) {
            refused.push({
              id: u.id!,
              reason: edges.reason,
              detail:
                edges.reason === 'self_dependency'
                  ? 'A task cannot block itself — that edge is never met, so the row would sit in Blocked forever, and no human control can free it. Applies through blocked_by as well as block_on.'
                  : `No task ${edges.bad.join(', ')} in this project. A blocker id that resolves to nothing counts as MET, so recording it would look like a dependency and do nothing. Get ids from listTasks. To drop an edge you already have, use unblock_from.`,
            });
            continue;
          }
          nextBlockedBy = edges.edges;
        }
        // Where it goes in its tab's run order (the panel's Move to top and drag). Resolved
        // before anything is touched, like the assignee, against the tab it ends on.
        let place: TaskPlace | undefined;
        if (u.position !== undefined) {
          const finalTab = assignTo !== undefined ? assignTo : (list[idx].tab_id ?? null);
          const pos = typeof u.position === 'string' ? u.position.trim() : '';
          const target = pos && pos !== 'top' && pos !== 'bottom' ? list.find((t) => t.id === pos) : undefined;
          const err = !pos
            ? 'position must be "top", "bottom", or the id of a task to place this one directly above.'
            : !finalTab
              ? 'position orders a tab’s task list, and this task is on no tab: claim it with assign_to "me" in the same update.'
              : pos === 'top' || pos === 'bottom'
                ? null
                : !target
                  ? `No task ${pos} in this project. position takes "top", "bottom", or a task id from listTasks.`
                  : target.id === u.id
                    ? 'A task cannot be placed above itself.'
                    : (target.tab_id ?? null) !== finalTab
                      ? `"${target.title}" is on another tab’s list, so placing this task above it would not change this tab’s order. Name a task on the same tab.`
                      : u.workstream !== undefined
                        ? 'With a task id as position, the task joins that task’s workstream: omit workstream, or use "top"/"bottom" with workstream.'
                        : null;
          if (err) {
            refused.push({ id: u.id!, reason: 'bad_position', detail: `${err} Nothing in this update was applied.` });
            continue;
          }
          place = pos === 'top' || pos === 'bottom' ? pos : { before: target!.id };
        }
        let notice: { id: string; status: string; detail: string } | undefined;
        const prevStream = list[idx].workstream_id ?? null;
        const prevTab = list[idx].tab_id ?? null;
        const before = list.slice();
        const patch: Partial<Task> = { updated_at: new Date().toISOString() };
        if (assignTo !== undefined) patch.tab_id = assignTo;
        if (typeof u.status === 'string' && u.status) patch.status = coerceStatus(u.status);
        if (blocker !== undefined) patch.blocker = blocker;
        if (blocker) {
          patch.status = 'blocked';
          patch.notes = appendNote(list[idx], blockerNote(blocker), 'agent');
          // An imported row is driven by the runtime's private todo file, which re-derives its
          // status every tick, sweeps it to done when it leaves that file, and closes it out
          // with the session. Any of those moves it out of Blocked and deletes the question.
          // Asking the human something about a task is taking it over, so the row becomes the
          // agent's, and every importer path (all gated on origin) leaves it alone.
          if (list[idx].origin === 'imported') patch.origin = 'agent';
        }
        if (typeof u.title === 'string' && u.title.trim()) {
          patch.title = u.title.trim();
          patch.normalized_title = normalizeTitle(u.title);
        }
        if (u.detail !== undefined) patch.detail = u.detail;
        // Appended, never replacing `detail`. That separation is the whole point: `detail`
        // is the spec, and recording why a task is blocked by rewriting the spec destroys
        // the spec. Trimmed here and again by Rust before disk.
        if (typeof u.note === 'string' && u.note.trim()) {
          patch.notes = appendNote({ ...list[idx], notes: patch.notes ?? list[idx].notes }, u.note, 'agent');
        }
        if (u.workstream !== undefined) {
          patch.workstream_id = typeof u.workstream === 'string' && u.workstream.trim()
            ? (tasksStore.ensureWorkstream(loc.workspace.id, u.workstream)?.id ?? null)
            : null;
        }
        if (nextBlockedBy !== undefined) patch.blocked_by = nextBlockedBy;
        // Review kinds (docs/tasks-run-order.md §6.2): read off the status the row ends on, so a
        // blocker's move to blocked, a plain status and a reviewer-only update all go one way.
        if (patch.status !== undefined || u.reviewer !== undefined) {
          const r = settleReviewer(
            list[idx],
            patch.status ?? list[idx].status,
            isReviewerAsk(u.reviewer) ? u.reviewer : undefined,
          );
          patch.reviewer = r.reviewer;
          patch.review_rounds = r.review_rounds;
          patch.awaiting_check = r.awaiting_check;
          if (r.status !== (patch.status ?? list[idx].status)) patch.status = r.status;
          if (r.blocker) patch.blocker = r.blocker;
          // Told only once the update is applied: the stop-line check below can still refuse it.
          if (r.notice) notice = { id: u.id!, status: r.status, detail: r.notice };
        }
        list[idx] = { ...list[idx], ...patch };
        // A row moved to another workstream goes to its end, as the panel's Move to workstream
        // does, rather than keeping a vector slot somewhere in the middle of it.
        // Read before the move: `idx` points at another row once the list is reordered.
        const newTab = list[idx].tab_id ?? null;
        const how = place ?? ((list[idx].workstream_id ?? null) !== prevStream ? 'bottom' : undefined);
        if (how) {
          const next = placeTask(list, u.id!, how);
          if (next !== list) list.splice(0, list.length, ...next);
        }
        // The human's stop line bounds what the queue runs unattended. A move, hand-off or
        // workstream change that would put more work above it (or take its task off the tab)
        // is refused whole, on the tab the row left and the tab it joined.
        const streamsNow = tasksStore.workstreams(loc.workspace.id);
        const crossed = [...new Set([prevTab, newTab])].find((tab) =>
          !!tab && widensRun({ list: before, streams: streamsNow }, { list, streams: streamsNow }, tab, workspacesStore.autoContinueOf(tab).stopAfter),
        );
        if (crossed) {
          list.splice(0, list.length, ...before);
          refused.push({ id: u.id!, reason: 'stop_line', detail: `That would let ${crossed === loc.tab.id ? 'your' : 'that tab’s'} queue run past the stop line its human drew, which only they move. Nothing in this update was applied.` });
          continue;
        }
        if (notice) reviewNotices.push(notice);
        updated.push(u.id!);
        changed = true;
      }
      return changed ? list : null;
    });
    const streamResult = applyWorkstreamOps(loc.workspace.id, streamOps);
    const queue = wantsQueue ? await applyQueueArgs(loc.tab, loc.workspace.id, args) : undefined;
    // Announced AFTER the commit, and computed from it: for each row the call touched, the
    // owner it had on entry against the owner it has now. A refused update, an assignment
    // undone later in the same batch, and a batch that nets back to the original owner all
    // fall out as "no delegation" without needing a case each — they are simply rows whose
    // owner did not change, or changed to the caller.
    const nameOfTab = (id: string) => {
      const tab = loc.workspace.panes.flatMap((p) => p.tabs).find((t) => t.id === id);
      return tab ? tabDisplayName(tab) : id;
    };
    const handoffs = [...entryOwner]
      .map(([id, from]) => ({ id, from, to: tasksStore.find(loc.workspace.id, id)?.tab_id ?? null }))
      .filter((h): h is { id: string; from: string | null; to: string } =>
        isDelegation(h.from, h.to, loc.tab.id),
      )
      .map(({ id, to }) => {
        const told = overlordStore.announceHandoff(id, loc.tab.id, to);
        return {
          id,
          to,
          told,
          detail:
            told === 'agent'
              ? `${nameOfTab(to)} has NOT been typed into — nothing types into a tab on an agent's say-so. This window's Overlord has been told and will decide whether to drive it.`
              : `The task is assigned to ${nameOfTab(to)} and shows on its task panel and the board, but that tab has NOT been told: nothing types into a tab on an agent's say-so, and there is no supervisor here to relay it. If it needs starting now, say so to your human — they can press "Do it" on the row.`,
        };
      });
    return {
      updated,
      ...(missing.length ? { missing } : {}),
      ...(refused.length ? { refused } : {}),
      ...(handoffs.length ? { handoffs } : {}),
      ...(reviewNotices.length ? { review_moved: reviewNotices } : {}),
      ...(streamResult.updated.length ? { workstreams_updated: streamResult.updated } : {}),
      ...(streamResult.refused.length ? { workstreams_refused: streamResult.refused } : {}),
      ...(queue ? { auto_continue: queue } : {}),
      ...warnField,
    };
  }

  interface WorkstreamToolOp {
    name?: string;
    rename_to?: string;
    position?: string;
  }

  interface UpdateTasksArgs {
    tabId?: string;
    updates?: TaskToolUpdate[];
    workstreams?: WorkstreamToolOp[];
    auto_continue?: unknown;
    stop_after?: unknown;
  }

  /** `updateTasks` `workstreams`: the panel's Rename, Run this workstream next, Move up/down and
   *  heading drag. Workstream order is workspace-wide, as it is in the panel. Each op is checked
   *  whole before it changes anything. */
  function applyWorkstreamOps(workspaceId: string, ops: unknown[]) {
    const updated: string[] = [];
    const refused: { workstream: string; reason: string; detail: string }[] = [];
    for (const raw of ops) {
      const op = (raw && typeof raw === 'object' ? raw : {}) as WorkstreamToolOp;
      const name = typeof op.name === 'string' ? op.name.trim() : '';
      const streams = tasksStore.workstreams(workspaceId);
      const w = name ? findWorkstream(streams, name) : undefined;
      const no = (reason: string, detail: string) => refused.push({ workstream: name || '(no name)', reason, detail });
      if (!w) {
        no('unknown_workstream', name ? `No workstream "${name}" in this project. listTasks shows their names; tasks with no workstream always run last and cannot be moved as a group.` : 'Each workstreams entry needs the name of a workstream.');
        continue;
      }
      let rename: string | undefined;
      if (op.rename_to !== undefined) {
        rename = typeof op.rename_to === 'string' ? op.rename_to.trim() : '';
        const clash = rename ? findWorkstream(streams, rename) : undefined;
        if (!rename) { no('invalid_argument', 'rename_to must be a non-empty name.'); continue; }
        if (clash && clash.id !== w.id) { no('name_taken', `There is already a workstream "${clash.name}". To merge them, move its tasks with updates[].workstream.`); continue; }
      }
      let before: string | null | undefined;
      if (op.position !== undefined) {
        const pos = typeof op.position === 'string' ? op.position.trim() : '';
        const target = pos && pos !== 'first' && pos !== 'last' ? findWorkstream(streams, pos) : undefined;
        if (!pos) { no('bad_position', 'position must be "first", "last", or the name of the workstream to place this one above.'); continue; }
        if (pos === 'first') before = streams[0]?.id ?? null;
        else if (pos === 'last') before = null;
        else if (!target) { no('bad_position', `No workstream "${pos}" to place it above.`); continue; }
        else if (target.id === w.id) { no('bad_position', 'A workstream cannot be placed above itself.'); continue; }
        else before = target.id;
      }
      if (before !== undefined) {
        // Workstream order is every tab's run order: refused if it moves work above any tab's
        // stop line.
        const list = tasksStore.forWorkspace(workspaceId);
        const after = moveStream(streams, w.id, before);
        const tabs = new Set(list.map((t) => t.tab_id).filter((t): t is string => !!t));
        if ([...tabs].some((tab) => widensRun({ list, streams }, { list, streams: after }, tab, workspacesStore.autoContinueOf(tab).stopAfter))) {
          no('stop_line', 'That would put work above a stop line a human drew, so the queue would run past it. Only they move it.');
          continue;
        }
      }
      if (rename !== undefined && rename !== w.name) tasksStore.renameWorkstream(workspaceId, w.id, rename);
      if (before !== undefined) tasksStore.moveWorkstream(workspaceId, w.id, before);
      updated.push(rename ?? w.name);
    }
    return { updated, refused };
  }

  /** `updateTasks` `auto_continue` / `stop_after`, on the CALLER's own tab only. An agent may
   *  switch the queue on and draw a stop line where there is none; switching it off and moving
   *  or removing a line are the human's (docs/tasks-run-order.md §6.3). An agent that needs to
   *  stop already can: a turn ending with a task still Active pauses the queue, and a blocker
   *  says why. */
  async function applyQueueArgs(tab: Tab, workspaceId: string, args: UpdateTasksArgs) {
    const refuse = (detail: string) => ({ on: workspacesStore.autoContinueOf(tab.id).on, refused: detail });
    if (isStripHidden(tab)) return refuse('Auto-continue does not run in a Hive or service tab.');
    if (args.auto_continue !== undefined && args.auto_continue !== true) {
      return refuse('Only your human switches auto-continue off. To stop the queue, end your turn with your task still Active (that pauses it), or block the task with a blocker saying why.');
    }
    const ac = workspacesStore.autoContinueOf(tab.id);
    const order = runOrder(tasksStore.forWorkspace(workspaceId).filter((t) => t.tab_id === tab.id), tasksStore.workstreams(workspaceId));
    const line = ac.stopAfter ? order.find((t) => t.id === ac.stopAfter) : undefined;
    if (args.stop_after !== undefined) {
      const id = typeof args.stop_after === 'string' ? args.stop_after.trim() : '';
      const target = id ? order.find((t) => t.id === id) : undefined;
      // Any stored line is the human's, even one whose task left this list in this same call.
      if (ac.stopAfter && ac.stopAfter !== id) {
        return refuse(`Your human's stop line is under ${line ? `"${line.title}"` : 'a task no longer on your list'}; only they move or remove it.`);
      }
      if (!target) return refuse(id ? `No task ${id} on your own list to put the stop line under.` : 'stop_after takes a task id from your own list. Only your human removes a stop line.');
      if (!ac.stopAfter) await autoContinueStore.setStopAfter(tab.id, target.id);
    }
    if (args.auto_continue === true && !ac.on) await autoContinueStore.setOn(tab.id, true, false);
    const now = workspacesStore.autoContinueOf(tab.id);
    const stopTitle = now.stopAfter ? order.find((t) => t.id === now.stopAfter)?.title : undefined;
    return {
      on: now.on,
      ...(stopTitle ? { stop_after: { id: now.stopAfter, title: stopTitle } } : {}),
      detail: now.on
        ? `On. Each time you end a turn with nothing Active, maiTerm hands you the next To-do in your list${stopTitle ? `, down to "${stopTitle}"` : ''}. Mark the task you are on done (or move it to review) before ending this turn, or the queue pauses on it.`
        : 'Off: your human has not switched it on. stop_after was set for when it is.',
    };
  }

  /** `deleteTasks` — rows, or whole workstreams, off the board for good (docs/tasks.md §5).
   *
   *  Deletion used to be human-only, and that left an agent that had cleaned up a job it
   *  filed by mistake telling its human to go delete the rows by hand. The risks that rule
   *  insured against are guarded here instead, all-or-nothing so a refusal never leaves a
   *  job half-deleted:
   *  - **Another tab's in-flight work** is refused. That tab would re-add it on its next list
   *    re-send, and nothing types into a tab on an agent's say-so to tell it not to.
   *  - **A prerequisite something live still waits on** is refused. Deleting it strips the
   *    edge, which frees the dependent — the back door `dropped` exists to close.
   *  - **maiTerm's reserved rows and a standing `Budget:` question** are refused: deleting
   *    one would withdraw the human's question (`agentTaskDeleteRefusal`). */
  function handleDeleteTasks(args: { tabId?: string; ids?: string[]; workstreams?: string[] }) {
    const loc = resolveActiveTab(args.tabId);
    if ('error' in loc) return loc;
    const wsId = loc.workspace.id;
    const warnings = checkDeleteTasksArgs(args);
    const warnField = warnings.length ? { warnings } : {};
    const idsErr = validateStringArrayArg(args.ids, 'ids', '["<task-id>"]');
    if (idsErr) return { error: idsErr, ...warnField };
    const wsErr = validateStringArrayArg(args.workstreams, 'workstreams', '["Auth refactor"]');
    if (wsErr) return { error: wsErr, ...warnField };
    const ids = (args.ids ?? []).filter((id) => id);
    const names = (args.workstreams ?? []).filter((n) => n.trim());
    if (!ids.length && !names.length) return { error: 'Pass ids, workstreams, or both.', ...warnField };

    const all = tasksStore.forWorkspace(wsId);
    const byId = new Map(all.map((t) => [t.id, t]));
    const target = new Set<string>();
    const missing: string[] = [];
    for (const id of ids) {
      if (byId.has(id)) target.add(id);
      // Scoped to this workspace on purpose, as in updateTasks.
      else missing.push(id);
    }
    const streams: { id: string; name: string }[] = [];
    const unknownStreams: string[] = [];
    for (const name of names) {
      const w = findWorkstream(tasksStore.workstreams(wsId), name);
      if (!w) {
        unknownStreams.push(name);
        continue;
      }
      streams.push({ id: w.id, name: w.name });
      for (const t of all) if (t.workstream_id === w.id) target.add(t.id);
    }

    const parked = workspacesStore.parkedTasks;
    const nameOfTab = (id: string) => {
      const tab = loc.workspace.panes.flatMap((p) => p.tabs).find((t) => t.id === id);
      return tab ? tabDisplayName(tab) : id;
    };
    const refused: { id: string; title: string; reason: string; detail: string }[] = [];
    for (const id of target) {
      const t = byId.get(id)!;
      // maiTerm's reserved rows and a standing Budget: question are the human's (§10.3).
      const guard = agentTaskDeleteRefusal(t);
      if (guard) {
        refused.push({ id, title: t.title, reason: 'reserved', detail: guard });
        continue;
      }
      if (t.tab_id && t.tab_id !== loc.tab.id && isInFlight(t)) {
        refused.push({
          id,
          title: t.title,
          reason: 'another_tabs_work',
          detail: `${nameOfTab(t.tab_id)} is carrying this and it is not finished. It would re-add the row on its next list re-send, and it will not be told. Set it to 'dropped' with updateTasks and ask your human, or release it (assign_to null) once that tab is done with it.`,
        });
        continue;
      }
      // Live dependents outside this delete — on the board, or parked on an archived tab
      // (restoring it would bring back an edge to a row that no longer exists, read as met).
      // A DONE prerequisite is already met, so removing it frees nothing; a dropped one is not.
      const waiters = t.status === 'done' ? [] : [
        ...blocking(t, all).filter((w) => !target.has(w.id) && !isRetired(w.status)).map((w) => w.title),
        ...[...parked.values()]
          .filter((p) => p.task.blocked_by?.includes(id) && !isRetired(p.task.status))
          .map((p) => `${p.task.title} (parked on archived tab ${p.tabName})`),
      ];
      if (waiters.length) {
        refused.push({
          id,
          title: t.title,
          reason: 'has_dependents',
          detail: `Still a prerequisite of: ${waiters.join('; ')}. Deleting it would release them as if it had finished. Remove the edge first (updateTasks unblock_from on each dependent), or delete them in the same call.`,
        });
      }
    }
    if (refused.length) {
      return {
        deleted: [],
        refused,
        detail: 'Nothing was deleted: a delete is applied whole or not at all, so a job is never left half on the board.',
        ...(missing.length ? { missing } : {}),
        ...(unknownStreams.length ? { unknown_workstreams: unknownStreams } : {}),
        ...warnField,
      };
    }

    const deleted = [...target].map((id) => ({ id, title: byId.get(id)!.title }));
    if (target.size) {
      tasksStore.removeMany(wsId, target);
      overlordStore.forgetTasks(target);
    }
    // Even with nothing deleted: a named workstream can already be empty — in this copy, or
    // on disk after its archived tab was deleted — and it should go (the prune persists)
    // rather than be reported as kept.
    // One that rows on an archived tab still point at survives, exactly as Rust keeps it.
    const referenced = new Set<string>();
    for (const t of tasksStore.forWorkspace(wsId)) if (t.workstream_id) referenced.add(t.workstream_id);
    for (const p of parked.values()) if (p.task.workstream_id) referenced.add(p.task.workstream_id);
    tasksStore.pruneWorkstreams(wsId, referenced);
    const remaining = new Set(tasksStore.workstreams(wsId).map((w) => w.id));
    const kept = streams.filter((s) => remaining.has(s.id));
    return {
      deleted,
      ...(streams.length ? { workstreams_removed: streams.filter((s) => !remaining.has(s.id)).map((s) => s.name) } : {}),
      // Only when an archived tab still holds rows in it — say why it is still listed.
      ...(kept.length
        ? {
            workstreams_kept: kept.map((s) => ({
              name: s.name,
              detail: 'Rows parked on an archived tab still belong to it, so the name stays until that tab is restored and its rows deleted, or the archived tab is deleted.',
            })),
          }
        : {}),
      ...(missing.length ? { missing } : {}),
      ...(unknownStreams.length ? { unknown_workstreams: unknownStreams } : {}),
      ...warnField,
    };
  }

  // --- Trigger variable tools ---

  async function handleSetTriggerVariable(args: { tabId?: string; name: string; value: string | null }) {
    const tab = resolveActiveTab(args.tabId);
    if ('error' in tab) return tab;
    // Typed verbatim into the tab's shell by auto-resume, so only the SSH bridge writes these.
    if (isMaitermOwnedVar(args.name)) return { error: `%${args.name} is set by maiTerm itself; an agent can't set or clear it.` };
    await setVariable(tab.tab.id, args.name, args.value);
    return { success: true, tabId: tab.tab.id, name: args.name, value: args.value };
  }

  function handleGetTriggerVariables(args: { tabId?: string }) {
    const tab = resolveActiveTab(args.tabId);
    if ('error' in tab) return tab;
    const vars = getVariables(tab.tab.id);
    const result: Record<string, string> = {};
    if (vars) {
      for (const [k, v] of vars) result[k] = v;
    }
    return { tabId: tab.tab.id, variables: result };
  }

  // --- Auto-resume tools ---

  async function handleSetAutoResume(args: { tabId?: string; enabled: boolean; command?: string; cwd?: string; sshCommand?: string; remoteCwd?: string }) {
    const resolved = resolveActiveTab(args.tabId);
    if ('error' in resolved) return resolved;
    const { workspace, pane, tab } = resolved;
    // A Hive agent's every launch is its builder's (docs/hive.md §11.1); an auto-resume command
    // on it would be a second, generic launch path.
    if (tab.hive_role) {
      return { error: "A Hive agent has no auto-resume: maiTerm relaunches it from its Hive's launch record." };
    }

    if (!args.enabled) {
      await workspacesStore.disableAutoResume(workspace.id, pane.id, tab.id);
      return { success: true, tabId: tab.id, enabled: false };
    }

    // If all context fields are provided, set directly
    if (args.cwd !== undefined || args.sshCommand !== undefined || args.remoteCwd !== undefined) {
      const cmd = args.command ?? resumeCommandFor(workspacesStore.getTabRuntime(tab.id));
      await workspacesStore.setTabAutoResumeContext(
        workspace.id, pane.id, tab.id,
        args.cwd ?? null, args.sshCommand ?? null, args.remoteCwd ?? null, cmd,
      );
      return { success: true, tabId: tab.id, enabled: true, command: cmd };
    }

    // Auto-detect PTY context (same as trigger-based enable)
    const cmd = args.command ?? resumeCommandFor(workspacesStore.getTabRuntime(tab.id));
    await handleEnableAutoResume(tab.id, cmd);
    return { success: true, tabId: tab.id, enabled: true, command: cmd };
  }

  function handleGetAutoResume(args: { tabId?: string }) {
    const resolved = resolveActiveTab(args.tabId);
    if ('error' in resolved) return resolved;
    const { tab } = resolved;
    const hasConfig = !!(tab.auto_resume_command || tab.auto_resume_cwd || tab.auto_resume_ssh_command);
    return {
      tabId: tab.id,
      enabled: tab.auto_resume_enabled && hasConfig,
      configured: hasConfig,
      pinned: tab.auto_resume_pinned,
      command: tab.auto_resume_command ?? null,
      cwd: tab.auto_resume_cwd ?? null,
      sshCommand: tab.auto_resume_ssh_command ?? null,
      remoteCwd: tab.auto_resume_remote_cwd ?? null,
    };
  }

  function handleFindNotes() {
    const tabNotes: { tabId: string; displayName: string; workspace: string; notes: string; notesMode: string }[] = [];
    const workspaceNotes: { workspaceId: string; workspace: string; noteId: string; preview: string; mode: string | null }[] = [];

    for (const ws of workspacesStore.workspaces) {
      // Collect workspace-level notes
      for (const note of ws.workspace_notes) {
        workspaceNotes.push({
          workspaceId: ws.id,
          workspace: ws.name,
          noteId: note.id,
          preview: note.content.slice(0, 200),
          mode: note.mode ?? null,
        });
      }
      // Collect tab-level notes
      for (const pane of ws.panes) {
        for (const tab of pane.tabs) {
          if (tab.notes) {
            tabNotes.push({
              tabId: tab.id,
              displayName: tabDisplayName(tab),
              workspace: ws.name,
              notes: tab.notes.slice(0, 200),
              notesMode: tab.notes_mode ?? 'source',
            });
          }
        }
      }
    }

    return { tabNotes, workspaceNotes };
  }

  async function handleSendNotification(args: { tabId?: string; title: string; body?: string; type?: string }) {
    const type = (['success', 'error', 'info'].includes(args.type ?? '') ? args.type : 'info') as 'success' | 'error' | 'info';
    const source = args.tabId ? { tabId: args.tabId } : undefined;
    // An agent told "sent" believes the human saw it.
    if (args.tabId && workspacesStore.isTabMuted(args.tabId)) {
      return { sent: false, muted: true, detail: 'Your human muted this tab (or its workspace): nothing was shown. Do not look for another way to notify them.' };
    }
    await dispatchNotification(args.title, args.body ?? '', type, source);
    return { sent: true };
  }

  /** Mute or unmute a tab or a workspace (docs/mute.md), on the human's say-so. The caller's
   *  own tab (or its workspace) unless `target` names another in this window. */
  async function handleSetMuted(args: { tabId?: string; muted?: boolean; scope?: string; target?: string }) {
    if (typeof args.muted !== 'boolean') return { error: 'muted must be true or false.' };
    const scope = args.scope ?? 'tab';
    if (scope !== 'tab' && scope !== 'workspace') return { error: "scope must be 'tab' or 'workspace'." };
    if (scope === 'workspace') {
      const ws = args.target
        ? workspacesStore.workspaces.find(w => w.id === args.target)
        : (() => { const loc = resolveActiveTab(args.tabId); return 'error' in loc ? undefined : loc.workspace; })();
      if (!ws) return { error: args.target ? `No workspace ${args.target} in this window. listWorkspaces gives the ids.` : 'Could not tell which workspace you are in.' };
      await workspacesStore.setWorkspaceMuted(ws.id, args.muted);
      return { scope, workspace: ws.name, muted: args.muted };
    }
    const loc = resolveActiveTab(args.target ?? args.tabId);
    if ('error' in loc) return loc;
    await workspacesStore.setTabMuted(loc.workspace.id, loc.pane.id, loc.tab.id, args.muted);
    return {
      scope,
      tab: tabDisplayName(loc.tab),
      muted: args.muted,
      // A tab unmuted inside a muted workspace is still silent; say so rather than let the
      // agent report "unmuted" to a human who will hear nothing.
      ...(!args.muted && loc.workspace.muted ? { stillMutedBy: `the workspace "${loc.workspace.name}"` } : {}),
    };
  }

  /** Resolve a tab by ID or fall back to the active tab. Returns { workspace, pane, tab } or { error }. */
  function resolveActiveTab(tabId?: string): { workspace: Workspace; pane: Pane; tab: Tab } | { error: string } {
    if (tabId) {
      const loc = findTabLocation(tabId);
      if (!loc) return { error: `Tab not found: ${tabId}` };
      return loc;
    }
    const ws = workspacesStore.workspaces.find(w => w.id === workspacesStore.activeWorkspaceId);
    if (!ws) return { error: 'No active workspace' };
    const pane = ws.panes.find(p => p.id === ws.active_pane_id);
    if (!pane) return { error: 'No active pane' };
    const tab = pane.tabs.find(t => t.id === pane.active_tab_id);
    if (!tab) return { error: 'No active tab' };
    return { workspace: ws, pane, tab };
  }

  function updateSelection(info: SelectionInfo) {
    latestSelection = info;
    commands.claudeCodeNotifySelection({
      jsonrpc: '2.0',
      method: 'notifications/selection_changed',
      params: info,
    }).catch(() => {});
  }

  function setConnected(value: boolean) {
    connected = value;
  }

  function getPendingSelection(tabId: string): PendingSelection | undefined {
    return pendingSelections.get(tabId);
  }

  function clearPendingSelection(tabId: string): void {
    pendingSelections.delete(tabId);
  }

  return {
    get connected() { return connected; },
    get latestSelection() { return latestSelection; },
    handleToolRequest,
    updateSelection,
    setConnected,
    getPendingSelection,
    clearPendingSelection,
  };
}

export const claudeCodeStore = createClaudeCodeStore();
