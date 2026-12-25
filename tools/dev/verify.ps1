<#
.SYNOPSIS
  浮光的统一验证入口。本地和 GitHub 自动构建跑的是同一份脚本。
.DESCRIPTION
  三个档位：
    quick  只跑改动影响到的检查：输入文件和工具版本与上次通过时相同的检查直接跳过（缓存命中）。
    full   全部检查都跑，通过的结果写进缓存。
    ci     与自动构建一致：全部都跑，不读也不写缓存，cargo-deny 必须可用。
  缓存只记"通过"，键是：检查名 + 工具版本 + 该检查所有输入文件（git 跟踪的和未被忽略的新文件）的内容哈希。
  本地运行时整个过程持有编译锁（build-lock.ps1），另一个编译会排队等待。
  本地默认值（已设置的环境变量不覆盖；CI 环境不设置）：
    CARGO_TARGET_DIR      <主目录>\src\target（全机只有一份，所有分支和工作树共用，见 build-dirs.ps1）
    npm_config_store_dir  <主目录>\src\target\pnpm-store；npm_config_cache_dir <主目录>\src\target\pnpm-cache（同样共用）
    TMP / TEMP            .tmp\<分支>\tmp
    CARGO_BUILD_JOBS      2（开发机 8 GB 内存）
  每次运行的日志在 .tmp\<分支>\verify\<RunId>\，CI 里直接输出。
  Windows PowerShell 5.1 和 PowerShell 7（macOS 上的 pwsh）都能运行。
.EXAMPLE
  powershell -File tools\dev\verify.ps1 -Mode quick
#>
param(
    [ValidateSet('quick', 'full', 'ci')][string]$Mode = 'quick',
    # 只跑名字匹配这些通配符的检查，例如 -Only rust-test*
    [string[]]$Only,
    # 不跑这些检查（自动构建里由别的任务跑的，例如 cargo-deny 在 Linux 任务里跑）
    [string[]]$Skip,
    # 本地也把每个检查的输出打到屏幕上
    [switch]$ShowOutput
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3
. (Join-Path $PSScriptRoot 'build-lock.ps1')
. (Join-Path $PSScriptRoot 'build-dirs.ps1')

$repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$isCI = [bool]$env:CI -or [bool]$env:GITHUB_ACTIONS
# 不能叫 $isWindows：PowerShell 7 里 $IsWindows 是只读的内置变量（不分大小写），赋值会直接报错；自动构建用的就是 PowerShell 7
$onWindows = [Environment]::OSVersion.Platform -eq [PlatformID]::Win32NT
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$OutputEncoding = [Text.UTF8Encoding]::new($false)
if ($isCI) { $ShowOutput = $true }

Set-Location $repo
$branch = (& git rev-parse --abbrev-ref HEAD 2>$null)
if (-not $branch -or $branch -eq 'HEAD') { $branch = 'detached' }
$branch = $branch -replace '[^A-Za-z0-9._-]', '_'
$work = Join-Path $repo ".tmp\$branch"
$runId = (Get-Date -Format 'yyyyMMdd-HHmmss') + "-$Mode"
$logDir = Join-Path $work "verify\$runId"
New-Item -ItemType Directory -Force $logDir | Out-Null

if (-not $isCI) {
    $shared = Get-ShimmerBuildDirs
    if (-not $env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR = $shared.Target }
    if (-not $env:npm_config_store_dir) { $env:npm_config_store_dir = $shared.Store }
    if (-not $env:npm_config_cache_dir) { $env:npm_config_cache_dir = $shared.Cache }
    if (-not $env:CARGO_BUILD_JOBS) { $env:CARGO_BUILD_JOBS = '2' }
    $tmp = Join-Path $work 'tmp'
    New-Item -ItemType Directory -Force $tmp | Out-Null
    $env:TMP = $tmp; $env:TEMP = $tmp; $env:TMPDIR = $tmp
}
$ui = Join-Path $repo 'src\app\ui'
$manifest = Join-Path $repo 'src\Cargo.toml'

# ---------- 运行外部命令 ----------
function Invoke-Logged {
    param([string]$Log, [string]$Exe, [string[]]$Arguments)
    "> $Exe $($Arguments -join ' ')" | Out-File -FilePath $Log -Append -Encoding utf8
    $writer = [IO.StreamWriter]::new($Log, $true, [Text.UTF8Encoding]::new($false))
    $eap = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        & $Exe @Arguments 2>&1 | ForEach-Object {
            $line = "$_"
            # Windows PowerShell 5.1 把外部程序标准错误里的空行包成这个异常名
            if ($line -eq 'System.Management.Automation.RemoteException') { $line = '' }
            $writer.WriteLine($line)
            if ($ShowOutput) { Write-Host $line }
        }
        $code = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $eap
        $writer.Dispose()
    }
    if ($code -ne 0) { throw "命令失败（退出码 $code）：$Exe $($Arguments -join ' ')" }
}

