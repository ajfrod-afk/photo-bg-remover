#ifndef AppVersion
  #define AppVersion "0.2.1"
#endif
#ifndef ArchLabel
  #define ArchLabel "x64"
#endif
#ifndef InnoArch
  #define InnoArch "x64compatible"
#endif
#ifndef VcArch
  #define VcArch "x64"
#endif
#ifndef DistDir
  #define DistDir "..\..\dist"
#endif

#define AppName "Photo Background Remover"
#define AppExeName "photo-bg-remover.exe"
#define RepoRoot "..\.."

[Setup]
AppId={{8F64E8B2-7A9C-4E12-B1A4-2D9C419E0A77}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} v{#AppVersion}
AppPublisher=Photo Background Remover Contributors
DefaultDirName={autopf}\Photo Background Remover
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
OutputDir={#RepoRoot}\release-artifacts
OutputBaseFilename=PhotoBackgroundRemover-v{#AppVersion}-Windows-{#ArchLabel}-Setup
Compression=lzma2/fast
SolidCompression=no
WizardStyle=modern
ArchitecturesAllowed={#InnoArch}
ArchitecturesInstallIn64BitMode={#InnoArch}
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
UninstallDisplayIcon={app}\{#AppExeName}

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#DistDir}\{#AppExeName}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#DistDir}\DirectML.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#DistDir}\models\birefnet.onnx"; DestDir: "{app}\models"; Flags: ignoreversion nocompression
Source: "{#RepoRoot}\README.md"; DestDir: "{app}"; Flags: ignoreversion
; Optional Microsoft VC++ 2015-2026 Redistributable (bundled automatically by CI builds)
Source: "{#DistDir}\vc_redist.{#VcArch}.exe"; DestDir: "{tmp}"; Flags: deleteafterinstall skipifsourcedoesntexist

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\{#AppExeName}"
Name: "{group}\Uninstall {#AppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExeName}"; Tasks: desktopicon

[Run]
Filename: "{tmp}\vc_redist.{#VcArch}.exe"; Parameters: "/install /quiet /norestart"; Check: NeedsVCRedist; Flags: waituntilterminated skipifdoesntexist; StatusMsg: "Installing Microsoft Visual C++ Runtime..."
Filename: "{app}\{#AppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(AppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent

[Code]
function NeedsVCRedist: Boolean;
var
  Installed: Cardinal;
begin
  Result := True;
  if RegQueryDWordValue(HKLM, 'SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\{#VcArch}', 'Installed', Installed) then
  begin
    if Installed = 1 then
      Result := False;
  end;
end;
