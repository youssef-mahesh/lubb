#!/usr/bin/env bash
# The bypasses the capability work removed are not in the tree.
#
#   ./tools/check-no-bypass.sh
#
# Exit 0 when every name below is absent, 1 when one is back. The list is short on
# purpose: each entry is a way into an object that skipped the handle table, and a
# name is only here because it existed and was removed.
#
# This is the test for the item the specification calls "legacy alias_into
# functionality cannot be reached in production": the function is gone, and the
# only way to prove it stays gone is to look for it on every push rather than
# remember that it was deleted.
set -uo pipefail

ROOT=$(git rev-parse --show-toplevel 2>/dev/null) || {
    echo "check-no-bypass: not inside a git tree" >&2
    exit 2
}

# One name per line, then " | " and what it was.
NAMES=(
    "alias_into | the call that put an object in another process's table by number"
    "install_file_for | a file installed in a process named by a number rather than by its own thread"
)

STATUS=0
for entry in "${NAMES[@]}"; do
    name=$(printf '%s' "$entry" | cut -d'|' -f1 | tr -d ' ')
    what=$(printf '%s' "$entry" | cut -d'|' -f2- | sed 's/^ //')
    if hits=$(grep -rn --include=*.rs "$name" "$ROOT/kernel" "$ROOT/os" "$ROOT/crates" "$ROOT/prog" 2>/dev/null); then
        echo "check-no-bypass: FAIL, $name is back ($what)"
        echo "$hits"
        STATUS=1
    else
        echo "check-no-bypass: absent, $name ($what)"
    fi
done
exit $STATUS
