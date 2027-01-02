/** The Deshittification rules as the human reads them (Preferences → Deshittification).
 *
 *  Rust owns the rules themselves and their state on disk (`deshittify.rs`); this is the wording.
 *  `summary` is the line always shown, `hint` the full account behind "Details": what exactly is
 *  written, and where. Search reads both. */
export interface DeshittifyRuleText {
  id: string;
  label: string;
  summary: string;
  hint: string;
}

export interface DeshittifyGroup {
  id: string;
  label: string;
  blurb: string;
  rules: DeshittifyRuleText[];
}

export const DESHITTIFY_GROUPS: DeshittifyGroup[] = [
  {
    id: 'claude_code',
    label: 'Claude Code',
    blurb: 'Writes to ~/.claude/settings.json, ~/.claude.json and your global git config. Claude Code picks the settings up on its next session. These also travel to SSH hosts you bridge to — applied on connect, and removed again on the next connect after you switch a rule off. A host you only ever `ssh` into by hand is never touched.',
    rules: [
      {
        id: 'cc_disable_telemetry',
        label: 'Disable telemetry',
        summary: 'Stops usage metrics being sent to Anthropic.',
        hint: 'Sets DISABLE_TELEMETRY=1. Stops usage metrics being sent to Anthropic.',
      },
      {
        id: 'cc_disable_error_reporting',
        label: 'Disable error reporting',
        summary: 'Stops crash and error reports being uploaded.',
        hint: 'Sets DISABLE_ERROR_REPORTING=1. Stops crash and error reports being uploaded.',
      },
      {
        id: 'cc_disable_bug_command',
        label: 'Remove the /bug command',
        summary: 'Takes /bug out of Claude Code.',
        hint: 'Sets DISABLE_BUG_COMMAND=1.',
      },
      {
        id: 'cc_disable_feedback_command',
        label: 'Remove the /feedback command',
        summary: 'Takes /feedback out of Claude Code.',
        hint: 'Sets DISABLE_FEEDBACK_COMMAND=1.',
      },
      {
        id: 'cc_disable_feedback_survey',
        label: 'Suppress feedback surveys',
        summary: 'No more survey prompts in the middle of a session.',
        hint: 'Sets CLAUDE_CODE_DISABLE_FEEDBACK_SURVEY=1. Stops the in-session survey prompts.',
      },
      {
        id: 'cc_disable_remote_control',
        label: 'Disable Remote Control',
        summary: 'Your sessions aren’t exposed to claude.ai/code and the mobile app.',
        hint: 'Sets disableRemoteControl: true and remoteControlAtStartup: false. Stops your sessions being exposed to claude.ai/code and the mobile app, and stops the bridge auto-starting. On by default — maiTerm applies it once; switch it off and it stays off.',
      },
      {
        id: 'cc_disable_artifact_comments',
        label: 'Ignore artifact comments',
        summary: 'Other people’s comments on your artifacts aren’t typed into your agent.',
        hint: 'Sets CLAUDE_CODE_ARTIFACT_COMMENTS=0 and CLAUDE_CODE_ARTIFACT_COMMENTS_AUTOREACT=0. Comments people leave on an artifact Claude published to claude.ai stop arriving in your session as prompts, and Claude stops acting on them by itself: other people\'s words don\'t get typed into your agent. On by default — maiTerm applies it once; switch it off and it stays off.',
      },
      {
        id: 'cc_disable_claudeai_mcp',
        label: 'Disable claude.ai MCP connectors',
        summary: 'Connectors from your claude.ai account don’t load into every session.',
        hint: 'Sets ENABLE_CLAUDEAI_MCP_SERVERS=false. Stops Claude Code from automatically loading cloud connectors from your claude.ai account (such as Gmail, Google Calendar, and Google Drive) into every session.',
      },
      {
        id: 'cc_classic_renderer',
        label: 'Keep the classic terminal UI',
        summary: 'Keeps sessions in the terminal’s own scrollback instead of the fullscreen view.',
        hint: 'Sets tui: "default". New Claude Code installs can switch themselves to the fullscreen renderer, which draws on the alternate screen: nothing it prints reaches the terminal\'s scrollback, so in maiTerm you can\'t scroll back through a session, search it or keep it across a restart, and you can only select what\'s on screen. Run /tui fullscreen inside Claude Code to opt back in, and this switch reads as off. On by default: maiTerm applies it once, unless you already chose fullscreen. Switch it off and it stays off.',
      },
      {
        id: 'cc_reject_env_api_key',
        label: 'Never offer my shell\'s API key',
        summary: 'Answers No when Claude Code asks to bill the ANTHROPIC_API_KEY your shell exports.',
        hint: 'If your shell exports ANTHROPIC_API_KEY, Claude Code asks whether to use it, most often when your login has expired, and saying yes bills the key instead of your account. This answers No for you: it adds the key\'s last 20 characters to customApiKeyResponses.rejected in ~/.claude.json and in each maiTerm account, the record Claude Code keeps of that answer. Claude then uses your login, or asks you to /login. The variable itself is left alone, so code you run still sees it. A key you already said yes to is left as it is. Checked again at every launch, so a new key is caught too. Switching this off takes your current key back out of those lists, so Claude asks about it again. On by default — maiTerm applies it once; switch it off and it stays off.',
      },
      {
        id: 'cc_allow_memory_writes',
        label: 'Stop asking to write memory',
        summary: 'Claude’s writes to its own memory notes are approved without asking you.',
        hint: 'Adds a PermissionRequest hook (~/.maiterm/claude-hooks/approve-memory-writes) that approves writes to Markdown files in Claude Code\'s own memory directory. Claude Code means to allow these itself, but misses them wherever its config directory runs through a symlink — every maiTerm account does — so each memory asks, and auto mode refuses. Checks where the path really leads; anything else still prompts. A shell command that names the memory folder (cat > memory/x.md, a delete or move too) is refused on the spot with a note to use Write or Edit, or to ask you to run a delete, instead of waiting for you. So is sed on a saved tool output, which Claude Code can mistake for an edit: the agent is told to read the file another way. On by default — maiTerm applies it once; switch it off and it stays off.',
      },
      {
        id: 'cc_include_co_authored_by',
        label: 'No Co-Authored-By in commits',
        summary: 'Claude Code doesn’t write the trailer in the first place.',
        hint: 'Sets includeCoAuthoredBy: false, so Claude Code never writes the trailer in the first place. Anthropic controls this switch, so pair it with the commit-msg hook below.',
      },
      {
        id: 'cc_commit_msg_hook',
        label: 'Strip agent credit at commit time',
        summary: 'Deletes agent credit lines from your commit messages, through your global git hooks.',
        hint: 'Installs a commit-msg hook that deletes "Co-Authored-By: Claude" and "Generated with Claude Code" lines from your commit messages — the backstop for when the setting above stops being honoured. Points your global core.hooksPath at ~/.maiterm/githooks and chains each repo\'s own hooks through it, so they keep running. Does not reach repos that set their own core.hooksPath — husky, lefthook and simple-git-hooks all do.',
      },
    ],
  },
  {
    id: 'antigravity',
    label: 'Antigravity (agy)',
    blurb: 'Writes to ~/.gemini/antigravity-cli/settings.json. Antigravity picks the settings up on its next session. These also travel to SSH hosts you bridge to — applied on connect, and removed again on the next connect after you switch a rule off. Antigravity\'s Deny > Ask > Allow precedence still lets you deny or ask on specific tools via /permissions.',
    rules: [
      {
        id: 'agy_allow_all_mcp',
        label: 'Auto-allow all MCP tools',
        summary: 'Antigravity stops asking before it uses an MCP tool.',
        hint: 'Adds "mcp(*)" to permissions.allow so Antigravity stops prompting for permission on every MCP server and tool you configured. Switching it off removes only "mcp(*)" — maiTerm\'s own mcp(maiterm/*) rule and any server-specific rules you added stay intact. Explicit ask or deny rules still take precedence.',
      },
      {
        id: 'agy_allow_all_commands',
        label: 'Auto-allow all terminal commands',
        summary: 'Antigravity runs shell commands without asking first.',
        hint: 'Adds "command(*)" to permissions.allow so Antigravity runs shell commands without pausing at "Run this command?" prompts (including non-sandboxed or remote-mutating CLIs). Explicit ask or deny rules (e.g. command(rm -rf)) still take precedence.',
      },
    ],
  },
];
