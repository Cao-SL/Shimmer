<#
  治理脚本的公共函数，由 New-Change.ps1、Test-Governance.ps1 和 tests\Run-GovernanceTests.ps1 用点号引入。
  规则来源：docs/03-规范/开发流程与追溯规范.md（第 1、2、5、15 节）。
  本文件必须保存为 UTF-8 with BOM，否则 Windows PowerShell 5.1 会把中文读成乱码。
#>

$script:GovUtf8 = New-Object System.Text.UTF8Encoding($false)

# 状态词表（流程规范第 5 节）。旧状态词只出现在 v2.0 之前登记的编号。
$script:GovStatusNew = @('讨论中', '结论已确认', '待确认', '开发中', '已合入（待实测）', '已验收', '阻断', '取消')
$script:GovStatusLegacy = @('草案', '待用户确认', '已确认开发', 'Review中', '已完成', '部分完成', '已阻断', '已取消', '已被后续计划替代')

# 文件名后缀 → 文档种类
$script:GovKinds = @{
    '方案讨论'   = 'Discussion'
    '需求计划'   = 'Plan'
    '开发计划'   = 'Plan'
    '轻量计划'   = 'Plan'
    '任务单'     = 'Task'
    'Review报告' = 'Review'
}

# 索引"当前变更"表的列（含首尾空段共 10 段）
$script:GovCol = @{ Id = 1; Date = 2; Module = 3; Title = 4; Status = 5; Discussion = 6; Plan = 7; Review = 8; PartCount = 10 }

function Join-GovPath([string]$Base, [string[]]$Segments) {
    $p = $Base
    foreach ($s in $Segments) { $p = Join-Path $p $s }
    return $p
}

function Get-GovContext([string]$Root) {
    $docs = Join-Path $Root 'docs'
    return [pscustomobject]@{
        Root        = $Root
        Docs        = $docs
        PlanDir     = Join-Path $docs '06-开发计划'
        ReviewDir   = Join-Path $docs '07-Review报告'
        TemplateDir = Join-GovPath $docs @('03-规范', '模板')
        IndexPath   = Join-Path $docs '00-开发变更索引.md'
        ArchiveDir  = Join-Path $docs '00-索引归档'
        SpecPath    = Join-GovPath $docs @('03-规范', '开发流程与追溯规范.md')
        AgentsPath  = Join-Path $Root 'AGENTS.md'
        LocalWords  = Join-GovPath $Root @('tools', 'governance', 'sensitive-patterns.local.json')
    }
}

function Read-GovText([string]$Path) {
    return [System.IO.File]::ReadAllText($Path, $script:GovUtf8)
}

function Write-GovText([string]$Path, [string]$Text) {
    $dir = Split-Path -Parent $Path
    if (-not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Path $dir | Out-Null }
    [System.IO.File]::WriteAllText($Path, $Text, $script:GovUtf8)
}

function Split-GovLines([string]$Text) {
    if ([string]::IsNullOrEmpty($Text)) { return @() }
    return @($Text -split "`r?`n")
}

function ConvertTo-GovArgString([string[]]$Items) {
    $parts = foreach ($a in $Items) {
        if ($a -eq '') { '""' }
        elseif ($a -notmatch '[\s"]') { $a }
        else { '"' + (($a -replace '(\\*)"', '$1$1\"') -replace '(\\+)$', '$1$1') + '"' }
    }
    return ($parts -join ' ')
}

# 运行 git，按 UTF-8 读取输出（不依赖控制台代码页），不因 stderr 抛错；调用方检查 Code。
function Invoke-GovGit([string]$Root, [string[]]$GitArgs) {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = 'git'
    $psi.Arguments = ConvertTo-GovArgString (@('-C', $Root, '-c', 'core.quotepath=false') + $GitArgs)
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.StandardOutputEncoding = $script:GovUtf8
    $psi.StandardErrorEncoding = $script:GovUtf8
    $psi.CreateNoWindow = $true
    $psi.EnvironmentVariables['GIT_TERMINAL_PROMPT'] = '0'
    $p = [System.Diagnostics.Process]::Start($psi)
    $errTask = $p.StandardError.ReadToEndAsync()
    $out = $p.StandardOutput.ReadToEnd()
    $p.WaitForExit()
    return [pscustomobject]@{ Code = $p.ExitCode; Out = $out; Err = $errTask.Result }
}

