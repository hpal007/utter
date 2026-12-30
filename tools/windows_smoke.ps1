# Installs the Windows installer silently and walks through what a first run does from `utter`:
# start, the doctor's checks, a speech model downloaded and chosen, then stop and uninstall.
# Fails at the first step that does not go through (.github/workflows/windows.yml).
#
#     tools/windows_smoke.ps1 -Installer <Utter_..._x64-setup.exe>

param([Parameter(Mandatory = $true)][string]$Installer, [string]$Symbols = '')

$ErrorActionPreference = 'Stop'
$Identifier = 'com.harishchandrapal.utterx'

function Step([string]$Name) { Write-Host "`n=== $Name" }

# A plain function, so `--version` and the like reach utter.exe as they are.
function Utter {
    Write-Host "> utter $($args -join ' ')"
    & $script:Utter @args
    $script:Exit = $LASTEXITCODE
    Write-Host "(exit $script:Exit)"
}

function Must([string]$What) {
    if ($script:Exit -ne 0) { throw "$What failed (exit $script:Exit)" }
}

Step 'Install'
$process = Start-Process -FilePath $Installer -ArgumentList '/S' -Wait -PassThru
if ($process.ExitCode -ne 0) { throw "the installer exited with $($process.ExitCode)" }
$app = Get-ChildItem $env:LOCALAPPDATA -Filter utter-app.exe -Recurse -Depth 2 -ErrorAction SilentlyContinue |
    Select-Object -First 1
if (-not $app) { throw 'utter-app.exe is not under %LOCALAPPDATA% after installing' }
$dir = $app.DirectoryName
Get-ChildItem $dir -Recurse | Format-Table FullName, Length -AutoSize
$script:Utter = Join-Path $dir 'utter.exe'
if (-not (Test-Path $script:Utter)) { throw "no utter.exe next to $($app.FullName)" }
if (-not (Test-Path (Join-Path $dir 'helpers/llama/llama-server.exe'))) { throw 'no llama-server.exe among the resources' }
if (-not (Test-Path (Join-Path $dir 'THIRD-PARTY-LICENSES.txt'))) { throw 'no THIRD-PARTY-LICENSES.txt among the resources' }
# The runner has the Visual C++ Redistributable; a PC may not, so the helper carries its own.
foreach ($dll in 'vcruntime140.dll', 'vcruntime140_1.dll', 'msvcp140.dll') {
    if (-not (Test-Path (Join-Path $dir "helpers/llama/$dll"))) { throw "no $dll beside llama-server.exe" }
}

Step 'The install folder is on the PATH'
$path = (Get-Item 'HKCU:\Environment').GetValue('Path', '', 'DoNotExpandEnvironmentNames')
Write-Host $path
if (-not (($path -split ';') -contains $dir)) { throw "$dir is not on the user's PATH" }

Step 'Version'
Utter --version; Must 'utter --version'

Step 'Start'
# Each key event the listener gets, logged without the key (hotkey/mod.rs), for the key checks;
# started directly, not by `utter start`, so what the key library prints to stderr is kept.
$env:RUST_LOG = 'info,utter_platform::hotkey=debug'
$stderr = Join-Path $env:RUNNER_TEMP 'utter-app.stderr.txt'
Start-Process -FilePath $app.FullName -RedirectStandardError $stderr | Out-Null
$deadline = (Get-Date).AddSeconds(30)
do { Start-Sleep -Seconds 1; & $script:Utter status *> $null } until ($LASTEXITCODE -eq 0 -or (Get-Date) -gt $deadline)
Utter start; Must 'utter start'
Utter status; Must 'utter status'

Step 'Checks and microphones'
# The runner has no microphone, so a check may fail; the app has to answer each.
Utter doctor
if ($script:Exit -notin 0, 1) { throw "utter doctor did not answer (exit $script:Exit)" }
Utter mics; Must 'utter mics'
Utter config get; Must 'utter config get'
Utter keys; Must 'utter keys'

Step 'Utter''s own speech model, downloaded and chosen'
Utter models pull tinyasr-utter; Must 'utter models pull tinyasr-utter'
Utter config set model tinyasr-utter; Must 'utter config set model tinyasr-utter'
$status = & $script:Utter status --json | ConvertFrom-Json
$status | Format-List
if (-not $status.model_installed) { throw 'the speech model chosen is not installed' }
Utter models list; Must 'utter models list'

Step 'Still running after the downloads'
Start-Sleep -Seconds 10
Utter status; Must 'utter status after the downloads'
Utter history list; Must 'utter history list'
Utter debug --json; Must 'utter debug --json'
# The app starts the model's helper program ahead of the first dictation.
if (-not (Get-Process tinyasr-helper -ErrorAction SilentlyContinue)) { throw 'the speech model''s helper is not running' }

