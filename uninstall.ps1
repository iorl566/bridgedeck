param(
  [string]$Dest = (Join-Path $env:LOCALAPPDATA 'BridgeDeck'),
  [switch]$RemoveFromPath
)

$ErrorActionPreference = 'Stop'
if (-not (Test-Path $Dest)) {
  Write-Host "not installed: $Dest"
  return
}
if ($RemoveFromPath) {
  $Bin = Join-Path $Dest 'bin'
  $UserPath = [Environment]::GetEnvironmentVariable('Path', 'User')
  if ($UserPath) {
    $Parts = @($UserPath -split ';' | Where-Object { $_ -and $_ -ne $Bin })
    [Environment]::SetEnvironmentVariable('Path', ($Parts -join ';'), 'User')
    Write-Host "Removed from user PATH: $Bin"
  }
}
$startupLink = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\Startup\BridgeDeck Daemon.lnk'
if (Test-Path -LiteralPath $startupLink) {
  Remove-Item -LiteralPath $startupLink -Force
  Write-Host "Removed autostart: $startupLink"
}
$installedExe = Join-Path $Dest 'bridge.exe'
if (Test-Path -LiteralPath $installedExe) {
  try { & $installedExe daemon stop *> $null } catch { }
  Start-Sleep -Milliseconds 500
}
Remove-Item -LiteralPath $Dest -Recurse -Force
Write-Host "Removed: $Dest"
