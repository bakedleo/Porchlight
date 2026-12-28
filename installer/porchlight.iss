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
AppPublisherURL=https://github.com/bakedleo/Porchlight
AppSupportURL=https://github.com/bakedleo/Porchlight/issues
AppUpdatesURL=https://github.com/bakedleo/Porchlight/releases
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
UninstallDisplayIcon={app}\Porchlight.exe
UninstallDisplayName=Porchlight
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
CloseApplications=force
RestartApplications=no
; the installed LICENSE also has the licences of the libraries, too long for this page
LicenseFile=..\LICENSE

[Messages]
; Inno Setup's own choices and headings, in title case like the app.
LicenseAccepted=I &Accept the Agreement
LicenseNotAccepted=I &Do Not Accept the Agreement
ReadyMemoDir=Destination Location:
ReadyMemoTasks=Additional Tasks:
CloseApplications=&Automatically Close the Applications
DontCloseApplications=&Do Not Close the Applications
YesRadio=&Yes, Restart the Computer Now
NoRadio=&No, I Will Restart the Computer Later

[Tasks]
Name: "startup"; Description: "Start Porchlight When Windows Starts"; GroupDescription: "Options:"
Name: "desktopicon"; Description: "Create a Desktop Shortcut"; GroupDescription: "Options:"; Flags: unchecked

[Files]
Source: "{#SrcDir}\Porchlight.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SrcDir}\libmpv-2.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SrcDir}\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SrcDir}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\Porchlight"; Filename: "{app}\Porchlight.exe"; Comment: "UniFi Protect Alerts"
Name: "{userdesktop}\Porchlight"; Filename: "{app}\Porchlight.exe"; Tasks: desktopicon

[Registry]
; Same value the app writes from Settings > General > Start with Windows.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Porchlight"; ValueData: """{app}\Porchlight.exe"" --autostart"; Tasks: startup; Flags: uninsdeletevalue

[Run]
Filename: "{app}\Porchlight.exe"; Description: "Start Porchlight Now"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{sys}\taskkill.exe"; Parameters: "/IM Porchlight.exe /F"; Flags: runhidden; RunOnceId: "StopPorchlight"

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
