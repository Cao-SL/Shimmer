<#
.SYNOPSIS
  运行一段命令，输出照常显示；失败时把报错行和末尾内容发成注解。run.sh 的 PowerShell 版，给产品构建用。
.DESCRIPTION
  任务日志要登录 GitHub 才能看，注解可以匿名读取（read-annotations.mjs），所以失败原因都走注解。
  用法：run.ps1 <标题> { 命令 }
  命令里的脚本文件用 exit 返回非零、或者抛出错误，都算失败；命令块里不要直接写 exit（会跳过注解），改用 throw。
#>
param([Parameter(Mandatory)][string]$Title, [Parameter(Mandatory)][scriptblock]$Do)
$temp = if ($env:RUNNER_TEMP) { $env:RUNNER_TEMP } else { [IO.Path]::GetTempPath() }
$log = Join-Path $temp 'ci-step.log'
$writer = [IO.StreamWriter]::new($log, $false, [Text.UTF8Encoding]::new($false))
$writer.WriteLine("步骤：$Title")
$started = Get-Date
$global:LASTEXITCODE = 0
$code = 0
try {
    & $Do *>&1 | ForEach-Object {
        $line = "$_"
        Write-Host $line
        $writer.WriteLine($line)
    }
    if ($LASTEXITCODE) { $code = $LASTEXITCODE }
} catch {
    $text = "错误：$($_.Exception.Message)" + [Environment]::NewLine + $_.ScriptStackTrace
    Write-Host $text
    $writer.WriteLine($text)
    $code = 1
}
$took = [int]((Get-Date) - $started).TotalSeconds
if ($code -ne 0) { $writer.WriteLine("退出码 $code，用时 $took 秒") }
$writer.Dispose()
if ($code -eq 0) {
    Write-Host "::notice title=$Title::完成，用时 $took 秒"
} else {
    & node (Join-Path $PSScriptRoot 'annotate.mjs') failure $Title $log
}
Remove-Item $log -ErrorAction SilentlyContinue
exit $code
