<#
.SYNOPSIS
    Prueba el instalador de MXP Denoiser v2.0.0 en Windows limpio (Windows Sandbox).

.DESCRIPTION
    Requiere Windows Sandbox activado:
      Enable-WindowsOptionalFeature -Online -FeatureName Containers-DisposableClientVM -All
    Cada escenario levanta un Windows limpio, instala en silencio, ejecuta
    --self-test --full, abre la ventana real 12 s (captura pantalla.png) y guarda
    todo en tests\sandbox\results\<escenario>.

.EXAMPLE
    .\scripts\sandbox-test.ps1
    .\scripts\sandbox-test.ps1 -Scenarios clean,offline
#>
[CmdletBinding()]
param(
    [string[]]$Scenarios = @("clean", "offline", "accents", "upgrade")
)

$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
$Sandbox = "$env:SystemRoot\System32\WindowsSandbox.exe"
if (-not (Test-Path $Sandbox)) {
    throw "Windows Sandbox no está activado. Actívalo con: Enable-WindowsOptionalFeature -Online -FeatureName Containers-DisposableClientVM -All"
}

$Installer = Get-ChildItem "$Root\dist\installer\MXP_Denoiser_Setup_v2*.exe" -ErrorAction SilentlyContinue |
    Sort-Object LastWriteTime | Select-Object -Last 1
if (-not $Installer) {
    throw "Falta el instalador v2 en dist\installer\: ejecuta antes scripts\release.ps1"
}

# Para el escenario 'upgrade', descargamos v1.1.0 publicada desde GitHub Releases.
$LegacyDir = "$Root\dist\installer\legacy"
if ($Scenarios -contains "upgrade") {
    New-Item -ItemType Directory -Force $LegacyDir | Out-Null
    $LegacyExe = Get-ChildItem "$LegacyDir\MXP_Denoiser_Setup_v1*.exe" -ErrorAction SilentlyContinue | Select-Object -First 1
    if (-not $LegacyExe) {
        Write-Host "==> Descargando instalador legado v1.1.0 para escenario 'upgrade'..." -ForegroundColor Cyan
        gh release download "v1.1.0" --repo mxp09/mxp.denoiser --pattern "*.exe" --dir $LegacyDir
        if ($LASTEXITCODE -ne 0) { throw "No se pudo descargar MXP_Denoiser_Setup_v1.1.0.exe desde GitHub" }
    }
}

function Get-RunningSandboxes {
    if (Get-Command wsb -ErrorAction SilentlyContinue) {
        try {
            $raw = (wsb list --raw | Out-String).Trim()
            if ($raw) {
                return @((($raw | ConvertFrom-Json).WindowsSandboxEnvironments).Id)
            }
        } catch { }
    }
    return @()
}

$Failures = 0

foreach ($s in $Scenarios) {
    $res = "$Root\tests\sandbox\results\$s"
    Remove-Item -Recurse -Force $res -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Force $res | Out-Null

    $net = if ($s -eq "offline") { "Disable" } else { "Default" }
    $wsb = "$env:TEMP\mxp-denoiser-$s.wsb"
    @"
<Configuration>
  <Networking>$net</Networking>
  <MemoryInMB>6144</MemoryInMB>
  <MappedFolders>
    <MappedFolder><HostFolder>$Root\dist\installer</HostFolder><SandboxFolder>C:\Users\WDAGUtilityAccount\Desktop\installer</SandboxFolder><ReadOnly>true</ReadOnly></MappedFolder>
    <MappedFolder><HostFolder>$Root\tests\sandbox</HostFolder><SandboxFolder>C:\Users\WDAGUtilityAccount\Desktop\tests</SandboxFolder><ReadOnly>true</ReadOnly></MappedFolder>
    <MappedFolder><HostFolder>$res</HostFolder><SandboxFolder>C:\Users\WDAGUtilityAccount\Desktop\out</SandboxFolder><ReadOnly>false</ReadOnly></MappedFolder>
  </MappedFolders>
  <LogonCommand><Command>powershell.exe -ExecutionPolicy Bypass -File C:\Users\WDAGUtilityAccount\Desktop\tests\run-in-sandbox.ps1 -Scenario $s</Command></LogonCommand>
</Configuration>
"@ | Set-Content $wsb -Encoding UTF8

    Write-Host "`n==> Escenario '$s' (Windows limpio$(if ($net -eq 'Disable') {', sin red'}))" -ForegroundColor Cyan
    $begin = Get-Date
    $others = Get-RunningSandboxes
    Start-Process $Sandbox $wsb

    $deadline = (Get-Date).AddMinutes(20)
    while (-not (Test-Path "$res\done.txt") -and (Get-Date) -lt $deadline) {
        Start-Sleep 5
    }

    if (-not (Test-Path "$res\done.txt")) {
        Write-Host "    TIMEOUT: no se generó done.txt en 20 min" -ForegroundColor Red
        $Failures++
    }

    # Esperar a que Sandbox se cierre; si se queda colgado, detener solo nuestra instancia.
    $closing = Get-Date
    while ($w = Get-Process WindowsSandboxClient, WindowsSandboxRemoteSession, WindowsSandboxServer -ErrorAction SilentlyContinue) {
        if ((Get-Date) -gt $closing.AddSeconds(45)) {
            Get-RunningSandboxes | Where-Object { $others -notcontains $_ } | ForEach-Object {
                wsb stop --id $_ 2>$null | Out-Null
            }
            Start-Sleep 5
            $w | Where-Object { $_.StartTime -ge $begin } | Stop-Process -Force -ErrorAction SilentlyContinue
            break
        }
        Start-Sleep 3
    }

    if (Test-Path "$res\summary.txt") {
        Get-Content "$res\summary.txt" -Encoding UTF8 | ForEach-Object { Write-Host "    $_" }
    } else {
        Write-Host "    Sin summary.txt (¿Sandbox falló al iniciar?)" -ForegroundColor Red
        $Failures++
    }

    if (Test-Path "$res\selftest.json") {
        $r = Get-Content "$res\selftest.json" -Raw -Encoding UTF8 | ConvertFrom-Json
        Write-Host ("    selftest ok = {0}" -f $r.ok) -ForegroundColor $(if ($r.ok) { "Green" } else { "Red" })
        $r.checks | ForEach-Object {
            $mark = if ($_.ok) { "OK" } elseif ($_.essential) { "XX" } else { "--" }
            Write-Host ("      [{0}] {1}: {2}" -f $mark, $_.label, $_.detail)
        }
        if (-not $r.ok) { $Failures++ }
    } elseif (Test-Path "$res\done.txt") {
        Write-Host "    Falta selftest.json" -ForegroundColor Red
        $Failures++
    }
}

Write-Host ""
if ($Failures -gt 0) {
    Write-Host "SANDBOX: $Failures problema(s) detectado(s)." -ForegroundColor Red
    exit 1
}
Write-Host "SANDBOX: todos los escenarios completados." -ForegroundColor Green
