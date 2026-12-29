Unicode true
RequestExecutionLevel user
SetCompressor /SOLID zlib

!include "FileFunc.nsh"
!include "LogicLib.nsh"
!include "x64.nsh"

!define NAME "Genmubot"
!define APP_ID "com.genmuon.genmubot"
!define URL_KEY "Software\Classes\genmubot"
!define URL_COMMAND '"$INSTDIR\GenmubotRune.exe" "%1"'
!define REG_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\GenmubotRune"
!define WEBVIEW2 "Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"

Name "${NAME}"
OutFile "Genmubot-${PRODUCT_VERSION}-x64-setup.exe"
VIProductVersion "${PRODUCT_VERSION}.0"
VIAddVersionKey "ProductName" "${NAME}"
VIAddVersionKey "ProductVersion" "${PRODUCT_VERSION}"
VIAddVersionKey "FileDescription" "${NAME} Windows x64 Setup"
VIAddVersionKey "FileVersion" "${PRODUCT_VERSION}"
VIAddVersionKey "LegalCopyright" "Copyright (C) 2026 GenmuTechnology Co., Ltd."
CRCCheck force
Icon "genmubot.ico"
UninstallIcon "genmubot.ico"
InstallDir "$LOCALAPPDATA\Programs\Genmubot Rune"
ShowInstDetails show
Page instfiles
UninstPage uninstConfirm
UninstPage instfiles

Function .onInit
  SetShellVarContext current
  ${IfNot} ${RunningX64}
    MessageBox MB_OK|MB_ICONSTOP "Genmubot requires 64-bit Windows." /SD IDOK
    SetErrorLevel 2
    Abort
  ${EndIf}

  ; Microsoft's per-user key and the 32-bit registry view of its per-machine key.
  SetRegView 32
  ReadRegStr $0 HKCU "${WEBVIEW2}" "pv"
  ${If} $0 == ""
  ${OrIf} $0 == "0.0.0.0"
    ReadRegStr $0 HKLM "${WEBVIEW2}" "pv"
  ${EndIf}
  ${If} $0 == ""
  ${OrIf} $0 == "0.0.0.0"
    MessageBox MB_OK|MB_ICONSTOP "Install Microsoft Edge WebView2 Evergreen Runtime, then run the Genmubot installer again." /SD IDOK
    SetErrorLevel 3
    Abort
  ${EndIf}
  SetRegView 64
FunctionEnd

!macro RequireIdle action
  ClearErrors
  ExecWait '"$PLUGINSDIR\preview-shortcut-id.exe" --check-idle "$INSTDIR\GenmubotRune.exe" "$INSTDIR\bin\genmubot.exe"' $R2
  ${If} ${Errors}
  ${OrIf} $R2 != 0
    MessageBox MB_OK|MB_ICONSTOP "Genmubot has not fully stopped. Open it, stop the tasks and quit from the tray, then run ${action} again." /SD IDOK
    SetErrorLevel 5
    Abort
  ${EndIf}
!macroend