Step 'The keys, pressed as a keyboard would (holding Right Alt has to be heard; the rest is reported)'
Add-Type -Namespace Win32 -Name Keys -MemberDefinition @'
[DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint flags, System.UIntPtr extra);
[DllImport("user32.dll")] public static extern short GetAsyncKeyState(int vk);
[DllImport("user32.dll")] public static extern System.IntPtr GetForegroundWindow();
[DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(System.IntPtr window, out uint process);
'@
# Whether this session takes input at all: F7, bound to nothing, reads as down while pressed.
$appProcess = Get-Process utter-app -ErrorAction SilentlyContinue | Select-Object -First 1
Write-Host "keys: this session $([System.Diagnostics.Process]::GetCurrentProcess().SessionId), the app's $($appProcess.SessionId), interactive $([Environment]::UserInteractive)"
[Win32.Keys]::keybd_event(0x76, 0x41, 0, [UIntPtr]::Zero)
Start-Sleep -Milliseconds 100
$f7 = [Win32.Keys]::GetAsyncKeyState(0x76)
[Win32.Keys]::keybd_event(0x76, 0x41, 2, [UIntPtr]::Zero)
Write-Host "keys: an injected F7 reads as down: $(($f7 -band 0x8000) -ne 0)"
# The window in front: the key hook once heard nothing while it was Utter's own.
$front = [uint32]0
[Win32.Keys]::GetWindowThreadProcessId([Win32.Keys]::GetForegroundWindow(), [ref]$front) | Out-Null
Write-Host "keys: in front: $((Get-Process -Id $front -ErrorAction SilentlyContinue).ProcessName) (Utter's own: $($front -eq $appProcess.Id))"
$EXTENDED = 0x1; $UP = 0x2
function Press([byte]$Vk, [byte]$Scan, [uint32]$Flags, [int]$HoldMs) {
    [Win32.Keys]::keybd_event($Vk, $Scan, $Flags, [UIntPtr]::Zero)
    Start-Sleep -Milliseconds $HoldMs
    [Win32.Keys]::keybd_event($Vk, $Scan, $Flags -bor $UP, [UIntPtr]::Zero)
}
$log = Join-Path $env:LOCALAPPDATA "$Identifier/logs/utter.log"
$before = (Get-Content $log).Count
# Right Alt (VK_RMENU, extended) held 1.5 s: with no microphone the dictation fails to start,
# which the log says, so the hold was heard.
Press 0xA5 0x38 $EXTENDED 1500
Start-Sleep -Seconds 3
$after = Get-Content $log | Select-Object -Skip $before
$after | ForEach-Object { Write-Host "  log: $_" }
$holdHeard = [bool]($after -match 'dictation started|microphone did not start|The microphone')
if ($holdHeard) { Write-Host 'keys: the hold was heard' }
else { Write-Host '::warning::keys: holding Right Alt left nothing in the log' }
# `utter keys capture` records F5, then Enter keeps it.
$capture = Start-Job -ScriptBlock { param($u) & $u keys capture 2>&1 } -ArgumentList $script:Utter
Start-Sleep -Seconds 3
Press 0x74 0x3F 0 100
Start-Sleep -Milliseconds 500
Press 0x0D 0x1C 0 100
$captured = Receive-Job $capture -Wait -AutoRemoveJob -ErrorAction SilentlyContinue | Out-String
Write-Host "keys capture said: $captured"
if ($captured -match 'F5') { Write-Host 'keys: F5 was captured' } else { Write-Host '::warning::keys: F5 was not captured' }
# Whether the listener still hears keys after a recording: F7 should show as a key event.
Start-Sleep -Seconds 2
$mark = (Get-Content $log).Count
Press 0x76 0x41 0 100
Start-Sleep -Seconds 2
$heard = @(Get-Content $log | Select-Object -Skip $mark | Where-Object { $_ -match 'key event.*other_key=true' })
Write-Host "keys: after the recording, F7 reached the listener: $($heard.Count -ge 2) ($($heard.Count) of its 2 events)"
# The same with Right Alt, the default key.
$capture = Start-Job -ScriptBlock { param($u) & $u keys capture 2>&1 } -ArgumentList $script:Utter
Start-Sleep -Seconds 3
Press 0xA5 0x38 $EXTENDED 300
Start-Sleep -Milliseconds 500
Press 0x0D 0x1C 0 100
$captured = Receive-Job $capture -Wait -AutoRemoveJob -ErrorAction SilentlyContinue | Out-String
Write-Host "keys capture said: $captured"
if ($captured -match 'Right Alt') { Write-Host 'keys: Right Alt was captured' } else { Write-Host '::warning::keys: Right Alt was not captured' }
# Setting the key by name, as the Setup page's list and `utter config set hold` do.
Utter config set hold 'Right Ctrl'; Must 'utter config set hold Right Ctrl'
Utter config get hold
Utter config set hold 'Right Alt'; Must 'utter config set hold Right Alt'

# A banner stays when the pointer goes over it and off again: switching its clicks once hid the
# overlay for good. It is the app's one wide window that is never activated.
Add-Type @'
using System; using System.Runtime.InteropServices; using System.Collections.Generic;
public static class Overlay {
    public struct Rect { public int Left, Top, Right, Bottom; }
    delegate bool Each(IntPtr window, IntPtr extra);
    [DllImport("user32.dll")] static extern bool EnumWindows(Each each, IntPtr extra);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint process);
    [DllImport("user32.dll")] static extern int GetWindowLongW(IntPtr window, int index);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr window, out Rect rect);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    public static int Style(IntPtr window) { return GetWindowLongW(window, -20); }
    public static IntPtr[] Of(uint process) {
        var found = new List<IntPtr>();
        EnumWindows((window, extra) => {
            uint owner; GetWindowThreadProcessId(window, out owner);
            Rect r; GetWindowRect(window, out r);
            if (owner == process && (Style(window) & 0x08000000) != 0 && r.Right - r.Left > 300) found.Add(window);
            return true;
        }, IntPtr.Zero);
        return found.ToArray();
    }
}
'@
Utter debug notice noTarget; Must 'utter debug notice noTarget'
Start-Sleep -Seconds 1
$overlays = @([Overlay]::Of($appProcess.Id))
Write-Host "banner: $($overlays.Count) overlay window(s)"
$banner = $overlays | Where-Object { [Overlay]::IsWindowVisible($_) } | Select-Object -First 1
$bannerKept = $false
if ($banner) {
    $at = New-Object Overlay+Rect
    [Overlay]::GetWindowRect($banner, [ref]$at) | Out-Null
    Write-Host "banner: window $($at.Left),$($at.Top) to $($at.Right),$($at.Bottom), style $('{0:X}' -f [Overlay]::Style($banner))"
    # On the banner, near the window's top right, then away from it.
    [Overlay]::SetCursorPos($at.Right - 60, $at.Top + 30) | Out-Null
    Start-Sleep -Milliseconds 500
    $over = [Overlay]::Style($banner)
    [Overlay]::SetCursorPos(10, 10) | Out-Null
    Start-Sleep -Milliseconds 500
    $taken = ($over -band 0x20) -eq 0
    $bannerKept = $taken -and [Overlay]::IsWindowVisible($banner)
    Write-Host "banner: took the pointer: $taken; still there after it: $([Overlay]::IsWindowVisible($banner)), style $('{0:X}' -f [Overlay]::Style($banner))"
}

