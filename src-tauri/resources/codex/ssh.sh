# Embedded at the interactive launch point of launch.sh on SSH hosts only.
if [ "${MAITERM_CODEX_VERIFY:-}" = 1 ]; then
    # PATH may have changed since setup (pyenv, sudo, a login shell).
    if __MAITERM_PYTHON_CHECK__; then
        exec python3 -I -c '__MAITERM_ROUTE__' __MAITERM_PORT__ "$@"
    fi

    # No verifier. Keep Codex, resume and fork usable without trusting either
    # saved HTTP endpoint. A disabled entry still needs a valid transport.
    export MAITERM_CODEX_ROUTE=unavailable
    printf '%s\n' 'maiTerm needs Python 3.6 or later for SSH. Starting Codex without the bridge.' >&2
    # Rotate the literal prompt to the front, then move it back behind
    # our overrides. Keep user arguments intact, including spaces and --.
    tail_count=$#
    for arg do
        [ "$arg" = -- ] && break
        shift
        set -- "$@" "$arg"
        tail_count=$((tail_count - 1))
    done
    for name in maiterm maiterm-dev; do
        # A user-defined stdio command cannot be merged with a URL. Ask for
        # the display form (headers redacted), including disabled commands.
        key=mcp_servers.$name
        if command -v timeout >/dev/null 2>&1; then
            info=$(timeout 2 codex -c "$key.enabled=true" mcp get "$name" 2>/dev/null) || info=
        else
            info=$(command codex -c "$key.enabled=true" mcp get "$name" 2>/dev/null) || info=
        fi
        case "$info" in
            "$name
  enabled: true
  transport: stdio
"*) continue ;;
        esac
        set -- "$@" -c "$key"'={enabled=false,url="http://127.0.0.1:1/mcp"}'
    done
    while [ "$tail_count" -gt 0 ]; do
        set -- "$@" "$1"
        shift
        tail_count=$((tail_count - 1))
    done
fi
