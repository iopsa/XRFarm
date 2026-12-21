#!/usr/bin/env bash
# shellcheck disable=SC2012 # dummy-dir fixtures; ls globs are intentional
# Dummy-directory tests for scripts/*.sh. No network, no real config, no
# service control. Run: scripts/test-scripts.sh
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
PASS=0
ok() { PASS=$((PASS + 1)); echo "ok $PASS - $1"; }
expect_fail() {
  desc="$1"; shift
  if "$@" >"$TMP/last.log" 2>&1; then
    echo "FAIL (expected failure): $desc" >&2; cat "$TMP/last.log" >&2; exit 1
  fi
  ok "$desc"
}

# --- fixtures ---------------------------------------------------------------
mkdir -p "$TMP/dist"
cat > "$TMP/dist/index.html" <<'HTML'
<!DOCTYPE html><html><head>
<link rel="modulepreload" href="/app-abc.js">
<link rel="preload" href="/app-abc_bg.wasm" as="fetch" type="application/wasm">
</head><body>dummy</body></html>
HTML
printf 'console.log(1);\n' > "$TMP/dist/app-abc.js"
head -c 2048 /dev/zero > "$TMP/dist/app-abc_bg.wasm"
printf 'body{}\n' > "$TMP/dist/style-abc.css"
# Dummy binary: >1MB and carries the protocol marker string.
{ printf 'crates/protocol/dummy\n'; head -c 1100000 /dev/zero; } > "$TMP/xrfarm"
chmod +x "$TMP/xrfarm"

# --- package + verify -------------------------------------------------------
"$ROOT/scripts/package-release.sh" --binary "$TMP/xrfarm" \
  --panel-dist "$TMP/dist" --out "$TMP/out" --name XRFarm-test \
  --allow-dirty >"$TMP/pkg.log"
[ -f "$TMP/out/XRFarm-test.tar.gz" ] && [ -f "$TMP/out/XRFarm-test.tar.gz.sha256" ]
# Mode depends on the checkout: a clean tree packages RELEASE, a dirty
# tree (with --allow-dirty) packages DEV-DIRTY. Both must verify with
# --allow-dev; DEV-DIRTY must be refused without it.
MODE="$(tar -xzOf "$TMP/out/XRFarm-test.tar.gz" ./MANIFEST | sed -n 's/^mode=//p')"
ok "package-release creates artifact + sidecar (mode=$MODE)"
if [ "$MODE" = "DEV-DIRTY" ]; then
  expect_fail "verify refuses DEV-DIRTY without --allow-dev" \
    "$ROOT/scripts/verify-release.sh" "$TMP/out/XRFarm-test.tar.gz"
fi
"$ROOT/scripts/verify-release.sh" "$TMP/out/XRFarm-test.tar.gz" --allow-dev >/dev/null
ok "verify accepts artifact with --allow-dev"

# Tampered artifact must fail the sidecar / SHA256SUMS checks.
cp "$TMP/out/XRFarm-test.tar.gz" "$TMP/tampered.tar.gz"
cp "$TMP/out/XRFarm-test.tar.gz.sha256" "$TMP/tampered.tar.gz.sha256"
printf 'x' >> "$TMP/tampered.tar.gz"
expect_fail "verify rejects tampered artifact" \
  "$ROOT/scripts/verify-release.sh" "$TMP/tampered.tar.gz" --allow-dev

# Panel-only artifact has no binary.
"$ROOT/scripts/package-release.sh" --panel-only --panel-dist "$TMP/dist" \
  --out "$TMP/out" --name XRFarm-panel-test --allow-dirty >/dev/null
"$ROOT/scripts/verify-release.sh" "$TMP/out/XRFarm-panel-test.tar.gz" --allow-dev >/dev/null
ok "panel-only package + verify"

# Zip format round-trips.
"$ROOT/scripts/package-release.sh" --binary "$TMP/xrfarm" \
  --panel-dist "$TMP/dist" --out "$TMP/out" --name XRFarm-zip-test \
  --format zip --allow-dirty >/dev/null
