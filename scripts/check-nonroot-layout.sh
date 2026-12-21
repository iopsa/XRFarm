#!/usr/bin/env bash
# Read-only preflight for running XRFarm as a dedicated non-root user
# (docs/operations.md, "Daemon user: non-root migration plan").
#
# This script only stats paths and reads the unit/recipient files: it
# never reads config contents (bot names/passwords), never modifies
# anything, and never starts/stops a service. Run it before a cutover
# and again after; fix every FAIL before switching the daemon user.
#
# The layout it checks:
#   binary + www/ + scripts/  root-owned, NOT writable by the daemon
#                             user (a compromised daemon must not be
#                             able to replace its own binary/panel)
#   config/                   owned by the daemon user, mode 0700,
#                             files 0600 (passwords + .db tokens)
#   backup dir                owned by the backup user, mode 0700
#   age recipient file        public recipients only, not group/world
#                             writable (root-owned 0640 preferred)
#
# Usage:
#   scripts/check-nonroot-layout.sh --install-dir DIR
#       [--config-dir DIR] [--backup-dir DIR] [--recipient-file FILE]
#       [--user xrfarm] [--unit FILE]
set -euo pipefail

INSTALL_DIR=""; CONFIG_DIR=""; BACKUP_DIR=""; RECIPIENT_FILE=""
DAEMON_USER="xrfarm"; UNIT_FILE=""
die() { echo "ERROR: $*" >&2; exit 1; }
while [ $# -gt 0 ]; do
  case "$1" in
    --install-dir) INSTALL_DIR="${2:?}"; shift 2 ;;
    --config-dir) CONFIG_DIR="${2:?}"; shift 2 ;;
    --backup-dir) BACKUP_DIR="${2:?}"; shift 2 ;;
    --recipient-file) RECIPIENT_FILE="${2:?}"; shift 2 ;;
    --user) DAEMON_USER="${2:?}"; shift 2 ;;
    --unit) UNIT_FILE="${2:?}"; shift 2 ;;
    -h|--help) sed -n '2,23p' "$0"; exit 0 ;;
    *) die "unknown argument: $1" ;;
  esac
done
[ -n "$INSTALL_DIR" ] || die "--install-dir is required"
[ -d "$INSTALL_DIR" ] || die "install dir missing: $INSTALL_DIR"
[ -n "$CONFIG_DIR" ] || CONFIG_DIR="$INSTALL_DIR/config"

FAILS=0; WARNS=0
pass() { echo "PASS $*"; }
warn() { WARNS=$((WARNS + 1)); echo "WARN $*"; }
fail() { FAILS=$((FAILS + 1)); echo "FAIL $*"; }
owner_of() { stat -c '%U' "$1" 2>/dev/null || stat -f '%Su' "$1"; }
perm3() {
  local m
  m="$(stat -c '%a' "$1" 2>/dev/null || stat -f '%Lp' "$1")"
  while [ "${#m}" -lt 3 ]; do m="0$m"; done
  printf '%s' "${m: -3}"
}
group_or_world_writable() {
  local m; m="$(perm3 "$1")"
  case "${m:1:1}${m:2:1}" in *[2367]*) return 0 ;; *) return 1 ;; esac
}
group_or_world_accessible() {
  local m; m="$(perm3 "$1")"
  [ "${m:1:2}" != "00" ]
}

# --- daemon user ------------------------------------------------------------
if [ "$DAEMON_USER" = root ]; then
  fail "--user root: the point of this layout is a non-root daemon user"
elif ! id "$DAEMON_USER" >/dev/null 2>&1; then
  fail "user $DAEMON_USER does not exist (create: useradd --system --home $INSTALL_DIR --shell /usr/sbin/nologin $DAEMON_USER)"
