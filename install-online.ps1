# BridgeDeck 在线安装（一行安装）
# 用法：
#   irm https://raw.githubusercontent.com/iorl566/bridgedeck/main/install-online.ps1 | iex
# 可选参数（高级）：
#   $env:BRIDGEDECK_DEST = 'D:\Apps\BridgeDeck'    # 自定义安装目录
#   .\install-online.ps1 -Dest D:\Apps\BridgeDeck -AddToPath
#
# 安装策略：
#   - 最新 Release 含 BridgeDeck-exe-<version>-win32-x64.zip 时安装 exe-only 单文件布局：
#     <Dest>\bridge.exe + <Dest>\bin\bridge.cmd（无需 Node，扩展/插件在同一次 Release 单独提供）。
#   - 旧 Release 不含 exe-only 包时，回退到 CLI 便携包 / CLI bundle，调用包内 install.ps1。
param(
  [string]$Dest = (Join-Path $env:LOCALAPPDATA 'BridgeDeck'),
  [switch]$AddToPath,
  [switch]$NoAutostart
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$Dest = [IO.Path]::GetFullPath($Dest)

$repo = 'iorl566/bridgedeck'
$apiBase = "https://api.github.com/repos/$repo"
$work = Join-Path $env:TEMP ('bridgedeck-online-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Path $work -Force | Out-Null

function Add-ToUserPath {
  param([string]$Dir)
  $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
  if (-not $userPath) { $userPath = '' }
  $parts = @($userPath -split ';' | Where-Object { $_ })
  if ($parts -notcontains $Dir) {
    $newPath = (@($parts) + $Dir) -join ';'
    [Environment]::SetEnvironmentVariable('Path', $newPath, 'User')
    Write-Host "Added to user PATH (open a new terminal): $Dir"
  } else {
    Write-Host "Already on user PATH: $Dir"
  }
}

function Get-BridgeVersion {
  param([string]$Path)
  $output = & $Path --version
  $code = $LASTEXITCODE
  if ($code -ne 0) { throw "$Path --version failed (exit $code)" }
  return ((($output | Out-String).Trim() -split "`r?`n")[0]).Trim()
}

function Stop-InstalledDaemon {
  param([string]$Exe)
  if (-not (Test-Path -LiteralPath $Exe)) { return }
  $previousAutoStart = $env:BB_AUTO_START
  try {
    $env:BB_AUTO_START = '0'
    & $Exe daemon stop *> $null
    Start-Sleep -Milliseconds 500
  } catch {
    # 旧版本可能不支持 daemon stop，或 daemon 未运行；继续尝试覆盖，失败时给出明确提示。
  } finally {
    if ($null -eq $previousAutoStart) {
      Remove-Item Env:BB_AUTO_START -ErrorAction SilentlyContinue
    } else {
      $env:BB_AUTO_START = $previousAutoStart
    }
  }
}

function Register-Autostart {
  param([string]$Exe)
  $startup = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\Startup'
  New-Item -ItemType Directory -Path $startup -Force | Out-Null
  $link = Join-Path $startup 'BridgeDeck Daemon.lnk'
  $shell = New-Object -ComObject WScript.Shell
  $shortcut = $shell.CreateShortcut($link)
  $shortcut.TargetPath = $Exe
  $shortcut.Arguments = 'daemon start'
  $shortcut.WorkingDirectory = Split-Path -Parent $Exe
  $shortcut.WindowStyle = 7
  $shortcut.Description = 'BridgeDeck daemon (auto-start at login)'
  $shortcut.Save()
  return $link
}

function Start-InstalledDaemon {
  param([string]$Exe)
  try {
    & $Exe daemon start *> $null
    Start-Sleep -Milliseconds 700
    $line = (& $Exe status 2>&1 | Select-Object -First 1)
    if ($line) { Write-Host "  daemon: $line" }
  } catch {
    Write-Warning "daemon 未能自动启动；请运行 `"$Exe daemon start`"：$($_.Exception.Message)"
  }
}

function Update-InstallRecord {
  param([string]$Dest, [string]$Version)
  if (-not $Version) { return }
  $recordPath = Join-Path $Dest '.bridge-install.json'
  if (-not (Test-Path -LiteralPath $recordPath)) { return }
  try {
    $record = Get-Content -Raw -LiteralPath $recordPath | ConvertFrom-Json
    if ($record.PSObject.Properties.Name -contains 'version') {
      $record.version = $Version
    } else {
      $record | Add-Member -NotePropertyName version -NotePropertyValue $Version
    }
    $json = (($record | ConvertTo-Json -Depth 8) -replace "`r?`n", "`n") + "`n"
    [IO.File]::WriteAllText($recordPath, $json, (New-Object System.Text.UTF8Encoding($false)))
  } catch {
    Write-Warning "无法更新安装记录 $recordPath：$($_.Exception.Message)"
  }
}

try {
  Write-Host '[bridge] 查询最新版本…'
  $release = Invoke-RestMethod -UseBasicParsing "$apiBase/releases/latest"
  $tag = [string]$release.tag_name
  Write-Host "[bridge] 最新版本：$tag"

  # 1) exe-only 单文件包（新版 Release）：优先匹配当前 tag 的版本，再放宽到任意 win32-x64 exe 包。
  $tagVersion = $tag -replace '^v', ''
  $exeAsset = $null
  if ($tagVersion) {
    $exeAsset = $release.assets | Where-Object { $_.name -eq "BridgeDeck-exe-$tagVersion-win32-x64.zip" } | Select-Object -First 1
  }
  if (-not $exeAsset) {
    $exeAsset = $release.assets | Where-Object { $_.name -like 'BridgeDeck-exe-*-win32-x64.zip' } | Select-Object -First 1
  }

  if ($exeAsset) {
    $assetVersion = $null
    if ($exeAsset.name -match '^BridgeDeck-exe-(.+)-win32-x64\.zip$') { $assetVersion = $Matches[1] }
    $zip = Join-Path $work 'exe-only.zip'
    $extract = Join-Path $work 'exe-only'
    Write-Host "[bridge] 下载 $($exeAsset.name)…"
    Invoke-WebRequest -UseBasicParsing $exeAsset.browser_download_url -OutFile $zip
    New-Item -ItemType Directory -Path $extract -Force | Out-Null
    Expand-Archive -LiteralPath $zip -DestinationPath $extract -Force
    $sourceExe = Join-Path $extract 'bridge.exe'
    if (-not (Test-Path -LiteralPath $sourceExe)) { throw 'bridge.exe missing in exe-only package' }

    # 先核对下载包的版本，避免把错误版本装进现有目录。
    $sourceVersion = Get-BridgeVersion $sourceExe
    if ($assetVersion -and ($assetVersion -match '^\d+\.\d+\.\d+') -and $sourceVersion -ne $assetVersion) {
      throw "downloaded bridge.exe reports '$sourceVersion', expected $assetVersion"
    }

    Write-Host "[bridge] 安装到 $Dest …"
    New-Item -ItemType Directory -Path $Dest -Force | Out-Null
    $exe = Join-Path $Dest 'bridge.exe'
    Stop-InstalledDaemon -Exe $exe
    $copied = $false
    $copyError = $null
    for ($attempt = 0; $attempt -lt 5 -and -not $copied; $attempt += 1) {
      try {
        Copy-Item -LiteralPath $sourceExe -Destination $exe -Force
        $copied = $true
      } catch {
        $copyError = $_.Exception.Message
        Start-Sleep -Milliseconds 400
      }
    }
    if (-not $copied) {
      throw "无法覆盖 $exe（daemon 可能仍在运行）。请先运行 `"$exe daemon stop`" 后重试：$copyError"
    }

    $bin = Join-Path $Dest 'bin'
    New-Item -ItemType Directory -Path $bin -Force | Out-Null
    $launcher = Join-Path $bin 'bridge.cmd'
    $launcherLines = @(
      '@echo off',
      'setlocal',
      '"%~dp0..\bridge.exe" %*',
      'exit /b %ERRORLEVEL%'
    )
    [IO.File]::WriteAllText($launcher, (($launcherLines -join "`r`n") + "`r`n"), [Text.Encoding]::ASCII)

    if ($AddToPath) { Add-ToUserPath -Dir $bin } else { Write-Host "Not added to PATH; use -AddToPath to add it." }

    Write-Host '[bridge] 验证：'
    $reportedVersion = Get-BridgeVersion $exe
    Write-Host "  bridge.exe --version: $reportedVersion"
    if ($assetVersion -and ($assetVersion -match '^\d+\.\d+\.\d+') -and $reportedVersion -ne $assetVersion) {
      throw "installed bridge.exe reports '$reportedVersion', expected $assetVersion"
    }
    $launcherVersion = Get-BridgeVersion $launcher
    if ($launcherVersion -ne $reportedVersion) {
      throw "bin\bridge.cmd reports '$launcherVersion', expected '$reportedVersion'"
    }
    Write-Host "  bin\bridge.cmd --version: $launcherVersion"

    Update-InstallRecord -Dest $Dest -Version $reportedVersion

    if (-not $NoAutostart) {
      try {
        $link = Register-Autostart -Exe $exe
        Write-Host "  autostart: $link"
      } catch {
        Write-Warning "无法注册登录自启动：$($_.Exception.Message)"
      }
    }
    Start-InstalledDaemon -Exe $exe

    # 旧布局残留（不自动删除；可用 0.5.0 迁移包或 bridge update migrate 备份后清理）。
    $legacyMarkers = @('bb-cli.exe', 'bb-daemon.exe', 'bb-mcp.exe', 'bb-remote.exe', 'cli\bridge.mjs', 'daemon\server.mjs', 'mcp\server.mjs', 'bin\node.exe')
    $leftovers = @($legacyMarkers | Where-Object { Test-Path -LiteralPath (Join-Path $Dest $_) })
    if ($leftovers.Count -gt 0) {
      Write-Host "[bridge] 检测到旧布局残留（$($leftovers -join '、')）。可运行：`"$exe`" update migrate --dest `"$Dest`" --apply（会先备份）"
    }

    Write-Host "BridgeDeck installed: $Dest"
    Write-Host "Run: $launcher status"
    Write-Host ''
    Write-Host '完成。扩展请从商店安装，或在 edge://extensions 加载解压目录：'
    Write-Host '  https://microsoftedge.microsoft.com/addons/detail/ieflpefpmlmmlfgmpfakaglhgmcbcnig'
    Write-Host "同一次 Release 还提供扩展 / 插件：BridgeDeck-extension-$reportedVersion.zip、BridgeDeck-dsh-plugin-$reportedVersion.zip"
  } else {
    # 2) 旧版本回退：CLI 便携包 / CLI bundle（调用包内 install.ps1）。
    $asset = $release.assets | Where-Object { $_.name -like 'BridgeDeck-cli-*-win32-x64.zip' } | Select-Object -First 1
    if (-not $asset) { $asset = $release.assets | Where-Object { $_.name -like 'BridgeDeck-cli-bundle-*.zip' } | Select-Object -First 1 }
    if (-not $asset) { throw 'latest release has no Windows asset (exe-only, CLI, or CLI bundle)' }
    $zip = Join-Path $work 'bundle.zip'
    Write-Host "[bridge] 下载 $($asset.name)…"
    Invoke-WebRequest -UseBasicParsing $asset.browser_download_url -OutFile $zip
    Expand-Archive -LiteralPath $zip -DestinationPath $work -Force

    $installer = Join-Path $work 'install.ps1'
    if (-not (Test-Path -LiteralPath $installer)) { throw 'install.ps1 missing in bundle' }

    Write-Host "[bridge] 安装到 $Dest …"
    $installArgs = @{ Dest = $Dest; Force = $true }
    if ($AddToPath) { $installArgs.AddToPath = $true }
    & $installer @installArgs

    $bridge = Join-Path $Dest 'bin\bridge.cmd'
    Write-Host '[bridge] 验证：'
    & $bridge status
    Write-Host ''
    Write-Host '完成。扩展请从商店安装，或在 edge://extensions 加载解压目录：'
    Write-Host '  https://microsoftedge.microsoft.com/addons/detail/ieflpefpmlmmlfgmpfakaglhgmcbcnig'
  }
} finally {
  Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
