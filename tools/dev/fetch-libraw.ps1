# 取 LibRaw 源码到本机（不入库），供 src/crates/shimmer-raw-sys 编译。CORE-20261216-02。
# 固定版本：0.23.0-Snapshot202611，提交 81b02b2d1a20fccdf6cc957fe4a689671be37554（许可证按 CDDL-1.0 使用，见 THIRD-PARTY-NOTICES.md）。
# 用法：
#   powershell -ExecutionPolicy Bypass -File tools\dev\fetch-libraw.ps1 [-Target <目录>] [-From <已有的源码目录>]
# 不给 -From 时用 git 从 LibRaw 官方仓库取固定提交；给 -From 时只复制并核对版本（离线时用）。
# 完成后把环境变量 SHIMMER_LIBRAW_DIR 设为 -Target 指向的目录。
param(
    [string]$Target = (Join-Path $PSScriptRoot '..\..\.tmp\libraw-81b02b2d'),
    [string]$From = ''
)
$ErrorActionPreference = 'Stop'
$Commit = '81b02b2d1a20fccdf6cc957fe4a689671be37554'
$Repo = 'https://github.com/LibRaw/LibRaw.git'

if (Test-Path (Join-Path $Target 'libraw\libraw_version.h')) {
    Write-Host "已有：$Target"
} elseif ($From) {
    New-Item -ItemType Directory -Force $Target | Out-Null
    foreach ($d in 'libraw', 'src', 'internal') {
        Copy-Item -Recurse -Force (Join-Path $From $d) $Target
    }
    foreach ($f in 'LICENSE.CDDL', 'LICENSE.LGPL', 'COPYRIGHT', 'README.md') {
        $p = Join-Path $From $f
        if (Test-Path $p) { Copy-Item -Force $p $Target }
    }
} else {
    git clone --no-checkout --filter=blob:none $Repo $Target
    if ($LASTEXITCODE -ne 0) { throw 'git clone 失败' }
    git -C $Target checkout --quiet $Commit
    if ($LASTEXITCODE -ne 0) { throw "检出 $Commit 失败" }
}

$header = Get-Content -Raw (Join-Path $Target 'libraw\libraw_version.h')
if ($header -notmatch '#define LIBRAW_MINOR_VERSION 23' -or $header -notmatch 'Snapshot202611') {
    throw "$Target 不是固定的版本 0.23.0-Snapshot202611"
}
if (-not (Test-Path (Join-Path $Target 'LICENSE.CDDL'))) {
    throw "$Target 缺 LICENSE.CDDL"
}
Write-Host "LibRaw 源码就绪。设置：`$env:SHIMMER_LIBRAW_DIR = '$((Resolve-Path $Target).Path)'"
