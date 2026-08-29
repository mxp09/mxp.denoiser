; ============================================================================
;  MXP Denoiser — Instalador
;
;  Instalador "online": pesa poco y descarga las dependencias durante la
;  instalación, verificándolas antes de dejar terminar. Ese es justo el
;  problema que resuelve: hasta ahora la app se repartía como un .zip y no
;  traía FFmpeg en absoluto: funcionaba solo en equipos que ya lo tuvieran en
;  el PATH por otro motivo, y en el resto fallaba sin explicar por qué.
;
;  Compilar:  iscc /DAppVersion=1.1.0 installer\MXPDenoiser.iss
;  (normalmente lo lanza scripts\release.ps1, que saca la versión de
;   mxp_common\version.py para que no haya dos números que puedan divergir)
; ============================================================================

#ifndef AppVersion
  #define AppVersion "1.1.0"
#endif

#define AppName        "MXP Denoiser"
#define AppPublisher   "MXP Productions"
#define AppExeName     "MXP_Denoiser.exe"
#define AppId          "{{C4D91B58-7A32-4E06-9F1D-6B8E3A2C5D74}"

; FFmpeg es la única dependencia externa. El modelo de IA se descarga solo la
; primera vez que se procesa un archivo, a %LOCALAPPDATA%\MXPDenoiser\models.
#define FFmpegUrl  "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip"

[Setup]
; El AppId NO debe cambiar nunca entre versiones: es lo que hace que una
; actualización se instale encima en lugar de dejar dos copias.
AppId={#AppId}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppPublisher}
VersionInfoVersion={#AppVersion}

; Instalación por usuario: sin UAC, sin pedir contraseña de administrador.
; Un amigo al que le pasas un .exe no debería tener que ser admin para usarlo.
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
DefaultDirName={autopf}\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes

OutputDir=..\dist\installer
OutputBaseFilename=MXP_Denoiser_Setup_v{#AppVersion}
SetupIconFile=..\assets\logo.ico
UninstallDisplayIcon={app}\{#AppExeName}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible

[Languages]
Name: "spanish"; MessagesFile: "compiler:Languages\Spanish.isl"

[Tasks]
Name: "desktopicon"; Description: "Crear un acceso directo en el escritorio"; GroupDescription: "Accesos directos:"

[Files]
Source: "..\dist\MXP_Denoiser\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\{#AppExeName}"
Name: "{group}\Desinstalar {#AppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExeName}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#AppExeName}"; Description: "Abrir {#AppName}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
; Se borra lo que instalamos nosotros. El modelo de IA descargado, que vive en
; %LOCALAPPDATA%\MXPDenoiser, se respeta a propósito: son cientos de megas y
; desinstalar para reinstalar no debería obligar a volver a bajarlos.
Type: filesandordirs; Name: "{app}"

[Code]
var
  DownloadPage: TDownloadWizardPage;
  DepsPage: TOutputProgressWizardPage;
  FFmpegZipPath: String;
  DepsInstalled: Boolean;

function OnDownloadProgress(const Url, FileName: String; const Progress, ProgressMax: Int64): Boolean;
begin
  if ProgressMax <> 0 then
    Log(Format('Descargados %d de %d bytes', [Progress, ProgressMax]));
  Result := True;
end;

procedure InitializeWizard;
begin
  DownloadPage := CreateDownloadPage(
    'Descargando componentes necesarios',
    'La aplicación necesita FFmpeg para poder leer audio y vídeo.',
    @OnDownloadProgress);

  DepsPage := CreateOutputProgressPage(
    'Instalando componentes',
    'Comprobando que todo funcione correctamente...');

  DepsInstalled := False;
end;

function NextButtonClick(CurPageID: Integer): Boolean;
begin
  Result := True;

  // Las dependencias se descargan justo antes de instalar los archivos, para
  // no hacer esperar al usuario si va a cancelar en la pantalla anterior.
  if CurPageID = wpReady then
  begin
    DownloadPage.Clear;
    DownloadPage.Add('{#FFmpegUrl}', 'ffmpeg.zip', '');
    DownloadPage.Show;
    try
      try
        DownloadPage.Download;
        FFmpegZipPath := ExpandConstant('{tmp}\ffmpeg.zip');
      except
        // Que falle la descarga aquí no es fatal: la app sabe reintentarla
        // ella sola al arrancar. Se avisa y se deja continuar.
        FFmpegZipPath := '';
        if MsgBox('No se pudieron descargar los componentes.' + #13#10#13#10 +
                  'Puedes continuar con la instalación: la aplicación volverá a ' +
                  'intentarlo la primera vez que la abras.' + #13#10#13#10 +
                  '¿Continuar de todos modos?',
                  mbConfirmation, MB_YESNO) = IDNO then
          Result := False;
      end;
    finally
      DownloadPage.Hide;
    end;
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  ResultCode: Integer;
  Params: String;
begin
  // Ya con los archivos copiados, se le pide a la propia app que instale y
  // VERIFIQUE las dependencias. Se reutiliza su código en vez de reimplementar
  // la extracción aquí, de modo que la comprobación —ejecutar el binario y ver
  // que responde— es exactamente la misma que hace la app en cada arranque.
  if CurStep = ssPostInstall then
  begin
    DepsPage.SetText('Instalando y verificando FFmpeg...', '');
    DepsPage.SetProgress(0, 100);
    DepsPage.Show;
    try
      Params := '--setup-deps';
      if FFmpegZipPath <> '' then
        Params := Params + ' --ffmpeg-zip "' + FFmpegZipPath + '"';

      DepsPage.SetProgress(30, 100);
      if Exec(ExpandConstant('{app}\{#AppExeName}'), Params, '',
              SW_HIDE, ewWaitUntilTerminated, ResultCode) then
        DepsInstalled := (ResultCode = 0)
      else
        DepsInstalled := False;

      DepsPage.SetProgress(100, 100);
    finally
      DepsPage.Hide;
    end;

    if not DepsInstalled then
      MsgBox('La instalación ha terminado, pero algunos componentes no se ' +
             'pudieron preparar.' + #13#10#13#10 +
             'La aplicación volverá a intentarlo automáticamente al abrirse. ' +
             'Asegúrate de tener conexión a internet la primera vez que la uses.',
             mbInformation, MB_OK);
  end;
end;
