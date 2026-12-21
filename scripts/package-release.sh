#!/usr/bin/env bash
# Package a release artifact from an already-built binary + panel/dist.
#
# This script never builds, commits, pushes, uploads, deploys, or restarts
# anything. It only stages files and stamps provenance so a deployed
# binary/www pair can always be traced back to its source:
#
#   <stage>/xrfarm[.exe]        (omitted with --panel-only)
#   <stage>/www/...             panel/dist copied verbatim, plus
#   <stage>/www/.xrfarm-manifest  mode/head/dirty/index-hash stamp
#   <stage>/MANIFEST            version, git head, binary sha256/size,
#                               www file count + index hash
#   <stage>/SHA256SUMS          sha256 of every staged file
#   <stage>/LICENSE, README.md, NOTICE.md, scripts/{backup,verify,
#           install}-*.sh (operator scripts; the systemd templates
#           in docs/systemd/ expect scripts/backup-config.sh here)
#
# A dirty git tree is refused unless --allow-dirty is given, in which case
# the artifact is stamped DEV-DIRTY. Never ship a DEV-DIRTY artifact as a
# release.
#
# Usage:
#   scripts/package-release.sh [--binary PATH] [--panel-dist DIR]
#       [--out DIR] [--name NAME] [--format tar.gz|zip] [--panel-only]
#       [--allow-dirty] [--skip-binary-marker-check]
#
# Defaults: --binary target/release/xrfarm, --panel-dist panel/dist,
# --out dist-release, --name XRFarm-<version>-<os>-<arch>,
# --format tar.gz.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BINARY="$ROOT/target/release/xrfarm"
PANEL_DIST="$ROOT/panel/dist"
OUT_DIR="$ROOT/dist-release"
NAME=""
FORMAT="tar.gz"
PANEL_ONLY=0
ALLOW_DIRTY=0
SKIP_MARKER=0

die() { echo "ERROR: $*" >&2; exit 1; }

while [ $# -gt 0 ]; do
  case "$1" in
    --binary) BINARY="${2:?--binary needs a path}"; shift 2 ;;
    --panel-dist) PANEL_DIST="${2:?--panel-dist needs a dir}"; shift 2 ;;
    --out) OUT_DIR="${2:?--out needs a dir}"; shift 2 ;;
    --name) NAME="${2:?--name needs a value}"; shift 2 ;;
    --format) FORMAT="${2:?--format needs tar.gz or zip}"; shift 2 ;;
    --panel-only) PANEL_ONLY=1; shift ;;
    --allow-dirty) ALLOW_DIRTY=1; shift ;;
    --skip-binary-marker-check) SKIP_MARKER=1; shift ;;
    -h|--help) sed -n '2,29p' "$0"; exit 0 ;;
    *) die "unknown argument: $1" ;;
  esac
done

case "$FORMAT" in
  tar.gz|zip) ;;
  *) die "--format must be tar.gz or zip, got: $FORMAT" ;;
esac

command -v sha256sum >/dev/null || die "sha256sum not found"
[ -d "$PANEL_DIST" ] || die "panel dist missing: $PANEL_DIST (build it: cd panel && trunk build --release)"
[ -f "$PANEL_DIST/index.html" ] || die "panel dist has no index.html: $PANEL_DIST"
# Source maps leak source layout and bloat the bundle; refuse them.
if find "$PANEL_DIST" -name '*.map' -print -quit | grep -q .; then
  die "panel dist contains source maps (*.map); rebuild without them"
fi
# A stale target/ or node_modules inside dist means the wrong dir was given.
for junk in target node_modules; do
  [ ! -e "$PANEL_DIST/$junk" ] || die "panel dist contains $junk/ — wrong directory?"
done
www_files="$(find "$PANEL_DIST" -type f | wc -l | tr -d ' ')"
[ "$www_files" -ge 3 ] || die "panel dist file count too low: $www_files"
# No symlinks or stray hidden files in www: a symlink could point the
# static server outside www/, and hidden files are never Trunk output
# (a stale .xrfarm-manifest from a previous package is re-stamped).
if find "$PANEL_DIST" -type l -print -quit | grep -q .; then
  die "panel dist contains symlinks; refusing to package"
