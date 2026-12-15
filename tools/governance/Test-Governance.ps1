<#
.SYNOPSIS
  只读检查治理文档和待提交内容；返回 0 表示通过。

.DESCRIPTION
  总是检查：索引（列数、重复编号、链接、状态与文件头一致、文档都已登记）、
  Markdown 相对链接（已跟踪和未忽略的新文件）、AGENTS.md 字节数。
  加 -Base 或 -Staged 时再检查该范围的 git diff --check 和敏感信息。
  敏感信息只报告文件、行号和规则名，从不输出匹配到的内容。
  警告不影响返回值：开发中的复杂任务超过 3 个；已合入（待实测）超过 5 个。
  规则见 docs/03-规范/开发流程与追溯规范.md 第 8、9、10、15 节。
  本文件必须保存为 UTF-8 with BOM。

.EXAMPLE
  .\Test-Governance.ps1
  .\Test-Governance.ps1 -Base origin/main     # 与 origin/main 相比的改动（含未跟踪文件）
  .\Test-Governance.ps1 -Staged               # 提交前检查暂存区
#>
[CmdletBinding(DefaultParameterSetName = 'Repo')]
param(
    [Parameter(Mandatory = $true, ParameterSetName = 'Base')]
    [string]$Base,

    [Parameter(Mandatory = $true, ParameterSetName = 'Staged')]
    [switch]$Staged,

    # 返回结果对象而不是打印并设置退出码（供 New-Change.ps1 -EvidenceFor 使用）
    [switch]$PassThru,

    [string]$Root
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

. (Join-Path $PSScriptRoot 'GovernanceCommon.ps1')

if (-not $Root) { $Root = (Resolve-Path (Join-Path (Join-Path $PSScriptRoot '..') '..')).Path }
$ctx = Get-GovContext $Root

$checks = New-Object 'System.Collections.Generic.List[object]'
$warnings = New-Object 'System.Collections.Generic.List[string]'

function Add-Check([string]$Name, [string]$Summary, $Details) {
    $d = @($Details | Where-Object { $_ })
    $checks.Add([pscustomobject]@{ Name = $Name; Passed = ($d.Count -eq 0); Summary = $Summary; Details = $d })
}

function Get-RelPath([string]$Full) {
    $rootFull = [System.IO.Path]::GetFullPath($Root).TrimEnd('\', '/')
    $f = [System.IO.Path]::GetFullPath($Full)
    if ($f.StartsWith($rootFull, [System.StringComparison]::OrdinalIgnoreCase)) { $f = $f.Substring($rootFull.Length).TrimStart('\', '/') }
    return $f.Replace('\', '/')
}

# ---------- 1. 索引 ----------
$indexProblems = New-Object 'System.Collections.Generic.List[string]'
$docs = Get-GovDocs $ctx
$archive = Get-GovArchiveTexts $ctx
$rowCount = 0
$devCount = 0
$mergedCount = 0
try {
    $index = Get-GovIndex $ctx
    $rowCount = @($index.Rows).Count
    $seen = New-Object 'System.Collections.Generic.HashSet[string]'
    $indexDir = Split-Path -Parent $ctx.IndexPath
    foreach ($row in $index.Rows) {
        $lineNo = $row.Line + 1
        $id = $row.Id
        if ($id -notmatch '^[A-Z][A-Z0-9]+-\d{8}-\d{2}$') { $indexProblems.Add("索引第 $lineNo 行：编号「$id」格式不对"); continue }
        if (-not $seen.Add($id)) { $indexProblems.Add("索引第 $lineNo 行：$id 重复登记") }
        if (Test-GovIdInArchive $archive $id) { $indexProblems.Add("索引第 $lineNo 行：$id 同时出现在归档中") }
        if ($row.Parts.Count -ne $script:GovCol.PartCount) {
            $indexProblems.Add("索引第 $lineNo 行（$id）：应为 8 列，实际 $($row.Parts.Count - 2) 列")
            continue
        }
        foreach ($c in @($script:GovCol.Discussion, $script:GovCol.Plan, $script:GovCol.Review)) {
            foreach ($m in [regex]::Matches($row.Parts[$c], '\]\(([^)\s]+)\)')) {
                $target = Join-Path $indexDir ([uri]::UnescapeDataString($m.Groups[1].Value))
                if (-not (Test-Path -LiteralPath $target)) { $indexProblems.Add("索引第 $lineNo 行（$id）：链接目标不存在 $($m.Groups[1].Value)") }
            }
        }
        foreach ($d in @($docs | Where-Object { $_.Id -eq $id })) {
            if (-not $row.Parts[$script:GovCol.Discussion].Contains($d.RelFromDocs) -and
                -not $row.Parts[$script:GovCol.Plan].Contains($d.RelFromDocs) -and
                -not $row.Parts[$script:GovCol.Review].Contains($d.RelFromDocs)) {
                $indexProblems.Add("索引第 $lineNo 行（$id）：没有链接到 $($d.Name)，可运行 New-Change.ps1 -Sync")
            }
        }
        $rowKey = Get-GovStatusKey $row.Parts[$script:GovCol.Status]
        if ($null -eq $rowKey) { $indexProblems.Add("索引第 $lineNo 行（$id）：状态「$($row.Parts[$script:GovCol.Status].Trim())」不在状态词表里") }
        $st = Get-GovDocStatus $docs $id
        if ($null -ne $st) {
            if ($null -eq $st.Key) {
                $indexProblems.Add("$($st.Doc.Name)：文件头当前状态「$($st.Text)」不在状态词表里")
            }
            elseif ($null -ne $rowKey -and $rowKey -ne $st.Key) {
                $indexProblems.Add("索引第 $lineNo 行（$id）：索引状态「$rowKey」与文件头「$($st.Key)」不一致，可运行 New-Change.ps1 -Sync")
            }
        }
        $isPlan = @(Get-GovDocsFor $docs $id @('Plan')).Count -gt 0
        if ($rowKey -eq '开发中' -and $isPlan) { $devCount++ }
        if ($rowKey -eq '已合入（待实测）') { $mergedCount++ }
    }
    foreach ($id in @($docs | ForEach-Object { $_.Id } | Sort-Object -Unique)) {
        if (-not $seen.Contains($id) -and -not (Test-GovIdInArchive $archive $id)) {
            $indexProblems.Add("$id 有文档但没有登记在索引或归档里，可运行 New-Change.ps1 -Sync")
        }
    }
    foreach ($d in $docs) {
        $dt = Read-GovText $d.Path
        $h = Get-GovHeaderField $dt '变更编号'
        if ($null -eq $h) { $h = Get-GovHeaderField $dt '讨论编号' }   # 讨论稿用「讨论编号」
        if ($null -eq $h) { $indexProblems.Add("$($d.Name)：文件头缺少「变更编号」或「讨论编号」") }
        elseif ($h -ne $d.Id) { $indexProblems.Add("$($d.Name)：文件头变更编号「$h」与文件名不一致") }
    }
}
catch {
    $indexProblems.Add($_.Exception.Message)
}
Add-Check '索引' "$rowCount 行；$(@($docs).Count) 份讨论稿、计划、任务单和 Review" $indexProblems
if ($devCount -gt 3) { $warnings.Add("同时处于「开发中」的复杂任务有 $devCount 个，超过 3 个（流程规范第 9 节）") }
if ($mergedCount -gt 5) { $warnings.Add("「已合入（待实测）」有 $mergedCount 个，超过 5 个，请安排实测（流程规范第 11 节）") }

# ---------- 2. Markdown 相对链接 ----------
$linkProblems = New-Object 'System.Collections.Generic.List[string]'
$mdFiles = @()
$ls = Invoke-GovGit $Root @('ls-files', '--cached', '--others', '--exclude-standard', '--', '*.md')
if ($ls.Code -ne 0) {
    $linkProblems.Add("git ls-files 失败：$($ls.Err.Trim())")
}
else {
    $mdFiles = @(Split-GovLines $ls.Out | Where-Object { $_ } | Sort-Object -Unique)
}
$linkCount = 0
foreach ($rel in $mdFiles) {
    $full = Join-Path $Root $rel
    if (-not (Test-Path -LiteralPath $full)) { continue }   # 已删除但还没暂存
    $dir = Split-Path -Parent $full
    $inFence = $false
    $n = 0
    foreach ($line in (Split-GovLines (Read-GovText $full))) {
        $n++
        if ($line -match '^\s*(```|~~~)') { $inFence = -not $inFence; continue }
        if ($inFence) { continue }
        $plain = [regex]::Replace($line, '`[^`]*`', '')
        foreach ($m in [regex]::Matches($plain, '\]\((<[^>]+>|[^)\s]+)(\s+"[^"]*")?\)')) {
            $t = $m.Groups[1].Value.Trim('<', '>')
            if ($t -match '^[a-zA-Z][a-zA-Z0-9+.-]*:' -or $t.StartsWith('#') -or $t.StartsWith('/') -or $t.Contains('{{')) { continue }
            $t = ($t -split '#')[0]
            if (-not $t) { continue }
            $linkCount++
            $target = Join-Path $dir ([uri]::UnescapeDataString($t))
            if (-not (Test-Path -LiteralPath $target)) { $linkProblems.Add("${rel}:$n 链接目标不存在：$t") }
        }
    }
}
Add-Check 'Markdown 相对链接' "$($mdFiles.Count) 个文件，$linkCount 个相对链接" $linkProblems

# ---------- 3. AGENTS.md 大小 ----------
$agentsProblems = @()
$agentsSize = 0
if (Test-Path -LiteralPath $ctx.AgentsPath) {
    $agentsSize = (Get-Item -LiteralPath $ctx.AgentsPath).Length
    if ($agentsSize -gt 10240) { $agentsProblems = @("AGENTS.md 为 $agentsSize 字节，超过 10240 字节上限") }
}
else {
    $agentsProblems = @('找不到 AGENTS.md')
}
Add-Check 'AGENTS.md 大小' "$agentsSize / 10240 字节" $agentsProblems

# ---------- 4. 指定范围：diff --check 和敏感信息 ----------
if ($PSCmdlet.ParameterSetName -ne 'Repo') {
    $range = '暂存区'
    $diffArgs = @('--cached')
    $untrackedFiles = @()
    if ($PSCmdlet.ParameterSetName -eq 'Base') {
        $rv = Invoke-GovGit $Root @('rev-parse', '--verify', '--quiet', "$Base^{commit}")
        if ($rv.Code -ne 0) { throw "比较起点「$Base」不是有效的提交。" }
        $baseFull = $rv.Out.Trim()
        $range = "$($baseFull.Substring(0, 7)) → 工作区（含未跟踪文件）"
        $diffArgs = @($baseFull)
        $ut = Invoke-GovGit $Root @('ls-files', '--others', '--exclude-standard')
        $untrackedFiles = @(Split-GovLines $ut.Out | Where-Object { $_ })
    }

    # 4.1 git diff --check：只取「文件:行: 问题」，不输出行内容
    $wsProblems = New-Object 'System.Collections.Generic.List[string]'
    $wsPattern = '^(?<f>[^\s+].*?):(?<l>\d+): (?<m>.+?)\.?$'
    $dc = Invoke-GovGit $Root (@('diff', '--check') + $diffArgs)
    if ($dc.Code -ne 0) {
        foreach ($l in (Split-GovLines $dc.Out)) { if ($l -match $wsPattern) { $wsProblems.Add("$($Matches.f):$($Matches.l) $($Matches.m)") } }
        if ($wsProblems.Count -eq 0) { $wsProblems.Add("git diff --check 退出码 $($dc.Code)：$($dc.Err.Trim())") }
    }
    foreach ($f in $untrackedFiles) {
        $r = Invoke-GovGit $Root @('diff', '--no-index', '--check', '--', '/dev/null', $f)
        if ($r.Code -ge 2) {
            foreach ($l in (Split-GovLines $r.Out)) { if ($l -match $wsPattern) { $wsProblems.Add("$($Matches.f):$($Matches.l) $($Matches.m)") } }
        }
    }
    Add-Check 'git diff --check' "$range" $wsProblems

    # 4.2 敏感信息
    $rules = New-Object 'System.Collections.Generic.List[object]'
    function Add-Rule([string]$Name, [string]$Pattern, [scriptblock]$Allow) {
        $rules.Add([pscustomobject]@{ Name = $Name; Regex = (New-Object System.Text.RegularExpressions.Regex($Pattern)); Allow = $Allow })
    }
    Add-Rule '私钥' '-----BEGIN ([A-Z0-9]+ )*PRIVATE KEY( BLOCK)?-----' $null
    Add-Rule 'AWS 访问密钥' '(?<![A-Z0-9])(AKIA|ASIA)[0-9A-Z]{16}(?![A-Z0-9])' $null
    Add-Rule 'GitHub Token' '(gh[pousr]_[A-Za-z0-9]{36,}|github_pat_[A-Za-z0-9_]{40,})' $null
    Add-Rule 'API 密钥（sk- 格式）' '(?<![A-Za-z0-9])sk-(ant-|proj-)?[A-Za-z0-9_-]{24,}' $null
    Add-Rule 'Google API 密钥' 'AIza[0-9A-Za-z_-]{35}' $null
    Add-Rule 'Slack Token' 'xox[abposr]-[A-Za-z0-9-]{10,}' $null
    Add-Rule '密钥赋值' '(?i)(api[_-]?key|secret|token|passw(or)?d)\s*["'']?\s*[:=]\s*["''][^"''\s]{8,}["'']' $null
    Add-Rule '内网 IP' '(?<![\d.])(10(\.\d{1,3}){3}|192\.168(\.\d{1,3}){2}|172\.(1[6-9]|2\d|3[01])(\.\d{1,3}){2}|100\.(6[4-9]|[7-9]\d|1[01]\d|12[0-7])(\.\d{1,3}){2})(?![\d.])' $null
    Add-Rule '邮箱（非 noreply）' '[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}' {
        param($v)
        $v -match '(?i)noreply' -or $v -match '(?i)@example\.(com|org|net)$' -or $v -match '(?i)^git@'
    }
    Add-Rule '手机号' '(?<![\d.])(\+?86[- ]?)?1[3-9]\d{9}(?![\d.])' $null
    Add-Rule '证件号' '(?<![\dA-Za-z])[1-9]\d{5}(19|20)\d{2}(0[1-9]|1[0-2])(0[1-9]|[12]\d|3[01])\d{3}[\dXx](?![\dA-Za-z])' $null
    # 写成 U[s]ers、h[o]me，避免规则文本本身被扫描命中
    Add-Rule '含用户名的本机路径' '(?i)([A-Z]:[\\/]+U[s]ers[\\/]+|(?<![A-Za-z0-9_])/U[s]ers/|(?<![A-Za-z0-9_])/h[o]me/)(?<u>[^\\/\s"''<>`*|:()\[\]?]+)' {
        param($v, $m)
        $m.Groups['u'].Value -match '^(?i)(Public|Default|Shared|All Users|runner|<.*|\{.*|%.*|\$.*|\.\.\.|…)$' -or $m.Groups['u'].Value.StartsWith('<')
    }

    $builtinCount = $rules.Count
    $localNote = '未配置本地词表'
    if (Test-Path -LiteralPath $ctx.LocalWords) {
        $json = Read-GovText $ctx.LocalWords | ConvertFrom-Json
        $k = 0
        if ($json.PSObject.Properties.Name -contains 'words') {
            foreach ($w in @($json.words)) {
                $k++
                if ([string]::IsNullOrWhiteSpace([string]$w)) { continue }
                Add-Rule "本地词表第 $k 项" ('(?i)' + [regex]::Escape([string]$w)) $null
            }
        }
        $j = 0
        if ($json.PSObject.Properties.Name -contains 'patterns') {
            foreach ($p in @($json.patterns)) {
                $j++
                $name = "本地规则第 $j 条"
                if ($p.PSObject.Properties.Name -contains 'name' -and $p.name) { $name = "本地规则：$($p.name)" }
                Add-Rule $name ([string]$p.regex) $null
            }
        }
        $localNote = "本地词表 $k 项、本地规则 $j 条"
    }

    # 收集新增的行：文件 → (行号, 内容)
    $added = New-Object 'System.Collections.Generic.List[object]'
    $du = Invoke-GovGit $Root (@('diff', '-U0', '--no-color', '--no-ext-diff', '--src-prefix=a/', '--dst-prefix=b/') + $diffArgs)
    $cur = $null
    $ln = 0
    foreach ($l in (Split-GovLines $du.Out)) {
        if ($l.StartsWith('+++ ')) {
            $cur = $null
            if ($l.StartsWith('+++ b/')) { $cur = $l.Substring(6) }
            continue
        }
        if ($l.StartsWith('@@')) {
            $hm = [regex]::Match($l, '\+(\d+)')
            $ln = [int]$hm.Groups[1].Value
            continue
        }
        if ($null -ne $cur -and $l.StartsWith('+')) {
            $added.Add([pscustomobject]@{ File = $cur; Line = $ln; Text = $l.Substring(1) })
            $ln++
        }
    }
    foreach ($f in $untrackedFiles) {
        $full = Join-Path $Root $f
        $bytes = [System.IO.File]::ReadAllBytes($full)
        if ($bytes.Length -gt 5MB -or [Array]::IndexOf($bytes, [byte]0) -ge 0) { continue }   # 跳过大文件和二进制
        $n = 0
        foreach ($l in (Split-GovLines ($script:GovUtf8.GetString($bytes)))) {
            $n++
            $added.Add([pscustomobject]@{ File = $f; Line = $n; Text = $l })
        }
    }

    $secretProblems = New-Object 'System.Collections.Generic.List[string]'
    $files = New-Object 'System.Collections.Generic.HashSet[string]'
    foreach ($a in $added) {
        [void]$files.Add($a.File)
        foreach ($r in $rules) {
            foreach ($m in $r.Regex.Matches($a.Text)) {
                if ($null -ne $r.Allow -and (& $r.Allow $m.Value $m)) { continue }
                $secretProblems.Add("$($a.File):$($a.Line) $($r.Name)")
                break
            }
        }
    }
    Add-Check '敏感信息扫描' "$range；$($files.Count) 个文件、$($added.Count) 行新增内容；内置规则 $builtinCount 条，$localNote" $secretProblems
}

# ---------- 输出 ----------
$passed = (@($checks | Where-Object { -not $_.Passed }).Count -eq 0)
$result = [pscustomobject]@{ Passed = $passed; Checks = $checks.ToArray(); Warnings = $warnings.ToArray() }
if ($PassThru) { return $result }

foreach ($c in $checks) {
    $mark = '[通过]'
    if (-not $c.Passed) { $mark = '[失败]' }
    Write-Output "$mark $($c.Name)：$($c.Summary)"
    foreach ($d in $c.Details) { Write-Output "    - $d" }
}
foreach ($w in $warnings) { Write-Output "[警告] $w" }
if ($passed) {
    Write-Output '结果：通过'
    exit 0
}
Write-Output '结果：未通过'
exit 1
