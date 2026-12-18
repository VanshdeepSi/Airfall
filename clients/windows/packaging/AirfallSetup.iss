#ifndef AppVersion
  #define AppVersion "1.0.0"
#endif
#ifndef RepoRoot
  #define RepoRoot "..\..\.."
#endif
#ifndef StageDir
  #define StageDir RepoRoot + "\dist\Airfall-windows-x64"
#endif
#ifndef OutDir
  #define OutDir RepoRoot + "\dist"
#endif

[Setup]
AppId={{8C9B742E-5D12-4F81-9E94-4A77D5704824}
AppName=Airfall
AppVersion={#AppVersion}
AppVerName=Airfall {#AppVersion}
AppPublisher=Airfall Contributors
AppSupportURL=https://github.com/VanshdeepSi/Airfall/issues
AppUpdatesURL=https://github.com/VanshdeepSi/Airfall/releases
DefaultDirName={autopf}\Airfall
DefaultGroupName=Airfall
PrivilegesRequired=lowest
AllowNoIcons=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
LicenseFile={#StageDir}\LICENSE
OutputDir={#OutDir}
OutputBaseFilename=Airfall-Setup-{#AppVersion}
SetupIconFile={#RepoRoot}\clients\windows-app\assets\airfall.ico
UninstallDisplayIcon={app}\Airfall.exe
UninstallDisplayName=Airfall
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
DisableProgramGroupPage=yes
CloseApplications=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"
Name: "autostart"; Description: "Start Airfall automatically when Windows signs in"; GroupDescription: "Startup:"; Flags: unchecked

[Files]
Source: "{#StageDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{group}\Airfall"; Filename: "{app}\Airfall.exe"; IconFilename: "{app}\Airfall.exe"
Name: "{group}\Uninstall Airfall"; Filename: "{uninstallexe}"
Name: "{autodesktop}\Airfall"; Filename: "{app}\Airfall.exe"; IconFilename: "{app}\Airfall.exe"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Airfall"; ValueData: """{app}\Airfall.exe"""; Flags: uninsdeletevalue; Tasks: autostart

[Run]
Filename: "{app}\Airfall.exe"; Description: "{cm:LaunchProgram,Airfall}"; Flags: nowait postinstall skipifsilent

[Code]
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  ResultCode: Integer;
begin
  Exec('taskkill.exe', '/F /IM Airfall.exe /T', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Exec('taskkill.exe', '/F /IM Kestrel.exe /T', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Exec('taskkill.exe', '/F /IM freefall-windows.exe /T', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Result := '';
end;
