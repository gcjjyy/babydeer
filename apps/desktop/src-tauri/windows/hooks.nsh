; Becomes a part of the installer, which calls macros with these names. File types, menus and
; PATH are changed by our own program: it is tested, and strings are limited to 1024
; characters here, which would cut off a long PATH.

!macro NSIS_HOOK_PREINSTALL
  ; The command may be running, for example for an AI assistant, and only the program with
  ; the window is looked for. What runs cannot be replaced, but it can be renamed.
  ${If} ${FileExists} "$INSTDIR\bin\babydeer.exe"
    Delete "$INSTDIR\bin\babydeer.old.exe"
    Rename "$INSTDIR\bin\babydeer.exe" "$INSTDIR\bin\babydeer.old.exe"
    ; Fails while it runs. The next update or the uninstaller will do it.
    Delete "$INSTDIR\bin\babydeer.old.exe"
    ClearErrors
  ${EndIf}
!macroend

!define BABYDEER_CLASSIC_KEY "Software\Classes\CLSID\{e132b35e-166c-4e42-bdac-e5abc35c428e}"
!define BABYDEER_PREVIEW "{c413129f-b980-4785-bcdc-73411f8903b9}"
!define BABYDEER_PREVIEW_KEY "Software\Classes\CLSID\${BABYDEER_PREVIEW}"
!define PREVIEW_HANDLERS "Software\Microsoft\Windows\CurrentVersion\PreviewHandlers"

; The installer can be a 32-bit process on either native architecture.
; Appx cmdlets need the native PowerShell host.
!macro BABYDEER_ENTER_APPX
  Push $1
  StrCpy $1 "$WINDIR\Sysnative\WindowsPowerShell\v1.0\powershell.exe"
  ${IfNot} ${FileExists} "$1"
    StrCpy $1 "$SYSDIR\WindowsPowerShell\v1.0\powershell.exe"
  ${EndIf}
  System::Call 'kernel32::SetEnvironmentVariable(t "BABYDEER_INSTALL", t "$INSTDIR")'
!macroend

!macro BABYDEER_LEAVE_APPX
  Pop $0
  Pop $1
  System::Call 'kernel32::SetEnvironmentVariable(t "BABYDEER_INSTALL", p 0)'
  ClearErrors
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ; Only register the DLL classes. Setup attaches them to menu entries and
  ; file types when the user enables those features.
  ${If} ${FileExists} "$INSTDIR\BabyDeerExplorer.dll"
    SetRegView 64
    WriteRegStr HKCU "${BABYDEER_CLASSIC_KEY}" "" "Baby Deer"
    WriteRegStr HKCU "${BABYDEER_CLASSIC_KEY}\InprocServer32" "" "$INSTDIR\BabyDeerExplorer.dll"
    WriteRegStr HKCU "${BABYDEER_CLASSIC_KEY}\InprocServer32" "ThreadingModel" "Apartment"
    ; Only the preview class runs in the low-integrity Prevhost.
    WriteRegStr HKCU "${BABYDEER_PREVIEW_KEY}" "" "Baby Deer"
    WriteRegStr HKCU "${BABYDEER_PREVIEW_KEY}" "AppID" "{6d2b5079-2f0b-48dd-ab7f-97cec514d30b}"
    WriteRegStr HKCU "${BABYDEER_PREVIEW_KEY}\InprocServer32" "" "$INSTDIR\BabyDeerExplorer.dll"
    WriteRegStr HKCU "${BABYDEER_PREVIEW_KEY}\InprocServer32" "ThreadingModel" "Apartment"
    WriteRegStr HKCU "${PREVIEW_HANDLERS}" "${BABYDEER_PREVIEW}" "Baby Deer"
    SetRegView lastused
    ClearErrors
  ${EndIf}
  ; Windows 11 also needs a signed identity package. Pass the install
  ; directory as data, including when it contains PowerShell punctuation.
  ${If} ${FileExists} "$INSTDIR\BabyDeerExplorer.msix"
    !insertmacro BABYDEER_ENTER_APPX
    nsExec::ExecToLog '"$1" -NoProfile -NonInteractive -Command "if ([Environment]::OSVersion.Version.Build -ge 22000) { Add-AppxPackage -Path (Join-Path $$env:BABYDEER_INSTALL BabyDeerExplorer.msix) -ExternalLocation $$env:BABYDEER_INSTALL -ErrorAction Stop }"'
    !insertmacro BABYDEER_LEAVE_APPX
  ${EndIf}
  ; SHCNE_ASSOCCHANGED tells Explorer to refresh its cached handlers.
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  SetRegView 64
  ReadRegStr $0 HKCU "${BABYDEER_CLASSIC_KEY}\InprocServer32" ""
  ${If} $0 == "$INSTDIR\BabyDeerExplorer.dll"
    DeleteRegKey HKCU "${BABYDEER_CLASSIC_KEY}"
  ${EndIf}
  ReadRegStr $0 HKCU "${BABYDEER_PREVIEW_KEY}\InprocServer32" ""
  ${If} $0 == "$INSTDIR\BabyDeerExplorer.dll"
    DeleteRegValue HKCU "${PREVIEW_HANDLERS}" "${BABYDEER_PREVIEW}"
    DeleteRegKey HKCU "${BABYDEER_PREVIEW_KEY}"
  ${EndIf}
  SetRegView lastused
  ClearErrors
  ; Remove this installer's package even before an update. The next installer
  ; might be unsigned. A loaded surrogate can keep the previous DLL open.
  ${If} ${FileExists} "$INSTDIR\BabyDeerExplorer.msix"
    !insertmacro BABYDEER_ENTER_APPX
    nsExec::ExecToLog '"$1" -NoProfile -NonInteractive -Command "$$signer = (Get-AuthenticodeSignature -LiteralPath (Join-Path $$env:BABYDEER_INSTALL BabyDeerExplorer.dll)).SignerCertificate.Subject; Get-AppxPackage -Name io.github.gcjjyy.BabyDeer.Explorer | Where-Object { $$signer -and $$_.Publisher -eq $$signer } | Remove-AppxPackage -ErrorAction Stop"'
    !insertmacro BABYDEER_LEAVE_APPX
  ${EndIf}
  ${If} ${FileExists} "$INSTDIR\BabyDeerExplorer.dll"
    Delete "$INSTDIR\BabyDeerExplorer.old.dll"
    Rename "$INSTDIR\BabyDeerExplorer.dll" "$INSTDIR\BabyDeerExplorer.old.dll"
    Delete "$INSTDIR\BabyDeerExplorer.old.dll"
    ClearErrors
  ${EndIf}
  ; An update removes the old version first. What people have chosen stays then.
  ${If} $UpdateMode <> 1
    nsExec::ExecToLog '"$INSTDIR\bin\babydeer.exe" setup --undo --yes'
    Pop $0
  ${EndIf}
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
  Delete "$INSTDIR\bin\babydeer.old.exe"
  ClearErrors
!macroend
