; The installer for Windows. release.sh runs makensis with:
;   PROGRAM  the zshell.exe to put inside      LICENSES  the licenses of what is in it
;   OUT      the installer to write            VERSION   such as 0.1.1
;   ARM      defined for processors of that kind
; It installs for one user and needs no administrator. With /S it asks nothing, which is how Zshell updates itself.
; /D=folder, as the last word, chooses another folder.

Unicode true
!include MUI2.nsh
!include LogicLib.nsh
!include FileFunc.nsh
!include WinVer.nsh
!include x64.nsh

!define UNINSTALL "Software\Microsoft\Windows\CurrentVersion\Uninstall\Zshell"

Name "Zshell"
OutFile "${OUT}"
BrandingText "Zshell and Zftp ${VERSION}"
RequestExecutionLevel user
ManifestDPIAware true
SetCompressor /SOLID lzma
AllowSkipFiles off
InstallDir "$LOCALAPPDATA\Programs\Zshell"
; A newer version goes where the older one is.
InstallDirRegKey HKCU "${UNINSTALL}" "InstallLocation"

VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "Zshell"
VIAddVersionKey "FileDescription" "Installs Zshell and Zftp"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "The makers of Zshell"

!define MUI_ICON "icons/zshell.ico"
!define MUI_UNICON "icons/zshell.ico"
!define MUI_WELCOMEFINISHPAGE_BITMAP "icons/setup.bmp"
!define MUI_ABORTWARNING
!define MUI_WELCOMEPAGE_TITLE "Zshell and Zftp ${VERSION}"
!define MUI_WELCOMEPAGE_TEXT "This installs an SSH terminal and its file transfer program, for your user only.$\r$\n$\r$\nA version that is there already is replaced. Your sessions, keys and settings stay as they are.$\r$\n$\r$\nClick Next to go on."
!define MUI_COMPONENTSPAGE_SMALLDESC
!define MUI_FINISHPAGE_TITLE "Zshell and Zftp are ready"
!define MUI_FINISHPAGE_TEXT "Both are in the start menu.$\r$\n$\r$\nTo remove them, use the installed apps in the settings of Windows."
!define MUI_FINISHPAGE_RUN "$INSTDIR\zshell.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Start Zshell"

!define MUI_PAGE_CUSTOMFUNCTION_SHOW welcomeLogos
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!define MUI_PAGE_CUSTOMFUNCTION_SHOW finishLogos
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

; setup.bmp is only the dark ground. This puts the logos on it, in a size that needs no stretching on this screen.
; Takes the control and its bitmap from the stack, and leaves the new bitmap there.
Function logos
    Pop $1
    Pop $0
    System::Call '*(i, i, i, i) p .r2'
    System::Call 'user32::GetClientRect(p r0, p r2)'
    System::Call '*$2(i, i, i .r3, i .r4)'
    System::Free $2
    ; 24 bits and no more: controls take a picture with 32 bits for a transparent one.
    System::Call 'user32::LoadImage(p 0, t "$PLUGINSDIR\modern-wizard.bmp", i ${IMAGE_BITMAP}, i r3, i r4, i ${LR_LOADFROMFILE}|${LR_CREATEDIBSECTION}) p .r5'
    ${If} $5 P= 0
        Push $1
        Return
    ${EndIf}
    ; The logos take 90 of 164 parts of the width, and 206 of 314 parts of the height with 26 between them.
    IntOp $6 $3 * 90
    IntOp $6 $6 / 164
    IntOp $7 $4 * 90
    IntOp $7 $7 / 314
    ${If} $7 < $6
        StrCpy $6 $7
    ${EndIf}
    StrCpy $2 90
    !macro SIZE N
        ${If} $6 >= ${N}
            StrCpy $2 ${N}
        ${EndIf}
    !macroend
    ; The sizes that icons.sh puts into the files.
    !insertmacro SIZE 100
    !insertmacro SIZE 110
    !insertmacro SIZE 120
    !insertmacro SIZE 130
    !insertmacro SIZE 140
    !insertmacro SIZE 150
    !insertmacro SIZE 160
    !insertmacro SIZE 180
    !insertmacro SIZE 200
    !insertmacro SIZE 220
    !insertmacro SIZE 240
    !insertmacro SIZE 256
    IntOp $6 $3 - $2
    IntOp $6 $6 / 2 ; from the left
    IntOp $9 $2 * 116
    IntOp $9 $9 / 90 ; from one logo to the next
    IntOp $7 $4 - $9
    IntOp $7 $7 - $2
    IntOp $7 $7 / 2 ; from the top
    IntOp $9 $7 + $9
    File "/oname=$PLUGINSDIR\zshell.ico" "icons/setup-zshell.ico"
    File "/oname=$PLUGINSDIR\zftp.ico" "icons/setup-zftp.ico"
    System::Call 'gdi32::CreateCompatibleDC(p 0) p .r3'
    System::Call 'gdi32::SelectObject(p r3, p r5) p .r4'
    !macro LOGO NAME TOP
        System::Call 'user32::LoadImage(p 0, t "$PLUGINSDIR\${NAME}.ico", i ${IMAGE_ICON}, i r2, i r2, i ${LR_LOADFROMFILE}) p .r8'
        System::Call 'user32::DrawIconEx(p r3, i r6, i ${TOP}, p r8, i r2, i r2, i 0, p 0, i 3)'
        System::Call 'user32::DestroyIcon(p r8)'
    !macroend
    !insertmacro LOGO zshell r7
    !insertmacro LOGO zftp r9
    System::Call 'gdi32::SelectObject(p r3, p r4)'
    System::Call 'gdi32::DeleteDC(p r3)'
    SendMessage $0 ${STM_SETIMAGE} ${IMAGE_BITMAP} $5
    System::Call 'gdi32::DeleteObject(p r1)'
    Push $5
