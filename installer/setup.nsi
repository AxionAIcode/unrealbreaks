; Per-user install, no administrator rights. Built by build.ps1.
Unicode true
SetCompressor /SOLID lzma
!ifndef ENVKEY
  !define ENVKEY "Environment" ; tests point this at another key
!endif
!ifndef WV2
  !define WV2 "Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}" ; tests point this at another key
!endif
!include "MUI2.nsh"
!include "WinMessages.nsh"
!include "LogicLib.nsh"
Name "UnrealBreaks"
OutFile "${OUT}"
InstallDir "$LOCALAPPDATA\Programs\UnrealBreaks"
RequestExecutionLevel user
!define UNKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\UnrealBreaks"
!define MUI_ICON "icon.ico"
!define MUI_UNICON "icon.ico"
!define MUI_FINISHPAGE_RUN "$INSTDIR\UnrealBreaks.exe"
!define MUI_FINISHPAGE_TEXT "Open UnrealBreaks from the Start menu, or type ub in a new terminal."
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

; PATH is changed through PowerShell: NSIS strings are cut at 1024 characters, which would destroy a long PATH.
!macro PATHEDIT EXPR
  System::Call 'kernel32::SetEnvironmentVariable(t "UB_DIR", t "$INSTDIR")'
  nsExec::Exec `powershell.exe -NoProfile -Command "$$k=[Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('${ENVKEY}');$$p=@([string]$$k.GetValue('Path','','DoNotExpandEnvironmentNames') -split ';' | ? {$$_ -and $$_ -ne $$env:UB_DIR});$$k.SetValue('Path',((${EXPR}) -join ';'),'ExpandString')"`
  Pop $0
  SendMessage ${HWND_BROADCAST} ${WM_SETTINGCHANGE} 0 "STR:Environment" /TIMEOUT=2000
!macroend

!macro CLOSED DIR
  ${If} ${FileExists} "${DIR}\UnrealBreaks.exe"
    ClearErrors
    FileOpen $0 "${DIR}\UnrealBreaks.exe" a ; fails while the app is running
    ${If} ${Errors}
      MessageBox MB_OK|MB_ICONEXCLAMATION "Close UnrealBreaks first, then run this again." /SD IDOK
      Abort
    ${EndIf}
    FileClose $0
  ${EndIf}
!macroend

; Windows 10 may lack WebView2, which is part of Windows 11. Get it from Microsoft, and only run it if Microsoft signed it.
Section
  !insertmacro CLOSED $INSTDIR
  ReadRegStr $0 HKLM "SOFTWARE\WOW6432Node\${WV2}" "pv"
  ${If} $0 == ""
    ReadRegStr $0 HKCU "Software\${WV2}" "pv"
  ${EndIf}
  ${If} $0 == ""
  ${OrIf} $0 == "0.0.0.0"
    DetailPrint "Getting Microsoft WebView2. This can take a minute."
    InitPluginsDir
    System::Call 'kernel32::SetEnvironmentVariable(t "UB_WV2", t "$PLUGINSDIR\webview2.exe")'
    nsExec::Exec `powershell.exe -NoProfile -Command "$$ErrorActionPreference='Stop';$$ProgressPreference='SilentlyContinue';[Net.ServicePointManager]::SecurityProtocol='Tls12';Invoke-WebRequest -UseBasicParsing 'https://go.microsoft.com/fwlink/p/?LinkId=2124703' -OutFile $$env:UB_WV2;$$s=Get-AuthenticodeSignature $$env:UB_WV2;if($$s.Status -ne 'Valid' -or $$s.SignerCertificate.Subject -notlike '*O=Microsoft Corporation*'){exit 1}"`
    Pop $0
    ${If} $0 == 0
      ExecWait '"$PLUGINSDIR\webview2.exe" /silent /install' $0
      DetailPrint "WebView2 setup finished ($0)."
    ${Else}
      DetailPrint "Couldn't get WebView2. UnrealBreaks will say where to find it."
    ${EndIf}
  ${EndIf}
  SetOutPath "$INSTDIR"
  File "${BIN}\UnrealBreaks.exe"
  File "${BIN}\ub.exe"
  File /oname=LICENSE.txt "..\LICENSE"
  File "..\THIRD-PARTY.txt"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  CreateShortcut "$SMPROGRAMS\UnrealBreaks.lnk" "$INSTDIR\UnrealBreaks.exe"
  !insertmacro PATHEDIT "$$p+$$env:UB_DIR"
  WriteRegStr HKCU "${UNKEY}" "DisplayName" "UnrealBreaks"
  WriteRegStr HKCU "${UNKEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNKEY}" "DisplayIcon" "$INSTDIR\UnrealBreaks.exe"
  WriteRegStr HKCU "${UNKEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegDWORD HKCU "${UNKEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNKEY}" "NoRepair" 1
SectionEnd

; Chats, outputs and settings in %USERPROFILE%\.unrealbreaks are kept.
Section "Uninstall"
  !insertmacro CLOSED $INSTDIR
  !insertmacro PATHEDIT "$$p"
  Delete "$SMPROGRAMS\UnrealBreaks.lnk"
  Delete "$INSTDIR\UnrealBreaks.exe"
  Delete "$INSTDIR\ub.exe"
  Delete "$INSTDIR\LICENSE.txt"
  Delete "$INSTDIR\THIRD-PARTY.txt"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "${UNKEY}"
SectionEnd
