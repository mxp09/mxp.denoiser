<#
  Se ejecuta DENTRO de Windows Sandbox (un Windows 11 limpio sin nada previo).
  Escenarios:
    clean    Instalación limpia, --self-test --full, GUI 12 s + captura y desinstalación segura.
    offline  Igual con red desactivada: todo debe pasar 100 % offline.
    accents  Instalación en ruta con acentos, ñ y espacios.
    upgrade  Instala v1.1.0, siembra ajustes y modelo, instala v2.0.0 encima,
             verifica limpieza de _internal y conservación de datos.
#>
param([Parameter(Mandatory)] [string]$Scenario)

$ErrorActionPreference = "Continue"
$Desk = "C:\Users\WDAGUtilityAccount\Desktop"
$Out = "$Desk\out"
$Inst = "$Desk\installer"
New-Item -ItemType Directory -Force $Out | Out-Null
Start-Transcript "$Out\transcript.txt" | Out-Null

function Note($k, $v) {
    "$k = $v" | Tee-Object -FilePath "$Out\summary.txt" -Append
}

try {
    Note "escenario" $Scenario
    Note "windows" ((Get-CimInstance Win32_OperatingSystem).Caption + " " + [Environment]::OSVersion.Version)
    Note "vcruntime140 en System32" (Test-Path "$env:SystemRoot\System32\vcruntime140.dll")
    Note "vcomp140 en System32" (Test-Path "$env:SystemRoot\System32\vcomp140.dll")
    Note "python en PATH" ([bool](Get-Command python -ErrorAction SilentlyContinue))

    $setup = Get-ChildItem "$Inst\MXP_Denoiser_Setup_v2*.exe" | Sort-Object LastWriteTime | Select-Object -Last 1
    Note "instalador" $setup.Name

    # Arreglo conocido de Windows Sandbox: mezcla archivos de WebView2 del host con
    # un número de versión antiguo en el registro.
    $guid = "{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"
    $real = Get-ChildItem "${env:ProgramFiles(x86)}\Microsoft\EdgeWebView\Application\*\EBWebView" -Directory -ErrorAction SilentlyContinue |
        ForEach-Object Parent | Sort-Object { [version]$_.Name } | Select-Object -Last 1
    $update = "HKLM:\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate"
    $pv = (Get-ItemProperty "$update\Clients\$guid" -ErrorAction SilentlyContinue).pv
    Note "WebView2 de fábrica" "registro=$pv, disco=$($real.Name)"
    if ($real -and $pv -ne $real.Name) {
        if (-not (Test-Path "$update\Clients\$guid")) { New-Item "$update\Clients\$guid" -Force | Out-Null }
        if (-not (Test-Path "$update\ClientState\$guid")) { New-Item "$update\ClientState\$guid" -Force | Out-Null }
        Set-ItemProperty "$update\Clients\$guid" pv $real.Name
        Set-ItemProperty "$update\ClientState\$guid" EBWebView $real.FullName
        Note "WebView2 registro ajustado" $real.Name
    }

    $appData = "$env:APPDATA\MXPDenoiser"
    $modelsDir = "$env:LOCALAPPDATA\MXPDenoiser\models"
    $uninstallKeyPath = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{C4D91B58-7A32-4E06-9F1D-6B8E3A2C5D74}_is1"

    $installArgs = @("/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/NOMODELS=1", "/LOG=`"$Out\install.log`"")

    if ($Scenario -eq "upgrade") {
        $old = Get-ChildItem "$Inst\legacy\MXP_Denoiser_Setup_v1*.exe" | Select-Object -First 1
        if (-not $old) { throw "No se encontró instalador v1.x en $Inst\legacy" }
        Note "instalador anterior" $old.Name
        $pOld = Start-Process $old.FullName -ArgumentList "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/LOG=`"$Out\install-vieja.log`"" -Wait -PassThru
        Note "instalación anterior (código)" $pOld.ExitCode

        $oldKey = Get-ItemProperty $uninstallKeyPath -ErrorAction SilentlyContinue
        if ($oldKey -and $oldKey.InstallLocation) {
            $oldApp = $oldKey.InstallLocation.TrimEnd('\')
            Note "v1 _internal presente antes" (Test-Path "$oldApp\_internal")
            # Aseguramos un archivo dentro de _internal para comprobar que v2 lo borra incluso si v1 falló al bajar deps
            New-Item -ItemType Directory -Force "$oldApp\_internal" | Out-Null
            "legacy" | Set-Content "$oldApp\_internal\legacy_marker.txt" -Encoding UTF8
        }

        New-Item -ItemType Directory -Force $appData, $modelsDir | Out-Null
        '{"options":{"denoise":{"intensity":0.77}},"test_marker":"conservar_v1"}' | Set-Content "$appData\settings.json" -Encoding UTF8
        "modelo_prueba_v1" | Set-Content "$modelsDir\test_model.bin" -Encoding UTF8
    }

    if ($Scenario -eq "accents") {
        $customDir = "$env:LOCALAPPDATA\Programs\Ñandú Programas\MXP Denoiser (prueba)"
        $installArgs += "/DIR=`"$customDir`""
    }

    $t0 = Get-Date
    $p = Start-Process $setup.FullName -ArgumentList $installArgs -Wait -PassThru
    Note "instalación nueva (código, 0 = bien)" $p.ExitCode
    Note "instalación nueva (segundos)" ([int]((Get-Date) - $t0).TotalSeconds)

    $key = Get-ItemProperty $uninstallKeyPath -ErrorAction SilentlyContinue
    $app = if ($key -and $key.InstallLocation) { $key.InstallLocation.TrimEnd('\') } else { "" }
    Note "carpeta" $app
    Note "versión registrada" $key.DisplayVersion
    $matchingKeys = @(Get-ChildItem "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall" -ErrorAction SilentlyContinue |
        Where-Object { (Get-ItemProperty $_.PSPath -ErrorAction SilentlyContinue).DisplayName -eq "MXP Denoiser" })
    Note "entradas de desinstalación MXP Denoiser" $matchingKeys.Count

    $exe = if ($app) { Join-Path $app "MXP_Denoiser.exe" } else { "" }
    $menu = "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\MXP Denoiser"
    Note "exe presente" ([bool]($exe -and (Test-Path $exe)))
    Note "bin/ffmpeg presente" ([bool]($app -and (Test-Path "$app\bin\ffmpeg\ffmpeg.exe") -and (Test-Path "$app\bin\ffmpeg\ffprobe.exe")))
    Note "bin/ort presente" ([bool]($app -and (Test-Path "$app\bin\ort\onnxruntime.dll") -and (Test-Path "$app\bin\ort\DirectML.dll")))
    Note "licencias presente" ([bool]($app -and (Test-Path "$app\licencias\GPL-3.0.txt") -and (Test-Path "$app\licencias\LEEME.txt")))
    Note "accesos del menú Inicio" ((Get-ChildItem $menu -ErrorAction SilentlyContinue).BaseName -join ", ")

    if ($Scenario -eq "upgrade" -and $app) {
        Note "restos v1 _internal borrados" (-not (Test-Path "$app\_internal"))
        Note "ajustes conservados" ((Get-Content "$appData\settings.json" -Raw -ErrorAction SilentlyContinue) -match "conservar_v1")
        Note "modelo conservado" (Test-Path "$modelsDir\test_model.bin")
    }

    if ($exe -and (Test-Path $exe)) {
        $t0 = Get-Date
        $st = Start-Process $exe -ArgumentList "--self-test", "--full", "--report", "`"$Out\selftest.json`"" -Wait -PassThru
        Note "autoprueba (código, 0 = bien)" $st.ExitCode
        Note "autoprueba (segundos)" ([int]((Get-Date) - $t0).TotalSeconds)

        # Abrir la ventana real de la app y comprobar que sigue viva tras 12 s.
        $gui = Start-Process $exe -PassThru
        Start-Sleep 12
        $gui.Refresh()
        Note "ventana abierta tras 12 s" (-not $gui.HasExited -and $gui.MainWindowTitle -eq "MXP Denoiser")
        Note "titulo ventana" $gui.MainWindowTitle
        Note "RAM de la app (MB)" ([int]($gui.WorkingSet64 / 1MB))

        try {
            Add-Type -AssemblyName System.Windows.Forms, System.Drawing
            $b = [Windows.Forms.Screen]::PrimaryScreen.Bounds
            $bmp = New-Object Drawing.Bitmap $b.Width, $b.Height
            $g = [Drawing.Graphics]::FromImage($bmp)
            $g.CopyFromScreen(0, 0, 0, 0, $b.Size)
            $bmp.Save("$Out\pantalla.png", [Drawing.Imaging.ImageFormat]::Png)
            $g.Dispose()
            $bmp.Dispose()
            Note "captura pantalla.png" (Test-Path "$Out\pantalla.png")
        } catch {
            Note "captura pantalla.png error" $_.Exception.Message
        }

        if (-not $gui.HasExited) {
            $gui.CloseMainWindow() | Out-Null
            if (-not $gui.WaitForExit(4000)) {
                Stop-Process -Id $gui.Id -Force -ErrorAction SilentlyContinue
            }
        }
        Start-Sleep 2
    }

    # Probar desinstalación segura en escenario 'clean'.
    if ($Scenario -eq "clean" -and $app -and (Test-Path $app)) {
        New-Item -ItemType Directory -Force $appData, $modelsDir | Out-Null
        "archivo_del_usuario" | Set-Content "$app\archivo del usuario.txt" -Encoding UTF8
        "modelo_usuario" | Set-Content "$modelsDir\keep_model.bin" -Encoding UTF8
        "ajustes_usuario" | Set-Content "$appData\keep_settings.json" -Encoding UTF8
        $un = Get-ChildItem "$app\unins*.exe" | Select-Object -Last 1
        if ($un) {
            $pu = Start-Process $un.FullName -ArgumentList "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART" -Wait -PassThru
            Note "desinstalación (código)" $pu.ExitCode
            Start-Sleep 3
            Note "exe borrado al desinstalar" (-not (Test-Path $exe))
            Note "bin borrado al desinstalar" (-not (Test-Path "$app\bin"))
            Note "licencias borrado al desinstalar" (-not (Test-Path "$app\licencias"))
            Note "archivo del usuario intacto" (Test-Path "$app\archivo del usuario.txt")
            Note "datos APPDATA conservados" (Test-Path "$appData\keep_settings.json")
            Note "modelos LOCALAPPDATA conservados" (Test-Path "$modelsDir\keep_model.bin")
        }
    }
} catch {
    Note "ERROR FATAL SCRIPT" $_.Exception.Message
}

Copy-Item "$env:APPDATA\MXPDenoiser\logs" "$Out\logs" -Recurse -ErrorAction SilentlyContinue
Stop-Transcript | Out-Null
"fin" | Set-Content "$Out\done.txt"
Stop-Computer -Force
