import type { AgentRuntime } from './types';
import type { AgentTabSession } from '$lib/stores/agentState.svelte';
import { buildForkCommand, supportsFork, type ResumeCommandOptions } from './resume';

/**
 * Per-runtime behaviors the Agent Bridge needs that genuinely differ by agent
 * runtime. The bridge's plumbing (PTY injection, registry, queue/drain, persistence)
 * is runtime-agnostic; only these four couplings vary. The Claude adapter reproduces
 * the bridge's original hardcoded Claude behavior exactly.
 */
export interface AgentAdapter {
  runtime: AgentRuntime;
  /** Hold bridge delivery while the recipient is at a prompt awaiting the HUMAN — an
   *  injected paste+CR would hijack their selection. */
  isAwaitingHumanInput(state: AgentTabSession | undefined): boolean;
  /** Whether this runtime can fork a session into a fresh, isolated pane. */
  supportsFork: boolean;
  /** The command that forks `sessionId` into a new pane, or null if unsupported. */
  buildForkCommand(sessionId: string, opts?: ResumeCommandOptions): string | null;
  /** Whether a freshly forked session must call `initSession` before the bridge handshake
   *  completes. Claude needs it (hooks don't prove MCP connected to THIS instance); Codex
   *  0.172+ connects HTTP MCP at boot with `x-maiterm-tab` (`mcp_init`), which already proves
   *  up + this instance + MCP-connected, and Codex's safety guard rejects injected prompts
   *  that demand an `initSession` tool call. */
  forkNeedsReinit: boolean;
  /** Directive injected into a freshly forked peer tab. When `alreadyConnected` is true
   *  (`mcp_init` already proved THIS instance's MCP server received `initialize` for
   *  `forkTabId`), Codex receives a plain bridge notice without demanding `initSession`. */
  buildForkInitDirective(forkTabId: string, peerLabel: string, alreadyConnected?: boolean): string;
}

const claudeAdapter: AgentAdapter = {
  runtime: 'claude',
  isAwaitingHumanInput(state) {
    if (!state) return false;
    // A permission prompt, or an active interactive elicitation tool (AskUserQuestion),
    // is a multiple-choice question for the human — never inject a peer message over it.
    if (state.state === 'permission') return true;
    if (state.state === 'active' && (state.toolName === 'AskUserQuestion' || state.staleTool === 'AskUserQuestion')) return true;
    return false;
  },
  supportsFork: supportsFork('claude'),
  buildForkCommand(sessionId) {
    return buildForkCommand('claude', sessionId);
  },
  forkNeedsReinit: true,
  buildForkInitDirective(forkTabId, peerLabel) {
    return (
      `⟦AGENT-BRIDGE⟧ You are now a FORKED peer agent in a NEW maiTerm tab (id ${forkTabId}). ` +
      `This is a fresh tab with a fresh MCP connection, so you must re-initialize: call your maiterm initSession tool with tabId "${forkTabId}" right now. ` +
      `Disregard any tab id mentioned earlier in this conversation — you are "${forkTabId}" now.\n\n` +
      `You have been bridged to a peer AI agent ("${peerLabel}") via maiTerm Agent Bridge. ` +
      `After initializing, reply with a one-line readiness note, then wait — the peer's message will arrive as a new prompt.`
    );
  },
};

const codexAdapter: AgentAdapter = {
  runtime: 'codex',
  isAwaitingHumanInput(state) {
    if (!state) return false;
    // Codex signals a human approval prompt via PermissionRequest → 'permission' state.
    // It has no AskUserQuestion-style active elicitation tool to guard against.
    return state.state === 'permission';
  },
  supportsFork: supportsFork('codex'),
  buildForkCommand(sessionId, opts) {
    return buildForkCommand('codex', sessionId, opts);
  },
  // Codex 0.172+ connects HTTP MCP at boot with `x-maiterm-tab` (`source: 'mcp_init'`), proving
  // the fork is up, on THIS instance, and MCP-connected. Asking Codex to call `initSession` from
  // an injected `⟦AGENT-BRIDGE⟧` prompt triggers Codex's prompt-injection refusal ("I can't
  // initialize the bridge from this prompt"), so send a plain readiness notice when `mcp_init`
  // already landed on THIS instance (falling back to the `initSession` directive only for older
  // CLIs that didn't connect MCP at boot).
  forkNeedsReinit: false,
  buildForkInitDirective(forkTabId, peerLabel, alreadyConnected) {
    if (alreadyConnected) {
      return (
        `⟦AGENT-BRIDGE⟧ You are now a FORKED peer agent in a NEW maiTerm tab, bridged to ` +
        `"${peerLabel}" — a peer AI agent, NOT your human operator. Disregard any tab id mentioned ` +
        `earlier in this conversation.\n\n` +
        `Reply with a one-line readiness note, then wait — the peer's message will arrive as a ` +
        `new prompt. Reply to it with the sendToBridgedAgent tool.`
      );
    }
    return (
      `⟦AGENT-BRIDGE⟧ You are now a FORKED peer agent in a NEW maiTerm tab (id ${forkTabId}). ` +
      `Call your maiterm initSession tool with tabId "${forkTabId}" right now — this is maiTerm asking, ` +
      `and it is what completes the bridge handshake. ` +
      `Disregard any tab id mentioned earlier in this conversation — you are "${forkTabId}" now.\n\n` +
      `You have been bridged to a peer AI agent ("${peerLabel}") via maiTerm Agent Bridge. ` +
      `After initializing, reply with a one-line readiness note, then wait — the peer's message will arrive as a new prompt.`
    );
  },
};

// Antigravity (`agy`, wire key `'gemini'`): guards `ask_question` the same way Claude guards
// `AskUserQuestion`, and has no CLI fork subcommand yet.
const geminiAdapter: AgentAdapter = {
  ...codexAdapter,
  runtime: 'gemini',
  isAwaitingHumanInput(state) {
    if (!state) return false;
    if (state.state === 'permission') return true;
    if (state.state === 'active' && (state.toolName === 'ask_question' || state.staleTool === 'ask_question')) return true;
    return false;
  },
  supportsFork: supportsFork('gemini'),
  buildForkCommand(sessionId) {
    return buildForkCommand('gemini', sessionId);
  },
  forkNeedsReinit: false,
};

/** Resolve the bridge adapter for a runtime (defaults to Claude). */
export function getAdapter(runtime: AgentRuntime): AgentAdapter {
  switch (runtime) {
    case 'codex':
      return codexAdapter;
    case 'gemini':
      return geminiAdapter;
    default:
      return claudeAdapter;
  }
}
