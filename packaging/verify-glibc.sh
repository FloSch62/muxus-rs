#!/usr/bin/env bash
# The program has to load on the oldest glibc its packages are meant for. A binary inherits
# the glibc of the machine that builds it: built on a newer system it asks for symbols an
# older one does not have, and nothing fails until somebody starts it there.
#
#   packaging/verify-glibc.sh [BINARY] [FLOOR]
#
# BINARY defaults to the release binary; FLOOR (or MUXUS_GLIBC_FLOOR) to 2.35, the glibc of
# Ubuntu 22.04, which .github/workflows/packages.yml builds the packages on. Whoever moves
# that job to a newer system moves this number, knowingly.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
binary="${1:-${MUXUS_BINARY:-${CARGO_TARGET_DIR:-$ROOT/target}/release/muxus}}"
floor="${2:-${MUXUS_GLIBC_FLOOR:-2.35}}"

[ -f "$binary" ] || { echo "error: no binary at $binary" >&2; exit 1; }
command -v readelf >/dev/null 2>&1 || { echo "error: readelf is not installed (binutils)" >&2; exit 1; }

info="$(LC_ALL=C readelf --version-info --dyn-syms --wide "$binary")"
# The version tags the binary needs of glibc ("Name: GLIBC_2.34  Flags: none  Version: 5").
tags="$(grep -o 'Name: GLIBC_[A-Za-z0-9_.]*' <<<"$info" | sed 's/^Name: //' | sort -u -V)"
[ -n "$tags" ] || { echo "error: $binary names no glibc version; is it a dynamically linked program?" >&2; exit 1; }

unmet=0
newest=0
for tag in $tags; do
    release="${tag#GLIBC_}"
    case "$release" in
        # Requirements glibc names instead of numbering, and the release that added them.
        ABI_DT_RELR) release=2.36 ;;
        *[!0-9.]* | "")
            echo "$tag: a requirement this check does not know" >&2
            unmet=1
            continue
            ;;
    esac
    newest="$(printf '%s\n%s\n' "$newest" "$release" | sort -V | tail -n 1)"
    [ "$(printf '%s\n%s\n' "$release" "$floor" | sort -V | tail -n 1)" = "$floor" ] && continue
    # The symbols that pull the tag in ("... UND memcpy@GLIBC_2.14 (5)").
    symbols="$(awk -v tag="@$tag" '$7 == "UND" && index($8, tag) { sub(/@.*/, "", $8); print $8 }' <<<"$info" \
        | sort -u | head -n 8 | paste -sd ' ')"
    echo "$tag${symbols:+ ($symbols)}" >&2
    unmet=1
done

if [ "$unmet" -ne 0 ]; then
    echo "error: $binary does not load on glibc $floor: it needs the above" >&2
    exit 1
fi
echo "$binary loads on glibc $floor (the newest it needs is $newest)"
