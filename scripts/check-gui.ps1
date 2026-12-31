# Launches the real EXE and checks it from outside, the way Windows and a screen
# reader see it. Exits non-zero if anything fails.
#
# Needs release builds of traceview.exe and its launcher, tracevieww.exe
# (cargo build --release -p traceview -p tracevieww), and a 5 GiB log (see
# check-perf.ps1). A probe window opens and closes several times while it runs.

$root = Split-Path $PSScriptRoot -Parent
$built = Join-Path $root 'target\release\traceview.exe'
$log = Join-Path $root 'test-data\perf\sccm-5gb.log'
$workDir = Join-Path $root 'spike-output\gui-check'
Remove-Item $workDir -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $workDir | Out-Null
# A portable copy, with settings of its own beside it, so the checks never
# change the real settings in %APPDATA%, such as the recent logs. Each launch
# gets a window of its own, so none is handed to a TraceView already open.
$exe = Join-Path $workDir 'traceview.exe'
Copy-Item $built $exe
$settings = Join-Path $workDir 'traceview.toml'
"open_in_tabs = false`r`n" | Set-Content $settings -Encoding ascii -NoNewline

Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class Input {
    [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr window, uint message, IntPtr wparam, IntPtr lparam);
    [DllImport("user32.dll")] public static extern IntPtr GetClassLongPtrW(IntPtr window, int index);
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
    [DllImport("user32.dll")] public static extern bool ScreenToClient(IntPtr window, ref POINT point);
    /// A mouse message's position, from screen pixels to the window's client area.
    public static IntPtr ClientPoint(IntPtr window, double x, double y) {
        var point = new POINT { X = (int)x, Y = (int)y };
        ScreenToClient(window, ref point);
        return (IntPtr)((point.Y << 16) | (point.X & 0xFFFF));
    }
}
'@
$WM_KEYDOWN = 0x0100
$VK_DOWN = 0x28
$VK_NEXT = 0x22
$VK_END = 0x23
$VK_HOME = 0x24

$script:failures = 0
function Check($name, $passed, $detail = '') {
    if ($passed) {
        "PASS  $name  $detail"
    } else {
        "FAIL  $name  $detail"
        $script:failures++
    }
}

function Wait-Until($seconds, [scriptblock]$condition) {
    $deadline = (Get-Date).AddSeconds($seconds)
    while ((Get-Date) -lt $deadline) {
        $value = & $condition
        if ($value) { return $value }
        Start-Sleep -Milliseconds 50
    }
    return $null
}

function Get-MainWindow($process) {
    Wait-Until 15 {
        $process.Refresh()
        if ($process.MainWindowHandle -ne [IntPtr]::Zero) { $process.MainWindowHandle }
    }
}

function Get-Element($handle) {
    [System.Windows.Automation.AutomationElement]::FromHandle($handle)
}

function Find-All($element, $type) {
    $condition = New-Object System.Windows.Automation.PropertyCondition(
        [System.Windows.Automation.AutomationElement]::ControlTypeProperty, $type)
    $element.FindAll([System.Windows.Automation.TreeScope]::Descendants, $condition)
}

function Get-Rows($handle) {
    Find-All (Get-Element $handle) ([System.Windows.Automation.ControlType]::ListItem)
}

function Get-FocusedName {
    try { [System.Windows.Automation.AutomationElement]::FocusedElement.Current.Name } catch { '' }
}

function Stop-App($process) {
    if (-not $process.HasExited) { $process.CloseMainWindow() | Out-Null }
    if (-not $process.WaitForExit(5000)) {
        $process.Kill()
        return $false
    }
    return $true
}

