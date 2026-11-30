#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"

VERSION="${1:-$(sed -n 's/^version = "\([^"]*\)"/\1/p' "$REPO_ROOT/Cargo.toml" | head -n 1)}"
DEB_ARCH="${2:-$(dpkg --print-architecture)}"

BIN_DIR="$REPO_ROOT/target/release"
BIN_PATH="$BIN_DIR/photo-bg-remover"
MODEL_PATH="$REPO_ROOT/models/birefnet.onnx"
OUT_DIR="$REPO_ROOT/release-artifacts"
PKG_DIR="$REPO_ROOT/target/deb-pkg"

if [[ ! -f "$BIN_PATH" ]]; then
  echo "Missing release binary at $BIN_PATH" >&2
  exit 1
fi
if [[ ! -f "$MODEL_PATH" ]]; then
  echo "Missing offline model at $MODEL_PATH" >&2
  exit 1
fi

rm -rf "$PKG_DIR"
mkdir -p "$PKG_DIR/DEBIAN" \
  "$PKG_DIR/usr/bin" \
  "$PKG_DIR/usr/lib/photo-bg-remover" \
  "$PKG_DIR/usr/share/photo-bg-remover/models" \
  "$PKG_DIR/usr/share/applications" \
  "$OUT_DIR"

cp "$BIN_PATH" "$PKG_DIR/usr/lib/photo-bg-remover/photo-bg-remover"
chmod 0755 "$PKG_DIR/usr/lib/photo-bg-remover/photo-bg-remover"

shopt -s nullglob
SOLIBS=("$BIN_DIR"/libonnxruntime*.so*)
if [[ ${#SOLIBS[@]} -gt 0 ]]; then
  cp -a "${SOLIBS[@]}" "$PKG_DIR/usr/lib/photo-bg-remover/"
fi
shopt -u nullglob

ln -s "../lib/photo-bg-remover/photo-bg-remover" "$PKG_DIR/usr/bin/photo-bg-remover"
cp "$MODEL_PATH" "$PKG_DIR/usr/share/photo-bg-remover/models/birefnet.onnx"
chmod 0644 "$PKG_DIR/usr/share/photo-bg-remover/models/birefnet.onnx"

cat > "$PKG_DIR/usr/share/applications/photo-bg-remover.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Photo Background Remover
Comment=Offline AI photo background removal powered by BiRefNet
Exec=/usr/bin/photo-bg-remover
Terminal=false
Categories=Graphics;Photography;
EOF

INSTALLED_KB=$(du -sk "$PKG_DIR/usr" | awk '{print $1}')

cat > "$PKG_DIR/DEBIAN/control" <<EOF
Package: photo-bg-remover
Version: ${VERSION}
Section: graphics
Priority: optional
Architecture: ${DEB_ARCH}
Installed-Size: ${INSTALLED_KB}
Depends: libc6, libgcc-s1, libstdc++6, libx11-6, libxcb1, libxkbcommon0, libfontconfig1, libegl1 | libvulkan1, xdg-utils
Maintainer: Photo Background Remover Contributors
Description: Offline on-device photo background removal desktop app
 Pure Rust desktop application using BiRefNet ONNX for offline single-photo
 and batch background removal without network access.
EOF

DEB_OUT="$OUT_DIR/PhotoBackgroundRemover-v${VERSION}-Linux-${DEB_ARCH}.deb"
dpkg-deb --build --root-owner-group "$PKG_DIR" "$DEB_OUT"
echo "Created Debian/Ubuntu installer: $DEB_OUT"
