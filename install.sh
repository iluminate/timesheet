#!/bin/sh
# timesheet installer: a single binary, no Node or browser download.
#
#   curl -fsSL https://raw.githubusercontent.com/iluminate/timesheet/main/install.sh | sh
#
# Variables:
#   TIMESHEET_REPO       GitHub repo (default iluminate/timesheet)
#   TIMESHEET_VERSION    tag (default: latest release)
#   TIMESHEET_BIN_DIR    binary destination (default ~/.local/bin)
#   TIMESHEET_HOME       configuration (default ~/.config/timesheet)
#   TIMESHEET_BASE_URL   local URL with the binary (for testing, without GitHub)
#
# Usage: sh install.sh [--uninstall [--purge]]

set -eu

REPO="${TIMESHEET_REPO:-iluminate/timesheet}"
BIN_DIR="${TIMESHEET_BIN_DIR:-$HOME/.local/bin}"
CONFIG_DIR="${TIMESHEET_HOME:-$HOME/.config/timesheet}"
VERSION="${TIMESHEET_VERSION:-latest}"
BASE_URL="${TIMESHEET_BASE_URL:-}"
ASSET="timesheet-linux-x86_64"

say() { printf '%s\n' "$*" >&2; }
ok() { printf 'OK %s\n' "$*" >&2; }
warn() { printf '! %s\n' "$*" >&2; }
die() { printf 'FAIL %s\n' "$*" >&2; exit 1; }

usage() {
  printf 'usage: install.sh [--uninstall [--purge]]\n\n'
  printf '  installs the binary in %s/timesheet\n' "$BIN_DIR"
  printf '  configuration lives in %s\n' "$CONFIG_DIR"
}

uninstall() {
  file="$BIN_DIR/timesheet"
  if [ -f "$file" ]; then
    rm -f "$file"
    ok "removed ($file)"
  else
    say "no binary was present at $file"
  fi

  if [ "${1:-}" = "--purge" ]; then
    rm -rf "$CONFIG_DIR"
    ok "configuration removed ($CONFIG_DIR)"
  else
    say "configuration kept at $CONFIG_DIR (use --purge to delete it)"
  fi
}

case "${1:-}" in
  --uninstall) uninstall "${2:-}"; exit 0 ;;
  -h|--help) usage; exit 0 ;;
esac

[ "$(uname -s)" = "Linux" ] || die "only Linux is supported"
[ "$(uname -m)" = "x86_64" ] || die "only x86_64 is supported"
command -v curl >/dev/null 2>&1 || die "curl is missing"
command -v sha256sum >/dev/null 2>&1 || die "sha256sum is missing (coreutils)"

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
trap 'rm -rf "$TMP"; exit 1' INT TERM

if [ -n "$BASE_URL" ]; then
  URL="$BASE_URL"
elif [ "$VERSION" = "latest" ]; then
  URL="https://github.com/$REPO/releases/latest/download"
else
  URL="https://github.com/$REPO/releases/download/$VERSION"
fi

say "downloading $REPO ($VERSION)"
curl -fsSL --retry 3 --connect-timeout 10 --max-time 300 "$URL/$ASSET" -o "$TMP/$ASSET" \
  || die "could not download $URL/$ASSET"
curl -fsSL --retry 3 --connect-timeout 10 --max-time 300 "$URL/$ASSET.sha256" -o "$TMP/$ASSET.sha256" \
  || die "could not download $URL/$ASSET.sha256"

(cd "$TMP" && sha256sum -c "$ASSET.sha256" >/dev/null 2>&1) \
  || die "invalid checksum; installation cancelled"

chmod 755 "$TMP/$ASSET"
"$TMP/$ASSET" --version >/dev/null || die "the binary does not start"

mkdir -p "$BIN_DIR"
install -m 755 "$TMP/$ASSET" "$BIN_DIR/timesheet"

case ":$PATH:" in
  *":$BIN_DIR:"*) ;;
  *)
    warn "$BIN_DIR is not in PATH"
    say '  add this to your ~/.bashrc:'
    say "    export PATH=\"$BIN_DIR:\$PATH\""
    ;;
esac

ok "installed at $BIN_DIR/timesheet"
if [ -f "$CONFIG_DIR/config.json" ]; then
  say ' next: timesheet'
else
  say ' next: timesheet init'
fi
