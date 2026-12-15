# Embedded at the interactive launch point of launch.sh on SSH hosts only.
if [ "${MAITERM_CODEX_VERIFY:-}" = 1 ]; then
    # Codex's TUI honors -C but mcp get reads its process directory.
    # Collect lookup options after a copy of the original arguments. A
    # profile or directory on resume/fork supersedes the global one.
    launch_ssh_codex() {
        original=$#
        directory=
        profile=
        pending=
        for arg do
            case "$pending" in
                profile) profile=$arg; pending=; continue ;;
                directory) directory=$arg; pending=; continue ;;
                config) set -- "$@" -c "$arg"; pending=; continue ;;
                skip) pending=; continue ;;
            esac
            case "$arg" in
                --) break ;;
                -p|--profile) pending=profile ;;
                -C|--cd) pending=directory ;;
                -c|--config) pending=config ;;
                --profile=*|-p=*) profile=${arg#*=} ;;
                --cd=*|-C=*) directory=${arg#*=} ;;
                -p*) profile=${arg#-p} ;;
                -C*) directory=${arg#-C} ;;
                --config=*|-c*) set -- "$@" "$arg" ;;
                --enable|--disable|-i|--image|-m|--model|--local-provider|-s|--sandbox|--add-dir|-a|--ask-for-approval|--remote-auth-token-env)
                    pending=skip ;;
            esac
        done
        if [ -n "$profile" ]; then set -- "$@" -p "$profile"; fi

        # PATH may have changed since setup (pyenv, sudo, a login shell).
        if __MAITERM_PYTHON_CHECK__; then
            exec python3 -I -c '__MAITERM_ROUTE__' __MAITERM_PORT__ "$directory" "$original" "$@"
        fi

        # No verifier. Keep both reserved HTTP endpoints offline. Only
        # confirmed absence needs a dummy transport, never a stdio command.
        shift "$original"
        export MAITERM_CODEX_ROUTE=unavailable
        printf '%s\n' 'maiTerm needs Python 3.6 or later for SSH. Starting Codex without the bridge.' >&2
        lookup_codex() (
            if [ -n "$directory" ]; then CDPATH= cd -P -- "$directory" >/dev/null || exit 1; fi
            if command -v timeout >/dev/null 2>&1; then
                timeout 2 codex "$@" </dev/null
            else
                command codex "$@" </dev/null
            fi
        )
        offline_options=
        for name in maiterm maiterm-dev; do
            key=mcp_servers.$name
            if ! info=$(lookup_codex "$@" mcp get "$name" 2>&1); then
                case "$info" in
                    *"Error: No MCP server named '$name' found.") ;;
                    *) info=$(lookup_codex "$@" -c "$key.enabled=false" features list 2>&1 >/dev/null) ;;
                esac
            fi
            case "$info" in
                "$name
  enabled: true
  transport: stdio
"*) continue ;;
                *"Error: No MCP server named '$name' found."|*"invalid transport"*"in \`$key\`"*)
                    offline_options="$offline_options $key.url=http://127.0.0.1:1/mcp" ;;
            esac
            offline_options="$offline_options $key.enabled=false"
        done
    }
    launch_ssh_codex "$@"

    # Only the fixed dotted options above are split. Preserve the original
    # arguments verbatim and insert our options before a literal prompt.
    for arg do
        shift
        if [ "$arg" = -- ]; then
            for option in $offline_options; do set -- "$@" -c "$option"; done
            offline_options=
        fi
        set -- "$@" "$arg"
    done
    for option in $offline_options; do set -- "$@" -c "$option"; done
fi
