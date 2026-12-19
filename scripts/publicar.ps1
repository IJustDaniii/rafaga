<#
.SYNOPSIS
  Genera en `dist\` lo que se publica: el instalador, la extensión en ZIP y sus SHA-256.
#>
$ErrorActionPreference = 'Stop'
$raiz = Split-Path $PSScriptRoot -Parent
$version = (Get-Content "$raiz\crates\app\tauri.conf.json" -Raw -Encoding UTF8 | ConvertFrom-Json).version
$salida = Join-Path $raiz 'dist'

function Invoke-Native([string]$Programa, [string[]]$Argumentos) {
    & $Programa @Argumentos
    if ($LASTEXITCODE -ne 0) { throw "Falló: $Programa $Argumentos" }
}

# Sin esto, los ejecutables llevarían dentro las rutas personales de quien compila.
$env:CARGO_ENCODED_RUSTFLAGS = @(
    "--remap-path-prefix=$env:USERPROFILE=~"
    "--remap-path-prefix=$raiz=rafaga"
) -join [char]0x1f

Push-Location "$raiz\crates\app\ui"
try { Invoke-Native 'npm.cmd' @('ci') } finally { Pop-Location }
Push-Location $raiz
try { Invoke-Native 'cargo' @('build', '--release', '-p', 'rafaga-host') } finally { Pop-Location }
Push-Location "$raiz\crates\app"
try { Invoke-Native 'ui\node_modules\.bin\tauri.cmd' @('build', '--config', 'instalador.conf.json') } finally { Pop-Location }

New-Item -ItemType Directory -Force $salida | Out-Null
$instalador = Join-Path $salida "Rafaga-$version-instalador.exe"
$extension = Join-Path $salida "Rafaga-$version-extension.zip"
Copy-Item "$raiz\target\release\bundle\nsis\*_${version}_x64-setup.exe" $instalador -Force
Compress-Archive "$raiz\extension\*" $extension -Force
Get-FileHash $instalador, $extension -Algorithm SHA256 |
    ForEach-Object { "$($_.Hash.ToLower())  $(Split-Path $_.Path -Leaf)" } |
    Set-Content (Join-Path $salida 'SHA256SUMS.txt') -Encoding ascii
Get-ChildItem $salida
