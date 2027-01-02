Var OwcPeerWasRunning
Var OwcPrevRun

!macro NSIS_HOOK_PREINSTALL
  !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"
  StrCpy $OwcPeerWasRunning "0"
  StrCpy $OwcPrevRun ""
  ${If} ${FileExists} "$INSTDIR\owc.exe"
    ClearErrors
    ReadRegStr $OwcPrevRun HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "OpenWebCorpus"
    ${If} ${Errors}
      StrCpy $OwcPrevRun ""
    ${EndIf}
    nsExec::ExecToLog `"$INSTDIR\owc.exe" peer stop`
    Pop $0
    ${If} $0 == 0
      StrCpy $OwcPeerWasRunning "1"
      Sleep 500
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTINSTALL
  System::Call 'Kernel32::SetEnvironmentVariable(t "OWC_NSIS_INSTDIR", t "$INSTDIR")'
  nsExec::ExecToLog `powershell.exe -NoProfile -NonInteractive -WindowStyle Hidden -Command "$$d = $$env:OWC_NSIS_INSTDIR.TrimEnd('\'); $$k = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment'); if ($$k) { $$v = $$k.GetValue('Path', '', 'DoNotExpandEnvironmentNames'); $$p = @($$v -split ';' | Where-Object { $$_ -ne '' }); if (-not ($$p | Where-Object { $$_.TrimEnd('\') -ieq $$d })) { $$p += $$d; $$k.SetValue('Path', ($$p -join ';'), 'ExpandString') }; $$k.Close() }"`
  Pop $0
  SendMessage 0xffff 0x001A 0 "STR:Environment" /TIMEOUT=5000
  ${If} $OwcPeerWasRunning == "1"
    nsExec::ExecToLog `"$INSTDIR\owc.exe" peer start`
    Pop $0
    ${If} $0 != 0
      ${If} $OwcPrevRun != ""
        WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "OpenWebCorpus" "$OwcPrevRun"
      ${EndIf}
    ${EndIf}
  ${ElseIf} $OwcPrevRun != ""
    WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "OpenWebCorpus" "$OwcPrevRun"
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"
  ${If} ${FileExists} "$INSTDIR\owc.exe"
    nsExec::ExecToLog `"$INSTDIR\owc.exe" peer stop`
    Pop $0
    ${If} $0 == 0
      Sleep 500
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  System::Call 'Kernel32::SetEnvironmentVariable(t "OWC_NSIS_INSTDIR", t "$INSTDIR")'
  nsExec::ExecToLog `powershell.exe -NoProfile -NonInteractive -WindowStyle Hidden -Command "$$d = $$env:OWC_NSIS_INSTDIR.TrimEnd('\'); $$k = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $$true); if ($$k) { $$v = $$k.GetValue('Path', '', 'DoNotExpandEnvironmentNames'); $$p = @($$v -split ';' | Where-Object { $$_ -ne '' -and $$_.TrimEnd('\') -ine $$d }); $$k.SetValue('Path', ($$p -join ';'), 'ExpandString'); $$k.Close() }"`
  Pop $0
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "OpenWebCorpus"
  SendMessage 0xffff 0x001A 0 "STR:Environment" /TIMEOUT=5000
!macroend
