#!/usr/bin/env bash
# The drag-to-bin target, through the snapshot example's scripted touches (a 1080x2340 phone at ppp 3: 360x780 pt, the
# bin's middle at 36,588). The default world at zoom 1 on 0,0 puts pad 12 (world 0,-58) at 180,332.
#   cogs-rs/tools/trash_check.sh [path/to/snapshot]   (build it first: cargo build --release -p cogs-app --examples)
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
snap=${1:-$here/target/release/examples/snapshot}
out=$(mktemp -d)
fail=0
run() { "$snap" --zoom 1 --view 0,0 --paused --pads --out "$out/shot.png" "$@" 2>&1 | grep -E '^(wrote|pad )'; }
check() { # name, expected pattern, output
    if grep -qE "$2" <<<"$3"; then echo "ok   $1"; else echo "FAIL $1: wanted /$2/ in:"; sed 's/^/     /' <<<"$3"; fail=1; fi
}
nocheck() {
    if grep -qE "$2" <<<"$3"; then echo "FAIL $1: did not want /$2/ in:"; sed 's/^/     /' <<<"$3"; fail=1; else echo "ok   $1"; fi
}

base=$(run)
check "the world starts with 12 parts, nothing to undo, pad 12 at 0,-58" '12 parts.*undo false' "$base"
check "pad 12 starts at 0,-58" 'pad 12: at 0.0,-58.0' "$base"

r=$(run --do "drag 180,332 36,588")
check "a pad dropped on the bin goes" '11 parts.*undo true' "$r"
nocheck "  and no pad is left" '^pad 12' "$r"
check "  the hint says it went" 'hint Some\("deleted"\)' "$r"

r=$(run --do "drag 180,332 36,588" --do "undo")
check "undo brings the pad back" '12 parts' "$r"
check "  where it was" 'pad 12: at 0.0,-58.0' "$r"

r=$(run --do "drag 180,332 250,450")
check "a pad dropped elsewhere moves" '12 parts.*undo true' "$r"
check "  to where it was let go" 'pad 12: at 70.0,60.0' "$r"

r=$(run --do "drag 180,332 36,588 keep")
check "held over the bin, it lights and says so" 'hint Some\("drop to delete"\)' "$r"
check "  and nothing has gone yet" '12 parts' "$r"

r=$(run --do "drag 180,332 110,560")
check "dropped beside the bin (out of reach), the pad stays" '12 parts.*undo true' "$r"

r=$(run --do "tap 36,588")
check "a tap where the bin would be does nothing" '12 parts.*undo false' "$r"

r=$(run --do "drag 180,332 180,720")
check "dropped on the shelf, as before, the pad goes" '11 parts.*undo true' "$r"

r=$(run --do "drag 180,527 36,588")
check "a disc (cog 2, world 0,137) dropped on the bin goes" '(^|[^0-9])([0-9]|1[01]) parts.*undo true' "$r"
r=$(run --do "drag 180,527 36,588" --do "undo")
check "  and undo brings it back" '12 parts' "$r"

r=$(run --do "drag 29,706 36,588")
check "a motor carried out of the shelf onto the bin is not placed" '12 parts.*undo false' "$r"
check "  the hint says so" 'placement cancelled' "$r"

r=$(run --do "drag 29,706 250,150")
check "a motor carried out of the shelf elsewhere is placed" '13 parts.*undo true' "$r"

rm -rf "$out"
if [ $fail = 0 ]; then echo "trash check: all passed"; else echo "trash check: FAILED"; exit 1; fi
