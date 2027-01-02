#!/bin/bash
# The licence rule, checked instead of trusted.
#
# ADR 0005 says the browser is built from permissive parts only: litehtml
# (BSD-3), Lexbor (Apache-2.0), and NetSurf's MIT libraries where they earn their
# place. Nothing GPL, LGPL or AGPL enters either repository. A rule that lives in
# a document is a rule somebody has to remember, so this is the shape
# check-no-bypass has: the tree fails when the rule is broken, not when somebody
# notices.
#
# It reads three places:
#   1. every dependency manifest (Cargo.toml, Cargo.lock), for a copyleft licence
#      identifier in a `license` field or a package entry;
#   2. every vendored tree under vendor/, for a licence file that is copyleft;
#   3. every copied source header, for a copyleft notice in the first 40 lines.
#
# This file is the one exception to (3): it names the identifiers it looks for.
set -u
cd "$(dirname "$0")/.." || exit 1

# The identifiers that would change the licence of the project. Matched as words
# with the punctuation variants real licences use.
COPYLEFT='(GNU[[:space:]]+(Lesser[[:space:]]+|Affero[[:space:]]+)?General[[:space:]]+Public[[:space:]]+License|GPL-[0-9]|GPLv[0-9]|LGPL-[0-9]|LGPLv[0-9]|AGPL-[0-9]|AGPLv[0-9])'

status=0
checked_manifests=0
checked_vendors=0
checked_sources=0

echo "==> licences: manifests"
while IFS= read -r manifest; do
    checked_manifests=$((checked_manifests + 1))
    hits=$(grep -nEi "$COPYLEFT" "$manifest" 2>/dev/null)
    if [ -n "$hits" ]; then
        echo "FAIL: $manifest names a copyleft licence:"
        echo "$hits" | sed 's/^/    /'
        status=1
    fi
done < <(find . -name Cargo.toml -o -name Cargo.lock | grep -v '^./target/' | sort)

echo "==> licences: vendored trees"
for tree in vendor/*/; do
    [ -d "$tree" ] || continue
    checked_vendors=$((checked_vendors + 1))
    licence=""
    for candidate in LICENSE LICENSE.md LICENSE.txt COPYING COPYING.md COPYING.txt; do
        [ -f "$tree$candidate" ] && licence="$tree$candidate" && break
    done
    if [ -z "$licence" ]; then
        echo "FAIL: $tree has no licence file, so what it is licensed under is unknown"
        status=1
        continue
    fi
    if grep -qEi "$COPYLEFT" "$licence"; then
        echo "FAIL: $licence is copyleft:"
        grep -nEi "$COPYLEFT" "$licence" | head -3 | sed 's/^/    /'
        status=1
        continue
    fi
    family="unknown"
    grep -q 'Permission is hereby granted, free of charge' "$licence" && family="MIT"
    grep -q 'Redistribution and use in source and binary forms' "$licence" && family="BSD"
    # 0BSD is the BSD family with the attribution clause removed, so it carries
    # neither of the phrases above and used to be reported as unknown. The
    # limine protocol header is 0BSD and the user's own rule allows it.
    grep -q 'Permission to use, copy, modify, and/or distribute this software for any' "$licence" && family="0BSD"
    grep -q 'Apache License' "$licence" && family="Apache-2.0"
    echo "    $tree: $family ($licence)"
    if [ "$family" = "unknown" ]; then
        echo "FAIL: $licence is not one of the permissive families this project allows"
        status=1
    fi
done

echo "==> licences: copied source headers"
while IFS= read -r source; do
    case "$source" in ./tools/check-licences.sh) continue ;; esac
    checked_sources=$((checked_sources + 1))
    hits=$(head -40 "$source" 2>/dev/null | grep -nEi "$COPYLEFT")
    if [ -n "$hits" ]; then
        echo "FAIL: $source carries a copyleft notice:"
        echo "$hits" | sed 's/^/    /'
        status=1
    fi
done < <(find . -path ./target -prune -o \( -name '*.rs' -o -name '*.c' -o -name '*.h' -o -name '*.cpp' -o -name '*.hpp' \) -print | sort)

echo "==> licences: $checked_manifests manifests, $checked_vendors vendored trees, $checked_sources sources"
if [ $status -ne 0 ]; then
    echo "FAIL: something in the tree is not permissive (ADR 0005)"
    exit 1
fi
echo "==> licences: every dependency, vendored tree and copied header is permissive"
