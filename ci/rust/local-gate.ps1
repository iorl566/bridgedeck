<#
.SYNOPSIS
  BridgeDeck Rust 本地门禁（ci/rust/local-gate.ps1）。

.DESCRIPTION
  与 .github/workflows/rust-ci.yml 等价的本地可执行版本，依次执行：
    1. cargo fmt --all -- --check
    2. cargo clippy --workspace --all-targets --locked -- -D warnings
    3. cargo test --workspace --locked            （可用 -SkipTest 跳过）
    4. cargo deny check                           （未安装 cargo-deny 时 SKIP）
    5. cargo audit --file Cargo.lock              （未安装 cargo-audit 时 SKIP）

  本脚本自己设置 RUSTUP_HOME / CARGO_HOME / PATH（指向仓库内 .toolchains），
  并把 cargo/rustdoc 的临时目录固定到 <repo>/target/gate-tmp（原因见脚本内注释），
  不依赖调用者环境；工具链缺失时给出 SKIP + 原因，绝不假装 PASS。

  若仓库路径含非 ASCII 字符（如 D:\浏览器桥），脚本会为链接/测试步骤临时建立一次
  ASCII 盘符映射（subst），跑完立即解除；原因见 §0.1 注释（GNU ld 打不开非 ASCII 输出路径）。

  退出码语义：
    0 = 全部步骤 PASS，或被跳过的步骤只是"本机缺工具链 / -SkipTest 显式跳过"（结果行打印 SKIP）
    1 = 任一已执行步骤 FAIL（原样打印该步输出）

  结果关键字（便于 grep 与人工核对）：
    PASS             本次实际执行的全部检查通过，无跳过
    PASS-WITH-SKIP   实际执行的检查通过，但有步骤被 SKIP（清单见汇总，不算完整通过）
    SKIP             没有 cargo，未执行任何检查（仅在本机能跑的时候才有意义）
    FAIL             有步骤失败，退出码 1

.PARAMETER SkipTest
  跳过第 3 步 cargo test。用途：在真正缺少可用链接器的机器上跳过需要链接测试可执行文件的步骤。
  本机实测（2026-12-01，x86_64-pc-windows-gnu）：单测二进制**可以**链接成功，但仓库路径含非 ASCII 时
  自带 GNU ld 会失败；脚本已用 ASCII 盘符映射规避，因此默认**不**跳过。

.PARAMETER ToolchainRoot
  工具链根目录，默认 <repo>/.toolchains（其下应有 rustup/ 与 cargo/）。
  指向一个不存在的目录可以验证"cargo 不存在 -> SKIP + exit 0"这条路径。

.EXAMPLE
  powershell -NoProfile -ExecutionPolicy Bypass -File ci/rust/local-gate.ps1 -SkipTest

.EXAMPLE
  pwsh -NoProfile -File ci/rust/local-gate.ps1
#>
[CmdletBinding()]
param(
  [switch]$SkipTest,
  [string]$ToolchainRoot = ''
)

# PowerShell 5.1 下原生命令往 stderr 写内容会产生 NativeCommandError 记录；
# 这里显式保持 Continue，门禁靠退出码判定，不靠异常判定。
$ErrorActionPreference = 'Continue'

# ---------------------------------------------------------------------------
# 0. 定位仓库根与工具链目录（脚本自己设置环境，不依赖调用者）
# ---------------------------------------------------------------------------
$repoRoot = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
if ([string]::IsNullOrWhiteSpace($ToolchainRoot)) {
  $ToolchainRoot = Join-Path $repoRoot '.toolchains'
}

# 工具链路径在 0.1 的映射确定之后再设置（顺序很重要，见下方注释）：
# RUSTUP_HOME 指向非 ASCII 路径时，sysroot 里给链接器的库路径也是非 ASCII，
# 链接 proc-macro DLL（serde derive / thiserror 等）会失败。

