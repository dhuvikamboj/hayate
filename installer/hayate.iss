; Hayate host installer (Inno Setup 6). Build with installer\build.ps1, which compiles the host,
; downloads the two prerequisites into installer\redist and runs ISCC.
#ifndef Version
  #define Version "1.0.0"
#endif

[Setup]
AppId={{6F0B7A4E-2C1D-4B8E-9E55-0A1B2C3D4E5F}
AppName=Hayate host
AppVersion={#Version}
AppPublisher=Hayate
AppPublisherURL=https://github.com/dhuvikamboj/hayate
DefaultDirName={autopf}\Hayate
DefaultGroupName=Hayate
OutputDir=Output
OutputBaseFilename=Hayate-Setup-{#Version}
LicenseFile=..\LICENSE
Compression=lzma2
SolidCompression=yes
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
WizardStyle=modern
UninstallDisplayName=Hayate host
SetupIconFile=hayate.ico

[Tasks]
Name: desktopicon; Description: "Create a desktop shortcut"; Flags: unchecked

[Dirs]
; the host keeps its pairing code (gameremote.key) and settings (gameremote-host.conf) next to the program
Name: "{app}"; Permissions: users-modify

[Files]
Source: "..\server\target\release\server.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\server\target\release\capture.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\ui\target\release\server-ui.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "redist\vc_redist.x64.exe"; DestDir: "{tmp}"; Flags: deleteafterinstall; Check: NeedsVCRedist
Source: "redist\ViGEmBus_1.22.0_x64_x86_arm64.exe"; DestDir: "{tmp}"; Flags: deleteafterinstall; Check: NeedsViGEm

[Icons]
Name: "{group}\Hayate host"; Filename: "{app}\server-ui.exe"; WorkingDir: "{app}"
Name: "{group}\Uninstall Hayate host"; Filename: "{uninstallexe}"
Name: "{autodesktop}\Hayate host"; Filename: "{app}\server-ui.exe"; WorkingDir: "{app}"; Tasks: desktopicon

[Run]
Filename: "{tmp}\vc_redist.x64.exe"; Parameters: "/install /quiet /norestart"; StatusMsg: "Installing Microsoft Visual C++ Runtime..."; Flags: waituntilterminated; Check: NeedsVCRedist
; ViGEmBus shows its own short wizard (it may ask for a restart).
Filename: "{tmp}\ViGEmBus_1.22.0_x64_x86_arm64.exe"; StatusMsg: "Installing the ViGEmBus controller driver..."; Flags: waituntilterminated; Check: NeedsViGEm
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall add rule name=""Hayate host"" dir=in action=allow program=""{app}\server.exe"" protocol=UDP enable=yes profile=private,domain"; Flags: runhidden; StatusMsg: "Allowing Hayate through the firewall (private networks)..."
Filename: "{app}\server-ui.exe"; WorkingDir: "{app}"; Description: "Start Hayate host"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""Hayate host"""; Flags: runhidden; RunOnceId: "DelFirewall"

[UninstallDelete]
Type: files; Name: "{app}\gameremote.key"
Type: files; Name: "{app}\gameremote-host.conf"

[Code]
function NeedsVCRedist: Boolean;
var Installed: Cardinal;
begin
  // Visual C++ 2015-2022 x64 runtime registers itself here
  Result := not (RegQueryDWordValue(HKLM64, 'SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\x64', 'Installed', Installed) and (Installed = 1));
end;

function NeedsViGEm: Boolean;
begin
  // the driver's service key exists once ViGEmBus is installed
  Result := not RegKeyExists(HKLM64, 'SYSTEM\CurrentControlSet\Services\ViGEmBus');
end;

function InitializeSetup: Boolean;
begin
  Result := True;
  if not NeedsVCRedist and not NeedsViGEm then
    Log('Prerequisites already present')
  else
    Log('Prerequisites will be installed: VC++=' + IntToStr(Integer(NeedsVCRedist)) + ' ViGEm=' + IntToStr(Integer(NeedsViGEm)));
end;
