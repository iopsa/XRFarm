#!/usr/bin/env bash
# Report panel bundle sizes (raw / gzip / brotli when available) and check
# the preload hints Trunk emits into index.html.
#
# The backend serves static files uncompressed; compression is the reverse
# proxy's job (see docs/operations.md). This script tells you what that
# proxy will save and fails if the WASM/JS preload hints disappeared,
# which would delay first paint behind a waterfall.
#
# Usage: scripts/panel-bundle-report.sh [panel-dist-dir]
# Env:   XRF_WASM_GZIP_MAX_KB  fail if gzipped .wasm exceeds this (default 1024)
set -euo pipefail

DIST="${1:-panel/dist}"
MAX_KB="${XRF_WASM_GZIP_MAX_KB:-1024}"
die() { echo "ERROR: $*" >&2; exit 1; }
case "$MAX_KB" in ''|*[!0-9]*) die "XRF_WASM_GZIP_MAX_KB must be a positive integer" ;; esac
[ "$MAX_KB" -ge 1 ] || die "XRF_WASM_GZIP_MAX_KB must be >= 1"
[ -f "$DIST/index.html" ] || die "no index.html in $DIST (build: cd panel && trunk build --release)"
# A dist with no .wasm/.js is not a panel build, preload hints or not.
find "$DIST" -name '*.wasm' -print -quit | grep -q . \
  || die "no .wasm bundle in $DIST (build: cd panel && trunk build --release)"
find "$DIST" -name '*.js' -print -quit | grep -q . \
  || die "no .js bundle in $DIST (build: cd panel && trunk build --release)"

gzip_size() { gzip -9 -c "$1" | wc -c | tr -d ' '; }
brotli_size() {
  if command -v brotli >/dev/null; then brotli -q 11 -c "$1" | wc -c | tr -d ' ';
  else echo "-"; fi
}

printf '%-44s %10s %10s %10s\n' "file" "raw" "gzip-9" "brotli-11"
total_raw=0; total_gz=0
fail=0
while IFS= read -r f; do # filenames are Trunk-hashed; no newlines
  raw="$(wc -c < "$f" | tr -d ' ')"
  gz="$(gzip_size "$f")"
  br="$(brotli_size "$f")"
  printf '%-44s %10s %10s %10s\n' "$(basename "$f")" "$raw" "$gz" "$br"
  total_raw=$((total_raw + raw)); total_gz=$((total_gz + gz))
  case "$f" in
    *.wasm)
      if [ "$gz" -gt $((MAX_KB * 1024)) ]; then
        echo "FAIL: gzipped wasm is ${gz} bytes > ${MAX_KB} KiB budget (XRF_WASM_GZIP_MAX_KB)" >&2
        fail=1
      fi ;;
  esac
done < <(find "$DIST" -type f ! -name '.xrfarm-manifest' | sort)
printf '%-44s %10s %10s %10s\n' "TOTAL" "$total_raw" "$total_gz" "-"

# Trunk emits <link rel="modulepreload"> for the JS glue and
# <link rel="preload" as="fetch" type="application/wasm"> for the WASM.
# Do not hand-add these: hashed filenames change every build.
grep -Eq 'rel="?modulepreload"?' "$DIST/index.html" \
  || { echo "FAIL: index.html has no modulepreload hint for the JS bundle" >&2; fail=1; }
grep -Eq 'rel="?preload"?[^>]*application/wasm' "$DIST/index.html" \
  || { echo "FAIL: index.html has no preload hint for the .wasm bundle" >&2; fail=1; }
if find "$DIST" -name '*.map' -print -quit | grep -q .; then
  echo "FAIL: dist contains source maps" >&2; fail=1
fi
[ "$fail" = 0 ] || exit 1
echo "BUNDLE_OK dist=$DIST (serve gzip/brotli at the reverse proxy; see docs/operations.md)"