# ---------- 缓存 ----------
$cacheFile = Join-Path $work 'verify\cache.json'
$cache = @{}
if ($Mode -ne 'ci' -and (Test-Path $cacheFile)) {
    (Get-Content $cacheFile -Raw -Encoding utf8 | ConvertFrom-Json).PSObject.Properties | ForEach-Object { $cache[$_.Name] = $_.Value }
}
$toolVersions = $null
function Get-ToolVersions {
    if (-not $script:toolVersions) {
        $script:toolVersions = @(
            (& rustc -V 2>$null), (& cargo -V 2>$null), (& node -v 2>$null), (& pnpm -v 2>$null), $Mode -eq 'ci'
        ) -join '|'
    }
    return $script:toolVersions
}

function Get-InputKey {
    param([string]$Name, [string[]]$Inputs)
    $files = @(& git -c core.quotepath=false ls-files --cached --others --exclude-standard -- @Inputs | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Sort-Object -Unique)
    # 直接在 .NET 里算哈希：Windows PowerShell 5.1 往外部程序的标准输入写数据时会带 BOM，不能用 git hash-object --stdin-paths
    $sha = [Security.Cryptography.SHA256]::Create()
    try {
        $hex = { param([byte[]]$b) [BitConverter]::ToString($sha.ComputeHash($b)).Replace('-', '') }
        $lines = foreach ($f in $files) { "$f $(& $hex ([IO.File]::ReadAllBytes((Join-Path $repo $f))))" }
        $text = "$Name`n$(Get-ToolVersions)`n" + (@($lines) -join "`n")
        return (& $hex ([Text.Encoding]::UTF8.GetBytes($text)))
    } finally { $sha.Dispose() }
}

function Save-Cache {
    if ($Mode -eq 'ci') { return }
    $obj = [ordered]@{}
    foreach ($k in ($cache.Keys | Sort-Object)) { $obj[$k] = $cache[$k] }
    New-Item -ItemType Directory -Force (Split-Path $cacheFile) | Out-Null
    [IO.File]::WriteAllText($cacheFile, ($obj | ConvertTo-Json), [Text.UTF8Encoding]::new($false))
}

# ---------- 检查项 ----------
$rustCommon = @('src/Cargo.toml', 'src/Cargo.lock', 'rustfmt.toml')
$uiAll = @('src/app/ui')
# 测试会读、但不在任何包目录里的文件：金样和样张（testdata）、契约的 schema 和示例。不算进输入的话，
# 只改了参考图或契约示例时 quick 档会当成没变而跳过测试（2026-12-23 合入前审查发现）。目录不存在时不影响。
$rustTestData = @('testdata', 'docs/03-规范/契约')

