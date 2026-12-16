<#
.SYNOPSIS
  测一次拖动延迟（V3 只记录、不设门槛），方法沿用 ARCH-20261216-03。
.DESCRIPTION
  需要带 bench 功能编译的应用：
    cargo build --release -p shimmer --features bench   （先构建界面：pnpm --dir src/app/ui build）
  启动后界面自己在曝光滑块上来回拖 -Repeats 次、每次 -Seconds 秒，把结果写进 drag.json 后退出。
  测量期间窗口要保持在前台、不被遮挡，否则浏览器会降低刷新频率（结果里的 visible 和 rafHz 会显示出来）。
.EXAMPLE
  powershell -File tools\dev\measure-drag.ps1 -Exe <shimmer.exe> -OutDir .tmp\<ChangeId>\<RunId>
#>
param(
    [Parameter(Mandatory)][string]$Exe,
    [Parameter(Mandatory)][string]$OutDir,
    [int]$Repeats = 10,
    [int]$Seconds = 10,
    [string]$DataDir,
    # 额外传给应用的参数，写成一整段命令行，例如 '--renderer cpu'（用 powershell -File 调用时数组会被拼成一个参数）
    [string]$AppArgs = ''
)
$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force $OutDir | Out-Null
$OutDir = (Resolve-Path $OutDir).Path
if (-not $DataDir) { $DataDir = Join-Path $OutDir 'data' }
$result = Join-Path $OutDir 'drag.json'
Remove-Item $result -ErrorAction SilentlyContinue

$all = "--data-dir `"$DataDir`" --bench-drag `"$result`" --repeats $Repeats --seconds $Seconds $AppArgs".Trim()
$app = Start-Process -FilePath $Exe -ArgumentList $all -PassThru
$limit = $Repeats * ($Seconds + 5) + 120
if (-not $app.WaitForExit($limit * 1000)) {
    Stop-Process -Id $app.Id -Force
    throw "超过 $limit 秒还没测完，已结束进程 $($app.Id)"
}
if (-not (Test-Path $result)) { throw "没有生成结果文件（退出码 $($app.ExitCode)），看日志：$DataDir" }
$r = Get-Content $result -Raw -Encoding utf8 | ConvertFrom-Json
"预览通道 $($r.preview)；事件 $($r.events)，缺画面 $($r.missing)，画面一直可见 $($r.visible)，rAF $($r.rafHz.median) Hz"
"输入到画面更新（毫秒）：中位 $($r.inputToUpdate.median)，95 分位 $($r.inputToUpdate.p95)，最大 $($r.inputToUpdate.max)"
"松手到清晰图（毫秒）：中位 $($r.releaseToSharp.median)，95 分位 $($r.releaseToSharp.p95)"
"拖动中每帧渲染（毫秒）：中位 $($r.renderMs.median)，95 分位 $($r.renderMs.p95)；画到画布：中位 $($r.drawMs.median)"
