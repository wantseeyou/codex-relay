; Tauri 用产品名查找 NSIS 安装目录。首次改名需识别原注册项，后续升级交回安装器。
!define LEGACY_NAME "Pty-Codex-Relay"
!define LEGACY_UNINSTALL "Software\Microsoft\Windows\CurrentVersion\Uninstall\${LEGACY_NAME}"

; 仅在使用默认目标且旧版安装记录和程序均存在时沿用原目录，尊重手动选择。
!macro NSIS_HOOK_PREINSTALL
  ReadRegStr $R0 HKCU "${MANUPRODUCTKEY}" ""
  ReadRegStr $R1 HKCU "${MANUKEY}\${LEGACY_NAME}" ""
  ReadRegStr $R2 HKCU "${LEGACY_UNINSTALL}" "InstallLocation"
  ${If} $INSTDIR == "$LOCALAPPDATA\${PRODUCTNAME}"
  ${AndIf} $R0 == ""
  ${AndIf} $R1 != ""
  ${AndIf} $R2 == '"$R1"'
  ${AndIf} ${FileExists} "$R1\${MAINBINARYNAME}.exe"
    StrCpy $INSTDIR "$R1"
    SetOutPath "$INSTDIR"
  ${EndIf}
  ClearErrors
!macroend

; 自动更新时安装器不新建快捷方式，只改指向同一可执行文件的旧入口。
!macro RenameRelayShortcut folder
  !insertmacro IsShortcutTarget "${folder}\${LEGACY_NAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
  Pop $R0
  ${If} $R0 = 1
    ${If} ${FileExists} "${folder}\${PRODUCTNAME}.lnk"
      !insertmacro IsShortcutTarget "${folder}\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
      Pop $R0
      ${If} $R0 = 1
        Delete "${folder}\${LEGACY_NAME}.lnk"
      ${EndIf}
    ${Else}
      Rename "${folder}\${LEGACY_NAME}.lnk" "${folder}\${PRODUCTNAME}.lnk"
    ${EndIf}
  ${EndIf}
!macroend

; 新卸载项确已接管同一安装目录后才移除重复的卸载入口，不触碰应用数据。
!macro NSIS_HOOK_POSTINSTALL
  ReadRegStr $R0 HKCU "${LEGACY_UNINSTALL}" "UninstallString"
  ReadRegStr $R1 HKCU "${UNINSTKEY}" "UninstallString"
  ${If} $R0 == '"$INSTDIR\uninstall.exe"'
  ${AndIf} $R0 == $R1
    !insertmacro RenameRelayShortcut "$SMPROGRAMS"
    !insertmacro RenameRelayShortcut "$DESKTOP"
    DeleteRegKey HKCU "${LEGACY_UNINSTALL}"
  ${EndIf}
!macroend
