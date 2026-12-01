#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"

VERSION="${1:-$(sed -n 's/^version = "\([^"]*\)"/\1/p' "$REPO_ROOT/Cargo.toml" | head -n 1)}"
TARGET_TRIPLE="${2:-}"
ARCH_LABEL="${3:-$(uname -m)}"
if [[ "$ARCH_LABEL" == "x86_64" ]]; then ARCH_LABEL="x64"; fi

if [[ -n "$TARGET_TRIPLE" ]]; then
  BIN_DIR="$REPO_ROOT/target/$TARGET_TRIPLE/release"
else
  BIN_DIR="$REPO_ROOT/target/release"
fi

BIN_PATH="$BIN_DIR/photo-bg-remover"
MODEL_PATH="$REPO_ROOT/models/birefnet.onnx"
OUT_DIR="$REPO_ROOT/release-artifacts"
STAGE_DIR="$REPO_ROOT/target/macos-stage-$ARCH_LABEL"
APP_DIR="$STAGE_DIR/Photo Background Remover.app"

if [[ ! -f "$BIN_PATH" ]]; then
  echo "Missing release binary at $BIN_PATH" >&2
  exit 1
fi
if [[ ! -f "$MODEL_PATH" ]]; then
  echo "Missing offline model at $MODEL_PATH" >&2
  exit 1
fi

rm -rf "$STAGE_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Frameworks" "$APP_DIR/Contents/Resources/models" "$OUT_DIR"

cp "$BIN_PATH" "$APP_DIR/Contents/MacOS/photo-bg-remover"
chmod +x "$APP_DIR/Contents/MacOS/photo-bg-remover"

# Copy ONNX Runtime dylibs (preserving symlinks)
shopt -s nullglob
DYLIBS=("$BIN_DIR"/libonnxruntime*.dylib)
if [[ ${#DYLIBS[@]} -gt 0 ]]; then
  cp -a "${DYLIBS[@]}" "$APP_DIR/Contents/Frameworks/"
fi
shopt -u nullglob

cp "$MODEL_PATH" "$APP_DIR/Contents/Resources/models/birefnet.onnx"

cat > "$APP_DIR/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleExecutable</key>
  <string>photo-bg-remover</string>
  <key>CFBundleIdentifier</key>
  <string>io.github.photo-bg-remover.app</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>Photo Background Remover</string>
  <key>CFBundleDisplayName</key>
  <string>Photo Background Remover</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>${VERSION}</string>
  <key>CFBundleVersion</key>
  <string>${VERSION}</string>
  <key>LSMinimumSystemVersion</key>
  <string>13.4</string>
  <key>NSHighResolutionCapable</key>
  <true/>
</dict>
</plist>
EOF

ln -s /Applications "$STAGE_DIR/Applications"
codesign --force --deep --sign - "$APP_DIR"

DMG_OUT="$OUT_DIR/PhotoBackgroundRemover-v${VERSION}-macOS-${ARCH_LABEL}.dmg"
rm -f "$DMG_OUT"
hdiutil create -volname "Photo Background Remover v${VERSION}" \
  -srcfolder "$STAGE_DIR" \
  -ov -format UDZO \
  "$DMG_OUT"

echo "Created macOS installer: $DMG_OUT"
