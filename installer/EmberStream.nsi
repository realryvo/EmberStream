; Builds EmberStream-Setup.exe.  makensis -DVERSION=x.y.z -DEXE=path\EmberStream.exe EmberStream.nsi
Unicode true
!include "MUI2.nsh"
!include "x64.nsh"
!include "FileFunc.nsh"

Name "EmberStream"
OutFile "${OUT}"
; Per user, so no administrator prompt and the app can update itself.
RequestExecutionLevel user
InstallDir "$LOCALAPPDATA\Programs\EmberStream"
InstallDirRegKey HKCU "Software\EmberStream" "Folder"
ManifestDPIAware true
SetCompressor /SOLID lzma

VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "EmberStream"
VIAddVersionKey "FileDescription" "EmberStream Setup"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "EmberStream"

!define MUI_ICON "..\assets\icon.ico"
!define MUI_UNICON "..\assets\icon.ico"
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\EmberStream.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Open EmberStream"
!define UNINSTALL "Software\Microsoft\Windows\CurrentVersion\Uninstall\EmberStream"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

; A copy in the tray keeps the exe locked, so close it first.
!macro CloseApp
  FindWindow $0 "EmberStreamTray"
  IntCmp $0 0 close_done
  SendMessage $0 0x0010 0 0 /TIMEOUT=2000
  StrCpy $1 0
  close_wait:
    Sleep 500
    FindWindow $0 "EmberStreamTray"
    IntCmp $0 0 close_done
    IntOp $1 $1 + 1
    IntCmp $1 40 close_failed close_wait close_failed
  close_failed:
    SetErrorLevel 2
    Abort
  close_done:
!macroend

Function .onInit
  ${IfNot} ${RunningX64}
    MessageBox MB_ICONSTOP "EmberStream needs 64-bit Windows 10 or 11."
    Abort
  ${EndIf}
FunctionEnd

Section "EmberStream" main
  SectionIn RO
  !insertmacro CloseApp
  ClearErrors
  SetOutPath "$INSTDIR"
  File "/oname=EmberStream.exe" "${EXE}"
  IfErrors install_failed
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  CreateShortcut "$SMPROGRAMS\EmberStream.lnk" "$INSTDIR\EmberStream.exe"
  WriteRegStr HKCU "Software\EmberStream" "Folder" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL}" "DisplayName" "EmberStream"
  WriteRegStr HKCU "${UNINSTALL}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL}" "Publisher" "EmberStream"
  WriteRegStr HKCU "${UNINSTALL}" "DisplayIcon" "$INSTDIR\EmberStream.exe"
  WriteRegStr HKCU "${UNINSTALL}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegDWORD HKCU "${UNINSTALL}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL}" "NoRepair" 1
  IfErrors install_failed
  Goto install_done
  install_failed:
    SetErrorLevel 2
    Abort
  install_done:
SectionEnd

Section "Desktop shortcut" desktop
  ${GetParameters} $0
  ClearErrors
  ${GetOptions} $0 "/NO_DESKTOP" $1
  IfErrors +2
    Goto desktop_done
  CreateShortcut "$DESKTOP\EmberStream.lnk" "$INSTDIR\EmberStream.exe"
  desktop_done:
SectionEnd

; Settings, projects and saved logins in %APPDATA%\EmberStream are kept.
Section "Uninstall"
  !insertmacro CloseApp
  Delete "$INSTDIR\EmberStream.exe"
  Delete "$INSTDIR\EmberStream.old.exe"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\EmberStream.lnk"
  Delete "$DESKTOP\EmberStream.lnk"
  DeleteRegKey HKCU "${UNINSTALL}"
  DeleteRegKey HKCU "Software\EmberStream"
SectionEnd
