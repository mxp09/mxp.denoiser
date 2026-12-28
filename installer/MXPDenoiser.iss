; ============================================================================
;  MXP Denoiser — Instalador Oficial v2.0.0
;
;  Instalador COMPLETO: incluye la app nativa y sus herramientas (FFmpeg shared,
;  ONNX Runtime DirectML + DirectML.dll). No necesita internet salvo para los
;  modelos opcionales de IA que elijas y, solo si falta, WebView2.
;
;  Conserva el mismo AppId que v1.1 para actualizar encima sin duplicar
;  entradas y limpia restos de PyInstaller (_internal) de forma segura.
;
;  Antes de terminar ejecuta --self-test --summary. Si algo esencial falla,
;  informa exactamente qué y revierte la instalación.
;
;  Compilar: lo lanza scripts\release.ps1 (pasa /DAppVersion=...).
; ============================================================================

#ifndef AppVersion
  #define AppVersion "2.0.0"
#endif

#define AppName        "MXP Denoiser"
#define AppPublisher   "MXP Productions"
#define AppExeName     "MXP_Denoiser.exe"
#define AppId          "{{C4D91B58-7A32-4E06-9F1D-6B8E3A2C5D74}"
#define AppUserModelID "tech.mxpsuite.denoiser"

[Setup]
AppId={#AppId}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppPublisher}
AppPublisherURL=https://mxpsuite.tech
VersionInfoVersion={#AppVersion}

; Por usuario: sin pedir administrador ni UAC.
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
DefaultDirName={autopf}\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
UsePreviousAppDir=yes
; Registro nuevo: no hereda borrados peligrosos de instalaciones anteriores.
UninstallLogMode=overwrite

; Windows 10 1809+ (64 bits)
MinVersion=10.0.17763
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible

; Cierra la app si está abierta durante una actualización
CloseApplications=force
RestartApplications=no

OutputDir=..\dist\installer
OutputBaseFilename=MXP_Denoiser_Setup_v{#AppVersion}
SetupIconFile=..\assets\logo.ico
UninstallDisplayIcon={app}\{#AppExeName}
UninstallDisplayName={#AppName}
Compression=lzma2/max
SolidCompression=yes
LZMAUseSeparateProcess=yes
WizardStyle=modern

[Languages]
Name: "spanish"; MessagesFile: "compiler:Languages\Spanish.isl"

[Messages]
spanish.WinVersionTooLowError=MXP Denoiser necesita Windows 10 (versión 1809) o Windows 11, de 64 bits.

[Tasks]
Name: "desktopicon"; Description: "Crear un acceso directo en el escritorio"; GroupDescription: "Accesos directos:"

[InstallDelete]
; Restos de la v1.1 (PyInstaller): solo si detectamos la carpeta _internal y el exe previo.
Type: filesandordirs; Name: "{app}\_internal"; Check: IsLegacy1

[Files]
Source: "..\dist\app\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "..\vendor\MicrosoftEdgeWebview2Setup.exe"; DestDir: "{tmp}"; Flags: deleteafterinstall dontcopy

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\{#AppExeName}"; AppUserModelID: "{#AppUserModelID}"
Name: "{group}\Desinstalar {#AppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExeName}"; Tasks: desktopicon; AppUserModelID: "{#AppUserModelID}"

[Run]
Filename: "{app}\{#AppExeName}"; Description: "Abrir {#AppName}"; Flags: nowait postinstall skipifsilent; Check: InstallSucceeded

[UninstallDelete]
; Solo borra nuestras subcarpetas conocidas y directorios vacíos.
; NUNCA borra {app} entero por si el usuario eligió una carpeta con otros archivos.
; Respeta %APPDATA%\MXPDenoiser y %LOCALAPPDATA%\MXPDenoiser\models.
Type: filesandordirs; Name: "{app}\bin\ffmpeg"
Type: filesandordirs; Name: "{app}\bin\ort"
Type: filesandordirs; Name: "{app}\licencias"
Type: dirifempty; Name: "{app}\bin"
Type: dirifempty; Name: "{app}"

[Code]
var
  DownloadPage: TDownloadWizardPage;
  ModelPage: TInputOptionWizardPage;
  ModelTotal: TNewStaticText;
  ModelUrls, ModelFiles, ModelShas, ModelNames: array[0..3] of String;
  ModelSizes: array[0..3] of Int64;
  ModelAllLast, ModelChanging, InstallAborted: Boolean;
  Problems: String;

function IsLegacy1: Boolean;
begin
  Result := FileExists(ExpandConstant('{app}\{#AppExeName}')) and DirExists(ExpandConstant('{app}\_internal'));
end;

procedure SetModel(I: Integer; Url, FileName, Sha, Name: String; Size: Int64);
begin
  ModelUrls[I] := Url;
  ModelFiles[I] := FileName;
  ModelShas[I] := Sha;
  ModelNames[I] := Name;
  ModelSizes[I] := Size;
end;

function SizeText(Bytes: Int64): String;
begin
  if Bytes >= 1000000000 then
    Result := Format('%.1f GB', [Bytes / 1000000000.0])
  else if Bytes >= 1000000 then
    Result := Format('%.1f MB', [Bytes / 1000000.0])
  else
    Result := Format('%d KB', [Round(Bytes / 1000.0)]);
end;

function ModelsDir: String;
begin
  Result := ExpandConstant('{localappdata}\MXPDenoiser\models');
end;

function ModelInstalled(I: Integer): Boolean;
var
  Size: Int64;
begin
  Result := FileSize64(ModelsDir + '\' + ModelFiles[I], Size) and (Size = ModelSizes[I]);
end;

function SelectedModelBytes: Int64;
var
  I: Integer;
begin
  Result := 0;
  for I := 0 to 3 do
    if ModelPage.Values[I + 1] and not ModelInstalled(I) then
      Result := Result + ModelSizes[I];
end;

procedure ModelsChanged(Sender: TObject);
var
  I: Integer;
  All: Boolean;
  Free, Total: Int64;
begin
  if ModelChanging then exit;
  ModelChanging := True;
  if ModelPage.Values[0] <> ModelAllLast then
    for I := 1 to 4 do ModelPage.Values[I] := ModelPage.Values[0]
  else begin
    All := True;
    for I := 1 to 4 do All := All and ModelPage.Values[I];
    ModelPage.Values[0] := All;
  end;
  ModelAllLast := ModelPage.Values[0];
  ModelChanging := False;
  ModelTotal.Caption := 'A descargar: ' + SizeText(SelectedModelBytes);
  if GetSpaceOnDisk64(ExpandConstant('{localappdata}'), Free, Total) then
    ModelTotal.Caption := ModelTotal.Caption + '   ·   Libre en disco: ' + SizeText(Free);
end;

procedure InitializeWizard;
var
  I: Integer;
  NoModels: Boolean;
begin
  DownloadPage := CreateDownloadPage(
    'Descargando modelos de IA opcionales',
    'Todos los modelos se verifican con SHA-256 antes de instalarse.',
    nil);

  // Hashes verificados en tiempo de compilación (deben coincidir con crates/mxp-audio-core/src/ai_models.rs)
  SetModel(0,
    'https://raw.githubusercontent.com/snakers4/silero-vad/v5.1.2/src/silero_vad/data/silero_vad.onnx',
    'silero_vad.onnx',
    '2623a2953f6ff3d2c1e61740c6cdb7168133479b267dfef114a4a3cc5bdd788f',
    'Silero VAD v5 (Auto-Trim y De-Breath neuronal)',
    2327524);

  SetModel(1,
    'https://huggingface.co/bitsydarel/gtcrn-onnx/resolve/main/gtcrn_simple.onnx',
    'gtcrn_simple.onnx',
    'e77603ac0c23dac3227dd2d7135b3a585cbee2679048aecfa886657d3ae1b534',
    'GTCRN DNS3 (limpieza ultra-rápida 16 kHz)',
    535638);

  SetModel(2,
    'https://huggingface.co/moonbox-dev/MossFormer2_SE_48K-ONNX/resolve/main/int8/model.onnx',
    'mossformer2_se_48k_int8.onnx',
    '127b799c4db86eb756660a83a3bd3005e1544ba2e6bcb417e2005227a6799dce',
    'MossFormer2 SE 48K (calidad estudio + CPU int8)',
    64199222);

  SetModel(3,
    'https://huggingface.co/seanghay/uvr_models/resolve/main/Kim_Vocal_2.onnx',
    'Kim_Vocal_2.onnx',
    'ce74ef3b6a6024ce44211a07be9cf8bc6d87728cc852a68ab34eb8e58cde9c8b',
    'Kim Vocal 2 / UVR MDX-Net (separar voz y música)',
    66759214);

  ModelPage := CreateInputOptionPage(
    wpSelectTasks,
    'Modelos de IA adicionales',
    'Elige qué modelos opcionales descargar (DeepFilterNet3 ya viene integrado).',
    'Opcional: si no marcas ninguno, la app funciona igualmente con DeepFilterNet3 y podrás ' +
    'descargar los demás cuando quieras desde Limpiar voz > Modelos IA.',
    False, False);

  ModelPage.Add('Todos los modelos adicionales (~134 MB)');
  for I := 0 to 3 do
  begin
    if ModelInstalled(I) then
      ModelPage.Add(ModelNames[I] + '   (ya instalado)')
    else
      ModelPage.Add(ModelNames[I] + '   (' + SizeText(ModelSizes[I]) + ')');
  end;

  NoModels := (ExpandConstant('{param:NOMODELS|0}') <> '0');
  // Silero VAD y GTCRN son diminutos (~2.9 MB) — marcados por defecto salvo /NOMODELS.
  ModelPage.Values[1] := (not ModelInstalled(0)) and (not NoModels);
  ModelPage.Values[2] := (not ModelInstalled(1)) and (not NoModels);
  ModelPage.Values[3] := False;
  ModelPage.Values[4] := False;

  ModelPage.CheckListBox.OnClickCheck := @ModelsChanged;
  ModelPage.CheckListBox.Height := ScaleY(120);
  ModelTotal := TNewStaticText.Create(ModelPage);
  ModelTotal.Parent := ModelPage.Surface;
  ModelTotal.Top := ModelPage.CheckListBox.Top + ModelPage.CheckListBox.Height + ScaleY(8);
  ModelTotal.Font.Style := [fsBold];
  ModelAllLast := False;
  ModelsChanged(nil);
end;

function NextButtonClick(CurPageID: Integer): Boolean;
var
  I: Integer;
  Free, Total: Int64;
begin
  Result := True;
  if CurPageID = ModelPage.ID then
  begin
    if GetSpaceOnDisk64(ExpandConstant('{localappdata}'), Free, Total) and
       (Free < SelectedModelBytes + 300000000) then
    begin
      MsgBox('No hay espacio suficiente en disco para los modelos elegidos.' + #13#10 +
             'Necesitas ' + SizeText(SelectedModelBytes + 300000000) +
             ' y hay ' + SizeText(Free) + ' libres.', mbError, MB_OK);
      Result := False;
    end;
  end;

  if CurPageID = wpReady then
  begin
    DownloadPage.Clear;
    for I := 0 to 3 do
      if ModelPage.Values[I + 1] and not ModelInstalled(I) then
        DownloadPage.Add(ModelUrls[I], ModelFiles[I], ModelShas[I]);

    if SelectedModelBytes > 0 then
    begin
      DownloadPage.Show;
      try
        try
          DownloadPage.Download;
        except
          MsgBox('No se pudieron descargar algunos modelos opcionales:' + #13#10 +
                 GetExceptionMessage + #13#10#13#10 +
                 'MXP Denoiser se instalará igualmente con DeepFilterNet3 integrado. ' +
                 'Podrás bajar los modelos luego desde la app.',
                 mbInformation, MB_OK);
        end;
      finally
        DownloadPage.Hide;
      end;
    end;
  end;
end;

function ReadSummary(Path: String): String;
var
  Lines: TArrayOfString;
  I: Integer;
begin
  Result := '';
  if not LoadStringsFromFile(Path, Lines) then
  begin
    Result := '- No se pudo ejecutar la comprobación inicial (¿el antivirus bloqueó MXP Denoiser?)';
    exit;
  end;
  for I := 0 to GetArrayLength(Lines) - 1 do
    if (Trim(Lines[I]) <> '') and (Trim(Lines[I]) <> 'OK') then
      Result := Result + '- ' + Trim(Lines[I]) + #13#10;
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  I, Code: Integer;
  Summary: String;
  Ok: Boolean;
begin
  if CurStep = ssPostInstall then
  begin
    ForceDirectories(ModelsDir);
    for I := 0 to 3 do
      if FileExists(ExpandConstant('{tmp}\') + ModelFiles[I]) and not ModelInstalled(I) then
        if not RenameFile(ExpandConstant('{tmp}\') + ModelFiles[I], ModelsDir + '\' + ModelFiles[I]) then
          CopyFile(ExpandConstant('{tmp}\') + ModelFiles[I], ModelsDir + '\' + ModelFiles[I], False);

    // WebView2: solo se extrae e instala si la propia app detecta que falta o está roto.
    if not Exec(ExpandConstant('{app}\{#AppExeName}'), '--has-webview2', '', SW_HIDE, ewWaitUntilTerminated, Code) or (Code <> 0) then
    begin
      WizardForm.StatusLabel.Caption := 'Instalando Microsoft Edge WebView2...';
      ExtractTemporaryFile('MicrosoftEdgeWebview2Setup.exe');
      Exec(ExpandConstant('{tmp}\MicrosoftEdgeWebview2Setup.exe'), '/silent /install', '', SW_HIDE, ewWaitUntilTerminated, Code);
      Log('WebView2: instalador de Microsoft terminado con código ' + IntToStr(Code));
    end;

    // Autoprueba real antes de dar la instalación por buena.
    WizardForm.StatusLabel.Caption := 'Comprobando que todo funciona en este PC...';
    Summary := ExpandConstant('{tmp}\selftest.txt');
    repeat
      DeleteFile(Summary);
      Ok := Exec(ExpandConstant('{app}\{#AppExeName}'), '--self-test --summary "' + Summary + '"', '',
                 SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 0);
      if Ok then Problems := '' else Problems := ReadSummary(Summary);
    until Ok or WizardSilent or (MsgBox(
      'Hay componentes que no funcionan en este PC:' + #13#10#13#10 + Problems + #13#10 +
      'Si tienes antivirus, revisa si ha bloqueado algún archivo de MXP Denoiser.' + #13#10#13#10 +
      '¿Reintentar?', mbError, MB_RETRYCANCEL) = IDCANCEL);

    if not Ok then
    begin
      InstallAborted := True;
      Exec(ExpandConstant('{uninstallexe}'), '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART', '',
           SW_HIDE, ewNoWait, Code);
    end;
  end;
end;

procedure CurPageChanged(CurPageID: Integer);
begin
  if (CurPageID = wpFinished) and InstallAborted then
  begin
    WizardForm.FinishedHeadingLabel.Caption := 'La instalación no se completó';
    WizardForm.FinishedLabel.Caption := 'MXP Denoiser no se instaló porque esto no funciona en este PC:' + #13#10#13#10 +
      Problems + #13#10 + 'Guarda este mensaje y escríbenos en mxpsuite.tech si no sabes resolverlo.';
  end;
end;

function InstallSucceeded: Boolean;
begin
  Result := not InstallAborted;
end;
