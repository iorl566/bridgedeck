# soak-72h 监护脚本：每 30 分钟采样一次，追加到 soak-72h.monitor.md
# 阈值：failures > 0 / handles 比首次采样 +48 以上 / threads 比首次采样 +8 以上 / 进程退出但无 soak-72h.json
# 触发即停（不重试），并写 soak-72h.breach.json

$root    = 'D:\浏览器桥'
$phase   = Join-Path $root 'reports\phase3'
$prog    = Join-Path $phase 'soak-72h.json.progress.json'
$final   = Join-Path $phase 'soak-72h.json'
$pidfile = Join-Path $phase 'soak-running.json'
$md      = Join-Path $phase 'soak-72h.monitor.md'
$breach  = Join-Path $phase 'soak-72h.breach.json'
$watchLog= Join-Path $phase 'soak-72h.watch.log'

function Log($s) {
  $line = (Get-Date -Format 'yyyy-MM-dd HH:mm:ss') + ' ' + $s
  Add-Content -LiteralPath $watchLog -Value $line -Encoding utf8
}

function Get-SoakPid {
  if (-not (Test-Path -LiteralPath $pidfile)) { return $null }
  try { return [int](Get-Content -LiteralPath $pidfile -Raw -Encoding utf8 | ConvertFrom-Json).pid } catch { return $null }
}

# pidfile 可能被外部（并发 gate 的短 soak）覆盖或删除，这里再用命令行兜底认人
function Resolve-SoakNodePid {
  $fromFile = Get-SoakPid
  if ($fromFile -and (Get-Process -Id $fromFile -ErrorAction SilentlyContinue)) { return $fromFile }
  $hit = Get-CimInstance Win32_Process -Filter "Name='node.exe'" -ErrorAction SilentlyContinue |
    Where-Object { $_.CommandLine -match 'daemon-soak\.mjs' -and $_.CommandLine -match 'soak-72h\.json' } |
    Select-Object -First 1
  if ($hit) { return [int]$hit.ProcessId }
  return $fromFile
}

function Get-DaemonProc([int]$parent) {
  Get-CimInstance Win32_Process -Filter "Name='bb-daemon.exe'" -ErrorAction SilentlyContinue |
    Where-Object { $_.ParentProcessId -eq $parent } | Select-Object -First 1
}

function Measure-Proc([int]$procId) {
  try {
    $p = Get-Process -Id $procId -ErrorAction Stop
    return [pscustomobject]@{ handles = [int]$p.HandleCount; threads = [int]$p.Threads.Count; wsMiB = [math]::Round($p.WorkingSet64 / 1MB, 2) }
  } catch { return $null }
}

if (-not (Test-Path -LiteralPath $md)) {
  $header = @'
# soak-72h 监护记录

- 计划：`--requests=2000 --concurrency=32 --seconds=259200 --max-rps=200 --sample-every-sec=600`
- 阈值：failures > 0，或 handles 比首次采样 +48 以上，或 threads 比首次采样 +8 以上，或进程退出但无 `soak-72h.json`
- 采样节奏：每 30 分钟一次；`soak-running.json` 存在 = 在跑

| 时间 | elapsedSec | requests | failures | handles | threads | wsMiB | soak-running | 状态 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
'@
  [IO.File]::WriteAllText($md, $header + "`n", (New-Object Text.UTF8Encoding($false)))
}

Log 'watcher started'

