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
!include "FileFunc.nsh"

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
; Give it up to 3 s to finish saving; force it only if it still runs then.
; A running exe can't be opened for writing, which tells us it still runs.
!macro StopRdm
  ${If} ${FileExists} "$INSTDIR\${EXE}"
    ExecWait '"$INSTDIR\${EXE}" --quit'
    StrCpy $R9 0
    ${Do}
      ClearErrors
      FileOpen $R8 "$INSTDIR\${EXE}" a
      ${IfNot} ${Errors}
        FileClose $R8
        ${Break}
      ${EndIf}
      ${If} $R9 >= 30
        nsExec::Exec '"$SYSDIR\taskkill.exe" /IM ${EXE} /F'
        Pop $0
        Sleep 300
        ${Break}
      ${EndIf}
      Sleep 100
      IntOp $R9 $R9 + 1
    ${Loop}
  ${EndIf}
  ; The browser bridge holds no data; the browser starts it again when needed.
  nsExec::Exec '"$SYSDIR\taskkill.exe" /IM rdm-host.exe /F'
  Pop $0
!macroend

Section "RDM" Main
  SectionIn RO
  SetOutPath "$INSTDIR"
  !insertmacro StopRdm

  File "/oname=${EXE}" "${BIN}\rdm-app.exe"
  File "${BIN}\rdm-host.exe"
  ; The command line for people and agents, in its own folder because
  ; "rdm.exe" and "RDM.exe" are the same name on Windows. Put on the
  ; user's PATH so `rdm` works in any terminal.
  SetOutPath "$INSTDIR\cli"
  File "${BIN}\rdm.exe"
  SetOutPath "$INSTDIR"
  ReadRegStr $1 HKCU "Environment" "Path"
  ${If} $1 == ""
    WriteRegExpandStr HKCU "Environment" "Path" "$INSTDIR\cli"
  ${Else}
    Push $1
    Push "$INSTDIR\cli"
    Call StrContains
    Pop $2
    ${If} $2 == ""
      WriteRegExpandStr HKCU "Environment" "Path" "$1;$INSTDIR\cli"
    ${EndIf}
  ${EndIf}
  SendMessage ${HWND_BROADCAST} ${WM_SETTINGCHANGE} 0 "STR:Environment" /TIMEOUT=500
  File "NOTICE.txt"
  File "/oname=OFL.txt" "..\crates\rdm-app\ui\fonts\OFL.txt"

  SetOutPath "$INSTDIR\extension\chrome"
  File /r "..\extension\dist\chrome\*.*"
  SetOutPath "$INSTDIR\extension\edge"
  File /r "..\extension\dist\edge\*.*"

  SetOutPath "$INSTDIR"
  WriteUninstaller "$INSTDIR\Uninstall.exe"

  ; Tell Chrome and Edge where the bridge is.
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

  ; Started by RDM itself to update it: open the new one.
  ${GetParameters} $0
  ClearErrors
  ${GetOptions} $0 "/UPDATE" $1
  ${IfNot} ${Errors}
    Exec '"$INSTDIR\${EXE}"'
  ${EndIf}
SectionEnd

; Push haystack, push needle, Call StrContains, Pop result ("" = not found).
Function StrContains
  Exch $R1 ; needle
  Exch
  Exch $R2 ; haystack
  Push $R3
  Push $R4
  Push $R5
  StrLen $R3 $R1
  StrCpy $R4 0
  sc_loop:
    StrCpy $R5 $R2 $R3 $R4
    StrCmp $R5 $R1 sc_found
    StrCmp $R5 "" sc_notfound
    IntOp $R4 $R4 + 1
    Goto sc_loop
  sc_found:
    Goto sc_done
  sc_notfound:
    StrCpy $R1 ""
  sc_done:
  Pop $R5
  Pop $R4
  Pop $R3
  Pop $R2
  Exch $R1
FunctionEnd

Section "Uninstall"
  !insertmacro StopRdm
  ExecWait '"$INSTDIR\${EXE}" --unregister'
  ; Remove here too what --unregister should remove, in case the app is
  ; damaged or older: start with Windows and the browser bridge.
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "RDM"
  DeleteRegKey HKCU "Software\Google\Chrome\NativeMessagingHosts\org.rdm.host"
  DeleteRegKey HKCU "Software\Microsoft\Edge\NativeMessagingHosts\org.rdm.host"
  DeleteRegKey HKCU "Software\Chromium\NativeMessagingHosts\org.rdm.host"
  Delete "$LOCALAPPDATA\RDM\browser\host.json"
  Delete "$LOCALAPPDATA\RDM\browser\chrome-host.json"
  RMDir "$LOCALAPPDATA\RDM\browser"

  Delete "$SMPROGRAMS\RDM.lnk"
  Delete "$DESKTOP\RDM.lnk"
  Delete "$INSTDIR\${EXE}"
  Delete "$INSTDIR\rdm-host.exe"
  Delete "$INSTDIR\cli\rdm.exe"
  RMDir "$INSTDIR\cli"
  Delete "$INSTDIR\NOTICE.txt"
  Delete "$INSTDIR\OFL.txt"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir /r "$INSTDIR\extension"
  RMDir "$INSTDIR"

  DeleteRegKey HKCU "${UNINST_KEY}"
  DeleteRegKey HKCU "Software\RDM"
  ; Downloads, history and settings in %LOCALAPPDATA%\RDM are kept.
SectionEnd
