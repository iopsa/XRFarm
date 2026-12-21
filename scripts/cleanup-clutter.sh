#!/usr/bin/env bash
# Remove known build/deploy clutter from a repo checkout or install
# dir. DRY-RUN BY DEFAULT: lists what would go, with sizes, and
# deletes nothing. Pass --apply to actually delete.
#
# Only these known-safe patterns are ever touched:
#   target/  panel/target/            cargo build junk (rebuildable)
#   dist-release/.stage.*             interrupted packaging staging
#   .www.new.*  .www.old.*            interrupted install staging
#   dist-release/XRFarm-*             old artifacts beyond --keep-artifacts
#   .previous/*                       rollback copies beyond --keep-previous
#   <backup-dir>/.tmp.*               interrupted backup staging (may
#                                     hold a plaintext config copy!)
#   <backup-dir>/*.sha256 orphans     sidecars whose archive is gone
#
# NEVER touched: config/ (bot passwords/tokens), *.db, *.maFile, the
# age recipient file or any key, www/, the binary, panel/dist (a
# deployable build), .git. If in doubt, this script leaves it alone.
#
# Usage:
#   scripts/cleanup-clutter.sh --root DIR [--backup-dir DIR]
#       [--keep-artifacts N] [--keep-previous N] [--apply]
set -euo pipefail

ROOT=""; BACKUP_DIR=""; APPLY=0; KEEP_ARTIFACTS=2; KEEP_PREVIOUS=2
die() { echo "ERROR: $*" >&2; exit 1; }
while [ $# -gt 0 ]; do
  case "$1" in
    --root) ROOT="${2:?}"; shift 2 ;;
    --backup-dir) BACKUP_DIR="${2:?}"; shift 2 ;;
    --keep-artifacts) KEEP_ARTIFACTS="${2:?}"; shift 2 ;;
    --keep-previous) KEEP_PREVIOUS="${2:?}"; shift 2 ;;
    --apply) APPLY=1; shift ;;
    -h|--help) sed -n '2,22p' "$0"; exit 0 ;;
    *) die "unknown argument: $1" ;;
  esac
done
[ -n "$ROOT" ] || die "--root is required (repo checkout or install dir)"
[ -d "$ROOT" ] || die "root dir missing: $ROOT"
for n in "$KEEP_ARTIFACTS" "$KEEP_PREVIOUS"; do
  case "$n" in ''|*[!0-9]*) die "--keep-* must be a non-negative integer" ;; esac
done
root_canon="$(cd "$ROOT" && pwd -P)"
case "$root_canon" in
  /|/usr|/usr/*|/etc|/etc/*|/bin|/sbin|/boot|/var|/home)
    die "refusing to clean $ROOT (resolves to $root_canon)" ;;
esac

LIST="$(mktemp)"; trap 'rm -f "$LIST"' EXIT
add() {
  if [ -e "$1" ] || [ -L "$1" ]; then printf '%s\n' "$1" >> "$LIST"; fi
}

add "$ROOT/target"
add "$ROOT/panel/target"
for d in "$ROOT"/dist-release/.stage.* "$ROOT"/.www.new.* "$ROOT"/.www.old.*; do
  [ -e "$d" ] || [ -L "$d" ] || continue
  add "$d"
done
# Old artifacts beyond the keep count (newest survive; sidecars go
# with their artifact). Names are ours, so mtime order via ls is fine.
# shellcheck disable=SC2012
{ ls -dt "$ROOT"/dist-release/XRFarm-*.tar.gz "$ROOT"/dist-release/XRFarm-*.zip 2>/dev/null || true; } \
  | tail -n "+$((KEEP_ARTIFACTS + 1))" | while IFS= read -r old; do
      printf '%s\n' "$old" >> "$LIST"
      if [ -e "$old.sha256" ]; then printf '%s\n' "$old.sha256" >> "$LIST"; fi
    done
# shellcheck disable=SC2012
{ ls -dt "$ROOT"/.previous/*/ 2>/dev/null || true; } \
  | tail -n "+$((KEEP_PREVIOUS + 1))" | while IFS= read -r old; do
      printf '%s\n' "${old%/}" >> "$LIST"
    done
if [ -n "$BACKUP_DIR" ]; then
  [ -d "$BACKUP_DIR" ] || die "backup dir missing: $BACKUP_DIR"
  # Interrupted-backup staging may contain plaintext config: deleting
  # it is a security cleanup, but never while a backup is running.
  if [ -e "$BACKUP_DIR/.backup.lock" ] && command -v flock >/dev/null \
     && ! flock -n "$BACKUP_DIR/.backup.lock" true; then
    echo "SKIP backup staging: a backup appears to be running ($BACKUP_DIR/.backup.lock held)" >&2
  else
    for d in "$BACKUP_DIR"/.tmp.*; do
      [ -e "$d" ] || continue
      add "$d"
    done
  fi
  for sidecar in "$BACKUP_DIR"/xrfarm-backup-*.sha256; do
    [ -e "$sidecar" ] || continue
    [ -e "${sidecar%.sha256}" ] || add "$sidecar"
  done
fi

# Safety re-check: nothing under config/ or .git may ever be listed,
# whatever the patterns above matched.
if grep -Eq '(^|/)(config|\.git)(/|$)' "$LIST"; then
  die "internal error: cleanup list contains config/ or .git; refusing"
fi

count="$(wc -l < "$LIST" | tr -d ' ')"
if [ "$count" = 0 ]; then
  echo "CLEANUP_OK nothing to clean under $ROOT"
  exit 0
fi
total_kb=0
while IFS= read -r path; do
  kb="$(du -sk "$path" 2>/dev/null | awk '{print $1}')"
  total_kb=$((total_kb + ${kb:-0}))
  if [ "$APPLY" = 1 ]; then
    # A symlink is removed as a link only, never followed.
    if [ -L "$path" ]; then rm -f "$path"; else rm -rf "$path"; fi
    echo "removed ${kb}KiB $path"
  else
    echo "would remove ${kb}KiB $path"
  fi
done < "$LIST"
if [ "$APPLY" = 1 ]; then
  echo "CLEANUP_OK removed=$count approx_kib=$total_kb"
else
  echo "DRY_RUN would_remove=$count approx_kib=$total_kb (re-run with --apply to delete; config/ is never touched)"
fi
