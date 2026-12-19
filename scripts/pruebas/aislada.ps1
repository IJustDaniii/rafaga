<#
.SYNOPSIS
  Abre una copia de Ráfaga para pruebas, sin tocar la del usuario.

  Ráfaga solo admite una instancia: abrir otra trae al frente la que ya está en uso.
  Esta copia cambia el identificador, y usa datos, canal y puerto propios.

.EXAMPLE
  .\aislada.ps1 a -Puerto 9341
  .\aislada.ps1 b -Puerto 9342     (segunda copia, para probar envíos entre dos)
  node cdp.mjs 9341 page eval "document.body.innerText"
  node cdp.mjs 9341 page shot captura.png 820 600 dark
  .\aislada.ps1 a -Cerrar
#>
param(
    [Parameter(Mandatory)][ValidatePattern('^[a-z]$')][string]$Copia,
    [int]$Puerto = 9341,
    [string]$Programa = "$PSScriptRoot\..\..\target\release\Rafaga.exe",
    [switch]$Cerrar
)
$ErrorActionPreference = 'Stop'
$carpeta = Join-Path $env:TEMP "rafaga-prueba-$Copia"
$exe = Join-Path $carpeta "Prueba-$Copia.exe"
Get-Process "Prueba-$Copia" -ErrorAction SilentlyContinue | Where-Object Path -eq $exe | Stop-Process -Force
if ($Cerrar) { return }

New-Item -ItemType Directory -Force "$carpeta\datos", "$carpeta\bajadas", "$carpeta\rules" | Out-Null
Copy-Item "$PSScriptRoot\..\..\rules\*" "$carpeta\rules" -Force
# Latin-1 conserva cada byte; los dos identificadores miden lo mismo. La letra va
# pronto porque el compilador guarda aparte el final del texto y no se cambiaría.
$latin = [Text.Encoding]::GetEncoding(28591)
$bytes = $latin.GetString([IO.File]::ReadAllBytes((Resolve-Path $Programa)))
[IO.File]::WriteAllBytes($exe, $latin.GetBytes($bytes.Replace('com.rafaga.descargas', "com.rafaga.$Copia-pruebas")))
$ajustes = "$carpeta\datos\ajustes.json"
if (-not (Test-Path $ajustes)) {
    $json = @{ downloads = @{ downloadDir = "$carpeta\bajadas" }; scan = @{ virustotal = $false } } | ConvertTo-Json
    [IO.File]::WriteAllText($ajustes, $json)
}
$env:RAFAGA_DATOS = "$carpeta\datos"
$env:RAFAGA_CANAL = "-prueba-$Copia"
$env:RAFAGA_LOG = 'info'
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=$Puerto"
Start-Process $exe -RedirectStandardOutput "$carpeta\registro.txt" -RedirectStandardError "$carpeta\errores.txt"
"Copia $Copia en $carpeta, puerto $Puerto"