Section "Install"
  InitPluginsDir
  SetOutPath "$PLUGINSDIR"
  File "preview-shortcut-id.exe"
  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "--updated-pid=" $R1
  ${IfNot} ${Errors}
    ClearErrors
    ExecWait '"$PLUGINSDIR\preview-shortcut-id.exe" --wait-updater "$R1" "$INSTDIR\GenmubotRune.exe"' $R2
    ${If} ${Errors}
    ${OrIf} $R2 != 0
      MessageBox MB_OK|MB_ICONSTOP "Genmubot has not fully stopped. Open it, stop the tasks and quit from the tray, then run the installer again." /SD IDOK
      SetErrorLevel 5
      Abort
    ${EndIf}
  ${EndIf}
  !insertmacro RequireIdle "the installer"

  SetOverwrite try
  SetOutPath "$INSTDIR"
  ClearErrors
  File "WebView2Loader.dll"
  ; Older versions shipped their test script here; it now sits beside the installer.
  Delete "$INSTDIR\Test Genmubot Rune.ps1"
  File "build.json"
  File "GenmubotUninstall.exe"
  !ifdef INCLUDE_UPDATE_CONFIG
    File "desktop-updates.json"
  !else
    IfFileExists "$INSTDIR\desktop-updates.json" 0 +2
    Delete "$INSTDIR\desktop-updates.json"
  !endif
  ; The two programs arrive under temporary names and replace the old pair only once both are
  ; whole, so a failure or a power cut leaves the old pair to start and retry the update.
  File "/oname=$INSTDIR\GenmubotRune.exe.new" "GenmubotRune.exe"
  SetOutPath "$INSTDIR\bin"
  File "/oname=$INSTDIR\bin\genmubot.exe.new" "genmubot.exe"
  ; ${Errors} clears the flag it reads, so the outcome is kept in $R4.
  StrCpy $R4 0
  ${If} ${Errors}
    StrCpy $R4 1
  ${Else}
    ; The old pair steps aside as .old and comes back if either new program cannot take its place.
    Delete "$INSTDIR\bin\genmubot.exe.old"
    Delete "$INSTDIR\GenmubotRune.exe.old"
    ClearErrors
    ${If} ${FileExists} "$INSTDIR\bin\genmubot.exe"
      Rename "$INSTDIR\bin\genmubot.exe" "$INSTDIR\bin\genmubot.exe.old"
    ${EndIf}
    ${If} ${FileExists} "$INSTDIR\GenmubotRune.exe"
      Rename "$INSTDIR\GenmubotRune.exe" "$INSTDIR\GenmubotRune.exe.old"
    ${EndIf}
    ${If} ${Errors}
      StrCpy $R4 1
    ${Else}
      Rename "$INSTDIR\bin\genmubot.exe.new" "$INSTDIR\bin\genmubot.exe"
      Rename "$INSTDIR\GenmubotRune.exe.new" "$INSTDIR\GenmubotRune.exe"
      ${If} ${Errors}
        StrCpy $R4 1
      ${EndIf}
    ${EndIf}
    ${If} $R4 == 1
      ${If} ${FileExists} "$INSTDIR\bin\genmubot.exe.old"
        Delete "$INSTDIR\bin\genmubot.exe"
        Rename "$INSTDIR\bin\genmubot.exe.old" "$INSTDIR\bin\genmubot.exe"
      ${EndIf}
      ${If} ${FileExists} "$INSTDIR\GenmubotRune.exe.old"
        Delete "$INSTDIR\GenmubotRune.exe"
        Rename "$INSTDIR\GenmubotRune.exe.old" "$INSTDIR\GenmubotRune.exe"
      ${EndIf}
    ${Else}
      Delete "$INSTDIR\bin\genmubot.exe.old"
      Delete "$INSTDIR\GenmubotRune.exe.old"
    ${EndIf}
  ${EndIf}
  ${If} $R4 == 1
    Delete "$INSTDIR\GenmubotRune.exe.new"
    Delete "$INSTDIR\bin\genmubot.exe.new"
    MessageBox MB_OK|MB_ICONSTOP "Genmubot has not fully stopped. Open it, stop the tasks and quit from the tray, then run the installer again." /SD IDOK
    SetErrorLevel 4
    Abort
  ${EndIf}
  SetOutPath "$INSTDIR"
  ; The installer window adds the desktop shortcut after its last page, when ticked; an
  ; update only refreshes one the user kept.
  StrCpy $R3 0
  ${If} ${FileExists} "$DESKTOP\${NAME}.lnk"
    StrCpy $R3 1
  ${EndIf}
  ClearErrors
  CreateShortcut "$SMPROGRAMS\${NAME}.lnk" "$INSTDIR\GenmubotRune.exe" "" "$INSTDIR\GenmubotRune.exe" 0
  ${If} $R3 == 1
    CreateShortcut "$DESKTOP\${NAME}.lnk" "$INSTDIR\GenmubotRune.exe" "" "$INSTDIR\GenmubotRune.exe" 0
  ${EndIf}
  ${If} ${Errors}
    DetailPrint "A Genmubot shortcut could not be created."
  ${EndIf}
  ClearErrors
  ExecWait '"$PLUGINSDIR\preview-shortcut-id.exe" "$SMPROGRAMS\${NAME}.lnk" "${APP_ID}"' $0
  StrCpy $1 0
  ${If} $R3 == 1
    ExecWait '"$PLUGINSDIR\preview-shortcut-id.exe" "$DESKTOP\${NAME}.lnk" "${APP_ID}"' $1
  ${EndIf}
  ${If} ${Errors}
  ${OrIf} $0 != 0
  ${OrIf} $1 != 0
    DetailPrint "Genmubot is installed. Windows notification registration needs repair."
  ${EndIf}
  SetOutPath "$INSTDIR"
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  WriteRegStr HKCU "${REG_KEY}" "DisplayName" "${NAME}"
  WriteRegStr HKCU "${REG_KEY}" "DisplayVersion" "${PRODUCT_VERSION}"
  WriteRegStr HKCU "${REG_KEY}" "DisplayIcon" "$INSTDIR\GenmubotRune.exe"
  WriteRegStr HKCU "${REG_KEY}" "InstallLocation" "$INSTDIR"
  ; Genmubot's own uninstall window; it runs Uninstall.exe and can also delete local data.
  WriteRegStr HKCU "${REG_KEY}" "UninstallString" '$\"$INSTDIR\GenmubotUninstall.exe$\" --uninstall'
  WriteRegStr HKCU "${REG_KEY}" "QuietUninstallString" '$\"$INSTDIR\Uninstall.exe$\" /S'
  WriteRegDWORD HKCU "${REG_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${REG_KEY}" "NoRepair" 1
  WriteRegStr HKCU "${URL_KEY}" "" "URL:Genmubot"
  WriteRegStr HKCU "${URL_KEY}" "URL Protocol" ""
  WriteRegStr HKCU "${URL_KEY}\shell\open\command" "" '${URL_COMMAND}'

  ; The in-app updater requests a silent install followed by a native relaunch.
  ClearErrors
  ${GetOptions} $R0 "--force-run" $1
  ${IfNot} ${Errors}
    Exec '"$INSTDIR\GenmubotRune.exe"'
  ${EndIf}
