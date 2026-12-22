<#
.SYNOPSIS
  临时排查用（CORE-20261216-02）：GitHub 的 Windows 机器上，shimmer-core 的单元测试程序偶尔以 0xc0000005 退出。
.DESCRIPTION
  第一版在一台机器上把测试程序按四种方式各跑 40 遍（共 160 遍），一次都没崩；两次崩溃都出在产品构建里、
  一台新机器第一次跑的时候。所以这一版改成：开很多台新机器，每台照产品构建原样跑一遍验证，
  事先让系统在程序崩溃时留下转储文件，崩了就用调试器把出事那一刻的调用栈读出来。
  只在自动构建里用（要改系统的崩溃转储设置，本机不许跑）。不改测试、不改产品代码。查清以后连同 crash-diag.yml 一起删掉。
  用法：
    crash-diag.ps1 -Mode prepare    设置崩溃转储
    crash-diag.ps1 -Mode selftest   用一个故意崩溃的小程序检查"留转储、读调用栈"这条路通不通
    crash-diag.ps1 -Mode dumps -Label <样本名>   验证失败以后读转储里的调用栈，发成注解
    crash-diag.ps1 -Mode stress [-Rounds 40]     在一台机器上反复跑会建显卡设备的测试，每遍之前清掉系统的着色器缓存
#>
param(
    [Parameter(Mandatory)][ValidateSet('prepare', 'selftest', 'dumps', 'stress')][string]$Mode,
    [string]$Label = '',
    [int]$Rounds = 40,
    [int]$MinutesPerSet = 9
)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true') { throw '这个脚本只在自动构建里用：它要改系统的崩溃转储设置' }
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$dumps = Join-Path $env:RUNNER_TEMP 'dumps'
$annotate = Join-Path $PSScriptRoot 'annotate.mjs'
$cdb = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\Debuggers\x64\cdb.exe'

# 用调试器读一份转储：出事的原因、出事线程的调用栈、其他线程的调用栈
function Read-Dump([string]$File) {
    $old = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $text = @(& $cdb -z $File -lines -c '.lastevent;.ecxr;.echo ----CRASH-THREAD;kn 60;.echo ----OTHER-THREADS;~*kn 14;q' 2>&1 | ForEach-Object { "$_" })
    } finally { $ErrorActionPreference = $old }
    $from = 0
    for ($i = 0; $i -lt $text.Count; $i++) { if ($text[$i] -match 'Last event|----CRASH-THREAD') { $from = $i; break } }
    return @($text | Select-Object -Skip $from)
}

if ($Mode -eq 'prepare') {
    New-Item -ItemType Directory -Force $dumps | Out-Null
    $key = 'HKLM:\SOFTWARE\Microsoft\Windows\Windows Error Reporting\LocalDumps'
    New-Item -Path $key -Force | Out-Null
    Set-ItemProperty -Path $key -Name DumpFolder -Value $dumps -Type ExpandString
    Set-ItemProperty -Path $key -Name DumpType -Value 1 -Type DWord # 1 是小转储，带各线程的调用栈
    Set-ItemProperty -Path $key -Name DumpCount -Value 10 -Type DWord
    $svc = Get-Service WerSvc
    Write-Host "错误报告服务：$($svc.Status)，启动方式 $($svc.StartType)"
    if ($svc.StartType -eq 'Disabled') { Set-Service WerSvc -StartupType Manual; Write-Host '已改成手动启动' }
    $wer = Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows\Windows Error Reporting'
    Write-Host "错误报告总开关 Disabled=$($wer.Disabled)；调试器 cdb.exe $(if (Test-Path $cdb) { '有' } else { '没有' })"
    exit 0
}

