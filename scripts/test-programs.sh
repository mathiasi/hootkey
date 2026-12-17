# shellcheck shell=bash
# Runs test programs all at once, each with its output in a log of its own.
# scripts/test.sh and scripts/mac-test.sh source this, with set -euo pipefail:
#
#   start NAME DIR CMD...   starts CMD in DIR
#   report                  waits for them all. A program that passes gets one
#                           line; the output of those that fail comes last,
#                           and report then returns 1
#
# $logs is a temporary folder the scripts may also use.

# By default a program runs as many tests at once as there are cores, though
# most tests sleep: on CI's 4 cores, the engine's took 10 s, and 3 with this.
export RUST_TEST_THREADS="${RUST_TEST_THREADS:-32}"
logs="$(mktemp -d)"
pids=()
names=()

# On Ctrl+C, the programs still running would go on without this.
finish() {
    local pid
    for pid in ${pids[@]+"${pids[@]}"}; do
        kill "$pid" 2>/dev/null || true
    done
    rm -rf "${logs:?}"
}
trap finish EXIT
trap 'exit 130' INT TERM

start() {
    local name="$1" dir="$2"
    shift 2
    (cd "$dir" && exec "$@") </dev/null >"$logs/${#pids[@]}" 2>&1 &
    pids+=("$!")
    names+=("$name")
}

report() {
    local i failed=()
    for i in "${!pids[@]}"; do
        if wait "${pids[$i]}"; then
            # The doc tests have a result for each crate, mostly the same one.
            echo "${names[$i]}: $(grep '^test result: ' "$logs/$i" | sort -u)"
        else
            failed+=("$i")
        fi
    done
    pids=()
    ((${#failed[@]} > 0)) || return 0
    for i in "${failed[@]}"; do
        printf '\n%s failed:\n' "${names[$i]}"
        cat "$logs/$i"
    done
    return 1
}