else
  uid="$(id -u "$DAEMON_USER")"
  if [ "$uid" = 0 ]; then
    fail "user $DAEMON_USER has uid 0"
  else
    pass "daemon user $DAEMON_USER exists (uid $uid)"
  fi
  shell="$(getent passwd "$DAEMON_USER" 2>/dev/null | cut -d: -f7 || true)"
  case "$shell" in
    */nologin|*/false|"") pass "daemon user shell is non-login (${shell:-unknown})" ;;
    *) warn "daemon user shell is $shell; a system account should be nologin/false" ;;
  esac
fi

# --- binary / www: readable+executable, never daemon-writable --------------
check_not_daemon_writable() {
  # $1 path, $2 label
  if [ ! -e "$1" ]; then fail "$2 missing: $1"; return; fi
  local owner; owner="$(owner_of "$1")"
  if [ "$owner" = "$DAEMON_USER" ]; then
    fail "$2 is owned by $DAEMON_USER ($1): the daemon could replace it; chown it to root"
  elif group_or_world_writable "$1"; then
    fail "$2 is group/world-writable (mode $(perm3 "$1")): $1"
  else
    pass "$2 not daemon-writable (owner $owner, mode $(perm3 "$1"))"
  fi
}
binary="$INSTALL_DIR/xrfarm"
[ -f "$binary" ] || binary="$INSTALL_DIR/xrfarm.exe"
check_not_daemon_writable "$binary" "binary"
if [ -x "$binary" ]; then pass "binary is executable"; else fail "binary is not executable: $binary"; fi
check_not_daemon_writable "$INSTALL_DIR/www" "www dir"
check_not_daemon_writable "$INSTALL_DIR/www/index.html" "www/index.html"
if [ -d "$INSTALL_DIR/scripts" ]; then
  check_not_daemon_writable "$INSTALL_DIR/scripts" "scripts dir"
fi
if [ -e "$INSTALL_DIR/.previous" ] && [ "$(owner_of "$INSTALL_DIR/.previous")" = "$DAEMON_USER" ]; then
  warn ".previous/ is owned by $DAEMON_USER; rollback copies should belong to the deploy user/root"
fi

# --- config: daemon-owned, private ------------------------------------------
if [ ! -d "$CONFIG_DIR" ]; then
  fail "config dir missing: $CONFIG_DIR"
else
  owner="$(owner_of "$CONFIG_DIR")"
  if [ "$owner" = "$DAEMON_USER" ]; then
    pass "config dir owned by $DAEMON_USER"
  else
    fail "config dir owned by $owner, not $DAEMON_USER: $CONFIG_DIR (chown -R $DAEMON_USER $CONFIG_DIR)"
  fi
  if group_or_world_accessible "$CONFIG_DIR"; then
    fail "config dir is group/world-accessible (mode $(perm3 "$CONFIG_DIR")); chmod 700 it"
  else
    pass "config dir mode $(perm3 "$CONFIG_DIR")"
  fi
  # Count only -- never print config filenames (they are bot names).
  loose="$(find "$CONFIG_DIR" -type f -perm /077 2>/dev/null | wc -l | tr -d ' ')"
  if [ "$loose" = 0 ]; then
    pass "config files are 0600 (no group/world access)"
  else
    fail "$loose config file(s) have group/world access; chmod 600 them (names not printed)"
  fi
  wrong_owner=0
  if id "$DAEMON_USER" >/dev/null 2>&1; then
    wrong_owner="$(find "$CONFIG_DIR" ! -user "$DAEMON_USER" 2>/dev/null | wc -l | tr -d ' ')"
  fi
  if [ "$wrong_owner" = 0 ]; then
    pass "all config entries owned by $DAEMON_USER"
  else
    fail "$wrong_owner config entr(ies) not owned by $DAEMON_USER (daemon may fail to save config/.db)"
  fi
fi

