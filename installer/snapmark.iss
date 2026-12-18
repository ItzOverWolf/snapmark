; Snapmark installer (Inno Setup 6+). Build with build.ps1, or:
;   ISCC.exe /DAppVersion=1.0.0 /DSourceExe=path\to\snapmark.exe installer\snapmark.iss
; Installs per-user (no admin prompt) into %LOCALAPPDATA%\Programs\Snapmark.

#define AppName "Snapmark"
#ifndef AppVersion
  #define AppVersion "1.0.0"
#endif
#ifndef SourceExe
  #define SourceExe "..\target\release\snapmark.exe"
#endif

[Setup]
AppId={{8C1F6B2E-5B7A-4E0C-9A51-3F6D2C7E9B14}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppName}
VersionInfoVersion={#AppVersion}
DefaultDirName={localappdata}\Programs\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
OutputDir=..\dist
OutputBaseFilename=Snapmark-Setup-{#AppVersion}
SetupIconFile=..\res\icon.ico
UninstallDisplayIcon={app}\Snapmark.exe
UninstallDisplayName={#AppName}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
CloseApplications=yes
RestartApplications=no

[Tasks]
Name: "startup"; Description: "Start Snapmark when Windows starts"; GroupDescription: "Options:"
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Options:"; Flags: unchecked

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; DestName: "Snapmark.exe"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\Snapmark.exe"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\Snapmark.exe"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Snapmark"; ValueData: """{app}\Snapmark.exe"" --background"; Tasks: startup
; Removed on uninstall even if it was turned on later from Snapmark's own settings.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "Snapmark"; Flags: uninsdeletevalue dontcreatekey

[Run]
Filename: "{app}\Snapmark.exe"; Description: "Start Snapmark now"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{app}\Snapmark.exe"; Parameters: "--quit"; Flags: runhidden waituntilterminated; RunOnceId: "QuitSnapmark"

[Code]
// Close a running copy before files are replaced during an upgrade.
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  ResultCode: Integer;
begin
  if FileExists(ExpandConstant('{app}\Snapmark.exe')) then
    Exec(ExpandConstant('{app}\Snapmark.exe'), '--quit', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Result := '';
end;
