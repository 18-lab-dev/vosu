; Build with scripts/package-release.py package-installer.
[Setup]
AppId={{C16A3E0F-5F43-484A-AB9C-EC13B027D63E}
AppName=vosu
AppVersion={#Version}
AppPublisher=18-LAB
AppPublisherURL=https://github.com/18-lab-dev/vosu
DefaultDirName={localappdata}\Programs\vosu
DefaultGroupName=vosu
DisableDirPage=yes
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
VersionInfoProductName=vosu
SetupIconFile=..\..\assets\icon.ico
UninstallDisplayIcon={app}\vosu.exe
VersionInfoVersion={#VersionCore}.0
VersionInfoProductTextVersion={#Version}
RestartApplications=no
UsePreviousTasks=no

[Tasks]
Name: "login"; Description: "Start vosu when I sign in"; Flags: unchecked

[Files]
Source: "{#BinaryPath}"; DestDir: "{app}"; DestName: "vosu.exe"; Flags: ignoreversion
Source: "{#LicensePath}"; DestDir: "{app}"; DestName: "LICENSE"
Source: "vosu-installed"; DestDir: "{app}"

[Icons]
Name: "{group}\vosu"; Filename: "{app}\vosu.exe"; WorkingDir: "{app}"

[Code]
function RunLoginCommand(Arguments: String): Boolean;
var
  ResultCode: Integer;
begin
  Result := Exec(ExpandConstant('{app}\vosu.exe'), Arguments,
    ExpandConstant('{app}'), SW_HIDE, ewWaitUntilTerminated, ResultCode) and (ResultCode = 0);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and WizardIsTaskSelected('login') then
    if not RunLoginCommand('--installer-start-at-login') then
      SuppressibleMsgBox('Could not enable Start at login. You can enable it in vosu Settings.',
        mbInformation, MB_OK, IDOK);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if (CurUninstallStep = usUninstall) and FileExists(ExpandConstant('{app}\vosu.exe')) then
    if not RunLoginCommand('--installer-remove-login') then
      Log('Could not remove the vosu Start at login entry.');
end;
