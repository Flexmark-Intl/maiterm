#!/bin/sh
# Called by the interactive shell's codex alias. Resolve the real CLI on its
# current PATH (nvm, Homebrew, etc.). Never interpret the user's arguments as shell.
if [ -z "${MAITERM_TAB_ID:-}" ]; then exec codex "$@"; fi

no_daemon=0
interactive_launch() {
    while [ "$#" -gt 0 ]; do
        case "$1" in
            --no-daemon) no_daemon=1 ;;
            --remote|--remote=*|--help|-h|--version|-V) return 1 ;;
            --) return 0 ;; # everything after this is a literal prompt
            -c|--config|--enable|--disable|-i|--image|-m|--model|--local-provider|-p|--profile|-s|--sandbox|-C|--cd|--add-dir|-a|--ask-for-approval|--remote-auth-token-env)
                shift
                [ "$#" -gt 0 ] || return 1 ;;
            -*) ;;
            agents|exec|e|review|login|logout|mcp|plugin|app-server|remote-control|app|completion|update|doctor|sandbox|debug|apply|a|queue|archive|delete|migrate-rollouts|migrate-nfs-db|unarchive|cloud|cloud-tasks|exec-server|features|help|git-credential|tcp-tunnel|execpolicy|responses-api-proxy)
                return 1 ;;
            *) # prompt, resume or fork. Global flags can also follow the verb.
                for arg do
                    case "$arg" in
                        --) break ;;
                        --no-daemon) no_daemon=1 ;;
                        --remote|--remote=*|--help|-h|--version|-V) return 1 ;;
                    esac
                done
                return 0 ;;
        esac
        shift
    done
    return 0
}

interactive_launch "$@" || exec codex "$@"

# Only SSH setup fills these in. Match the hook's owner and node checks
# before correcting a shell that survived a change of reverse forward.
bridge_port=''
bridge_digest=''
bridge_node='__MAITERM_NODE__'
if [ -n "$bridge_port" ] && [ -n "${MAITERM_AUTH:-}" ]; then
    port="${MAITERM_PORT:-}"
    case "$port" in
        ''|*[!0-9]*|0*|??????*) port='' ;;
        *) [ "$port" -le 65535 ] || port='' ;;
    esac
    if [ -n "$port" ] && [ "$port" != "$bridge_port" ] && [ -n "$bridge_node" ]; then
        digest="$(printf %s "$MAITERM_AUTH" | python3 -I -c '# __MAITERM_NODE_CHECK__
print(node, hashlib.sha256(sys.stdin.buffer.read()).hexdigest())' 2>/dev/null)" || digest=""
        if [ "$digest" = "$bridge_node $bridge_digest" ]; then
            port="$bridge_port"
            export MAITERM_PORT="$port"
        fi
    fi
    if [ -n "$port" ]; then
        # Codex does not expand env vars in URLs. Override the shared config
        # for this process only. env_http_headers takes precedence over the
        # old literal header and keeps the token out of argv. Even a disabled
        # entry needs a valid transport when absent from config.toml.
        case "${MAITERM_CODEX_SERVER:-}" in
            maiterm-dev) server=maiterm-dev; other=maiterm ;;
            *) server=maiterm; other=maiterm-dev ;;
        esac
        set -- -c "mcp_servers.$server={url=\"http://127.0.0.1:$port/mcp\",env_http_headers={x-maiterm-authorization=\"MAITERM_AUTH\",x-maiterm-tab=\"MAITERM_TAB_ID\"}}" \
            -c "mcp_servers.$other={enabled=false,url=\"http://127.0.0.1:1/mcp\"}" "$@"
    fi
fi

# Probe this executable at launch. A package upgrade or PATH change between
# commands must take effect even in an already-open tab.
if [ "$no_daemon" = 0 ] && command codex --help 2>/dev/null | grep -Eq '^[[:space:]]+--no-daemon([[:space:]]|$)'; then
    set -- --no-daemon "$@"
fi
exec codex "$@"
