<#
.SYNOPSIS
  日志检查（V9）：日志里不得有像素数据、密钥样式的字符串和本机文件路径，文件大小不超过上限。
.DESCRIPTION
  检查目录里的 shimmer*.log：
  - 像素数据样式：连续 32 个以上的数字列表（如 "12, 34, 56, ..."）、64 个字符以上的 base64 或十六进制串；
  - 密钥样式：sk- 开头的长串、AKIA 开头的 AWS 键、Bearer 后面跟的值、32 个字符以上的字母数字串；
    日志模块会把这些换成 [已隐藏]，出现原文就说明漏了；
  - 本机文件路径：盘符路径（C:\…、D:/…）、网络共享（\\主机\…）、各系统的用户目录，里面常有用户名和照片名；
  - 每个文件不超过 1 MiB（与 shimmer-platform/src/logging.rs 的 MAX_FILE_BYTES 相同），最多两个文件（当前和上一个）。
  加 -AuditDir 时同样检查测试版的审计日志 audit*.jsonl（ARCH-20261216-02）：另查配对码样式（8 位数字），
  客户端编号（32 个十六进制字符，不是密钥）和代替路径的短哈希（# 加 8 位，可能碰巧全是数字）除外；大小上限见 shimmer-remote/src/audit.rs。
  两种日志都查这台电脑的用户名和计算机名。
.EXAMPLE
  powershell -File tools\dev\check-log.ps1 -LogDir .tmp\<ChangeId>\<RunId>\data\logs
#>
param([Parameter(Mandatory)][string]$LogDir, [string]$AuditDir = '')
$ErrorActionPreference = 'Stop'
$maxBytes = 1MB
$patterns = [ordered]@{
    '数字列表（像素数据样式）' = '(?:\b\d{1,5}\s*,\s*){32,}'
    'base64 长串' = '[A-Za-z0-9+/]{64,}={0,2}'
    '十六进制长串' = '\b[0-9a-fA-F]{64,}\b'
    'sk- 密钥' = 'sk-[A-Za-z0-9_-]{20,}'
    'AWS 访问键' = 'AKIA[0-9A-Z]{16}'
    'Bearer 令牌' = '(?i)bearer\s+(?!\[已隐藏\])\S{8,}'
    '盘符路径' = '(?<![A-Za-z])[A-Za-z]:[\\/](?!/)'
    '网络共享路径' = '(?<![\\\w:])\\\\[^\\\s]+\\'
    '用户目录' = '(?i)[\\/](?:Users|home)[\\/]'
    '长字母数字串' = '\b[A-Za-z0-9_-]{32,}\b'
}

# 不把名字本身打印出来
foreach ($k in 'USERNAME', 'COMPUTERNAME') {
    $name = [Environment]::GetEnvironmentVariable($k)
    if ($name -and $name.Length -ge 3) { $patterns["本机的 $k"] = '(?i)(?<![A-Za-z0-9])' + [regex]::Escape($name) + '(?![A-Za-z0-9])' }
}

$files = @(Get-ChildItem $LogDir -File -Filter 'shimmer*.log')
if (-not $files) { Write-Host "目录里没有日志文件：$LogDir"; exit 1 }
$problems = @()
if ($files.Count -gt 2) { $problems += "日志文件有 $($files.Count) 个，应最多 2 个" }
if ($AuditDir) {
    $audit = @(Get-ChildItem $AuditDir -File -Filter 'audit*.jsonl')
    if (-not $audit) { Write-Host '目录里没有审计日志'; exit 1 }
    $files += $audit
    $patterns['配对码样式'] = '(?<![#0-9A-Za-z])\d{4} ?\d{4}(?![0-9A-Za-z])'
}
$lines = 0
foreach ($f in $files) {
    $limit = if ($f.Name -like 'audit*') { 2 * $maxBytes + 4KB } else { $maxBytes }
    if ($f.Length -gt $limit) { $problems += "$($f.Name) 有 $($f.Length) 字节，超过上限 $limit" }
    $n = 0
    foreach ($line in [IO.File]::ReadAllLines($f.FullName)) {
        $n++
        if ($f.Name -like 'audit*') { $line = $line -replace '"id":"[0-9a-f]{32}"', '"id":"-"' }
        foreach ($k in $patterns.Keys) {
            $m = [regex]::Match($line, $patterns[$k])
            if ($m.Success) {
                $shown = if ($k -like '本机的*') { '不显示' } elseif ($m.Value.Length -gt 12) { $m.Value.Substring(0, 6) + '…' } else { $m.Value }
                $problems += "$($f.Name):${n}：$k（$shown）"
            }
        }
    }
    $lines += $n
}
if ($problems) {
    $problems | ForEach-Object { Write-Host $_ }
    Write-Host "日志检查失败：$($problems.Count) 处"
    exit 1
}
Write-Host "日志检查通过：$($files.Count) 个文件，共 $lines 行，最大 $(($files | Measure-Object Length -Maximum).Maximum) 字节"