fi
if find "$PANEL_DIST" -name '.*' ! -name '.' ! -name '.xrfarm-manifest' -print -quit | grep -q .; then
  die "panel dist contains hidden files; refusing to package"
fi

BIN_NAME=""
BIN_SIZE=0
BIN_SHA="none-panel-only"
if [ "$PANEL_ONLY" = 0 ]; then
  [ -f "$BINARY" ] || die "binary missing: $BINARY (build: cargo build --release -p xrfarm --features steamkit)"
  BIN_NAME="$(basename "$BINARY")"
  BIN_SIZE="$(wc -c < "$BINARY" | tr -d ' ')"
  [ "$BIN_SIZE" -gt 1000000 ] || die "binary suspiciously small: $BIN_SIZE bytes"
  if [ "$SKIP_MARKER" = 0 ]; then
    # A build without --features steamkit never connects to Steam; it also
    # lacks the internal protocol crate paths. Refuse to package it as a
    # release. Test/dummy binaries may pass --skip-binary-marker-check.
    grep -a -q "crates/protocol/" "$BINARY" \
      || die "binary lacks the steamkit protocol marker (built without --features steamkit?)"
  fi
fi

# --- provenance -------------------------------------------------------------
VERSION="$(sed -n 's/^version = "\([^"]*\)".*/\1/p' "$ROOT/Cargo.toml" | head -n 1)"
[ -n "$VERSION" ] || VERSION="unknown"
GIT_HEAD="unknown"
GIT_DESCRIBE="unknown"
DIRTY="unknown"
if git -C "$ROOT" rev-parse HEAD >/dev/null 2>&1; then
  GIT_HEAD="$(git -C "$ROOT" rev-parse HEAD)"
  GIT_DESCRIBE="$(git -C "$ROOT" describe --tags --always --dirty 2>/dev/null || echo unknown)"
  if [ -n "$(git -C "$ROOT" status --porcelain)" ]; then DIRTY=yes; else DIRTY=no; fi
fi
MODE="RELEASE"
if [ "$DIRTY" = yes ]; then
  if [ "$ALLOW_DIRTY" = 0 ]; then
    die "git tree is dirty; commit first, or pass --allow-dirty for a stamped DEV-DIRTY artifact"
  fi
  MODE="DEV-DIRTY"
fi
[ "$PANEL_ONLY" = 1 ] && MODE="$MODE-PANEL-ONLY"

if [ -z "$NAME" ]; then
  os="$(uname -s | tr '[:upper:]' '[:lower:]')"
  arch="$(uname -m)"
  case "$arch" in x86_64|amd64) arch=x64 ;; aarch64|arm64) arch=arm64 ;; esac
  case "$os" in linux*) os=linux ;; darwin*) os=macos ;; mingw*|msys*|cygwin*) os=windows ;; esac
  NAME="XRFarm-$VERSION-$os-$arch"
  [ "$MODE" != "RELEASE" ] && NAME="$NAME-dev"
