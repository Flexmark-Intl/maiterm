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

        # Only the configuration probes change directory. Anchor their
        # entire executable search (including timeout and env shebangs)
        # before entering a potentially untrusted project.
        lookup_path=$PATH
        lookup_home=${CODEX_HOME:-}
        if [ -n "$directory" ]; then
            # The TUI resolves a relative CODEX_HOME before honoring -C.
            # Preserve trailing newlines in the physical directory name.
            base=
            case "$lookup_home" in
                ''|/*) ;;
                *)
                    base=$(pwd -P && printf .) || exit 1
                    base=${base%??}
                    lookup_home=$base/$lookup_home ;;
            esac
            rest=$PATH:
            lookup_path=
            while [ -n "$rest" ]; do
                part=${rest%%:*}
                rest=${rest#*:}
                case "$part" in
                    /*) ;;
                    *)
                        # An empty component also means the launch directory.
                        if [ -z "$base" ]; then
                            base=$(pwd -P && printf .) || exit 1
                            base=${base%??}
                        fi
                        case "$base" in
                            *:*) echo 'maiTerm cannot anchor a relative PATH in a directory containing a colon.' >&2; exit 1 ;;
                        esac
                        part=$base/$part ;;
                esac
                lookup_path=${lookup_path:+$lookup_path:}$part
            done
        fi

        # PATH may have changed since setup (pyenv, sudo, a login shell).
        if __MAITERM_PYTHON_CHECK__; then
            exec python3 -I -c '__MAITERM_ROUTE__' __MAITERM_PORT__ "$directory" "$lookup_path" "$lookup_home" "$original" "$@"
        fi

        # No verifier. Keep both reserved HTTP endpoints offline. Only
        # confirmed absence needs a dummy transport, never a stdio command.
        shift "$original"
        export MAITERM_CODEX_ROUTE=unavailable
        printf '%s\n' 'maiTerm needs Python 3.6 or later for SSH. Starting Codex without the bridge.' >&2
        lookup_codex() (
            export PATH="$lookup_path"
            if [ -n "$lookup_home" ]; then export CODEX_HOME="$lookup_home"; fi
            if [ -n "$directory" ]; then CDPATH= cd -P -- "$directory" >/dev/null || exit 1; fi
            if command -v timeout >/dev/null 2>&1; then
                timeout 2 codex "$@" </dev/null
            else
                command codex "$@" </dev/null
            fi
        )
        # Keep stdout private to this subshell. Descriptor 3 returns only
        # diagnostics to the caller, so warnings cannot change the JSON tag.
        offline_entry() {
            unset json
            json=$(lookup_codex "$@" mcp get "$name" --json 2>&3) || return 2
            case "$json" in
                *'"transport": {
    "type": "stdio",'*|*'"transport":{"type":"stdio",'*) return 0 ;;
                *) return 1 ;;
            esac
        }
        offline_options=
        unset info
        for name in maiterm maiterm-dev; do
            key=mcp_servers.$name
            if info=$(offline_entry "$@" 3>&1); then
                continue
            elif [ "$?" = 2 ]; then
                # A definitive missing-name error survives even if another
                # lookup would time out. Only validate ambiguous failures.
                case "$info" in
                    *"Error: No MCP server named '$name' found.") ;;
                    *) info=$(lookup_codex "$@" -c "$key.enabled=false" mcp get maiterm-validation --json 2>&1 >/dev/null) ;;
                esac
                case "$info" in
                    *"Error: No MCP server named '$name' found."|*"invalid transport"*"in \`$key\`"*)
                        offline_options="$offline_options $key.url=http://127.0.0.1:1/mcp" ;;
                esac
            fi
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
