# Checks an installed Genmubot in an interactive Windows PowerShell session; windows-selftest.ps1
# runs it as Genmubot-selftest-open.ps1 right after installing.
param(
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'Programs\Genmubot Rune'),
    [switch]$CheckScenes
)
$ErrorActionPreference = 'Stop'

$client = Join-Path $InstallDir 'GenmubotRune.exe'
$backend = Join-Path $InstallDir 'bin\genmubot.exe'
$profilePath = Join-Path $env:USERPROFILE '.genmubot-rune'
$port = 4438
if ((Test-Path -LiteralPath $profilePath) -or
    (Get-NetTCPConnection -LocalPort $port -State Listen -ErrorAction SilentlyContinue)) {
    throw 'Use a Windows test user with a fresh Rune profile and port 4438 available.'
}

$manifest = Get-Content -LiteralPath (Join-Path $InstallDir 'build.json') -Raw | ConvertFrom-Json
foreach ($entry in $manifest.files.PSObject.Properties) {
    $path = Join-Path $InstallDir $entry.Name
    if ((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ine $entry.Value.sha256) {
        throw "Package hash mismatch for $($entry.Name)."
    }
}

$shell = New-Object -ComObject Shell.Application
$links = New-Object -ComObject WScript.Shell
foreach ($location in @('Programs', 'DesktopDirectory')) {
    $folder = $shell.NameSpace([Environment]::GetFolderPath($location))
    $shortcut = $folder.ParseName('Genmubot.lnk')
    # The installer window lets the user untick the desktop shortcut.
    if (!$shortcut -and $location -eq 'DesktopDirectory') { continue }
    if (!$shortcut -or $shortcut.ExtendedProperty('System.AppUserModel.ID') -cne 'com.genmuon.genmubot') {
        throw "The installed Genmubot shortcut in $location is missing or has the wrong app identity."
    }
    $link = $links.CreateShortcut($shortcut.Path)
    if ($link.TargetPath -ine $client -or $link.Arguments -or $link.IconLocation -notmatch ',\s*0$' -or
        $link.IconLocation.Substring(0, $link.IconLocation.LastIndexOf(',')).Trim() -ine $client) {
        throw "The Genmubot shortcut in $location has the wrong executable, arguments, or icon."
    }
    if ($location -eq 'Programs') { $startLink = $link }
}

$evidence = Join-Path ([IO.Path]::GetTempPath()) ("genmubot-rune-smoke-" + [Guid]::NewGuid())
New-Item -Path $evidence -ItemType Directory | Out-Null
$syntheticChatText = $null
$nativeFramesTrace = $null
if ($CheckScenes) {
    $inputScript = Join-Path $evidence 'input.json'
    $tree = Join-Path $evidence 'chat.json'
    $image = Join-Path $evidence 'chat.png'
    $trace = Join-Path $evidence 'native.jsonl'
    @'
[
  {"t": 0.1, "type": "tap", "key": "composer-input/scroll/input"},
  {"t": 0.3, "type": "type", "text": "rune-smoke-123"}
]
'@ | Set-Content -LiteralPath $inputScript -Encoding ASCII
    $headlessArgs = "--scene chat --size 1180x800 --scale 1 --at 1 --script `"$inputScript`" --snap `"$image`" --tree `"$tree`""
    $headless = Start-Process -FilePath $client -ArgumentList $headlessArgs -Wait -PassThru -RedirectStandardError (Join-Path $evidence 'headless.log')
    if ($headless.ExitCode -ne 0 -or !(Test-Path -LiteralPath $image) -or (Get-Item -LiteralPath $image).Length -eq 0) {
        throw 'Rune synthetic chat render failed.'
    }
    $render = Get-Content -LiteralPath $tree -Raw -Encoding UTF8 | ConvertFrom-Json
    $editor = $render.elements | Where-Object { $_.path -like '*/composer-input/scroll/input' }
    if ($editor.text -cne 'rune-smoke-123') { throw 'Synthetic text did not reach the Rune composer.' }
    $syntheticChatText = $editor.text

    # A second run submits frames through the real Windows window rather than an offscreen surface.
    $nativeArgs = "--scene animated-chat --native --frames 8 --trace `"$trace`""
    $native = Start-Process -FilePath $client -ArgumentList $nativeArgs -Wait -PassThru -RedirectStandardError (Join-Path $evidence 'native.log')
    if ($native.ExitCode -ne 0 -or !(Test-Path -LiteralPath $trace) -or (Get-Item -LiteralPath $trace).Length -eq 0) {
        throw 'Rune native window trace failed.'
    }
    $nativeFramesTrace = $trace
}

# Check the GUI subsystem's startup diagnostics without touching the real profile.
$invalid = New-Object System.Diagnostics.ProcessStartInfo
$invalid.FileName = $client
$invalid.Arguments = '--rune-port 0'
$invalid.UseShellExecute = $false
$invalid.CreateNoWindow = $true
$invalid.EnvironmentVariables['LOCALAPPDATA'] = Join-Path $evidence 'isolated-localappdata'
$startupLog = Join-Path $invalid.EnvironmentVariables['LOCALAPPDATA'] 'Genmubot Rune\startup.log'
$invalidProcess = [System.Diagnostics.Process]::Start($invalid)
if (!$invalidProcess.WaitForExit(10000) -or $invalidProcess.ExitCode -ne 1 -or
    !(Test-Path -LiteralPath $startupLog) -or (Get-Content -LiteralPath $startupLog -Raw) -notmatch '4317') {
    throw 'Invalid GUI startup arguments did not produce a startup error log.'
}

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

public static class RunePreviewWindow
{
    [DllImport("user32.dll")]
    private static extern bool IsWindowVisible(IntPtr window);

    [DllImport("user32.dll")]
    private static extern bool IsIconic(IntPtr window);

    [DllImport("dwmapi.dll")]
    private static extern int DwmGetWindowAttribute(IntPtr window, uint attribute, out int value, uint size);

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr SendMessageTimeout(IntPtr window, uint message, UIntPtr wParam,
        IntPtr lParam, uint flags, uint timeout, out UIntPtr result);

    public static bool IsVisibleAndResponsive(IntPtr window)
    {
        const uint DWMWA_CLOAKED = 14;
        const uint WM_NULL = 0;
        const uint SMTO_ABORTIFHUNG = 2;
        const uint SMTO_ERRORONEXIT = 0x20;
        int cloaked;
        UIntPtr ignored;
        return IsWindowVisible(window) && !IsIconic(window) &&
            DwmGetWindowAttribute(window, DWMWA_CLOAKED, out cloaked, sizeof(int)) == 0 &&
            cloaked == 0 &&
            SendMessageTimeout(window, WM_NULL, UIntPtr.Zero, IntPtr.Zero,
                SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT, 500, out ignored) != IntPtr.Zero;
    }
}
'@

function Get-PreviewProcess {
    Get-Process -Name GenmubotRune -ErrorAction SilentlyContinue | Where-Object { $_.Path -ieq $client }
}

function Get-ResponsivePreviewWindow([System.Diagnostics.Process]$process) {
    if ($null -ne $process) {
        $process.Refresh()
        if ($process.HasExited) {
            throw "The preview application exited during startup (code $($process.ExitCode))."
        }
        $handle = $process.MainWindowHandle
        if ($handle -ne [IntPtr]::Zero -and [RunePreviewWindow]::IsVisibleAndResponsive($handle)) {
            return $handle
        }
    }
    return [IntPtr]::Zero
}

# Use the executable and working directory read from the installed Start menu shortcut.
# A stale developer override must not replace the packaged backend.
# The local workbench remains reachable. Currency/price fetches are outside this smoke.
if (Get-PreviewProcess) {
    throw 'Close the packaged preview application before starting the smoke.'
}
$launch = New-Object System.Diagnostics.ProcessStartInfo
$launch.FileName = $startLink.TargetPath
$launch.Arguments = $startLink.Arguments
$launch.WorkingDirectory = $startLink.WorkingDirectory
$launch.UseShellExecute = $false
$launch.EnvironmentVariables.Remove('GENMUBOT_RUNE_HOME')
$launch.EnvironmentVariables.Remove('GENMUBOT_PORT')
$launch.EnvironmentVariables['PATH'] = "$env:SystemRoot\System32;$env:SystemRoot"
$launch.EnvironmentVariables['GENMUBOT_SERVER'] = Join-Path $evidence 'missing-server.exe'
$launch.EnvironmentVariables['HTTPS_PROXY'] = 'http://127.0.0.1:1'
$launch.EnvironmentVariables['HTTP_PROXY'] = 'http://127.0.0.1:1'
$launch.EnvironmentVariables['ALL_PROXY'] = 'http://127.0.0.1:1'
$launch.EnvironmentVariables['NO_PROXY'] = '127.0.0.1,localhost'
$clientProcess = [System.Diagnostics.Process]::Start($launch)
$deadline = [DateTime]::UtcNow.AddSeconds(45)
do {
    $windowHandle = Get-ResponsivePreviewWindow $clientProcess
    $listener = Get-NetTCPConnection -LocalAddress '127.0.0.1' -LocalPort $port -State Listen -ErrorAction SilentlyContinue
    if ($listener -and $windowHandle -ne [IntPtr]::Zero) { break }
    Start-Sleep -Milliseconds 300
} until ([DateTime]::UtcNow -ge $deadline)
if ($windowHandle -eq [IntPtr]::Zero) {
    throw 'The preview application did not open a visible, responsive main window.'
}
if (!$listener -or (Get-Process -Id $listener.OwningProcess).Path -ine $backend) {
    throw 'The bundled server did not own the preview loopback listener.'
}
$backendBuild = (& $backend --build-info | Out-String) | ConvertFrom-Json
if ($LASTEXITCODE -ne 0 -or $backendBuild.version -cne $manifest.version -or
    $backendBuild.revision -cne $manifest.git_head) {
    throw 'The active bundled backend build does not match the installed package.'
}
$genmu = Invoke-RestMethod -Uri "http://127.0.0.1:$port/api/genmu" -TimeoutSec 5
if ($null -ne $genmu.account -or !(Test-Path -LiteralPath (Join-Path $profilePath '.genmubot\data\genmubot.sqlite3'))) {
    throw 'The bundled server did not initialize an isolated signed-out desktop profile.'
}
try {
    Invoke-RestMethod -Uri "http://127.0.0.1:$port/api/desktop-setup/session" -TimeoutSec 5 | Out-Null
    throw 'The desktop session answered a caller without the launch token.'
} catch {
    if (!$_.Exception.Response -or [int]$_.Exception.Response.StatusCode -ne 403) { throw }
}
try {
    Invoke-RestMethod -Uri "http://127.0.0.1:$port/api/bots" -TimeoutSec 5 | Out-Null
    throw 'A signed-out profile unexpectedly exposed the Bot list.'
} catch {
    if (!$_.Exception.Response -or [int]$_.Exception.Response.StatusCode -ne 401) { throw }
}
$report = @{
    windows_version = (Get-CimInstance Win32_OperatingSystem).Version
    git_head = $manifest.git_head
    client_sha256 = (Get-FileHash -LiteralPath $client -Algorithm SHA256).Hash
    scenes_checked = [bool]$CheckScenes
    synthetic_chat_text = $syntheticChatText
    native_frames_trace = $nativeFramesTrace
    server_profile = $profilePath
    server_port = $port
    shortcut_app_id = 'com.genmuon.genmubot'
    desktop_shortcut_verified = $true
    bundled_backend_used_with_stale_override = $true
    bundled_backend_version = $backendBuild.version
    signed_out_workbench_is_gated = $true
    normal_client_pid = $clientProcess.Id
    normal_window_handle = $windowHandle.ToInt64()
    startup_error_log = $startupLog
    manual_login_input_tray_and_webview = 'pending'
} | ConvertTo-Json
# Leave time for a startup crash after the first frame and readiness response.
$stableUntil = [DateTime]::UtcNow.AddSeconds(2)
do {
    if ((Get-ResponsivePreviewWindow $clientProcess) -ne $windowHandle) {
        throw 'The preview main window did not stay visible and responsive after startup.'
    }
    Start-Sleep -Milliseconds 200
} until ([DateTime]::UtcNow -ge $stableUntil)
if ((Get-ResponsivePreviewWindow $clientProcess) -ne $windowHandle) {
    throw 'The preview main window did not stay visible and responsive after startup.'
}
$report | Set-Content -LiteralPath (Join-Path $evidence 'smoke.json') -Encoding UTF8
Write-Host "Smoke evidence: $evidence"
Write-Host 'The preview remains open for the manual input, tray and WebView2 checks.'