fi
case "$NAME" in */*|*..*) die "invalid --name: $NAME" ;; esac

mkdir -p "$OUT_DIR"
STAGE="$(mktemp -d "$OUT_DIR/.stage.XXXXXXXX")"
trap 'rm -rf "$STAGE"' EXIT
mkdir -p "$STAGE/www"
cp -R "$PANEL_DIST/." "$STAGE/www/"
if [ "$PANEL_ONLY" = 0 ]; then
  cp "$BINARY" "$STAGE/$BIN_NAME"
  chmod +x "$STAGE/$BIN_NAME" 2>/dev/null || true
  BIN_SHA="$(sha256sum "$STAGE/$BIN_NAME" | awk '{print $1}')"
fi
for extra in LICENSE README.md docs/NOTICE.md; do
  [ -f "$ROOT/$extra" ] && cp "$ROOT/$extra" "$STAGE/$(basename "$extra")"
done
# Operator scripts ship in the artifact so a release install can back
# up / verify / install without a repo checkout (the systemd backup
# template calls /opt/xrfarm/scripts/backup-config.sh).
mkdir -p "$STAGE/scripts"
for op in backup-config.sh verify-release.sh install-release.sh; do
  [ -f "$ROOT/scripts/$op" ] && cp "$ROOT/scripts/$op" "$STAGE/scripts/$op"
done
chmod +x "$STAGE"/scripts/*.sh 2>/dev/null || true

INDEX_SHA="$(sha256sum "$STAGE/www/index.html" | awk '{print $1}')"
BUILT_UTC="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
# Toolchain provenance: CI passes the pinned versions it installed;
# locally, fall back to whatever is on PATH. "unknown" is honest --
# never guess. Lockfile hashes pin the exact dependency graph.
RUSTC_VERSION="${XRF_RUSTC_VERSION:-$(rustc --version 2>/dev/null || echo unknown)}"
TRUNK_VERSION="${XRF_TRUNK_VERSION:-$(trunk --version 2>/dev/null || echo unknown)}"
lock_sha() { if [ -f "$1" ]; then sha256sum "$1" | awk '{print $1}'; else echo missing; fi; }
CARGO_LOCK_SHA="$(lock_sha "$ROOT/Cargo.lock")"
PANEL_LOCK_SHA="$(lock_sha "$ROOT/panel/Cargo.lock")"
BUILDER="$(uname -s)-$(uname -m)"
# Stamp provenance INTO www so the deployed panel identifies itself even
# when separated from the rest of the artifact.
{
  echo "mode=$MODE"
  echo "version=$VERSION"
  echo "git_head=$GIT_HEAD"
  echo "dirty=$DIRTY"
  echo "built_utc=$BUILT_UTC"
  echo "www_index_sha256=$INDEX_SHA"
  echo "trunk_version=$TRUNK_VERSION"
} > "$STAGE/www/.xrfarm-manifest"
{
  echo "name=$NAME"
  echo "mode=$MODE"
  echo "version=$VERSION"
  echo "git_head=$GIT_HEAD"
  echo "git_describe=$GIT_DESCRIBE"
  echo "dirty=$DIRTY"
  echo "built_utc=$BUILT_UTC"
  echo "binary_name=${BIN_NAME:-none-panel-only}"
  echo "binary_size=$BIN_SIZE"
  echo "binary_sha256=$BIN_SHA"
  echo "www_files=$(find "$STAGE/www" -type f | wc -l | tr -d ' ')"
  echo "www_index_sha256=$INDEX_SHA"
  echo "rustc_version=$RUSTC_VERSION"
  echo "trunk_version=$TRUNK_VERSION"
  echo "builder=$BUILDER"
  echo "cargo_lock_sha256=$CARGO_LOCK_SHA"
  echo "panel_cargo_lock_sha256=$PANEL_LOCK_SHA"
} > "$STAGE/MANIFEST"
(cd "$STAGE" && find . -type f ! -name SHA256SUMS -print0 \
  | sort -z | xargs -0 sha256sum | sed 's|  \./|  |') > "$STAGE/SHA256SUMS"

ARTIFACT="$OUT_DIR/$NAME.$FORMAT"
rm -f "$ARTIFACT" "$ARTIFACT.sha256"
if [ "$FORMAT" = "tar.gz" ]; then
  tar -C "$STAGE" -czf "$ARTIFACT" .
else
  PY="$(command -v python3 || command -v python || true)"
  [ -n "$PY" ] || die "python3 needed for --format zip"
  (cd "$STAGE" && "$PY" -m zipfile -c "$ARTIFACT" .)
fi
(cd "$OUT_DIR" && sha256sum "$(basename "$ARTIFACT")") > "$ARTIFACT.sha256"

echo "ARTIFACT $ARTIFACT"
cat "$STAGE/MANIFEST"
echo "Verify before deploying: scripts/verify-release.sh $ARTIFACT"
echo "This script did not build, upload, deploy, or restart anything."
