#!/bin/sh
# BridgeDeck one-line installer for macOS / Linux.
#
#   curl -fsSL https://raw.githubusercontent.com/iorl566/bridgedeck/main/install-online.sh | sh
#
# Optional environment:
#   BRIDGEDECK_DEST=/opt/bridgedeck   install directory
#   BRIDGEDECK_VERSION=0.5.3          pin a release instead of choosing automatically
#
# Resolution: prefer the newest stable release with a matching Rust single-binary
# package BridgeDeck-exe-<version>-<os>-<arch>.tar.gz (0.5.3+ for Linux x64 and
# macOS arm64). For platforms without a Rust package (for example Linux arm64 or
# macOS x64 when only a 0.5.0 Node portable package exists), fall back to
# BridgeDeck-cli-<version>-<os>-<arch>.tar.gz and its install.sh.
set -eu

REPO=${BRIDGEDECK_REPO:-iorl566/bridgedeck}
API="https://api.github.com/repos/$REPO/releases"

OS=$(uname -s | tr '[:upper:]' '[:lower:]')
case "$(uname -m)" in
  arm64|aarch64) ARCH=arm64 ;;
  x86_64|amd64) ARCH=x64 ;;
  *) echo "unsupported architecture: $(uname -m)" >&2; exit 1 ;;
esac
case "$OS" in
  darwin|linux) ;;
  *) echo "unsupported OS: $OS" >&2; exit 1 ;;
esac

WORK=$(mktemp -d "${TMPDIR:-/tmp}/bridgedeck-install.XXXXXX")
trap 'rm -rf "$WORK"' EXIT
JSON="$WORK/release.json"

# Extract a matching asset URL from one release JSON document.
exe_url() {
  tr ',' '\n' < "$1" \
    | grep -o '"browser_download_url"[^"]*"[^"]*"' \
    | sed 's/.*"\([A-Za-z][A-Za-z0-9+.-]*:\/\/[^"]*\)"/\1/' \
    | grep "BridgeDeck-exe-.*-${OS}-${ARCH}\.tar\.gz" \
    | head -n 1
}

cli_url() {
  tr ',' '\n' < "$1" \
    | grep -o '"browser_download_url"[^"]*"[^"]*"' \
    | sed 's/.*"\([A-Za-z][A-Za-z0-9+.-]*:\/\/[^"]*\)"/\1/' \
    | grep "BridgeDeck-cli-.*-${OS}-${ARCH}\.tar\.gz" \
    | head -n 1
}

TAG=''
URL=''
KIND=''
DOWNLOADED=0
DOWNLOAD_BASE="https://github.com/$REPO/releases/download"
# Try direct asset URLs for a known tag without the GitHub API (avoids anonymous 403/rate-limit on shared runners).
direct_pinned() {
  tag="$1"
  version="${tag#v}"
  if curl -fsSL "$DOWNLOAD_BASE/$tag/BridgeDeck-exe-${version}-${OS}-${ARCH}.tar.gz" -o "$WORK/pkg.tar.gz"; then
    URL="$DOWNLOAD_BASE/$tag/BridgeDeck-exe-${version}-${OS}-${ARCH}.tar.gz"; KIND=exe; DOWNLOADED=1; return 0
  fi
  if curl -fsSL "$DOWNLOAD_BASE/$tag/BridgeDeck-cli-${version}-${OS}-${ARCH}.tar.gz" -o "$WORK/pkg.tar.gz"; then
    URL="$DOWNLOAD_BASE/$tag/BridgeDeck-cli-${version}-${OS}-${ARCH}.tar.gz"; KIND=cli; DOWNLOADED=1; return 0
  fi
  return 1
}
if [ -n "${BRIDGEDECK_VERSION:-}" ]; then
  TAG="v${BRIDGEDECK_VERSION}"
  echo "[bridge] resolving pinned release $TAG for $OS-$ARCH..."
  if ! direct_pinned "$TAG"; then
    echo "release $TAG has no $OS-$ARCH exe or CLI asset (or download failed)" >&2
    exit 1
  fi
else
  echo "[bridge] resolving newest release with a $OS-$ARCH Rust exe or CLI package..."
  if curl -fsSL "$API?per_page=50" -o "$WORK/releases.json"; then
    TAGS=$(grep -o '"tag_name"[[:space:]]*:[[:space:]]*"[^"]*"' "$WORK/releases.json" \
      | sed 's/.*"\([^"]*\)"$/\1/')
    for candidate in $TAGS; do
      # Releases are newest-first; only stable vX.Y.Z tags are candidates (skip prereleases/other tags).
      echo "$candidate" | grep -Eq '^v[0-9]+\.[0-9]+\.[0-9]+$' || continue
      echo "[bridge] checking $candidate..."
      if direct_pinned "$candidate"; then TAG="$candidate"; break; fi
      echo "[bridge] no $OS-$ARCH exe or CLI asset in $candidate; trying next" >&2
    done
    [ -n "$TAG" ] || { echo "no release with a $OS-$ARCH exe or CLI asset found" >&2; exit 1; }
  else
    echo "[bridge] GitHub API unavailable; resolving releases/latest via redirect..." >&2
    TAG=$(curl -fsSLI "https://github.com/$REPO/releases/latest" \
      | tr -d '\r' | awk 'tolower($1)=="location:"{print $2}' | sed 's#.*/tag/##' | tail -n 1)
    [ -n "$TAG" ] || { echo "could not resolve latest release" >&2; exit 1; }
    direct_pinned "$TAG" || { echo "latest release $TAG has no $OS-$ARCH exe or CLI asset" >&2; exit 1; }
  fi
fi

echo "[bridge] using release $TAG ($KIND) for $OS-$ARCH"
echo "[bridge] downloading $URL"
if [ "$DOWNLOADED" != 1 ]; then
  curl -fsSL "$URL" -o "$WORK/pkg.tar.gz"
fi
tar -xzf "$WORK/pkg.tar.gz" -C "$WORK"

if [ "$KIND" = exe ]; then
  BIN=$(find "$WORK" -name bridge -type f | head -n 1)
  [ -n "$BIN" ] || { echo 'bridge binary missing in Rust package' >&2; exit 1; }
  DEST=${BRIDGEDECK_DEST:-"$HOME/.local/bin"}
  mkdir -p "$DEST"
  echo "[bridge] installing single binary to $DEST/bridge..."
  cp "$BIN" "$DEST/bridge"
  chmod 755 "$DEST/bridge"
  "$DEST/bridge" --version
  case ":${PATH}:" in
    *":$DEST:"*) ;;
    *) echo "[bridge] add $DEST to PATH: export PATH=\"$DEST:\$PATH\"" ;;
  esac
  echo "[bridge] done. Run: bridge --version"
else
  INSTALLER=$(find "$WORK" -name install.sh -type f | head -n 1)
  [ -n "$INSTALLER" ] || { echo 'install.sh missing in package' >&2; exit 1; }
  echo "[bridge] installing portable CLI package..."
  if [ -n "${BRIDGEDECK_DEST:-}" ]; then
    sh "$INSTALLER" --dest "$BRIDGEDECK_DEST" --add-to-path
  else
    sh "$INSTALLER" --add-to-path
  fi
  echo "[bridge] verifying..."
  if command -v bridge >/dev/null 2>&1; then
    bridge status || true
  else
    echo "bridge is installed but not on PATH yet; open a new terminal and run: bridge status"
  fi
fi