# Rust 包和它依赖的本仓库内的包所在目录，用于 quick 档按包判断是否受影响
function Get-RustPackages {
    $meta = & cargo metadata --format-version 1 --no-deps --manifest-path $manifest | ConvertFrom-Json
    if ($LASTEXITCODE -ne 0) { throw 'cargo metadata 失败' }
    $byName = @{}
    foreach ($p in $meta.packages) { $byName[$p.name] = $p }
    $rel = { param($path) [IO.Path]::GetDirectoryName($path).Substring($repo.Length + 1).Replace('\', '/') }
    foreach ($p in $meta.packages) {
        $dirs = New-Object System.Collections.Generic.HashSet[string]
        $queue = New-Object System.Collections.Generic.Queue[object]
        $queue.Enqueue($p)
        while ($queue.Count) {
            $q = $queue.Dequeue()
            if ($dirs.Add((& $rel $q.manifest_path))) {
                foreach ($d in $q.dependencies) { if ($d.PSObject.Properties['path'] -and $d.path -and $byName.ContainsKey($d.name)) { $queue.Enqueue($byName[$d.name]) } }
            }
        }
        $inputs = @($dirs) + $rustCommon + $rustTestData
        # 应用外壳把界面构建结果编进可执行文件
        if ($p.name -eq 'shimmer') { $inputs += $uiAll }
        [pscustomobject]@{ Name = $p.name; Inputs = $inputs }
    }
}

$steps = New-Object System.Collections.Generic.List[object]
function Add-Step {
    param([string]$Name, [string[]]$Inputs, [scriptblock]$Run, [string[]]$Modes = @('quick', 'full', 'ci'), [scriptblock]$Ready = { $true }, [scriptblock]$Skip = { $null })
    $steps.Add([pscustomobject]@{ Name = $Name; Inputs = $Inputs; Run = $Run; Modes = $Modes; Ready = $Ready; Skip = $Skip })
}

Add-Step 'ui-deps' @('src/app/ui/package.json', 'src/app/ui/pnpm-lock.yaml') {
    param($log)
    # node_modules 是用别的 pnpm 仓库目录装的时，pnpm 会先问"要不要删掉重装"。标准输入是空的它就以 0 退出，
    # 什么也没核对，这一步却显示通过（2026-12-23 在几个早建的工作树上发现）。所以不让它问，直接按锁文件重装
    # （node_modules 是可再生的）；装完再核对它连着的确实是这次用的仓库目录，免得以后换了问法又空过。
    Invoke-Logged $log 'pnpm' @('--dir', $ui, 'install', '--frozen-lockfile', '--config.confirmModulesPurge=false')
    $modules = Join-Path (Join-Path $ui 'node_modules') '.modules.yaml'
    if (-not (Test-Path $modules)) { throw "界面依赖没有装上：找不到 $modules" }
    if ($env:npm_config_store_dir) {
        $got = ''
        foreach ($line in (Get-Content $modules -Encoding utf8)) {
            if ($line -match '^storeDir:\s*(.+)$') { $got = $Matches[1].Trim().Trim('"', "'"); break }
        }
        $want = ($env:npm_config_store_dir -replace '[\\/]+', '/').TrimEnd('/')
        if (-not ($got -replace '[\\/]+', '/').StartsWith($want, [StringComparison]::OrdinalIgnoreCase)) {
            throw "界面依赖连着的 pnpm 仓库目录不是这次用的：实际是 '$got'，应当在 '$($env:npm_config_store_dir)' 下面"
        }
    }
} -Ready { Test-Path (Join-Path $ui 'node_modules\.modules.yaml') }

Add-Step 'tokens' @('src/app/ui/tokens', 'src/app/src-tauri/src/tokens.rs') {
    param($log) Invoke-Logged $log 'node' @((Join-Path $ui 'tokens\build-tokens.mjs'), '--check')
}

# 契约的 schema、登记表导出、示例回放结果和界面用的 TypeScript 类型都由 Rust 类型生成，这里核对它们是最新的
# （CORE-20261216-01）。不一致时运行 cargo run -p shimmer-contract --bin contract-gen -- --write
Add-Step 'contract-gen' (@('src/crates/shimmer-contract', 'docs/03-规范/契约', 'src/app/ui/src/contract/shimmer-contract.ts') + $rustCommon) {
    param($log) Invoke-Logged $log 'cargo' @('run', '--manifest-path', $manifest, '--locked', '-p', 'shimmer-contract', '--bin', 'contract-gen', '--', '--check')
}

Add-Step 'color-literals' @('src/app/ui/src', 'src/app/ui/index.html', 'tools/dev/check-color-literals.ps1') {
    param($log)
    $ps = if ($onWindows) { 'powershell' } else { 'pwsh' }
    $script = Join-Path $PSScriptRoot 'check-color-literals.ps1'
    Invoke-Logged $log $ps @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $script, '-SelfTest')
    Invoke-Logged $log $ps @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $script)
}

