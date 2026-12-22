<#
.SYNOPSIS
  联网检查（V8）：启动浮光，记录它和全部子进程（含 WebView2）在一段时间内的网络连接。
.DESCRIPTION
  方法沿用技术验证（ARCH-20261216-03 D3）：每 25 毫秒采样一次系统的 TCP/UDP 连接表，按进程归属。
  除 WebView2 自身的连接外有任何连接即失败；WebView2 的连接单独列出（加 -FailOnWebView2 时也算失败）。
  程序的数据目录放在 -DataDir（默认在本次结果目录下），不写用户目录。
  只支持 Windows。结果写到 -OutDir：net.json（连接明细）、net.txt（摘要）。
.EXAMPLE
  powershell -File tools\dev\net-check.ps1 -Exe <shimmer.exe> -Seconds 600 -OutDir .tmp\<ChangeId>\<RunId>
#>
param(
    [Parameter(Mandatory)][string]$Exe,
    [int]$Seconds = 600,
    [Parameter(Mandatory)][string]$OutDir,
    [string]$DataDir,
    # 额外传给应用的参数，写成一整段命令行，例如 '--bench-drag "x.json" --repeats 60'
    # （用 powershell -File 调用时数组参数会被拼成一个带逗号的字符串，所以不用数组）
    [string]$AppArgs = '',
    # shimmer-net-check.exe 的位置；默认在 CARGO_TARGET_DIR 的 debug 或 release 目录里找
    [string]$Tool,
    [switch]$FailOnWebView2
)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)

New-Item -ItemType Directory -Force $OutDir | Out-Null
$OutDir = (Resolve-Path $OutDir).Path
if (-not $DataDir) { $DataDir = Join-Path $OutDir 'data' }
if (-not $Tool) {
    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { . (Join-Path $PSScriptRoot 'build-dirs.ps1'); (Get-ShimmerBuildDirs).Target }
    $Tool = @('release', 'debug') | ForEach-Object { Join-Path $target "$_\shimmer-net-check.exe" } | Where-Object { Test-Path $_ } | Select-Object -First 1
    if (-not $Tool) { throw "找不到 shimmer-net-check.exe，请先 cargo build -p shimmer-net-check" }
}

$app = Start-Process -FilePath $Exe -ArgumentList ("--data-dir `"$DataDir`" $AppArgs").Trim() -PassThru
Write-Host "已启动 $Exe（进程 $($app.Id)），记录 $Seconds 秒"
try {
    $flags = @('--pid', $app.Id, '--seconds', $Seconds, '--out', (Join-Path $OutDir 'net.json'))
    if ($FailOnWebView2) { $flags += '--fail-on-webview2' }
    & $Tool @flags | Tee-Object -FilePath (Join-Path $OutDir 'net.txt')
    $code = $LASTEXITCODE
} finally {
    # 只关我们自己启动的这个进程；WebView2 子进程随它退出
    if (-not $app.HasExited) {
        $null = $app.CloseMainWindow()
        if (-not $app.WaitForExit(10000)) { Stop-Process -Id $app.Id -Force }
    }
}
if ($code -eq 0) { Write-Host '联网检查通过' } else { Write-Host "联网检查失败（退出码 $code）" }
exit $code
