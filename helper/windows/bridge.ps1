# A bot's hands on this PC. The Genmubot backend beside it starts this with runtime.ps1 and
# talks to it one JSON line at a time on stdin and stdout. Every rule (the bot's switch, the
# owner's grant, blocked apps) was checked on the primary before a line arrives here.
# Keep this file ASCII: Windows PowerShell reads BOM-less scripts in the system code page.
param(
    [Parameter(Mandatory = $true)]
    [string]$Runtime
)

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"
$WarningPreference = "SilentlyContinue"
$Utf8 = New-Object System.Text.UTF8Encoding $false
[Console]::OutputEncoding = $Utf8
$BridgeIn = New-Object System.IO.StreamReader([Console]::OpenStandardInput(), $Utf8)
$BridgeOut = New-Object System.IO.StreamWriter([Console]::OpenStandardOutput(), $Utf8)
$BridgeOut.AutoFlush = $true

. $Runtime

# Windows has no background input like the Mac's, so real pointer and keys are on here. Each one
# is checked against the window the bot last saw before it is sent.
foreach ($flag in @(
        "OPEN_COMPUTER_USE_ALLOW_GLOBAL_POINTER_FALLBACKS",
        "OPEN_COMPUTER_USE_WINDOWS_ALLOW_FOCUS_ACTIONS",
        "OPEN_COMPUTER_USE_WINDOWS_ALLOW_UIA_TEXT_FALLBACK")) {
    [Environment]::SetEnvironmentVariable($flag, "1", "Process")
}

$Cancelled = $false
$LastCheck = [datetime]::MinValue

function Send-Line($value) {
    $BridgeOut.WriteLine(($value | ConvertTo-Json -Depth 12 -Compress))
}

# runtime.ps1 calls this before each input step, replacing its own empty one. The backend asks the
# primary whether the owner took over or the bot's call was stopped. Once stopped, the action
# stays stopped, so an input fallback cannot retry through another channel.
function Assert-OperationActive {
    if ($script:Cancelled) { throw "Computer action cancelled." }
    if (([datetime]::UtcNow - $script:LastCheck).TotalMilliseconds -lt 100) { return }
    Send-Line @{ check = $true }
    $answer = $BridgeIn.ReadLine()
    $script:LastCheck = [datetime]::UtcNow
    if ($null -eq $answer -or -not ($answer | ConvertFrom-Json).go) {
        $script:Cancelled = $true
        throw "Computer action cancelled. The owner has control or the caller stopped."
    }
}

function Find-Target([string]$query) {
    try {
        $process = Resolve-App $query
        $id = $process.ProcessName.ToLowerInvariant()
        # Store apps all live under one host process; their window is what tells them apart.
        if ($id -eq "applicationframehost") {
            $id = "$id/$($process.MainWindowTitle.ToLowerInvariant())"
        }
        return @{ id = $id; name = $process.ProcessName; title = $process.MainWindowTitle; handle = [string]$process.Id }
    } catch {
        $bare = $query.Trim() -replace "\.exe$", ""
        if ($bare -notmatch "^[\w -]+$") {
            throw "Application not found: $query"
        }
        return @{ id = $bare.ToLowerInvariant(); name = $bare; title = ""; handle = $bare }
    }
}

function Start-Target([string]$name) {
    Start-Process -FilePath $name | Out-Null
    for ($i = 0; $i -lt 20; $i++) {
        Assert-OperationActive
        Start-Sleep -Milliseconds 250
        try {
            Resolve-App $name | Out-Null
            return
        } catch {
        }
    }
    throw "$name started, but no window goes by that name. If one opened, call again with its title."
}

function Invoke-Request($request) {
    switch ([string]$request.op) {
        "list_apps" { return @{ ok = $true; text = (List-Apps) } }
        "resolve" { return @{ ok = $true; target = (Find-Target ([string]$request.app)) } }
        "state" {
            # Only looking starts an app: the bare name is what the primary checked and the owner approved.
            $app = [string]$request.operation.app
            try {
                Resolve-App $app | Out-Null
            } catch {
                if ($app -match '^\d+$') { throw "Application is no longer running: $app" }
                Start-Target $app
            }
            return Invoke-Runtime $request.operation
        }
        "act" { return Invoke-Runtime $request.operation }
        default { throw "Unknown request." }
    }
}

while ($null -ne ($line = $BridgeIn.ReadLine())) {
    $script:Cancelled = $false
    $script:LastCheck = [datetime]::MinValue
    try {
        Assert-OperationActive
        # Whatever else a step wrote to the pipeline, the answer is the last thing it returned.
        $reply = @(Invoke-Request ($line | ConvertFrom-Json))[-1]
    } catch {
        $reply = @{ ok = $false; error = $_.Exception.Message }
    }
    Send-Line @{ done = $reply }
}
