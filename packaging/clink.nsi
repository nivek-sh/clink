; Setup program for clink MCP: a per-user install that needs no administrator rights.
;
; Build it with scripts/package.ps1, or directly:
;   makensis /DVERSION=1.0.0 /DNUMERIC_VERSION=1.0.0.0 /DSOURCE_DIR=<folder with clink.exe>
;            /DOUTFILE=<setup.exe> packaging\clink.nsi
;
; Command line options of the resulting setup program:
;   /S           Install silently.
;   /UPDATE      Used by clink's own updater: stops the running clink so that open questions are
;                kept, installs, and starts it again in the background.
;   /AUTOSTART   Start clink with Windows (otherwise an existing choice is kept).
;   /NOLAUNCH    Do not start clink after a silent install.
;   /D=<folder>  Install somewhere other than %LOCALAPPDATA%\Programs\clink-mcp (must be last).
;
; Settings live in %APPDATA%\clink-mcp and are never touched by setup or by the uninstaller.

Unicode true
SetCompressor /SOLID lzma
RequestExecutionLevel user
ManifestDPIAware true

!ifndef VERSION
  !error "Pass /DVERSION=<version>"
!endif
!ifndef NUMERIC_VERSION
  !error "Pass /DNUMERIC_VERSION=<a.b.c.d>"
!endif
!ifndef SOURCE_DIR
  !error "Pass /DSOURCE_DIR=<folder with clink.exe>"
!endif
!ifndef OUTFILE
  !define OUTFILE "clink-mcp-v${VERSION}-setup.exe"
!endif

!define PRODUCT "clink MCP"
!define APP_ID "clink-mcp"
!define EXE "clink.exe"
!define PUBLISHER "clink MCP contributors"
!define WEBSITE "https://github.com/nivek-sh/clink"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP_ID}"
!define RUN_KEY "Software\Microsoft\Windows\CurrentVersion\Run"
!define APPROVED_KEY "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run"
!define TRAY_CLASS "clink-mcp-tray"
; clink 0.1.0, installed by the old script to %LOCALAPPDATA%\Programs\clink. Tests of the
; migration pass their own values for these.
!ifndef LEGACY_DIR
  !define LEGACY_DIR "$LOCALAPPDATA\Programs\clink"
!endif
!ifndef LEGACY_TRAY_CLASS
  !define LEGACY_TRAY_CLASS "clink-tray"
!endif
!ifndef LEGACY_SHORTCUT
  !define LEGACY_SHORTCUT "$SMPROGRAMS\clink.lnk"
!endif
!ifndef LEGACY_UNINSTALL_KEY
  !define LEGACY_UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\clink"
!endif

!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "FileFunc.nsh"
!include "WinMessages.nsh"
!include "nsDialogs.nsh"

Name "${PRODUCT}"
OutFile "${OUTFILE}"
InstallDir "$LOCALAPPDATA\Programs\${APP_ID}"
InstallDirRegKey HKCU "${UNINSTALL_KEY}" "InstallLocation"
BrandingText "${PRODUCT} ${VERSION}"

VIProductVersion "${NUMERIC_VERSION}"
VIAddVersionKey "ProductName" "${PRODUCT}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "FileDescription" "${PRODUCT} setup"
VIAddVersionKey "CompanyName" "${PUBLISHER}"
VIAddVersionKey "LegalCopyright" "MIT License"

Var Update
Var Autostart
Var NoLaunch

!define MUI_ICON "..\assets\clink.ico"
!define MUI_UNICON "..\assets\clink.ico"
!define MUI_ABORTWARNING

!define MUI_WELCOMEPAGE_TITLE "Install ${PRODUCT} ${VERSION}"
!define MUI_WELCOMEPAGE_TEXT "${PRODUCT} shows always-on-top cards when your AI agents need an answer or finish a task, even over games and full-screen apps.$\r$\n$\r$\nIt is installed for your account only and needs no administrator rights. Your settings are kept when you update.$\r$\n$\r$\nClick Install to continue."
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_INSTFILES

