; Installs for the current user only, so Windows asks for no administrator rights.
; Build: makensis -DVERSION=0.11.0 -DEXE=path/to/orbeam.exe -DOUT=Orbeam-Setup.exe orbeam.nsi
Target amd64-unicode ; the app is 64-bit only
SetCompressor /SOLID lzma
!include MUI2.nsh
!define UNKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\Orbeam"

Name "Orbeam"
OutFile "${OUT}"
RequestExecutionLevel user
InstallDir "$LOCALAPPDATA\Programs\Orbeam"
InstallDirRegKey HKCU "${UNKEY}" "InstallLocation"
VIProductVersion "${VERSION}.0"
VIAddVersionKey ProductName "Orbeam"
VIAddVersionKey FileDescription "Orbeam Setup"
VIAddVersionKey FileVersion "${VERSION}"
VIAddVersionKey LegalCopyright "GPL-3.0"

!define MUI_ICON "..\orbeam.ico"
!define MUI_UNICON "..\orbeam.ico"
!define MUI_WELCOMEFINISHPAGE_BITMAP "side.bmp"
!define MUI_FINISHPAGE_RUN "$INSTDIR\Orbeam.exe"
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

; Windows refuses to delete a running program, so the old one goes first and nothing else is touched until it can.
!macro RemoveProgram un
Function ${un}RemoveProgram
  again:
  ClearErrors
  Delete "$INSTDIR\Orbeam.exe"
  IfErrors 0 gone
  MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "Orbeam is still running. Click its icon next to the clock, choose Quit, then press Retry." /SD IDCANCEL IDRETRY again
  SetErrorLevel 2
  Quit
  gone:
FunctionEnd
!macroend
!insertmacro RemoveProgram ""
!insertmacro RemoveProgram "un."

Section
  Call RemoveProgram
  SetOutPath "$INSTDIR"
  File "/oname=Orbeam.exe" "${EXE}"
  File "/oname=LICENSE.txt" "..\LICENSE"
  File "..\THIRD-PARTY.txt"
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  CreateShortcut "$SMPROGRAMS\Orbeam.lnk" "$INSTDIR\Orbeam.exe"
  WriteRegStr HKCU "${UNKEY}" "DisplayName" "Orbeam"
  WriteRegStr HKCU "${UNKEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNKEY}" "DisplayIcon" "$INSTDIR\Orbeam.exe"
  WriteRegStr HKCU "${UNKEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNKEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegStr HKCU "${UNKEY}" "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNKEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNKEY}" "NoRepair" 1
  SectionGetSize 0 $0
  WriteRegDWORD HKCU "${UNKEY}" "EstimatedSize" $0
SectionEnd

Section Uninstall
  Call un.RemoveProgram
  ; Only our own files: the folder may hold other things. It goes only when it is empty.
  Delete "$INSTDIR\orbeam-log.txt"
  Delete "$INSTDIR\orbeam-settings.txt"
  Delete "$INSTDIR\orbeam-muted.txt"
  Delete "$INSTDIR\LICENSE.txt"
  Delete "$INSTDIR\THIRD-PARTY.txt"
  Delete "$INSTDIR\Uninstall.exe"
  SetOutPath "$TEMP"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\Orbeam.lnk"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Orbeam"
  DeleteRegKey HKCU "${UNKEY}"
SectionEnd
