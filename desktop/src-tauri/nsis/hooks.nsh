!macro NSIS_HOOK_PREINSTALL
  IfFileExists "$INSTDIR\owc.exe" 0 +2
  nsExec::ExecToLog `"$INSTDIR\owc.exe" peer stop`
!macroend

!macro NSIS_HOOK_POSTINSTALL
  System::Call 'Kernel32::SetEnvironmentVariable(t "OWC_NSIS_INSTDIR", t "$INSTDIR")'
  nsExec::ExecToLog `powershell.exe -NoProfile -NonInteractive -WindowStyle Hidden -Command "$$d = $$env:OWC_NSIS_INSTDIR.TrimEnd('\'); $$k = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment'); if ($$k) { $$v = $$k.GetValue('Path', '', 'DoNotExpandEnvironmentNames'); $$p = @($$v -split ';' | Where-Object { $$_ -ne '' }); if (-not ($$p | Where-Object { $$_.TrimEnd('\') -ieq $$d })) { $$p += $$d; $$k.SetValue('Path', ($$p -join ';'), 'ExpandString') }; $$k.Close() }"`
  SendMessage 0xffff 0x001A 0 "STR:Environment" /TIMEOUT=5000
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  IfFileExists "$INSTDIR\owc.exe" 0 +2
  nsExec::ExecToLog `"$INSTDIR\owc.exe" peer stop`
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  System::Call 'Kernel32::SetEnvironmentVariable(t "OWC_NSIS_INSTDIR", t "$INSTDIR")'
  nsExec::ExecToLog `powershell.exe -NoProfile -NonInteractive -WindowStyle Hidden -Command "$$d = $$env:OWC_NSIS_INSTDIR.TrimEnd('\'); $$k = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $$true); if ($$k) { $$v = $$k.GetValue('Path', '', 'DoNotExpandEnvironmentNames'); $$p = @($$v -split ';' | Where-Object { $$_ -ne '' -and $$_.TrimEnd('\') -ine $$d }); $$k.SetValue('Path', ($$p -join ';'), 'ExpandString'); $$k.Close() }"`
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "OpenWebCorpus"
  SendMessage 0xffff 0x001A 0 "STR:Environment" /TIMEOUT=5000
!macroend
