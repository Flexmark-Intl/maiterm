import type { CursorStyle, HiveDefaults, ManagedAccount, OverlordRule, Preferences, Trigger } from '$lib/tauri/types';
import { EMPTY_HIVE_DEFAULTS, normalizeHiveDefaults } from '$lib/hive/defaults';
import type { Theme } from '$lib/themes';
import { builtinThemes } from '$lib/themes';
import * as commands from '$lib/tauri/commands';

function createPreferencesStore() {
  let _resolveReady: () => void;
  const ready = new Promise<void>(r => { _resolveReady = r; });

  let uiFontSize = $state(13);
  let fontSize = $state(13);
  let fontFamily = $state('Menlo');
  let cursorStyle = $state<CursorStyle>('block');
  let cursorBlink = $state(true);
  let autoSaveInterval = $state(10);
  let scrollbackLimit = $state(3000);
  let promptPatterns = $state<string[]>([]);
  let cloneCwd = $state(true);
  let cloneScrollback = $state(true);
  let cloneSsh = $state(true);
  let cloneHistory = $state(true);
  let cloneNotes = $state(true);
  let cloneAutoResume = $state(true);
  let cloneVariables = $state(true);
  let numberDuplicatedTabs = $state(true);
  let dragToSplit = $state(false);
  let theme = $state('tokyo-night');
  let shellTitleIntegration = $state(false);
  let shellIntegration = $state(false);
  let customThemes = $state<Theme[]>([]);
  let restoreSession = $state(true);
  let sessionRestoreMode = $state('all');
  let notificationMode = $state('auto');
  let notifyMinDuration = $state(30);
  let notesFontSize = $state(13);
  let notesFontFamily = $state('Menlo');
  let notesWidth = $state(320);
  let tasksWidth = $state(320);
  let stackConsoleHeight = $state(300);
  let notesWordWrap = $state(true);
  let toastFontSize = $state(14);
  let toastWidth = $state(400);
  let toastDuration = $state(8);
  let notificationSound = $state('default');
  let notificationVolume = $state(50);
  let migrateTabNotes = $state(true);
  let notesScope = $state<'tab' | 'workspace'>('tab');
  let workspaceSortOrder = $state('default');
  let showWorkspaceTabCount = $state(false);
  let tabButtonStyle = $state('hover');
  let terminalRenderer = $state('dom');
  let triggers = $state<Trigger[]>([]);
  let hiddenDefaultTriggers = $state<string[]>([]);
  let claudeTriggersPrompted = $state(false);
  let tasksEnabled = $state(true);
  let stackEnabled = $state(true);
  // Managed agent accounts (docs/login.md). Setup is separate from the toggle: §10's four
  // states exist because turning this on the first time has to teach and authenticate first.
  let accountsSetupComplete = $state(false);
  let accountsEnabled = $state(false);
  let managedAccounts = $state<ManagedAccount[]>([]);
  let activeAccountIds = $state<Record<string, string>>({});
  let tasksBacklogVocabularyMigrated = $state(false);
  let overlordEnabled = $state(false);
  let overlordProposeMode = $state(true);
  let overlordAnswersEscalations = $state(false);
  let overlordPlaybook = $state<string[]>([]);
  let hiveDefaults = $state<HiveDefaults>(EMPTY_HIVE_DEFAULTS);
  let followUpsEnabled = $state(true);
  let followUpsResumeAgent = $state(true);
  let restartResumeAgents = $state(true);
  let restartResumeAsk = $state(false);
  let followUpsScriptsUnattended = $state(false);
  let browserLinkEnabled = $state(false);
  let mailEnabled = $state(false);
  let mailAccounts = $state<string[]>([]);
  // Files (docs/file-tree.md §16). Every one is round-tripped by `save()`: set_preferences
  // replaces the whole object, so a field the store forgets is reset to its default.
  let fileTreeEnabled = $state(true);
  let fileTreeFollow = $state(true);
  let fileTreeAutoReveal = $state(true);
  let fileTreePreviewTabs = $state(true);
  let fileTreeShowHidden = $state(true);
  let fileTreeShowIgnored = $state(true);
  let fileTreeExclude = $state<string[]>([]);
  let fileTreeGit = $state(true);
  let fileTreeAgentActivity = $state(true);
  let fileTreeTurnBaselines = $state(true);
  let fileTreeAgentTools = $state(true);
  let fileTreeStickyMax = $state(5);
  let fileTreeDensity = $state('normal');
  let fileTreeIcons = $state('color');
  let fileTreeVimKeys = $state(false);
  let overlordRules = $state<OverlordRule[]>([]);
  let hiddenDefaultOverlordRules = $state<string[]>([]);
  let claudeCodeIde = $state(false);
  let claudeCodeIdeSsh = $state(true);
  let claudeCodeHooks = $state(true);
  let claudeCodeAutoResume = $state(true);
  let codexIde = $state(true);
  let codexIdeSsh = $state(true);
  let codexHooks = $state(true);
  let codexAutoResume = $state(true);
  let codexHooksBypassTrust = $state(false);
  let geminiIde = $state(true);
  let geminiIdeSsh = $state(true);
  let geminiHooks = $state(true);
  let geminiAutoResume = $state(true);
  let mailinkEnabled = $state(false);
  let mailinkExposeAll = $state(true);
  let mailinkRelayUrl = $state('');
  let commsProvider = $state('mattermost');
  let commsServerUrl = $state('');
  let commsBotToken = $state('');
  let commsAuthorizedUsers = $state<string[]>([]);
  let commsPickupUsers = $state<string[]>([]);
  let commsInstructions = $state('');
  let composerDefaultOpen = $state(true);
  let windowsShell = $state('auto');
  let claudeSetupPrompted = $state(false);
  let fileLinkAction = $state('modifier_click');
  let backupDirectory = $state<string | null>(null);
  let backupInterval = $state('off');
  let backupExcludeScrollback = $state(true);
  let backupTrimEnabled = $state(false);
  let backupTrimAge = $state('1m');
  let autoSuspendMinutes = $state(0);
  let groupActiveTabs = $state(false);
  let autoCheckUpdates = $state(true);
  let quickOpenShowHidden = $state(false);
  let quickOpenShowIgnored = $state(false);
  let meshSoftCap = $state(0);
  let meshHardCap = $state(0);
  let meshTopicTtlMinutes = $state(0);

  return {
    /** Resolves once the initial load() has completed. */
    get ready() { return ready; },
    get uiFontSize() { return uiFontSize; },
    get fontSize() { return fontSize; },
    get fontFamily() { return fontFamily; },
    get cursorStyle() { return cursorStyle; },
    get cursorBlink() { return cursorBlink; },
    get autoSaveInterval() { return autoSaveInterval; },
    get scrollbackLimit() { return scrollbackLimit; },
    get promptPatterns() { return promptPatterns; },
    get cloneCwd() { return cloneCwd; },
    get cloneScrollback() { return cloneScrollback; },
    get cloneSsh() { return cloneSsh; },
    get cloneHistory() { return cloneHistory; },
    get cloneNotes() { return cloneNotes; },
    get cloneAutoResume() { return cloneAutoResume; },
    get cloneVariables() { return cloneVariables; },
    get numberDuplicatedTabs() { return numberDuplicatedTabs; },
    get dragToSplit() { return dragToSplit; },
    get theme() { return theme; },
    get shellTitleIntegration() { return shellTitleIntegration; },
    get shellIntegration() { return shellIntegration; },
    get customThemes() { return customThemes; },
    get restoreSession() { return restoreSession; },
    get sessionRestoreMode() { return sessionRestoreMode; },
    get notificationMode() { return notificationMode; },
    get notifyMinDuration() { return notifyMinDuration; },
    get notesFontSize() { return notesFontSize; },
    get notesFontFamily() { return notesFontFamily; },
    get notesWidth() { return notesWidth; },
    get tasksWidth() { return tasksWidth; },
    get stackConsoleHeight() { return stackConsoleHeight; },
    get notesWordWrap() { return notesWordWrap; },
    get toastFontSize() { return toastFontSize; },
    get toastWidth() { return toastWidth; },
    get toastDuration() { return toastDuration; },
    get notificationSound() { return notificationSound; },
    get notificationVolume() { return notificationVolume; },
    get migrateTabNotes() { return migrateTabNotes; },
    get notesScope() { return notesScope; },
    get workspaceSortOrder() { return workspaceSortOrder; },
    get showWorkspaceTabCount() { return showWorkspaceTabCount; },
    get tabButtonStyle() { return tabButtonStyle; },
    get terminalRenderer() { return terminalRenderer; },
    get triggers() { return triggers; },
    get hiddenDefaultTriggers() { return hiddenDefaultTriggers; },
    get claudeTriggersPrompted() { return claudeTriggersPrompted; },
    get tasksEnabled() { return tasksEnabled; },
    get stackEnabled() { return stackEnabled; },
    get accountsSetupComplete() { return accountsSetupComplete; },
    get accountsEnabled() { return accountsEnabled; },
    get managedAccounts() { return managedAccounts; },
    get activeAccountIds() { return activeAccountIds; },
    /** The account a tab of this runtime should spawn under, or null for unmanaged.
     *  Returns null unless setup is complete AND the feature is enabled — a configured but
     *  disabled state must inject nothing. */
    activeAccountFor(runtime: string): ManagedAccount | null {
      if (!accountsSetupComplete || !accountsEnabled) return null;
      const id = activeAccountIds[runtime];
      if (!id) return null;
      return managedAccounts.find(a => a.id === id) ?? null;
    },
    get overlordEnabled() { return overlordEnabled; },
    get overlordProposeMode() { return overlordProposeMode; },
    /** The raw toggle — for the Preferences switch only. Everything else asks
     *  `escalationsToOverlord`. */
    get overlordAnswersEscalations() { return overlordAnswersEscalations; },
    /** Whether the Overlord AGENT answers tabs' escalations (docs/overlord.md §9.1.2).
     *  Mirrors Rust `Preferences::escalations_to_overlord`, which decides what tabs are told. */
    get escalationsToOverlord() { return overlordEnabled && overlordAnswersEscalations; },
    get overlordPlaybook() { return overlordPlaybook; },
    /** What the Make this a Hive wizard starts from (docs/hive.md §3). */
    get hiveDefaults() { return hiveDefaults; },
    /** The raw toggle — for the Preferences switch only. Everything else asks `followUpsLive`. */
    get followUpsEnabled() { return followUpsEnabled; },
    /** Whether follow-ups are on at all: the Overlord AND its follow-ups toggle
     *  (docs/follow-ups.md §4). Mirrors Rust `Preferences::follow_ups_live`. */
    get followUpsLive() { return overlordEnabled && followUpsEnabled; },
    /** A due follow-up relaunches an exited agent, then delivers (docs/follow-ups.md §6.2). */
    get followUpsResumeAgent() { return followUpsResumeAgent; },
    /** Agents working at a quit are told to carry on after it (docs/follow-ups.md §6.4). Mirrors
     *  Rust's `restart_resume_live`; `restartResumeAgents` is the raw flag. */
    get restartResumeLive() { return overlordEnabled && followUpsEnabled && restartResumeAgents; },
    get restartResumeAgents() { return restartResumeAgents; },
    get restartResumeAsk() { return restartResumeAsk; },
    /** Agents' watch scripts run without the human approving each (docs/follow-ups.md §5.1). */
    get followUpsScriptsUnattended() { return followUpsScriptsUnattended; },
    get browserLinkEnabled() { return browserLinkEnabled; },
    get mailEnabled() { return mailEnabled; },
    get mailAccounts() { return mailAccounts; },
    get fileTreeEnabled() { return fileTreeEnabled; },
    get fileTreeFollow() { return fileTreeFollow; },
    get fileTreeAutoReveal() { return fileTreeAutoReveal; },
    get fileTreePreviewTabs() { return fileTreePreviewTabs; },
    get fileTreeShowHidden() { return fileTreeShowHidden; },
    get fileTreeShowIgnored() { return fileTreeShowIgnored; },
    get fileTreeExclude() { return fileTreeExclude; },
    get fileTreeGit() { return fileTreeGit; },
    get fileTreeAgentActivity() { return fileTreeAgentActivity; },
    get fileTreeTurnBaselines() { return fileTreeTurnBaselines; },
    get fileTreeAgentTools() { return fileTreeAgentTools; },
    get fileTreeStickyMax() { return fileTreeStickyMax; },
    get fileTreeDensity() { return fileTreeDensity; },
    get fileTreeIcons() { return fileTreeIcons; },
    get fileTreeVimKeys() { return fileTreeVimKeys; },
    get overlordRules() { return overlordRules; },
    get hiddenDefaultOverlordRules() { return hiddenDefaultOverlordRules; },
    get claudeCodeIde() { return claudeCodeIde; },
    get claudeCodeIdeSsh() { return claudeCodeIdeSsh; },
    get claudeCodeHooks() { return claudeCodeHooks; },
    get claudeCodeAutoResume() { return claudeCodeAutoResume; },
    get codexIde() { return codexIde; },
    get codexIdeSsh() { return codexIdeSsh; },
    get codexHooks() { return codexHooks; },
    get codexAutoResume() { return codexAutoResume; },
    get codexHooksBypassTrust() { return codexHooksBypassTrust; },
    get geminiIde() { return geminiIde; },
    get geminiIdeSsh() { return geminiIdeSsh; },
    get geminiHooks() { return geminiHooks; },
    get geminiAutoResume() { return geminiAutoResume; },
    get mailinkEnabled() { return mailinkEnabled; },
    get mailinkExposeAll() { return mailinkExposeAll; },
    get mailinkRelayUrl() { return mailinkRelayUrl; },
    get commsProvider() { return commsProvider; },
    get commsServerUrl() { return commsServerUrl; },
    get commsBotToken() { return commsBotToken; },
    get commsAuthorizedUsers() { return commsAuthorizedUsers; },
    get commsPickupUsers() { return commsPickupUsers; },
    get commsInstructions() { return commsInstructions; },
    get composerDefaultOpen() { return composerDefaultOpen; },
    get windowsShell() { return windowsShell; },
    get claudeSetupPrompted() { return claudeSetupPrompted; },
    get fileLinkAction() { return fileLinkAction; },
    get backupDirectory() { return backupDirectory; },
    get backupInterval() { return backupInterval; },
    get backupExcludeScrollback() { return backupExcludeScrollback; },
    get backupTrimEnabled() { return backupTrimEnabled; },
    get backupTrimAge() { return backupTrimAge; },
    get autoSuspendMinutes() { return autoSuspendMinutes; },
    get groupActiveTabs() { return groupActiveTabs; },
    get autoCheckUpdates() { return autoCheckUpdates; },
    get quickOpenShowHidden() { return quickOpenShowHidden; },
    get quickOpenShowIgnored() { return quickOpenShowIgnored; },
    get meshSoftCap() { return meshSoftCap; },
    get meshHardCap() { return meshHardCap; },
    get meshTopicTtlMinutes() { return meshTopicTtlMinutes; },

    async load() {
      const prefs = await commands.getPreferences();
      uiFontSize = prefs.ui_font_size ?? 13;
      fontSize = prefs.font_size;
      fontFamily = prefs.font_family;
      cursorStyle = prefs.cursor_style;
      cursorBlink = prefs.cursor_blink;
      autoSaveInterval = prefs.auto_save_interval;
      scrollbackLimit = prefs.scrollback_limit;
      promptPatterns = prefs.prompt_patterns;
      // Migration: add Windows shell patterns if missing
      const windowsPatterns = ['PS \\d>', '\\d>'];
      const missingPatterns = windowsPatterns.filter(p => !promptPatterns.includes(p));
      if (missingPatterns.length > 0) {
        promptPatterns = [...promptPatterns, ...missingPatterns];
      }
      cloneCwd = prefs.clone_cwd;
      cloneScrollback = prefs.clone_scrollback;
      cloneSsh = prefs.clone_ssh;
      cloneHistory = prefs.clone_history;
      cloneNotes = prefs.clone_notes ?? true;
      cloneAutoResume = prefs.clone_auto_resume ?? true;
      cloneVariables = prefs.clone_variables ?? true;
      numberDuplicatedTabs = prefs.number_duplicated_tabs ?? true;
      dragToSplit = prefs.drag_to_split ?? false;
      theme = prefs.theme;
      shellTitleIntegration = prefs.shell_title_integration;
      shellIntegration = prefs.shell_integration ?? false;
      customThemes = prefs.custom_themes ?? [];
      restoreSession = prefs.restore_session ?? true;
      sessionRestoreMode = prefs.session_restore_mode || 'all';
      // Migration: derive notification_mode from old notify_on_completion if absent
      if (prefs.notification_mode) {
        notificationMode = prefs.notification_mode;
      } else {
        notificationMode = prefs.notify_on_completion ? 'auto' : 'disabled';
      }
      notifyMinDuration = prefs.notify_min_duration ?? 30;
      notesFontSize = prefs.notes_font_size ?? 13;
      notesFontFamily = prefs.notes_font_family ?? 'Menlo';
      notesWidth = prefs.notes_width ?? 320;
      tasksWidth = prefs.tasks_width ?? 320;
      stackConsoleHeight = prefs.stack_console_height ?? 300;
      notesWordWrap = prefs.notes_word_wrap ?? true;
      toastFontSize = prefs.toast_font_size ?? 14;
      toastWidth = prefs.toast_width ?? 400;
      toastDuration = prefs.toast_duration ?? 8;
      notificationSound = prefs.notification_sound ?? 'default';
      notificationVolume = prefs.notification_volume ?? 50;
      migrateTabNotes = prefs.migrate_tab_notes ?? true;
      notesScope = (prefs.notes_scope === 'workspace' ? 'workspace' : 'tab');
      workspaceSortOrder = prefs.workspace_sort_order || 'default';
      showWorkspaceTabCount = prefs.show_workspace_tab_count ?? false;
      tabButtonStyle = prefs.tab_button_style || 'hover';
      terminalRenderer = prefs.terminal_renderer || 'dom';
      triggers = prefs.triggers ?? [];
      hiddenDefaultTriggers = prefs.hidden_default_triggers ?? [];
      claudeTriggersPrompted = prefs.claude_triggers_prompted ?? false;
      tasksEnabled = prefs.tasks_enabled ?? true;
      stackEnabled = prefs.stack_enabled ?? true;
      accountsSetupComplete = prefs.accounts_setup_complete ?? false;
      accountsEnabled = prefs.accounts_enabled ?? false;
      managedAccounts = prefs.managed_accounts ?? [];
      activeAccountIds = prefs.active_account_ids ?? {};
      tasksBacklogVocabularyMigrated = prefs.tasks_backlog_vocabulary_migrated ?? false;
      overlordEnabled = prefs.overlord_enabled ?? false;
      overlordProposeMode = prefs.overlord_propose_mode ?? true;
      overlordAnswersEscalations = prefs.overlord_answers_escalations ?? false;
      overlordPlaybook = prefs.overlord_playbook ?? [];
      hiveDefaults = normalizeHiveDefaults(prefs.hive_defaults);
      followUpsEnabled = prefs.follow_ups_enabled ?? true;
      followUpsResumeAgent = prefs.follow_ups_resume_agent ?? true;
      restartResumeAgents = prefs.restart_resume_agents ?? true;
      restartResumeAsk = prefs.restart_resume_ask ?? false;
      followUpsScriptsUnattended = prefs.follow_ups_scripts_unattended ?? false;
      browserLinkEnabled = prefs.browser_link_enabled ?? false;
      mailEnabled = prefs.mail_enabled ?? false;
      mailAccounts = prefs.mail_accounts ?? [];
      fileTreeEnabled = prefs.file_tree_enabled ?? true;
      fileTreeFollow = prefs.file_tree_follow ?? true;
      fileTreeAutoReveal = prefs.file_tree_auto_reveal ?? true;
      fileTreePreviewTabs = prefs.file_tree_preview_tabs ?? true;
      fileTreeShowHidden = prefs.file_tree_show_hidden ?? true;
      fileTreeShowIgnored = prefs.file_tree_show_ignored ?? true;
      fileTreeExclude = prefs.file_tree_exclude ?? [];
      fileTreeGit = prefs.file_tree_git ?? true;
      fileTreeAgentActivity = prefs.file_tree_agent_activity ?? true;
      fileTreeTurnBaselines = prefs.file_tree_turn_baselines ?? true;
      fileTreeAgentTools = prefs.file_tree_agent_tools ?? true;
      fileTreeStickyMax = prefs.file_tree_sticky_max ?? 5;
      fileTreeDensity = prefs.file_tree_density || 'normal';
      fileTreeIcons = prefs.file_tree_icons || 'color';
      fileTreeVimKeys = prefs.file_tree_vim_keys ?? false;
      overlordRules = prefs.overlord_rules ?? [];
      hiddenDefaultOverlordRules = prefs.hidden_default_overlord_rules ?? [];
      claudeCodeIde = prefs.claude_ide ?? false;
      claudeCodeIdeSsh = prefs.claude_ide_ssh ?? true;
      claudeCodeHooks = prefs.claude_hooks ?? true;
      claudeCodeAutoResume = prefs.claude_auto_resume ?? true;
      codexIde = prefs.codex_ide ?? true;
      codexIdeSsh = prefs.codex_ide_ssh ?? true;
      codexHooks = prefs.codex_hooks ?? true;
      codexAutoResume = prefs.codex_auto_resume ?? true;
      codexHooksBypassTrust = prefs.codex_hooks_bypass_trust ?? false;
      geminiIde = prefs.gemini_ide ?? true;
      geminiIdeSsh = prefs.gemini_ide_ssh ?? true;
      geminiHooks = prefs.gemini_hooks ?? true;
      geminiAutoResume = prefs.gemini_auto_resume ?? true;
      mailinkEnabled = prefs.mailink_enabled ?? false;
      mailinkExposeAll = prefs.mailink_expose_all ?? true;
      mailinkRelayUrl = prefs.mailink_relay_url ?? '';
      commsProvider = prefs.comms_provider || 'mattermost';
      commsServerUrl = prefs.comms_server_url ?? '';
      commsBotToken = prefs.comms_bot_token ?? '';
      commsAuthorizedUsers = prefs.comms_authorized_users ?? [];
      commsPickupUsers = prefs.comms_pickup_users ?? [];
      commsInstructions = prefs.comms_instructions ?? '';
      composerDefaultOpen = prefs.composer_default_open ?? true;
      windowsShell = prefs.windows_shell ?? 'auto';
      claudeSetupPrompted = prefs.claude_setup_prompted ?? false;
      fileLinkAction = prefs.file_link_action ?? 'modifier_click';
      backupDirectory = prefs.backup_directory ?? null;
      backupInterval = prefs.backup_interval || 'off';
      backupExcludeScrollback = prefs.backup_exclude_scrollback ?? true;
      backupTrimEnabled = prefs.backup_trim_enabled ?? false;
      backupTrimAge = prefs.backup_trim_age || '1m';
      autoSuspendMinutes = prefs.auto_suspend_minutes ?? 0;
      groupActiveTabs = prefs.group_active_tabs ?? false;
      autoCheckUpdates = prefs.auto_check_updates ?? true;
      quickOpenShowHidden = prefs.quick_open_show_hidden ?? false;
      quickOpenShowIgnored = prefs.quick_open_show_ignored ?? false;
      meshSoftCap = prefs.mesh_soft_cap ?? 0;
      meshHardCap = prefs.mesh_hard_cap ?? 0;
      meshTopicTtlMinutes = prefs.mesh_topic_ttl_minutes ?? 0;
      _resolveReady();
    },

    async setUiFontSize(value: number) {
      uiFontSize = Math.max(10, Math.min(20, value));
      await this.save();
    },

    async setFontSize(value: number) {
      fontSize = Math.max(10, Math.min(24, value));
      await this.save();
    },

    async setFontFamily(value: string) {
      fontFamily = value;
      await this.save();
    },

    async setCursorStyle(value: CursorStyle) {
      cursorStyle = value;
      await this.save();
    },

    async setCursorBlink(value: boolean) {
      cursorBlink = value;
      await this.save();
    },

    async setAutoSaveInterval(value: number) {
      autoSaveInterval = value;
      await this.save();
    },

    async setScrollbackLimit(value: number) {
      scrollbackLimit = value;
      await this.save();
    },

    async setPromptPatterns(value: string[]) {
      promptPatterns = value;
      await this.save();
    },

    async setCloneCwd(value: boolean) {
      cloneCwd = value;
      await this.save();
    },

    async setCloneScrollback(value: boolean) {
      cloneScrollback = value;
      await this.save();
    },

    async setCloneSsh(value: boolean) {
      cloneSsh = value;
      await this.save();
    },

    async setCloneHistory(value: boolean) {
      cloneHistory = value;
      await this.save();
    },

    async setCloneNotes(value: boolean) {
      cloneNotes = value;
      await this.save();
    },

    async setCloneAutoResume(value: boolean) {
      cloneAutoResume = value;
      await this.save();
    },

    async setCloneVariables(value: boolean) {
      cloneVariables = value;
      await this.save();
    },

    async setNumberDuplicatedTabs(value: boolean) {
      numberDuplicatedTabs = value;
      await this.save();
    },

    async setDragToSplit(value: boolean) {
      dragToSplit = value;
      await this.save();
    },

    async setTheme(value: string) {
      theme = value;
      await this.save();
    },

    async setShellTitleIntegration(value: boolean) {
      shellTitleIntegration = value;
      await this.save();
    },

    async setShellIntegration(value: boolean) {
      shellIntegration = value;
      await this.save();
    },

    async setRestoreSession(value: boolean) {
      restoreSession = value;
      await this.save();
    },

    async setSessionRestoreMode(value: string) {
      sessionRestoreMode = value;
      await this.save();
    },

    async setNotificationMode(value: string) {
      notificationMode = value;
      await this.save();
    },

    async setNotifyMinDuration(value: number) {
      notifyMinDuration = value;
      await this.save();
    },

    async setNotesFontSize(value: number) {
      notesFontSize = Math.max(10, Math.min(24, value));
      await this.save();
    },

    async setNotesFontFamily(value: string) {
      notesFontFamily = value;
      await this.save();
    },

    async setNotesWidth(value: number) {
      notesWidth = Math.max(200, value);
      await this.save();
    },

    async setTasksWidth(value: number) {
      tasksWidth = Math.max(200, value);
      await this.save();
    },

    async setStackConsoleHeight(value: number) {
      stackConsoleHeight = Math.max(120, value);
      await this.save();
    },

    async setNotesWordWrap(value: boolean) {
      notesWordWrap = value;
      await this.save();
    },

    async setToastFontSize(value: number) {
      toastFontSize = Math.max(10, Math.min(24, value));
      await this.save();
    },

    async setToastWidth(value: number) {
      toastWidth = Math.max(280, Math.min(600, value));
      await this.save();
    },

    async setToastDuration(value: number) {
      toastDuration = Math.max(3, Math.min(30, value));
      await this.save();
    },

    async setNotificationSound(value: string) {
      notificationSound = value;
      await this.save();
    },

    async setNotificationVolume(value: number) {
      notificationVolume = Math.max(0, Math.min(100, value));
      await this.save();
    },

    async setMigrateTabNotes(value: boolean) {
      migrateTabNotes = value;
      await this.save();
    },

    async setNotesScope(value: 'tab' | 'workspace') {
      notesScope = value;
      await this.save();
    },

    async setWorkspaceSortOrder(value: string) {
      workspaceSortOrder = value;
      await this.save();
    },

    async setShowWorkspaceTabCount(value: boolean) {
      showWorkspaceTabCount = value;
      await this.save();
    },

    async setTabButtonStyle(value: string) {
      tabButtonStyle = value;
      await this.save();
    },

    async setTerminalRenderer(value: string) {
      terminalRenderer = value;
      await this.save();
    },

    async setTriggers(value: Trigger[]) {
      triggers = value;
      await this.save();
    },

    async setHiddenDefaultTriggers(value: string[]) {
      hiddenDefaultTriggers = value;
      await this.save();
    },

    async setTasksEnabled(value: boolean) {
      tasksEnabled = value;
      await this.save();
    },

    async setStackEnabled(value: boolean) {
      stackEnabled = value;
      await this.save();
    },

    /** Apply several account fields in ONE persist.
     *
     *  Every setter writes the WHOLE preferences object through a sync command that clones all
     *  app data, so a four-setter change was four full clone-serialise-write cycles over a
     *  multi-megabyte file. Worse, it was observable half-way: the sequence persisted an account
     *  row while `accounts_setup_complete` was still false, and an interruption there left the
     *  pane showing "Not set up" with a live account root that none of its controls could reach,
     *  because they all live inside the set-up branch. */
    async setAccountsState(patch: {
      setupComplete?: boolean;
      enabled?: boolean;
      accounts?: ManagedAccount[];
      activeIds?: Record<string, string>;
    }) {
      // Rolled back if the save is refused. `save()` genuinely can fail — the two-instance
      // conflict guard aborts rather than clobber a newer state file — and an account that is
      // live in the UI but absent from disk is not a cosmetic mismatch: the next launch's
      // orphan sweep sees a root no account claims and deletes it, while the pane still shows
      // the row. Fail visibly instead.
      const prev = {
        setupComplete: accountsSetupComplete,
        enabled: accountsEnabled,
        accounts: managedAccounts,
        activeIds: activeAccountIds,
      };
      if (patch.setupComplete !== undefined) accountsSetupComplete = patch.setupComplete;
      if (patch.enabled !== undefined) accountsEnabled = patch.enabled;
      if (patch.accounts !== undefined) managedAccounts = patch.accounts;
      if (patch.activeIds !== undefined) activeAccountIds = patch.activeIds;
      try {
        await this.save();
      } catch (e) {
        accountsSetupComplete = prev.setupComplete;
        accountsEnabled = prev.enabled;
        managedAccounts = prev.accounts;
        activeAccountIds = prev.activeIds;
        throw e;
      }
    },

    /** The reversible half of §10: leaves accounts intact, injects nothing. */
    async setAccountsEnabled(value: boolean) {
      accountsEnabled = value;
      await this.save();
    },

    async setAccountsSetupComplete(value: boolean) {
      accountsSetupComplete = value;
      await this.save();
    },

    async setManagedAccounts(value: ManagedAccount[]) {
      managedAccounts = value;
      await this.save();
    },

    /** Switch which account a runtime spawns under. Per-runtime, so setting Claude's active
     *  account leaves Codex's alone. Only affects NEW tabs — a running agent holds its
     *  credential in memory. */
    async setActiveAccount(runtime: string, accountId: string | null) {
      const next = { ...activeAccountIds };
      if (accountId) next[runtime] = accountId; else delete next[runtime];
      activeAccountIds = next;
      await this.save();
    },

    async setOverlordEnabled(value: boolean) {
      overlordEnabled = value;
      await this.save();
    },

    async setOverlordProposeMode(value: boolean) {
      overlordProposeMode = value;
      await this.save();
    },

    async setFollowUpsEnabled(value: boolean) {
      followUpsEnabled = value;
      await this.save();
    },

    async setFollowUpsResumeAgent(value: boolean) {
      followUpsResumeAgent = value;
      await this.save();
    },

    async setRestartResumeAgents(value: boolean) {
      restartResumeAgents = value;
      await this.save();
    },

    async setRestartResumeAsk(value: boolean) {
      restartResumeAsk = value;
      await this.save();
    },

    async setFollowUpsScriptsUnattended(value: boolean) {
      followUpsScriptsUnattended = value;
      await this.save();
    },

    async setBrowserLinkEnabled(value: boolean) {
      browserLinkEnabled = value;
      await this.save();
    },

    async setMailEnabled(value: boolean) { mailEnabled = value; await this.save(); },
    async setMailAccounts(value: string[]) { mailAccounts = value; await this.save(); },

    async setFileTreeEnabled(value: boolean) { fileTreeEnabled = value; await this.save(); },
    async setFileTreeFollow(value: boolean) { fileTreeFollow = value; await this.save(); },
    async setFileTreeAutoReveal(value: boolean) { fileTreeAutoReveal = value; await this.save(); },
    async setFileTreePreviewTabs(value: boolean) { fileTreePreviewTabs = value; await this.save(); },
    async setFileTreeShowHidden(value: boolean) { fileTreeShowHidden = value; await this.save(); },
    async setFileTreeShowIgnored(value: boolean) { fileTreeShowIgnored = value; await this.save(); },
    /** Git decorations; open trees start or stop them at once. */
    async setFileTreeGit(value: boolean) { fileTreeGit = value; await this.save(); },
    async setFileTreeAgentActivity(value: boolean) { fileTreeAgentActivity = value; await this.save(); },
    async setFileTreeTurnBaselines(value: boolean) { fileTreeTurnBaselines = value; await this.save(); },
    async setFileTreeAgentTools(value: boolean) { fileTreeAgentTools = value; await this.save(); },
    /** Gitignore lines Rust hides from every listing. Takes effect on the next open of a root. */
    async setFileTreeExclude(value: string[]) { fileTreeExclude = value; await this.save(); },
    async setFileTreeStickyMax(value: number) {
      fileTreeStickyMax = Math.max(0, Math.min(10, Math.round(value)));
      await this.save();
    },
    async setFileTreeDensity(value: string) { fileTreeDensity = value; await this.save(); },
    async setFileTreeIcons(value: string) { fileTreeIcons = value; await this.save(); },
    async setFileTreeVimKeys(value: boolean) { fileTreeVimKeys = value; await this.save(); },

    async setOverlordAnswersEscalations(value: boolean) {
      overlordAnswersEscalations = value;
      await this.save();
    },

    async setOverlordPlaybook(value: string[]) {
      overlordPlaybook = value;
      await this.save();
    },

    /** A patch over the current defaults, so each Preferences control sends only its field.
     *  A refused write is rolled back and thrown: left in the store, a value Rust can't take
     *  would make every later save from this window fail with it. */
    async setHiveDefaults(patch: Partial<HiveDefaults>) {
      const was = hiveDefaults;
      hiveDefaults = { ...hiveDefaults, ...patch };
      try {
        await this.save();
      } catch (e) {
        hiveDefaults = was;
        throw e;
      }
    },

    async setOverlordRules(value: OverlordRule[]) {
      overlordRules = value;
      await this.save();
    },

    async setHiddenDefaultOverlordRules(value: string[]) {
      hiddenDefaultOverlordRules = value;
      await this.save();
    },

    async setClaudeTriggersPrompted(value: boolean) {
      claudeTriggersPrompted = value;
      await this.save();
    },

    async setClaudeCodeHooks(value: boolean) {
      claudeCodeHooks = value;
      await this.save();
    },
    async setClaudeCodeAutoResume(value: boolean) {
      claudeCodeAutoResume = value;
      await this.save();
    },
    async setCodexIde(value: boolean) {
      codexIde = value;
      await this.save();
      await commands.refreshAgentIntegrations();
    },
    async setCodexIdeSsh(value: boolean) {
      codexIdeSsh = value;
      await this.save();
      await commands.refreshAgentIntegrations();
    },
    async setCodexHooks(value: boolean) {
      codexHooks = value;
      await this.save();
      await commands.refreshAgentIntegrations();
    },
    async setCodexAutoResume(value: boolean) {
      codexAutoResume = value;
      await this.save();
      await commands.refreshAgentIntegrations();
    },
    async setCodexHooksBypassTrust(value: boolean) {
      codexHooksBypassTrust = value;
      await this.save();
      await commands.refreshAgentIntegrations();
    },
    async setGeminiIde(value: boolean) {
      geminiIde = value;
      await this.save();
      await commands.refreshAgentIntegrations();
    },
    async setGeminiIdeSsh(value: boolean) {
      geminiIdeSsh = value;
      await this.save();
      await commands.refreshAgentIntegrations();
    },
    async setGeminiHooks(value: boolean) {
      geminiHooks = value;
      await this.save();
      await commands.refreshAgentIntegrations();
    },
    async setGeminiAutoResume(value: boolean) {
      geminiAutoResume = value;
      await this.save();
      await commands.refreshAgentIntegrations();
    },
    async setComposerDefaultOpen(value: boolean) {
      composerDefaultOpen = value;
      await this.save();
    },
    async setClaudeCodeIde(value: boolean) {
      claudeCodeIde = value;
      await this.save();
    },

    async setClaudeCodeIdeSsh(value: boolean) {
      claudeCodeIdeSsh = value;
      await this.save();
    },

    async setMailinkEnabled(value: boolean) {
      mailinkEnabled = value;
      try {
        // Dedicated command: persists the flag AND starts/stops the live LAN listener, so the
        // bridge actually comes up (pairing works) without an app restart.
        await commands.mailinkSetEnabled(value);
      } catch (e) {
        mailinkEnabled = !value; // revert the toggle if start/stop failed
        throw e;
      }
    },

    async setMailinkExposeAll(value: boolean) {
      mailinkExposeAll = value;
      await this.save();
    },

    async setMailinkRelayUrl(value: string) {
      mailinkRelayUrl = value;
      await this.save();
    },

    async setCommsProvider(value: string) {
      commsProvider = value;
      await this.save();
    },

    async setCommsServerUrl(value: string) {
      commsServerUrl = value;
      await this.save();
    },

    async setCommsBotToken(value: string) {
      commsBotToken = value;
      await this.save();
    },

    async setCommsAuthorizedUsers(value: string[]) {
      commsAuthorizedUsers = value;
      await this.save();
    },

    async setCommsPickupUsers(value: string[]) {
      commsPickupUsers = value;
      await this.save();
    },

    async setCommsInstructions(value: string) {
      commsInstructions = value;
      await this.save();
    },

    async setWindowsShell(value: string) {
      windowsShell = value;
      await this.save();
    },

    async setClaudeSetupPrompted(value: boolean) {
      claudeSetupPrompted = value;
      await this.save();
    },

    async setFileLinkAction(value: string) {
      fileLinkAction = value;
      await this.save();
    },

    async setBackupDirectory(value: string | null) {
      backupDirectory = value;
      await this.save();
    },

    async setBackupInterval(value: string) {
      backupInterval = value;
      await this.save();
    },

    async setBackupExcludeScrollback(value: boolean) {
      backupExcludeScrollback = value;
      await this.save();
    },

    async setBackupTrimEnabled(value: boolean) {
      backupTrimEnabled = value;
      await this.save();
    },

    async setBackupTrimAge(value: string) {
      backupTrimAge = value;
      await this.save();
    },

    async setAutoSuspendMinutes(value: number) {
      autoSuspendMinutes = value;
      await this.save();
    },

    async setGroupActiveTabs(value: boolean) {
      groupActiveTabs = value;
      await this.save();
    },

    async setAutoCheckUpdates(value: boolean) {
      autoCheckUpdates = value;
      await this.save();
    },

    async setQuickOpenShowHidden(value: boolean) {
      quickOpenShowHidden = value;
      await this.save();
    },

    async setQuickOpenShowIgnored(value: boolean) {
      quickOpenShowIgnored = value;
      await this.save();
    },

    // All three mesh loop-control limits use 0 = OFF and are independent (no inter-field
    // coupling): a user can disable any one without the others forcing it back on.
    async setMeshSoftCap(value: number) {
      meshSoftCap = Math.max(0, Math.round(value));
      await this.save();
    },

    async setMeshHardCap(value: number) {
      meshHardCap = Math.max(0, Math.round(value));
      await this.save();
    },

    async setMeshTopicTtlMinutes(value: number) {
      meshTopicTtlMinutes = Math.max(0, Math.round(value));
      await this.save();
    },

    async addCustomTheme(t: Theme) {
      customThemes = [...customThemes, t];
      await this.save();
    },

    async updateCustomTheme(id: string, updated: Theme) {
      customThemes = customThemes.map((t) => (t.id === id ? updated : t));
      await this.save();
    },

    async deleteCustomTheme(id: string) {
      customThemes = customThemes.filter((t) => t.id !== id);
      if (theme === id) {
        theme = builtinThemes[0].id;
      }
      await this.save();
    },

    applyFromBackend(prefs: Preferences) {
      uiFontSize = prefs.ui_font_size ?? 13;
      fontSize = prefs.font_size;
      fontFamily = prefs.font_family;
      cursorStyle = prefs.cursor_style;
      cursorBlink = prefs.cursor_blink;
      autoSaveInterval = prefs.auto_save_interval;
      scrollbackLimit = prefs.scrollback_limit;
      promptPatterns = prefs.prompt_patterns;
      cloneCwd = prefs.clone_cwd;
      cloneScrollback = prefs.clone_scrollback;
      cloneSsh = prefs.clone_ssh;
      cloneHistory = prefs.clone_history;
      cloneNotes = prefs.clone_notes ?? true;
      cloneAutoResume = prefs.clone_auto_resume ?? true;
      cloneVariables = prefs.clone_variables ?? true;
      numberDuplicatedTabs = prefs.number_duplicated_tabs ?? true;
      dragToSplit = prefs.drag_to_split ?? false;
      theme = prefs.theme;
      shellTitleIntegration = prefs.shell_title_integration;
      shellIntegration = prefs.shell_integration ?? false;
      customThemes = prefs.custom_themes ?? [];
      restoreSession = prefs.restore_session ?? true;
      sessionRestoreMode = prefs.session_restore_mode || 'all';
      if (prefs.notification_mode) {
        notificationMode = prefs.notification_mode;
      } else {
        notificationMode = prefs.notify_on_completion ? 'auto' : 'disabled';
      }
      notifyMinDuration = prefs.notify_min_duration ?? 30;
      notesFontSize = prefs.notes_font_size ?? 13;
      notesFontFamily = prefs.notes_font_family ?? 'Menlo';
      notesWidth = prefs.notes_width ?? 320;
      tasksWidth = prefs.tasks_width ?? 320;
      stackConsoleHeight = prefs.stack_console_height ?? 300;
      notesWordWrap = prefs.notes_word_wrap ?? true;
      toastFontSize = prefs.toast_font_size ?? 14;
      toastWidth = prefs.toast_width ?? 400;
      toastDuration = prefs.toast_duration ?? 8;
      notificationSound = prefs.notification_sound ?? 'default';
      notificationVolume = prefs.notification_volume ?? 50;
      migrateTabNotes = prefs.migrate_tab_notes ?? true;
      notesScope = (prefs.notes_scope === 'workspace' ? 'workspace' : 'tab');
      workspaceSortOrder = prefs.workspace_sort_order || 'default';
      showWorkspaceTabCount = prefs.show_workspace_tab_count ?? false;
      tabButtonStyle = prefs.tab_button_style || 'hover';
      terminalRenderer = prefs.terminal_renderer || 'dom';
      triggers = prefs.triggers ?? [];
      hiddenDefaultTriggers = prefs.hidden_default_triggers ?? [];
      claudeTriggersPrompted = prefs.claude_triggers_prompted ?? false;
      tasksEnabled = prefs.tasks_enabled ?? true;
      stackEnabled = prefs.stack_enabled ?? true;
      accountsSetupComplete = prefs.accounts_setup_complete ?? false;
      accountsEnabled = prefs.accounts_enabled ?? false;
      managedAccounts = prefs.managed_accounts ?? [];
      activeAccountIds = prefs.active_account_ids ?? {};
      tasksBacklogVocabularyMigrated = prefs.tasks_backlog_vocabulary_migrated ?? false;
      overlordEnabled = prefs.overlord_enabled ?? false;
      overlordProposeMode = prefs.overlord_propose_mode ?? true;
      overlordAnswersEscalations = prefs.overlord_answers_escalations ?? false;
      overlordPlaybook = prefs.overlord_playbook ?? [];
      hiveDefaults = normalizeHiveDefaults(prefs.hive_defaults);
      followUpsEnabled = prefs.follow_ups_enabled ?? true;
      followUpsResumeAgent = prefs.follow_ups_resume_agent ?? true;
      restartResumeAgents = prefs.restart_resume_agents ?? true;
      restartResumeAsk = prefs.restart_resume_ask ?? false;
      followUpsScriptsUnattended = prefs.follow_ups_scripts_unattended ?? false;
      browserLinkEnabled = prefs.browser_link_enabled ?? false;
      mailEnabled = prefs.mail_enabled ?? false;
      mailAccounts = prefs.mail_accounts ?? [];
      fileTreeEnabled = prefs.file_tree_enabled ?? true;
      fileTreeFollow = prefs.file_tree_follow ?? true;
      fileTreeAutoReveal = prefs.file_tree_auto_reveal ?? true;
      fileTreePreviewTabs = prefs.file_tree_preview_tabs ?? true;
      fileTreeShowHidden = prefs.file_tree_show_hidden ?? true;
      fileTreeShowIgnored = prefs.file_tree_show_ignored ?? true;
      fileTreeExclude = prefs.file_tree_exclude ?? [];
      fileTreeGit = prefs.file_tree_git ?? true;
      fileTreeAgentActivity = prefs.file_tree_agent_activity ?? true;
      fileTreeTurnBaselines = prefs.file_tree_turn_baselines ?? true;
      fileTreeAgentTools = prefs.file_tree_agent_tools ?? true;
      fileTreeStickyMax = prefs.file_tree_sticky_max ?? 5;
      fileTreeDensity = prefs.file_tree_density || 'normal';
      fileTreeIcons = prefs.file_tree_icons || 'color';
      fileTreeVimKeys = prefs.file_tree_vim_keys ?? false;
      overlordRules = prefs.overlord_rules ?? [];
      hiddenDefaultOverlordRules = prefs.hidden_default_overlord_rules ?? [];
      claudeCodeIde = prefs.claude_ide ?? false;
      claudeCodeIdeSsh = prefs.claude_ide_ssh ?? true;
      claudeCodeHooks = prefs.claude_hooks ?? true;
      claudeCodeAutoResume = prefs.claude_auto_resume ?? true;
      codexIde = prefs.codex_ide ?? true;
      codexIdeSsh = prefs.codex_ide_ssh ?? true;
      codexHooks = prefs.codex_hooks ?? true;
      codexAutoResume = prefs.codex_auto_resume ?? true;
      codexHooksBypassTrust = prefs.codex_hooks_bypass_trust ?? false;
      geminiIde = prefs.gemini_ide ?? true;
      geminiIdeSsh = prefs.gemini_ide_ssh ?? true;
      geminiHooks = prefs.gemini_hooks ?? true;
      geminiAutoResume = prefs.gemini_auto_resume ?? true;
      mailinkEnabled = prefs.mailink_enabled ?? false;
      mailinkExposeAll = prefs.mailink_expose_all ?? true;
      mailinkRelayUrl = prefs.mailink_relay_url ?? '';
      commsProvider = prefs.comms_provider || 'mattermost';
      commsServerUrl = prefs.comms_server_url ?? '';
      commsBotToken = prefs.comms_bot_token ?? '';
      commsAuthorizedUsers = prefs.comms_authorized_users ?? [];
      commsPickupUsers = prefs.comms_pickup_users ?? [];
      commsInstructions = prefs.comms_instructions ?? '';
      composerDefaultOpen = prefs.composer_default_open ?? true;
      windowsShell = prefs.windows_shell ?? 'auto';
      claudeSetupPrompted = prefs.claude_setup_prompted ?? false;
      fileLinkAction = prefs.file_link_action ?? 'modifier_click';
      backupDirectory = prefs.backup_directory ?? null;
      backupInterval = prefs.backup_interval || 'off';
      backupExcludeScrollback = prefs.backup_exclude_scrollback ?? true;
      backupTrimEnabled = prefs.backup_trim_enabled ?? false;
      backupTrimAge = prefs.backup_trim_age || '1m';
      autoSuspendMinutes = prefs.auto_suspend_minutes ?? 0;
      groupActiveTabs = prefs.group_active_tabs ?? false;
      autoCheckUpdates = prefs.auto_check_updates ?? true;
      quickOpenShowHidden = prefs.quick_open_show_hidden ?? false;
      quickOpenShowIgnored = prefs.quick_open_show_ignored ?? false;
      meshSoftCap = prefs.mesh_soft_cap ?? 0;
      meshHardCap = prefs.mesh_hard_cap ?? 0;
      meshTopicTtlMinutes = prefs.mesh_topic_ttl_minutes ?? 0;
    },

    async save() {
      const prefs: Preferences = {
        ui_font_size: uiFontSize,
        font_size: fontSize,
        font_family: fontFamily,
        cursor_style: cursorStyle,
        cursor_blink: cursorBlink,
        auto_save_interval: autoSaveInterval,
        scrollback_limit: scrollbackLimit,
        prompt_patterns: promptPatterns,
        clone_cwd: cloneCwd,
        clone_scrollback: cloneScrollback,
        clone_ssh: cloneSsh,
        clone_history: cloneHistory,
        clone_notes: cloneNotes,
        clone_auto_resume: cloneAutoResume,
        clone_variables: cloneVariables,
        number_duplicated_tabs: numberDuplicatedTabs,
        drag_to_split: dragToSplit,
        theme,
        shell_title_integration: shellTitleIntegration,
        shell_integration: shellIntegration,
        custom_themes: customThemes,
        restore_session: restoreSession,
        session_restore_mode: sessionRestoreMode,
        notify_on_completion: notificationMode !== 'disabled',
        notification_mode: notificationMode,
        notify_min_duration: notifyMinDuration,
        notes_font_size: notesFontSize,
        notes_font_family: notesFontFamily,
        notes_width: notesWidth,
        tasks_width: tasksWidth,
        stack_console_height: stackConsoleHeight,
        notes_word_wrap: notesWordWrap,
        toast_font_size: toastFontSize,
        toast_width: toastWidth,
        toast_duration: toastDuration,
        notification_sound: notificationSound,
        notification_volume: notificationVolume,
        migrate_tab_notes: migrateTabNotes,
        notes_scope: notesScope === 'workspace' ? 'workspace' : null,
        workspace_sort_order: workspaceSortOrder === 'default' ? '' : workspaceSortOrder,
        show_workspace_tab_count: showWorkspaceTabCount,
        tab_button_style: tabButtonStyle === 'hover' ? '' : tabButtonStyle,
        terminal_renderer: terminalRenderer,
        triggers,
        hidden_default_triggers: hiddenDefaultTriggers,
        claude_triggers_prompted: claudeTriggersPrompted,
        tasks_enabled: tasksEnabled,
        stack_enabled: stackEnabled,
        accounts_setup_complete: accountsSetupComplete,
        accounts_enabled: accountsEnabled,
        managed_accounts: managedAccounts,
        active_account_ids: activeAccountIds,
        // Round-tripped, never set here: Rust owns this one-time flip.
        tasks_backlog_vocabulary_migrated: tasksBacklogVocabularyMigrated,
        overlord_enabled: overlordEnabled,
        overlord_propose_mode: overlordProposeMode,
        overlord_answers_escalations: overlordAnswersEscalations,
        overlord_playbook: overlordPlaybook,
        hive_defaults: hiveDefaults,
        follow_ups_enabled: followUpsEnabled,
        follow_ups_resume_agent: followUpsResumeAgent,
        restart_resume_agents: restartResumeAgents,
        restart_resume_ask: restartResumeAsk,
        follow_ups_scripts_unattended: followUpsScriptsUnattended,
        browser_link_enabled: browserLinkEnabled,
        mail_enabled: mailEnabled,
        mail_accounts: mailAccounts,
        file_tree_enabled: fileTreeEnabled,
        file_tree_follow: fileTreeFollow,
        file_tree_auto_reveal: fileTreeAutoReveal,
        file_tree_preview_tabs: fileTreePreviewTabs,
        file_tree_show_hidden: fileTreeShowHidden,
        file_tree_show_ignored: fileTreeShowIgnored,
        file_tree_exclude: fileTreeExclude,
        file_tree_git: fileTreeGit,
        file_tree_agent_activity: fileTreeAgentActivity,
        file_tree_turn_baselines: fileTreeTurnBaselines,
        file_tree_agent_tools: fileTreeAgentTools,
        file_tree_sticky_max: fileTreeStickyMax,
        file_tree_density: fileTreeDensity,
        file_tree_icons: fileTreeIcons,
        file_tree_vim_keys: fileTreeVimKeys,
        overlord_rules: overlordRules,
        hidden_default_overlord_rules: hiddenDefaultOverlordRules,
        claude_ide: claudeCodeIde,
        claude_ide_ssh: claudeCodeIdeSsh,
        claude_hooks: claudeCodeHooks,
        claude_auto_resume: claudeCodeAutoResume,
        codex_ide: codexIde,
        codex_ide_ssh: codexIdeSsh,
        codex_hooks: codexHooks,
        codex_auto_resume: codexAutoResume,
        codex_hooks_bypass_trust: codexHooksBypassTrust,
        gemini_ide: geminiIde,
        gemini_ide_ssh: geminiIdeSsh,
        gemini_hooks: geminiHooks,
        gemini_auto_resume: geminiAutoResume,
        mailink_enabled: mailinkEnabled,
        mailink_expose_all: mailinkExposeAll,
        mailink_relay_url: mailinkRelayUrl.trim() || null,
        comms_provider: commsProvider,
        comms_server_url: commsServerUrl.trim() || null,
        comms_bot_token: commsBotToken.trim() || null,
        comms_authorized_users: commsAuthorizedUsers,
        comms_pickup_users: commsPickupUsers,
        comms_instructions: commsInstructions.trim() || null,
        composer_default_open: composerDefaultOpen,
        windows_shell: windowsShell,
        claude_setup_prompted: claudeSetupPrompted,
        file_link_action: fileLinkAction,
        backup_directory: backupDirectory,
        backup_interval: backupInterval === 'off' ? '' : backupInterval,
        backup_exclude_scrollback: backupExcludeScrollback,
        auto_suspend_minutes: autoSuspendMinutes,
        group_active_tabs: groupActiveTabs,
        backup_trim_enabled: backupTrimEnabled,
        backup_trim_age: backupTrimAge,
        auto_check_updates: autoCheckUpdates,
        quick_open_show_hidden: quickOpenShowHidden,
        quick_open_show_ignored: quickOpenShowIgnored,
        mesh_soft_cap: meshSoftCap,
        mesh_hard_cap: meshHardCap,
        mesh_topic_ttl_minutes: meshTopicTtlMinutes,
      };
      await commands.setPreferences(prefs);
    }
  };
}

export const preferencesStore = createPreferencesStore();
