#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
mkdir -p "$REPO_ROOT/models"

URL="https://huggingface.co/onnx-community/BiRefNet-ONNX/resolve/main/onnx/model.onnx"
OUT="$REPO_ROOT/models/birefnet.onnx"

echo "Downloading MIT-licensed BiRefNet FP32 ONNX model (~928 MiB)..."
curl -fL --retry 3 -C - -o "$OUT" "$URL"
echo "Saved to $OUT"
