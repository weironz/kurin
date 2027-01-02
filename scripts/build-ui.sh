#!/usr/bin/env bash
set -euo pipefail

# Build the pure-Rust Dioxus WASM UI into crates/kurin-ui/dist/ as gzip-only assets
# ready for rust-embed in kurin-server.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$ROOT_DIR"

WASM_OUT="target/wasm32-unknown-unknown/wasm-release/kurin-ui.wasm"
CSS_SRC="crates/kurin-ui/assets/app.css"
DIST_DIR="crates/kurin-ui/dist"
ASSETS_DIR="$DIST_DIR/assets"

if ! command -v wasm-bindgen >/dev/null 2>&1; then
    echo "error: wasm-bindgen not found in PATH" >&2
    echo "install with: cargo install --locked wasm-bindgen-cli --version \$(awk '/^name = \"wasm-bindgen\"\$/{getline; gsub(/version = \"|\"/, \"\"); print; exit}' Cargo.lock)" >&2
    exit 1
fi

STAGING="$(mktemp -d)"
trap 'rm -rf "$STAGING"' EXIT

echo "[build-ui] building kurin-ui (wasm-release)..."
cargo build --profile wasm-release --target wasm32-unknown-unknown -p kurin-ui --bin kurin-ui --features web

echo "[build-ui] running wasm-bindgen..."
wasm-bindgen --target web --no-typescript --out-dir "$STAGING" "$WASM_OUT"

if command -v wasm-opt >/dev/null 2>&1; then
    echo "[build-ui] running wasm-opt -Oz --strip-debug..."
    if wasm-opt -Oz --strip-debug \
        --enable-bulk-memory \
        --enable-reference-types \
        --enable-mutable-globals \
        --enable-nontrapping-float-to-int \
        --enable-sign-ext \
        --enable-multivalue \
        "$STAGING/kurin-ui_bg.wasm" -o "$STAGING/kurin-ui_bg.opt.wasm"; then
        mv "$STAGING/kurin-ui_bg.opt.wasm" "$STAGING/kurin-ui_bg.wasm"
    else
        WASM_OPT_VER="$(wasm-opt --version 2>&1 || echo unknown)"
        rm -f "$STAGING/kurin-ui_bg.opt.wasm"
        if [[ "${REQUIRE_WASM_OPT:-0}" == "1" ]]; then
            echo "error: wasm-opt failed (${WASM_OPT_VER}); install binaryen >= 119 for modern rustc WASM opcodes" >&2
            exit 1
        fi
        echo "[build-ui] warning: wasm-opt failed (${WASM_OPT_VER}); keeping un-post-processed wasm-release output (upgrade binaryen >= 119 for smaller bundles)" >&2
    fi
elif [[ "${REQUIRE_WASM_OPT:-0}" == "1" || -n "${CI:-}" ]]; then
    echo "error: wasm-opt is required (REQUIRE_WASM_OPT=1 or CI set) but not found in PATH" >&2
    echo "install binaryen (e.g. apt-get install -y binaryen or brew install binaryen)" >&2
    exit 1
else
    echo "[build-ui] warning: wasm-opt not found; skipping optimization (install binaryen for smaller bundles)" >&2
fi

WASM_HASH="$(sha256sum "$STAGING/kurin-ui_bg.wasm" | cut -c1-8)"
JS_HASH="$(sha256sum "$STAGING/kurin-ui.js" | cut -c1-8)"
CSS_HASH="$(sha256sum "$CSS_SRC" | cut -c1-8)"

JS_FILE="kurin-ui-${JS_HASH}.js"
WASM_FILE="kurin-ui-${WASM_HASH}_bg.wasm"
CSS_FILE="app-${CSS_HASH}.css"

rm -rf "$DIST_DIR"
mkdir -p "$ASSETS_DIR"

cp "$STAGING/kurin-ui.js" "$ASSETS_DIR/$JS_FILE"
cp "$STAGING/kurin-ui_bg.wasm" "$ASSETS_DIR/$WASM_FILE"
cp "$CSS_SRC" "$ASSETS_DIR/$CSS_FILE"
if [[ -d "$STAGING/snippets" ]]; then
    cp -r "$STAGING/snippets" "$ASSETS_DIR/snippets"
fi

cat > "$DIST_DIR/index.html" <<EOF
<!doctype html>
<html lang="zh-CN">
  <head>
    <meta charset="UTF-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1.0" />
    <meta name="referrer" content="no-referrer" />
    <title>kurin</title>
    <link rel="stylesheet" href="/assets/${CSS_FILE}" />
    <link rel="modulepreload" href="/assets/${JS_FILE}" />
    <link rel="preload" href="/assets/${WASM_FILE}" as="fetch" type="application/wasm" crossorigin />
  </head>
  <body>
    <div id="main"></div>
    <script type="module">
      import init from '/assets/${JS_FILE}';
      init({ module_or_path: '/assets/${WASM_FILE}' });
    </script>
  </body>
</html>
EOF

echo "[build-ui] compressing dist assets with gzip -9 -n..."
gzip -9 -n "$DIST_DIR/index.html"
find "$ASSETS_DIR" -type f ! -name '*.gz' -exec gzip -9 -n {} +

test -f "$DIST_DIR/index.html.gz" || {
    echo "error: $DIST_DIR/index.html.gz missing after compression" >&2
    exit 1
}

UNCOMPRESSED="$(find "$DIST_DIR" -type f ! -name '*.gz')"
if [[ -n "$UNCOMPRESSED" ]]; then
    echo "error: uncompressed files remain in $DIST_DIR:" >&2
    echo "$UNCOMPRESSED" >&2
    exit 1
fi

echo "[build-ui] output sizes:"
ls -lh "$DIST_DIR/index.html.gz" "$ASSETS_DIR"/*.gz
if [[ -d "$ASSETS_DIR/snippets" ]]; then
    echo "[build-ui] snippets: $(find "$ASSETS_DIR/snippets" -type f | wc -l) gzipped files"
fi
echo "[build-ui] total: $(du -sh "$DIST_DIR" | cut -f1)"
