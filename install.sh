#!/bin/sh
set -eu

REPO="nuevosik/Nobody"
NAME="nobody"

die() {
  printf 'nobody install: %s\n' "$*" >&2
  exit 1
}

need() {
  command -v "$1" >/dev/null 2>&1 || die "missing $1"
}

need uname
need curl
need tar
need install
need mktemp

if [ -n "${NOBODY_INSTALL_DIR:-}" ]; then
  DEST="$NOBODY_INSTALL_DIR"
elif [ -n "${HOME:-}" ]; then
  DEST="${HOME}/.local/bin"
else
  die "HOME is unset; set NOBODY_INSTALL_DIR"
fi

os=$(uname -s)
arch=$(uname -m)
case "$os" in
  Linux) os="linux" ;;
  *) die "unsupported OS: $os (Linux only for now)" ;;
esac
case "$arch" in
  x86_64 | amd64) arch="x86_64" ;;
  *) die "unsupported arch: $arch" ;;
esac

asset="${NAME}-${arch}-unknown-${os}-gnu.tar.gz"
url="https://github.com/${REPO}/releases/latest/download/${asset}"

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT INT HUP

printf 'downloading %s\n' "$url"
curl -fsSL --retry 3 -o "$tmp/${asset}" "$url" || die "download failed (is there a release?)"
sums="sha256sums.txt"
sums_url="https://github.com/${REPO}/releases/latest/download/${sums}"
printf 'downloading %s\n' "$sums_url"
curl -fsSL --retry 3 -o "$tmp/${sums}" "$sums_url" || die "checksum download failed"
if command -v sha256sum >/dev/null 2>&1; then
  (cd "$tmp" && grep " ${asset}$" "${sums}" | sha256sum -c -) || die "checksum verification failed"
elif command -v shasum >/dev/null 2>&1; then
  (cd "$tmp" && grep " ${asset}$" "${sums}" | shasum -a 256 -c -) || die "checksum verification failed"
else
  die "missing sha256sum (or shasum)"
fi
tar -C "$tmp" -xzf "$tmp/${asset}"
[ -f "$tmp/${NAME}" ] || die "archive did not contain ${NAME}"

mkdir -p "$DEST"
install -m 0755 "$tmp/${NAME}" "$DEST/${NAME}"

printf 'installed %s\n' "$DEST/${NAME}"
printf '\nAutostart it from your compositor, e.g.:\n'
printf '  exec-once = nobody   # Hyprland\n'
printf '\nMake sure %s is on PATH, then run:  %s\n' "$DEST" "$NAME"
