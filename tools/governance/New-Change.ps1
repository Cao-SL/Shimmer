<#
.SYNOPSIS
  新建 ChangeId：分配当天序号，按模板生成讨论稿/计划，并登记到变更索引。
  或为已有 ChangeId 生成同号 Review 报告。

.DESCRIPTION
  模块代号以 docs/03-规范/开发流程与追溯规范.md 第 1 节表格为唯一来源。
  本文件必须保存为 UTF-8 with BOM，否则 Windows PowerShell 5.1 会把中文读成乱码。

.EXAMPLE
  .\New-Change.ps1 -Module CORE -Title 基础曝光调整
  .\New-Change.ps1 -Module UI -Title 按钮文案修正 -Light
  .\New-Change.ps1 -Module ARCH -Title 技术栈选型 -Discussion -NoPlan
  .\New-Change.ps1 -PlanFor ARCH-20261216-01            # 讨论结论确认后补建同号计划
  .\New-Change.ps1 -ReviewFor CORE-20261216-01
#>
[CmdletBinding(DefaultParameterSetName = 'New')]
param(
    [Parameter(Mandatory = $true, ParameterSetName = 'New')]
    [ValidatePattern('^[A-Z][A-Z0-9]{1,9}$')]
    [string]$Module,

    [Parameter(Mandatory = $true, ParameterSetName = 'New')]
    [string]$Title,

    # 使用轻量计划模板（仅 L0/L1）
    [Parameter(ParameterSetName = 'New')]
    [switch]$Light,

    # 同时创建方案讨论稿
    [Parameter(ParameterSetName = 'New')]
    [switch]$Discussion,

    # 只建讨论稿，暂不建计划（须与 -Discussion 一起用）
    [Parameter(ParameterSetName = 'New')]
    [switch]$NoPlan,

    # 指定日期 yyyy-MM-dd，默认今天
    [Parameter(ParameterSetName = 'New')]
    [string]$Date,

    [Parameter(Mandatory = $true, ParameterSetName = 'Review')]
    [ValidatePattern('^[A-Z][A-Z0-9]{1,9}-\d{8}-\d{2}$')]
    [string]$ReviewFor,

    # 讨论结论确认后，为只有讨论稿的 ChangeId 补建同号计划
    [Parameter(Mandatory = $true, ParameterSetName = 'Plan')]
    [ValidatePattern('^[A-Z][A-Z0-9]{1,9}-\d{8}-\d{2}$')]
    [string]$PlanFor,

    [Parameter(ParameterSetName = 'Plan')]
    [switch]$LightPlan,

    # 仓库根目录，默认为本脚本上两级
    [string]$Root
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if (-not $Root) { $Root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path }

$utf8 = New-Object System.Text.UTF8Encoding($false)
$docs = Join-Path $Root 'docs'
$planDir = Join-Path $docs '06-开发计划'
$reviewDir = Join-Path $docs '07-Review报告'
$templateDir = Join-Path $docs '03-规范\模板'
$indexPath = Join-Path $docs '00-开发变更索引.md'
$archiveDir = Join-Path $docs '00-索引归档'
$specPath = Join-Path $docs '03-规范\开发流程与追溯规范.md'

function Read-Text([string]$Path) {
    return [System.IO.File]::ReadAllText($Path, $utf8)
}

function Write-Text([string]$Path, [string]$Text) {
    $dir = Split-Path -Parent $Path
    if (-not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Path $dir | Out-Null }
    [System.IO.File]::WriteAllText($Path, $Text, $utf8)
}

function Get-ModuleCodes {
    $text = Read-Text $specPath
    $codes = @([regex]::Matches($text, '(?m)^\|\s*([A-Z][A-Z0-9]+)\s*\|') | ForEach-Object { $_.Groups[1].Value } | Select-Object -Unique)
    if ($codes.Count -eq 0) { throw "没能从 $specPath 读到模块代号表。" }
    return $codes
}

function Get-NextSequence([string]$Mod, [string]$Ymd) {
    $max = 0
    $idPattern = '(?<![A-Z0-9])' + [regex]::Escape("$Mod-$Ymd-") + '(\d{2})'
    $sources = @($indexPath)
    if (Test-Path -LiteralPath $archiveDir) {
        $sources += @(Get-ChildItem -LiteralPath $archiveDir -Filter *.md -File | ForEach-Object { $_.FullName })
    }
    foreach ($s in $sources) {
        foreach ($m in [regex]::Matches((Read-Text $s), $idPattern)) {
            $n = [int]$m.Groups[1].Value
            if ($n -gt $max) { $max = $n }
        }
    }
    $filePattern = '^' + $Ymd + '_' + [regex]::Escape($Mod) + '-(\d{2})_'
    foreach ($d in @($planDir, $reviewDir)) {
        if (-not (Test-Path -LiteralPath $d)) { continue }
        foreach ($f in Get-ChildItem -LiteralPath $d -File) {
            $m = [regex]::Match($f.Name, $filePattern)
            if ($m.Success) {
                $n = [int]$m.Groups[1].Value
                if ($n -gt $max) { $max = $n }
            }
        }
    }
    if ($max -ge 99) { throw "$Mod 在 $Ymd 的序号已用到 99。" }
    return $max + 1
}

function Expand-Template([string]$Name, [hashtable]$Vars) {
    $text = Read-Text (Join-Path $templateDir $Name)
    foreach ($k in $Vars.Keys) { $text = $text.Replace('{{' + $k + '}}', [string]$Vars[$k]) }
    return $text
}

function Get-IndexLines {
    $text = Read-Text $indexPath
    $nl = "`n"
    if ($text.Contains("`r`n")) { $nl = "`r`n" }
    $lines = New-Object 'System.Collections.Generic.List[string]'
    foreach ($l in ($text -split "`r?`n")) { $lines.Add($l) }
    return @{ Lines = $lines; NewLine = $nl }
}

function Add-IndexRow([string]$Row) {
    $idx = Get-IndexLines
    $lines = $idx.Lines
    $h = $lines.IndexOf('## 当前变更')
    if ($h -lt 0) { throw "索引中找不到「## 当前变更」标题：$indexPath" }
    $sep = -1
    for ($i = $h + 1; $i -lt $lines.Count; $i++) {
        if ($lines[$i].StartsWith('## ')) { break }
        if ($lines[$i].StartsWith('|---')) { $sep = $i; break }
    }
    if ($sep -lt 0) { throw "索引「当前变更」下找不到表格分隔行：$indexPath" }
    $lines.Insert($sep + 1, $Row)
    Write-Text $indexPath ($lines -join $idx.NewLine)
}

function Set-IndexCells([string]$Id, [hashtable]$Cells) {
    $idx = Get-IndexLines
    $lines = $idx.Lines
    for ($i = 0; $i -lt $lines.Count; $i++) {
        if (-not $lines[$i].StartsWith("| $Id |")) { continue }
        $parts = $lines[$i].Split('|')
        # 列：'' | ChangeId | 日期 | 模块 | 标题 | 状态 | 讨论稿 | 开发计划 | Review | 计划提交 | 实现提交 | ''
        if ($parts.Count -ne 12) {
            Write-Warning "索引中 $Id 这一行的列数不是 10，未自动更新，请手工填写。"
            return
        }
        foreach ($k in $Cells.Keys) { $parts[[int]$k] = " $($Cells[$k]) " }
        $lines[$i] = $parts -join '|'
        Write-Text $indexPath ($lines -join $idx.NewLine)
        return
    }
    Write-Warning "索引「当前变更」中找不到 $Id，未自动更新，请手工登记。"
}

function Split-ChangeId([string]$Id) {
    $m = [regex]::Match($Id, '^([A-Z][A-Z0-9]+)-(\d{8})-(\d{2})$')
    return @{ Module = $m.Groups[1].Value; Ymd = $m.Groups[2].Value; Seq = $m.Groups[3].Value; Prefix = "$($m.Groups[2].Value)_$($m.Groups[1].Value)-$($m.Groups[3].Value)_" }
}

function Find-DocFile([string]$Dir, [string]$Prefix, [string[]]$Suffixes) {
    if (-not (Test-Path -LiteralPath $Dir)) { return @() }
    return @(Get-ChildItem -LiteralPath $Dir -File | Where-Object {
            $name = $_.Name
            $name.StartsWith($Prefix) -and @($Suffixes | Where-Object { $name.EndsWith($_) }).Count -gt 0
        })
}

if ($PSCmdlet.ParameterSetName -eq 'Plan') {
    $cid = Split-ChangeId $PlanFor
    $existing = @(Find-DocFile $planDir $cid.Prefix @('_开发计划.md', '_轻量计划.md'))
    if ($existing.Count -gt 0) { throw "$PlanFor 已有计划：$($existing[0].FullName)。实质变化请新建 ChangeId。" }
    $discs = @(Find-DocFile $planDir $cid.Prefix @('_方案讨论.md'))
    if ($discs.Count -ne 1) { throw "在 $planDir 找到 $($discs.Count) 份 $PlanFor 的讨论稿，应当恰好 1 份。" }
    $disc = $discs[0]
    $title = $disc.Name.Substring($cid.Prefix.Length, $disc.Name.Length - $cid.Prefix.Length - '_方案讨论.md'.Length)
    $planName = "$($cid.Prefix)${title}_开发计划.md"
    $planTemplate = '开发计划模板.md'
    if ($LightPlan) {
        $planName = "$($cid.Prefix)${title}_轻量计划.md"
        $planTemplate = '轻量计划模板.md'
    }
    $vars = @{
        ChangeId       = $PlanFor
        Module         = $cid.Module
        Title          = $title
        Date           = (Get-Date).ToString('yyyy-MM-dd')
        PlanPath       = "docs/06-开发计划/$planName"
        ReviewPath     = "docs/07-Review报告/$($cid.Prefix)${title}_Review报告.md（计划完成开发后用 -ReviewFor $PlanFor 创建）"
        DiscussionPath = "docs/06-开发计划/$($disc.Name)"
    }
    $p = Join-Path $planDir $planName
    Write-Text $p (Expand-Template $planTemplate $vars)
    Set-IndexCells $PlanFor @{ 5 = '草案'; 7 = "[计划](06-开发计划/$planName)" }
    Write-Output "已创建计划：$p"
    return
}

if ($PSCmdlet.ParameterSetName -eq 'Review') {
    $cid = Split-ChangeId $ReviewFor
    $mod = $cid.Module
    $prefix = $cid.Prefix
    $plans = @(Find-DocFile $planDir $prefix @('_开发计划.md', '_轻量计划.md'))
    if ($plans.Count -ne 1) { throw "在 $planDir 找到 $($plans.Count) 份 $ReviewFor 的计划，应当恰好 1 份。" }
    $plan = $plans[0]
    $suffix = '_轻量计划.md'
    if ($plan.Name.EndsWith('_开发计划.md')) { $suffix = '_开发计划.md' }
    $title = $plan.Name.Substring($prefix.Length, $plan.Name.Length - $prefix.Length - $suffix.Length)
    $reviewName = "$prefix${title}_Review报告.md"
    $reviewPath = Join-Path $reviewDir $reviewName
    if (Test-Path -LiteralPath $reviewPath) {
        throw "Review 已存在：$reviewPath。一份计划只有一份 Review，R2/R3 请在原文件追加。"
    }
    $vars = @{
        ChangeId       = $ReviewFor
        Module         = $mod
        Title          = $title
        Date           = (Get-Date).ToString('yyyy-MM-dd')
        PlanPath       = "docs/06-开发计划/$($plan.Name)"
        ReviewPath     = "docs/07-Review报告/$reviewName"
        DiscussionPath = ''
    }
    Write-Text $reviewPath (Expand-Template 'Review报告模板.md' $vars)
    Set-IndexCells $ReviewFor @{ 5 = 'Review中'; 8 = "[R1](07-Review报告/$reviewName)" }
    Write-Output "已创建 Review：$reviewPath"
    return
}

# ---- 新建 ChangeId ----
$modules = Get-ModuleCodes
if ($modules -notcontains $Module) {
    throw "模块代号 $Module 未在 $specPath 第 1 节登记。可用代号：$($modules -join ', ')。新增代号本身是一项 DOC 变更。"
}
$Title = $Title.Trim()
if ($Title.Length -eq 0 -or $Title -match '[\\/:*?"<>|\[\]()\s]') {
    throw '标题不能为空，也不能包含空白或 \ / : * ? " < > | [ ] ( ) 这些字符（会破坏文件名或索引表格）。'
}
if ($NoPlan -and -not $Discussion) { throw '-NoPlan 只能和 -Discussion 一起使用。' }
if ($NoPlan -and $Light) { throw '-NoPlan 和 -Light 不能同时使用。' }

if ($Date) {
    $day = [datetime]::ParseExact($Date, 'yyyy-MM-dd', [System.Globalization.CultureInfo]::InvariantCulture)
}
else {
    $day = (Get-Date).Date
}
$ymd = $day.ToString('yyyyMMdd')
$iso = $day.ToString('yyyy-MM-dd')
$seq = '{0:D2}' -f (Get-NextSequence $Module $ymd)
$id = "$Module-$ymd-$seq"
$prefix = "${ymd}_$Module-${seq}_$Title"

$planName = "${prefix}_开发计划.md"
$planTemplate = '开发计划模板.md'
if ($Light) {
    $planName = "${prefix}_轻量计划.md"
    $planTemplate = '轻量计划模板.md'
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
    PlanPath       = $planRel
    ReviewPath     = "docs/07-Review报告/$reviewName（计划完成开发后用 -ReviewFor $id 创建）"
    DiscussionPath = $discRel
}

$created = @()
if ($Discussion) {
    $p = Join-Path $planDir $discName
    if (Test-Path -LiteralPath $p) { throw "文件已存在：$p" }
    Write-Text $p (Expand-Template '方案讨论模板.md' $vars)
    $created += $p
}
if (-not $NoPlan) {
    $p = Join-Path $planDir $planName
    if (Test-Path -LiteralPath $p) { throw "文件已存在：$p" }
    Write-Text $p (Expand-Template $planTemplate $vars)
    $created += $p
}

$discCell = '无'
if ($Discussion) { $discCell = "[讨论稿](06-开发计划/$discName)" }
$planCell = '无'
if (-not $NoPlan) { $planCell = "[计划](06-开发计划/$planName)" }
Add-IndexRow "| $id | $iso | $Module | $Title | 草案 | $discCell | $planCell | 无 | 未提交 | 未提交 |"

Write-Output "ChangeId：$id"
foreach ($c in $created) { Write-Output "已创建：$c" }
Write-Output "已登记：$indexPath"