SectionEnd

Section "Uninstall"
  SetShellVarContext current
  SetRegView 64
  InitPluginsDir
  SetOutPath "$PLUGINSDIR"
  File "preview-shortcut-id.exe"
  !insertmacro RequireIdle "uninstall"
  ClearErrors
  Delete "$INSTDIR\GenmubotRune.exe"
  Delete "$INSTDIR\bin\genmubot.exe"
  ${If} ${Errors}
    MessageBox MB_OK|MB_ICONSTOP "Genmubot has not fully stopped. Open it, stop the tasks and quit from the tray, then run uninstall again." /SD IDOK
    SetErrorLevel 4
    Abort
  ${EndIf}
  Delete "$INSTDIR\GenmubotRune.exe.new"
  Delete "$INSTDIR\bin\genmubot.exe.new"
  Delete "$INSTDIR\GenmubotRune.exe.old"
  Delete "$INSTDIR\bin\genmubot.exe.old"
  Delete "$INSTDIR\WebView2Loader.dll"
  Delete "$INSTDIR\Test Genmubot Rune.ps1"
  Delete "$INSTDIR\build.json"
  Delete "$INSTDIR\GenmubotUninstall.exe"
  Delete "$INSTDIR\desktop-updates.json"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR\bin"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\${NAME}.lnk"
  Delete "$DESKTOP\${NAME}.lnk"
  DeleteRegKey HKCU "${REG_KEY}"
  ReadRegStr $0 HKCU "${URL_KEY}\shell\open\command" ""
  StrCmpS $0 '${URL_COMMAND}' 0 +2
  DeleteRegKey HKCU "${URL_KEY}"
SectionEnd
