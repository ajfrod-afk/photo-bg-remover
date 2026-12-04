#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"

VERSION="${1:-$(sed -n 's/^version = "\([^"]*\)"/\1/p' "$REPO_ROOT/Cargo.toml" | head -n 1)}"
ARCH_LABEL="${2:-$(uname -m)}"
if [[ "$ARCH_LABEL" == "x86_64" ]]; then ARCH_LABEL="x64"; fi
if [[ "$ARCH_LABEL" == "aarch64" ]]; then ARCH_LABEL="arm64"; fi

BIN_DIR="$REPO_ROOT/target/release"
BIN_PATH="$BIN_DIR/photo-bg-remover"
MODEL_PATH="$REPO_ROOT/models/birefnet.onnx"
OUT_DIR="$REPO_ROOT/release-artifacts"
STAGE_NAME="PhotoBackgroundRemover-v${VERSION}-Linux-${ARCH_LABEL}"
STAGE_DIR="$REPO_ROOT/target/$STAGE_NAME"

if [[ ! -f "$BIN_PATH" ]]; then
  echo "Missing release binary at $BIN_PATH" >&2
  exit 1
fi
if [[ ! -f "$MODEL_PATH" ]]; then
  echo "Missing offline model at $MODEL_PATH" >&2
  exit 1
fi

rm -rf "$STAGE_DIR"
mkdir -p "$STAGE_DIR/models" "$OUT_DIR"

cp "$BIN_PATH" "$STAGE_DIR/photo-bg-remover"
chmod 0755 "$STAGE_DIR/photo-bg-remover"
cp "$REPO_ROOT/README.md" "$STAGE_DIR/README.md"

shopt -s nullglob
SOLIBS=("$BIN_DIR"/libonnxruntime*.so*)
if [[ ${#SOLIBS[@]} -gt 0 ]]; then
  cp -a "${SOLIBS[@]}" "$STAGE_DIR/"
fi
shopt -u nullglob

cp "$MODEL_PATH" "$STAGE_DIR/models/birefnet.onnx"

TAR_OUT="$OUT_DIR/${STAGE_NAME}.tar.gz"
tar -czf "$TAR_OUT" -C "$REPO_ROOT/target" "$STAGE_NAME"
echo "Created portable Linux tarball: $TAR_OUT"
