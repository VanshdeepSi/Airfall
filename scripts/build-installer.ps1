param(
    [string]$Version = "2.0.2",
    [string]$OutDir = "",
    [string]$PythonDir = "",
    [switch]$SkipBuild
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $PSScriptRoot
if (-not $OutDir) {
    $OutDir = Join-Path $RepoRoot "dist"
}
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

$IsccCandidates = @(
    (Get-Command "ISCC.exe" -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source -ErrorAction SilentlyContinue),
    (Join-Path ${env:ProgramFiles(x86)} "Inno Setup 6\ISCC.exe"),
    (Join-Path ${env:ProgramFiles} "Inno Setup 6\ISCC.exe"),
    (Join-Path ${env:LOCALAPPDATA} "Programs\Inno Setup 6\ISCC.exe")
) | Where-Object { $_ -and (Test-Path $_) }

$Iscc = $IsccCandidates | Select-Object -First 1
if (-not $Iscc) {
    throw "Inno Setup 6 compiler (ISCC.exe) not found. Install via: winget install --id JRSoftware.InnoSetup -e"
}

Write-Host "==> Staging Airfall release payload via package-release.ps1..."
$PkgScript = Join-Path $PSScriptRoot "package-release.ps1"
$global:LASTEXITCODE = 0
& $PkgScript -OutDir $OutDir -PythonDir $PythonDir -SkipBuild:$SkipBuild
if (-not $? -or ($null -ne $LASTEXITCODE -and $LASTEXITCODE -ne 0)) {
    throw "package-release.ps1 failed with exit code $LASTEXITCODE"
}

$StageDir = Join-Path $OutDir "Airfall-windows-x64"
$StagePy = Join-Path $StageDir "brain\python"
if (Test-Path $StagePy) {
    Write-Host "==> Scrubbing temporary caches and secret files from staged Python brain..."
    Get-ChildItem -Path $StagePy -Recurse -Force -Include ".env", "*.log", "*.tmp" -ErrorAction SilentlyContinue |
        Remove-Item -Force -ErrorAction SilentlyContinue
}

$IssPath = Join-Path $RepoRoot "clients\windows\packaging\AirfallSetup.iss"
Write-Host "==> Compiling Airfall-Setup-$Version.exe with $Iscc..."
& $Iscc "/DAppVersion=$Version" "/DStageDir=$StageDir" "/DOutDir=$OutDir" "/DRepoRoot=$RepoRoot" $IssPath
if ($LASTEXITCODE -ne 0) {
    throw "ISCC.exe failed with exit code $LASTEXITCODE"
}

$ExePath = Join-Path $OutDir "Airfall-Setup-$Version.exe"
$ZipPath = Join-Path $OutDir "Airfall-windows-x64.zip"
if (-not (Test-Path $ExePath)) {
    throw "Missing installer output at $ExePath"
}

$SumPath = Join-Path $OutDir "SHA256SUMS.txt"
$Targets = @(
    $ExePath,
    $ZipPath,
    (Join-Path $StageDir "Airfall.exe"),
    (Join-Path $StageDir "bin\freefall-windows.exe")
) | Where-Object { Test-Path $_ }

$Hashes = $Targets | ForEach-Object {
    $h = Get-FileHash -Path $_ -Algorithm SHA256
    "{0}  {1}" -f $h.Hash.ToLowerInvariant(), (Split-Path -Leaf $_)
}
Set-Content -Path $SumPath -Value $Hashes -Encoding UTF8

Write-Host "==> Built installer cleanly: $ExePath"
Write-Host "==> Updated checksums: $SumPath"