"$ROOT/scripts/verify-release.sh" "$TMP/out/XRFarm-zip-test.zip" --allow-dev >/dev/null
ok "zip package + verify"

# Source maps and missing marker are refused.
touch "$TMP/dist/app-abc.js.map"
expect_fail "package refuses source maps" \
  "$ROOT/scripts/package-release.sh" --binary "$TMP/xrfarm" \
  --panel-dist "$TMP/dist" --out "$TMP/out" --allow-dirty
rm "$TMP/dist/app-abc.js.map"
head -c 1100000 /dev/zero > "$TMP/xrfarm-nomarker"
expect_fail "package refuses binary without steamkit marker" \
  "$ROOT/scripts/package-release.sh" --binary "$TMP/xrfarm-nomarker" \
  --panel-dist "$TMP/dist" --out "$TMP/out" --allow-dirty

# --- bundle report ----------------------------------------------------------
"$ROOT/scripts/panel-bundle-report.sh" "$TMP/dist" >"$TMP/bundle.log"
grep -q BUNDLE_OK "$TMP/bundle.log"
ok "panel-bundle-report passes with preload hints"
mkdir -p "$TMP/dist-nopreload"
printf '<html></html>\n' > "$TMP/dist-nopreload/index.html"
printf 'x' > "$TMP/dist-nopreload/a.js"; printf 'y' > "$TMP/dist-nopreload/a.wasm"
expect_fail "bundle report fails without preload hints" \
  "$ROOT/scripts/panel-bundle-report.sh" "$TMP/dist-nopreload"

# --- backup: fail-closed age ------------------------------------------------
mkdir -p "$TMP/config"
printf '{"Enabled":false}\n' > "$TMP/config/Bot.json"
printf 'token\n' > "$TMP/config/Bot.db"
printf 'stale\n' > "$TMP/config/Bot.json.bak"

expect_fail "backup refuses plaintext by default (fail-closed)" \
  "$ROOT/scripts/backup-config.sh" --config-dir "$TMP/config" \
  --backup-dir "$TMP/backups"
expect_fail "backup refuses missing recipient file" \
  "$ROOT/scripts/backup-config.sh" --config-dir "$TMP/config" \
  --backup-dir "$TMP/backups" --recipient-file "$TMP/nope.txt"
printf 'AGE-SECRET-KEY-DUMMY-NOT-A-REAL-KEY\n' > "$TMP/bad-recipient.txt"; chmod 600 "$TMP/bad-recipient.txt"
expect_fail "backup refuses private key in recipient file" \
  "$ROOT/scripts/backup-config.sh" --config-dir "$TMP/config" \
  --backup-dir "$TMP/backups" --recipient-file "$TMP/bad-recipient.txt"
printf 'age1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq\n' \
  > "$TMP/recipient.txt"; chmod 666 "$TMP/recipient.txt"
expect_fail "backup refuses group/world-writable recipient file" \
  "$ROOT/scripts/backup-config.sh" --config-dir "$TMP/config" \
  --backup-dir "$TMP/backups" --recipient-file "$TMP/recipient.txt"
chmod 600 "$TMP/recipient.txt"

# Stub age: copies input to -o output (encrypt) / identity ignored (decrypt).
cat > "$TMP/age-stub" <<'STUB'
#!/usr/bin/env bash
set -euo pipefail
out=""; input=""
while [ $# -gt 0 ]; do
  case "$1" in
    -o) out="$2"; shift 2 ;;
    -R|-i) shift 2 ;;
    -d) shift ;;
    *) input="$1"; shift ;;
  esac
done
cp "$input" "$out"
STUB
chmod +x "$TMP/age-stub"
XRF_BACKUP_TEST_MODE=1 XRF_BACKUP_AGE_BIN="$TMP/age-stub" \
  "$ROOT/scripts/backup-config.sh" --config-dir "$TMP/config" \
  --backup-dir "$TMP/backups" --recipient-file "$TMP/recipient.txt" \
  >"$TMP/backup.log"
