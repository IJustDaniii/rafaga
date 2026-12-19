<#
.SYNOPSIS
  Instala Ráfaga: copia la aplicación y la extensión, conecta los navegadores
  y crea el acceso directo del menú Inicio. No necesita administrador.

.EXAMPLE
  .\instalar.ps1             Instala lo ya compilado
  .\instalar.ps1 -Compilar   Compila antes de instalar
  .\instalar.ps1 -Quitar     Deshace el registro y el acceso directo
#>
param(
    [string]$Destino = 'C:\AppsClaude\Apps\Rafaga',
    [string]$Extension = 'C:\AppsClaude\Extensiones\Rafaga',
    [switch]$Compilar,
    [switch]$Quitar
)
$ErrorActionPreference = 'Stop'
$raiz = Split-Path $PSScriptRoot -Parent
$puente = Join-Path $Destino 'rafaga-host.exe'
$app = Join-Path $Destino 'Rafaga.exe'
$acceso = Join-Path ([Environment]::GetFolderPath('Programs')) 'Ráfaga.lnk'

function Invoke-Native([string]$Programa, [string[]]$Argumentos) {
    & $Programa @Argumentos
    if ($LASTEXITCODE -ne 0) { throw "Falló: $Programa $Argumentos" }
}

if ($Quitar) {
    if (Test-Path $puente) { Invoke-Native $puente @('--quitar') }
    if (Test-Path $acceso) { Remove-Item $acceso }
    Write-Host "Registro y acceso directo quitados. Ya puedes borrar $Destino y $Extension"
    return
}

if ($Compilar) {
    Push-Location $raiz
    try {
        Push-Location 'crates\app\ui'
        try {
            Invoke-Native 'npm.cmd' @('ci')
            Invoke-Native 'npm.cmd' @('run', 'build')
        } finally { Pop-Location }
        Invoke-Native 'cargo' @('build', '--release', '-p', 'rafaga', '-p', 'rafaga-host', '--features', 'rafaga/custom-protocol')
    } finally { Pop-Location }
}

$abierta = Get-Process Rafaga, rafaga-host -ErrorAction SilentlyContinue | Where-Object { $_.Path -in $app, $puente }
if ($abierta) { throw 'Ráfaga está abierta. Ciérrala con «Salir» en el icono de la bandeja y repite.' }

New-Item -ItemType Directory -Force $Destino, $Extension, (Join-Path $Destino 'rules') | Out-Null
Copy-Item "$raiz\target\release\Rafaga.exe", "$raiz\target\release\rafaga-host.exe" $Destino -Force
# Las reglas pueden estar editadas: solo se copian las que falten.
Get-ChildItem "$raiz\rules\*.yar" | ForEach-Object {
    $copia = Join-Path $Destino "rules\$($_.Name)"
    if (-not (Test-Path $copia)) { Copy-Item $_.FullName $copia }
}
Copy-Item "$raiz\extension\*" $Extension -Recurse -Force

Invoke-Native $puente @('--registrar')

$enlace = (New-Object -ComObject WScript.Shell).CreateShortcut($acceso)
$enlace.TargetPath = $app
$enlace.WorkingDirectory = $Destino
$enlace.Description = 'Gestor de descargas'
$enlace.Save()

Write-Host "Aplicación: $app"
Write-Host "Extensión:  $Extension"
