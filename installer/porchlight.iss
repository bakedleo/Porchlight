; Porchlight per-user installer (Inno Setup 6). Built by tools/release.ps1:
;   ISCC.exe /DAppVer=1.0.0 /DSrcDir=..\dist\stage /DOutDir=..\dist installer\porchlight.iss
; No admin rights: installs to %LocalAppData%\Programs\Porchlight.

#ifndef AppVer
  #define AppVer "0.0.0"
#endif
#ifndef FileVer
  #define FileVer "0.0.0"
#endif
#ifndef SrcDir
  #define SrcDir "..\dist\stage"
#endif
#ifndef OutDir
  #define OutDir "..\dist"
#endif

[Setup]
AppId={{570646CF-8F56-4BCB-851C-9024A1AB3BB3}
AppName=Porchlight
AppVersion={#AppVer}
AppVerName=Porchlight {#AppVer}
AppPublisher=Zehner Software
AppPublisherURL=https://git.szehner.com/claude/porchlight
AppSupportURL=https://git.szehner.com/claude/porchlight
AppUpdatesURL=https://git.szehner.com/claude/porchlight/releases
VersionInfoVersion={#FileVer}
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=
DefaultDirName={userpf}\Porchlight
DisableProgramGroupPage=yes
DisableDirPage=auto
DefaultGroupName=Porchlight
OutputDir={#OutDir}
OutputBaseFilename=porchlight-setup-x64
SetupIconFile=..\assets\porchlight.ico
UninstallDisplayIcon={app}\porchlight.exe
UninstallDisplayName=Porchlight
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
CloseApplications=force
RestartApplications=no
LicenseFile={#SrcDir}\LICENSE

[Tasks]
Name: "startup"; Description: "Start Porchlight when Windows starts"; GroupDescription: "Options:"
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Options:"; Flags: unchecked

[Files]
Source: "{#SrcDir}\porchlight.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SrcDir}\libmpv-2.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SrcDir}\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SrcDir}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\Porchlight"; Filename: "{app}\porchlight.exe"; Comment: "UniFi Protect alerts"
Name: "{userdesktop}\Porchlight"; Filename: "{app}\porchlight.exe"; Tasks: desktopicon

[Registry]
; Same value the app writes from Settings > About > Start with Windows.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Porchlight"; ValueData: """{app}\porchlight.exe"" --autostart"; Tasks: startup; Flags: uninsdeletevalue

[Run]
Filename: "{app}\porchlight.exe"; Description: "Start Porchlight now"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{sys}\taskkill.exe"; Parameters: "/IM porchlight.exe /F"; Flags: runhidden; RunOnceId: "StopPorchlight"

[UninstallDelete]
Type: filesandordirs; Name: "{app}\*.old"
Type: filesandordirs; Name: "{localappdata}\Porchlight\icons"
Type: dirifempty; Name: "{app}"

[Code]
procedure CurStepChanged(CurStep: TSetupStep);
begin
  // Unticking "start with Windows" on a re-install removes an older entry too.
  if (CurStep = ssPostInstall) and not WizardIsTaskSelected('startup') then
    RegDeleteValue(HKEY_CURRENT_USER, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Porchlight');
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
  begin
    RegDeleteValue(HKEY_CURRENT_USER, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Porchlight');
    if not UninstallSilent then
      if MsgBox('Keep your Porchlight settings (console address, API key, rules, layouts)?' + #13#10 + #13#10 +
                'Choose Yes if you might install Porchlight again.', mbConfirmation, MB_YESNO) = IDNO then
      begin
        DelTree(ExpandConstant('{userappdata}\Porchlight'), True, True, True);
        DelTree(ExpandConstant('{localappdata}\Porchlight'), True, True, True);
      end;
  end;
end;
