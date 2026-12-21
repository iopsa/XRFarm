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
  # Validate entry names/types BEFORE extracting: a hostile artifact
  # must not write outside the temp dir (absolute/.. paths) or plant
  # symlinks/hardlinks for later entries to write through. Genuine
  # artifacts contain only regular files and directories.
  case "$TARGET" in
    *.tar.gz|*.tgz)
      tar -tzf "$TARGET" > "$WORK/.listing" || die "not a readable gzip tar: $TARGET"
      if grep -Eq '(^/|(^|/)\.\.(/|$))' "$WORK/.listing"; then
        die "artifact contains absolute or .. paths"
      fi
      if tar -tvzf "$TARGET" | grep -Eq '^[lh]'; then
        die "artifact contains symlink/hardlink entries"
      fi
      rm -f "$WORK/.listing"
      tar -xzf "$TARGET" -C "$WORK" ;;
    *.zip)
      PY="$(command -v python3 || command -v python || true)"
      [ -n "$PY" ] || die "python3 needed to verify .zip"
      "$PY" - "$TARGET" <<'PYEOF' || die "artifact zip contains unsafe entries"
import sys, zipfile
with zipfile.ZipFile(sys.argv[1]) as z:
    for info in z.infolist():
        name = info.filename
        if name.startswith(("/", "\\")) or ".." in name.split("/"):
            sys.exit(1)
        # Unix symlink entries carry file type 0o120000 in external_attr.
        if (info.external_attr >> 16) & 0o170000 == 0o120000:
            sys.exit(1)
PYEOF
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
for f in git_head version dirty built_utc; do
  [ "$(field "$f" "$DIR/MANIFEST")" = "$(field "$f" "$DIR/www/.xrfarm-manifest")" ] \
    || die "$f mismatch between MANIFEST and www manifest"
done
# www file count in MANIFEST must match the tree that actually shipped
# (catches a file added/removed after packaging, checksums aside).
declared_www="$(field www_files "$DIR/MANIFEST")"
actual_www="$(find "$DIR/www" -type f | wc -l | tr -d ' ')"
if [ -n "$declared_www" ] && [ "$declared_www" != "$actual_www" ]; then
  die "www_files mismatch: MANIFEST=$declared_www actual=$actual_www"
fi
if find "$DIR/www" -type l -print -quit | grep -q .; then
  die "www contains symlinks"
fi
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
  declared_size="$(field binary_size "$DIR/MANIFEST")"
  actual_size="$(wc -c < "$DIR/$BIN_NAME" | tr -d ' ')"
  if [ -n "$declared_size" ] && [ "$declared_size" != "$actual_size" ]; then
    die "binary_size mismatch: MANIFEST=$declared_size actual=$actual_size"
  fi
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
