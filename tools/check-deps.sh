#!/bin/bash
# The dependency rule, checked instead of trusted.
#
# The crates sit in one order, bottom to top. A crate may use the ones below
# it and never the ones above it: the desktop does not know the kernel exists,
# a widget does not know what a window is. A downward import is the first sign
# that a boundary has started to leak, so it fails here rather than in review.
set -u
cd "$(dirname "$0")/.." || exit 1

# Bottom to top. Position in this list is the rank; an import may only go down.
ORDER=(abi tokens gfx motion glass type widgets desktop kernel os)

status=0
for i in "${!ORDER[@]}"; do
    crate=${ORDER[$i]}
    dir=""
    for candidate in "crates/$crate" "$crate"; do
        [ -f "$candidate/Cargo.toml" ] && dir=$candidate && break
    done
    [ -z "$dir" ] && continue

    for j in "${!ORDER[@]}"; do
        [ "$j" -le "$i" ] && continue
        above=${ORDER[$j]}
        # An import of another crate is `use <crate>::...` or `::<crate>::...`.
        # `tokens::glass::BLUR` inside the tokens crate is a module path, not
        # the glass crate, so the match has to be anchored.
        hits=$(grep -rnE --include='*.rs' -E "^[[:space:]]*(pub[[:space:]]+)?use[[:space:]]+(::)?${above}::|(^|[^:[:alnum:]_])::${above}::" "$dir/src" 2>/dev/null)
        if [ -n "$hits" ]; then
            echo "FAIL: $crate (rank $i) uses $above (rank $j), which is above it:"
            echo "$hits" | sed 's/^/    /'
            status=1
        fi
    done
done

# The kernel is not the operating system: it may use the ABI and nothing that
# draws. This is the line that keeps "kernel" and "desktop" two projects.
FORBIDDEN_IN_KERNEL=(desktop widgets glass ty motion kit gallery os)
for name in "${FORBIDDEN_IN_KERNEL[@]}"; do
    hits=$(grep -rnE --include='*.rs' -E "^[[:space:]]*(pub[[:space:]]+)?use[[:space:]]+(::)?${name}::|(^|[^:[:alnum:]_])::${name}::" kernel/src 2>/dev/null)
    if [ -n "$hits" ]; then
        echo "FAIL: the kernel imports $name, which draws:"
        echo "$hits" | sed 's/^/    /' | head -8
        status=1
    fi
done

if [ "$status" -eq 0 ]; then
    echo "ok: every crate imports only what sits below it"
fi
exit "$status"