if ($Mode -eq 'selftest') {
    $dir = Join-Path $env:RUNNER_TEMP 'crash-selftest'
    New-Item -ItemType Directory -Force $dir | Out-Null
    Set-Content -Path (Join-Path $dir 'crash.rs') -Encoding ascii -Value @'
fn poke(at: usize) {
    unsafe { std::ptr::write_volatile(at as *mut u32, 1) }
}
fn main() {
    std::thread::spawn(|| poke(8)).join().unwrap();
}
'@
    $exe = Join-Path $dir 'crash-selftest.exe'
    rustc -g -o $exe (Join-Path $dir 'crash.rs')
    if ($LASTEXITCODE -ne 0) { throw '自检用的小程序编译失败' }
    & $exe
    $code = '0x{0:x8}' -f [BitConverter]::ToUInt32([BitConverter]::GetBytes([int]$LASTEXITCODE), 0)
    $found = $null
    for ($i = 0; $i -lt 30 -and -not $found; $i++) {
        Start-Sleep -Seconds 1
        $found = Get-ChildItem $dumps -Filter 'crash-selftest*.dmp' -ErrorAction SilentlyContinue | Select-Object -First 1
    }
    $out = Join-Path $dir 'selftest.txt'
    $hasDump = if ($found) { "有（$([int]($found.Length / 1KB)) KB）" } else { '没有出现' }
    $hasCdb = if (Test-Path $cdb) { '有' } else { '没有' }
    $lines = @("自检：故意崩溃的小程序退出码 $code；转储文件 $hasDump；调试器 cdb.exe $hasCdb")
    if ($found -and (Test-Path $cdb)) { $lines += Read-Dump $found.FullName | Select-Object -First 30 }
    $lines | Set-Content -Encoding utf8 $out
    $lines | ForEach-Object { Write-Host $_ }
    if ($found) { Remove-Item $found.FullName }
    node $annotate notice '崩溃排查：自检' $out 2
    exit 0
}

