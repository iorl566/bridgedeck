#!/bin/sh
# BridgeDeck one-line installer for macOS / Linux.
#
#   curl -fsSL https://raw.githubusercontent.com/iorl566/bridgedeck/main/install-online.sh | sh
#
# Optional environment:
#   BRIDGEDECK_DEST=/opt/bridgedeck   install directory
#   BRIDGEDECK_VERSION=0.5.0          pin a release instead of choosing automatically
#
# Resolution: the newest stable release that actually contains a matching
# BridgeDeck-cli-<version>-<os>-<arch>.tar.gz portable package is used. A release
# without one (for example an exe-only Windows release) is skipped, and the
# download/build/install logic below stays unchanged.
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

# Extract the platform CLI package URL from one release JSON document.
cli_url() {
  tr ',' '\n' < "$1" \
    | grep -o '"browser_download_url"[^"]*"[^"]*"' \
    | sed 's/.*"\([A-Za-z][A-Za-z0-9+.-]*:\/\/[^"]*\)"/\1/' \
    | grep "BridgeDeck-cli-.*-${OS}-${ARCH}\.tar\.gz" \
    | head -n 1
}

TAG=''
URL=''
if [ -n "${BRIDGEDECK_VERSION:-}" ]; then
  TAG="v${BRIDGEDECK_VERSION}"
  echo "[bridge] resolving pinned release $TAG for $OS-$ARCH..."
  if ! curl -fsSL "$API/tags/$TAG" -o "$JSON"; then
    echo "release $TAG not found" >&2
    exit 1
  fi
  URL=$(cli_url "$JSON")
  [ -n "$URL" ] || { echo "no $OS-$ARCH CLI asset in release $TAG" >&2; exit 1; }
else
  echo "[bridge] resolving newest release with a $OS-$ARCH CLI package..."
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
    URL=$(cli_url "$JSON")
    if [ -n "$URL" ]; then
      TAG="$candidate"
      break
    fi
  done
  [ -n "$URL" ] || { echo "no release with a $OS-$ARCH CLI asset found" >&2; exit 1; }
fi

echo "[bridge] using release $TAG for $OS-$ARCH"
echo "[bridge] downloading $URL"
curl -fsSL "$URL" -o "$WORK/pkg.tar.gz"
tar -xzf "$WORK/pkg.tar.gz" -C "$WORK"
INSTALLER=$(find "$WORK" -name install.sh -type f | head -n 1)
[ -n "$INSTALLER" ] || { echo 'install.sh missing in package' >&2; exit 1; }

echo "[bridge] installing..."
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
