<#
.SYNOPSIS
  拿到编译锁后运行一条命令，结束后释放；退出码与该命令相同。
.EXAMPLE
  powershell -File tools\dev\with-build-lock.ps1 cargo build --release
#>
param([Parameter(Mandatory, ValueFromRemainingArguments)][string[]]$Command)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'build-lock.ps1')

$lock = Enter-ShimmerBuildLock -What ($Command -join ' ')
try {
    $rest = @()
    if ($Command.Count -gt 1) { $rest = $Command[1..($Command.Count - 1)] }
    & $Command[0] @rest
    $code = $LASTEXITCODE
} finally {
    Exit-ShimmerBuildLock $lock
}
exit $code
