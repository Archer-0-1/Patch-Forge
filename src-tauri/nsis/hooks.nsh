!macro NSIS_HOOK_POSTINSTALL
  ${If} $MultiUser.InstallMode == "AllUsers"
    nsExec::ExecToLog '"$INSTDIR\patchforge-cli.exe" install-path --scope machine --quiet'
  ${Else}
    nsExec::ExecToLog '"$INSTDIR\patchforge-cli.exe" install-path --scope user --quiet'
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ${If} $UpdateMode <> 1
    ${If} $MultiUser.InstallMode == "AllUsers"
      nsExec::ExecToLog '"$INSTDIR\patchforge-cli.exe" uninstall-path --scope machine --quiet'
    ${Else}
      nsExec::ExecToLog '"$INSTDIR\patchforge-cli.exe" uninstall-path --scope user --quiet'
    ${EndIf}
  ${EndIf}
!macroend
