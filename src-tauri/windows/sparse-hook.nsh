!macro VivianIdentity Action
  InitPluginsDir
  SetOutPath "$PLUGINSDIR"
  File /oname=identity.ps1 "${RESOURCE_HOOK_DIR}\sparse-identity.ps1"
  !if "${Action}" == "Register"
    File /oname=identity.msix "${RESOURCE_HOOK_DIR}\..\..\tmp\sparse\identity.msix"
  !endif
  !if "${Action}" == "Register"
    SetOutPath "$INSTDIR"
  !endif
  ${DisableX64FSRedirection}
  nsExec::ExecToLog '"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$PLUGINSDIR\identity.ps1" -Action ${Action} -Root "$INSTDIR"'
  Pop $0
  ${EnableX64FSRedirection}
  ${If} $0 != 0
    DetailPrint "Vivian identity ${Action} failed. See %LOCALAPPDATA%\Vivian-identity.log"
    ${GetOptions} $CMDLINE "/STARTERS_EXTERNAL" $1
    ${IfNot} ${Errors}
      ; The interactive WebView2 bootstrapper invokes NSIS with /S.
      MessageBox MB_ICONEXCLAMATION|MB_OK "Vivian 应用包身份注册失败，WinRT 语音识别可能不可用。请检查证书信任并查看 $LOCALAPPDATA\Vivian-identity.log"
    ${Else}
      MessageBox MB_ICONEXCLAMATION|MB_OK "Vivian 应用包身份操作失败，请查看 $LOCALAPPDATA\Vivian-identity.log" /SD IDOK
    ${EndIf}
    ClearErrors
  ${EndIf}
!macroend
