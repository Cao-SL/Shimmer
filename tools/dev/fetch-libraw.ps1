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
# 编译用到的全部源码内容的哈希，算法见下面
$ContentSha256 = 'ac8de3e13347fab4e026a66d134c617f5617b1d900981e1f4cd635b5be9a61ee'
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

# 逐个文件核对内容（ARCH-20261216-02）：编译用到的三个目录和许可证。换行统一成 LF 再算，两种系统上检出的结果相同
$sha = [Security.Cryptography.SHA256]::Create()
$root = (Resolve-Path $Target).Path.TrimEnd('\', '/')
$files = [string[]]@(foreach ($d in 'internal', 'libraw', 'src') { Get-ChildItem (Join-Path $root $d) -Recurse -File | ForEach-Object { $_.FullName.Substring($root.Length + 1).Replace('\', '/') } })
$files += 'LICENSE.CDDL'
[Array]::Sort($files, [StringComparer]::Ordinal)
$latin = [Text.Encoding]::GetEncoding(28591) # 每个字节对应一个字符，只去掉回车，别的不变
$list = foreach ($f in $files) {
    $bytes = $latin.GetBytes($latin.GetString([IO.File]::ReadAllBytes((Join-Path $root $f))).Replace("`r`n", "`n"))
    [BitConverter]::ToString($sha.ComputeHash($bytes)).Replace('-', '').ToLower() + "  $f"
}
$got = [BitConverter]::ToString($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes(($list -join "`n")))).Replace('-', '').ToLower()
if ($got -ne $ContentSha256) { throw "$Target 的内容和登记的不同（$($files.Count) 个文件，SHA-256 $got，应为 $ContentSha256），不使用它" }
Write-Host "内容核对通过：$($files.Count) 个文件，SHA-256 $got"
Write-Host "LibRaw 源码就绪。设置：`$env:SHIMMER_LIBRAW_DIR = '$((Resolve-Path $Target).Path)'"
