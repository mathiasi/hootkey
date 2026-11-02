#!/usr/bin/env bash
# Fails if any .rs file (tracked, or new and not ignored) doesn't start with
# the SPDX licence header.
set -euo pipefail

header='// SPDX-License-Identifier: GPL-3.0-or-later'
missing=0
while IFS= read -r f; do
    if [[ "$(head -n 1 "$f")" != "$header" ]]; then
        echo "missing SPDX header: $f"
        missing=1
    fi
done < <(git ls-files --cached --others --exclude-standard '*.rs')
exit "$missing"
