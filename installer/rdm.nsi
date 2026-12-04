; RDM installer. Per-user (no admin prompt), installs to %LOCALAPPDATA%\Programs\RDM.
;
; Build (from the repo root, after a release build for x86_64-pc-windows-gnu
; or x86_64-pc-windows-msvc):
;   makensis -DVERSION=0.1.0 -DBIN=target\x86_64-pc-windows-msvc\release installer\rdm.nsi
; See installer/build.sh for the Linux cross-build.

Unicode true
SetCompressor /SOLID lzma
SetCompressorDictSize 16
ManifestDPIAware true
RequestExecutionLevel user

!ifndef VERSION
  !define VERSION "0.1.0"
!endif
!ifndef BIN
  !define BIN "..\target\x86_64-pc-windows-gnu\release"
!endif
!ifndef OUT
  !define OUT "..\target\RDM-Setup-${VERSION}.exe"
!endif

!define NAME "RDM"
!define EXE "RDM.exe"
!define UNINST_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\RDM"

Name "${NAME}"
Caption "${NAME} ${VERSION}"
OutFile "${OUT}"
InstallDir "$LOCALAPPDATA\Programs\RDM"
InstallDirRegKey HKCU "Software\RDM" "InstallDir"
BrandingText " "
ShowInstDetails nevershow
ShowUninstDetails nevershow

VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "${NAME}"
VIAddVersionKey "FileDescription" "RDM download manager setup"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "RDM contributors"

!include "MUI2.nsh"
!include "LogicLib.nsh"

!define MUI_ICON "..\crates\rdm-app\assets\rdm.ico"
!define MUI_UNICON "..\crates\rdm-app\assets\rdm.ico"
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\${EXE}"
!define MUI_FINISHPAGE_NOREBOOTSUPPORT

!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "Farsi"

Function .onInit
  ; Follow the Windows display language: Persian on Persian systems.
  System::Call 'kernel32::GetUserDefaultUILanguage() i .r0'
  IntOp $0 $0 & 0x3FF
  ${If} $0 = 0x29
    StrCpy $LANGUAGE ${LANG_FARSI}
  ${Else}
    StrCpy $LANGUAGE ${LANG_ENGLISH}
  ${EndIf}
FunctionEnd

Function un.onInit
  System::Call 'kernel32::GetUserDefaultUILanguage() i .r0'
  IntOp $0 $0 & 0x3FF
  ${If} $0 = 0x29
    StrCpy $LANGUAGE ${LANG_FARSI}
  ${Else}
    StrCpy $LANGUAGE ${LANG_ENGLISH}
  ${EndIf}
FunctionEnd

; Ask a running RDM to save its downloads and close, so files can be replaced.
!macro StopRdm
  IfFileExists "$INSTDIR\${EXE}" 0 +2
    ExecWait '"$INSTDIR\${EXE}" --quit'
  nsExec::Exec 'taskkill /IM ${EXE} /F'
  Pop $0
  nsExec::Exec 'taskkill /IM rdm-host.exe /F'
  Pop $0
!macroend

Section "RDM" Main
  SectionIn RO
  SetOutPath "$INSTDIR"
  !insertmacro StopRdm

  File "/oname=${EXE}" "${BIN}\rdm-app.exe"
  File "${BIN}\rdm-host.exe"
  File "NOTICE.txt"
  File "/oname=OFL.txt" "..\crates\rdm-app\ui\fonts\OFL.txt"

  SetOutPath "$INSTDIR\extension"
  File /r "..\extension\*.*"

  SetOutPath "$INSTDIR"
  WriteUninstaller "$INSTDIR\Uninstall.exe"

  ; Tell Chrome, Edge, Brave and Firefox where the bridge is.
  ExecWait '"$INSTDIR\${EXE}" --register'

  CreateShortcut "$SMPROGRAMS\RDM.lnk" "$INSTDIR\${EXE}"
  CreateShortcut "$DESKTOP\RDM.lnk" "$INSTDIR\${EXE}"

  WriteRegStr HKCU "Software\RDM" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayName" "RDM"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINST_KEY}" "Publisher" "RDM"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayIcon" "$INSTDIR\${EXE}"
  WriteRegStr HKCU "${UNINST_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINST_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegStr HKCU "${UNINST_KEY}" "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoRepair" 1
  SectionGetSize ${Main} $0
  WriteRegDWORD HKCU "${UNINST_KEY}" "EstimatedSize" $0
SectionEnd

Section "Uninstall"
  !insertmacro StopRdm
  ExecWait '"$INSTDIR\${EXE}" --unregister'

  Delete "$SMPROGRAMS\RDM.lnk"
  Delete "$DESKTOP\RDM.lnk"
  Delete "$INSTDIR\${EXE}"
  Delete "$INSTDIR\rdm-host.exe"
  Delete "$INSTDIR\NOTICE.txt"
  Delete "$INSTDIR\OFL.txt"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir /r "$INSTDIR\extension"
  RMDir "$INSTDIR"

  DeleteRegKey HKCU "${UNINST_KEY}"
  DeleteRegKey HKCU "Software\RDM"
  ; Downloads, history and settings in %LOCALAPPDATA%\RDM are kept.
SectionEnd
