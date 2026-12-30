#!/usr/bin/env bash
# Does this repository's copy of the contract match the other half's?
#
#   ./tools/compare-contract.sh                      # run from either repository
#   ./tools/compare-contract.sh --other ../ghimd     # name the other tree
#   ./tools/compare-contract.sh --expected docs/contract-expected.txt
#
# `crates/abi` and `crates/elf` exist in both repositories because the boundary
# lives there: the ABI is the contract the two halves share, and `elf` is the
# image format the loader reads. They are maintained by hand, and a contract
# with two copies drifts. This reports where they differ today; it does not
# decide what to do about it.
#
# Exit codes
#   0  the two trees are identical, or every difference is listed in --expected
#   1  at least one difference is not listed in --expected
#   2  the other repository could not be found, or the arguments are wrong
#
# --expected FILE is how this becomes a gate without deciding the convergence:
# the file lists the differences that are accepted for now, one a line, as
#
#     crates/abi/Cargo.toml
#     crates/abi/src/service/network.rs only-in-ghimd
#
# A listed file that is no longer different is reported as stale, and does not
# fail the run. An unlisted difference always does. Wiring it into CI is one
# line, in whichever repository owns the decision:
#
#     ./lubb/tools/compare-contract.sh --other ./lubb --expected lubb/docs/contract-expected.txt
#
# The same tool serves the other outcome: converge the two trees, empty the
# expected file, and the check becomes "identical, or the build fails".
set -uo pipefail

# The trees compared, relative to each repository's root.
TREES=(crates/abi crates/elf)

OTHER=""
EXPECTED=""
CONTEXT=6      # lines of diff shown per differing file
QUIET=0

usage() {
    sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'
}

while [ $# -gt 0 ]; do
    case "$1" in
        --other) OTHER=${2:-}; shift 2 ;;
        --other=*) OTHER=${1#*=}; shift ;;
        --expected) EXPECTED=${2:-}; shift 2 ;;
        --expected=*) EXPECTED=${1#*=}; shift ;;
        --context) CONTEXT=${2:-6}; shift 2 ;;
        --quiet) QUIET=1; shift ;;
        -h|--help) usage; exit 0 ;;
        *) echo "compare-contract: unknown argument: $1" >&2; usage >&2; exit 2 ;;
    esac
done

ROOT=$(git rev-parse --show-toplevel 2>/dev/null) || ROOT=""
if [ -z "$ROOT" ]; then
    # Not a git checkout: fall back to the script's own repository root.
    ROOT=$(cd "$(dirname "$0")/.." && pwd)
fi
cd "$ROOT" || exit 2

for tree in "${TREES[@]}"; do
    if [ ! -d "$tree" ]; then
        echo "compare-contract: $ROOT/$tree does not exist; run this from one of the two repositories" >&2
        exit 2
    fi
done

# Which half this is, from the contract itself rather than from the directory
# name: the package name in crates/abi is the one thing that always differs.
SELF=""
if grep -q '^name = "lubb-abi"' crates/abi/Cargo.toml 2>/dev/null; then
    SELF=lubb
elif grep -q '^name = "ghimd-abi"' crates/abi/Cargo.toml 2>/dev/null; then
    SELF=ghimd
else
    SELF=$(basename "$ROOT")
fi

if [ -z "$OTHER" ]; then
    case "$SELF" in
        lubb) OTHER="$ROOT/../ghimd" ;;
        ghimd) OTHER="$ROOT/../lubb" ;;
        *) echo "compare-contract: cannot tell which repository this is; pass --other" >&2; exit 2 ;;
    esac
fi

if [ ! -d "$OTHER" ]; then
    echo "compare-contract: the other repository is not at $OTHER" >&2
    echo "  put the two checkouts beside each other, or pass --other PATH" >&2
    exit 2
fi
OTHER=$(cd "$OTHER" && pwd)
OTHER_NAME=$(basename "$OTHER")