while ($true) {
  $ts        = Get-Date -Format 'yyyy-MM-dd HH:mm:ss'
  $nodePid   = Resolve-SoakNodePid
  $nodeAlive = if ($nodePid) { [bool](Get-Process -Id $nodePid -ErrorAction SilentlyContinue) } else { $false }
  $finalSeen = Test-Path -LiteralPath $final
  $marker    = Test-Path -LiteralPath $pidfile

  $elapsed = '-'; $requests = '-'; $failures = '-'
  $h = $null; $t = $null; $ws = $null
  $baseH = $null; $baseT = $null
  $progObj = $null
  if (Test-Path -LiteralPath $prog) {
    try { $progObj = Get-Content -LiteralPath $prog -Raw -Encoding utf8 | ConvertFrom-Json } catch { $progObj = $null }
  }

  # 关键：progress 可能是上一轮残留（新轮次首个检查点要 10 分钟才写）。只认本轮写出的文件。
  if ($progObj) {
    $runStart = $null
    if ($marker) {
      try {
        # 用 datetimeoffset 解析，避免 ConvertFrom-Json 给出 UTC Kind 导致与本地文件时间比较错位
        $runStart = ([datetimeoffset]((Get-Content -LiteralPath $pidfile -Raw -Encoding utf8 | ConvertFrom-Json).startedAt)).LocalDateTime
      } catch { $runStart = $null }
    }
    if (-not $runStart -and $nodePid) {
      try { $runStart = (Get-Process -Id $nodePid -ErrorAction Stop).StartTime } catch { $runStart = $null }
    }
    if ($runStart) {
      $progMtime = (Get-Item -LiteralPath $prog).LastWriteTime
      if ($progMtime -lt $runStart.AddSeconds(-15)) { $progObj = $null }
    }
    # 双保险：progress 自己记录的 startedAt 必须和本轮启动时间对得上
    if ($progObj -and $runStart -and $progObj.startedAt) {
      try {
        $progStart = ([datetimeoffset]$progObj.startedAt).LocalDateTime
        if ([math]::Abs(($progStart - $runStart).TotalSeconds) -gt 120) { $progObj = $null }
      } catch { }
    }
  }

  if ($progObj) {
    $elapsed  = $progObj.elapsedSec
    $requests = $progObj.requests
    $failures = $progObj.failures
    if ($progObj.samples -and $progObj.samples.Count -gt 0) {
      $first = $progObj.samples[0]
      $last  = $progObj.samples[$progObj.samples.Count - 1]
      $baseH = $first.handles; $baseT = $first.threads
      $h = $last.handles; $t = $last.threads; $ws = $last.wsMiB
    }
  }

  # 进度文件还没有（首个 10 分钟采样前）或样本缺字段时，直接量进程
  if ($null -eq $h -and $nodePid) {
    $d = Get-DaemonProc $nodePid
    if ($d) { $m = Measure-Proc $d.ProcessId; if ($m) { $h = $m.handles; $t = $m.threads; $ws = $m.wsMiB } }
  }

  $status = 'RUNNING'; $reason = ''
  if ($failures -ne '-' -and [int]$failures -gt 0) { $status = 'BREACH'; $reason = "failures=$failures (>0)" }
  elseif ($null -ne $h -and $null -ne $baseH -and ($h - $baseH) -gt 48) { $status = 'BREACH'; $reason = "handles +$($h - $baseH) (>48)" }
  elseif ($null -ne $t -and $null -ne $baseT -and ($t - $baseT) -gt 8) { $status = 'BREACH'; $reason = "threads +$($t - $baseT) (>8)" }
  elseif (-not $nodeAlive -and -not $finalSeen) { $status = 'BREACH'; $reason = '进程已退出但 soak-72h.json 不存在' }
  elseif ($finalSeen -and -not $nodeAlive) { $status = 'COMPLETED'; $reason = 'soak-72h.json 已生成，进程退出' }
  elseif (-not $marker -and $nodeAlive) { $status = 'WARN'; $reason = 'soak-running.json 缺失但进程仍在' }

  $row = "| $ts | $elapsed | $requests | $failures | $h | $t | $ws | $(if($marker){'在'}else{'不在'}) | $status$(if($reason){" - $reason"}else{''}) |"
  Add-Content -LiteralPath $md -Value $row -Encoding utf8
  Log ($status + ' ' + $reason + ' | elapsed=' + $elapsed + ' req=' + $requests + ' fail=' + $failures + ' h=' + $h + '/' + $baseH + ' t=' + $t + '/' + $baseT + ' ws=' + $ws)

  if ($status -eq 'BREACH') {
    $info = [pscustomobject]@{ at = (Get-Date).ToString('o'); reason = $reason; nodePid = $nodePid; elapsedSec = $elapsed; requests = $requests; failures = $failures; handles = $h; handlesBaseline = $baseH; threads = $t; threadsBaseline = $baseT; wsMiB = $ws }
    [IO.File]::WriteAllText($breach, ($info | ConvertTo-Json -Depth 4), (New-Object Text.UTF8Encoding($false)))
    Add-Content -LiteralPath $md -Value "`n> BREACH：$reason。已按约定停止 soak（不自动重试），证据见 soak-72h.breach.json。`n" -Encoding utf8
    if ($nodePid) { & taskkill /PID $nodePid /T /F 2>&1 | ForEach-Object { Log ('taskkill: ' + $_) } }
    Log 'watcher exit after breach'
    break
  }
  if ($status -eq 'COMPLETED') { Log 'watcher exit: completed'; break }

  Start-Sleep -Seconds 1800
}
