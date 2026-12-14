; DualVoice installer (per-user, no administrator rights needed).
; Build: makensis /DVERSION=2.0.0 /DEXE=path\dualvoice.exe /DICON=path\dualvoice.ico /DOUT=out.exe installer.nsi
Unicode true
RequestExecutionLevel user
SetCompressor /SOLID lzma

!ifndef VERSION
  !error "pass /DVERSION=..."
!endif

Name "DualVoice"
OutFile "${OUT}"
InstallDir "$LOCALAPPDATA\Programs\DualVoice"
InstallDirRegKey HKCU "Software\DualVoice" "InstallDir"

!include "MUI2.nsh"
!define MUI_ICON "${ICON}"
!define MUI_UNICON "${ICON}"
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\dualvoice.exe"
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "French"
!insertmacro MUI_LANGUAGE "Spanish"
!insertmacro MUI_LANGUAGE "German"

Section "DualVoice"
  SetOutPath "$INSTDIR"
  File "${EXE}"
  File "${ICON}"
  File "..\..\LICENSE"
  CreateDirectory "$SMPROGRAMS\DualVoice"
  CreateShortCut "$SMPROGRAMS\DualVoice\DualVoice.lnk" "$INSTDIR\dualvoice.exe" "" "$INSTDIR\dualvoice.ico"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  WriteRegStr HKCU "Software\DualVoice" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DualVoice" "DisplayName" "DualVoice"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DualVoice" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DualVoice" "Publisher" "NayxYann"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DualVoice" "DisplayIcon" "$INSTDIR\dualvoice.ico"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DualVoice" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DualVoice" "NoModify" 1
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DualVoice" "NoRepair" 1
SectionEnd

Section "Uninstall"
  ; Stop the running program so its file can be removed.
  nsExec::Exec 'taskkill /F /IM dualvoice.exe'
  Delete "$INSTDIR\dualvoice.exe"
  Delete "$INSTDIR\dualvoice.ico"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\DualVoice\DualVoice.lnk"
  RMDir "$SMPROGRAMS\DualVoice"
  ; Remove the login entry if it was enabled; settings and keys are kept.
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "DualVoice"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DualVoice"
  DeleteRegKey HKCU "Software\DualVoice"
SectionEnd