# A difference that is accepted for now, if an expected file was given.
expected_has() {
    [ -n "$EXPECTED" ] || return 1
    [ -f "$EXPECTED" ] || return 1
    local want=$1
    local line
    while IFS= read -r line; do
        line=${line%%#*}
        line=$(echo "$line" | sed 's/[[:space:]]*$//')
        [ -z "$line" ] && continue
        [ "$line" = "$want" ] && return 0
    done < "$EXPECTED"
    return 1
}

expected_count() {
    [ -n "$EXPECTED" ] && [ -f "$EXPECTED" ] || { echo 0; return; }
    grep -vE '^[[:space:]]*(#|$)' "$EXPECTED" | wc -l | tr -d ' '
}

differing=0
unlisted=0
listed=0
trees_differing=0
REPORT=$(mktemp)
MATCHED=$(mktemp)
trap 'rm -f "$REPORT" "$MATCHED"' EXIT

for tree in "${TREES[@]}"; do
    other_tree="$OTHER/$tree"
    if [ ! -d "$other_tree" ]; then
        echo "compare-contract: $OTHER_NAME has no $tree; the contract is not in the other tree" >&2
        exit 2
    fi

    # `diff -rq` enumerates; the summaries below come from `diff -u`. Its output
    # format is the only stable contract this script relies on.
    listing=$(diff -rq "$tree" "$other_tree" 2>&1)
    status=$?
    # diff exits 2 when it could not do the comparison at all. Without this the
    # error text would land in $listing, match nothing below, and the run would
    # report the two trees as identical - the failure mode this project has paid
    # for three times: a check whose failure path looks like success.
    if [ "$status" -ge 2 ]; then
        echo "compare-contract: diff failed on $tree (exit $status); the comparison did not run" >&2
        echo "$listing" >&2
        exit 2
    fi
    [ -z "$listing" ] && continue
    trees_differing=$((trees_differing + 1))

    while IFS= read -r line; do
        [ -z "$line" ] && continue
        case "$line" in
            "Files "*" differ")
                rel=$(echo "$line" | sed 's/^Files //; s/ and .*//; s|^'"$tree"'/||')
                rel="$tree/$rel"
                differing=$((differing + 1))
                if expected_has "$rel"; then
                    listed=$((listed + 1))
                    echo "$rel" >> "$MATCHED"
                    state="known"
                else
                    unlisted=$((unlisted + 1))
                    state="NEW"
                fi
                {
                    echo "  [$state] $rel"
                    # The summary: the first hunks, with the counts, so a reader
                    # sees what kind of difference it is without opening it.
                    body=$(diff -u "$ROOT/$rel" "$OTHER/$rel" 2>/dev/null | sed -n '3,$p')
                    added=$(echo "$body" | grep -c '^+')
                    removed=$(echo "$body" | grep -c '^-')
                    echo "         $removed line(s) only in $SELF, $added line(s) only in $OTHER_NAME"
                    echo "$body" | grep -E '^[+-][^+-]' | head -n "$CONTEXT" | sed 's/^/         /'
                } >> "$REPORT"
                ;;
            "Only in "*)
                dir=$(echo "$line" | sed 's/^Only in //; s/: .*//')
                name=$(echo "$line" | sed 's/^Only in .*: //')
                rel=$(echo "$dir" | sed "s|^$OTHER||; s|^$ROOT||; s|^/||")
                [ -z "$rel" ] && rel="."
                if [ "$rel" = "." ]; then rel="$tree/$name"; else rel="$rel/$name"; fi
                # Which side holds it.
                side=$SELF
                case "$dir" in "$OTHER"*) side=$OTHER_NAME ;; esac
                differing=$((differing + 1))
                if expected_has "$rel only-in-$side"; then
                    listed=$((listed + 1))
                    echo "$rel only-in-$side" >> "$MATCHED"
                    state="known"
                else
                    unlisted=$((unlisted + 1))
                    state="NEW"
                fi
                echo "  [$state] $rel  (only in $side)" >> "$REPORT"
                ;;
        esac
    done <<< "$listing"
done

echo "compare-contract: $SELF at $ROOT"
echo "compare-contract: $OTHER_NAME at $OTHER"
if [ "$differing" -eq 0 ]; then
    echo "compare-contract: the contract is identical in both trees (${TREES[*]})"
    exit 0
fi

echo "compare-contract: $differing difference(s) across $trees_differing of ${#TREES[@]} trees"
cat "$REPORT"

if [ -n "$EXPECTED" ]; then
    echo "compare-contract: expected file $EXPECTED lists $(expected_count) difference(s); $listed matched, $unlisted unlisted"
    # An entry that no longer differs is stale: the trees converged on it, and
    # the file should say so rather than keep an allowance nobody needs.
    if [ -f "$EXPECTED" ]; then
        while IFS= read -r line; do
            line=${line%%#*}
            line=$(echo "$line" | sed 's/[[:space:]]*$//')
            [ -z "$line" ] && continue
            grep -qxF "$line" "$MATCHED" || echo "compare-contract: stale entry, no longer different: $line"
        done < "$EXPECTED"
    fi
fi

if [ "$unlisted" -gt 0 ]; then
    echo "compare-contract: FAIL, $unlisted difference(s) not in the expected file" >&2
    exit 1
fi

echo "compare-contract: every difference is listed as expected"
exit 0
