# 验证项 E：运行一条编译命令，记录耗时和内存峰值，结果写成 JSON。
# 用法：powershell -File measure-build.ps1 -Out <结果.json> -- cargo build --locked ...
# 每 500 毫秒采样一次：
#   buildWorkingSetMB  编译相关进程（cargo、rustc、cl、link、构建脚本等）工作集之和
#   systemUsedMB       整机已用物理内存（总量减可用）
#   commitMB           整机已提交内存（超过物理内存说明在用页面文件）
# 采样会漏掉不到 500 毫秒的短暂峰值，峰值是偏小的估计。
param(
    [Parameter(Mandatory)] [string] $Out,
    [Parameter(Mandatory, ValueFromRemainingArguments)] [string[]] $Command
)
$ErrorActionPreference = 'Stop'
$names = 'cargo', 'rustc', 'cl', 'link', 'lld-link', 'mspdbsrv', 'vctip', 'cvtres', 'rc', 'node', 'clippy-driver'
$os = { Get-CimInstance Win32_OperatingSystem }
$o = & $os
$totalMB = [math]::Round($o.TotalVisibleMemorySize / 1024)
$before = [math]::Round(($o.TotalVisibleMemorySize - $o.FreePhysicalMemory) / 1024)

$exe, $rest = $Command
$psi = New-Object System.Diagnostics.ProcessStartInfo
$psi.FileName = (Get-Command $exe).Source
$psi.Arguments = ($rest | ForEach-Object { if ($_ -match '\s') { '"' + $_ + '"' } else { $_ } }) -join ' '
$psi.UseShellExecute = $false
$start = Get-Date
$p = [System.Diagnostics.Process]::Start($psi)

$peak = @{ build = 0; system = 0; commit = 0; processes = 0 }
while (-not $p.HasExited) {
    $procs = Get-Process -ErrorAction SilentlyContinue | Where-Object { $names -contains $_.ProcessName -or $_.ProcessName -like 'build-script-*' }
    $ws = ($procs | Measure-Object WorkingSet64 -Sum).Sum / 1MB
    $o = & $os
    $used = ($o.TotalVisibleMemorySize - $o.FreePhysicalMemory) / 1024
    $commit = ($o.TotalVirtualMemorySize - $o.FreeVirtualMemory) / 1024
    if ($ws -gt $peak.build) { $peak.build = $ws }
    if ($used -gt $peak.system) { $peak.system = $used }
    if ($commit -gt $peak.commit) { $peak.commit = $commit }
    if ($procs.Count -gt $peak.processes) { $peak.processes = $procs.Count }
    Start-Sleep -Milliseconds 500
}
$p.WaitForExit()
$seconds = ((Get-Date) - $start).TotalSeconds
$result = [ordered]@{
    command          = ($Command -join ' ')
    exitCode         = $p.ExitCode
    seconds          = [math]::Round($seconds, 1)
    totalMemoryMB    = $totalMB
    systemUsedBeforeMB = $before
    peakBuildWorkingSetMB = [math]::Round($peak.build)
    peakSystemUsedMB = [math]::Round($peak.system)
    peakCommitMB     = [math]::Round($peak.commit)
    peakBuildProcesses = $peak.processes
    logicalCpus      = [Environment]::ProcessorCount
}
$result | ConvertTo-Json | Set-Content -Encoding utf8 $Out
$result | Format-List | Out-Host
exit $p.ExitCode