# 字号、间距、圆角、时长不写死；token 对比度；界面不绕过统一数据接口（UI-20261216-02）
Add-Step 'ui-rules' @('src/app/ui/src', 'src/app/ui/tokens/tokens.json', 'tools/dev/check-ui-rules.mjs') {
    param($log)
    $script = Join-Path $PSScriptRoot 'check-ui-rules.mjs'
    Invoke-Logged $log 'node' @($script, '--self-test')
    Invoke-Logged $log 'node' @($script)
}

Add-Step 'ui-check' $uiAll {
    param($log)
    Invoke-Logged $log 'pnpm' @('--dir', $ui, 'run', 'typecheck')
    Invoke-Logged $log 'pnpm' @('--dir', $ui, 'run', 'test')
}

Add-Step 'ui-build' $uiAll {
    param($log) Invoke-Logged $log 'pnpm' @('--dir', $ui, 'run', 'build')
} -Ready { Test-Path (Join-Path $ui 'dist\index.html') }

# 测试版（ARCH-20261216-02）：带远程调试的界面，输出到 dist-remote，编译 remote-debug 配置时要用
Add-Step 'ui-build-remote' $uiAll {
    param($log)
    $env:SHIMMER_REMOTE_DEBUG = '1'
    try { Invoke-Logged $log 'pnpm' @('--dir', $ui, 'run', 'build') } finally { Remove-Item Env:SHIMMER_REMOTE_DEBUG }
} -Modes @('full', 'ci') -Ready { Test-Path (Join-Path $ui 'dist-remote\index.html') }

Add-Step 'platform-independence' @('src/crates/shimmer-core', 'src/crates/shimmer-contract', 'src/crates/shimmer-io', 'src/crates/shimmer-export', 'tools/dev/check-platform-independence.ps1') {
    param($log)
    $ps = if ($onWindows) { 'powershell' } else { 'pwsh' }
    Invoke-Logged $log $ps @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', (Join-Path $PSScriptRoot 'check-platform-independence.ps1'))
}

Add-Step 'deps-inventory' @('src/Cargo.lock', 'src/Cargo.toml', 'src/crates', 'src/app/src-tauri/Cargo.toml', 'tests/Cargo.toml', 'tools/dev/net-check/Cargo.toml', 'tools/dev/remote-cli/Cargo.toml', 'src/app/ui/package.json', 'src/app/ui/pnpm-lock.yaml', 'THIRD-PARTY-NOTICES.md', 'tools/dev/deps-inventory.mjs') {
    param($log) Invoke-Logged $log 'node' @((Join-Path $PSScriptRoot 'deps-inventory.mjs'), '--check')
}

Add-Step 'rust-fmt' @('src', 'tests', 'tools/dev/net-check', 'tools/dev/remote-cli', 'rustfmt.toml') {
    param($log) Invoke-Logged $log 'cargo' @('fmt', '--all', '--manifest-path', $manifest, '--check')
}

Add-Step 'cargo-deny' @('src/Cargo.lock', 'src/Cargo.toml', 'src/deny.toml', 'src/crates', 'src/app/src-tauri/Cargo.toml', 'tests/Cargo.toml', 'tools/dev/net-check/Cargo.toml', 'tools/dev/remote-cli/Cargo.toml') {
    param($log) Invoke-Logged $log 'cargo' @('deny', '--manifest-path', $manifest, '--locked', '--config', (Join-Path $repo 'src\deny.toml'), 'check', 'licenses', 'bans', 'sources')
} -Modes @('full', 'ci') -Skip {
    & cargo deny --version 2>$null | Out-Null
    if ($LASTEXITCODE -ne 0) {
        if ($Mode -eq 'ci') { throw 'CI 里必须有 cargo-deny' }
        return '没有安装 cargo-deny（cargo install --locked cargo-deny），由自动构建检查'
    }
    return $null
}