# 模块代号只从流程规范第 1 节的表格读取
function Get-GovModuleCodes($Ctx) {
    $codes = New-Object 'System.Collections.Generic.List[string]'
    $inSection = $false
    foreach ($l in (Split-GovLines (Read-GovText $Ctx.SpecPath))) {
        if ($l.StartsWith('## ')) {
            if ($inSection) { break }
            if ($l -match '^## 1\.') { $inSection = $true }
            continue
        }
        if ($inSection -and $l -match '^\|\s*([A-Z][A-Z0-9]+)\s*\|') {
            if (-not $codes.Contains($Matches[1])) { $codes.Add($Matches[1]) }
        }
    }
    if ($codes.Count -eq 0) { throw "没能从 $($Ctx.SpecPath) 第 1 节读到模块代号表。" }
    return $codes.ToArray()
}

# 从状态文字中取出状态词（最长匹配），认不出时返回 $null
function Get-GovStatusKey([string]$Text) {
    if ([string]::IsNullOrWhiteSpace($Text)) { return $null }
    $t = $Text.Trim()
    $all = @(@($script:GovStatusNew) + @($script:GovStatusLegacy) | Sort-Object { $_.Length } -Descending)
    foreach ($s in $all) { if ($t.StartsWith($s)) { return $s } }
    return $null
}

# 读取文件头 "> 名称：值<br>" 中的值，去掉外层反引号
function Get-GovHeaderField([string]$Text, [string]$Name) {
    $m = [regex]::Match($Text, '(?m)^>\s*' + [regex]::Escape($Name) + '：\s*(.*?)\s*(<br>)?\s*$')
    if (-not $m.Success) { return $null }
    $v = $m.Groups[1].Value.Trim()
    if ($v.Length -ge 2 -and $v.StartsWith('`') -and $v.EndsWith('`')) { $v = $v.Substring(1, $v.Length - 2) }
    return $v
}

function ConvertFrom-GovDocName([string]$Name) {
    $m = [regex]::Match($Name, '^(\d{8})_([A-Z][A-Z0-9]+)-(\d{2})_(.+)_(方案讨论|需求计划|开发计划|轻量计划|任务单|Review报告)\.md$')
    if (-not $m.Success) { return $null }
    return [pscustomobject]@{
        Id     = "$($m.Groups[2].Value)-$($m.Groups[1].Value)-$($m.Groups[3].Value)"
        Ymd    = $m.Groups[1].Value
        Module = $m.Groups[2].Value
        Seq    = $m.Groups[3].Value
        Title  = $m.Groups[4].Value
        Suffix = $m.Groups[5].Value
        Kind   = $script:GovKinds[$m.Groups[5].Value]
    }
}

# 讨论稿、计划、任务单和 Review 文件
function Get-GovDocs($Ctx) {
    $list = New-Object 'System.Collections.Generic.List[object]'
    foreach ($d in @($Ctx.PlanDir, $Ctx.ReviewDir)) {
        if (-not (Test-Path -LiteralPath $d)) { continue }
        $folder = Split-Path -Leaf $d
        foreach ($f in @(Get-ChildItem -LiteralPath $d -File -Filter *.md)) {
            $info = ConvertFrom-GovDocName $f.Name
            if ($null -eq $info) { continue }
            $info | Add-Member -NotePropertyName Path -NotePropertyValue $f.FullName
            $info | Add-Member -NotePropertyName Name -NotePropertyValue $f.Name
            $info | Add-Member -NotePropertyName RelFromDocs -NotePropertyValue "$folder/$($f.Name)"
            $list.Add($info)
        }
    }
    return $list.ToArray()
}

