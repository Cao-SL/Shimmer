<#
.SYNOPSIS
  治理脚本的测试矩阵（DOC-20261216-03 计划第 8 节：N1～N7、C1～C3、F1～F10）。

.DESCRIPTION
  在 .tmp\<ChangeId>\<RunId>\ 下建立：
    remote.git  本地裸仓库，充当远程；
    a           仓库当前内容（已跟踪和未忽略的文件）的副本，本地开发者；
    b           remote.git 的第二个克隆，另一位开发者。
  所有改动只发生在这个临时目录里；最后一条 N7 对真实仓库只读运行 Test-Governance.ps1。
  临时仓库只在本地配置测试用的提交身份（noreply 地址），不改全局 git 配置。
  返回 0 表示全部通过。本文件必须保存为 UTF-8 with BOM。

.EXAMPLE
  powershell -NoProfile -ExecutionPolicy Bypass -File tools\governance\tests\Run-GovernanceTests.ps1
#>
[CmdletBinding()]
param(
    [string]$ChangeId = 'DOC-20261216-03',
    [string]$RunId = (Get-Date).ToString('yyyyMMdd-HHmmss'),
    # 不对真实仓库运行 N7（例如真实仓库正处于中间状态时）
    [switch]$SkipRealRepo
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$govDir = Split-Path -Parent $PSScriptRoot
$realRoot = (Resolve-Path (Join-Path (Join-Path $govDir '..') '..')).Path
. (Join-Path $govDir 'GovernanceCommon.ps1')

$runDir = Join-GovPath $realRoot @('.tmp', $ChangeId, $RunId)
if (Test-Path -LiteralPath $runDir) { throw "运行目录已存在：$runDir" }
New-Item -ItemType Directory -Path $runDir | Out-Null
$remote = Join-Path $runDir 'remote.git'
$repoA = Join-Path $runDir 'a'
$repoB = Join-Path $runDir 'b'

$today = (Get-Date).ToString('yyyy-MM-dd')
$ymd = (Get-Date).ToString('yyyyMMdd')

$results = New-Object 'System.Collections.Generic.List[object]'
$log = New-Object 'System.Collections.Generic.List[string]'

function Write-Log([string]$Text) { $log.Add($Text); Write-Output $Text }

function Add-Result([string]$Case, [bool]$Ok, [string]$Note) {
    $results.Add([pscustomobject]@{ Case = $Case; Ok = $Ok; Note = $Note })
    $mark = '[通过]'
    if (-not $Ok) { $mark = '[失败]' }
    Write-Log "$mark $Case $Note"
}

function Test-Case([string]$Case, [scriptblock]$Body) {
    try {
        $r = & $Body
        $fails = @($r | Where-Object { $_ -is [string] -and $_.StartsWith('FAIL:') })
        if ($fails.Count -eq 0) { Add-Result $Case $true '' }
        else { Add-Result $Case $false (($fails | ForEach-Object { $_.Substring(5) }) -join '；') }
    }
    catch {
        Add-Result $Case $false "异常：$($_.Exception.Message)"
    }
}

function Assert([bool]$Cond, [string]$Message) {
    if (-not $Cond) { return "FAIL:$Message" }
}

function Git([string]$Repo, [string[]]$GitArgs) {
    $r = Invoke-GovGit $Repo $GitArgs
    if ($r.Code -ne 0) { throw "git $($GitArgs -join ' ') 失败（$($r.Code)）：$($r.Err.Trim())" }
    return $r.Out
}

# 在进程内运行某个仓库副本里的治理脚本，收集输出、警告和异常
function Invoke-Gov([string]$Repo, [string]$Script, [hashtable]$Params) {
    $path = Join-GovPath $Repo @('tools', 'governance', $Script)
    $global:LASTEXITCODE = 0
    $lines = New-Object 'System.Collections.Generic.List[string]'
    $threw = $false
    try {
        & $path @Params *>&1 | ForEach-Object { $lines.Add([string]$_) }
    }
    catch {
        $threw = $true
        $lines.Add([string]$_.Exception.Message)
    }
    $code = $global:LASTEXITCODE
    if ($threw) { $code = 1 }
    $text = $lines -join "`n"
    $log.Add("  > $Script $(($Params.GetEnumerator() | ForEach-Object { "-$($_.Key) $($_.Value)" }) -join ' ') → $code")
    return [pscustomobject]@{ Code = $code; Threw = $threw; Text = $text }
}

function Get-Row([string]$Repo, [string]$Id) {
    $c = Get-GovContext $Repo
    return @((Get-GovIndex $c).Rows | Where-Object { $_.Id -eq $Id }) | Select-Object -First 1
}

function Get-PlanFile([string]$Repo, [string]$Name) {
    return Join-GovPath $Repo @('docs', '06-开发计划', $Name)
}

function Get-FileHashText([string]$Path) {
    return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash
}

function Set-HeaderStatus([string]$Path, [string]$Status) {
    $t = Read-GovText $Path
    $t = [regex]::Replace($t, '(?m)^(>\s*当前状态：).*?(<br>)?$', '${1}' + $Status + '${2}')
    Write-GovText $Path $t
}

function Get-IdFromOutput([string]$Text) {
    $m = [regex]::Match($Text, 'ChangeId：([A-Z][A-Z0-9]+-\d{8}-\d{2})')
    if ($m.Success) { return $m.Groups[1].Value }
    return $null
}

# ---------------- 准备临时仓库 ----------------
Write-Log "运行目录：.tmp/$ChangeId/$RunId"
[void](Git $runDir @('init', '--quiet', '--bare', '-b', 'main', $remote))
[void](Git $runDir @('init', '--quiet', '-b', 'main', $repoA))

$files = @(Split-GovLines (Git $realRoot @('ls-files', '--cached', '--others', '--exclude-standard')) | Where-Object { $_ })
$copied = 0
foreach ($f in $files) {
    $src = Join-Path $realRoot $f
    if (-not (Test-Path -LiteralPath $src -PathType Leaf)) { continue }
    $dst = Join-Path $repoA $f
    $dir = Split-Path -Parent $dst
    if (-not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Path $dir -Force | Out-Null }
    [System.IO.File]::Copy($src, $dst)
    $copied++
}
Write-Log "已复制 $copied 个文件到临时仓库 a"

foreach ($r in @($repoA)) {
    [void](Git $r @('config', 'user.name', 'gov-test'))
    [void](Git $r @('config', 'user.email', 'gov-test@users.noreply.github.com'))
}
[void](Git $repoA @('add', '--', '.'))
[void](Git $repoA @('commit', '--quiet', '-m', 'sandbox baseline'))
[void](Git $repoA @('remote', 'add', 'origin', $remote))
[void](Git $repoA @('push', '--quiet', '-u', 'origin', 'main'))
[void](Git $runDir @('clone', '--quiet', $remote, $repoB))
[void](Git $repoB @('config', 'user.name', 'gov-test-b'))
[void](Git $repoB @('config', 'user.email', 'gov-test-b@users.noreply.github.com'))

$ctxA = Get-GovContext $repoA
$idx = $ctxA.IndexPath

# ---------------- F10 模块代号 ----------------
Test-Case 'F10 模块代号恰好是第 1 节表格里的 10 个' {
    $expected = @('DOC', 'ARCH', 'CORE', 'ML', 'AGENT', 'UI', 'IO', 'EVAL', 'BUILD', 'PROTO')
    $got = @(Get-GovModuleCodes $ctxA)
    Assert ($got.Count -eq 10) "读到 $($got.Count) 个：$($got -join ',')"
    Assert ((@(Compare-Object $expected $got)).Count -eq 0) "代号不一致：$($got -join ',')"
}

# ---------------- F9（脚本部分） ----------------
Test-Case 'F9a .ps1 带 BOM 且 PowerShell 5.1 解析无错误' {
    $ps1 = @(Get-ChildItem -LiteralPath $govDir -Recurse -File -Filter *.ps1)
    Assert ($ps1.Count -ge 4) "只找到 $($ps1.Count) 个 .ps1"
    foreach ($p in $ps1) {
        $b = [System.IO.File]::ReadAllBytes($p.FullName)
        Assert ($b.Length -ge 3 -and $b[0] -eq 0xEF -and $b[1] -eq 0xBB -and $b[2] -eq 0xBF) "$($p.Name) 没有 BOM"
        $errs = $null
        [void][System.Management.Automation.Language.Parser]::ParseFile($p.FullName, [ref]$null, [ref]$errs)
        Assert (@($errs).Count -eq 0) "$($p.Name) 有 $(@($errs).Count) 个解析错误"
    }
    Assert ($PSVersionTable.PSVersion.Major -eq 5) "当前 PowerShell 版本是 $($PSVersionTable.PSVersion)，不是 5.1"
}

# ---------------- C1 远程 main 已登记的编号 ----------------
$idC1 = $null
Test-Case 'C1 另一克隆已在 origin/main 登记 CORE-今天-01，本地分配跳过 01' {
    $rb = Invoke-Gov $repoB 'New-Change.ps1' @{ Module = 'CORE'; Title = '另一位开发者的需求'; Date = $today }
    Assert ($rb.Code -eq 0) "b 建号失败：$($rb.Text)"
    Assert ((Get-IdFromOutput $rb.Text) -eq "CORE-$ymd-01") "b 拿到的不是 01：$(Get-IdFromOutput $rb.Text)"
    [void](Git $repoB @('add', '--', 'docs'))
    [void](Git $repoB @('commit', '--quiet', '-m', "[CORE-$ymd-01] sandbox"))
    [void](Git $repoB @('push', '--quiet', 'origin', 'main'))
    $ra = Invoke-Gov $repoA 'New-Change.ps1' @{ Module = 'CORE'; Title = '默认需求'; Date = $today }
    Assert ($ra.Code -eq 0) "a 建号失败：$($ra.Text)"
    $script:idC1 = Get-IdFromOutput $ra.Text
    Assert ($script:idC1 -eq "CORE-$ymd-02") "a 拿到 $($script:idC1)，应为 CORE-$ymd-02"
}

# ---------------- N2 默认生成需求计划 ----------------
Test-Case 'N2 默认参数生成 _需求计划.md，索引 8 列、状态待确认' {
    $name = "${ymd}_CORE-02_默认需求_需求计划.md"
    Assert (Test-Path -LiteralPath (Get-PlanFile $repoA $name)) "没有生成 $name"
    $row = Get-Row $repoA "CORE-$ymd-02"
    Assert ($null -ne $row) '索引没有这一行'
    if ($null -ne $row) {
        Assert ($row.Parts.Count -eq 10) "列数 $($row.Parts.Count - 2)"
        Assert ($row.Parts[5].Trim() -eq '待确认') "状态是 $($row.Parts[5].Trim())"
        Assert ($row.Parts[7].Trim() -eq "[计划](06-开发计划/$name)") "计划列是 $($row.Parts[7].Trim())"
        Assert ($row.Parts[8].Trim() -eq '无') 'Review 列不是「无」'
    }
}

# ---------------- C2 只推送了分支的编号 ----------------
Test-Case 'C2 另一克隆只推送分支 CORE-今天-03（未合入 main），本地分配跳过 03' {
    [void](Git $repoB @('switch', '--quiet', '-c', "CORE-$ymd-03"))
    [void](Git $repoB @('push', '--quiet', 'origin', "CORE-$ymd-03"))
    [void](Git $repoB @('switch', '--quiet', 'main'))
    $ra = Invoke-Gov $repoA 'New-Change.ps1' @{ Module = 'CORE'; Title = '跳过分支编号'; Date = $today }
    Assert ($ra.Code -eq 0) "a 建号失败：$($ra.Text)"
    $id = Get-IdFromOutput $ra.Text
    Assert ($id -eq "CORE-$ymd-04") "a 拿到 $id，应为 CORE-$ymd-04"
}

# ---------------- C3 远程不可达 ----------------
Test-Case 'C3 远程不可达时停止并提示 -Offline；加 -Offline 后继续并警告' {
    [void](Git $repoA @('remote', 'set-url', 'origin', (Join-Path $runDir 'missing.git')))
    $before = Get-FileHashText $idx
    $countBefore = @(Get-ChildItem -LiteralPath $ctxA.PlanDir -File).Count
    $r1 = Invoke-Gov $repoA 'New-Change.ps1' @{ Module = 'UI'; Title = '断网测试'; Date = $today }
    Assert ($r1.Code -ne 0) '远程不可达时没有报错'
    Assert ($r1.Text.Contains('-Offline')) "报错里没有提示 -Offline：$($r1.Text)"
    Assert ((Get-FileHashText $idx) -eq $before) '报错后索引被改动了'
    Assert (@(Get-ChildItem -LiteralPath $ctxA.PlanDir -File).Count -eq $countBefore) '报错后仍生成了文件'
    $r2 = Invoke-Gov $repoA 'New-Change.ps1' @{ Module = 'UI'; Title = '断网测试'; Date = $today; Offline = $true }
    Assert ($r2.Code -eq 0) "加 -Offline 后失败：$($r2.Text)"
    Assert ($r2.Text.Contains('-Offline')) '加 -Offline 后没有警告'
    Assert ((Get-IdFromOutput $r2.Text) -eq "UI-$ymd-01") "拿到 $(Get-IdFromOutput $r2.Text)"
    [void](Git $repoA @('remote', 'set-url', 'origin', $remote))
}

# ---------------- N1 任务单 ----------------
$idTask = $null
Test-Case 'N1 -Task 生成 _任务单.md，链接写「任务单」，状态待确认' {
    $r = Invoke-Gov $repoA 'New-Change.ps1' @{ Module = 'UI'; Title = '按钮文案'; Task = $true; Date = $today }
    Assert ($r.Code -eq 0) "失败：$($r.Text)"
    $script:idTask = Get-IdFromOutput $r.Text
    $name = "${ymd}_UI-02_按钮文案_任务单.md"
    Assert ($script:idTask -eq "UI-$ymd-02") "拿到 $($script:idTask)"
    Assert (Test-Path -LiteralPath (Get-PlanFile $repoA $name)) "没有生成 $name"
    $row = Get-Row $repoA $script:idTask
    Assert ($null -ne $row -and $row.Parts.Count -eq 10) '索引行缺失或不是 8 列'
    if ($null -ne $row) {
        Assert ($row.Parts[5].Trim() -eq '待确认') "状态是 $($row.Parts[5].Trim())"
        Assert ($row.Parts[7].Trim() -eq "[任务单](06-开发计划/$name)") "计划列是 $($row.Parts[7].Trim())"
    }
}

# ---------------- N3 讨论稿 → 补建计划 ----------------
$idDisc = $null
Test-Case 'N3 -Discussion -NoPlan 后 -PlanFor：生成需求计划，索引链接和状态同步' {
    $r = Invoke-Gov $repoA 'New-Change.ps1' @{ Module = 'ARCH'; Title = '选型讨论'; Discussion = $true; NoPlan = $true; Date = $today }
    Assert ($r.Code -eq 0) "建讨论稿失败：$($r.Text)"
    $script:idDisc = Get-IdFromOutput $r.Text
    $row = Get-Row $repoA $script:idDisc
    Assert ($null -ne $row) '索引没有讨论稿这一行'
    if ($null -ne $row) {
        Assert ($row.Parts[5].Trim() -eq '讨论中') "讨论稿状态是 $($row.Parts[5].Trim())"
        Assert ($row.Parts[6].Contains('[讨论稿](')) '讨论稿列没有链接'
        Assert ($row.Parts[7].Trim() -eq '无') '计划列不是「无」'
    }
    $p = Invoke-Gov $repoA 'New-Change.ps1' @{ PlanFor = $script:idDisc }
    Assert ($p.Code -eq 0) "-PlanFor 失败：$($p.Text)"
    $seq = $script:idDisc.Substring($script:idDisc.Length - 2)
    $name = "${ymd}_ARCH-${seq}_选型讨论_需求计划.md"
    Assert (Test-Path -LiteralPath (Get-PlanFile $repoA $name)) "没有生成 $name"
    $row = Get-Row $repoA $script:idDisc
    Assert ($row.Parts[7].Trim() -eq "[计划](06-开发计划/$name)") "计划列是 $($row.Parts[7].Trim())"
    Assert ($row.Parts[5].Trim() -eq '待确认') "状态是 $($row.Parts[5].Trim())"
}

# ---------------- N4 Review ----------------
Test-Case 'N4 -ReviewFor：带证据标记和 7 项横切检查，索引加 R1，状态不变' {
    $r = Invoke-Gov $repoA 'New-Change.ps1' @{ ReviewFor = "CORE-$ymd-02" }
    Assert ($r.Code -eq 0) "失败：$($r.Text)"
    $name = "${ymd}_CORE-02_默认需求_Review报告.md"
    $path = Join-GovPath $repoA @('docs', '07-Review报告', $name)
    Assert (Test-Path -LiteralPath $path) "没有生成 $name"
    if (Test-Path -LiteralPath $path) {
        $t = Read-GovText $path
        Assert ($t.Contains('<!-- 证据开始') -and $t.Contains('<!-- 证据结束 -->')) '没有证据区块标记'
        $sec = [regex]::Match($t, '(?s)## 6\. 横切影响检查(.*?)\n## ')
        Assert $sec.Success '没有第 6 节横切影响检查'
        $rows = @([regex]::Matches($sec.Groups[1].Value, '(?m)^\| (?!项 |---)'))
        Assert ($rows.Count -eq 7) "横切检查有 $($rows.Count) 行，应为 7 行"
        foreach ($k in @('工程文件的保存和读取', '撤销重做', '旧工程兼容', 'AI 工具是否需要同步', '金样', '两个平台', '隐私')) {
            Assert ($sec.Groups[1].Value.Contains("| $k |")) "横切检查缺少「$k」"
        }
        Assert (-not $t.Contains('{{')) '还有未替换的模板变量'
    }
    $row = Get-Row $repoA "CORE-$ymd-02"
    Assert ($row.Parts[8].Trim() -eq "[R1](07-Review报告/$name)") "Review 列是 $($row.Parts[8].Trim())"
    Assert ($row.Parts[5].Trim() -eq '待确认') "状态被改成了 $($row.Parts[5].Trim())"
}

# ---------------- F2 / F3 ----------------
Test-Case 'F2 对任务单运行 -ReviewFor 报错' {
    $before = Get-FileHashText $idx
    $r = Invoke-Gov $repoA 'New-Change.ps1' @{ ReviewFor = $script:idTask }
    Assert ($r.Code -ne 0) '没有报错'
    Assert ($r.Text.Contains('任务单')) "报错没有说明是任务单：$($r.Text)"
    Assert ((Get-FileHashText $idx) -eq $before) '索引被改动了'
}
Test-Case 'F3 已有计划时 -PlanFor、已有 Review 时 -ReviewFor 都报错' {
    $before = Get-FileHashText $idx
    $r1 = Invoke-Gov $repoA 'New-Change.ps1' @{ PlanFor = $script:idDisc }
    Assert ($r1.Code -ne 0) '重复 -PlanFor 没有报错'
    $r2 = Invoke-Gov $repoA 'New-Change.ps1' @{ ReviewFor = "CORE-$ymd-02" }
    Assert ($r2.Code -ne 0) '重复 -ReviewFor 没有报错'
    Assert ($r2.Text.Contains('已存在')) "重复 -ReviewFor 的报错：$($r2.Text)"
    Assert ((Get-FileHashText $idx) -eq $before) '索引被改动了'
}

# ---------------- F1 ----------------
Test-Case 'F1 模块代号不存在、标题含非法字符：报错，不生成文件，索引不变' {
    $before = Get-FileHashText $idx
    $countBefore = @(Get-ChildItem -LiteralPath $ctxA.PlanDir -File).Count
    $r1 = Invoke-Gov $repoA 'New-Change.ps1' @{ Module = 'ZZZ'; Title = '不存在的模块'; Date = $today }
    Assert ($r1.Code -ne 0) '未登记的模块代号没有报错'
    Assert ($r1.Text.Contains('ZZZ')) "报错没有指出代号：$($r1.Text)"
    foreach ($bad in @('a/b', 'a b', 'a|b', 'a(b)')) {
        $r = Invoke-Gov $repoA 'New-Change.ps1' @{ Module = 'UI'; Title = $bad; Date = $today }
        Assert ($r.Code -ne 0) "标题「$bad」没有报错"
    }
    Assert ((Get-FileHashText $idx) -eq $before) '索引被改动了'
    Assert (@(Get-ChildItem -LiteralPath $ctxA.PlanDir -File).Count -eq $countBefore) '生成了文件'
}

# ---------------- F8 旧文件名 ----------------
Test-Case 'F8 旧的 _开发计划.md、_轻量计划.md 能被 -ReviewFor、-Sync 和检查脚本识别' {
    $legacyDev = @(Get-ChildItem -LiteralPath $ctxA.PlanDir -File -Filter '*_开发计划.md')
    $legacyLight = @(Get-ChildItem -LiteralPath $ctxA.PlanDir -File -Filter '*_轻量计划.md')
    Assert ($legacyDev.Count -gt 0) '临时仓库里没有 _开发计划.md 样本'
    Assert ($legacyLight.Count -gt 0) '临时仓库里没有 _轻量计划.md 样本'
    $docsA = Get-GovDocs $ctxA
    foreach ($f in @($legacyDev) + @($legacyLight)) {
        $d = @($docsA | Where-Object { $_.Name -eq $f.Name }) | Select-Object -First 1
        Assert ($null -ne $d -and $d.Kind -eq 'Plan') "$($f.Name) 没有被识别为计划"
    }
    # 旧轻量计划已有 Review：应报「已存在」，而不是「找不到计划」
    $light = ConvertFrom-GovDocName $legacyLight[0].Name
    $r1 = Invoke-Gov $repoA 'New-Change.ps1' @{ ReviewFor = $light.Id }
    $hasReview = @($docsA | Where-Object { $_.Id -eq $light.Id -and $_.Kind -eq 'Review' }).Count -gt 0
    if ($hasReview) { Assert ($r1.Code -ne 0 -and $r1.Text.Contains('已存在')) "旧轻量计划 -ReviewFor：$($r1.Text)" }
    else { Assert ($r1.Code -eq 0) "旧轻量计划 -ReviewFor 失败：$($r1.Text)" }
    # 旧开发计划没有 Review 的，可以建
    $dev = @($legacyDev | ForEach-Object { ConvertFrom-GovDocName $_.Name } | Where-Object { $id = $_.Id; @($docsA | Where-Object { $_.Id -eq $id -and $_.Kind -eq 'Review' }).Count -eq 0 }) | Select-Object -First 1
    if ($null -ne $dev) {
        $r2 = Invoke-Gov $repoA 'New-Change.ps1' @{ ReviewFor = $dev.Id }
        Assert ($r2.Code -eq 0) "旧开发计划 -ReviewFor 失败：$($r2.Text)"
    }
    $s = Invoke-Gov $repoA 'New-Change.ps1' @{ Sync = $true }
    Assert ($s.Code -eq 0) "-Sync 失败：$($s.Text)"
    $t = Invoke-Gov $repoA 'Test-Governance.ps1' @{}
    Assert ($t.Code -eq 0) "检查脚本未通过：$($t.Text)"
}

# ---------------- N6 证据 ----------------
Test-Case 'N6 对任务单和 Review 运行 -EvidenceFor：区块被填好，重复运行替换不叠加' {
    $taskPath = Get-PlanFile $repoA "${ymd}_UI-02_按钮文案_任务单.md"
    $revPath = Join-GovPath $repoA @('docs', '07-Review报告', "${ymd}_CORE-02_默认需求_Review报告.md")
    foreach ($pair in @(@($script:idTask, $taskPath), @("CORE-$ymd-02", $revPath))) {
        $id = $pair[0]; $path = $pair[1]
        $r1 = Invoke-Gov $repoA 'New-Change.ps1' @{ EvidenceFor = $id }
        Assert ($r1.Code -eq 0) "$id 第一次失败：$($r1.Text)"
        $t1 = Read-GovText $path
        Assert (-not $t1.Contains('（尚未生成）')) "$id 区块没有被填写"
        Assert ($t1.Contains('| 改动文件 |')) "$id 区块里没有改动文件统计"
        $r2 = Invoke-Gov $repoA 'New-Change.ps1' @{ EvidenceFor = $id }
        Assert ($r2.Code -eq 0) "$id 第二次失败：$($r2.Text)"
        $t2 = Read-GovText $path
        Assert (([regex]::Matches($t2, '\| 改动文件 \|')).Count -eq 1) "$id 重复运行后内容叠加了"
        Assert (([regex]::Matches($t2, '<!-- 证据开始')).Count -eq 1 -and ([regex]::Matches($t2, '<!-- 证据结束 -->')).Count -eq 1) "$id 标记数量不对"
    }
}

# ---------------- N5 + F4 状态同步 ----------------
Test-Case 'F4 索引状态与文件头不一致：检查脚本返回非 0 并指出编号' {
    Set-HeaderStatus (Get-PlanFile $repoA "${ymd}_CORE-02_默认需求_需求计划.md") '开发中'
    $t = Invoke-Gov $repoA 'Test-Governance.ps1' @{}
    Assert ($t.Code -ne 0) '状态不一致时检查脚本返回 0'
    Assert ($t.Text.Contains("CORE-$ymd-02")) "没有指出编号：$($t.Text)"
}
Test-Case 'N5 文件头改为开发中后 -Sync：索引状态更新，检查脚本返回 0' {
    $s = Invoke-Gov $repoA 'New-Change.ps1' @{ Sync = $true }
    Assert ($s.Code -eq 0) "-Sync 失败：$($s.Text)"
    $row = Get-Row $repoA "CORE-$ymd-02"
    Assert ($row.Parts[5].Trim() -eq '开发中') "索引状态是 $($row.Parts[5].Trim())"
    $t = Invoke-Gov $repoA 'Test-Governance.ps1' @{}
    Assert ($t.Code -eq 0) "检查脚本未通过：$($t.Text)"
    $s2 = Invoke-Gov $repoA 'New-Change.ps1' @{ Sync = $true }
    Assert ($s2.Text.Contains('没有需要同步')) "第二次 -Sync 仍有改动：$($s2.Text)"
}

# ---------------- F5 断链 ----------------
Test-Case 'F5 断开的相对链接被报告' {
    $bad = Join-GovPath $repoA @('docs', '断链测试.md')
    Write-GovText $bad "# 断链`n`n见[不存在的文件](不存在的文件.md)。`n"
    $t = Invoke-Gov $repoA 'Test-Governance.ps1' @{}
    Assert ($t.Code -ne 0) '断链时检查脚本返回 0'
    Assert ($t.Text.Contains('docs/断链测试.md:3')) "没有报告文件和行号：$($t.Text)"
    Remove-Item -LiteralPath $bad
    $t2 = Invoke-Gov $repoA 'Test-Governance.ps1' @{}
    Assert ($t2.Code -eq 0) "去掉断链后仍未通过：$($t2.Text)"
}

# ---------------- F6 AGENTS.md 大小 ----------------
Test-Case 'F6 AGENTS.md 为 10241 字节时被报告' {
    $agents = $ctxA.AgentsPath
    $orig = [System.IO.File]::ReadAllBytes($agents)
    $pad = New-Object byte[] (10241 - $orig.Length)
    for ($i = 0; $i -lt $pad.Length; $i++) { $pad[$i] = 0x20 }
    if ($pad.Length -gt 0) { $pad[$pad.Length - 1] = 0x0A }
    [System.IO.File]::WriteAllBytes($agents, [byte[]]($orig + $pad))
    Assert ((Get-Item -LiteralPath $agents).Length -eq 10241) '没能把 AGENTS.md 填到 10241 字节'
    $t = Invoke-Gov $repoA 'Test-Governance.ps1' @{}
    Assert ($t.Code -ne 0) '10241 字节时检查脚本返回 0'
    Assert ($t.Text.Contains('10241')) "没有报告字节数：$($t.Text)"
    [System.IO.File]::WriteAllBytes($agents, $orig)
}

# ---------------- F7 敏感信息 ----------------
Test-Case 'F7 私钥头、内网 IP、本地词表里的词都被报告，不显示匹配内容；本地词表被忽略' {
    # 测试值在运行时拼出来，避免本文件自身被扫描命中
    $keyHeader = '-----BEGIN ' + 'RSA PRIVATE KEY-----'
    $ip = '192.168.' + '31.7'
    $word = 'gov' + 'test' + '-secret-word'
    $local = $ctxA.LocalWords
    Write-GovText $local ('{ "words": ["' + $word + '"] }')
    $ig = Invoke-GovGit $repoA @('check-ignore', '-q', '--', 'tools/governance/sensitive-patterns.local.json')
    Assert ($ig.Code -eq 0) '本地词表没有被 .gitignore 忽略'
    $plant = Join-GovPath $repoA @('docs', '敏感测试.md')
    Write-GovText $plant ("# 测试`n`n$keyHeader`n`n地址 $ip`n`n名字 $word`n")
    foreach ($mode in @('Base', 'Staged')) {
        $params = @{ Base = 'HEAD' }
        if ($mode -eq 'Staged') {
            [void](Git $repoA @('add', '--', 'docs/敏感测试.md'))
            $params = @{ Staged = $true }
        }
        $t = Invoke-Gov $repoA 'Test-Governance.ps1' $params
        Assert ($t.Code -ne 0) "$mode：检查脚本返回 0"
        Assert ($t.Text.Contains('docs/敏感测试.md:3 私钥')) "$mode：没有报告私钥"
        Assert ($t.Text.Contains('docs/敏感测试.md:5 内网 IP')) "$mode：没有报告内网 IP"
        Assert ($t.Text.Contains('docs/敏感测试.md:7 本地词表第 1 项')) "$mode：没有报告本地词表"
        Assert (-not $t.Text.Contains($ip) -and -not $t.Text.Contains($word) -and -not $t.Text.Contains('PRIVATE KEY')) "$mode：输出里出现了匹配内容"
    }
    [void](Git $repoA @('rm', '--quiet', '--cached', '--', 'docs/敏感测试.md'))
    Remove-Item -LiteralPath $plant
    Remove-Item -LiteralPath $local
}

# ---------------- F9 生成文件的编码 ----------------
Test-Case 'F9b 生成的文档和索引是 UTF-8 无 BOM、LF 换行' {
    $gen = @(
        $idx,
        (Get-PlanFile $repoA "${ymd}_CORE-02_默认需求_需求计划.md"),
        (Get-PlanFile $repoA "${ymd}_UI-02_按钮文案_任务单.md"),
        (Join-GovPath $repoA @('docs', '07-Review报告', "${ymd}_CORE-02_默认需求_Review报告.md"))
    ) + @(Get-ChildItem -LiteralPath $ctxA.PlanDir -File -Filter "${ymd}_ARCH-*_选型讨论_*.md" | ForEach-Object { $_.FullName })
    Assert ($gen.Count -ge 6) "只找到 $($gen.Count) 个生成文件"
    foreach ($p in $gen) {
        $b = [System.IO.File]::ReadAllBytes($p)
        Assert (-not ($b.Length -ge 3 -and $b[0] -eq 0xEF -and $b[1] -eq 0xBB -and $b[2] -eq 0xBF)) "$(Split-Path -Leaf $p) 带 BOM"
        Assert ([Array]::IndexOf($b, [byte]13) -lt 0) "$(Split-Path -Leaf $p) 含 CR"
        $strict = New-Object System.Text.UTF8Encoding($false, $true)
        try { [void]$strict.GetString($b) } catch { Assert $false "$(Split-Path -Leaf $p) 不是有效 UTF-8" }
    }
}

# ---------------- N7 真实仓库 ----------------
if (-not $SkipRealRepo) {
    Test-Case 'N7 对真实仓库运行 Test-Governance（powershell -File）返回 0' {
        $script = Join-Path $govDir 'Test-Governance.ps1'
        $out = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script | ForEach-Object { [string]$_ }
        $code = $LASTEXITCODE
        $log.Add('  > 真实仓库 Test-Governance → ' + $code)
        foreach ($l in $out) { $log.Add('    ' + $l) }
        Assert ($code -eq 0) "返回 $code"
    }
}

# ---------------- 汇总 ----------------
$failed = @($results | Where-Object { -not $_.Ok })
Write-Log ''
Write-Log "合计 $($results.Count) 项，通过 $($results.Count - $failed.Count) 项，失败 $($failed.Count) 项"
Write-GovText (Join-Path $runDir 'results.txt') (($log -join "`n") + "`n")
Write-Output "明细：.tmp/$ChangeId/$RunId/results.txt"
if ($failed.Count -gt 0) { exit 1 }
exit 0