FunctionEnd
Function welcomeLogos
    Push $mui.WelcomePage.Image
    Push $mui.WelcomePage.Image.Bitmap
    Call logos
    Pop $mui.WelcomePage.Image.Bitmap
FunctionEnd
Function finishLogos
    Push $mui.FinishPage.Image
    Push $mui.FinishPage.Image.Bitmap
    Call logos
    Pop $mui.FinishPage.Image.Bitmap
FunctionEnd

Function .onInit
    ${IfNot} ${AtLeastWin10}
        MessageBox MB_OK|MB_ICONSTOP "Zshell needs Windows 10 or newer." /SD IDOK
        Abort
    ${EndIf}
    !ifdef ARM
        ${IfNot} ${IsNativeARM64}
            MessageBox MB_OK|MB_ICONSTOP "This installer is for computers with an ARM processor. Take the one with amd64 in its name." /SD IDOK
            Abort
        ${EndIf}
    !else
        ${IfNot} ${RunningX64}
        ${AndIfNot} ${IsNativeARM64}
            MessageBox MB_OK|MB_ICONSTOP "Zshell needs a 64-bit Windows." /SD IDOK
            Abort
        ${EndIf}
    !endif
FunctionEnd

Section "Zshell and Zftp" PROGRAMS
    SectionIn RO
    SetOutPath "$INSTDIR"
    ; All of the new program has to be there before the old one goes.
    File "/oname=zshell.new" "${PROGRAM}"
    Delete "$INSTDIR\zshell-old-*.exe"
    ; A program that runs cannot be deleted, but it can get another name. Zshell deletes such files when it starts.
    GetTempFileName $0 "$INSTDIR"
    Delete "$0"
    ${GetBaseName} "$0" $1
    ClearErrors
    ${If} ${FileExists} "$INSTDIR\zshell.exe"
        Rename "$INSTDIR\zshell.exe" "$INSTDIR\zshell-old-$1.exe"
    ${EndIf}
    ${IfNot} ${Errors}
        Rename "$INSTDIR\zshell.new" "$INSTDIR\zshell.exe"
        ${If} ${Errors}
            Rename "$INSTDIR\zshell-old-$1.exe" "$INSTDIR\zshell.exe"
            SetErrors
        ${EndIf}
    ${EndIf}
    ${If} ${Errors}
        Delete "$INSTDIR\zshell.new"
        SetErrorLevel 3
        MessageBox MB_OK|MB_ICONSTOP "The version of Zshell in $INSTDIR cannot be replaced." /SD IDOK
        Abort "The old version cannot be replaced."
    ${EndIf}
    Delete "$INSTDIR\zshell-old-$1.exe"
    File "/oname=THIRD-PARTY-LICENSES.txt" "${LICENSES}"
    WriteUninstaller "$INSTDIR\uninstall.exe"
SectionEnd

Section /o "Icons on the desktop" DESKTOP
SectionEnd

; The program itself knows best what Windows has to know about it.
Section "-Register"
    StrCpy $2 ""
    ${If} ${SectionIsSelected} ${DESKTOP}
        StrCpy $2 " --desktop"
    ${EndIf}
    DetailPrint "Adding the start menu entries..."
    ClearErrors
    ExecWait '"$INSTDIR\zshell.exe" --register$2' $0
    ${If} ${Errors}
    ${OrIf} $0 <> 0
        SetErrorLevel 4
        MessageBox MB_OK|MB_ICONEXCLAMATION "Zshell is in $INSTDIR, but Windows did not take its start menu entries." /SD IDOK
    ${EndIf}
SectionEnd

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
    !insertmacro MUI_DESCRIPTION_TEXT ${PROGRAMS} "The SSH terminal and the file transfer program. Both are in one file."
    !insertmacro MUI_DESCRIPTION_TEXT ${DESKTOP} "One icon for each program on your desktop."
!insertmacro MUI_FUNCTION_DESCRIPTION_END

Section "Uninstall"
    again:
    ClearErrors
    ${If} ${FileExists} "$INSTDIR\zshell.exe"
        ; Nobody may write to a program that runs.
        FileOpen $0 "$INSTDIR\zshell.exe" a
        ${If} ${Errors}
            MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "Zshell or Zftp is still open. Close all of its windows first." /SD IDCANCEL IDRETRY again
            SetErrorLevel 3
            Abort "Zshell is still open."
        ${EndIf}
        FileClose $0
        ExecWait '"$INSTDIR\zshell.exe" --unregister'
        Delete "$INSTDIR\zshell.exe"
    ${EndIf}
    Delete "$INSTDIR\zshell-old-*.exe"
    Delete "$INSTDIR\THIRD-PARTY-LICENSES.txt"
    Delete "$INSTDIR\uninstall.exe"
    ; Only what this installer made is removed, so a folder with other files stays.
    RMDir "$INSTDIR"
    DetailPrint "Your sessions and settings are still there, in the folder Zshell of AppData."
SectionEnd