grep -q 'encrypted=yes' "$TMP/backup.log"
archive="$(ls "$TMP"/backups/xrfarm-backup-*.tgz.age)"
[ "$(stat -c '%a' "$archive" 2>/dev/null || stat -f '%Lp' "$archive")" = 600 ]
ok "encrypted backup written 0600 with sidecar"
printf 'dummy-identity\n' > "$TMP/identity.txt"
XRF_BACKUP_TEST_MODE=1 XRF_BACKUP_AGE_BIN="$TMP/age-stub" \
  "$ROOT/scripts/backup-config.sh" --restore-test "$archive" \
  --identity-file "$TMP/identity.txt" >"$TMP/restore.log"
grep -q RESTORE_TEST_OK "$TMP/restore.log"
ok "restore-test decrypts and finds config/"
expect_fail "restore-test of .age without identity fails" \
  "$ROOT/scripts/backup-config.sh" --restore-test "$archive"

# Explicit plaintext works and excludes stale .bak copies.
"$ROOT/scripts/backup-config.sh" --config-dir "$TMP/config" \
  --backup-dir "$TMP/backups-plain" --allow-plaintext >"$TMP/plain.log" 2>&1
grep -q 'encrypted=no' "$TMP/plain.log"
plain_archive="$(ls "$TMP"/backups-plain/xrfarm-backup-*.tgz)"
if tar -tzf "$plain_archive" | grep -q '\.bak'; then
  echo "FAIL: plaintext backup contains .bak" >&2; exit 1
fi
ok "explicit plaintext backup excludes *.bak"

# Retention prunes to --keep.
for i in 1 2 3; do
  touch -d "2020-01-0$i" "$TMP/backups-plain/xrfarm-backup-2020010$i-000000.tgz"
done
"$ROOT/scripts/backup-config.sh" --config-dir "$TMP/config" \
  --backup-dir "$TMP/backups-plain" --allow-plaintext --keep 2 >/dev/null 2>&1
count="$(ls "$TMP"/backups-plain/xrfarm-backup-*.tgz | wc -l | tr -d ' ')"
[ "$count" = 2 ] || { echo "FAIL: retention kept $count, want 2" >&2; exit 1; }
ok "backup retention prunes to --keep"

# --- install ----------------------------------------------------------------
mkdir -p "$TMP/app/config" "$TMP/app/www"
printf '{"keep":"me"}\n' > "$TMP/app/config/Bot.json"
printf 'old panel\n' > "$TMP/app/www/index.html"
printf 'old binary\n' > "$TMP/app/xrfarm"
"$ROOT/scripts/install-release.sh" --artifact "$TMP/out/XRFarm-test.tar.gz" \
  --dest "$TMP/app" --allow-dev --dry-run >"$TMP/dry.log"
grep -q DRY_RUN "$TMP/dry.log"
grep -q 'old panel' "$TMP/app/www/index.html"
ok "install --dry-run changes nothing"

"$ROOT/scripts/install-release.sh" --artifact "$TMP/out/XRFarm-test.tar.gz" \
  --dest "$TMP/app" --allow-dev >"$TMP/install.log"
grep -q INSTALL_OK "$TMP/install.log"
grep -q '"keep":"me"' "$TMP/app/config/Bot.json"
grep -q 'modulepreload' "$TMP/app/www/index.html"
[ -f "$TMP/app/www/.xrfarm-manifest" ] && [ -f "$TMP/app/MANIFEST" ]
ls "$TMP"/app/.previous/*/www/index.html >/dev/null
grep -q 'old panel' "$TMP"/app/.previous/*/www/index.html
ok "install swaps binary+www, keeps config/, keeps rollback copy"

if [ "$MODE" = "DEV-DIRTY" ]; then
  expect_fail "install refuses DEV-DIRTY without --allow-dev" \
    "$ROOT/scripts/install-release.sh" --artifact "$TMP/out/XRFarm-test.tar.gz" \
    --dest "$TMP/app2"
fi

echo "ALL_SCRIPT_TESTS_OK pass=$PASS"