# ---------------------------------------------------------------------------
# 0.1 非 ASCII 仓库路径 → 临时 ASCII 盘符映射（仅本地链接/测试需要）
#
# 本机实测（2026-12-01）：windows-gnu 工具链自带的 self-contained GNU ld 打不开
# 含非 ASCII 的输出路径，clean 构建时 cargo test 报：
#   error: linking with `x86_64-w64-mingw32-gcc` failed
#   = note: Non-UTF-8 output: ld: cannot open output file D:\<非ASCII>\...\*.exe
# 这与代码无关：同一 target/ 下改用 ASCII 盘符（subst）运行即 27/27 套件全 ok。
# 因此这里按需做一次映射，跑完立即解除；映射失败则如实降级并打印原因（不假装通过）。
# CI 的 runner 工作目录是 ASCII 路径，不需要这一步。
# ---------------------------------------------------------------------------
$runRoot = $repoRoot
$asciiDrive = $null
if ($repoRoot -match '[^\x00-\x7F]') {
  foreach ($letter in @('Q', 'R', 'S', 'T', 'U', 'V', 'W', 'X', 'Y', 'Z')) {
    if (Test-Path ($letter + ':\')) { continue }
    $substArg = 'subst ' + $letter + ': "' + $repoRoot + '"'
    $null = & cmd /c $substArg 2>&1
    if ((Test-Path ($letter + ':\')) -and (Test-Path (Join-Path ($letter + ':\') 'Cargo.toml'))) {
      $asciiDrive = $letter
      $runRoot = $letter + ':\'
      break
    }
    # 映射没成功就确保不留半个映射
    $null = & cmd /c ('subst ' + $letter + ': /d') 2>&1
  }
}

# ---------------------------------------------------------------------------
# 0.2 工具链环境（在映射之后设置，路径一律走 ASCII 运行根）
# ---------------------------------------------------------------------------
$toolchainRootRun = $ToolchainRoot
if ($asciiDrive -and $ToolchainRoot.StartsWith($repoRoot, [System.StringComparison]::OrdinalIgnoreCase)) {
  $rel = $ToolchainRoot.Substring($repoRoot.Length) -replace '^[\\/]+', ''
  $toolchainRootRun = Join-Path $runRoot $rel
}

$rustupHome   = Join-Path $toolchainRootRun 'rustup'
$cargoHome    = Join-Path $toolchainRootRun 'cargo'
$toolchainBin = Join-Path $cargoHome 'bin'

# .cargo/config.toml 里 [target.x86_64-pc-windows-gnu] linker = "rust-lld"，
# rust-lld 不在 cargo\bin 里，必须把 <toolchain>/lib/rustlib/<triple>/bin 放进 PATH。
$lldBin = $null
$lldTripleDir = 'x86_64-pc-windows-gnu'
foreach ($tc in @(Get-ChildItem -Path (Join-Path $rustupHome 'toolchains') -Directory -ErrorAction SilentlyContinue)) {
  $cand = Join-Path $tc.FullName ('lib\rustlib\' + $lldTripleDir + '\bin')
  if (Test-Path (Join-Path $cand 'rust-lld.exe')) { $lldBin = $cand; break }
}

$pathPrefix = @()
# ring（rustls 的加密实现）需要 C 编译器；仓库内工具链的 mingw gcc 在 .toolchains/mingw
$mingwBin = Join-Path $toolchainRootRun 'mingw\mingw64\bin'
if (Test-Path (Join-Path $mingwBin 'x86_64-w64-mingw32-gcc.exe')) { $pathPrefix += $mingwBin }
if ($lldBin) { $pathPrefix += $lldBin }
$pathPrefix += $toolchainBin

$env:RUSTUP_HOME = $rustupHome
$env:CARGO_HOME  = $cargoHome
$env:PATH = ($pathPrefix -join [System.IO.Path]::PathSeparator) + [System.IO.Path]::PathSeparator + $env:PATH

# cargo test 的 doctest 阶段由 rustdoc 执行，rustdoc 会创建临时目录。
# 本机实测：默认 TMP=C:\Users\<user>\AppData\Local\Temp 被环境策略拦截，rustdoc 报
#   failed to create temporary directory ... PermissionDenied (os error 5)
# 这里把临时目录固定到 <运行根>/target/gate-tmp：不写 profile、随 target/ 被 .gitignore 忽略。
$gateTemp = Join-Path $runRoot 'target/gate-tmp'
if (-not (Test-Path $gateTemp)) {
  $null = New-Item -ItemType Directory -Force -Path $gateTemp
}
$env:TMP = $gateTemp
$env:TEMP = $gateTemp
$env:TMPDIR = $gateTemp

$sep = ('=' * 78)
$results = @()

function Add-GateResult {
  param([string]$Id, [string]$Status, [string]$Detail)
  $script:results += [pscustomobject]@{ Id = $Id; Status = $Status; Detail = $Detail }
}

Write-Host $sep
Write-Host 'BridgeDeck Rust 本地门禁（ci/rust/local-gate.ps1）'
Write-Host $sep
Write-Host ("repo root      : " + $repoRoot)
Write-Host ("RUSTUP_HOME    : " + $env:RUSTUP_HOME)
Write-Host ("CARGO_HOME     : " + $env:CARGO_HOME)
Write-Host ("toolchain bin  : " + $toolchainBin + ("  (存在 = " + (Test-Path $toolchainBin) + ")"))
if ($lldBin) {
  Write-Host ("rust-lld       : " + $lldBin)
} else {
  Write-Host 'rust-lld       : 未找到（.cargo/config.toml 要求 windows-gnu 用 rust-lld 链接；缺它会链接失败）'
}
Write-Host ("SkipTest       : " + $SkipTest.IsPresent)
Write-Host ("临时目录(TMP)  : " + $env:TMP)
if ($asciiDrive) {
  Write-Host ("ASCII 映射     : " + $asciiDrive + ': -> ' + $repoRoot + '（链接/测试在此路径下运行）')
} elseif ($repoRoot -match '[^\x00-\x7F]') {
  Write-Host 'ASCII 映射     : 未建立（无可用盘符或 subst 失败）——clean 构建时链接可能失败，原因见上'
} else {
  Write-Host 'ASCII 映射     : 不需要（仓库路径本身是 ASCII）'
}

# ---------------------------------------------------------------------------
# 1. 解析 cargo；不存在 -> SKIP + exit 0（绝不假装 PASS）
# ---------------------------------------------------------------------------
$cargoCommand = Get-Command cargo -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $cargoCommand) {
  Write-Host ''
  Write-Host ("SKIP  [cargo] 未找到 cargo")
  Write-Host ("      原因：仓库内工具链目录不存在或未安装：" + $toolchainBin + "；PATH 上也没有 cargo")
  Write-Host '      处置：按 docs/RUST-MIGRATION-PHASE0-PLAN.md §1.4 把工具链装到仓库内 .toolchains/'
  Write-Host '            （RUSTUP_HOME=<repo>/.toolchains/rustup，CARGO_HOME=<repo>/.toolchains/cargo）'
  Write-Host '      说明：本机缺工具链时 Rust 门禁记 BLOCKED/SKIP，不得记为通过。'
  Write-Host ''
  Write-Host 'RESULT: SKIP (cargo 不存在：未执行任何检查，这不是通过)'
  exit 0
}

$cargoPath = $cargoCommand.Source
$cargoVersion = ((& $cargoPath --version 2>&1) | ForEach-Object { "$_" }) -join ' '
$cargoVersion = $cargoVersion.Trim()
$rustcCommand = Get-Command rustc -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
$rustcVersion = 'rustc: NOT FOUND'
if ($rustcCommand) {
  $rustcVersion = (((& $rustcCommand.Source --version 2>&1) | ForEach-Object { "$_" }) -join ' ').Trim()
}
Write-Host ("cargo          : " + $cargoVersion)
Write-Host ("                 " + $cargoPath)
Write-Host ("rustc          : " + $rustcVersion)
if (-not (Test-Path $toolchainBin)) {
  Write-Host '注意：仓库内工具链目录不存在，本次使用 PATH 上的 cargo（不满足 Phase 0 的"仓库内安装"约定）。'
}

function Test-CargoSubcommand {
  param([string]$Cargo, [string]$Name)
  $null = & $Cargo $Name --version 2>&1
  return ($LASTEXITCODE -eq 0)
}

function Invoke-GateStep {
  param(
    [string]$Id,
    [string]$Label,
    [string[]]$Arguments
  )
  Write-Host ''
  Write-Host ('--- [' + $Id + '] ' + $Label)
  Write-Host ('    $ cargo ' + ($Arguments -join ' '))
  $started = Get-Date
  $output = & $cargoPath @Arguments 2>&1
  $code = $LASTEXITCODE
  $elapsed = [int]((Get-Date) - $started).TotalSeconds
  $lines = @()
  foreach ($item in $output) { $lines += ("$item") }
  $text = ($lines -join [Environment]::NewLine).Trim()
  if ($text.Length -gt 0) { Write-Host $text }
  Write-Host ('    耗时 ' + $elapsed + 's，退出码 ' + $code)
  return [pscustomobject]@{ Code = $code; Text = $text }
}

Push-Location $runRoot
try {
  # -------------------------------------------------------------------------
  # 2. fmt
  # -------------------------------------------------------------------------
  $r = Invoke-GateStep -Id 'fmt' -Label 'cargo fmt --check（rustfmt.toml: edition 2021 / newline_style = Unix）' -Arguments @('fmt', '--all', '--', '--check')
  if ($r.Code -eq 0) {
    Write-Host 'PASS  [fmt]'
    Add-GateResult -Id 'fmt' -Status 'PASS' -Detail ''
  } else {
    Write-Host 'FAIL  [fmt] 格式检查未通过（上方为 cargo fmt 原始输出）'
    Add-GateResult -Id 'fmt' -Status 'FAIL' -Detail 'cargo fmt --check 退出码非 0'
  }

  # -------------------------------------------------------------------------
  # 3. clippy（-D warnings）
  # -------------------------------------------------------------------------
  $r = Invoke-GateStep -Id 'clippy' -Label 'cargo clippy --workspace --all-targets -- -D warnings' -Arguments @('clippy', '--workspace', '--all-targets', '--locked', '--', '-D', 'warnings')
  if ($r.Code -eq 0) {
    Write-Host 'PASS  [clippy]'
    Add-GateResult -Id 'clippy' -Status 'PASS' -Detail ''
  } else {
    Write-Host 'FAIL  [clippy] clippy 未通过（-D warnings 视为错误；上方为 cargo clippy 原始输出）'
    Add-GateResult -Id 'clippy' -Status 'FAIL' -Detail 'cargo clippy 退出码非 0'
  }

  # -------------------------------------------------------------------------
  # 4. test（-SkipTest 可跳过；本机无链接器时 cargo test 会链接失败）
  # -------------------------------------------------------------------------
  if ($SkipTest.IsPresent) {
    Write-Host ''
    Write-Host 'SKIP  [test] 被 -SkipTest 显式跳过'
    Write-Host '      原因：当前机器缺少可用的测试链接器 / 或调用者显式要求跳过（本机实测 rust-lld 可链接，默认不跳过）；'
    Write-Host '            链接相关的 test 证据以 CI（.github/workflows/rust-ci.yml 的 test job）为权威。'
    Add-GateResult -Id 'test' -Status 'SKIP' -Detail '-SkipTest 显式跳过（本机无链接器）'
  } else {
    Push-Location $runRoot
    try {
      $r = Invoke-GateStep -Id 'test' -Label ('cargo test --workspace（运行根 ' + $runRoot + '）') -Arguments @('test', '--workspace', '--locked')
    } finally {
      Pop-Location
    }
    if ($r.Code -eq 0) {
      Write-Host 'PASS  [test]'
      Add-GateResult -Id 'test' -Status 'PASS' -Detail ''
    } else {
      Write-Host 'FAIL  [test] 测试未通过（上方为 cargo test 原始输出）'
      Add-GateResult -Id 'test' -Status 'FAIL' -Detail 'cargo test 退出码非 0'
    }
  }

  # -------------------------------------------------------------------------
  # 5/6. deny + audit：本机没有 cargo 子命令时，改用独立二进制 + 本地 RustSec DB
  #      （证据统一写到 reports/surpass/ci-security.json，D6 直接读该报告）。
  # -------------------------------------------------------------------------
  $securityScript = Join-Path $repoRoot 'tools/migration/security-audit.mjs'
  $securityReport = Join-Path $repoRoot 'reports/surpass/ci-security.json'
  $securityRan = $false
  if ((Test-Path $securityScript) -and (Get-Command node -ErrorAction SilentlyContinue)) {
    $securityRan = $true
    & node $securityScript *> $null
  }
  $security = $null
  if (Test-Path $securityReport) {
    try { $security = [System.IO.File]::ReadAllText($securityReport, [System.Text.Encoding]::UTF8) | ConvertFrom-Json } catch { $security = $null }
  }
  if ($securityRan -and $security -and $security.deny -and $security.deny.ok) {
    Write-Host ('PASS  [deny] ' + $security.deny.checks)
    Add-GateResult -Id 'deny' -Status 'PASS' -Detail $security.deny.checks
  } elseif ($securityRan -and $security -and $security.deny -and $security.deny.skipped) {
    Write-Host ('SKIP  [deny] ' + $security.deny.reason)
    Add-GateResult -Id 'deny' -Status 'SKIP' -Detail $security.deny.reason
  } elseif ($securityRan) {
    Write-Host 'FAIL  [deny] cargo-deny 检查未通过（见 reports/surpass/ci-security.json）'
    Add-GateResult -Id 'deny' -Status 'FAIL' -Detail '见 ci-security.json'
  } else {
    Write-Host 'SKIP  [deny] cargo-deny 未安装，且无法运行 security-audit.mjs'
    Add-GateResult -Id 'deny' -Status 'SKIP' -Detail '无 cargo-deny / node'
  }
  if ($securityRan -and $security -and $security.audit -and $security.audit.ok) {
    $detail = 'advisories=' + $security.audit.advisoriesLoaded + ' crates=' + $security.audit.scannedCrates + ' vulns=' + $security.audit.vulnerabilities
    Write-Host ('PASS  [audit] ' + $detail)
    Add-GateResult -Id 'audit' -Status 'PASS' -Detail $detail
  } elseif ($securityRan -and $security -and $security.audit -and $security.audit.skipped) {
    Write-Host ('SKIP  [audit] ' + $security.audit.reason)
    Add-GateResult -Id 'audit' -Status 'SKIP' -Detail $security.audit.reason
  } elseif ($securityRan) {
    Write-Host 'FAIL  [audit] cargo-audit 检查未通过（见 reports/surpass/ci-security.json）'
    Add-GateResult -Id 'audit' -Status 'FAIL' -Detail '见 ci-security.json'
  } else {
    Write-Host 'SKIP  [audit] cargo-audit 未安装，且无法运行 security-audit.mjs'
    Add-GateResult -Id 'audit' -Status 'SKIP' -Detail '无 cargo-audit / node'
  }
}
finally {
  Pop-Location
  if ($asciiDrive) {
    $null = & cmd /c ('subst ' + $asciiDrive + ': /d') 2>&1
  }
}

# ---------------------------------------------------------------------------
# 7. 汇总（关键字只有 PASS / PASS-WITH-SKIP / SKIP / FAIL）
# ---------------------------------------------------------------------------
$failed = @($results | Where-Object { $_.Status -eq 'FAIL' })
$skipped = @($results | Where-Object { $_.Status -eq 'SKIP' })

Write-Host ''
Write-Host $sep
Write-Host '汇总'
foreach ($item in $results) {
  Write-Host ('  ' + $item.Status.PadRight(5) + '  ' + $item.Id)
}
Write-Host $sep

if ($failed.Count -gt 0) {
  Write-Host ('RESULT: FAIL (' + $failed.Count + ' 步失败：' + (($failed | ForEach-Object { $_.Id }) -join ', ') + ')')
  exit 1
}

if ($skipped.Count -gt 0) {
  Write-Host ('RESULT: PASS-WITH-SKIP (实际执行的检查通过；跳过：' + (($skipped | ForEach-Object { $_.Id }) -join ', ') + ')')
  Write-Host '        跳过项不算通过：deny/audit 需要一个装有 cargo-deny/cargo-audit 的环境才有证据。'
  exit 0
}

Write-Host 'RESULT: PASS'
exit 0
