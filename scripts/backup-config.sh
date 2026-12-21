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
# ssh-ed25519 ...) in the recipient file on this host. Copy each
# encrypted archive (plus its .sha256 sidecar) off this host; an
# encrypted archive that only exists here does not survive this host.
# Restore tests run where the private key lives, never here.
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
# Last three permission digits of a path (handles setuid-style 4-digit
# modes). Prints e.g. 640.
perm3() {
  local m
  m="$(stat -c '%a' "$1" 2>/dev/null || stat -f '%Lp' "$1")"
  while [ "${#m}" -lt 3 ]; do m="0$m"; done
  printf '%s' "${m: -3}"
}
# True if group or other has write permission (mode ...2/3/6/7 in the
# group or other digit). Owner write (e.g. 644/640) is fine: an earlier
# pattern matched the owner digit and wrongly refused 644.
group_or_world_writable() {
  local m g o
  m="$(perm3 "$1")"; g="$(printf '%s' "$m" | cut -c2)"; o="$(printf '%s' "$m" | cut -c3)"
  case "$g$o" in *[2367]*) return 0 ;; *) return 1 ;; esac
}
# Canonical absolute path of an existing dir (symlinks resolved).
canon_dir() { (cd "$1" 2>/dev/null && pwd -P); }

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
  # A sidecar, when present, must match before we decrypt or extract
  # anything: this is the check that catches a corrupted off-host copy.
  if [ -f "$RESTORE_FILE.sha256" ]; then
    (cd "$(dirname "$RESTORE_FILE")" && sha256sum -c "$(basename "$RESTORE_FILE").sha256") >/dev/null \
      || die "RESTORE_TEST_FAIL: sidecar checksum mismatch: $RESTORE_FILE.sha256"
  fi
  TMP="$(mktemp -d)"; trap 'rm -rf "$TMP"' EXIT
  case "$RESTORE_FILE" in
    *.age)
      [ -n "$IDENTITY_FILE" ] || die "--restore-test of .age needs --identity-file (private key; keep it off the backup host)"
      [ -f "$IDENTITY_FILE" ] || die "identity file not found: $IDENTITY_FILE"
      # The identity file IS the private key: refuse a group/world-
      # accessible copy instead of quietly using an exposed key.
      idperm="$(perm3 "$IDENTITY_FILE")"
      case "${idperm:1:2}" in 00) ;; *)
        die "identity file is group/world-accessible (mode $idperm); chmod 600 it" ;; esac
      command -v "$AGE_BIN" >/dev/null || die "age binary not found: $AGE_BIN"
      "$AGE_BIN" -d -i "$IDENTITY_FILE" -o "$TMP/backup.tgz" "$RESTORE_FILE" ;;
    *.tgz|*.tar.gz) cp "$RESTORE_FILE" "$TMP/backup.tgz" ;;
    *) die "unsupported archive: $RESTORE_FILE" ;;
  esac
  # Validate the tar listing BEFORE extracting: a hostile or corrupted
  # archive must not write outside the temp dir (absolute paths, ..
  # components) or plant symlinks/hardlinks for later entries to write
  # through. Our own archives contain only regular files and dirs.
  tar -tzf "$TMP/backup.tgz" > "$TMP/listing" \
    || die "RESTORE_TEST_FAIL: archive is not a readable gzip tar"
  if grep -Eq '(^/|(^|/)\.\.(/|$))' "$TMP/listing"; then
    die "RESTORE_TEST_FAIL: archive contains absolute or .. paths"
  fi
  if tar -tvzf "$TMP/backup.tgz" | grep -Eq '^[lh]'; then
    die "RESTORE_TEST_FAIL: archive contains symlink/hardlink entries"
  fi
  mkdir -p "$TMP/extract"
  tar -xzf "$TMP/backup.tgz" -C "$TMP/extract"
  [ -f "$TMP/extract/PROVENANCE" ] || die "RESTORE_TEST_FAIL: PROVENANCE missing"
  [ -d "$TMP/extract/config" ] || die "RESTORE_TEST_FAIL: config/ missing"
  files="$(find "$TMP/extract/config" -type f | wc -l | tr -d ' ')"
  [ "$files" -ge 1 ] || die "RESTORE_TEST_FAIL: config/ is empty"
  # Provenance must agree with the archive type and file count.
  prov_encrypted="$(sed -n 's/^encrypted=//p' "$TMP/extract/PROVENANCE" | head -n 1)"
  case "$RESTORE_FILE" in
    *.age) [ "$prov_encrypted" = yes ] || die "RESTORE_TEST_FAIL: PROVENANCE encrypted=$prov_encrypted for a .age archive" ;;
    *) [ "$prov_encrypted" = no ] || die "RESTORE_TEST_FAIL: PROVENANCE encrypted=$prov_encrypted for a plaintext archive" ;;
  esac
  prov_files="$(sed -n 's/^config_files=//p' "$TMP/extract/PROVENANCE" | head -n 1)"
  if [ -n "$prov_files" ] && [ "$prov_files" != "$files" ]; then
    die "RESTORE_TEST_FAIL: PROVENANCE config_files=$prov_files but archive holds $files"
  fi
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
  # Every non-comment line must be a recipient: a garbage line means
  # the file was edited by hand or corrupted, and age would fail (or
  # worse, a future age might ignore it). Fail closed here instead.
  if grep -Ev '^[[:space:]]*(#|$)' "$RECIPIENT_FILE" \
       | grep -Evq '^(age1[0-9a-z]+|ssh-ed25519 [A-Za-z0-9+/=]+|ssh-rsa [A-Za-z0-9+/=]+)([[:space:]].*)?$'; then
    die "recipient file contains a line that is not a public recipient"
  fi
  # A writable recipient file (or writable parent dir, which allows
  # replacing it) lets another local user redirect backups to a key
  # they control. Root-owned 0640 root:<backup-group> is ideal; 0600
  # owned by the backup user also works. 0644 is accepted (public key,
  # integrity is what matters) but not recommended.
  if group_or_world_writable "$RECIPIENT_FILE"; then
    die "recipient file is group/world-writable (mode $(perm3 "$RECIPIENT_FILE")); chmod 640 it (root-owned) or 600"
  fi
  recipient_dir="$(dirname "$RECIPIENT_FILE")"
  if [ -d "$recipient_dir" ] && group_or_world_writable "$recipient_dir"; then
    die "recipient directory is group/world-writable: $recipient_dir (the recipient file could be replaced)"
  fi
  command -v "$AGE_BIN" >/dev/null \
    || die "age binary not found: $AGE_BIN (install age; refusing plaintext fallback)"
