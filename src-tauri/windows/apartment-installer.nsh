!include "nsDialogs.nsh"
!include "LogicLib.nsh"
!include "${__FILEDIR__}\character-installer.nsh"
!include "${__FILEDIR__}\resource-installer.nsh"
!define RESOURCE_HOOK_DIR "${__FILEDIR__}"
!include "${__FILEDIR__}\sparse-hook.nsh"
Page custom OptionalResourcesPage OptionalResourcesPageLeave
Function OptionalResourcesPage
  ${GetOptions} $CMDLINE "/UPDATE" $0
  ${IfNot} ${Errors}
    Abort
  ${EndIf}
  nsDialogs::Create 1018
  Pop $0
  ${If} $0 == error
    Abort
  ${EndIf}
  ${NSD_CreateLabel} 0 0 100% 42u "可选组件：将配套 ZIP 放在安装程序旁即可选择添加。未勾选的字体包会保留已安装版本。"
  Pop $0
  !insertmacro ResourceCheckbox FontsChoice FontsCheckbox "${FONTS_PACKAGE}" "手写字体" 52
  nsDialogs::Show
FunctionEnd
Function OptionalResourcesPageLeave
  ${NSD_GetState} $FontsCheckbox $FontsChoice
FunctionEnd
!macro PrepareVivianUpdate
  SetErrorLevel 1
  ${IfNot} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe"
    Abort "Vivian could not be found in the existing installation folder."
  ${EndIf}
  ReadRegStr $0 SHCTX "${UNINSTKEY}" "DisplayVersion"
  nsis_tauri_utils::SemverCompare "${VERSION}" $0
  Pop $1
  ${If} $1 != 1
    Abort "This update is no longer newer than the version installed."
  ${EndIf}

  ; Wait for the running app to flush its data before Tauri checks for running processes.
  ${GetOptions} $CMDLINE "/VIVIANUPDATEPID=" $0
  ${IfNot} ${Errors}
    System::Call 'kernel32::OpenProcess(i 0x00100000, i 0, i r0) p.r1'
    ${If} $1 P<> 0
      System::Call 'kernel32::WaitForSingleObject(p r1, i 45000) i.r2'
      System::Call 'kernel32::CloseHandle(p r1)'
      ${If} $2 != 0
        Abort "Vivian is still closing. Open it again and retry the update."
      ${EndIf}
    ${EndIf}
  ${EndIf}
  nsis_tauri_utils::FindProcessCurrentUser "${MAINBINARYNAME}.exe"
  Pop $0
  ${If} $0 == 0
    Abort "Vivian is still running. Exit Vivian and retry the update."
  ${EndIf}
  SetErrorLevel 0
!macroend

!macro NSIS_HOOK_PREINSTALL
  ${If} $UpdateMode == 1
    !insertmacro PrepareVivianUpdate
  ${Else}
    !insertmacro PrepareStarterCharacters
    !insertmacro ResourcePrepare FontsChoice FontsArchivePath FONTS "${FONTS_PACKAGE}"
  ${EndIf}
!macroend
!macro NSIS_HOOK_POSTINSTALL
  !ifdef VIVIAN_SPARSE
    ${GetOptions} $CMDLINE "/SKIPVIVIANSPEECH" $0
    ${If} ${Errors}
      ClearErrors
      !insertmacro VivianIdentity Register
    ${EndIf}
  !else
    ReadRegStr $0 HKCU "Software\Vivian\SparseIdentity" "Root"
    ${If} $0 == $INSTDIR
      !insertmacro VivianIdentity Unregister
    ${EndIf}
  !endif
  ${If} $UpdateMode != 1
    !insertmacro InstallStarterCharacters
    RMDir /r "$INSTDIR\optional\games"
    RMDir /r "$INSTDIR\browser-runtime"
    RMDir /r "$INSTDIR\resources\browser-runtime"
    InitPluginsDir
    SetOutPath "$PLUGINSDIR"
    File /oname=install-resources.ps1 "${RESOURCE_HOOK_DIR}\install-resources.ps1"
    File /oname=resource-manifest.json "${RESOURCE_HOOK_DIR}\..\..\src\optional-resources.json"
    !insertmacro ResourceInstall FontsChoice FontsArchivePath fonts "${FONTS_PACKAGE}" "${FONTS_SHA256}"
    SetOutPath "$INSTDIR"
  ${EndIf}
!macroend
!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro UninstallStarterCharacters
  Delete "$INSTDIR\vivian.bundle.enc"
  RMDir /r "$INSTDIR\optional\fonts"
  RMDir "$INSTDIR\optional"
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode != 1
    ReadRegStr $0 HKCU "Software\Vivian\SparseIdentity" "Root"
    ${If} $0 == $INSTDIR
      !insertmacro VivianIdentity Unregister
    ${EndIf}
  ${EndIf}
!macroend
