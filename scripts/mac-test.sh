#!/usr/bin/env bash
# Builds the workspace's tests for macOS in the devcontainer and runs them on
# this Mac, each in its package's folder, as cargo test does. Arguments before
# -- go to cargo, the rest to every test binary:
#
#   scripts/mac-test.sh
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

failed=()
while IFS=$'\t' read -r name dir; do
    # stdin from /dev/null, so a test can't read the rest of the list.
    if ! (cd "$dir" && "$tests/$name" ${test_args[@]+"${test_args[@]}"} </dev/null); then
        failed+=("$name")
    fi
done <"$tests/manifest.tsv"

if ((${#failed[@]} > 0)); then
    echo "mac-test: failed: ${failed[*]}" >&2
    exit 1
fi
echo "mac-test: every test binary passed on this Mac"
