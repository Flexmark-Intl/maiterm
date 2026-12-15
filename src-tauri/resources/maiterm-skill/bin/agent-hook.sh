#!/usr/bin/env bash
# maiTerm Codex hook shim.
#
# Codex hooks are COMMAND hooks (no native HTTP hook type), so each lifecycle event
# runs this script, which forwards the event to the local maiTerm MCP server's /hooks
# endpoint — the same endpoint Claude Code posts to over HTTP. Codex passes the hook
# event as JSON on stdin.
#
# Environment supplied by the local PTY or SSH bridge:
#   $MAITERM_PORT  the maiTerm MCP server port (live, per-process)
#   $MAITERM_AUTH  the MCP auth token (live, per-process)
#   $MAITERM_TAB_ID  the maiTerm tab this Codex session runs in
#
# NOTHING SECRET OR PER-LAUNCH IS ON THE COMMAND LINE, and that is the point. Codex records
# hook trust against the exact command string, so the token that used to be baked here made a
# NEW, untrusted definition on every maiTerm launch: the JSON merge kept succeeding while the
# hooks silently stopped running until the user re-reviewed them in /hooks (review C1). The
# command is now identical for every instance and every restart — which also means dev and
# prod share one definition. SSH setup fills in the current tunnel port and an
# instance fingerprint below, outside the command that Codex asks users to trust.
#
# The ?runtime=codex tag tells maiTerm's /hooks handler to normalize Codex's event
# names/payload; ?tab_id routes the event to the right frontend tab. Output is a bare
# `{}` (a valid no-op decision) so Stop/PreToolUse/PermissionRequest hooks — which
# expect JSON on stdout — get a well-formed "no decision" and never block the turn.
#
# SessionStart is the ONE event whose reply is used. It asks for `prime=1&format=codex`
# and prints the answer, which is maiTerm's standing instructions (tasks + Overlord) for
# this tab, already wrapped in Codex's SessionStart output shape. The server does that
# wrapping so nothing here has to JSON-escape a multi-line string in bash. This is how the
# instructions reach an agent that never calls initSession — including a resumed one,
# which takes no turn until its human types.

# Always drain the event. Even a desktop-installed copy without a port stamp
# must honor the launcher's decision before consulting any saved credentials.
payload="$(cat)"
if [ "${MAITERM_CODEX_ROUTE:-}" = unavailable ]; then
  printf '{}'
  exit 0
fi

bridge_port=''
bridge_digest=''
bridge_node='__MAITERM_NODE__'
fallback=0
# tmux / sudo / su don't inherit the maiTerm env vars. Fall back to the ~/.aiterm file
# the bridge wrote (export MAITERM_TAB_ID / MAITERM_PORT / MAITERM_AUTH) so hooks still
# route and authenticate correctly. Setup suppresses this file when this maiTerm sees
# multiple bridged tabs. A different instance can also have written this file.
if [ -z "${MAITERM_TAB_ID:-}" ] || [ -z "${MAITERM_PORT:-}" ] || [ -z "${MAITERM_AUTH:-}" ]; then
  fallback=1
  [ -f "$HOME/.aiterm" ] && . "$HOME/.aiterm" 2>/dev/null || true
fi

port="${MAITERM_PORT:-}"
token="${MAITERM_AUTH:-}"
tab="${MAITERM_TAB_ID:-}"

# A verified launch has already selected the live forward. The last setup
# on this node may belong to a different route with the same owner.
if [ -n "$bridge_port" ]; then
  case "${MAITERM_CODEX_ROUTE:-}" in
    "$port")
      # A later installation on a moved tunnel must still be able to
      # correct the port of a running agent through the checks below.
      if [ "$fallback" = 0 ] && [ "${MAITERM_CODEX_INSTALLED_PORT:-}" = "$bridge_port" ]; then
        bridge_port=''
      fi ;;
  esac
fi

# A tunnel-only reconnect cannot update an open shell. Use the new port for
# that instance, but keep another live instance's complete environment intact.
# Never move a saved tab identity to another port. A different tab from
# the same instance shares the token and may have left that file behind.
if [ -n "$bridge_port" ] && { [ "$fallback" = 1 ] || [ "$port" != "$bridge_port" ]; }; then
  if [ "$fallback" = 1 ] && [ "$port" != "$bridge_port" ]; then
    printf '{}'
    exit 0
  fi
  digest="$(printf %s "$token" | python3 -I -c '# __MAITERM_NODE_CHECK__
print(node, hashlib.sha256(sys.stdin.buffer.read()).hexdigest())' 2>/dev/null)" || digest=""
  if [ "$digest" = "$bridge_node $bridge_digest" ] && [ -n "$bridge_node" ]; then
    port="$bridge_port"
  elif [ "$fallback" = 1 ] || [ -z "$digest" ]; then
    printf '{}'
    exit 0
  fi
fi

# Only SessionStart asks for a reply. Matched on the raw payload rather than parsed: this
# runs on every hook of every turn, and jq/python are not guaranteed to exist on a remote.
# Both spacings are matched because the separator is a serializer detail, not a contract.
case "$payload" in
  *'"hook_event_name":"SessionStart"'* | *'"hook_event_name": "SessionStart"'*) want_reply=1 ;;
  *) want_reply=0 ;;
esac

reply=""
# No token means every request would 401. Skip the call rather than making a pointless
# one, and still answer with a valid decision below.
if [ -n "$port" ] && [ -n "$token" ]; then
  if [ "$want_reply" = 1 ]; then
    # -m 3 leaves headroom inside the 5s timeout SessionStart is registered with.
    reply="$(curl -fsS -m 3 \
      -H "Authorization: Bearer ${token}" \
      -H "Content-Type: application/json" \
      --data-binary "$payload" \
      "http://127.0.0.1:${port}/hooks?runtime=codex&tab_id=${tab}&prime=1&format=codex" \
      2>/dev/null)" || reply=""
  else
    curl -fsS -m 2 \
      -H "Authorization: Bearer ${token}" \
      -H "Content-Type: application/json" \
      --data-binary "$payload" \
      "http://127.0.0.1:${port}/hooks?runtime=codex&tab_id=${tab}" \
      >/dev/null 2>&1 || true
  fi
fi

# Print the server's document when we got one, otherwise a valid empty decision: don't
# continue (Stop), don't block (Pre*). maiTerm only observes Codex; it never drives
# continuation via the hook return. An unreachable server, an unknown tab or a timeout all
# land here, so a broken maiTerm degrades to "no priming", never to a malformed hook reply.
case "$reply" in
  '{'*) printf '%s' "$reply" ;;
  *) printf '%s' '{}' ;;
esac
exit 0