function Get-GovDocsFor($Docs, [string]$Id, [string[]]$Kinds) {
    return @($Docs | Where-Object { $_.Id -eq $Id -and ($Kinds -contains $_.Kind) })
}

# 编号的权威状态：需求计划或任务单；没有时用讨论稿
function Get-GovDocStatus($Docs, [string]$Id) {
    $src = @(Get-GovDocsFor $Docs $Id @('Plan', 'Task')) | Select-Object -First 1
    if ($null -eq $src) { $src = @(Get-GovDocsFor $Docs $Id @('Discussion')) | Select-Object -First 1 }
    if ($null -eq $src) { return $null }
    $text = Get-GovHeaderField (Read-GovText $src.Path) '当前状态'
    return [pscustomobject]@{ Doc = $src; Text = $text; Key = (Get-GovStatusKey $text) }
}

function Get-GovLinkCell($Doc) {
    switch ($Doc.Kind) {
        'Discussion' { return "[讨论稿]($($Doc.RelFromDocs))" }
        'Plan' { return "[计划]($($Doc.RelFromDocs))" }
        'Task' { return "[任务单]($($Doc.RelFromDocs))" }
        'Review' { return "[R1]($($Doc.RelFromDocs))" }
    }
    throw "未知文档种类：$($Doc.Kind)"
}

function Get-GovArchiveTexts($Ctx) {
    if (-not (Test-Path -LiteralPath $Ctx.ArchiveDir)) { return @() }
    return @(Get-ChildItem -LiteralPath $Ctx.ArchiveDir -File -Filter *.md | ForEach-Object { Read-GovText $_.FullName })
}

# 读取索引"当前变更"表
function Get-GovIndex($Ctx) {
    $text = Read-GovText $Ctx.IndexPath
    $nl = "`n"
    if ($text.Contains("`r`n")) { $nl = "`r`n" }
    $lines = New-Object 'System.Collections.Generic.List[string]'
    foreach ($l in ($text -split "`r?`n")) { $lines.Add($l) }
    $h = $lines.IndexOf('## 当前变更')
    if ($h -lt 0) { throw "索引中找不到「## 当前变更」标题：$($Ctx.IndexPath)" }
    $sep = -1
    $end = $lines.Count
    for ($i = $h + 1; $i -lt $lines.Count; $i++) {
        $l = $lines[$i]
        if ($l.StartsWith('## ')) { $end = $i; break }
        if ($sep -lt 0) {
            if ($l.StartsWith('|---')) { $sep = $i }
            continue
        }
        if (-not $l.StartsWith('|')) { $end = $i; break }
    }
    if ($sep -lt 0) { throw "索引「当前变更」下找不到表格分隔行：$($Ctx.IndexPath)" }
    $rows = New-Object 'System.Collections.Generic.List[object]'
    for ($i = $sep + 1; $i -lt $end; $i++) {
        $parts = $lines[$i].Split('|')
        $id = ''
        if ($parts.Count -gt 1) { $id = $parts[1].Trim() }
        $rows.Add([pscustomobject]@{ Line = $i; Parts = $parts; Id = $id })
    }
    return [pscustomobject]@{ Lines = $lines; NewLine = $nl; SepLine = $sep; Rows = $rows.ToArray() }
}

function Set-GovIndexRow($Index, $Row) {
    $Index.Lines[$Row.Line] = ($Row.Parts -join '|')
}

function Save-GovIndex($Ctx, $Index) {
    Write-GovText $Ctx.IndexPath ($Index.Lines -join $Index.NewLine)
}

# 归档表格里登记过的编号
function Test-GovIdInArchive([string[]]$ArchiveTexts, [string]$Id) {
    $pattern = '(?m)^\|\s*' + [regex]::Escape($Id) + '\s*\|'
    foreach ($t in $ArchiveTexts) { if ([regex]::IsMatch($t, $pattern)) { return $true } }
    return $false
}
