Unicode true
!include "MUI2.nsh"
!include "x64.nsh"

Name "Relecture"
OutFile "${OUTPUT}"
InstallDir "$LOCALAPPDATA\Programs\Relecture"
InstallDirRegKey HKCU "Software\Relecture" "InstallDir"
RequestExecutionLevel user
SetCompressor /SOLID lzma

!define MUI_ICON "${STAGE}\Relecture.ico"
!define MUI_UNICON "${STAGE}\Relecture.ico"
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\bin\relecture.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Start Relecture"
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "Relecture"
VIAddVersionKey "FileDescription" "Relecture Setup"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"

Function .onInit
    ${IfNot} ${RunningX64}
        MessageBox MB_ICONSTOP "This installer requires 64-bit Windows."
        Abort
    ${EndIf}
    SetRegView 64
    System::Call 'kernel32::CreateMutexW(p0, i0, w "Local\Relecture.Setup") p .r0 ?e'
    Pop $1
    StrCmp $0 0 setup_unavailable
    StrCmp $1 183 setup_unavailable
    Return

    setup_unavailable:
        IfSilent +2
        MessageBox MB_ICONEXCLAMATION "Another Relecture installer is running or could not be opened."
        SetErrorLevel 1
        Abort
FunctionEnd

Function PrepareUpgrade
    InitPluginsDir
    SetOutPath "$PLUGINSDIR"
    File "${STAGE}\prepare-upgrade.exe"
    DetailPrint "Closing the previous Relecture and checking its files…"

    check:
        nsExec::Exec /TIMEOUT=30000 '"$PLUGINSDIR\prepare-upgrade.exe" "$INSTDIR\."'
        Pop $0
        StrCmp $0 0 ready

        IfSilent stop
        MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "Setup could not unlock the installed Relecture files. Close Relecture and retry." IDRETRY check
    stop:
        SetErrorLevel 1
        Abort
    ready:
FunctionEnd

Section "Relecture"
    Call PrepareUpgrade
    SetOutPath "$INSTDIR"
    File "${STAGE}\Relecture.ico"
    File "${STAGE}\LICENSE"
    File /r "${STAGE}\bin"
    File /r "${STAGE}\lib"
    File /r "${STAGE}\share"
    WriteUninstaller "$INSTDIR\Uninstall.exe"
    CreateDirectory "$SMPROGRAMS\Relecture"
    CreateShortcut "$SMPROGRAMS\Relecture\Relecture.lnk" "$INSTDIR\bin\relecture.exe" "" "$INSTDIR\Relecture.ico"
    CreateShortcut "$SMPROGRAMS\Relecture\Uninstall.lnk" "$INSTDIR\Uninstall.exe"
    WriteRegStr HKCU "Software\Relecture" "InstallDir" "$INSTDIR"
    WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Relecture" "DisplayName" "Relecture"
    WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Relecture" "DisplayVersion" "${VERSION}"
    WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Relecture" "UninstallString" '"$INSTDIR\Uninstall.exe"'
    WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Relecture" "DisplayIcon" '"$INSTDIR\Relecture.ico"'
    WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Relecture" "NoModify" 1
    WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Relecture" "NoRepair" 1
SectionEnd

Section "Uninstall"
    SetRegView 64
    Delete "$SMPROGRAMS\Relecture\Relecture.lnk"
    Delete "$SMPROGRAMS\Relecture\Uninstall.lnk"
    RMDir "$SMPROGRAMS\Relecture"
    RMDir /r "$INSTDIR\bin"
    RMDir /r "$INSTDIR\lib"
    RMDir /r "$INSTDIR\share"
    Delete "$INSTDIR\Relecture.ico"
    Delete "$INSTDIR\LICENSE"
    Delete "$INSTDIR\Uninstall.exe"
    RMDir "$INSTDIR"
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Relecture"
    DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Relecture"
    DeleteRegValue HKCU "Software\Relecture" "InstallDir"
    DeleteRegKey /ifempty HKCU "Software\Relecture"
SectionEnd