if ($Mode -eq 'stress') {
    # 第二版查到：崩在微软的软件渲染器（d3d10warp.dll）给着色器做即时编译的线程里，当时有三个测试同时在用各自的显卡设备。
    # 同一台机器上反复跑不崩，推断是系统把编译结果缓存了。这里每遍之前清掉缓存，比较"几个测试同时跑"和"一个一个跑"。
    $repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..\..')).Path
    $pkg = Join-Path $repo 'src\crates\shimmer-core'
    $built = cargo test --manifest-path (Join-Path $repo 'src\Cargo.toml') --locked -p shimmer-core --lib --no-run --message-format=json
    if ($LASTEXITCODE -ne 0) { throw "测试程序编译失败（退出码 $LASTEXITCODE）" }
    $exe = $built | Where-Object { $_ -like '{*"executable":"*' } |
        ForEach-Object { ($_ | ConvertFrom-Json).executable } | Where-Object { $_ } | Select-Object -Last 1
    if (-not $exe) { throw '没找到编译出来的测试程序' }
    $cache = Join-Path $env:LOCALAPPDATA 'D3DSCache'
    function Get-CacheSize {
        if (-not (Test-Path $cache)) { return -1 }
        return [int]((Get-ChildItem $cache -Recurse -File -ErrorAction SilentlyContinue | Measure-Object Length -Sum).Sum / 1KB)
    }
    function Invoke-Tests([string[]]$Opts) {
        $old = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        Push-Location $pkg
        try {
            $lines = & $exe @Opts 2>&1 | ForEach-Object { "$_" }
            return [pscustomobject]@{ Code = $LASTEXITCODE; Lines = @($lines) }
        } finally { Pop-Location; $ErrorActionPreference = $old }
    }
    $gpu = @('gpu', '设备丢失') # 名字里带这两个词的测试会创建显卡设备
    $sets = @(
        @{ Name = 'A 建显卡设备的测试同时跑，每遍先清缓存'; Opts = $gpu; Clear = $true },
        @{ Name = 'B 建显卡设备的测试一个一个跑，每遍先清缓存'; Opts = $gpu + '--test-threads=1'; Clear = $true },
        @{ Name = 'C 建显卡设备的测试同时跑，不清缓存（对照）'; Opts = $gpu; Clear = $false }
    )
    $hasCache = if (Test-Path $cache) { '有' } else { '没有' }
    $summary = @("处理器 $([Environment]::ProcessorCount) 个；着色器缓存目录 $hasCache，开始时 $(Get-CacheSize) KB；每种方式最多 $Rounds 遍、$MinutesPerSet 分钟")
    foreach ($set in $sets) {
        $names = @((Invoke-Tests (@('--list') + $set.Opts)).Lines | ForEach-Object { if ($_ -match '^(.+): test$') { $Matches[1] } })
        $clock = [Diagnostics.Stopwatch]::StartNew()
        $ran = 0; $crashed = 0; $failed = 0; $cleared = 0; $details = @()
        for ($i = 1; $i -le $Rounds -and $clock.Elapsed.TotalMinutes -lt $MinutesPerSet; $i++) {
            if ($set.Clear -and (Test-Path $cache)) {
                Get-ChildItem $cache -Recurse -File -ErrorAction SilentlyContinue | Remove-Item -Force -ErrorAction SilentlyContinue
                if ((Get-CacheSize) -le 0) { $cleared++ }
            }
            $r = Invoke-Tests $set.Opts
            $ran++
            if ($r.Code -eq 0) { continue }
            $finished = @($r.Lines | ForEach-Object { if ($_ -match '^test (.+) \.\.\. ') { $Matches[1] } })
            $left = @($names | Where-Object { $_ -notin $finished })
            if ($r.Code -eq 101) {
                $failed++
                $details += "  第 $i 遍：有测试没通过"
            } else {
                $crashed++
                $hex = '0x{0:x8}' -f [BitConverter]::ToUInt32([BitConverter]::GetBytes([int]$r.Code), 0)
                $details += "  第 $i 遍：崩溃 $hex；没跑完：$($left -join '、')"
            }
        }
        $summary += "$($set.Name)（$($names.Count) 个测试）：跑了 $ran 遍，崩溃 $crashed 遍，测试没通过 $failed 遍，清空缓存成功 $cleared 遍，共 $([int]$clock.Elapsed.TotalSeconds) 秒；结束时缓存 $(Get-CacheSize) KB"
        $summary += @($details | Select-Object -First 12)
    }
    # 崩溃时系统留下的转储：每份只取出事的位置，看是不是同一个地方
    $files = @(Get-ChildItem $dumps -Filter *.dmp -ErrorAction SilentlyContinue | Sort-Object LastWriteTime)
    $summary += "转储文件 $($files.Count) 个"
    if ($files -and (Test-Path $cdb)) {
        foreach ($f in ($files | Select-Object -First 6)) {
            $summary += "==== $($f.Name) ===="
            $summary += @(Read-Dump $f.FullName | Where-Object { $_ -match '^0[0-9a-f] |Last event|d3d10warp!|----' } | Select-Object -First 12)
        }
    }
    $out = Join-Path $env:RUNNER_TEMP 'crash-stress.txt'
    $summary | Set-Content -Encoding utf8 $out
    $summary | ForEach-Object { Write-Host $_ }
    node $annotate notice '崩溃排查：清缓存反复跑' $out 6
    exit 0
}

# dumps：验证失败以后
$files = @(Get-ChildItem $dumps -Filter *.dmp -ErrorAction SilentlyContinue | Sort-Object LastWriteTime)
$out = Join-Path $env:RUNNER_TEMP 'crash-stacks.txt'
$lines = @("$Label：验证失败；转储文件 $($files.Count) 个：$(($files | ForEach-Object { $_.Name }) -join '、')")
if ($files -and (Test-Path $cdb)) {
    foreach ($f in ($files | Select-Object -First 2)) {
        $lines += "==== $($f.Name) ===="
        $lines += Read-Dump $f.FullName
    }
} elseif ($files) {
    $lines += '机器上没有调试器（cdb.exe），读不了调用栈'
}
$lines | Set-Content -Encoding utf8 $out
$lines | ForEach-Object { Write-Host $_ }
node $annotate warning "崩溃排查：调用栈（$Label）" $out 8
exit 0
