#!/usr/bin/env bash
set -euo pipefail

# Portable zero-fork ANSI tput wrapper around unmodified pipes.sh:
# 1. Eliminates 60-90/sec tput fork+exec overhead via pure ANSI escapes.
# 2. Throttles to ~2 FPS while SHOWCASE_POWERSAVE_FLAG exists.
# 3. Exits immediately on PTY write error (EIO) so abrupt window closure never leaves an orphan.
# 4. Falls back gracefully if TERM/terminfo is incomplete for `tput cols`/`tput lines`.

resolve_pipes_bin() {
    if [[ -n "${SHOWCASE_PIPES_BIN:-}" && -x "${SHOWCASE_PIPES_BIN}" ]]; then
        printf '%s\n' "${SHOWCASE_PIPES_BIN}"
        return 0
    fi
    local candidate
    for candidate in \
        pipes.sh \
        pipes \
        "${HOME:-}/.local/bin/pipes.sh" \
        "${HOME:-}/.local/bin/pipes" \
        /usr/games/pipes \
        /usr/bin/pipes.sh \
        /usr/local/bin/pipes.sh; do
        [[ -z "${candidate}" ]] && continue
        if [[ "${candidate}" == /* ]]; then
            if [[ -f "${candidate}" && -x "${candidate}" ]]; then
                printf '%s\n' "${candidate}"
                return 0
            fi
        elif command -v "${candidate}" >/dev/null 2>&1; then
            command -v "${candidate}"
            return 0
        fi
    done
    return 1
}

PIPES_BIN="$(resolve_pipes_bin)" || {
    echo "Error: pipes.sh executable not found in PATH, ~/.local/bin, or /usr/games/pipes" >&2
    exit 127
}

export SHOWCASE_POWERSAVE_FLAG="${SHOWCASE_POWERSAVE_FLAG:-${XDG_RUNTIME_DIR:-/tmp}/material-showcase/default/powersave}"

tput() {
    case "${1:-}" in
        cup)
            if [[ -f "${SHOWCASE_POWERSAVE_FLAG}" ]]; then
                sleep 0.15
            fi
            printf '\033[%d;%dH' "$(( $2 + 1 ))" "$(( $3 + 1 ))" 2>/dev/null || exit 0
            ;;
        cols)
            local c=""
            c="$(command tput cols 2>/dev/null || true)"
            if [[ -z "${c}" || "${c}" -le 0 ]] 2>/dev/null; then
                c="$(stty size </dev/tty 2>/dev/null | awk '{print $2}' || true)"
            fi
            if [[ -z "${c}" || "${c}" -le 0 ]] 2>/dev/null; then
                c="${COLUMNS:-80}"
            fi
            printf '%s\n' "${c}"
            ;;
        lines)
            local l=""
            l="$(command tput lines 2>/dev/null || true)"
            if [[ -z "${l}" || "${l}" -le 0 ]] 2>/dev/null; then
                l="$(stty size </dev/tty 2>/dev/null | awk '{print $1}' || true)"
            fi
            if [[ -z "${l}" || "${l}" -le 0 ]] 2>/dev/null; then
                l="${LINES:-24}"
            fi
            printf '%s\n' "${l}"
            ;;
        smcup)  printf '\033[?1049h' 2>/dev/null || exit 0 ;;
        rmcup)  printf '\033[?1049l' 2>/dev/null || true ;;
        civis)  printf '\033[?25l' 2>/dev/null || exit 0 ;;
        cnorm)  printf '\033[?25h' 2>/dev/null || true ;;
        clear)  printf '\033[H\033[2J' 2>/dev/null || exit 0 ;;
        reset)  printf '\033[H\033[2J' 2>/dev/null || true ;;
        *)      command tput "$@" ;;
    esac
}
export -f tput

exec bash "${PIPES_BIN}" "$@"
