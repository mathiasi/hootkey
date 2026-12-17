#!/usr/bin/env bash
# Builds the workspace's tests for macOS in the devcontainer and runs them on
# this Mac, each in its package's folder, as cargo test does. They run all at
# once, as in scripts/test.sh: a program that passes gets one line, and the
# output of those that fail comes last. Arguments go to cargo:
#
#   scripts/mac-test.sh
#   scripts/mac-test.sh -p hootkey-core
#
# Those after -- go to every test program. They then run one after another,
# with their output shown as it comes, so nothing else runs beside a
# measurement:
#
#   scripts/mac-test.sh -p hootkey-core -- labels
#
# Doc tests don't run: they need rustdoc, which only the container has.
set -euo pipefail

repo_root="$(cd "$(dirname "$0")/.." && pwd -P)"
tests="$repo_root/out/macos/tests"

cargo_args=()
test_args=()
after_dashes=false
for arg in "$@"; do
    if [[ "$after_dashes" == true ]]; then
        test_args+=("$arg")
    elif [[ "$arg" == -- ]]; then
        after_dashes=true
    else
        cargo_args+=("$arg")
    fi
done

"$repo_root/scripts/mac-dev.sh" exec bash "$repo_root/scripts/mac-build.sh" \
    --test-binaries ${cargo_args[@]+"${cargo_args[@]}"}

if ((${#test_args[@]} > 0)); then
    failed=()
    while IFS=$'\t' read -r name dir; do
        # stdin from /dev/null, so a test can't read the rest of the list.
        if ! (cd "$dir" && "$tests/$name" "${test_args[@]}" </dev/null); then
            failed+=("$name")
        fi
    done <"$tests/manifest.tsv"
    if ((${#failed[@]} > 0)); then
        echo "mac-test: failed: ${failed[*]}" >&2
        exit 1
    fi
    echo "mac-test: every test binary passed on this Mac"
    exit 0
fi

# shellcheck source=scripts/test-programs.sh
source "$repo_root/scripts/test-programs.sh"
while IFS=$'\t' read -r name dir; do
    start "${name%-*}" "$dir" "$tests/$name"
done <"$tests/manifest.tsv"
programs=${#pids[@]}
if ((programs == 0)); then
    echo "mac-test: the build listed no test programs" >&2
    exit 1
fi
report
echo "mac-test: all $programs test programs passed on this Mac in $SECONDS s"
