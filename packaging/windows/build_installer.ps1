param(
    [switch]$IncludeVcRedist,
    [ValidateSet("x64", "arm64")]
    [string]$ArchLabel = "x64",
    [string]$TargetTriple = ""
)

$ErrorActionPreference = "Stop"
$RepoRoot = (Resolve-Path "$PSScriptRoot\..\..").Path

$ArchConfigs = @{
    "x64"   = @{ Triple = "";                         VcArch = "x64";   InnoArch = "x64compatible"; DistName = "dist" }
    "arm64" = @{ Triple = "aarch64-pc-windows-msvc";  VcArch = "arm64"; InnoArch = "arm64";         DistName = "dist-arm64" }
}
$Config = $ArchConfigs[$ArchLabel]
if (-not $TargetTriple) {
    $TargetTriple = $Config.Triple
}
$VcArch = $Config.VcArch
$InnoArch = $Config.InnoArch

$CargoToml = Get-Content "$RepoRoot\Cargo.toml" -Raw
if ($CargoToml -match '(?m)^version\s*=\s*"([^"]+)"') {
    $Version = $Matches[1]
} else {
    throw "Could not parse version from Cargo.toml"
}

Write-Host "Building Photo Background Remover v$Version for Windows ($ArchLabel)..."
if ($TargetTriple) {
    cargo build --release --target $TargetTriple --manifest-path "$RepoRoot\Cargo.toml"
    $ReleaseDir = "$RepoRoot\target\$TargetTriple\release"
} else {
    cargo build --release --manifest-path "$RepoRoot\Cargo.toml"
    $ReleaseDir = "$RepoRoot\target\release"
}
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$DistDir = "$RepoRoot\$($Config.DistName)"
$ModelsDir = "$DistDir\models"
$OutDir = "$RepoRoot\release-artifacts"
New-Item -ItemType Directory -Force -Path $ModelsDir, $OutDir | Out-Null

Copy-Item "$ReleaseDir\photo-bg-remover.exe" "$DistDir\photo-bg-remover.exe" -Force
Copy-Item "$ReleaseDir\DirectML.dll" "$DistDir\DirectML.dll" -Force

if (-not (Test-Path "$RepoRoot\models\birefnet.onnx")) {
    throw "Missing offline model at $RepoRoot\models\birefnet.onnx"
}
Copy-Item "$RepoRoot\models\birefnet.onnx" "$ModelsDir\birefnet.onnx" -Force

if ($IncludeVcRedist) {
    Write-Host "Downloading Microsoft VC++ $VcArch Redistributable for standalone installer..."
    curl.exe -fL --retry 3 -o "$DistDir\vc_redist.$VcArch.exe" "https://aka.ms/vs/17/release/vc_redist.$VcArch.exe"
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

$PortableZip = "$OutDir\PhotoBackgroundRemover-v$Version-Windows-$ArchLabel-Portable.zip"
if (Test-Path $PortableZip) { Remove-Item $PortableZip -Force }
Write-Host "Creating portable zip: $PortableZip"
tar.exe -a -c -f $PortableZip -C $DistDir photo-bg-remover.exe DirectML.dll models
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$IsccCandidates = @(
    (Get-Command "iscc" -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source -ErrorAction SilentlyContinue),
    "C:\Program Files (x86)\Inno Setup 6\ISCC.exe",
    "C:\Program Files\Inno Setup 6\ISCC.exe"
) | Where-Object { $_ -and (Test-Path $_) }

if ($IsccCandidates.Count -gt 0) {
    $Iscc = $IsccCandidates[0]
    Write-Host "Running Inno Setup ($Iscc) for $ArchLabel..."
    & $Iscc "/DAppVersion=$Version" "/DArchLabel=$ArchLabel" "/DInnoArch=$InnoArch" "/DVcArch=$VcArch" "/DDistDir=$DistDir" "$RepoRoot\packaging\windows\installer.iss"
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    Write-Host "Windows $ArchLabel installer created in $OutDir"
} else {
    Write-Warning "Inno Setup 6 (ISCC.exe) was not found. Portable zip was built at $PortableZip. Install Inno Setup (`winget install JRSoftware.InnoSetup`) and re-run to produce Setup.exe."
}
