#!/usr/bin/env bash
# Verify a packaged XRFarm artifact (or an unpacked stage directory):
# checksums, MANIFEST/www-manifest agreement, and hygiene (no config
# secrets, no target/, no source maps). Read-only: extracts to a temp
# dir and deletes it.
#
# Usage: scripts/verify-release.sh <artifact.tar.gz|artifact.zip|dir>
#        [--allow-dev]   accept DEV-DIRTY artifacts (default: refuse)
set -euo pipefail

die() { echo "VERIFY_FAIL: $*" >&2; exit 1; }
[ $# -ge 1 ] || die "usage: verify-release.sh <artifact|dir> [--allow-dev]"
TARGET="$1"; shift
ALLOW_DEV=0
for arg in "$@"; do
  case "$arg" in
    --allow-dev) ALLOW_DEV=1 ;;
    *) die "unknown argument: $arg" ;;
  esac
done

WORK=""
cleanup() { [ -n "$WORK" ] && rm -rf "$WORK"; }
trap cleanup EXIT

if [ -d "$TARGET" ]; then
  DIR="$TARGET"
else
  [ -f "$TARGET" ] || die "not found: $TARGET"
  # Sidecar checksum, when present, must match before we trust the bytes.
  if [ -f "$TARGET.sha256" ]; then
    (cd "$(dirname "$TARGET")" && sha256sum -c "$(basename "$TARGET").sha256") >/dev/null \
      || die "artifact sidecar checksum mismatch: $TARGET.sha256"
  fi
  WORK="$(mktemp -d)"
  case "$TARGET" in
    *.tar.gz|*.tgz) tar -xzf "$TARGET" -C "$WORK" ;;
    *.zip)
      PY="$(command -v python3 || command -v python || true)"
      [ -n "$PY" ] || die "python3 needed to verify .zip"
      "$PY" -m zipfile -e "$TARGET" "$WORK" ;;
    *) die "unsupported artifact type: $TARGET" ;;
  esac
  DIR="$WORK"
fi

[ -f "$DIR/MANIFEST" ] || die "MANIFEST missing"
[ -f "$DIR/SHA256SUMS" ] || die "SHA256SUMS missing"
[ -f "$DIR/www/index.html" ] || die "www/index.html missing"
[ -f "$DIR/www/.xrfarm-manifest" ] || die "www/.xrfarm-manifest missing (www provenance unknown)"

(cd "$DIR" && sha256sum -c SHA256SUMS) >/dev/null || die "SHA256SUMS check failed"

field() { sed -n "s/^$1=//p" "$2" | head -n 1; }
MODE="$(field mode "$DIR/MANIFEST")"
WWW_MODE="$(field mode "$DIR/www/.xrfarm-manifest")"
[ -n "$MODE" ] || die "MANIFEST has no mode="
[ "$MODE" = "$WWW_MODE" ] || die "mode mismatch: MANIFEST=$MODE www=$WWW_MODE"
case "$MODE" in
  RELEASE|RELEASE-PANEL-ONLY) ;;
  DEV-DIRTY*)
    [ "$ALLOW_DEV" = 1 ] || die "artifact is $MODE; refusing (pass --allow-dev only for local testing)" ;;
  *) die "unknown mode: $MODE" ;;
esac
[ "$(field git_head "$DIR/MANIFEST")" = "$(field git_head "$DIR/www/.xrfarm-manifest")" ] \
  || die "git_head mismatch between MANIFEST and www manifest"
INDEX_SHA="$(sha256sum "$DIR/www/index.html" | awk '{print $1}')"
[ "$INDEX_SHA" = "$(field www_index_sha256 "$DIR/MANIFEST")" ] \
  || die "www/index.html hash does not match MANIFEST"
[ "$INDEX_SHA" = "$(field www_index_sha256 "$DIR/www/.xrfarm-manifest")" ] \
  || die "www/index.html hash does not match www manifest"

BIN_NAME="$(field binary_name "$DIR/MANIFEST")"
if [ "$BIN_NAME" != "none-panel-only" ]; then
  [ -f "$DIR/$BIN_NAME" ] || die "binary listed in MANIFEST is missing: $BIN_NAME"
  [ "$(sha256sum "$DIR/$BIN_NAME" | awk '{print $1}')" = "$(field binary_sha256 "$DIR/MANIFEST")" ] \
    || die "binary hash does not match MANIFEST"
fi

# Hygiene: a release artifact must never carry live config or build junk.
if find "$DIR" \( -name '*.map' -o -name '*.db' -o -name '*.maFile' \) -print -quit | grep -q .; then
  die "artifact contains source maps / databases / maFiles"
fi
for junk in target node_modules config; do
  [ ! -e "$DIR/$junk" ] || die "artifact contains $junk/ — config and build dirs never ship"
done
if grep -rIl --exclude=SHA256SUMS --exclude=MANIFEST -e 'SteamPassword' "$DIR" >/dev/null 2>&1; then
  # README/docs may mention the field name; only JSON-ish payloads matter.
  if grep -rIl --include='*.json' -e 'SteamPassword' "$DIR" >/dev/null 2>&1; then
    die "artifact JSON mentions SteamPassword — possible live config leak"
  fi
fi

echo "VERIFY_OK mode=$MODE version=$(field version "$DIR/MANIFEST") git_head=$(field git_head "$DIR/MANIFEST") binary=${BIN_NAME}"
