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

<#
  换检出目录时作废本项目自己的包的编译记录（2026-12-17 加）。
  共用一份编译目录有个坑：cargo 给工作区成员算的编号不含检出目录的位置，不同工作树里的同名包
  （shimmer、shimmer-contract……）落在同一套编译产物上；判断要不要重编又只看源文件的修改时间，
  所以从工作树 A 换到工作树 B 时，B 里较旧的源文件会被当成"已经编过"，直接用 A 编出来的结果
  （实际遇到过：测试程序里写死的是另一个已删除工作树的路径；contract-gen.exe 是别的分支的版本）。
  做法：编译目录里记下上一次是哪个检出目录用的（.shimmer-checkout）；换了就删掉所有 shimmer* 包的
  fingerprint 目录，让它们重编，第三方依赖照旧复用。必须在持有编译锁时调用。
#>
function Sync-ShimmerTargetCheckout {
    param([Parameter(Mandatory)][string]$Target, [Parameter(Mandatory)][string]$Checkout)
    if (-not (Test-Path -LiteralPath $Target)) { New-Item -ItemType Directory -Force $Target | Out-Null }
    $checkoutFull = [IO.Path]::GetFullPath($Checkout).TrimEnd('\', '/')
    $marker = Join-Path $Target '.shimmer-checkout'
    $last = if (Test-Path -LiteralPath $marker) { (Get-Content -LiteralPath $marker -Raw).Trim() } else { '' }
    if ($last -and ($last -ieq $checkoutFull)) { return }
    # 新布局：<target>\[<三元组>\]<档位>\build\shimmer*\<编号>\fingerprint；旧布局：<档位>\.fingerprint\shimmer*-<编号>
    $removed = 0
    foreach ($buildDir in @(Get-ChildItem -LiteralPath $Target -Directory -Recurse -Depth 2 -Force -ErrorAction SilentlyContinue |
            Where-Object { $_.Name -in @('build', '.fingerprint') })) {
        foreach ($pkg in @(Get-ChildItem -LiteralPath $buildDir.FullName -Directory -Force -Filter 'shimmer*' -ErrorAction SilentlyContinue)) {
            if ($buildDir.Name -eq '.fingerprint') {
                Remove-Item -LiteralPath $pkg.FullName -Recurse -Force; $removed++
                continue
            }
            foreach ($unit in @(Get-ChildItem -LiteralPath $pkg.FullName -Directory -Force -ErrorAction SilentlyContinue)) {
                $fp = Join-Path $unit.FullName 'fingerprint'
                if (Test-Path -LiteralPath $fp) { Remove-Item -LiteralPath $fp -Recurse -Force; $removed++ }
            }
        }
    }
    [IO.File]::WriteAllText($marker, $checkoutFull)
    Write-Host "[编译目录] 换了检出目录（上次：$(if ($last) { $last } else { '无记录' })），作废本项目包的编译记录 $removed 处，本次重编这些包"
}
