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
if [ -n "${BRIDGEDECK_VERSION:-}" ]; then
  TAG="v${BRIDGEDECK_VERSION}"
  echo "[bridge] resolving pinned release $TAG for $OS-$ARCH..."
  if ! curl -fsSL "$API/tags/$TAG" -o "$JSON"; then
    echo "release $TAG not found" >&2
    exit 1
  fi
  URL=$(exe_url "$JSON")
  if [ -n "$URL" ]; then KIND=exe; else URL=$(cli_url "$JSON"); [ -n "$URL" ] && KIND=cli; fi
  [ -n "$URL" ] || { echo "no $OS-$ARCH exe or CLI asset in release $TAG" >&2; exit 1; }
else
  echo "[bridge] resolving newest release with a $OS-$ARCH Rust exe or CLI package..."
  curl -fsSL "$API?per_page=50" -o "$WORK/releases.json"
  TAGS=$(grep -o '"tag_name"[[:space:]]*:[[:space:]]*"[^"]*"' "$WORK/releases.json" \
    | sed 's/.*"\([^"]*\)"$/\1/')
  for candidate in $TAGS; do
    # Releases are newest-first; only stable vX.Y.Z tags are candidates (skip prereleases/other tags).
    echo "$candidate" | grep -Eq '^v[0-9]+\.[0-9]+\.[0-9]+$' || continue
    echo "[bridge] checking $candidate..."
    if ! curl -fsSL "$API/tags/$candidate" -o "$JSON"; then
      echo "[bridge] could not read release $candidate; skipping" >&2
      continue
    fi
    URL=$(exe_url "$JSON")
    if [ -n "$URL" ]; then KIND=exe; TAG="$candidate"; break; fi
    URL=$(cli_url "$JSON")
    if [ -n "$URL" ]; then KIND=cli; TAG="$candidate"; break; fi
  done
  [ -n "$URL" ] || { echo "no release with a $OS-$ARCH exe or CLI asset found" >&2; exit 1; }
fi

echo "[bridge] using release $TAG ($KIND) for $OS-$ARCH"
echo "[bridge] downloading $URL"
curl -fsSL "$URL" -o "$WORK/pkg.tar.gz"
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
