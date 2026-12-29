; Makes nothing but the uninstaller program (unins000.exe) that porchlight.iss would install, so
; the update zip can carry it. tools/release.ps1 runs this on the build PC: no files, no shortcuts,
; no registry entry.
#ifndef AppVer
  #define AppVer "0.0.0"
#endif
#ifndef FileVer
  #define FileVer "0.0.0"
#endif
#ifndef OutDir
  #define OutDir "..\dist"
#endif

[Setup]
AppId=PorchlightUninstallerBuild
AppName=Porchlight
AppVersion={#AppVer}
AppPublisher=Zehner Software
VersionInfoVersion={#FileVer}
DefaultDirName={tmp}\porchlight-uninstaller
CreateUninstallRegKey=no
PrivilegesRequired=lowest
DisableProgramGroupPage=yes
OutputDir={#OutDir}
OutputBaseFilename=uninstaller-build
SetupIconFile=..\assets\porchlight.ico
WizardStyle=modern dynamic
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
