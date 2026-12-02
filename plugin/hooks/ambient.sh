#!/bin/bash
# SessionStart hook: make cargo record every test run through `retrace test`.
#
# It appends one export to $CLAUDE_ENV_FILE and prints one line for the session's context, only when:
# this is arm64 macOS, CLAUDE_ENV_FILE is set, no cargo runner is already chosen, RETRACE_AMBIENT is not 0
# (or the default below is 0 and RETRACE_AMBIENT is 1), and `retrace test --check` succeeds. Otherwise it prints nothing, because
# Claude Code shows a SessionStart hook's output to the model. It always exits 0.

# 1 records unless RETRACE_AMBIENT=0; 0 records only when RETRACE_AMBIENT=1.
DEFAULT_ON=1

main() {
    [ "$(uname -sm 2>/dev/null)" = "Darwin arm64" ] || return 0
    [ -n "${CLAUDE_ENV_FILE:-}" ] || return 0
    [ -z "${CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER:-}" ] || return 0
    case "${RETRACE_AMBIENT:-}" in
        0) return 0 ;;
        1) ;;
        *) [ "$DEFAULT_ON" = 1 ] || return 0 ;;
    esac
    command -v retrace >/dev/null 2>&1 || return 0
    retrace test --check >/dev/null 2>&1 || return 0
    { printf '%s\n' 'export CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER="retrace test"'; } 2>/dev/null >>"$CLAUDE_ENV_FILE" || return 0
    printf '%s\n' 'retrace is recording cargo test runs: a failing test prints retrace: lines naming the line that wrote the bad value; RETRACE_AMBIENT=0 turns it off.'
}

main
exit 0
