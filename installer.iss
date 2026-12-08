; Inno Setup Script for Dokumentasi Gambar Generator (100% Pure Rust Edition)
; ============================================================================

#define MyAppName "Dokumentasi Gambar Generator"
#define MyAppVersion "1.0.1"
#define MyAppPublisher "Antigravity"
#define MyAppExeName "AutoDocxGenerator.exe"

[Setup]
AppId={{8B2C4F67-9A1D-4E38-B578-901D2C5E8F3D}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
DefaultDirName={autopf}\{#MyAppName}
DefaultGroupName={#MyAppName}
SetupIconFile=app_icon.ico
UninstallDisplayIcon={app}\{#MyAppExeName}
AllowNoIcons=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=setup_output
OutputBaseFilename=DokumentasiGambarGenerator-v{#MyAppVersion}-Setup
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "contextmenu"; Description: "Daftarkan menu klik-kanan di Windows Explorer (Context Menu)"

[Files]
Source: "publish\{#MyAppExeName}"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"
Name: "{group}\Registrasi Context Menu"; Filename: "{app}\{#MyAppExeName}"; Parameters: "--register-context-menu"
Name: "{group}\Hapus Context Menu"; Filename: "{app}\{#MyAppExeName}"; Parameters: "--unregister-context-menu"
Name: "{group}\{cm:UninstallProgram,{#MyAppName}}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#MyAppExeName}"; Parameters: "--register-context-menu"; Tasks: contextmenu; Flags: runhidden
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(MyAppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{app}\{#MyAppExeName}"; Parameters: "--unregister-context-menu"; Flags: runhidden; RunOnceId: "UnregisterContextMenu"
