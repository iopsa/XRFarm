#!/usr/bin/env bash
# Back up the XRFarm config directory (bot JSON + .db login tokens).
# The archive contains Steam passwords/tokens: treat it as a secret.
#
# Encryption is FAIL-CLOSED: by default a public age recipient file is
# required and any problem (missing/empty/private-key/writable recipient
# file, missing age binary) aborts with NO plaintext fallback. Plaintext
# is possible only with the explicit --allow-plaintext flag, for local
# one-off use, and is announced loudly.
#
# The age PRIVATE key must never live on the backup host. Generate the
# keypair on a machine you control (age-keygen), keep the private key
# there/offline, and put only the public recipient line(s) (age1... or
# ssh-ed25519 ...) in the recipient file on this host.
#
# Usage:
#   scripts/backup-config.sh --config-dir DIR --backup-dir DIR \
#       --recipient-file FILE [--keep N]
#   scripts/backup-config.sh --config-dir DIR --backup-dir DIR \
#       --allow-plaintext [--keep N]          # explicit, loud, local only
#   scripts/backup-config.sh --restore-test ARCHIVE[.age] \
#       [--identity-file FILE]                # private key, off-host only
#
# Env (tests only): XRF_BACKUP_AGE_BIN overrides the age binary when
# XRF_BACKUP_TEST_MODE=1.
set -euo pipefail
umask 077

CONFIG_DIR=""; BACKUP_DIR=""; RECIPIENT_FILE=""; ALLOW_PLAINTEXT=0
KEEP=14; RESTORE_FILE=""; IDENTITY_FILE=""
die() { echo "ERROR: $*" >&2; exit 1; }

while [ $# -gt 0 ]; do
  case "$1" in
    --config-dir) CONFIG_DIR="${2:?}"; shift 2 ;;
    --backup-dir) BACKUP_DIR="${2:?}"; shift 2 ;;
    --recipient-file) RECIPIENT_FILE="${2:?}"; shift 2 ;;
    --allow-plaintext) ALLOW_PLAINTEXT=1; shift ;;
    --keep) KEEP="${2:?}"; shift 2 ;;
    --restore-test) RESTORE_FILE="${2:?}"; shift 2 ;;
    --identity-file) IDENTITY_FILE="${2:?}"; shift 2 ;;
    -h|--help) sed -n '2,28p' "$0"; exit 0 ;;
    *) die "unknown argument: $1" ;;
  esac
done
case "$KEEP" in ''|*[!0-9]*) die "--keep must be a positive integer" ;; esac
[ "$KEEP" -ge 1 ] || die "--keep must be >= 1"

AGE_BIN="age"
if [ -n "${XRF_BACKUP_AGE_BIN:-}" ]; then
  [ "${XRF_BACKUP_TEST_MODE:-}" = 1 ] || die "XRF_BACKUP_AGE_BIN is test-only (set XRF_BACKUP_TEST_MODE=1)"
  AGE_BIN="$XRF_BACKUP_AGE_BIN"
fi

# --- restore test -----------------------------------------------------------
if [ -n "$RESTORE_FILE" ]; then
  [ -f "$RESTORE_FILE" ] || die "archive not found: $RESTORE_FILE"
  TMP="$(mktemp -d)"; trap 'rm -rf "$TMP"' EXIT
  case "$RESTORE_FILE" in
    *.age)
      [ -n "$IDENTITY_FILE" ] || die "--restore-test of .age needs --identity-file (private key; keep it off the backup host)"
      command -v "$AGE_BIN" >/dev/null || die "age binary not found: $AGE_BIN"
      "$AGE_BIN" -d -i "$IDENTITY_FILE" -o "$TMP/backup.tgz" "$RESTORE_FILE" ;;
    *.tgz|*.tar.gz) cp "$RESTORE_FILE" "$TMP/backup.tgz" ;;
    *) die "unsupported archive: $RESTORE_FILE" ;;
  esac
  mkdir -p "$TMP/extract"
  tar -xzf "$TMP/backup.tgz" -C "$TMP/extract"
  [ -f "$TMP/extract/PROVENANCE" ] || die "RESTORE_TEST_FAIL: PROVENANCE missing"
  [ -d "$TMP/extract/config" ] || die "RESTORE_TEST_FAIL: config/ missing"
  files="$(find "$TMP/extract/config" -type f | wc -l | tr -d ' ')"
  [ "$files" -ge 1 ] || die "RESTORE_TEST_FAIL: config/ is empty"
  grep -E '^(backup_utc|encrypted)=' "$TMP/extract/PROVENANCE" || true
  echo "RESTORE_TEST_OK files=$files archive=$RESTORE_FILE"
  exit 0
fi

