#!/bin/sh
# The web build: web/dist/ (index.html, cogs.js, cogs_bg.wasm, worklet.js, worklet.wasm, cogs-web.js) and the same in
# one self-contained page, web/dist/cogs.html. Serve the folder over http (or open cogs.html as a file).
# Run from cogs-rs/; cargo goes through the machine's heavy lock.
set -e
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
LOCK="python3 /srv/rig/rig/scripts/heavy_lock.py --entry cogs-web-build --"
[ -f /srv/rig/rig/scripts/heavy_lock.py ] || LOCK=""
T=target/wasm32-unknown-unknown/release
# the worklet first: building it also writes a no-gui cogs.wasm, which the app's build then replaces
RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }-C target-feature=+simd128" $LOCK cargo build -p cogs-worklet --release --target wasm32-unknown-unknown
RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }-C target-feature=+simd128" $LOCK cargo build -p cogs-app --lib --profile web --target wasm32-unknown-unknown
rm -rf web/dist && mkdir -p web/dist
wasm-bindgen --target no-modules --no-typescript --out-dir web/dist target/wasm32-unknown-unknown/web/cogs.wasm
cp "$T/cogs_worklet.wasm" web/dist/worklet.wasm
# wasm-opt, if there: COGS_WASM_OPT, on PATH, or from `npm install binaryen` in ~/.cache/cogs-binaryen (web/README.md)
OPT="${COGS_WASM_OPT:-$(command -v wasm-opt || true)}"
[ -n "$OPT" ] || { [ -x "$HOME/.cache/cogs-binaryen/node_modules/.bin/wasm-opt" ] && OPT="$HOME/.cache/cogs-binaryen/node_modules/.bin/wasm-opt"; } || true
if [ -n "$OPT" ]; then
  F="--enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext --enable-reference-types --enable-multivalue --enable-mutable-globals --strip-debug --strip-producers"
  $OPT -O2 $F --enable-simd web/dist/cogs_bg.wasm -o web/dist/cogs_bg.wasm
  $OPT -O3 $F --enable-simd web/dist/worklet.wasm -o web/dist/worklet.wasm
else echo "no wasm-opt: the wasm is as cargo made it"; fi
cp web/index.html web/cogs-web.js web/worklet.js web/coi-sw.js web/dist/
python3 web/single.py web/dist
# Cache-bust dist/index.html script & wasm URLs with a short content hash (kept out of cogs.html inline build)
python3 - <<'PYEOF'
import hashlib, pathlib
d = pathlib.Path("web/dist")
h = hashlib.sha256()
for f in ("cogs.js", "cogs_bg.wasm", "cogs-web.js", "worklet.js", "worklet.wasm"):
    p = d / f
    if p.exists(): h.update(p.read_bytes())
v = h.hexdigest()[:8]
idx = d / "index.html"
txt = idx.read_text()
txt = txt.replace(
    '<script src="cogs.js"></script>\n<script src="cogs-web.js"></script>',
    f'<script>window.COGS_VER="{v}";</script>\n<script src="cogs.js?v={v}"></script>\n<script src="cogs-web.js?v={v}"></script>',
)
assert f'COGS_VER="{v}"' in txt, "index.html script tags not found to cache-bust"
idx.write_text(txt)
print("stamped cache-bust version:", v)
PYEOF
ls -la web/dist