'--- launching without a console'
$process = Start-Process $exe -ArgumentList "`"$log`"" -PassThru
$window = Get-MainWindow $process
Check 'a window opens' ($null -ne $window)
$conhost = Get-CimInstance Win32_Process -Filter "ParentProcessId=$($process.Id) AND Name='conhost.exe'"
$build = [Environment]::OSVersion.Version.Build
Check "no console window on build $build" ($build -lt 26100 -or -not $conhost)

'--- what a screen reader sees'
$rows = Wait-Until 20 {
    $found = Get-Rows $window
    if ($found.Count -gt 0 -and $found[0].Current.Name -notmatch 'loading') { $found }
}
Check 'rows are exposed' ($rows.Count -gt 10) "$($rows.Count) rows"
if ($rows) {
    $first = $rows[0].Current.Name
    Check 'rows read as sentences' ($first -match '^Row \d+, \w+, \d{4}-\d{2}-\d{2}') $first
    Check 'only visible rows exist' ($rows.Count -lt 200)
    $names = $rows | ForEach-Object { $_.Current.Name }
    Check 'a log opens at its newest rows' ($names -match '^Row 26904325,') $names[-1]
}
$element = Get-Element $window
Check 'the window has a name' ($element.Current.Name -match 'sccm-5gb\.log') $element.Current.Name
$named = { param($type) Find-All $element $type | ForEach-Object { $_.Current.Name } }
Check 'the menus are exposed' ((& $named ([System.Windows.Automation.ControlType]::MenuItem)) -contains 'Tools')
Check 'the tab is exposed' ((& $named ([System.Windows.Automation.ControlType]::TabItem)) -contains 'sccm-5gb.log')
$boxes = & $named ([System.Windows.Automation.ControlType]::Edit)
Check 'the filter and find boxes are exposed' (($boxes -contains 'Filter') -and ($boxes -contains 'Find')) ($boxes -join ', ')
$chips = Wait-Until 10 { & $named ([System.Windows.Automation.ControlType]::Button) | Where-Object { $_ -match '^All, 26904325$' } }
Check 'the severity chips count the whole log' ($null -ne $chips) "$chips"
$buttons = & $named ([System.Windows.Automation.ControlType]::Button)
Check 'the find and pause buttons are exposed' (($buttons -contains 'Previous match') -and ($buttons -contains 'Next match') -and ($buttons -contains 'Pause live updates')) ($buttons -join ', ')

'--- keyboard input reaches the view'
[Input]::PostMessageW($window, $WM_KEYDOWN, [IntPtr]$VK_HOME, [IntPtr]0) | Out-Null
$top = Wait-Until 5 { (Get-Rows $window) | ForEach-Object { $_.Current.Name } | Where-Object { $_ -match '^Row 1,' -and $_ -notmatch 'loading' } }
Check 'Home reaches the first row' ($null -ne $top) "$top"
[Input]::PostMessageW($window, $WM_KEYDOWN, [IntPtr]$VK_DOWN, [IntPtr]0) | Out-Null
$selected = Wait-Until 5 {
    foreach ($row in (Get-Rows $window)) {
        $pattern = $null
        if ($row.TryGetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern, [ref]$pattern) -and
            $pattern.Current.IsSelected) { $row.Current.Name }
    }
}
Check 'Down selects a row' ($selected -match '^Row 2,') "$selected"

[Input]::PostMessageW($window, $WM_KEYDOWN, [IntPtr]$VK_END, [IntPtr]0) | Out-Null
$last = Wait-Until 5 {
    $names = (Get-Rows $window) | ForEach-Object { $_.Current.Name }
    $names | Where-Object { $_ -match '^Row 26904325,' -and $_ -notmatch 'loading' }
}
Check 'End reaches the last of 26.9M rows' ($null -ne $last) "$last"

$before = (Get-Rows $window)[0].Current.Name
foreach ($i in 1..50) {
    [Input]::PostMessageW($window, $WM_KEYDOWN, [IntPtr]$VK_NEXT, [IntPtr]0) | Out-Null
}
Start-Sleep -Milliseconds 200
Check 'the window keeps responding during input' $process.Responding

'--- double-clicking in the find box'
$GCL_STYLE = -26
$CS_DBLCLKS = 0x8
$style = [Input]::GetClassLongPtrW($window, $GCL_STYLE).ToInt64()
Check 'the window asks Windows for double-clicks' (($style -band $CS_DBLCLKS) -ne 0) ('style 0x{0:X}' -f $style)
$WM_LBUTTONDOWN = 0x0201
$WM_LBUTTONUP = 0x0202
$WM_LBUTTONDBLCLK = 0x0203
$WM_CHAR = 0x0102
$find = Find-All (Get-Element $window) ([System.Windows.Automation.ControlType]::Edit) |
    Where-Object { $_.Current.Name -eq 'Find' } | Select-Object -First 1
$box = $find.Current.BoundingRectangle
# Over the first word, a few pixels into the box.
$point = [Input]::ClientPoint($window, $box.Left + 10, $box.Top + $box.Height / 2)
[Input]::PostMessageW($window, $WM_LBUTTONDOWN, [IntPtr]1, $point) | Out-Null
[Input]::PostMessageW($window, $WM_LBUTTONUP, [IntPtr]0, $point) | Out-Null
foreach ($character in 'upload here'.ToCharArray()) {
    [Input]::PostMessageW($window, $WM_CHAR, [IntPtr][int]$character, [IntPtr]0) | Out-Null
}
# Windows sends a double-click's second press as WM_LBUTTONDBLCLK.
[Input]::PostMessageW($window, $WM_LBUTTONDOWN, [IntPtr]1, $point) | Out-Null
[Input]::PostMessageW($window, $WM_LBUTTONUP, [IntPtr]0, $point) | Out-Null
[Input]::PostMessageW($window, $WM_LBUTTONDBLCLK, [IntPtr]1, $point) | Out-Null
[Input]::PostMessageW($window, $WM_LBUTTONUP, [IntPtr]0, $point) | Out-Null
[Input]::PostMessageW($window, $WM_CHAR, [IntPtr][int][char]'X', [IntPtr]0) | Out-Null
$value = Wait-Until 5 {
    $text = $find.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).Current.Value
    if ($text -eq 'X here') { $text }
}
Check 'double-clicking a word selects it, so typing replaces it' ($null -ne $value) "$($find.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).Current.Value)"

'--- idle cost'
Start-Sleep -Seconds 1
$cpuBefore = $process.TotalProcessorTime.TotalMilliseconds
Start-Sleep -Seconds 5
$process.Refresh()
$cpuUsed = $process.TotalProcessorTime.TotalMilliseconds - $cpuBefore
Check 'idle CPU is near zero' ($cpuUsed -lt 50) ("{0:N0} ms used in 5 s" -f $cpuUsed)
$threads = $process.Threads.Count
"      $threads threads, $([math]::Round($process.PrivateMemorySize64 / 1MB)) MB private"

'--- closing'
Check 'closes cleanly' (Stop-App $process)
Check 'exit code is zero' ($process.ExitCode -eq 0) "exit $($process.ExitCode)"

'--- live tail'
$tail = Join-Path $workDir 'live.log'
(1..5 | ForEach-Object { "2026-01-01 10:00:0$_ host app[1]: INFO: line $_" }) | Set-Content $tail
$process = Start-Process $exe -ArgumentList "`"$tail`"" -PassThru
$window = Get-MainWindow $process
$ready = Wait-Until 10 { (Get-Rows $window) | ForEach-Object { $_.Current.Name } | Where-Object { $_ -match '^Row 5,' -and $_ -notmatch 'loading' } }
Check 'a small log shows all its rows' ($null -ne $ready) "$ready"
$watch = [Diagnostics.Stopwatch]::StartNew()
Add-Content $tail '2026-01-01 10:00:09 host app[1]: ERROR: appended while open'
$appended = Wait-Until 5 { (Get-Rows $window) | ForEach-Object { $_.Current.Name } | Where-Object { $_ -match '^Row 6, Error, .*appended while open' } }
$watch.Stop()
Check 'a row written to the file appears' ($null -ne $appended) ("{0:N0} ms: $appended" -f $watch.ElapsedMilliseconds)
Start-Sleep -Seconds 1
$cpuBefore = $process.TotalProcessorTime.TotalMilliseconds
Start-Sleep -Seconds 5
$process.Refresh()
$cpuUsed = $process.TotalProcessorTime.TotalMilliseconds - $cpuBefore
Check 'watching a log costs almost nothing' ($cpuUsed -lt 50) ("{0:N0} ms used in 5 s" -f $cpuUsed)
Stop-App $process | Out-Null

