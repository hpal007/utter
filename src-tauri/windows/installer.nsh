; The Windows installer's hooks (tauri.installer.conf.json): the install folder, which holds
; utter.exe, goes on the user's PATH and comes off it at uninstall. The folder is
; handed over in UTTER_DIR, so no quote in it reaches the command; Path is read and written
; unexpanded, so entries like %USERPROFILE%\... keep expanding.

!macro NSIS_HOOK_POSTINSTALL
  System::Call 'kernel32::SetEnvironmentVariable(t "UTTER_DIR", t "$INSTDIR")i'
  nsExec::Exec `powershell.exe -NoProfile -NonInteractive -Command "$$k='HKCU:\Environment'; $$d=$$env:UTTER_DIR; $$p=(Get-Item $$k).GetValue('Path','','DoNotExpandEnvironmentNames'); $$a=@($$p -split ';' | ? { $$_ -and $$_ -ne $$d }) + $$d; Set-ItemProperty $$k Path ($$a -join ';') -Type ExpandString; [Environment]::SetEnvironmentVariable('UTTER_DIR', $$null, 'User')"`
  Pop $0
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  System::Call 'kernel32::SetEnvironmentVariable(t "UTTER_DIR", t "$INSTDIR")i'
  nsExec::Exec `powershell.exe -NoProfile -NonInteractive -Command "$$k='HKCU:\Environment'; $$d=$$env:UTTER_DIR; $$p=(Get-Item $$k).GetValue('Path','','DoNotExpandEnvironmentNames'); $$a=@($$p -split ';' | ? { $$_ -and $$_ -ne $$d }); Set-ItemProperty $$k Path ($$a -join ';') -Type ExpandString; [Environment]::SetEnvironmentVariable('UTTER_DIR', $$null, 'User')"`
  Pop $0
!macroend
