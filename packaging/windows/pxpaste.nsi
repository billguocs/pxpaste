!include "MUI2.nsh"
!include "LogicLib.nsh"

!ifndef APP_VERSION
  !define APP_VERSION "0.1.0"
!endif
!ifndef EXE_SOURCE
  !define EXE_SOURCE "..\..\target\release\pxpaste.exe"
!endif
!ifndef ICON_SOURCE
  !define ICON_SOURCE "..\..\assets\icons\icon.ico"
!endif
!ifndef OUT_FILE
  !define OUT_FILE "..\..\target\release\bundle\nsis\PxPaste_${APP_VERSION}_x64-setup.exe"
!endif

Name "PxPaste ${APP_VERSION}"
OutFile "${OUT_FILE}"
Unicode True
RequestExecutionLevel user
InstallDir "$LOCALAPPDATA\Programs\PxPaste"
InstallDirRegKey HKCU "Software\PxPaste" "InstallDir"
SetCompressor /SOLID lzma

!define MUI_ICON "${ICON_SOURCE}"
!define MUI_UNICON "${ICON_SOURCE}"
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\pxpaste.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Launch PxPaste"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "SimpChinese"
!insertmacro MUI_LANGUAGE "English"

Section "PxPaste" SecMain
  SectionIn RO

  ; Stop the tray process before overwriting its executable.
  nsExec::Exec '"$SYSDIR\taskkill.exe" /F /IM pxpaste.exe'
  Pop $0
  ${If} $0 == 0
    Sleep 400
  ${EndIf}

  SetOutPath "$INSTDIR"
  File "/oname=pxpaste.exe" "${EXE_SOURCE}"
  File "/oname=icon.ico" "${ICON_SOURCE}"

  WriteRegStr HKCU "Software\PxPaste" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "Software\PxPaste" "Version" "${APP_VERSION}"

  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\PxPaste" "DisplayName" "PxPaste"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\PxPaste" "DisplayVersion" "${APP_VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\PxPaste" "Publisher" "PxPaste Contributors"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\PxPaste" "DisplayIcon" "$INSTDIR\icon.ico"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\PxPaste" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\PxPaste" "NoModify" 1
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\PxPaste" "NoRepair" 1

  CreateDirectory "$SMPROGRAMS\PxPaste"
  CreateShortCut "$SMPROGRAMS\PxPaste\PxPaste.lnk" "$INSTDIR\pxpaste.exe" "" "$INSTDIR\icon.ico"
  CreateShortCut "$SMPROGRAMS\PxPaste\Uninstall PxPaste.lnk" "$INSTDIR\Uninstall.exe" "" "$INSTDIR\icon.ico"
  CreateShortCut "$DESKTOP\PxPaste.lnk" "$INSTDIR\pxpaste.exe" "" "$INSTDIR\icon.ico"

  WriteUninstaller "$INSTDIR\Uninstall.exe"
SectionEnd

Section "Uninstall"
  nsExec::ExecToStack 'taskkill /IM pxpaste.exe /T'
  Pop $0
  Pop $1
  Sleep 300

  Delete "$DESKTOP\PxPaste.lnk"
  Delete "$SMPROGRAMS\PxPaste\PxPaste.lnk"
  Delete "$SMPROGRAMS\PxPaste\Uninstall PxPaste.lnk"
  RMDir "$SMPROGRAMS\PxPaste"

  Delete "$INSTDIR\pxpaste.exe"
  Delete "$INSTDIR\icon.ico"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"

  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\PxPaste"
  DeleteRegKey HKCU "Software\PxPaste"
SectionEnd
