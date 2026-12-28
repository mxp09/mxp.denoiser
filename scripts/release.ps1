<#
.SYNOPSIS
    Compila, verifica, empaqueta y firma MXP Denoiser v2. Publica en GitHub solo con -Publish.

.DESCRIPTION
    Pasos:
      1. Lee la versión desde Cargo.toml
      2. Verifica/descarga herramientas fijadas en scripts\pins.json (fetch-tools.ps1)
      3. Compila el binario release nativo (cargo build --release --bin MXP_Denoiser)
      4. Monta dist\app = MXP_Denoiser.exe + bin\ (ffmpeg, ort) + licencias\
      5. Audita dependencias DLL (check-deps.ps1): cero VC++/terceros faltantes
      6. Ejecuta autoprueba real (--self-test --full)
      7. Compila instalador Inno Setup -> dist\installer\MXP_Denoiser_Setup_vX.Y.Z.exe
      8. Genera SHA256SUMS.txt y lo firma con Ed25519 (SHA256SUMS.txt.sig)
      9. (-Publish) Publica el release en GitHub
#>
[CmdletBinding()]
param(
    [switch]$Publish,
    [string]$Notes = "",
    [string]$NotesFile = ""
)

$ErrorActionPreference = "Stop"
$ProjectRoot = Split-Path -Parent $PSScriptRoot
Set-Location $ProjectRoot

function Write-Step($message) {
    Write-Host ""
    Write-Host "==> $message" -ForegroundColor Cyan
}

# ── 1. Versión desde Cargo.toml ─────────────────────────────────────────────
Write-Step "Versión"
$CargoMatch = Select-String -Path (Join-Path $ProjectRoot "Cargo.toml") -Pattern '^\s*version\s*=\s*"([^"]+)"' | Select-Object -First 1
if (-not $CargoMatch) { throw "No se pudo leer la versión desde Cargo.toml" }
$Version = $CargoMatch.Matches[0].Groups[1].Value.Trim()
Write-Host "    $Version"

$Tag = "v$Version"
$Repo = "mxp09/mxp.denoiser"
$InstallerName = "MXP_Denoiser_Setup_v$Version.exe"
$InstallerPath = Join-Path $ProjectRoot "dist\installer\$InstallerName"

# ── 2. Herramientas fijadas y verificadas ───────────────────────────────────
Write-Step "Herramientas"
$global:LASTEXITCODE = 0
& (Join-Path $PSScriptRoot "fetch-tools.ps1")
if ($LASTEXITCODE -and $LASTEXITCODE -ne 0) { throw "fetch-tools.ps1 falló" }

# ── 3. Binario release (CRT estática + Tauri custom-protocol) ───────────────
Write-Step "Compilando MXP_Denoiser (release)"
cargo build --release --bin MXP_Denoiser | Out-Host
if ($LASTEXITCODE -ne 0) { throw "cargo build falló" }

$BuiltExe = Join-Path $ProjectRoot "target\release\MXP_Denoiser.exe"
if (-not (Test-Path $BuiltExe)) { throw "No se encontró el binario compilado en $BuiltExe" }

# ── 4. Montando dist\app ────────────────────────────────────────────────────
Write-Step "Montando dist\app"
$AppDir = Join-Path $ProjectRoot "dist\app"
Remove-Item -Recurse -Force $AppDir -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force "$AppDir\bin", "$AppDir\licencias" | Out-Null
Copy-Item $BuiltExe "$AppDir\MXP_Denoiser.exe" -Force
Copy-Item (Join-Path $ProjectRoot "vendor\bin\*") "$AppDir\bin" -Recurse -Force
Copy-Item (Join-Path $ProjectRoot "installer\licencias\*") "$AppDir\licencias" -Recurse -Force

# ── 5. Auditoría de DLLs ────────────────────────────────────────────────────
Write-Step "Comprobando dependencias de DLL"
& (Join-Path $PSScriptRoot "check-deps.ps1") -Paths $AppDir
if ($LASTEXITCODE -ne 0) { throw "Hay binarios que fallarían en un Windows limpio" }

# ── 6. Autoprueba del exe montado ───────────────────────────────────────────
Write-Step "Autoprueba (--self-test --full)"
$prevTools = $env:MXP_TOOLS_DIR
$env:MXP_TOOLS_DIR = $null
try {
    & "$AppDir\MXP_Denoiser.exe" --self-test --full | Out-Host
    $testExit = $LASTEXITCODE
} finally {
    $env:MXP_TOOLS_DIR = $prevTools
}
if ($testExit -ne 0) { throw "La autoprueba falló con código $testExit" }

# ── 7. Instalador Inno Setup ────────────────────────────────────────────────
Write-Step "Compilando instalador con Inno Setup"
$Iscc = @(
    "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
    "$env:ProgramFiles\Inno Setup 6\ISCC.exe",
    "$env:LocalAppData\Programs\Inno Setup 6\ISCC.exe"
) | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $Iscc) { throw "No se encuentra Inno Setup 6 (winget install JRSoftware.InnoSetup)" }

& $Iscc "/DAppVersion=$Version" "installer\MXPDenoiser.iss" | Out-Host
if ($LASTEXITCODE -ne 0) { throw "Inno Setup falló" }
if (-not (Test-Path $InstallerPath)) { throw "No se generó el instalador en $InstallerPath" }

# ── 8. SHA-256 + Firma Ed25519 ──────────────────────────────────────────────
Write-Step "Generando SHA256SUMS.txt y firma Ed25519"
$SumsPath = Join-Path $ProjectRoot "dist\installer\SHA256SUMS.txt"
$Hash = (Get-FileHash -Algorithm SHA256 $InstallerPath).Hash.ToLower()
[System.IO.File]::WriteAllText($SumsPath, "$Hash  $InstallerName", [System.Text.UTF8Encoding]::new($false))
$SizeMB = [math]::Round((Get-Item $InstallerPath).Length / 1MB, 1)
Write-Host "    $InstallerName ($SizeMB MB)  $Hash"

Remove-Item -Force "$SumsPath.sig" -ErrorAction SilentlyContinue
python (Join-Path $PSScriptRoot "sign.py") sign $SumsPath | Out-Host
if ($LASTEXITCODE -ne 0 -or -not (Test-Path "$SumsPath.sig")) { throw "No se pudo firmar SHA256SUMS.txt" }

# ── 9. Publicación opcional en GitHub ───────────────────────────────────────
if (-not $Publish) {
    Write-Step "Listo (sin publicar)"
    Write-Host "    Instalador: $InstallerPath"
    Write-Host "    Checksums : $SumsPath"
    Write-Host "    Firma     : $SumsPath.sig"
    exit 0
}

Write-Step "Publicando $Tag en GitHub ($Repo)"
if (-not (Get-Command gh -ErrorAction SilentlyContinue)) {
    throw "No se encuentra gh (winget install GitHub.cli)"
}
$noteArgs = if ($NotesFile) {
    @("--notes-file", $NotesFile)
} elseif ($Notes) {
    @("--notes", $Notes)
} else {
    @("--notes", "MXP Denoiser $Version")
}
gh release create $Tag $InstallerPath $SumsPath "$SumsPath.sig" --repo $Repo --title "MXP Denoiser $Version" @noteArgs | Out-Host
if ($LASTEXITCODE -ne 0) { throw "gh release create falló" }
Write-Step "Publicado"
Write-Host "    https://github.com/$Repo/releases/tag/$Tag"