elif [ "$ALLOW_PLAINTEXT" = 1 ]; then
  ENCRYPTED=no
  echo "WARNING: --allow-plaintext: archive will contain Steam passwords/tokens UNENCRYPTED." >&2
else
  die "no --recipient-file given: refusing to write a plaintext backup (fail-closed). Provision a public age recipient, or pass --allow-plaintext explicitly for a local one-off."
fi

# Refuse overlapping config/backup trees: a backup dir inside config/
# (or vice versa) makes the copy recursive and can archive the archive.
config_canon="$(canon_dir "$CONFIG_DIR")"
mkdir -p "$BACKUP_DIR"
backup_canon="$(canon_dir "$BACKUP_DIR")"
case "$backup_canon" in
  /|"$config_canon"|"$config_canon"/*)
    die "--backup-dir must not be / or inside --config-dir: $BACKUP_DIR" ;;
esac
case "$config_canon" in
  "$backup_canon"/*) die "--config-dir must not be inside --backup-dir: $CONFIG_DIR" ;;
esac
# Only tighten a dedicated backup dir; never chmod a shared system dir
# an operator pointed at by mistake.
case "$backup_canon" in
  /var/backups|/var|/etc|/home|/root|/tmp)
    die "--backup-dir $BACKUP_DIR is a shared directory; use a dedicated subdir (it will be chmod 700)" ;;
esac
chmod 700 "$BACKUP_DIR"
# Serialize concurrent runs (timer + manual).
exec 9>"$BACKUP_DIR/.backup.lock"
LOCKED=0
if command -v flock >/dev/null; then flock 9; LOCKED=1; fi
# Under the lock, any .tmp.* staging dir is debris from a killed run
# (it may hold a plaintext copy of config/): remove it. Without flock
# we cannot prove that, so leave other runs' staging alone.
if [ "$LOCKED" = 1 ]; then
  find "$BACKUP_DIR" -maxdepth 1 -name '.tmp.*' -exec rm -rf {} + 2>/dev/null || true
fi
# Refuse special files (fifo/socket/device): copying one can hang the
# backup or archive something that is not config data.
if find "$CONFIG_DIR" \( ! -type f ! -type d ! -type l \) -print -quit | grep -q .; then
  die "config dir contains a fifo/socket/device; refusing to back it up"
fi

STAMP="$(date -u +%Y%m%d-%H%M%S)"
TMP="$(mktemp -d "$BACKUP_DIR/.tmp.XXXXXXXX")"
trap 'rm -rf "$TMP"' EXIT
mkdir -p "$TMP/stage"
# Dereference symlinks (-L): the archive must hold the file contents
# (e.g. a symlinked maFile), never a symlink entry a restore could
# write through. A dangling symlink fails the copy, loudly.
cp -aL "$CONFIG_DIR" "$TMP/stage/config"
# Exclude build junk and stale editor/backup copies of configs: they carry
# the same secrets and must not accumulate inside every archive. Prune
# them from the stage first so PROVENANCE counts what actually ships.
find "$TMP/stage/config" \( -name target -o -name node_modules -o -name dist \) \
  -type d -prune -exec rm -rf {} + 2>/dev/null || true
find "$TMP/stage/config" -type f \
  \( -name '*.bak' -o -name '*.bak-*' -o -name '*.orig' -o -name '*~' \) -delete
recipient_sha="none-plaintext"
if [ "$ENCRYPTED" = yes ]; then
  # Fingerprint of the public recipient file (not secret): lets an
  # operator tell which key an archive was encrypted to after a
  # recipient rotation, without opening it.
  recipient_sha="$(sha256sum "$RECIPIENT_FILE" | awk '{print $1}')"
fi
{
  echo "backup_format=1"
  echo "backup_utc=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
  echo "encrypted=$ENCRYPTED"
  echo "recipient_file_sha256=$recipient_sha"
  echo "config_files=$(find "$TMP/stage/config" -type f | wc -l | tr -d ' ')"
} > "$TMP/stage/PROVENANCE"
tar -C "$TMP/stage" -czf "$TMP/backup.tgz" config PROVENANCE
chmod 600 "$TMP/backup.tgz"

# Never overwrite an existing archive (two runs in the same second).
suffix=""
n=1
while :; do
  if [ "$ENCRYPTED" = yes ]; then
    OUT="$BACKUP_DIR/xrfarm-backup-$STAMP$suffix.tgz.age"
  else
    OUT="$BACKUP_DIR/xrfarm-backup-$STAMP$suffix.tgz"
  fi
  [ ! -e "$OUT" ] && break
  n=$((n + 1)); suffix="-$n"
done
if [ "$ENCRYPTED" = yes ]; then
  "$AGE_BIN" -R "$RECIPIENT_FILE" -o "$TMP/backup.tgz.age" "$TMP/backup.tgz"
  chmod 600 "$TMP/backup.tgz.age"
  mv "$TMP/backup.tgz.age" "$OUT"
else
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

# Orphan sidecars (archive pruned or deleted by hand) are clutter with
# no value; remove only sidecars whose archive is gone.
for sidecar in "$BACKUP_DIR"/xrfarm-backup-*.sha256; do
  [ -e "$sidecar" ] || continue
  [ -e "${sidecar%.sha256}" ] || { rm -f "$sidecar"; echo "pruned orphan sidecar $sidecar"; }
done