!define MUI_FINISHPAGE_TITLE "${PRODUCT} is installed"
!define MUI_FINISHPAGE_TEXT "${PRODUCT} runs in the system tray. Open it to connect your AI apps: it shows the exact command or settings for each one."
!define MUI_FINISHPAGE_RUN
!define MUI_FINISHPAGE_RUN_TEXT "Open ${PRODUCT} now"
!define MUI_FINISHPAGE_RUN_FUNCTION LaunchFromFinishPage
!define MUI_FINISHPAGE_SHOWREADME
!define MUI_FINISHPAGE_SHOWREADME_TEXT "Start with Windows"
!define MUI_FINISHPAGE_SHOWREADME_NOTCHECKED
!define MUI_FINISHPAGE_SHOWREADME_FUNCTION EnableAutostart
!define MUI_PAGE_CUSTOMFUNCTION_SHOW FinishPageShow
!define MUI_PAGE_CUSTOMFUNCTION_LEAVE FinishPageLeave
!insertmacro MUI_PAGE_FINISH

!define MUI_UNCONFIRMPAGE_TEXT_TOP "${PRODUCT} will be closed and removed. Your settings in %APPDATA%\${APP_ID} are kept.$\r$\n$\r$\nRemember to remove clink from your AI apps too (for example: claude mcp remove clink)."
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"

; ---------------------------------------------------------------------------------------------
; Shared helpers

; Waits up to 10 s for the window class on the stack to disappear.
!macro WaitForWindowToClose CLASS
  Push $R1
  Push $R2
  StrCpy $R2 0
  ${Do}
    FindWindow $R1 "${CLASS}"
    ${If} $R1 = 0
    ${OrIf} $R2 >= 50
      ${Break}
    ${EndIf}
    Sleep 200
    IntOp $R2 $R2 + 1
  ${Loop}
  Pop $R2
  Pop $R1
!macroend

; Frees the name of an executable: deletes it, or, while agent sessions still run it, renames it
; out of the way (Windows allows renaming a running program) and deletes it at the next restart.
!macro FreeExecutable PATH
  ${If} ${FileExists} "${PATH}"
    ClearErrors
    Delete "${PATH}"
    ${If} ${Errors}
      System::Call "kernel32::GetTickCount() i .r9"
      Rename "${PATH}" "${PATH}.$9.old"
      Delete /REBOOTOK "${PATH}.$9.old"
    ${EndIf}
  ${EndIf}
!macroend

; ---------------------------------------------------------------------------------------------
; Install

Function .onInit
  ${GetParameters} $R0
  StrCpy $Update 0
  StrCpy $Autostart 0
  StrCpy $NoLaunch 0
  ClearErrors
  ${GetOptions} $R0 "/UPDATE" $R1
  ${IfNot} ${Errors}
    StrCpy $Update 1
  ${EndIf}
  ClearErrors
  ${GetOptions} $R0 "/AUTOSTART" $R1
  ${IfNot} ${Errors}
    StrCpy $Autostart 1
  ${EndIf}
  ClearErrors
  ${GetOptions} $R0 "/NOLAUNCH" $R1
  ${IfNot} ${Errors}
    StrCpy $NoLaunch 1
  ${EndIf}
FunctionEnd

; Closes the running clink. With "--restart" it tells agents waiting for an answer to retry, so
; their questions reappear once the new version starts.
Function StopRunningClink
  ${If} ${FileExists} "$INSTDIR\${EXE}"
    DetailPrint "Closing the running ${PRODUCT}..."
    nsExec::Exec '"$INSTDIR\${EXE}" quit --restart'
    Pop $0
  ${EndIf}
  ; Fallback for a clink that did not answer: the tray window treats WM_CLOSE as Quit.
  FindWindow $0 "${TRAY_CLASS}"
  ${If} $0 <> 0
    SendMessage $0 ${WM_CLOSE} 0 0 /TIMEOUT=5000
    !insertmacro WaitForWindowToClose "${TRAY_CLASS}"
  ${EndIf}
FunctionEnd

; clink 0.1.0 was installed by a script under another name. Remove it so that two copies never
; run at once. Its settings are migrated by clink itself on first start.
Function RemoveLegacyInstall
  StrCpy $R0 "${LEGACY_DIR}"
  ReadRegStr $R1 HKCU "${LEGACY_UNINSTALL_KEY}" "Publisher"
  ${If} $R1 != "clink contributors"
  ${OrIfNot} ${FileExists} "$R0\${EXE}"
    Return
  ${EndIf}
  DetailPrint "Removing clink 0.1.0 from $R0..."
  FindWindow $0 "${LEGACY_TRAY_CLASS}"
  ${If} $0 <> 0
    SendMessage $0 ${WM_CLOSE} 0 0 /TIMEOUT=5000
    !insertmacro WaitForWindowToClose "${LEGACY_TRAY_CLASS}"
  ${EndIf}
  !insertmacro FreeExecutable "$R0\${EXE}"
  Delete "$R0\install.ps1"
  Delete "$R0\*.old"
  RMDir "$R0"
  Delete "${LEGACY_SHORTCUT}"
  ReadRegStr $R1 HKCU "${RUN_KEY}" "clink"
  ${If} $R1 == '"$R0\${EXE}"'
    DeleteRegValue HKCU "${RUN_KEY}" "clink"
    DeleteRegValue HKCU "${APPROVED_KEY}" "clink"
    ; It was set to start with Windows, so keep doing that.
    StrCpy $Autostart 1
  ${EndIf}
  DeleteRegKey HKCU "${LEGACY_UNINSTALL_KEY}"
