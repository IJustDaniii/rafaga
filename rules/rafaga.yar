/*
  Reglas de Ráfaga. Puedes editar este archivo o añadir otros .yar en esta
  carpeta: se cargan en cada análisis, sin reiniciar la aplicación.

  gravedad = "alta"  -> veredicto rojo
  cualquier otra     -> veredicto amarillo
*/

rule pdf_abre_programas
{
    meta:
        descripcion = "PDF que intenta abrir un programa"
        gravedad = "alta"
    strings:
        $launch = "/Launch"
        $cmd = /(cmd|powershell|wscript|mshta|rundll32)\.exe/ nocase
    condition:
        uint32(0) == 0x46445025 and $launch and $cmd
}

rule pdf_codigo_al_abrir
{
    meta:
        descripcion = "PDF con código que se ejecuta al abrirlo"
        gravedad = "media"
    strings:
        $open = "/OpenAction"
        $js = "/JavaScript"
    condition:
        uint32(0) == 0x46445025 and $js and $open
}

rule acceso_directo_con_ordenes
{
    meta:
        descripcion = "Acceso directo que lanza un intérprete de órdenes"
        gravedad = "alta"
    strings:
        $a = "powershell" nocase ascii wide
        $b = "mshta" nocase ascii wide
        $c = "cmd.exe" nocase ascii wide
        $d = "wscript" nocase ascii wide
        $e = "regsvr32" nocase ascii wide
    condition:
        uint32(0) == 0x0000004C and filesize < 1MB and any of them
}

rule script_que_descarga_y_ejecuta
{
    meta:
        descripcion = "Script que descarga algo y lo ejecuta a escondidas"
        gravedad = "alta"
    strings:
        $get1 = "DownloadString" nocase
        $get2 = "DownloadFile" nocase
        $get3 = "Invoke-WebRequest" nocase
        $run1 = "Invoke-Expression" nocase
        $run2 = "Start-Process" nocase
        $hide1 = "-WindowStyle Hidden" nocase
        $hide2 = "FromBase64String" nocase
        $hide3 = "-EncodedCommand" nocase
    condition:
        filesize < 2MB and uint16(0) != 0x5A4D
        and any of ($get*) and any of ($run*) and any of ($hide*)
}