'--- live reload'
$process = Start-Process $exe -ArgumentList "`"$tail`"" -PassThru
$window = Get-MainWindow $process
$element = Get-Element $window
$named = { param($type) Find-All $element $type | ForEach-Object { $_.Current.Name } }
$ready = Wait-Until 10 { & $named ([System.Windows.Automation.ControlType]::Button) | Where-Object { $_ -match '^All, ' } }
Check 'the chips show before the edit' ($null -ne $ready) "$ready"
$watch = [Diagnostics.Stopwatch]::StartNew()
"theme = `"Dark`"`r`nchips = false`r`nopen_in_tabs = false`r`n" | Set-Content (Join-Path $workDir 'traceview.toml') -Encoding ascii -NoNewline
$all = [System.Windows.Automation.Condition]::TrueCondition
$reloaded = Wait-Until 5 {
    $element.FindAll([System.Windows.Automation.TreeScope]::Descendants, $all) |
        ForEach-Object { $_.Current.Name } | Where-Object { $_ -match 'Settings reloaded' }
}
$watch.Stop()
Check 'a settings file edited by hand is loaded' ($null -ne $reloaded) ("{0:N0} ms" -f $watch.ElapsedMilliseconds)
$gone = Wait-Until 5 { -not (& $named ([System.Windows.Automation.ControlType]::Button) | Where-Object { $_ -match '^All, ' }) }
Check 'and takes effect' $gone 'the chips it turned off are gone'
Stop-App $process | Out-Null