Add-Step 'rust-clippy' (@('src', 'tests', 'tools/dev/net-check', 'tools/dev/remote-cli') + $uiAll) {
    param($log) Invoke-Logged $log 'cargo' @('clippy', '--manifest-path', $manifest, '--workspace', '--all-targets', '--locked', '--', '-D', 'warnings')
} -Modes @('full', 'ci')

# 测试版配置（remote-debug）下的外壳。工作区里其他包在两种配置下完全相同，上一步已经查过
Add-Step 'rust-clippy-remote' (@('src', 'tests', 'tools/dev/net-check', 'tools/dev/remote-cli') + $uiAll) {
    param($log) Invoke-Logged $log 'cargo' @('clippy', '--manifest-path', $manifest, '-p', 'shimmer', '--features', 'remote-debug', '--all-targets', '--locked', '--', '-D', 'warnings')
} -Modes @('full', 'ci')

# Rust 测试：quick 档按包，只测受影响的包；full / ci 一次测整个工作区
$rustPackages = @(Get-RustPackages)
if ($Mode -eq 'quick') {
    foreach ($p in $rustPackages) {
        $name = $p.Name
        Add-Step "rust-test:$name" $p.Inputs ([scriptblock]::Create("param(`$log) Invoke-Logged `$log 'cargo' @('test', '--manifest-path', `$manifest, '--locked', '-p', '$name')"))
    }
} else {
    Add-Step 'rust-test' (@('src', 'tests', 'tools/dev/net-check', 'tools/dev/remote-cli') + $uiAll + $rustTestData) {
        param($log)
        $testArgs = @('test', '--manifest-path', $manifest, '--workspace', '--locked')
        # 自动构建里一个测试程序失败后接着跑完其余的：macOS 只能在 GitHub 上跑，一次要看到全部失败，不然修一个才露出下一个
        if ($Mode -eq 'ci') { $testArgs += '--no-fail-fast' }
        Invoke-Logged $log 'cargo' $testArgs
    }
}

Add-Step 'rust-test-remote' (@('src', 'tests', 'tools/dev/net-check', 'tools/dev/remote-cli') + $uiAll + $rustTestData) {
    param($log) Invoke-Logged $log 'cargo' @('test', '--manifest-path', $manifest, '--locked', '-p', 'shimmer', '--features', 'remote-debug')
} -Modes @('full', 'ci')

# 发布版里搜不到远程调试（V5）。先对测试版做同样的搜索并要求全部搜到，证明搜索有效；最后留下的是发布版的程序
Add-Step 'release-clean' (@('src', 'tools/dev/check-release-clean.mjs') + $uiAll) {
    param($log)
    $check = Join-Path $PSScriptRoot 'check-release-clean.mjs'
    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $repo 'src\target' }
    $exe = Join-Path (Join-Path $target 'debug') $(if ($onWindows) { 'shimmer.exe' } else { 'shimmer' })
    Invoke-Logged $log 'node' @($check, '--deps')
    Invoke-Logged $log 'cargo' @('build', '--manifest-path', $manifest, '--locked', '-p', 'shimmer', '--features', 'remote-debug')
    Invoke-Logged $log 'node' @($check, '--exe', $exe, '--dist', (Join-Path $ui 'dist-remote'), '--expect', 'remote')
    Invoke-Logged $log 'cargo' @('build', '--manifest-path', $manifest, '--locked', '-p', 'shimmer')
    Invoke-Logged $log 'node' @($check, '--exe', $exe, '--dist', (Join-Path $ui 'dist'))
} -Modes @('full', 'ci')

