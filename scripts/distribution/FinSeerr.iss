; Private Windows x64 installer definition for FinSeerr (Inno Setup 6).
; Invoked by scripts/distribution/build-windows-installer.ps1; do not edit app identity.

#ifndef AppVersion
  #error "AppVersion must be passed via /DAppVersion=X.Y.Z"
#endif
#ifndef AppPublisher
  #define AppPublisher "FinSeerr"
#endif
#ifndef PayloadExe
  #error "PayloadExe must be passed via /DPayloadExe=..."
#endif
#ifndef LicensesDir
  #error "LicensesDir must be passed via /DLicensesDir=..."
#endif
#ifndef SetupIcon
  #error "SetupIcon must be passed via /DSetupIcon=..."
#endif
#ifndef OutputDir
  #error "OutputDir must be passed via /DOutputDir=..."
#endif
#ifndef OutputBaseFilename
  #error "OutputBaseFilename must be passed via /DOutputBaseFilename=..."
#endif
#ifndef EnableSigning
  #define EnableSigning "1"
#endif

[Setup]
; Permanent product identity matching AppIdentity::uniform("com.1ps3.finseerr") in app/src/main.rs.
AppId=com.1ps3.finseerr
AppName=FinSeerr
AppVersion={#AppVersion}
AppVerName=FinSeerr {#AppVersion}
AppPublisher={#AppPublisher}
DefaultDirName={autopf}\FinSeerr
DefaultGroupName=FinSeerr
DisableProgramGroupPage=yes
AllowNoIcons=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
OutputDir={#OutputDir}
OutputBaseFilename={#OutputBaseFilename}
SetupIconFile={#SetupIcon}
UninstallDisplayIcon={app}\FinSeerr.exe
UninstallDisplayName=FinSeerr
Compression=lzma2/normal
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
CloseApplicationsFilter=FinSeerr.exe
RestartApplications=no
VersionInfoVersion={#AppVersion}.0
VersionInfoProductName=FinSeerr
VersionInfoProductVersion={#AppVersion}
VersionInfoDescription=FinSeerr Installer
VersionInfoOriginalFileName={#OutputBaseFilename}.exe
#if EnableSigning == "1"
; Signs both the embedded uninstaller (unins000.exe) and the final installer executable
; via the /Sfinseerr=... command supplied by build-windows-installer.ps1.
SignTool=finseerr
SignedUninstaller=yes
#endif

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#PayloadExe}"; DestDir: "{app}"; DestName: "FinSeerr.exe"; Flags: ignoreversion
Source: "{#LicensesDir}\*"; DestDir: "{app}\licenses"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\FinSeerr"; Filename: "{app}\FinSeerr.exe"; AppUserModelID: "com.1ps3.finseerr"
Name: "{autodesktop}\FinSeerr"; Filename: "{app}\FinSeerr.exe"; Tasks: desktopicon; AppUserModelID: "com.1ps3.finseerr"

[Run]
Filename: "{app}\FinSeerr.exe"; Description: "{cm:LaunchProgram,FinSeerr}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
; Remove only the unpacked portable runtime cache (libmpv, yt-dlp, Deno, notices).
; Preserve user preferences, window placement, and Ticket Book under {localappdata}\com.1ps3.finseerr.
Type: filesandordirs; Name: "{localappdata}\com.1ps3.finseerr\runtime"
