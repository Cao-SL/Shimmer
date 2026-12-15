<#
.SYNOPSIS
  新建 ChangeId（需求计划 / 任务单 / 讨论稿）并登记索引；为需求计划建同号 Review；
  生成 Review 或任务单里的证据区块；按文件头同步索引。

.DESCRIPTION
  规则见 docs/03-规范/开发流程与追溯规范.md（第 2、5、9、15 节）。模块代号只从该规范第 1 节表格读取。
  建号前默认执行 git fetch，并参考远程 main 的索引和远程分支名，避免与其他开发者撞号。
  本文件必须保存为 UTF-8 with BOM，否则 Windows PowerShell 5.1 会把中文读成乱码。

.EXAMPLE
  .\New-Change.ps1 -Module CORE -Title 基础曝光调整                  # 复杂任务：需求计划
  .\New-Change.ps1 -Module UI -Title 按钮文案修正 -Task               # 简单任务：任务单
  .\New-Change.ps1 -Module ARCH -Title 技术栈选型 -Discussion -NoPlan # 只建讨论稿
  .\New-Change.ps1 -PlanFor ARCH-20261216-01                         # 讨论结论确认后补建需求计划
  .\New-Change.ps1 -ReviewFor CORE-20261216-01
  .\New-Change.ps1 -EvidenceFor CORE-20261216-01 [-Base <commit>]
  .\New-Change.ps1 -Sync