# --- backup -----------------------------------------------------------------
[ -n "$CONFIG_DIR" ] || die "--config-dir is required"
[ -n "$BACKUP_DIR" ] || die "--backup-dir is required"
[ -d "$CONFIG_DIR" ] || die "config dir missing: $CONFIG_DIR"

ENCRYPTED=yes
if [ -n "$RECIPIENT_FILE" ]; then
  [ "$ALLOW_PLAINTEXT" = 0 ] || die "pass either --recipient-file or --allow-plaintext, not both"
  [ -f "$RECIPIENT_FILE" ] || die "recipient file missing: $RECIPIENT_FILE (refusing plaintext fallback)"
  [ -s "$RECIPIENT_FILE" ] || die "recipient file is empty: $RECIPIENT_FILE (refusing plaintext fallback)"
  if grep -qi 'AGE-SECRET-KEY\|PRIVATE KEY' "$RECIPIENT_FILE"; then
    die "recipient file contains a PRIVATE key; this host holds public recipients only"
  fi
  grep -Eq '^(age1|ssh-ed25519 |ssh-rsa )' "$RECIPIENT_FILE" \
    || die "recipient file has no age1.../ssh-... public recipient line"
  # A writable recipient file lets another local user redirect backups.
  perm="$(stat -c '%a' "$RECIPIENT_FILE" 2>/dev/null || stat -f '%Lp' "$RECIPIENT_FILE")"
  case "$perm" in *[2367][0-9]|*[0-9][2367])
    die "recipient file is group/world-writable (mode $perm); chmod 600 it" ;; esac
  command -v "$AGE_BIN" >/dev/null \
    || die "age binary not found: $AGE_BIN (install age; refusing plaintext fallback)"
elif [ "$ALLOW_PLAINTEXT" = 1 ]; then
  ENCRYPTED=no
  echo "WARNING: --allow-plaintext: archive will contain Steam passwords/tokens UNENCRYPTED." >&2
else
  die "no --recipient-file given: refusing to write a plaintext backup (fail-closed). Provision a public age recipient, or pass --allow-plaintext explicitly for a local one-off."
fi

mkdir -p "$BACKUP_DIR"
chmod 700 "$BACKUP_DIR"
# Serialize concurrent runs (timer + manual).
exec 9>"$BACKUP_DIR/.backup.lock"
if command -v flock >/dev/null; then flock 9; fi

STAMP="$(date -u +%Y%m%d-%H%M%S)"
TMP="$(mktemp -d "$BACKUP_DIR/.tmp.XXXXXXXX")"
trap 'rm -rf "$TMP"' EXIT
mkdir -p "$TMP/stage"
cp -a "$CONFIG_DIR" "$TMP/stage/config"
{
  echo "backup_utc=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
  echo "encrypted=$ENCRYPTED"
  echo "config_files=$(find "$TMP/stage/config" -type f | wc -l | tr -d ' ')"
} > "$TMP/stage/PROVENANCE"
# Exclude build junk and stale editor/backup copies of configs: they carry
# the same secrets and must not accumulate inside every archive.
tar --exclude='*/target' --exclude='*/node_modules' --exclude='*/dist' \
    --exclude='*.bak' --exclude='*.bak-*' --exclude='*.orig' --exclude='*~' \
    -C "$TMP/stage" -czf "$TMP/backup.tgz" config PROVENANCE
chmod 600 "$TMP/backup.tgz"

if [ "$ENCRYPTED" = yes ]; then
  OUT="$BACKUP_DIR/xrfarm-backup-$STAMP.tgz.age"
  "$AGE_BIN" -R "$RECIPIENT_FILE" -o "$TMP/backup.tgz.age" "$TMP/backup.tgz"
  chmod 600 "$TMP/backup.tgz.age"
  mv "$TMP/backup.tgz.age" "$OUT"
else
  OUT="$BACKUP_DIR/xrfarm-backup-$STAMP.tgz"
  mv "$TMP/backup.tgz" "$OUT"
fi
chmod 600 "$OUT"
(cd "$BACKUP_DIR" && sha256sum "$(basename "$OUT")") > "$OUT.sha256"
chmod 600 "$OUT.sha256"
echo "BACKUP_OK $OUT encrypted=$ENCRYPTED sha256=$(awk '{print $1}' "$OUT.sha256")"

# Retention: prune only our own archive pattern, newest $KEEP survive
# across both suffixes. Sidecars of pruned archives go with them.
# shellcheck disable=SC2012 # mtime order is the point; names are ours
{ ls -dt "$BACKUP_DIR"/xrfarm-backup-*.tgz "$BACKUP_DIR"/xrfarm-backup-*.tgz.age 2>/dev/null || true; } \
  | tail -n "+$((KEEP + 1))" | while IFS= read -r old; do
      rm -f "$old" "$old.sha256"
      echo "pruned $old"
    done
