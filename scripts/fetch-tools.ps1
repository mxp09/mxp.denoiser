<#
.SYNOPSIS
    Descarga y verifica las herramientas oficiales que lleva el instalador de MXP Denoiser.

.DESCRIPTION
    Deja en vendor\bin (o -OutDir): ffmpeg\ (shared: ffmpeg.exe + ffprobe.exe + DLLs)
    y ort\ (onnxruntime.dll + onnxruntime_providers_shared.dll + DirectML.dll + VC++ app-local).
    Versión, URL y SHA-256 salen de scripts\pins.json. Si un hash no coincide, falla y no
    toca lo instalado.
#>
[CmdletBinding()]
param([string]$OutDir = "")

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
Add-Type -AssemblyName System.IO.Compression.FileSystem

$Root = Split-Path -Parent $PSScriptRoot
if (-not $OutDir) { $OutDir = Join-Path $Root "vendor\bin" }
$Bin = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutDir).TrimEnd('\')
$Tmp = "$Bin.tmp"
$StampFile = "$Bin.pins.json"
Remove-Item -Recurse -Force $Tmp -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $Bin, $Tmp | Out-Null

$Pins = Get-Content -Raw -Encoding UTF8 (Join-Path $PSScriptRoot "pins.json") | ConvertFrom-Json
$Stamps = @{}
if (Test-Path $StampFile) {
    (Get-Content -Raw -Encoding UTF8 $StampFile | ConvertFrom-Json).PSObject.Properties |
        ForEach-Object { $Stamps[$_.Name] = $_.Value }
}

function Get-File($Url, $Dest) {
    Write-Host "  $Url"
    Invoke-WebRequest -Uri $Url -OutFile $Dest -UseBasicParsing
}

function Test-Present($Name, $Target) {
    $s = $Stamps[$Name]
    if (-not $s -or $s.sha256.ToLower() -ne $Pins.$Name.sha256.ToLower()) { return $false }
    $targetPath = Join-Path $Bin $Target
    if (-not (Test-Path $targetPath)) { return $false }
    $found = @(Get-ChildItem $targetPath -Recurse -File -ErrorAction SilentlyContinue)
    if ($found.Count -ne @($s.files.PSObject.Properties).Count) { return $false }
    foreach ($f in $s.files.PSObject.Properties) {
        $path = Join-Path $Bin $f.Name
        if (-not (Test-Path $path) -or (Get-FileHash -Algorithm SHA256 $path).Hash.ToLower() -ne $f.Value.ToLower()) { return $false }
    }
    return $true
}

function Expand-Some($Zip, $Dest, [scriptblock]$Filter) {
    $z = [IO.Compression.ZipFile]::OpenRead($Zip)
    try {
        foreach ($e in $z.Entries) {
            if (& $Filter $e) {
                $outFile = Join-Path $Dest $e.Name
                [IO.Compression.ZipFileExtensions]::ExtractToFile($e, $outFile, $true)
            }
        }
    } finally { $z.Dispose() }
}

function Save-Stamp($Name, $Dest, $PinSha) {
    $files = @{}
    Get-ChildItem $Dest -Recurse -File | ForEach-Object {
        $files[$_.FullName.Substring($Bin.Length + 1)] = (Get-FileHash -Algorithm SHA256 $_.FullName).Hash.ToLower()
    }
    $Stamps[$Name] = [pscustomobject]@{ sha256 = $PinSha.ToLower(); files = [pscustomobject]$files }
    $Stamps | ConvertTo-Json -Depth 4 | Set-Content -Encoding UTF8 $StampFile
}

# ── FFmpeg shared (BtbN, GPL-3.0) ──
$ffPin = $Pins.ffmpeg
if (Test-Present "ffmpeg" "ffmpeg") {
    Write-Host "ffmpeg $($ffPin.version): ya está"
} else {
    Write-Host "ffmpeg $($ffPin.version)"
    $ffZip = Join-Path $Tmp "ffmpeg.zip"
    Get-File $ffPin.url $ffZip
    $actual = (Get-FileHash -Algorithm SHA256 $ffZip).Hash.ToLower()
    if ($actual -ne $ffPin.sha256.ToLower()) { throw "SHA-256 no coincide para ffmpeg: esperado $($ffPin.sha256), obtenido $actual" }
    $stage = Join-Path $Tmp "stage-ffmpeg\ffmpeg"
    New-Item -ItemType Directory -Force $stage | Out-Null
    Expand-Some $ffZip $stage { param($e) $e.FullName -match '/bin/' -and ($e.Name -in 'ffmpeg.exe', 'ffprobe.exe' -or $e.Name -like '*.dll') }
    foreach ($exe in "ffmpeg.exe", "ffprobe.exe") {
        if (-not (Test-Path "$stage\$exe")) { throw "$exe no está en la descarga de FFmpeg" }
    }
    $dest = Join-Path $Bin "ffmpeg"
    if (Test-Path $dest) { Remove-Item -Recurse -Force $dest }
    Move-Item $stage $dest
    Save-Stamp "ffmpeg" $dest $ffPin.sha256
}

# ── ONNX Runtime DirectML + DirectML.dll + VC++ app-local ──
$ortPin = $Pins.'ort-directml'
$dmlPin = $Pins.directml
$ortCombinedStamp = "$($ortPin.sha256.ToLower()):$($dmlPin.sha256.ToLower())"
$ortReady = $false
if ($Stamps['ort'] -and $Stamps['ort'].sha256 -eq $ortCombinedStamp -and (Test-Path (Join-Path $Bin "ort\onnxruntime.dll")) -and (Test-Path (Join-Path $Bin "ort\DirectML.dll"))) {
    $ortReady = $true
    foreach ($f in $Stamps['ort'].files.PSObject.Properties) {
        $p = Join-Path $Bin $f.Name
        if (-not (Test-Path $p) -or (Get-FileHash -Algorithm SHA256 $p).Hash.ToLower() -ne $f.Value.ToLower()) { $ortReady = $false; break }
    }
}

if ($ortReady) {
    Write-Host "ort-directml $($ortPin.version) + DirectML $($dmlPin.version): ya está"
} else {
    Write-Host "ort-directml $($ortPin.version)"
    $ortPkg = Join-Path $Tmp "ort.nupkg"
    Get-File $ortPin.url $ortPkg
    $actual = (Get-FileHash -Algorithm SHA256 $ortPkg).Hash.ToLower()
    if ($actual -ne $ortPin.sha256.ToLower()) { throw "SHA-256 no coincide para ort-directml: esperado $($ortPin.sha256), obtenido $actual" }

    Write-Host "DirectML $($dmlPin.version)"
    $dmlPkg = Join-Path $Tmp "dml.nupkg"
    Get-File $dmlPin.url $dmlPkg
    $actual = (Get-FileHash -Algorithm SHA256 $dmlPkg).Hash.ToLower()
    if ($actual -ne $dmlPin.sha256.ToLower()) { throw "SHA-256 no coincide para DirectML: esperado $($dmlPin.sha256), obtenido $actual" }

    $stage = Join-Path $Tmp "stage-ort\ort"
    New-Item -ItemType Directory -Force $stage | Out-Null
    Expand-Some $ortPkg $stage { param($e) $e.FullName -match '^runtimes/win-x64/native/.*\.dll$' }
    Expand-Some $dmlPkg $stage { param($e) $e.FullName -eq 'bin/x64-win/DirectML.dll' }

    foreach ($req in "onnxruntime.dll", "DirectML.dll") {
        if (-not (Test-Path "$stage\$req")) { throw "$req no está en los paquetes descargados" }
    }

    # Runtime de Visual C++ junto a onnxruntime.dll (despliegue app-local oficial de Microsoft)
    $vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
    $vs = & $vswhere -latest -products * -property installationPath
    $redist = Get-ChildItem "$vs\VC\Redist\MSVC\*\x64" -Directory | Select-Object -Last 1
    if (-not $redist) { throw "No se encuentra VC\Redist en Visual Studio Build Tools" }
    foreach ($dll in "CRT\msvcp140.dll", "CRT\msvcp140_1.dll", "CRT\vcruntime140.dll", "CRT\vcruntime140_1.dll") {
        Copy-Item (Join-Path $redist.FullName "Microsoft.VC143.$dll") $stage -Force
    }

    $dest = Join-Path $Bin "ort"
    if (Test-Path $dest) { Remove-Item -Recurse -Force $dest }
    Move-Item $stage $dest
    Save-Stamp "ort" $dest $ortCombinedStamp
}

# ── WebView2 bootstrapper oficial de Microsoft ──
Write-Host "WebView2 bootstrapper"
$wv = Join-Path (Split-Path -Parent $Bin) "MicrosoftEdgeWebview2Setup.exe"
if (-not (Test-Path $wv)) { Get-File "https://go.microsoft.com/fwlink/p/?LinkId=2124703" $wv }
$sig = Get-AuthenticodeSignature $wv
if ($sig.Status -ne "Valid" -or $sig.SignerCertificate.Subject -notmatch "O=Microsoft Corporation") {
    Remove-Item $wv -Force
    throw "El instalador de WebView2 no tiene una firma válida de Microsoft ($($sig.Status))"
}

Remove-Item -Recurse -Force $Tmp -ErrorAction SilentlyContinue
Write-Host ""
Get-ChildItem $Bin | ForEach-Object {
    "{0,-14} {1,8:N1} MB" -f $_.Name, ((Get-ChildItem $_.FullName -Recurse -File | Measure-Object Length -Sum).Sum / 1MB)
}
