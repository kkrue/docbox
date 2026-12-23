; DocBox installer for Windows (built by make-windows.sh with NSIS).
; Installs for everyone on the computer (Program Files, shortcuts for all
; users) or just for the current user, as chosen on the second page.
; Each person's settings and database live in their own %APPDATA%\DocBox and are never
; touched by the installer or uninstaller.

Unicode true
!ifndef VERSION
  !define VERSION "0.0.0"
!endif
!define APP "DocBox"
!define REG_KEY "Software\DocBox"
!define UNINST_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\DocBox"

Name "${APP}"
OutFile "..\build\windows\DocBox Setup ${VERSION}.exe"
SetCompressor /SOLID lzma
Icon "icon.ico"
UninstallIcon "icon.ico"
BrandingText "${APP} ${VERSION}"

; Everyone or just me. "Highest" asks an administrator to approve, which
; installing for everyone needs; others can still install just for themselves.
!define MULTIUSER_EXECUTIONLEVEL Highest
!define MULTIUSER_MUI
!define MULTIUSER_INSTALLMODE_COMMANDLINE
!define MULTIUSER_USE_PROGRAMFILES64
!define MULTIUSER_INSTALLMODE_INSTDIR "${APP}"
!define MULTIUSER_INSTALLMODE_DEFAULT_REGISTRY_KEY "${REG_KEY}"
!define MULTIUSER_INSTALLMODE_DEFAULT_REGISTRY_VALUENAME "InstallMode"
!define MULTIUSER_INSTALLMODE_INSTDIR_REGISTRY_KEY "${REG_KEY}"
!define MULTIUSER_INSTALLMODE_INSTDIR_REGISTRY_VALUENAME "InstallDir"
!include "MultiUser.nsh"
!include "MUI2.nsh"
!include "LogicLib.nsh"

!define MUI_ICON "icon.ico"
!define MUI_UNICON "icon.ico"
; Started through File Explorer, so it doesn't run as administrator: Windows
; blocks dropping files on a program that does.
!define MUI_FINISHPAGE_RUN
!define MUI_FINISHPAGE_RUN_FUNCTION OpenApp
!define MUI_FINISHPAGE_RUN_TEXT "Open DocBox now"
!insertmacro MUI_PAGE_WELCOME
!define MULTIUSER_INSTALLMODEPAGE_TEXT_TOP "Who should be able to use DocBox on this computer? Everyone keeps their own documents."
!define MULTIUSER_INSTALLMODEPAGE_TEXT_ALLUSERS "Anyone who uses this computer"
!define MULTIUSER_INSTALLMODEPAGE_TEXT_CURRENTUSER "Only for me"
!insertmacro MULTIUSER_PAGE_INSTALLMODE
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Function OpenApp
  Exec '"$WINDIR\explorer.exe" "$INSTDIR\DocBox.exe"'
FunctionEnd

Function .onInit
  SetRegView 64
  !insertmacro MULTIUSER_INIT
FunctionEnd

Function un.onInit
  SetRegView 64
  !insertmacro MULTIUSER_UNINIT
FunctionEnd

Section "Install"
  ; Close a running copy so it can be replaced (an update keeps everything).
  nsExec::Exec 'taskkill /IM "DocBox.exe" /F'
  Sleep 500
  SetOutPath "$INSTDIR"
  File "..\build\windows\DocBox.exe"
  WriteUninstaller "$INSTDIR\Uninstall DocBox.exe"

  ; Installed for everyone: let ordinary users change this one folder, so
  ; DocBox can update itself without an administrator.
  ${If} $MultiUser.InstallMode == "AllUsers"
    nsExec::Exec 'icacls "$INSTDIR" /grant *S-1-5-32-545:(OI)(CI)M /T /Q'
  ${EndIf}

  ; $SMPROGRAMS and $DESKTOP are everyone's or just this user's, as chosen.
  CreateShortcut "$SMPROGRAMS\${APP}.lnk" "$INSTDIR\DocBox.exe"
  CreateShortcut "$DESKTOP\${APP}.lnk" "$INSTDIR\DocBox.exe"

  ; Remember where and how it was installed, for updates and uninstalling.
  WriteRegStr SHCTX "${REG_KEY}" "InstallDir" "$INSTDIR"
  WriteRegStr SHCTX "${REG_KEY}" "InstallMode" "$MultiUser.InstallMode"

  ; Listed in Settings > Apps, so it can be removed the usual way.
  WriteRegStr SHCTX "${UNINST_KEY}" "DisplayName" "${APP}"
  WriteRegStr SHCTX "${UNINST_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr SHCTX "${UNINST_KEY}" "Publisher" "${APP}"
  WriteRegStr SHCTX "${UNINST_KEY}" "DisplayIcon" "$INSTDIR\DocBox.exe"
  WriteRegStr SHCTX "${UNINST_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr SHCTX "${UNINST_KEY}" "UninstallString" '"$INSTDIR\Uninstall DocBox.exe" /$MultiUser.InstallMode'
  WriteRegDWORD SHCTX "${UNINST_KEY}" "NoModify" 1
  WriteRegDWORD SHCTX "${UNINST_KEY}" "NoRepair" 1
SectionEnd

Section "Uninstall"
  nsExec::Exec 'taskkill /IM "DocBox.exe" /F'
  Sleep 500
  Delete "$INSTDIR\DocBox.exe"
  Delete "$INSTDIR\Uninstall DocBox.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\${APP}.lnk"
  Delete "$DESKTOP\${APP}.lnk"
  DeleteRegKey SHCTX "${UNINST_KEY}"
  DeleteRegKey SHCTX "${REG_KEY}"
  ; Everyone's settings and database in %APPDATA%\DocBox stay, in case of a reinstall.
SectionEnd
