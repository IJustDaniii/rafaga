; Conecta los navegadores al instalar y los desconecta al quitar la aplicacion.
!macro NSIS_HOOK_POSTINSTALL
  nsExec::Exec '"$INSTDIR\rafaga-host.exe" --registrar'
  Pop $0
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  nsExec::Exec '"$INSTDIR\rafaga-host.exe" --quitar'
  Pop $0
!macroend