'--- opening logs as tabs'
if (@(Get-Process traceview -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowHandle -ne [IntPtr]::Zero }).Count -gt 0) {
    '      skipped, as another TraceView window is open and would take the logs'
} else {
    'open_in_tabs = true' | Set-Content $settings -Encoding ascii
    $second = Join-Path $workDir 'second.log'
    Copy-Item $tail $second
    # Started together, as Explorer does for several logs, they share a window.
    $started = @($tail, $second | ForEach-Object { Start-Process $exe -ArgumentList "`"$_`"" -PassThru })
    $one = Wait-Until 10 { @($started | Where-Object { -not $_.HasExited }).Count -eq 1 }
    Check 'logs opened together share one window' ($null -ne $one -and $one)
    $process = $started | Where-Object { -not $_.HasExited } | Select-Object -First 1
    if ($process) {
        $element = Get-Element (Get-MainWindow $process)
        $tabs = Wait-Until 10 {
            $names = Find-All $element ([System.Windows.Automation.ControlType]::TabItem) | ForEach-Object { $_.Current.Name }
            if (($names -match 'live\.log') -and ($names -match 'second\.log')) { $names -join ', ' }
        }
        Check 'each log has a tab' ($null -ne $tabs) "$tabs"
        Stop-App $process | Out-Null
    }
    'open_in_tabs = false' | Set-Content $settings -Encoding ascii
}

'--- starting from a shell'
$marker = Join-Path $workDir 'shell-returned.txt'
$batch = Join-Path $workDir 'launch.cmd'
"@echo off`r`n`"$exe`" `"$log`"`r`necho %ERRORLEVEL%> `"$marker`"`r`n" | Set-Content $batch -NoNewline
$before = @(Get-Process traceview -ErrorAction SilentlyContinue | ForEach-Object Id)
$watch = [Diagnostics.Stopwatch]::StartNew()
$shell = Start-Process cmd.exe -ArgumentList '/c', "`"$batch`"" -WindowStyle Hidden -PassThru
$returned = Wait-Until 10 { Test-Path $marker }
$watch.Stop()
Check 'the shell does not wait for the window' $returned ("returned in {0:N0} ms" -f $watch.ElapsedMilliseconds)
$opened = Wait-Until 10 {
    Get-Process traceview -ErrorAction SilentlyContinue |
        Where-Object { $before -notcontains $_.Id -and $_.MainWindowHandle -ne [IntPtr]::Zero }
}
Check 'the window still opens' ($null -ne $opened)
if ($opened) { Stop-App ($opened | Select-Object -First 1) | Out-Null }

'--- through the launcher'
# tracevieww.exe is what the Start menu and Explorer open: it starts the
# traceview.exe beside it with no console, on any version of Windows.
$builtLauncher = Join-Path $root 'target\release\tracevieww.exe'
if (-not (Test-Path $builtLauncher)) {
    Check 'the launcher is built' $false 'run: cargo build --release -p tracevieww'
} else {
    Copy-Item $builtLauncher $workDir
    $spaced = Join-Path $workDir 'through the launcher.log'
    Copy-Item $tail $spaced
    $before = @(Get-Process traceview -ErrorAction SilentlyContinue | ForEach-Object Id)
    $launcher = Start-Process (Join-Path $workDir 'tracevieww.exe') -ArgumentList "`"$spaced`"" -PassThru
    Check 'the launcher ends at once' ($launcher.WaitForExit(5000))
    $opened = Wait-Until 10 {
        Get-Process traceview -ErrorAction SilentlyContinue |
            Where-Object { $before -notcontains $_.Id -and $_.MainWindowHandle -ne [IntPtr]::Zero } |
            Select-Object -First 1
    }
    Check 'it opens the viewer beside it' ($null -ne $opened -and $opened.Path -eq $exe)
    if ($opened) {
        $conhost = Get-CimInstance Win32_Process -Filter "ParentProcessId=$($opened.Id) AND Name='conhost.exe'"
        Check 'with no console host' (-not $conhost)
        $element = Get-Element $opened.MainWindowHandle
        $tab = Wait-Until 10 {
            Find-All $element ([System.Windows.Automation.ControlType]::TabItem) |
                ForEach-Object { $_.Current.Name } | Where-Object { $_ -match 'through the launcher\.log' }
        }
        Check 'and passes on the log it was given' ($null -ne $tab) "$tab"
        Stop-App $opened | Out-Null
    }
}

'--- command line, through a pipe and with no console'
$info = New-Object Diagnostics.ProcessStartInfo $exe
$info.Arguments = "summarize `"$log`" --top 1"
$info.RedirectStandardOutput = $true
$info.UseShellExecute = $false
$info.CreateNoWindow = $true
$cli = [Diagnostics.Process]::Start($info)
$output = $cli.StandardOutput.ReadToEnd()
$cli.WaitForExit()
Check 'CLI output reaches a pipe' ($cli.ExitCode -eq 0 -and $output -match '"total_rows":26904325')
Check 'CLI opens no window' ($cli.MainWindowHandle -eq [IntPtr]::Zero)

$help = & $exe --help 2>&1 | Out-String
Check 'help still prints' ($help -match 'traceview query')
& $exe nonexistent-file.log *> $null
Check 'a mistyped file is a usage error, not a window' ($LASTEXITCODE -eq 2) "exit $LASTEXITCODE"

'--- problem files'
$binary = Join-Path $workDir 'binary.log'
[IO.File]::WriteAllBytes($binary, [byte[]](0..255 + 0..255 + 0..255))
$process = Start-Process $exe -ArgumentList "`"$binary`"" -PassThru
$window = Get-MainWindow $process
Start-Sleep -Milliseconds 500
Check 'a binary file opens without crashing' ((-not $process.HasExited) -and $process.Responding)
Stop-App $process | Out-Null

$empty = Join-Path $workDir 'empty.log'
[IO.File]::WriteAllBytes($empty, [byte[]]@())
$process = Start-Process $exe -ArgumentList "`"$empty`"" -PassThru
$window = Get-MainWindow $process
Start-Sleep -Milliseconds 300
Check 'an empty file opens without crashing' ((-not $process.HasExited) -and $process.Responding)
Stop-App $process | Out-Null

$process = Start-Process $exe -PassThru
$window = Get-MainWindow $process
Start-Sleep -Milliseconds 200
Check 'starting with no file opens the welcome screen' ((-not $process.HasExited) -and $process.Responding)
Stop-App $process | Out-Null

''
if ($script:failures -gt 0) {
    "FAILED: $($script:failures) checks failed."
    exit 1
}
'All checks passed.'
exit 0
