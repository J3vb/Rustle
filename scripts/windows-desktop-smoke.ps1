# Exercise the built Windows app with its in-memory mailbox. Run from pwsh after the release build.
#Requires -Version 7.4
param([Parameter(Mandatory)][string] $Exe)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (!$IsWindows) { throw 'This smoke test needs a Windows desktop.' }

# Address only our own window. Global input (SendKeys) can land in another application.
Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;

public static class RustleDesktop {
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")] static extern bool IsIconic(IntPtr window);
    [DllImport("user32.dll")] static extern uint MapVirtualKeyW(uint key, uint mode);
    [DllImport("user32.dll", SetLastError = true)]
    static extern bool PostMessageW(IntPtr window, uint message, IntPtr key, IntPtr data);
    [DllImport("user32.dll", SetLastError = true)]
    static extern bool PostThreadMessageW(uint thread, uint message, IntPtr w, IntPtr l);

    static uint WindowThread(IntPtr window, int pid) {
        uint thread = GetWindowThreadProcessId(window, out uint owner);
        if (thread == 0 || owner != pid || !IsWindowVisible(window) || IsIconic(window))
            throw new InvalidOperationException("The visible Rustle window is gone.");
        return thread;
    }

    public static void Key(IntPtr window, int pid, int key) {
        const uint WM_KEYDOWN = 0x100, WM_KEYUP = 0x101;
        int down = 1 | ((int)MapVirtualKeyW((uint)key, 0) << 16);
        int up = down | unchecked((int)0xc0000000);
        WindowThread(window, pid);
        if (!PostMessageW(window, WM_KEYDOWN, (IntPtr)key, (IntPtr)down) ||
            !PostMessageW(window, WM_KEYUP, (IntPtr)key, (IntPtr)up))
            throw new Win32Exception(Marshal.GetLastWin32Error());
    }

    public static void Quit(IntPtr window, int pid) {
        // WM_CLOSE can hide Rustle in the tray. End GPUI's message loop so its
        // normal quit callbacks and Rustle's shutdown code run on the UI thread.
        const uint WM_QUIT = 0x12;
        uint thread = WindowThread(window, pid);
        if (!PostThreadMessageW(thread, WM_QUIT, IntPtr.Zero, IntPtr.Zero))
            throw new Win32Exception(Marshal.GetLastWin32Error());
    }
}
'@

function Read-DemoLog([string] $Directory) {
    $files = Get-ChildItem -LiteralPath $Directory -Filter 'rustle*.jsonl' -File | Sort-Object Name
    return ($files | ForEach-Object { Get-Content -LiteralPath $_.FullName -Raw }) -join [Environment]::NewLine
}

function Wait-Demo([Diagnostics.Process] $App, [string] $Step, [scriptblock] $Check) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        $App.Refresh()
        if ($App.HasExited) { throw "Rustle exited ($($App.ExitCode)) while waiting for $Step." }
        $result = & $Check
        if ($result) { return $result }
        Start-Sleep -Milliseconds 100
    } while ($timer.Elapsed.TotalSeconds -lt 20)
    throw "Timed out waiting for $Step. Last window title was '$($App.MainWindowTitle)'."
}

$start = [Diagnostics.ProcessStartInfo]::new((Resolve-Path -LiteralPath $Exe).Path)
$start.UseShellExecute = $false
$start.ArgumentList.Add('--demo')
$start.Environment['RUSTLE_NO_UPDATE'] = '1'
$start.Environment['RUSTLE_NO_WEBVIEW'] = '1' # The separate WebView2 test covers HTML.
$start.Environment['RUSTLE_LOG'] = 'info'

$root = [IO.Directory]::CreateTempSubdirectory('rustle-desktop-').FullName
try {
    $start.WorkingDirectory = $root
    $start.Environment['RUSTLE_HOME'] = $root
    $logs = Join-Path $root 'logs'
    foreach ($pass in 1, 2) {
        Write-Host "Starting Rustle --demo (pass $pass of 2)"
        $app = [Diagnostics.Process]::Start($start)
        try {
            # MailView sets the native title on render after the demo inbox has synced.
            $count = Wait-Demo $app 'a visible inbox with unread mail' {
                if ($app.MainWindowTitle -cmatch '^\(([1-9][0-9]*)\) Rustle$') { [int]$Matches[1] }
            }
            $window = $app.MainWindowHandle
            if ($pass -eq 1) {
                $initial = $count
            } elseif ($count -ne $initial) {
                throw "Expected $initial unread messages after relaunch, got $count."
            }

            [RustleDesktop]::Key($window, $app.Id, 0x74) # F5
            $null = Wait-Demo $app 'manual sync to finish' {
                (Read-DemoLog $logs) -match '(?s)"manual sync requested".*?"sync finished"'
            }
            Write-Host 'The inbox appeared and F5 completed a sync.'

            # N opens the next unread message. Rustle marks it read only after the body
            # has been visible for its reading delay. Leave it read on the first run.
            [RustleDesktop]::Key($window, $app.Id, 0x4e)
            $null = Wait-Demo $app 'the opened message to count as read' {
                $app.MainWindowTitle -ceq "($($count - 1)) Rustle"
            }
            if ($pass -eq 2) {
                [RustleDesktop]::Key($window, $app.Id, 0x55) # U marks it unread again.
                $null = Wait-Demo $app 'the unread count to recover' {
                    $app.MainWindowTitle -ceq "($count) Rustle"
                }
            }

            [RustleDesktop]::Quit($window, $app.Id)
            if (!$app.WaitForExit(15000)) { throw 'Rustle did not shut down in 15 seconds.' }
            if ($app.ExitCode -ne 0) { throw "Rustle exited with code $($app.ExitCode)." }
            $log = Read-DemoLog $logs
            if ($log -notmatch '"demo"\s*:\s*true' -or $log -notmatch '"Rustle stopped"' -or $log -match 'panic:') {
                throw 'Missing clean demo startup/shutdown or a panic in the Rustle log.'
            }
            foreach ($line in ($log -split '\r?\n' -match '"sync finished"')) {
                if (($line | ConvertFrom-Json).fields.errors -ne 0) { throw 'Demo folder sync reported errors.' }
            }
            if (Test-Path -LiteralPath (Join-Path $root 'rustle.db')) { throw 'Demo wrote a database.' }
            Write-Host "Pass $pass verified the unread count and clean exit."
        } catch {
            if (Test-Path -LiteralPath $logs) {
                # Only this process's temporary demo logs. Show the final event names for diagnosis.
                $tail = (Read-DemoLog $logs) -split '\r?\n' | Where-Object { $_ } | Select-Object -Last 12
                foreach ($line in $tail) {
                    if ($line -match '"message"\s*:\s*"([^"]+)"') { Write-Host "Demo event - $($Matches[1])" }
                }
            }
            throw
        } finally {
            # Only on failure. Never look up or stop a process by name.
            if (!$app.HasExited) {
                $app.Kill()
                if (!$app.WaitForExit(5000)) { throw 'Could not stop the failed demo.' }
            }
            $app.Dispose()
        }
        # Keep the same home but never accept a log line from the previous process.
        if ($pass -eq 1) { Rename-Item -LiteralPath $logs -NewName 'first-run-logs' }
    }
} finally {
    Remove-Item -LiteralPath $root -Recurse -Force
}