Write-Host '--- what the app printed to stderr'
Get-Content $stderr -ErrorAction SilentlyContinue | ForEach-Object { Write-Host "  stderr: $_" }
Write-Host '--- the app log since the key checks'
Get-Content $log | Select-Object -Skip $before | ForEach-Object { Write-Host "  log: $_" }

Step 'Where each of the app''s threads is (cdb, without stopping it)'
$cdb = 'C:\Program Files (x86)\Windows Kits\10\Debuggers\x64\cdb.exe'
$running = Get-Process utter-app -ErrorAction SilentlyContinue | Select-Object -First 1
if ((Test-Path $cdb) -and $running) {
    $path = "srv*$(Join-Path $env:RUNNER_TEMP sym)*https://msdl.microsoft.com/download/symbols"
    if ($Symbols) { $path = "$path;$Symbols" }
    & $cdb -pv -p $running.Id -y $path -c '.lines -e; ~*k 30; qd' 2>&1 | ForEach-Object { Write-Host "  cdb: $_" }
} else {
    Write-Host "keys: no stacks (cdb there: $(Test-Path $cdb), app running: $([bool]$running))"
}

# Failed only here, so the log and the stacks above are there to read.
if (-not $holdHeard) { throw 'holding Right Alt was not heard' }
if (-not $bannerKept) { throw 'the banner did not show, or went when the pointer passed over it' }

Step 'Stop'
Utter stop; Must 'utter stop'
$deadline = (Get-Date).AddSeconds(10)
while ((Get-Process tinyasr-helper -ErrorAction SilentlyContinue) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 500 }
if (Get-Process tinyasr-helper -ErrorAction SilentlyContinue) { throw 'the speech model''s helper outlived the app' }

Step 'The log has no panic'
$log = Get-ChildItem (Join-Path $env:LOCALAPPDATA "$Identifier/logs") -Filter utter.log -ErrorAction SilentlyContinue
if (-not $log) { throw 'the app wrote no log' }
$panics = Select-String -Path $log.FullName -Pattern 'panicked' -SimpleMatch
if ($panics) { $panics | ForEach-Object { Write-Host $_.Line }; throw 'the app panicked' }

Step 'Uninstall'
$uninstaller = Join-Path $dir 'uninstall.exe'
# NSIS's uninstaller runs again from a temporary copy, so -Wait returns before it is done.
Start-Process -FilePath $uninstaller -ArgumentList '/S' -Wait
Start-Sleep -Seconds 20
$path = (Get-Item 'HKCU:\Environment').GetValue('Path', '', 'DoNotExpandEnvironmentNames')
if (($path -split ';') -contains $dir) { throw "$dir is still on the user's PATH after uninstalling" }

Write-Host "`nsmoke: all passed"
