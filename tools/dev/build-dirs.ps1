<#
.SYNOPSIS
  全机共用一份编译目录：所有分支、工作树和终端都编译到主目录的 src\target。
.DESCRIPTION
  负责人要求（2026-12-16）：编译输出只能有一份，不能按分支或工作树各编一份（之前按分支放，6 份共约 27.5 GB）。
  用法（点引用后调用）：
    . "$PSScriptRoot\build-dirs.ps1"
    $dirs = Get-ShimmerBuildDirs
  返回：
    Root    主目录（工作树也指向主目录，按 git 的公共目录找）
    Target  <主目录>\src\target            —— CARGO_TARGET_DIR
    Store   <主目录>\src\target\pnpm-store —— npm_config_store_dir（pnpm 内容仓库，各工作树硬链接到这里）
    Cache   <主目录>\src\target\pnpm-cache —— npm_config_cache_dir（不设会写到 C 盘）
  都是可再生产物，cargo clean 会一并清掉。并发编译由编译锁（build-lock.ps1）和 cargo 自己的目录锁排队。
#>

function Get-ShimmerBuildDirs {
    $here = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
    $common = & git -C $here rev-parse --path-format=absolute --git-common-dir 2>$null
    $root = if ($LASTEXITCODE -eq 0 -and $common) { Split-Path -Parent ([IO.Path]::GetFullPath($common)) } else { $here }
    $target = Join-Path (Join-Path $root 'src') 'target'
    [pscustomobject]@{
        Root   = $root
        Target = $target
        Store  = Join-Path $target 'pnpm-store'
        Cache  = Join-Path $target 'pnpm-cache'
    }
}
