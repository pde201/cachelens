param(
    [switch]$Release
)

$ErrorActionPreference = "Stop"

$RootDir = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Set-Location $RootDir

$CargoToml = Get-Content (Join-Path $RootDir "Cargo.toml") -Raw
if ($CargoToml -match '(?m)^version\s*=\s*"([^"]+)"') {
    $Version = $Matches[1]
} else {
    $Version = "0.1.0"
}

$Profile = if ($Release) { "release" } else { "debug" }
$Arch = $env:PROCESSOR_ARCHITECTURE.ToLowerInvariant()
if ($Arch -eq "amd64") { $Arch = "x86_64" }
elseif ($Arch -eq "arm64") { $Arch = "aarch64" }

Write-Host "==> Building cachelens-app & cachelens-cli ($Profile, $Arch)..."
$CargoArgs = @("build", "-p", "cachelens-app", "-p", "cachelens-cli")
if ($Release) {
    $CargoArgs += "--release"
}
& cargo @CargoArgs
if ($LASTEXITCODE -ne 0) {
    exit $LASTEXITCODE
}

$BinDir = Join-Path $RootDir "target\$Profile"
$AppBin = Join-Path $BinDir "cachelens-app.exe"
$CliBin = Join-Path $BinDir "cachelens-cli.exe"
if (-not (Test-Path $AppBin) -or -not (Test-Path $CliBin)) {
    throw "Expected built binaries missing under $BinDir"
}

$StageName = "cachelens-$Version-windows-$Arch"
$DistDir = Join-Path $RootDir "dist"
$StageDir = Join-Path $DistDir $StageName
if (Test-Path $StageDir) {
    Remove-Item -Recurse -Force $StageDir
}
New-Item -ItemType Directory -Force -Path $StageDir | Out-Null

Copy-Item $AppBin (Join-Path $StageDir "cachelens-app.exe")
Copy-Item $CliBin (Join-Path $StageDir "cachelens-cli.exe")
Copy-Item (Join-Path $RootDir "LICENSE") (Join-Path $StageDir "LICENSE")
Copy-Item (Join-Path $RootDir "README.md") (Join-Path $StageDir "README.md")

$ZipPath = Join-Path $DistDir "$StageName.zip"
if (Test-Path $ZipPath) {
    Remove-Item -Force $ZipPath
}
Compress-Archive -Path "$StageDir\*" -DestinationPath $ZipPath -Force
Write-Host "Windows bundle ready: $ZipPath"
