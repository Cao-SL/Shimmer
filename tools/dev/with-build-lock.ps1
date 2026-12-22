<#
.SYNOPSIS
  拿到编译锁后运行一条命令，结束后释放；退出码与该命令相同。
.DESCRIPTION
  命令和参数原样转给要运行的程序。不用 param() 声明参数：声明了以后，PowerShell 会把 -D、-p 这类参数
  当成自己的通用参数（-Debug、-PipelineVariable）去匹配，cargo clippy -- -D warnings 就传不过去。
.EXAMPLE
  powershell -File tools\dev\with-build-lock.ps1 cargo build --release
  powershell -File tools\dev\with-build-lock.ps1 cargo clippy --workspace -- -D warnings
#>
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'build-lock.ps1')
. (Join-Path $PSScriptRoot 'build-dirs.ps1')

$command = @($args | ForEach-Object { "$_" })
if ($command.Count -eq 0) { throw '用法：with-build-lock.ps1 <命令> [参数...]' }

$lock = Enter-ShimmerBuildLock -What ($command -join ' ')
try {
    # 用共用编译目录跑 cargo 时，按当前检出目录作废本项目包的旧编译记录（见 build-dirs.ps1）
    if ($env:CARGO_TARGET_DIR -and [IO.Path]::GetFileNameWithoutExtension($command[0]) -ieq 'cargo') {
        $top = & git rev-parse --show-toplevel 2>$null
        if ($LASTEXITCODE -eq 0 -and $top) { Sync-ShimmerTargetCheckout -Target $env:CARGO_TARGET_DIR -Checkout $top }
    }
    $rest = @()
    if ($command.Count -gt 1) { $rest = $command[1..($command.Count - 1)] }
    & $command[0] @rest
    $code = $LASTEXITCODE
} finally {
    Exit-ShimmerBuildLock $lock
}
exit $code