FunctionEnd

Section "Install"
  SetOutPath "$INSTDIR"
  Call StopRunningClink
  Call RemoveLegacyInstall

  ; Left by earlier updates; deleting fails harmlessly while an agent session still runs one.
  Delete "$INSTDIR\${EXE}.*.old"
  !insertmacro FreeExecutable "$INSTDIR\${EXE}"
  File "${SOURCE_DIR}\${EXE}"
  File "/oname=LICENSE.txt" "..\LICENSE"
  WriteUninstaller "$INSTDIR\uninstall.exe"

  CreateShortcut "$SMPROGRAMS\${PRODUCT}.lnk" "$INSTDIR\${EXE}" "" "$INSTDIR\${EXE}" 0 \
    SW_SHOWNORMAL "" "Questions and notifications from your AI agents"

  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "${PRODUCT}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\${EXE}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "${PUBLISHER}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "URLInfoAbout" "${WEBSITE}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "EstimatedSize" $0

  ${If} $Autostart = 1
    Call EnableAutostart
  ${EndIf}

  ${If} ${Silent}
  ${AndIf} $NoLaunch = 0
    ${If} $Update = 1
      Exec '"$INSTDIR\${EXE}" --background'
    ${Else}
      Exec '"$INSTDIR\${EXE}"'
    ${EndIf}
  ${EndIf}
SectionEnd

Function EnableAutostart
  WriteRegStr HKCU "${RUN_KEY}" "${APP_ID}" '"$INSTDIR\${EXE}" --background'
  ; Clears an earlier "disabled" from Task Manager's startup list.
  DeleteRegValue HKCU "${APPROVED_KEY}" "${APP_ID}"
FunctionEnd

Function LaunchFromFinishPage
  Exec '"$INSTDIR\${EXE}"'
FunctionEnd

; Shows the current choice: an update keeps starting with Windows if it did before.
Function FinishPageShow
  ReadRegStr $0 HKCU "${RUN_KEY}" "${APP_ID}"
  ${If} $0 != ""
    ${NSD_Check} $mui.FinishPage.ShowReadme
  ${EndIf}
FunctionEnd

Function FinishPageLeave
  ${NSD_GetState} $mui.FinishPage.ShowReadme $0
  ${If} $0 <> ${BST_CHECKED}
    DeleteRegValue HKCU "${RUN_KEY}" "${APP_ID}"
  ${EndIf}
FunctionEnd

; ---------------------------------------------------------------------------------------------
; Uninstall: removes only the files setup installed, never the whole folder.

Section "Uninstall"
  ${If} ${FileExists} "$INSTDIR\${EXE}"
    DetailPrint "Closing ${PRODUCT}..."
    nsExec::Exec '"$INSTDIR\${EXE}" quit'
    Pop $0
  ${EndIf}
  FindWindow $0 "${TRAY_CLASS}"
  ${If} $0 <> 0
    SendMessage $0 ${WM_CLOSE} 0 0 /TIMEOUT=5000
    !insertmacro WaitForWindowToClose "${TRAY_CLASS}"
  ${EndIf}

  ReadRegStr $0 HKCU "${RUN_KEY}" "${APP_ID}"
  ${If} $0 == '"$INSTDIR\${EXE}" --background'
    DeleteRegValue HKCU "${RUN_KEY}" "${APP_ID}"
    DeleteRegValue HKCU "${APPROVED_KEY}" "${APP_ID}"
  ${EndIf}

  !insertmacro FreeExecutable "$INSTDIR\${EXE}"
  Delete "$INSTDIR\${EXE}.*.old"
  Delete "$INSTDIR\LICENSE.txt"
  Delete "$INSTDIR\uninstall.exe"
  ; Only succeeds if nothing else was put in the folder.
  RMDir "$INSTDIR"

  Delete "$SMPROGRAMS\${PRODUCT}.lnk"
  DeleteRegKey HKCU "${UNINSTALL_KEY}"
SectionEnd
