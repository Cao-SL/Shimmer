<#
.SYNOPSIS
  临时排查用（CORE-20261216-02）：GitHub 的 Windows 机器上，shimmer-core 的单元测试程序偶尔以 0xc0000005 退出。
.DESCRIPTION
  把测试程序按几种方式各跑很多遍，统计哪种方式会崩、崩的时候哪些测试还没跑完；
  机器上有调试器时，再在调试器下重跑，把出事那一刻的调用栈打出来。
  结果写到 OutDir 下的 summary.txt、stacks.txt，在自动构建里另外发成注解（任务日志要登录才能看）。
  这个脚本只读不改：不改测试、不改产品代码。查清以后连同 crash-diag.yml 一起删掉。
  用法：crash-diag.ps1 [-Rounds 25] [-Exe <已编译好的测试程序>] [-OutDir <目录>] [-MinutesPerSet 8]
#>
param(
    [int]$Rounds = 25,
    [string]$Exe,
    [string]$OutDir,
    [int]$MinutesPerSet = 8
)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$OutputEncoding = [Text.UTF8Encoding]::new($false)
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..\..')).Path
$onCI = $env:GITHUB_ACTIONS -eq 'true'
if (-not $OutDir) {
    if (-not $onCI) { throw '本机运行要给 -OutDir（放在 .tmp\<ChangeId>\<RunId>\ 下）' }
    $OutDir = Join-Path $env:RUNNER_TEMP 'crash-diag'
}
New-Item -ItemType Directory -Force $OutDir | Out-Null
$OutDir = (Resolve-Path $OutDir).Path
$pkg = Join-Path $repo 'src\crates\shimmer-core'

if (-not $Exe) {
    $built = cargo test --manifest-path (Join-Path $repo 'src\Cargo.toml') --locked -p shimmer-core --lib --no-run --message-format=json
    if ($LASTEXITCODE -ne 0) { throw "测试程序编译失败（退出码 $LASTEXITCODE）" }
    $Exe = $built | Where-Object { $_ -like '{*"executable":"*' } |
        ForEach-Object { ($_ | ConvertFrom-Json).executable } | Where-Object { $_ } | Select-Object -Last 1
    if (-not $Exe) { throw '没找到编译出来的测试程序' }
}
$Exe = (Resolve-Path $Exe).Path

# 跑一遍测试程序，返回退出码和输出的各行
function Invoke-Tests([string[]]$Opts) {
    $old = $ErrorActionPreference
    $ErrorActionPreference = 'Continue' # 测试程序往错误流写东西不算脚本出错
    Push-Location $pkg
    try {
        $lines = & $Exe @Opts 2>&1 | ForEach-Object { "$_" }
        return [pscustomobject]@{ Code = $LASTEXITCODE; Lines = @($lines) }
    } finally {
        Pop-Location
        $ErrorActionPreference = $old
    }
}
function Format-Code([int]$Code) { '0x{0:x8}' -f [BitConverter]::ToUInt32([BitConverter]::GetBytes($Code), 0) }
function Get-Names([string[]]$Opts) {
    (Invoke-Tests (@('--list') + $Opts)).Lines | ForEach-Object { if ($_ -match '^(.+): test$') { $Matches[1] } }
}

$gpuNames = @('gpu', '设备丢失') # 名字里带这两个词的测试会创建显卡设备
$skipGpu = $gpuNames | ForEach-Object { '--skip'; $_ }
$sets = @(
    @{ Name = 'A 全部测试，默认并行'; Opts = @() },
    @{ Name = 'B 全部测试，一次只跑一个'; Opts = @('--test-threads=1') },
    @{ Name = 'C 只跑会创建显卡设备的测试，默认并行'; Opts = $gpuNames },
    @{ Name = 'D 不跑会创建显卡设备的测试，默认并行'; Opts = $skipGpu }
)

