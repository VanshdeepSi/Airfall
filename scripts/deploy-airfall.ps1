param(
    [string]$DeployDir = "",
    [switch]$SkipBuild,
    [switch]$Launch
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $PSScriptRoot
$ClientsDir = Join-Path $RepoRoot "clients"
if (-not $DeployDir) {
    $DeployDir = Join-Path $RepoRoot "dist\Airfall"
}
$SiteFreefall = Join-Path $DeployDir "brain\python\Lib\site-packages\freefall"

Write-Host "==> Stopping running Airfall / legacy brain processes..."
Get-Process -Name "Airfall" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Get-Process -Name "Kestrel" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Get-CimInstance Win32_Process -Filter "Name='python.exe'" -ErrorAction SilentlyContinue |
    Where-Object { $_.CommandLine -like "*freefall.cli serve*" } |
    ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
Start-Sleep -Milliseconds 350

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

Write-Host "==> Copying executables to $DeployDir..."
New-Item -ItemType Directory -Force -Path (Join-Path $DeployDir "bin") | Out-Null
Copy-Item -Force $AirfallExe (Join-Path $DeployDir "Airfall.exe")
Copy-Item -Force $WinClientExe (Join-Path $DeployDir "bin\freefall-windows.exe")

Write-Host "==> Syncing Python brain package to $SiteFreefall..."
if (Test-Path $SiteFreefall) {
    Remove-Item -Recurse -Force $SiteFreefall
}
Copy-Item -Recurse -Force (Join-Path $RepoRoot "src\freefall") $SiteFreefall
Get-ChildItem -Path $SiteFreefall -Recurse -Directory -Filter "__pycache__" -ErrorAction SilentlyContinue |
    Remove-Item -Recurse -Force -ErrorAction SilentlyContinue

Write-Host "==> Copying MediaPipe vision models..."
$ModelsSrc = Join-Path $RepoRoot "assets\airfall\models"
$ModelsDst = Join-Path $DeployDir "assets\airfall\models"
if (Test-Path $ModelsSrc) {
    New-Item -ItemType Directory -Force -Path $ModelsDst | Out-Null
    Copy-Item -Force (Join-Path $ModelsSrc "*") $ModelsDst
}

Write-Host "==> Updating Start Menu & Desktop shortcuts for Airfall..."
$Wsh = New-Object -ComObject WScript.Shell
$StartPrograms = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs"
$DesktopDir = [Environment]::GetFolderPath("Desktop")
$TargetExe = Join-Path $DeployDir "Airfall.exe"
foreach ($dir in @($StartPrograms, $DesktopDir)) {
    if (Test-Path $dir) {
        Get-ChildItem -Path $dir -Filter "*Kestrel*.lnk" -ErrorAction SilentlyContinue | Remove-Item -Force -ErrorAction SilentlyContinue
        $lnkPath = Join-Path $dir "Airfall.lnk"
        $sc = $Wsh.CreateShortcut($lnkPath)
        $sc.TargetPath = $TargetExe
        $sc.WorkingDirectory = $DeployDir
        $sc.IconLocation = "$TargetExe,0"
        $sc.Description = "Airfall - Real-Time Voice & Screen Desktop Agent"
        $sc.Save()
    }
}
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public class AirfallShellNotify {
    [DllImport("shell32.dll")]
    public static extern void SHChangeNotify(int wEventId, uint uFlags, IntPtr dwItem1, IntPtr dwItem2);
}
'@ -ErrorAction SilentlyContinue
[AirfallShellNotify]::SHChangeNotify(0x08000000, 0, [IntPtr]::Zero, [IntPtr]::Zero)

Write-Host "==> Running Airfall --self-test..."
$stProc = Start-Process -FilePath $TargetExe -ArgumentList "--self-test" -Wait -PassThru -NoNewWindow
if ($stProc.ExitCode -ne 0) {
    throw "Airfall.exe --self-test failed with exit code $($stProc.ExitCode)"
}

$vi = (Get-Item (Join-Path $DeployDir "Airfall.exe")).VersionInfo
Write-Host ("==> VersionInfo: ProductName={0} | FileDescription={1} | FileVersion={2}" -f $vi.ProductName, $vi.FileDescription, $vi.FileVersion)

if ($Launch) {
    Write-Host "==> Launching Airfall.exe..."
    Start-Process -FilePath (Join-Path $DeployDir "Airfall.exe")
}
Write-Host "DEPLOY COMPLETE."
