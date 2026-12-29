# Genmubot Windows self-test: install the previous release, upgrade to this build, launch, uninstall, and purge data while checking each step.
# Double-click Genmubot-selftest.cmd in the same folder under a fresh Windows test user account.
# Place the installer (Genmubot-<version>-x64-setup.exe) in the same folder as this script.
$ErrorActionPreference = 'Stop'
$here = $PSScriptRoot
$installDir = Join-Path $env:LOCALAPPDATA 'Programs\Genmubot Rune'
$profilePath = Join-Path $env:USERPROFILE '.genmubot-rune'
$uninstallKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\GenmubotRune'
$runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$results = [ordered]@{}

function Step([string]$name, [scriptblock]$body) {
    Write-Host "== $name"
    try {
        & $body
        $results[$name] = 'ok'
        Write-Host "   通过" -ForegroundColor Green
    } catch {
        $results[$name] = "失败：$($_.Exception.Message)"
        Write-Host "   失败：$($_.Exception.Message)" -ForegroundColor Red
        throw
    }
}

function Installed-Version {
    (Get-ItemProperty -LiteralPath $uninstallKey -ErrorAction SilentlyContinue).DisplayVersion
}

function Run-Setup([string]$path) {
    $process = Start-Process -FilePath $path -ArgumentList '/S' -Wait -PassThru
    if ($process.ExitCode -ne 0) { throw "$(Split-Path -Leaf $path) /S 退出码 $($process.ExitCode)" }
}

function Stop-Installed {
    Get-Process -ErrorAction SilentlyContinue |
        Where-Object { $_.Path -and $_.Path.StartsWith($installDir, [StringComparison]::OrdinalIgnoreCase) } |
        Stop-Process -Force
    Start-Sleep -Seconds 2
}

try {
    $setup = Get-ChildItem -LiteralPath $here -Filter 'Genmubot-*-x64-setup.exe' |
        Sort-Object LastWriteTime -Descending | Select-Object -First 1
    if (!$setup) { throw '和本脚本同一个文件夹里没有 Genmubot-<版本>-x64-setup.exe。' }
    $version = $setup.Name -replace '^Genmubot-(.+)-x64-setup\.exe$', '$1'
    if ((Test-Path -LiteralPath $installDir) -or (Test-Path -LiteralPath $profilePath)) {
        throw '这个用户已经装过 Genmubot。请新建一个 Windows 用户再运行自检。'
    }

    Step '安装正式通道上的上一版' {
        $manifest = Invoke-RestMethod -Uri 'https://download.genmubot.com/desktop/stable/latest.json' -TimeoutSec 30
        $live = $manifest.'windows-x86_64'
        if ([version]$manifest.version -ge [version]$version) {
            Write-Host "   正式通道是 $($manifest.version)，不比 $version 旧，跳过升级测试"
            return
        }
        $old = Join-Path ([IO.Path]::GetTempPath()) "Genmubot-$($manifest.version)-x64-setup.exe"
        Invoke-WebRequest -Uri $live.url -OutFile $old -UseBasicParsing
        if ((Get-FileHash -LiteralPath $old -Algorithm SHA256).Hash -ine $live.sha256) { throw '下载的上一版和清单的 SHA-256 不一致' }
        Run-Setup $old
        Remove-Item -LiteralPath $old
        if ((Installed-Version) -ne $manifest.version) { throw "装好后显示的版本是 $(Installed-Version)" }
    }

    Step "安装或升级到 $version" {
        Run-Setup $setup.FullName
        if ((Installed-Version) -ne $version) { throw "装好后显示的版本是 $(Installed-Version)" }
        foreach ($leftover in @('GenmubotRune.exe.new', 'bin\genmubot.exe.new', 'Test Genmubot Rune.ps1')) {
            if (Test-Path -LiteralPath (Join-Path $installDir $leftover)) { throw "安装目录里多了 $leftover" }
        }
    }

    Step '打开并核对窗口、随包后端和登录前的接口' {
        & (Join-Path $here 'Genmubot-selftest-open.ps1') -InstallDir $installDir
        Stop-Installed
    }

    Step '卸载并清除本机数据' {
        # Autostart entries are written by the app; seed a matching entry here and verify uninstall removes it.
        $probe = 'com.genmubot.rune.selftest'
        New-ItemProperty -LiteralPath $runKey -Name $probe -Value "`"$installDir\GenmubotRune.exe`" --rune-background" -Force | Out-Null
        $cliFolder = Join-Path $env:LOCALAPPDATA 'Programs\Genmubot\Claude'
        New-Item -ItemType Directory -Force -Path $cliFolder | Out-Null
        $sentinel = Join-Path $cliFolder ([guid]::NewGuid().ToString())
        Set-Content -LiteralPath $sentinel -Value 'independent CLI'
        $process = Start-Process -FilePath (Join-Path $installDir 'GenmubotUninstall.exe') -ArgumentList '--uninstall', '/S', '--purge' -Wait -PassThru
        if ($process.ExitCode -ne 0) { throw "卸载退出码 $($process.ExitCode)" }
        # The installed uninstaller and its folder are removed a moment after it exits.
        Start-Sleep -Seconds 4
        if ((Get-Content -LiteralPath $sentinel) -ne 'independent CLI') { throw "卸载影响了 CLI" }
        Remove-Item -LiteralPath $sentinel
        $left = @(
            $installDir,
            $profilePath,
            (Join-Path $env:LOCALAPPDATA 'Genmubot Rune'),
            (Join-Path ([Environment]::GetFolderPath('Programs')) 'Genmubot.lnk'),
            (Join-Path ([Environment]::GetFolderPath('DesktopDirectory')) 'Genmubot.lnk')
        ) | Where-Object { Test-Path -LiteralPath $_ }
        if ($left) { throw "卸载后还在：$($left -join '、')" }
        if (Test-Path -LiteralPath $uninstallKey) { throw '「应用和功能」里还有 Genmubot' }
        if ((Get-ItemProperty -LiteralPath $runKey -ErrorAction SilentlyContinue).PSObject.Properties.Name -contains $probe) {
            throw '开机启动项没有删掉'
        }
        $copies = Get-ChildItem -LiteralPath ([IO.Path]::GetTempPath()) -Filter 'genmubot-uninstall*' -Directory -ErrorAction SilentlyContinue
        if ($copies) { throw "临时文件夹里还留着卸载程序副本：$($copies.Name -join '、')" }
    }
    $passed = $true
} catch {
    $passed = $false
    if (!$results.Count) { Write-Host $_.Exception.Message -ForegroundColor Red; $results['开始前'] = "失败：$($_.Exception.Message)" }
}

$report = Join-Path $here "selftest-$(Get-Date -Format yyyyMMdd-HHmmss).json"
[ordered]@{
    passed = $passed
    windows = (Get-CimInstance Win32_OperatingSystem).Version
    steps = $results
} | ConvertTo-Json | Set-Content -LiteralPath $report -Encoding UTF8
Write-Host ''
if ($passed) { Write-Host "全部通过。结果在 $report" -ForegroundColor Green }
else { Write-Host "有失败的项。结果在 $report，把这个文件发给开发。" -ForegroundColor Red }
