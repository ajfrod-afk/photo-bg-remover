$ErrorActionPreference = "Stop"
$RepoRoot = (Resolve-Path "$PSScriptRoot\..").Path
$ModelsDir = "$RepoRoot\models"
$Target = "$ModelsDir\birefnet.onnx"
$Url = "https://huggingface.co/onnx-community/BiRefNet-ONNX/resolve/main/onnx/model.onnx"

New-Item -ItemType Directory -Force -Path $ModelsDir | Out-Null
Write-Host "Downloading MIT-licensed BiRefNet FP32 ONNX model (~928 MiB)..."
curl.exe -fL --retry 3 -C - -o $Target $Url
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
Write-Host "Saved to $Target"
