!include "${__FILEDIR__}\..\..\tmp\setup-character-packages.nsh"
!define STARTER_CHARACTER_DIR "$INSTDIR\starter-characters"

!macro StarterRow Character Archive Y Label
  ${IfNot} ${FileExists} "$${Character}ArchivePath"
    StrCpy $${Character}ArchivePath "$EXEDIR\${Archive}"
  ${EndIf}
  ${NSD_CreateCheckbox} 0 ${Y}u 72% 13u "${Label}"
  Pop $${Character}Checkbox
  ${IfNot} ${FileExists} "$${Character}ArchivePath"
    EnableWindow $${Character}Checkbox 0
    StrCpy $${Character}Choice ${BST_UNCHECKED}
  ${ElseIf} $${Character}Choice == ${BST_CHECKED}
    ${NSD_Check} $${Character}Checkbox
  ${EndIf}
  ${NSD_CreateButton} 75% ${Y}u 25% 14u "浏览…"
  Pop $0
  ${NSD_OnClick} $0 Browse${Character}Archive
!macroend

!macro StarterBrowse Character Archive
Function Browse${Character}Archive
  Pop $0
  nsDialogs::SelectFileDialog open "$${Character}ArchivePath" "角色包 (${Archive})|${Archive}"
  Pop $0
  ${If} $0 == ""
  ${OrIf} $0 == error
    Return
  ${EndIf}
  ${GetFileName} "$0" $1
  ${If} $1 != "${Archive}"
    MessageBox MB_OK|MB_ICONEXCLAMATION "请选择 ${Character} 的角色包：${Archive}"
    Return
  ${EndIf}
  StrCpy $${Character}ArchivePath "$0"
  StrCpy $${Character}Choice ${BST_CHECKED}
  EnableWindow $${Character}Checkbox 1
  ${NSD_Check} $${Character}Checkbox
FunctionEnd
!macroend

!insertmacro StarterDeclarations

!macro StarterPage Number
Page custom StarterCharacterPage${Number} StarterCharacterPageLeave${Number}

Function StarterCharacterPage${Number}
  ${GetOptions} $CMDLINE "/UPDATE" $0
  ${IfNot} ${Errors}
    Abort
  ${EndIf}
  nsDialogs::Create 1018
  Pop $0
  ${If} $0 == error
    Abort
  ${EndIf}
  ${NSD_CreateLabel} 0 0 100% 36u "至少选择一个桌宠。可点击「浏览」从任意文件夹选择对应的角色 ZIP，也可以勾选安装程序旁已找到的角色包。"
  Pop $0
  !insertmacro StarterRows${Number}
  nsDialogs::Show
FunctionEnd

Function StarterCharacterPageLeave${Number}
  !insertmacro StarterStates${Number}
FunctionEnd
!macroend
!insertmacro StarterPages

!macro StarterSwitch Character Switch Archive
  ${GetOptions} $R0 "/${Switch}=" $0
  ${IfNot} ${Errors}
  ${AndIf} $0 != ""
    StrCpy $${Character}Choice ${BST_CHECKED}
    StrCpy $${Character}ArchivePath "$0"
  ${Else}
    ${GetOptions} $R0 "/${Switch}" $0
    ${IfNot} ${Errors}
    ${AndIf} $0 == ""
      StrCpy $${Character}Choice ${BST_CHECKED}
      StrCpy $${Character}ArchivePath "$EXEDIR\${Archive}"
    ${EndIf}
  ${EndIf}
!macroend

!macro RequireSelectedArchive Character Archive
  ${If} $${Character}Choice == ${BST_CHECKED}
  ${AndIfNot} ${FileExists} "$${Character}ArchivePath"
    MessageBox MB_OK|MB_ICONSTOP "找不到角色包：${Archive}。请重新通过「浏览」选择，或将 ZIP 放在安装程序旁。" /SD IDOK
    Abort
  ${EndIf}
!macroend

Var ExternalStarters

!macro PrepareStarterCharacters
  StrCpy $ExternalStarters 0
  ${If} ${Silent}
    ${GetParameters} $R0
    ${GetOptions} $R0 "/STARTERS_EXTERNAL" $0
    ${IfNot} ${Errors}
      StrCpy $ExternalStarters 1
    ${EndIf}
  ${EndIf}
  ${If} $ExternalStarters != 1
    ${If} ${Silent}
    !insertmacro StarterSwitches
    ${EndIf}
    SetErrorLevel 1
    !insertmacro RequireStarterCharacter
    !insertmacro StarterChecks
    SetErrorLevel 0
  ${EndIf}
!macroend

!macro CopyStarterCharacter Character ID Archive
  ${If} $${Character}Choice == ${BST_CHECKED}
    StrCpy $1 "$${Character}ArchivePath"
    StrCpy $2 "${STARTER_CHARACTER_DIR}\${ID}.zip"
    System::Call 'kernel32::CopyFileW(w r1, w r2, i 0) i.r0'
    ${If} $0 == 0
      MessageBox MB_OK|MB_ICONSTOP "无法复制角色包：${Archive}。" /SD IDOK
      SetErrorLevel 1
      Abort
    ${EndIf}
  ${Else}
    Delete "${STARTER_CHARACTER_DIR}\${ID}.zip"
  ${EndIf}
!macroend

!macro InstallStarterCharacters
  ${If} $ExternalStarters != 1
    SetOutPath "${STARTER_CHARACTER_DIR}"
    !insertmacro StarterCopies
    SetOutPath "$INSTDIR"
  ${EndIf}
!macroend

!macro UninstallStarterCharacters
  RMDir /r "${STARTER_CHARACTER_DIR}"
!macroend
