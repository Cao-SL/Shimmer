<#
.SYNOPSIS
  编测试版（ARCH-20261216-02）：带远程调试和 RAW 解码的免安装包，只支持 Windows。
.DESCRIPTION
  产出 <OutDir>\Shimmer-Test\：shimmer.exe、shimmer-decode-worker.exe、启动测试版.cmd、说明.txt。
  启动脚本把数据放在程序旁边的 data 目录，不和发布版混用。
  编译器是 nightly 时拒绝：curve25519-dalek 的已知公告只在 nightly 上有影响（设计文档第 3 节）。用的 rustc 版本写进程序和说明。
  编完核对：程序和界面里搜得到远程调试（和发布版检查用同一套特征）；解码子进程报告自己带 LibRaw。
  本地运行时经过编译锁、用共用的编译目录；GitHub 上直接编。界面依赖要先装好（verify.ps1 的 ui-deps）。
  注意：编译目录里的 release\shimmer.exe 会变成测试版，要发布版就重新编。
.EXAMPLE
  powershell -File tools\dev\build-test-edition.ps1 -LibRaw <LibRaw 源码目录> -OutDir .tmp\<ChangeId>\<RunId>
#>
param([Parameter(Mandatory)][string]$LibRaw, [Parameter(Mandatory)][string]$OutDir)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'build-lock.ps1')
. (Join-Path $PSScriptRoot 'build-dirs.ps1')
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$ui = Join-Path $repo 'src\app\ui'
$isCI = [bool]$env:CI
$LibRaw = (Resolve-Path $LibRaw).Path
New-Item -ItemType Directory -Force $OutDir | Out-Null
$OutDir = (Resolve-Path $OutDir).Path

$rustc = (& rustc --version | Out-String).Trim()
if ($LASTEXITCODE -or -not $rustc) { throw '找不到 rustc，编不了测试版' }
# curve25519-dalek 看到 nightly 就启用 AVX-512 实现，那份实现有安全公告（RUSTSEC-2026-0620）
if ($rustc -match 'nightly') { throw "编译器是 $rustc。测试版不能用 nightly 编：它会启用 curve25519-dalek 有安全公告的实现（RUSTSEC-2026-0620）。换成正式版再编" }

$saved = @{}
function Set-BuildEnv([string]$Name, [string]$Value) {
    $saved[$Name] = [Environment]::GetEnvironmentVariable($Name)
    [Environment]::SetEnvironmentVariable($Name, $Value)
}
function Invoke-Step([string]$Name, [scriptblock]$Do) {
    Write-Host "== $Name"
    $global:LASTEXITCODE = 0
    & $Do
    if ($LASTEXITCODE) { throw "$Name 失败（退出码 $LASTEXITCODE）" }
}

$lock = $null
Push-Location $repo
try {
    if ($isCI) {
        $target = Join-Path $repo 'src\target'
    } else {
        $dirs = Get-ShimmerBuildDirs
        $target = $dirs.Target
        Set-BuildEnv 'npm_config_store_dir' $dirs.Store
        Set-BuildEnv 'npm_config_cache_dir' $dirs.Cache
        if (-not $env:CARGO_BUILD_JOBS) { Set-BuildEnv 'CARGO_BUILD_JOBS' '2' }
        $lock = Enter-ShimmerBuildLock -What '编测试版'
        Sync-ShimmerTargetCheckout -Target $target -Checkout $repo
    }
    Set-BuildEnv 'CARGO_TARGET_DIR' $target
    Set-BuildEnv 'SHIMMER_REMOTE_DEBUG' '1'
    Set-BuildEnv 'SHIMMER_LIBRAW_DIR' $LibRaw
    Set-BuildEnv 'SHIMMER_REQUIRE_LIBRAW' '1' # 没有 LibRaw 就失败，不编出不能解 RAW 的测试版

    Invoke-Step '界面' { pnpm --dir $ui run build }
    Invoke-Step '主程序' { cargo build --manifest-path src\Cargo.toml --locked --release -p shimmer --features remote-debug }
    Invoke-Step '解码子进程' { cargo build --manifest-path src\Cargo.toml --locked --release -p shimmer-decode --bin shimmer-decode-worker }
    $app = Join-Path $OutDir 'Shimmer-Test'
    New-Item -ItemType Directory -Force $app | Out-Null
    Copy-Item (Join-Path $target 'release\shimmer.exe'), (Join-Path $target 'release\shimmer-decode-worker.exe') $app -Force
} finally {
    Exit-ShimmerBuildLock $lock
    foreach ($k in $saved.Keys) { [Environment]::SetEnvironmentVariable($k, $saved[$k]) }
    Pop-Location
}

Invoke-Step '确认是测试版' { node (Join-Path $PSScriptRoot 'check-release-clean.mjs') --exe (Join-Path $app 'shimmer.exe') --dist (Join-Path $ui 'dist-remote') --expect remote }
# 主程序是窗口程序，接管道才会等它结束
$info = & (Join-Path $app 'shimmer.exe') --app-info | Out-String | ConvertFrom-Json
$version = $info.rawDecoder
if (-not $version) { throw "主程序报告没有 RAW 解码：$($info | ConvertTo-Json -Compress)" }
if ($info.rustc -ne $rustc) { throw "主程序是用 $($info.rustc) 编的，和检查过的 $rustc 不同" }
Write-Host "主程序报告：带 LibRaw $version，编译器 $rustc，提交 $($info.commit)，有没提交的改动：$($info.dirty)"

# 批处理文件用系统代码页读，内容只用 ASCII
[IO.File]::WriteAllText((Join-Path $app '启动测试版.cmd'), "@start `"`" `"%~dp0shimmer.exe`" --data-dir `"%~dp0data`"`r`n", [Text.Encoding]::ASCII)
$commit = & git -C $repo rev-parse HEAD
[IO.File]::WriteAllText((Join-Path $app '说明.txt'), @"
浮光 测试版（带远程调试，只用来测试）
提交：$commit
LibRaw：$version
编译器：$rustc

1. 解压到本机磁盘的一个文件夹，双击"启动测试版.cmd"。数据放在旁边的 data 文件夹，删掉文件夹就清干净了。
2. 程序没有签名，Windows 可能提示"已保护你的电脑"，点"更多信息"再点"仍要运行"。
3. 需要远程调试时：设置 → 开发者 → 打开"允许远程调试"。Windows 弹出防火墙提示时点"允许"（只勾专用网络）。
   把屏幕上的地址和配对码告诉开发助手。不用时点窗口顶部的"远程调试中"就关掉。
"@, [Text.UTF8Encoding]::new($true))
Write-Host "测试版在 $app"
Get-ChildItem $app | ForEach-Object { '{0}  {1} 字节' -f $_.Name, $_.Length }
