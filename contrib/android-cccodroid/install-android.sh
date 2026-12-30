#!/bin/sh
# Install Craft Anything CLI on cccodroid (Android, arm64) and hook it into Claude Code.
#
# Why this script exists:
#   Android (targetSdk 30+) SELinux/W^X forbids raw execve() of ELF files or #!
#   scripts stored under the app's private data directory. cccodroid therefore
#   launches every tool through a symlink in `files/loader-bin/<name>` that
#   points at the app's `libccrun.so`; libccrun looks up `$PREFIX/bin/<name>`
#   and starts it (including glibc-interpreter binaries via $PREFIX/glibc).
#
# Usage:
#   sh contrib/android-cccodroid/install-android.sh [version]   # default 0.7.0
#
# Tested on: cccodroid, vivo V2453A (Android 16, arm64), craft-anything 0.7.0.

set -eu

VERSION="${1:-0.7.0}"
REPO="storytold/craft-anything"
ARCH="$(uname -m)"
[ "$ARCH" = "aarch64" ] || { echo "This installer is for arm64 (aarch64); got $ARCH" >&2; exit 1; }

: "${PREFIX:=/data/user/0/cc.codroid/files/usr}"
RUNTIME="${CCAPP_RUNTIME:-/data/user/0/cc.codroid/files}"
LOADER_BIN="$RUNTIME/loader-bin"

# Locate libccrun.so (executable location allowed by SELinux).
LIBCC="${CCAPP_LOADER_RUN:-}"
if [ -z "$LIBCC" ] || [ ! -f "$LIBCC" ]; then
    LIBCC="$(ls -d /data/app/*/cc.codroid-*/lib/arm64/libccrun.so 2>/dev/null | head -n 1 || true)"
fi
[ -n "$LIBCC" ] && [ -f "$LIBCC" ] || { echo "Cannot find libccrun.so; is this cccodroid?" >&2; exit 1; }
[ -d "$LOADER_BIN" ] || { echo "Missing $LOADER_BIN; start cccodroid once first." >&2; exit 1; }

TARBALL="craft-anything-${VERSION}-linux-aarch64.tar.gz"
BASE_URL="https://github.com/${REPO}/releases/download/v${VERSION}"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/craft-anything.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT INT TERM

echo "==> Downloading $TARBALL ($VERSION)"
curl -fsSL --retry 3 -C - "$BASE_URL/$TARBALL" -o "$WORK/$TARBALL"
curl -fsSL --retry 3 "$BASE_URL/SHA256SUMS.txt" -o "$WORK/SHA256SUMS.txt"

echo "==> Verifying SHA256"
EXPECTED="$(grep "  $TARBALL\$" "$WORK/SHA256SUMS.txt" | awk '{print $1}')"
[ -n "$EXPECTED" ] || { echo "No checksum entry for $TARBALL" >&2; exit 1; }
ACTUAL="$(sha256sum "$WORK/$TARBALL" | awk '{print $1}')"
[ "$EXPECTED" = "$ACTUAL" ] || { echo "Checksum mismatch: $ACTUAL != $EXPECTED" >&2; exit 1; }

echo "==> Extracting"
tar -xzf "$WORK/$TARBALL" -C "$WORK"
SRC="$WORK/craft-anything-${VERSION}-linux-aarch64/bin"

echo "==> Installing binaries to $PREFIX/bin"
cp "$SRC/craft-anything-cli" "$PREFIX/bin/craft-anything-cli"
chmod 700 "$PREFIX/bin/craft-anything-cli"
if [ -f "$SRC/craft-anything" ]; then
    cp "$SRC/craft-anything" "$PREFIX/bin/craft-anything"
    chmod 700 "$PREFIX/bin/craft-anything"
fi

echo "==> Linking $LOADER_BIN -> $LIBCC"
for name in craft-anything-cli craft-anything; do
    [ -f "$PREFIX/bin/$name" ] || continue
    ln -sf "$LIBCC" "$LOADER_BIN/$name"
done

# Make sure the freshly linked command is used below.
hash -r 2>/dev/null || true
export PATH="$LOADER_BIN:$PATH"

echo "==> Checking CLI"
craft-anything-cli --version

if command -v claude >/dev/null 2>&1; then
    echo "==> Registering the MCP server with Claude Code"
    craft-anything-cli setup --client claude_code --yes || true
fi

echo "==> Doctor"
craft-anything-cli doctor || true
echo "==> Done. Open a NEW Claude Code session to see the mcp__craft-anything__* tools."
