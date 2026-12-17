#!/usr/bin/env bash
# The whole test run, as CI does it:
#
#   bash scripts/test.sh
#
# cargo test runs the test programs one after another, and most of them wait
# on timers, so most cores sit idle. This builds them with cargo test, then
# runs them all at once, with the doc tests beside them. A program that passes
# gets one line; the output of those that fail comes last.
#
# For one crate or one test, use cargo test -p <crate> [name].
set -euo pipefail

if (($# > 0)); then
    echo "test: takes no arguments; for one crate, use cargo test -p <crate>" >&2
    exit 2
fi
cd "$(dirname "$0")/.."

run=(cargo test --workspace --all-features --locked)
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

# Fields of cargo's JSON messages, one message per line, as in mac-build.sh.
re_executable='"executable":"([^"]*)"'
re_manifest='"manifest_path":"([^"]*)"'
re_test='"profile":[{][^}]*"test":true'

"${run[@]}" --no-run --message-format=json-render-diagnostics >"$logs/build.json"

# Starts a command in a folder, with its output in a log of its own.
start() {
    local name="$1" dir="$2"
    shift 2
    (cd "$dir" && exec "$@") </dev/null >"$logs/${#pids[@]}" 2>&1 &
    pids+=("$!")
    names+=("$name")
}

while IFS= read -r line; do
    [[ $line =~ $re_test ]] || continue
    [[ $line =~ $re_executable ]] || continue
    # Windows' paths come with their backslashes doubled.
    exe="${BASH_REMATCH[1]//\\\\//}"
    [[ $line =~ $re_manifest ]] || continue
    manifest="${BASH_REMATCH[1]//\\\\//}"
    # cargo test runs each program in its package's folder.
    name="${exe##*/}"
    start "${name%-*}" "${manifest%/*}" "$exe"
done <"$logs/build.json"
programs=${#pids[@]}
if ((programs == 0)); then
    echo "test: found no test programs in cargo's messages" >&2
    exit 1
fi
start "doc tests" . "${run[@]}" --doc

failed=()
for i in "${!pids[@]}"; do
    if wait "${pids[$i]}"; then
        # The doc tests have a result for each crate, mostly the same one.
        echo "${names[$i]}: $(grep '^test result: ' "$logs/$i" | sort -u)"
    else
        failed+=("$i")
    fi
done
pids=()

if ((${#failed[@]} > 0)); then
    for i in "${failed[@]}"; do
        printf '\n%s failed:\n' "${names[$i]}"
        cat "$logs/$i"
    done
    exit 1
fi
echo "test: all $programs test programs and the doc tests passed in $SECONDS s"