#>
[CmdletBinding(DefaultParameterSetName = 'New')]
param(
    [Parameter(Mandatory = $true, ParameterSetName = 'New')]
    [ValidatePattern('^[A-Z][A-Z0-9]{1,9}$')]
    [string]$Module,

    [Parameter(Mandatory = $true, ParameterSetName = 'New')]
    [string]$Title,

    # 简单任务：建任务单而不是需求计划
    [Parameter(ParameterSetName = 'New')]
    [switch]$Task,

    # 同时创建方案讨论稿
    [Parameter(ParameterSetName = 'New')]
    [switch]$Discussion,

    # 只建讨论稿，暂不建计划（须与 -Discussion 一起用）
    [Parameter(ParameterSetName = 'New')]
    [switch]$NoPlan,

    # 指定日期 yyyy-MM-dd，默认今天
    [Parameter(ParameterSetName = 'New')]
    [string]$Date,

    # 无法联网时跳过 git fetch（只按本地已知的远程状态查重）
    [Parameter(ParameterSetName = 'New')]
    [switch]$Offline,

    [Parameter(ParameterSetName = 'New')]
    [string]$Remote = 'origin',

    [Parameter(Mandatory = $true, ParameterSetName = 'Plan')]
    [ValidatePattern('^[A-Z][A-Z0-9]{1,9}-\d{8}-\d{2}$')]
    [string]$PlanFor,

    [Parameter(Mandatory = $true, ParameterSetName = 'Review')]
    [ValidatePattern('^[A-Z][A-Z0-9]{1,9}-\d{8}-\d{2}$')]
    [string]$ReviewFor,

    [Parameter(Mandatory = $true, ParameterSetName = 'Evidence')]
    [ValidatePattern('^[A-Z][A-Z0-9]{1,9}-\d{8}-\d{2}$')]
    [string]$EvidenceFor,

    # 证据的比较起点，默认取文件头里的代码基线
    [Parameter(ParameterSetName = 'Evidence')]
    [string]$Base,

    [Parameter(Mandatory = $true, ParameterSetName = 'Sync')]
    [switch]$Sync,

    # 仓库根目录，默认为本脚本上两级
    [string]$Root
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

. (Join-Path $PSScriptRoot 'GovernanceCommon.ps1')

if (-not $Root) { $Root = (Resolve-Path (Join-Path (Join-Path $PSScriptRoot '..') '..')).Path }
$ctx = Get-GovContext $Root

function Get-HeadShort {
    $r = Invoke-GovGit $Root @('rev-parse', '--short', 'HEAD')
    if ($r.Code -ne 0) { return '尚无提交' }
    return $r.Out.Trim()
}

function Expand-Template([string]$Name, [hashtable]$Vars) {
    $text = Read-GovText (Join-Path $ctx.TemplateDir $Name)
    foreach ($k in $Vars.Keys) { $text = $text.Replace('{{' + $k + '}}', [string]$Vars[$k]) }
    return $text
}

function Get-IdsFromText([string]$Text) {
    $ids = New-Object 'System.Collections.Generic.List[string]'
    foreach ($m in [regex]::Matches($Text, '(?<![A-Z0-9])[A-Z][A-Z0-9]+-\d{8}-\d{2}(?!\d)')) { $ids.Add($m.Value) }
    foreach ($m in [regex]::Matches($Text, '(\d{8})_([A-Z][A-Z0-9]+)-(\d{2})_')) {
        $ids.Add("$($m.Groups[2].Value)-$($m.Groups[1].Value)-$($m.Groups[3].Value)")
    }
    return $ids.ToArray()
}

# 已被占用的编号：本地索引、归档、文件，远程 main 的索引、归档和文件名，本地和远程分支名
function Get-TakenIds([bool]$Fetch) {
    $texts = New-Object 'System.Collections.Generic.List[string]'
    $texts.Add((Read-GovText $ctx.IndexPath))
    foreach ($t in (Get-GovArchiveTexts $ctx)) { $texts.Add($t) }
    foreach ($d in (Get-GovDocs $ctx)) { $texts.Add($d.Id) }

    if ($Fetch) {
        $f = Invoke-GovGit $Root @('fetch', '--quiet', '--prune', $Remote)
        if ($f.Code -ne 0) {
            throw "无法从远程 $Remote 同步（git fetch 退出码 $($f.Code)）：$($f.Err.Trim())。检查网络后重试；确实无法联网时加 -Offline，脚本会跳过远程同步。"
        }
    }
    $ref = "$Remote/main"
    $ls = Invoke-GovGit $Root @('ls-tree', '-r', '--name-only', $ref, '--', 'docs/00-开发变更索引.md', 'docs/00-索引归档', 'docs/06-开发计划', 'docs/07-Review报告')
    if ($ls.Code -eq 0) {
        foreach ($p in (Split-GovLines $ls.Out)) {
            if (-not $p) { continue }
            $texts.Add($p)
            if ($p -eq 'docs/00-开发变更索引.md' -or $p.StartsWith('docs/00-索引归档/')) {
                $s = Invoke-GovGit $Root @('show', "${ref}:$p")
                if ($s.Code -eq 0) { $texts.Add($s.Out) }
            }
        }
    }
    elseif ($Fetch) {
        Write-Warning "远程 $Remote 上没有 main 分支，只按分支名和本地文件查重。"
    }
    $br = Invoke-GovGit $Root @('for-each-ref', '--format=%(refname:short)', "refs/remotes/$Remote", 'refs/heads')
    if ($br.Code -eq 0) { $texts.Add($br.Out) }

    $set = New-Object 'System.Collections.Generic.HashSet[string]'
    foreach ($t in $texts) { foreach ($id in (Get-IdsFromText $t)) { [void]$set.Add($id) } }
    return $set
}

function Set-IndexCells([string]$Id, [hashtable]$Cells) {
    $index = Get-GovIndex $ctx
    $row = @($index.Rows | Where-Object { $_.Id -eq $Id }) | Select-Object -First 1
    if ($null -eq $row) {
        Write-Warning "索引「当前变更」中找不到 $Id，未自动更新；可运行 -Sync 补登记。"
        return
    }
    if ($row.Parts.Count -ne $script:GovCol.PartCount) {
        Write-Warning "索引中 $Id 这一行不是 8 列，未自动更新，请手工填写。"
        return
    }
    foreach ($k in $Cells.Keys) { $row.Parts[[int]$k] = " $($Cells[$k]) " }
    Set-GovIndexRow $index $row
    Save-GovIndex $ctx $index
}

function Split-ChangeId([string]$Id) {
    $m = [regex]::Match($Id, '^([A-Z][A-Z0-9]+)-(\d{8})-(\d{2})$')
    return [pscustomobject]@{
        Module = $m.Groups[1].Value
        Ymd    = $m.Groups[2].Value
        Seq    = $m.Groups[3].Value
        Prefix = "$($m.Groups[2].Value)_$($m.Groups[1].Value)-$($m.Groups[3].Value)_"
    }
}

function Resolve-Commit([string]$Rev) {
    if ([string]::IsNullOrWhiteSpace($Rev)) { return $null }
    $r = Invoke-GovGit $Root @('rev-parse', '--verify', '--quiet', "$Rev^{commit}")
    if ($r.Code -ne 0) { return $null }
    return $r.Out.Trim()
}

# ---- 讨论结论确认后补建需求计划 ----
if ($PSCmdlet.ParameterSetName -eq 'Plan') {
    $cid = Split-ChangeId $PlanFor
    $docs = Get-GovDocs $ctx
    $existing = @(Get-GovDocsFor $docs $PlanFor @('Plan', 'Task'))
    if ($existing.Count -gt 0) { throw "$PlanFor 已有计划或任务单：$($existing[0].Path)。确认范围要改请走变更单，目标改变才新建 ChangeId。" }
    $discs = @(Get-GovDocsFor $docs $PlanFor @('Discussion'))
    if ($discs.Count -ne 1) { throw "在 $($ctx.PlanDir) 找到 $($discs.Count) 份 $PlanFor 的讨论稿，应当恰好 1 份。" }
    $disc = $discs[0]
    $planName = "$($cid.Prefix)$($disc.Title)_需求计划.md"
    $vars = @{
        ChangeId       = $PlanFor
        Module         = $cid.Module
        Title          = $disc.Title
        Date           = (Get-Date).ToString('yyyy-MM-dd')
        Base           = (Get-HeadShort)
        PlanPath       = "docs/06-开发计划/$planName"
        ReviewPath     = "docs/07-Review报告/$($cid.Prefix)$($disc.Title)_Review报告.md（开发完成后用 -ReviewFor $PlanFor 创建）"
        DiscussionPath = "docs/06-开发计划/$($disc.Name)"
    }
    $p = Join-Path $ctx.PlanDir $planName
    Write-GovText $p (Expand-Template '需求计划模板.md' $vars)
    Set-IndexCells $PlanFor @{ 5 = '待确认'; 7 = "[计划](06-开发计划/$planName)" }
    Write-Output "已创建需求计划：$p"
    Write-Output "用户确认后：git switch -c $PlanFor，第一个提交就是计划。"
    return
}

# ---- 为需求计划建同号 Review ----
if ($PSCmdlet.ParameterSetName -eq 'Review') {
    $cid = Split-ChangeId $ReviewFor
    $docs = Get-GovDocs $ctx
    $plans = @(Get-GovDocsFor $docs $ReviewFor @('Plan'))
    if ($plans.Count -eq 0) {
        if (@(Get-GovDocsFor $docs $ReviewFor @('Task')).Count -gt 0) {
            throw "$ReviewFor 是任务单。任务单没有 Review，结果和证据写在任务单下半部分（证据用 -EvidenceFor 生成）。"
        }
        throw "在 $($ctx.PlanDir) 找不到 $ReviewFor 的需求计划。"
    }
    if ($plans.Count -gt 1) { throw "找到 $($plans.Count) 份 $ReviewFor 的计划，应当恰好 1 份。" }
    $plan = $plans[0]
    $reviewName = "$($cid.Prefix)$($plan.Title)_Review报告.md"
    $reviewPath = Join-Path $ctx.ReviewDir $reviewName
    if (Test-Path -LiteralPath $reviewPath) {
        throw "Review 已存在：$reviewPath。一份计划只有一份 Review，复审和实测记录请在原文件追加。"
    }
    $base = Get-GovHeaderField (Read-GovText $plan.Path) '代码基线'
    if ($null -eq (Resolve-Commit $base)) { $base = Get-HeadShort }
    $vars = @{
        ChangeId = $ReviewFor
        Module   = $cid.Module
        Title    = $plan.Title
        Date     = (Get-Date).ToString('yyyy-MM-dd')
        Base     = $base
        PlanPath = "docs/06-开发计划/$($plan.Name)"
    }
    Write-GovText $reviewPath (Expand-Template 'Review报告模板.md' $vars)
    Set-IndexCells $ReviewFor @{ 8 = "[R1](07-Review报告/$reviewName)" }
    Write-Output "已创建 Review：$reviewPath"
    Write-Output "生成证据：.\tools\governance\New-Change.ps1 -EvidenceFor $ReviewFor"
    return
}

# ---- 生成证据区块 ----
if ($PSCmdlet.ParameterSetName -eq 'Evidence') {
    $docs = Get-GovDocs $ctx
    $target = @(Get-GovDocsFor $docs $EvidenceFor @('Review')) | Select-Object -First 1
    if ($null -eq $target) { $target = @(Get-GovDocsFor $docs $EvidenceFor @('Task')) | Select-Object -First 1 }
    if ($null -eq $target) { throw "$EvidenceFor 既没有 Review 也没有任务单。需求计划请先运行 -ReviewFor。" }
    $text = Read-GovText $target.Path

    $startMark = '<!-- 证据开始'
    $endMark = '<!-- 证据结束 -->'
    $s = $text.IndexOf($startMark)
    $e = $text.IndexOf($endMark)
    if ($s -lt 0 -or $e -lt $s) { throw "$($target.Name) 里找不到证据区块标记（$startMark … $endMark）。" }
    $s = $text.IndexOf("`n", $s)
    if ($s -lt 0 -or $s -gt $e) { throw "$($target.Name) 的证据开始标记后缺少换行。" }

    $rev = $Base
    if (-not $rev) { $rev = Get-GovHeaderField $text '代码基线' }
    $baseFull = Resolve-Commit $rev
    if ($null -eq $baseFull) { throw "代码基线「$rev」不是有效的提交，请用 -Base 指定比较起点。" }
    $baseShort = $baseFull.Substring(0, 7)

    # 改动文件
    $nameStatus = Invoke-GovGit $Root @('diff', '--name-status', '-M', $baseFull)
    if ($nameStatus.Code -ne 0) { throw "git diff 失败：$($nameStatus.Err.Trim())" }
    $untracked = Invoke-GovGit $Root @('ls-files', '--others', '--exclude-standard')
    $short = Invoke-GovGit $Root @('diff', '--shortstat', $baseFull)
    $files = New-Object 'System.Collections.Generic.List[object]'
    $labels = @{ 'A' = '新增'; 'M' = '修改'; 'D' = '删除'; 'R' = '改名'; 'C' = '复制'; 'T' = '类型变化' }
    foreach ($l in (Split-GovLines $nameStatus.Out)) {
        if (-not $l) { continue }
        $f = $l.Split("`t")
        $code = $f[0].Substring(0, 1)
        $label = $labels[$code]
        if (-not $label) { $label = $code }
        $path = $f[$f.Count - 1]
        if ($code -eq 'R' -or $code -eq 'C') { $path = "$($f[1]) → $($f[2])" }
        $files.Add([pscustomobject]@{ Label = $label; Path = $path })
    }
    foreach ($l in (Split-GovLines $untracked.Out)) {
        if ($l) { $files.Add([pscustomobject]@{ Label = '新增'; Path = $l }) }
    }
    $counts = @{}
    foreach ($f in $files) { $counts[$f.Label] = 1 + [int]$counts[$f.Label] }
    $countText = (@('新增', '修改', '删除', '改名') | Where-Object { $counts.ContainsKey($_) } | ForEach-Object { "$_ $($counts[$_])" }) -join '、'
    $lineText = ''
    $sm = [regex]::Match($short.Out, '(\d+) insertion')
    $dm = [regex]::Match($short.Out, '(\d+) deletion')
    $ins = 0; $del = 0
    if ($sm.Success) { $ins = [int]$sm.Groups[1].Value }
    if ($dm.Success) { $del = [int]$dm.Groups[1].Value }
    $lineText = "已跟踪文件 +$ins / -$del 行"

    # 检查
    $check = & (Join-Path $PSScriptRoot 'Test-Governance.ps1') -Root $Root -Base $baseFull -PassThru

    $sb = New-Object System.Text.StringBuilder
    $now = (Get-Date).ToString('yyyy-MM-dd HH:mm')
    [void]$sb.AppendLine("生成：$now，``New-Change.ps1 -EvidenceFor $EvidenceFor``；比较范围：``$baseShort`` → 当前工作区（含未跟踪文件）")
    [void]$sb.AppendLine('')
    [void]$sb.AppendLine('| 检查 | 结果 | 说明 |')
    [void]$sb.AppendLine('|---|---|---|')
    [void]$sb.AppendLine("| 改动文件 | $($files.Count) 个 | $countText；$lineText |")
    foreach ($c in $check.Checks) {
        $r = '通过'
        if (-not $c.Passed) { $r = '**未通过**' }
        [void]$sb.AppendLine("| $($c.Name) | $r | $($c.Summary) |")
    }
    [void]$sb.AppendLine('| 自动化测试 | 不适用 | 统一验证入口在工程骨架（M0）建立前还没有产品测试；治理脚本自身的测试见 `tools/governance/tests/` |')
    $failed = @($check.Checks | Where-Object { -not $_.Passed })
    if ($failed.Count -gt 0) {
        [void]$sb.AppendLine('')
        [void]$sb.AppendLine('未通过的明细：')
        [void]$sb.AppendLine('')
        foreach ($c in $failed) {
            foreach ($d in @($c.Details | Select-Object -First 20)) { [void]$sb.AppendLine("- $($c.Name)：$d") }
        }
    }
    if (@($check.Warnings).Count -gt 0) {
        [void]$sb.AppendLine('')
        [void]$sb.AppendLine('警告：')
        [void]$sb.AppendLine('')
        foreach ($w in $check.Warnings) { [void]$sb.AppendLine("- $w") }
    }
    [void]$sb.AppendLine('')
    [void]$sb.AppendLine('改动文件：')
    [void]$sb.AppendLine('')
    [void]$sb.AppendLine('| 状态 | 文件 |')
    [void]$sb.AppendLine('|---|---|')
    foreach ($f in ($files | Sort-Object Path)) { [void]$sb.AppendLine("| $($f.Label) | ``$($f.Path)`` |") }

    $nl = "`n"
    if ($text.Contains("`r`n")) { $nl = "`r`n" }
    $block = ($sb.ToString() -replace "`r?`n", $nl)
    $newText = $text.Substring(0, $s + 1) + $block + $text.Substring($e)
    Write-GovText $target.Path $newText
    Write-Output "已更新证据：$($target.Path)"
    if (-not $check.Passed) { Write-Warning '有检查未通过，明细已写进证据区块。' }
    return
}

# ---- 按文件头同步索引 ----
if ($PSCmdlet.ParameterSetName -eq 'Sync') {
    $index = Get-GovIndex $ctx
    $docs = Get-GovDocs $ctx
    $archive = Get-GovArchiveTexts $ctx
    $changes = New-Object 'System.Collections.Generic.List[string]'
    $known = New-Object 'System.Collections.Generic.HashSet[string]'
    $columns = @(
        @{ Col = $script:GovCol.Discussion; Kinds = @('Discussion') },
        @{ Col = $script:GovCol.Plan; Kinds = @('Plan', 'Task') },
        @{ Col = $script:GovCol.Review; Kinds = @('Review') }
    )
    foreach ($row in $index.Rows) {
        [void]$known.Add($row.Id)
        if ($row.Parts.Count -ne $script:GovCol.PartCount) {
            Write-Warning "索引第 $($row.Line + 1) 行不是 8 列，跳过。"
            continue
        }
        $id = $row.Id
        $dirty = $false
        $st = Get-GovDocStatus $docs $id
        if ($null -ne $st -and $st.Key) {
            $cur = Get-GovStatusKey $row.Parts[$script:GovCol.Status]
            if ($cur -ne $st.Key) {
                $row.Parts[$script:GovCol.Status] = " $($st.Text) "
                $changes.Add("$id 状态：$cur → $($st.Key)")
                $dirty = $true
            }
        }
        foreach ($c in $columns) {
            $doc = @(Get-GovDocsFor $docs $id $c.Kinds) | Select-Object -First 1
            if ($null -eq $doc) { continue }
            if (-not $row.Parts[$c.Col].Contains("($($doc.RelFromDocs))")) {
                $row.Parts[$c.Col] = " $(Get-GovLinkCell $doc) "
                $changes.Add("$id 链接：$($doc.Name)")
                $dirty = $true
            }
        }
        if ($dirty) { Set-GovIndexRow $index $row }
    }
    # 有文档但没有登记的编号，补一行
    $missing = @($docs | ForEach-Object { $_.Id } | Sort-Object -Unique | Where-Object { -not $known.Contains($_) -and -not (Test-GovIdInArchive $archive $_) })
    foreach ($id in $missing) {
        $mine = @($docs | Where-Object { $_.Id -eq $id })
        $first = $mine[0]
        $st = Get-GovDocStatus $docs $id
        $status = '待确认'
        if ($null -ne $st -and $st.Text) { $status = $st.Text }
        $cells = @{ 6 = '无'; 7 = '无'; 8 = '无' }
        foreach ($c in $columns) {
            $doc = @(Get-GovDocsFor $docs $id $c.Kinds) | Select-Object -First 1
            if ($null -ne $doc) { $cells[$c.Col] = Get-GovLinkCell $doc }
        }
        $date = [datetime]::ParseExact($first.Ymd, 'yyyyMMdd', [System.Globalization.CultureInfo]::InvariantCulture).ToString('yyyy-MM-dd')
        $line = "| $id | $date | $($first.Module) | $($first.Title) | $status | $($cells[6]) | $($cells[7]) | $($cells[8]) |"
        $index.Lines.Insert($index.SepLine + 1, $line)
        $changes.Add("$id 补登记")
    }
    if ($changes.Count -gt 0) {
        Save-GovIndex $ctx $index
        foreach ($c in $changes) { Write-Output "已同步：$c" }
    }
    else {
        Write-Output '索引与文件头一致，没有需要同步的内容。'
    }
    return
}

# ---- 新建 ChangeId ----
$modules = Get-GovModuleCodes $ctx
if ($modules -notcontains $Module) {
    throw "模块代号 $Module 未在 $($ctx.SpecPath) 第 1 节登记。可用代号：$($modules -join ', ')。新增代号本身是一项 DOC 变更。"
}
$Title = $Title.Trim()
if ($Title.Length -eq 0 -or $Title -match '[\\/:*?"<>|\[\]()\s]') {
    throw '标题不能为空，也不能包含空白或 \ / : * ? " < > | [ ] ( ) 这些字符（会破坏文件名或索引表格）。'
}
if ($NoPlan -and -not $Discussion) { throw '-NoPlan 只能和 -Discussion 一起使用。' }
if ($Task -and $Discussion) { throw '任务单用于不需要取舍方案的简单任务，不能和 -Discussion 一起用；需要讨论的按复杂任务处理。' }

if ($Date) {
    $day = [datetime]::ParseExact($Date, 'yyyy-MM-dd', [System.Globalization.CultureInfo]::InvariantCulture)
}
else {
    $day = (Get-Date).Date
}
$ymd = $day.ToString('yyyyMMdd')
$iso = $day.ToString('yyyy-MM-dd')

if ($Offline) {
    Write-Warning '已加 -Offline：没有从远程同步，只按本地已知的远程状态查重。联网后、首次推送前，先 git fetch 再运行 Test-Governance.ps1。'
}
$taken = Get-TakenIds (-not $Offline)
$max = 0
$prefixId = "$Module-$ymd-"
foreach ($id in $taken) {
    if ($id.StartsWith($prefixId)) {
        $n = [int]$id.Substring($prefixId.Length)
        if ($n -gt $max) { $max = $n }
    }
}
if ($max -ge 99) { throw "$Module 在 $ymd 的序号已用到 99。" }
$seq = '{0:D2}' -f ($max + 1)
$id = "$Module-$ymd-$seq"
$prefix = "${ymd}_$Module-${seq}_$Title"

$planName = "${prefix}_需求计划.md"
$planTemplate = '需求计划模板.md'
$planCellLabel = '计划'
if ($Task) {
    $planName = "${prefix}_任务单.md"
    $planTemplate = '任务单模板.md'
    $planCellLabel = '任务单'
}
$discName = "${prefix}_方案讨论.md"
$reviewName = "${prefix}_Review报告.md"

$discRel = '无'
if ($Discussion) { $discRel = "docs/06-开发计划/$discName" }
$planRel = '无'
if (-not $NoPlan) { $planRel = "docs/06-开发计划/$planName" }

$vars = @{
    ChangeId       = $id
    Module         = $Module
    Title          = $Title
    Date           = $iso
    Base           = (Get-HeadShort)
    PlanPath       = $planRel
    ReviewPath     = "docs/07-Review报告/$reviewName（开发完成后用 -ReviewFor $id 创建）"
    DiscussionPath = $discRel
}

$created = @()
if ($Discussion) {
    $p = Join-Path $ctx.PlanDir $discName
    if (Test-Path -LiteralPath $p) { throw "文件已存在：$p" }
    Write-GovText $p (Expand-Template '方案讨论模板.md' $vars)
    $created += $p
}
if (-not $NoPlan) {
    $p = Join-Path $ctx.PlanDir $planName
    if (Test-Path -LiteralPath $p) { throw "文件已存在：$p" }
    Write-GovText $p (Expand-Template $planTemplate $vars)
    $created += $p
}

$discCell = '无'
if ($Discussion) { $discCell = "[讨论稿](06-开发计划/$discName)" }
$planCell = '无'
if (-not $NoPlan) { $planCell = "[$planCellLabel](06-开发计划/$planName)" }
$status = '待确认'
if ($NoPlan) { $status = '讨论中' }

$index = Get-GovIndex $ctx
$index.Lines.Insert($index.SepLine + 1, "| $id | $iso | $Module | $Title | $status | $discCell | $planCell | 无 |")
Save-GovIndex $ctx $index

Write-Output "ChangeId：$id"
foreach ($c in $created) { Write-Output "已创建：$c" }
Write-Output "已登记：$($ctx.IndexPath)"
if ($Task) {
    Write-Output '简单任务在 main 上做；用户原话说清楚了就在文件头记下原话，状态改为开发中。'
}
elseif (-not $NoPlan) {
    Write-Output "用户确认后：git switch -c $id，第一个提交就是计划。"
}
