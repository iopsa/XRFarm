#!/usr/bin/env bash
# Install a verified release artifact into an app directory.
#
# Safety contract:
#   * the artifact is verified (scripts/verify-release.sh) before anything
#     in the destination is touched;
#   * config/ in the destination is NEVER read, moved, or overwritten;
#   * the previous binary + www are kept under .previous/<stamp>/ for
#     rollback, pruned to --keep copies (default 2);
#   * the new www is staged beside the old one and swapped with mv, so a
#     crash mid-install never leaves a half-copied panel;
#   * this script does NOT start/stop/restart any service and does not
#     know your service manager. Stop the daemon yourself before a binary
#     swap (overwriting a running binary is refused by the kernel on
#     Linux and by file locks on Windows), start it again afterwards.
#     A panel-only (--panel-only artifact) swap may be done live: www is
#     static files, browsers pick it up on hard refresh.
#
# Usage:
#   scripts/install-release.sh --artifact FILE --dest DIR
#       [--keep N] [--dry-run] [--allow-dev]
#
# Destination layout (created if missing):
#   DIR/xrfarm[.exe]  DIR/www/  DIR/config/ (yours, untouched)
#   DIR/.previous/<stamp>/  rollback copies of binary + www
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
ARTIFACT=""; DEST=""; KEEP=2; DRY_RUN=0; ALLOW_DEV=0
die() { echo "ERROR: $*" >&2; exit 1; }
while [ $# -gt 0 ]; do
  case "$1" in
    --artifact) ARTIFACT="${2:?}"; shift 2 ;;
    --dest) DEST="${2:?}"; shift 2 ;;
    --keep) KEEP="${2:?}"; shift 2 ;;
    --dry-run) DRY_RUN=1; shift ;;
    --allow-dev) ALLOW_DEV=1; shift ;;
    -h|--help) sed -n '2,28p' "$0"; exit 0 ;;
    *) die "unknown argument: $1" ;;
  esac
done
[ -n "$ARTIFACT" ] || die "--artifact is required"
[ -n "$DEST" ] || die "--dest is required"
case "$KEEP" in ''|*[!0-9]*) die "--keep must be a positive integer" ;; esac
[ "$KEEP" -ge 1 ] || die "--keep must be >= 1"
case "$DEST" in /|/usr|/etc|/bin|/sbin) die "refusing to install into $DEST" ;; esac

VERIFY_ARGS=()
[ "$ALLOW_DEV" = 1 ] && VERIFY_ARGS+=(--allow-dev)
"$ROOT/scripts/verify-release.sh" "$ARTIFACT" ${VERIFY_ARGS[@]+"${VERIFY_ARGS[@]}"}

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
case "$ARTIFACT" in
  *.tar.gz|*.tgz) tar -xzf "$ARTIFACT" -C "$WORK" ;;
  *.zip) PY="$(command -v python3 || command -v python)"; "$PY" -m zipfile -e "$ARTIFACT" "$WORK" ;;
  *) die "unsupported artifact type: $ARTIFACT" ;;
esac
BIN_NAME="$(sed -n 's/^binary_name=//p' "$WORK/MANIFEST" | head -n 1)"
MODE="$(sed -n 's/^mode=//p' "$WORK/MANIFEST" | head -n 1)"

if [ "$DRY_RUN" = 1 ]; then
  echo "DRY_RUN would install mode=$MODE binary=$BIN_NAME into $DEST"
  echo "DRY_RUN config/ untouched; previous binary+www kept under $DEST/.previous/ (keep $KEEP)"
  exit 0
fi

mkdir -p "$DEST" "$DEST/.previous"
STAMP="$(date -u +%Y%m%d-%H%M%S)"
PREV="$DEST/.previous/$STAMP"
mkdir -p "$PREV"

# Stage new www inside the destination filesystem so the swap is a rename.
STAGED_WWW="$DEST/.www.new.$$"
rm -rf "$STAGED_WWW"
cp -R "$WORK/www" "$STAGED_WWW"

# Preserve current state for rollback before swapping anything.
[ -d "$DEST/www" ] && cp -R "$DEST/www" "$PREV/www"
if [ "$BIN_NAME" != "none-panel-only" ] && [ -f "$DEST/$BIN_NAME" ]; then
  cp -a "$DEST/$BIN_NAME" "$PREV/$BIN_NAME"
fi
cp "$WORK/MANIFEST" "$PREV/installed-MANIFEST"

# Swap www (rename old aside, rename new in, drop old).
if [ -d "$DEST/www" ]; then mv "$DEST/www" "$DEST/.www.old.$$"; fi
mv "$STAGED_WWW" "$DEST/www"
rm -rf "$DEST/.www.old.$$"

if [ "$BIN_NAME" != "none-panel-only" ]; then
  # Install via temp name + rename: never truncate the live path in place.
  cp "$WORK/$BIN_NAME" "$DEST/.$BIN_NAME.new.$$"
  chmod +x "$DEST/.$BIN_NAME.new.$$" 2>/dev/null || true
  mv "$DEST/.$BIN_NAME.new.$$" "$DEST/$BIN_NAME"
fi
cp "$WORK/MANIFEST" "$DEST/MANIFEST"
cp "$WORK/SHA256SUMS" "$DEST/SHA256SUMS"

# Prune rollback copies: only our own stamped dirs under .previous/.
# shellcheck disable=SC2012 # mtime order is the point; names are ours
ls -dt "$DEST"/.previous/*/ 2>/dev/null | tail -n "+$((KEEP + 1))" \
  | while IFS= read -r old; do rm -rf "$old"; echo "pruned rollback $old"; done

echo "INSTALL_OK mode=$MODE dest=$DEST rollback=$PREV"
echo "config/ was not touched. This script did not start/stop/restart any service."
if [ "$BIN_NAME" != "none-panel-only" ]; then
  echo "If the daemon is running, restart it now to pick up the new binary."
fi