$summary = New-Object System.Collections.Generic.List[string]
$summary.Add("测试程序：$(Split-Path $Exe -Leaf)；处理器 $([Environment]::ProcessorCount) 个；$([Environment]::OSVersion.VersionString)；每种方式最多 $Rounds 遍、$MinutesPerSet 分钟")
$crashSets = @()
foreach ($set in $sets) {
    $names = @(Get-Names $set.Opts)
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $ran = 0; $crashed = 0; $failed = 0; $details = @()
    for ($i = 1; $i -le $Rounds -and $clock.Elapsed.TotalMinutes -lt $MinutesPerSet; $i++) {
        $r = Invoke-Tests $set.Opts
        $ran++
        if ($r.Code -eq 0) { continue }
        $finished = @($r.Lines | ForEach-Object { if ($_ -match '^test (.+) \.\.\. ') { $Matches[1] } })
        $left = @($names | Where-Object { $_ -notin $finished })
        if ($r.Code -eq 101) {
            $failed++
            $bad = @($r.Lines | Where-Object { $_ -match '\.\.\. FAILED|panicked' } | Select-Object -First 6)
            $details += "  第 $i 遍：有测试没通过（退出码 101）：$($bad -join ' | ')"
        } else {
            $crashed++
            $details += "  第 $i 遍：崩溃，退出码 $(Format-Code $r.Code)；跑完 $($finished.Count) 个，没跑完 $($left.Count) 个：$($left -join '、')"
        }
        $r.Lines | Set-Content -Encoding utf8 (Join-Path $OutDir ("set{0}-round{1}.log" -f $set.Name.Substring(0, 1), $i))
    }
    $secs = [int]$clock.Elapsed.TotalSeconds
    $line = "$($set.Name)（$($names.Count) 个测试）：跑了 $ran 遍，崩溃 $crashed 遍，测试没通过 $failed 遍，共 $secs 秒"
    Write-Host $line
    $summary.Add($line)
    $details | ForEach-Object { Write-Host $_; $summary.Add($_) }
    if ($crashed) { $crashSets += , $set }
}

# 在调试器下重跑会崩的方式，抓出事那一刻的调用栈
$stacks = Join-Path $OutDir 'stacks.txt'
$cdb = if (${env:ProgramFiles(x86)}) { Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\Debuggers\x64\cdb.exe' }
if (-not $crashSets) {
    $summary.Add('调用栈：这一轮没有崩溃，没有可抓的')
} elseif (-not $cdb -or -not (Test-Path $cdb)) {
    $summary.Add('调用栈：机器上没有调试器（cdb.exe），没抓')
} else { try {
    $env:_NO_DEBUG_HEAP = '1' # 调试器下默认换成调试用的堆，会改变程序的行为
    $caught = 0
    $nul = Join-Path $OutDir 'empty.txt'
    Set-Content -Path $nul -Value '' -NoNewline
    foreach ($set in $crashSets) {
        $clock = [Diagnostics.Stopwatch]::StartNew()
        $tries = 0
        while ($caught -lt 2 -and $tries -lt ($Rounds * 2) -and $clock.Elapsed.TotalMinutes -lt $MinutesPerSet) {
            $tries++
            $one = Join-Path $OutDir "cdb-$tries.txt"
            # -g -G：启动和退出时不停；程序正常结束时调试器跟着结束，出访问冲突时停下来执行 -c 里的命令
            $cmd = '.lastevent;.echo ----CRASH-THREAD;kn 60;.echo ----OTHER-THREADS;~*kn 14;q'
            $argLine = '-g -G -lines -y "{0}" -c "{1}" "{2}" {3}' -f (Split-Path $Exe), $cmd, $Exe, ($set.Opts -join ' ')
            $p = Start-Process -FilePath $cdb -ArgumentList $argLine -WorkingDirectory $pkg -NoNewWindow -PassThru `
                -RedirectStandardOutput $one -RedirectStandardInput $nul
            if (-not $p.WaitForExit(180000)) { Stop-Process -Id $p.Id -Force; $p.WaitForExit() }
            $text = Get-Content $one -Encoding utf8
            if ($text -match 'Access violation|c0000005|----CRASH-THREAD') {
                $caught++
                Add-Content -Path $stacks -Encoding utf8 -Value "==== $($set.Name)，调试器下第 $tries 遍 ===="
                $from = ($text | Select-String -Pattern 'Access violation|c0000005|----CRASH-THREAD' | Select-Object -First 1).LineNumber
                Add-Content -Path $stacks -Encoding utf8 -Value ($text | Select-Object -Skip ([Math]::Max(0, $from - 6)))
            }
            Remove-Item $one
        }
        $summary.Add("调用栈：$($set.Name) 在调试器下跑了 $tries 遍，抓到 $caught 次")
        if ($caught -ge 2) { break }
    }
} catch { $summary.Add("调用栈：抓取时出错：$($_.Exception.Message)") } }

$summary | Set-Content -Encoding utf8 (Join-Path $OutDir 'summary.txt')
Write-Host "结果在 $OutDir"
if (Test-Path $stacks) { Get-Content $stacks -Encoding utf8 | ForEach-Object { Write-Host $_ } }
if ($onCI) {
    $annotate = Join-Path $PSScriptRoot 'annotate.mjs'
    node $annotate notice '崩溃排查：统计' (Join-Path $OutDir 'summary.txt') 4
    if (Test-Path $stacks) { node $annotate warning '崩溃排查：调用栈' $stacks 8 }
}
exit 0