# --- backup dir + recipient ---------------------------------------------------
if [ -n "$BACKUP_DIR" ]; then
  if [ ! -d "$BACKUP_DIR" ]; then
    fail "backup dir missing: $BACKUP_DIR (install -d -o $DAEMON_USER -g $DAEMON_USER -m 0700 $BACKUP_DIR)"
  else
    if [ "$(owner_of "$BACKUP_DIR")" = "$DAEMON_USER" ]; then
      pass "backup dir owned by $DAEMON_USER"
    else
      fail "backup dir owned by $(owner_of "$BACKUP_DIR"), not $DAEMON_USER: $BACKUP_DIR"
    fi
    if group_or_world_accessible "$BACKUP_DIR"; then
      fail "backup dir is group/world-accessible (mode $(perm3 "$BACKUP_DIR")); chmod 700 it"
    else
      pass "backup dir mode $(perm3 "$BACKUP_DIR")"
    fi
  fi
fi
if [ -n "$RECIPIENT_FILE" ]; then
  if [ ! -f "$RECIPIENT_FILE" ]; then
    fail "recipient file missing: $RECIPIENT_FILE (backups fail closed without it; provision a PUBLIC age recipient, private key stays off-host)"
  else
    if grep -qi 'AGE-SECRET-KEY\|PRIVATE KEY' "$RECIPIENT_FILE"; then
      fail "recipient file contains a PRIVATE key; this host holds public recipients only"
    elif ! grep -Eq '^(age1|ssh-ed25519 |ssh-rsa )' "$RECIPIENT_FILE"; then
      fail "recipient file has no public recipient line: $RECIPIENT_FILE"
    else
      pass "recipient file holds public recipient(s) only"
    fi
    if group_or_world_writable "$RECIPIENT_FILE"; then
      fail "recipient file is group/world-writable (mode $(perm3 "$RECIPIENT_FILE"))"
    else
      pass "recipient file mode $(perm3 "$RECIPIENT_FILE")"
    fi
    if [ "$(owner_of "$RECIPIENT_FILE")" = "$DAEMON_USER" ]; then
      warn "recipient file is owned by $DAEMON_USER; root-owned 0640 root:$DAEMON_USER is safer (daemon cannot redirect future backups)"
    fi
  fi
fi

# --- unit file ----------------------------------------------------------------
if [ -n "$UNIT_FILE" ]; then
  [ -f "$UNIT_FILE" ] || die "unit file missing: $UNIT_FILE"
  unit_user="$(sed -n 's/^User=//p' "$UNIT_FILE" | head -n 1)"
  case "$unit_user" in
    "") fail "unit has no User= (would run as root): $UNIT_FILE" ;;
    root) fail "unit User=root: $UNIT_FILE" ;;
    "$DAEMON_USER") pass "unit User=$unit_user" ;;
    *) warn "unit User=$unit_user differs from --user $DAEMON_USER" ;;
  esac
  if grep -q '^ProtectSystem=strict' "$UNIT_FILE"; then
    pass "unit ProtectSystem=strict"
  else
    warn "unit has no ProtectSystem=strict"
  fi
  if grep -q '^NoNewPrivileges=true' "$UNIT_FILE"; then
    pass "unit NoNewPrivileges=true"
  else
    warn "unit has no NoNewPrivileges=true"
  fi
  if grep -Eq "^ReadWritePaths=.*$CONFIG_DIR" "$UNIT_FILE"; then
    pass "unit ReadWritePaths includes the config dir"
  else
    warn "unit ReadWritePaths does not mention $CONFIG_DIR (config saves/.db writes would fail under ProtectSystem=strict)"
  fi
fi

echo "PREFLIGHT fails=$FAILS warns=$WARNS user=$DAEMON_USER install=$INSTALL_DIR"
[ "$FAILS" = 0 ] || { echo "PREFLIGHT_FAIL fix the FAIL lines before cutover (nothing was changed)"; exit 1; }
echo "PREFLIGHT_OK layout is ready for a non-root cutover (nothing was changed; cutover itself is a planned maintenance action)"
