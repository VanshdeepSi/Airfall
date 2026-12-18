param(
    [string]$OutDir = "",
    [string]$PythonDir = "",
    [switch]$SkipBuild
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $PSScriptRoot
$ClientsDir = Join-Path $RepoRoot "clients"
if (-not $OutDir) {
    $OutDir = Join-Path $RepoRoot "dist"
}

if (-not $SkipBuild) {
    Write-Host "==> Building release binaries (Airfall.exe + freefall-windows.exe)..."
    Push-Location $ClientsDir
    try {
        cargo build --release --locked -p freefall-windows-app -p freefall-windows
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build failed with exit code $LASTEXITCODE"
        }
    } finally {
        Pop-Location
    }
}

$ReleaseDir = Join-Path $ClientsDir "target\release"
$AirfallExe = Join-Path $ReleaseDir "Airfall.exe"
$WinClientExe = Join-Path $ReleaseDir "freefall-windows.exe"
if (-not (Test-Path $AirfallExe)) { throw "Missing $AirfallExe" }
if (-not (Test-Path $WinClientExe)) { throw "Missing $WinClientExe" }

$StageDir = Join-Path $OutDir "Airfall-windows-x64"
if (Test-Path $StageDir) {
    Remove-Item -Recurse -Force $StageDir
}
New-Item -ItemType Directory -Force -Path $StageDir, (Join-Path $StageDir "bin"), (Join-Path $StageDir "assets") | Out-Null

Copy-Item -Force $AirfallExe (Join-Path $StageDir "Airfall.exe")
Copy-Item -Force $WinClientExe (Join-Path $StageDir "bin\freefall-windows.exe")
Copy-Item -Force (Join-Path $RepoRoot "LICENSE") (Join-Path $StageDir "LICENSE")
Copy-Item -Force (Join-Path $RepoRoot "NOTICE") (Join-Path $StageDir "NOTICE")
Copy-Item -Force (Join-Path $RepoRoot "README.md") (Join-Path $StageDir "README.md")
Copy-Item -Force (Join-Path $RepoRoot "pyproject.toml") (Join-Path $StageDir "pyproject.toml")
Copy-Item -Force (Join-Path $RepoRoot "clients\windows-app\assets\airfall-logo.svg") (Join-Path $StageDir "assets\airfall-logo.svg")
$ModelsSrc = Join-Path $RepoRoot "assets\airfall\models"
if (Test-Path $ModelsSrc) {
    $ModelsDst = Join-Path $StageDir "assets\airfall\models"
    New-Item -ItemType Directory -Force -Path $ModelsDst | Out-Null
    Copy-Item -Force (Join-Path $ModelsSrc "*") $ModelsDst
}

if ($PythonDir -and (Test-Path $PythonDir)) {
    Write-Host "==> Bundling portable Python brain from $PythonDir..."
    $DestPy = Join-Path $StageDir "brain\python"
    Copy-Item -Recurse -Force $PythonDir $DestPy
    $SiteFreefall = Join-Path $DestPy "Lib\site-packages\freefall"
    if (Test-Path $SiteFreefall) {
        Remove-Item -Recurse -Force $SiteFreefall
    }
    Copy-Item -Recurse -Force (Join-Path $RepoRoot "src\freefall") $SiteFreefall
    Get-ChildItem -Path $SiteFreefall -Recurse -Directory -Filter "__pycache__" -ErrorAction SilentlyContinue |
        Remove-Item -Recurse -Force -ErrorAction SilentlyContinue
} else {
    Write-Host "==> Copying Python brain sources (no -PythonDir supplied; users run uv/venv install)..."
    Copy-Item -Recurse -Force (Join-Path $RepoRoot "src") (Join-Path $StageDir "src")
}

$ZipPath = Join-Path $OutDir "Airfall-windows-x64.zip"
if (Test-Path $ZipPath) {
    Remove-Item -Force $ZipPath
}
Write-Host "==> Compressing $ZipPath..."
Compress-Archive -Path $StageDir -DestinationPath $ZipPath -Force

$SumPath = Join-Path $OutDir "SHA256SUMS.txt"
$Hashes = @(
    $ZipPath,
    (Join-Path $StageDir "Airfall.exe"),
    (Join-Path $StageDir "bin\freefall-windows.exe")
) | ForEach-Object {
    $h = Get-FileHash -Path $_ -Algorithm SHA256
    "{0}  {1}" -f $h.Hash.ToLowerInvariant(), (Split-Path -Leaf $_)
}
Set-Content -Path $SumPath -Value $Hashes -Encoding UTF8

Write-Host "==> Packaged cleanly: $ZipPath"
Write-Host "==> Checksums: $SumPath"
