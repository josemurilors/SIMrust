; Instalador de teste. Gerar com:
;   cargo build --release
;   iscc installer\simrust.iss
; Não leva nenhuma DLL: o programa usa as do SIM Next instalado.

#define Versao "0.2.0"

[Setup]
AppId={{7B0F3C52-9D4A-4E61-A8C7-2F5E91D6B3A4}
AppName=SimRust
AppVersion={#Versao}
DefaultDirName={autopf}\SimRust
DisableProgramGroupPage=yes
; instala só para o usuário atual, sem pedir administrador
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
SetupIconFile=..\icons\simrust\windows\simrust.ico
UninstallDisplayIcon={app}\simrust.exe
OutputDir=..\dist
OutputBaseFilename=SimRust-Setup-{#Versao}
Compression=lzma2
SolidCompression=yes
WizardStyle=modern

[Languages]
Name: "ptbr"; MessagesFile: "compiler:Languages\BrazilianPortuguese.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Files]
Source: "..\target\release\simrust.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\SimRust"; Filename: "{app}\simrust.exe"
Name: "{autodesktop}\SimRust"; Filename: "{app}\simrust.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\simrust.exe"; Description: "{cm:LaunchProgram,SimRust}"; Flags: nowait postinstall skipifsilent

[Code]
function InitializeSetup: Boolean;
begin
  Result := True;
  // mesmo caminho fixo de SDK_DIR em src\sdk.rs
  if not FileExists(ExpandConstant('{commonpf64}\Intelbras\SIMNext\SIM Next\dhnetsdk.dll')) then
    SuppressibleMsgBox('O SIM Next não foi encontrado. O SimRust usa as DLLs dele e só funciona com o SIM Next instalado.',
      mbInformation, MB_OK, IDOK);
end;