# ---------- 执行 ----------
$lock = $null
if (-not $isCI) { $lock = Enter-ShimmerBuildLock -What "verify $Mode（$branch）" }
if (-not $isCI -and $env:CARGO_TARGET_DIR) { Sync-ShimmerTargetCheckout -Target $env:CARGO_TARGET_DIR -Checkout $repo }
$results = New-Object System.Collections.Generic.List[object]
$failed = $null
$started = Get-Date
try {
    foreach ($s in $steps) {
        if ($Mode -notin $s.Modes) { continue }
        if ($Only -and -not ($Only | Where-Object { $s.Name -like $_ })) { continue }
        $reason = if ($Skip | Where-Object { $s.Name -like $_ }) { '按 -Skip 参数跳过' } else { & $s.Skip }
        if ($reason) {
            $results.Add([pscustomobject]@{ 检查 = $s.Name; 结果 = '跳过'; 秒 = 0; 说明 = $reason })
            Write-Host ("{0,-28} 跳过：{1}" -f $s.Name, $reason)
            continue
        }
        $key = $null
        if ($Mode -ne 'ci') { $key = Get-InputKey $s.Name $s.Inputs }
        if ($Mode -eq 'quick' -and $cache[$s.Name] -eq $key -and (& $s.Ready)) {
            $results.Add([pscustomobject]@{ 检查 = $s.Name; 结果 = '缓存命中'; 秒 = 0; 说明 = '' })
            Write-Host ("{0,-28} 缓存命中" -f $s.Name)
            continue
        }
        $log = Join-Path $logDir (($s.Name -replace '[^A-Za-z0-9._-]', '_') + '.log')
        $sw = [Diagnostics.Stopwatch]::StartNew()
        if ($ShowOutput) { Write-Host "::group::$($s.Name)" }
        try {
            & $s.Run $log
            $ok = $true
        } catch {
            $ok = $false
            $message = $_.Exception.Message
        }
        if ($ShowOutput) { Write-Host '::endgroup::' }
        $secs = [math]::Round($sw.Elapsed.TotalSeconds, 1)
        if ($ok) {
            if ($key) { $cache[$s.Name] = $key; Save-Cache }
            # full 档一次测完整个工作区后，各包的 quick 缓存也算通过
            if ($s.Name -eq 'rust-test' -and $Mode -eq 'full') {
                foreach ($p in $rustPackages) { $cache["rust-test:$($p.Name)"] = Get-InputKey "rust-test:$($p.Name)" $p.Inputs }
                Save-Cache
            }
            $results.Add([pscustomobject]@{ 检查 = $s.Name; 结果 = '通过'; 秒 = $secs; 说明 = '' })
            Write-Host ("{0,-28} 通过（{1} 秒）" -f $s.Name, $secs)
        } else {
            $cache.Remove($s.Name); Save-Cache
            $results.Add([pscustomobject]@{ 检查 = $s.Name; 结果 = '失败'; 秒 = $secs; 说明 = $message })
            Write-Host ("{0,-28} 失败（{1} 秒）：{2}" -f $s.Name, $secs, $message)
            if (-not $ShowOutput -and (Test-Path $log)) {
                Write-Host "---- $log 的最后 60 行 ----"
                Get-Content $log -Tail 60 -Encoding utf8 | ForEach-Object { Write-Host $_ }
            }
            $failed = $s.Name
            break
        }
    }
} finally {
    Exit-ShimmerBuildLock $lock
}

$total = [math]::Round(((Get-Date) - $started).TotalSeconds, 1)
$summary = [ordered]@{ mode = $Mode; branch = $branch; seconds = $total; failed = $failed; steps = $results }
[IO.File]::WriteAllText((Join-Path $logDir 'summary.json'), ($summary | ConvertTo-Json -Depth 4), [Text.UTF8Encoding]::new($false))
if ($failed) {
    Write-Host "验证失败（$Mode，$total 秒）：$failed。日志：$logDir"
    exit 1
}
# 一个检查都没轮到（-Only 写错了名字，或者把几个名字连成了一个字符串）不能算通过
if ($results.Count -eq 0) {
    Write-Host "验证失败（$Mode）：没有任何检查被选中。-Only 是 '$($Only -join "', '")'；可用的名字：$(($steps | ForEach-Object { $_.Name }) -join '、')"
    exit 1
}
Write-Host "验证通过（$Mode，$total 秒）。日志：$logDir"
