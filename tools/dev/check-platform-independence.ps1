<#
.SYNOPSIS
  平台无关检查（铁律 5）：shimmer-core、shimmer-contract、shimmer-io、shimmer-export 里不得有 Windows 或 macOS 专用的代码。
.DESCRIPTION
  1. 源码里不得出现按平台区分的条件编译：cfg(windows)、cfg(unix)、target_os、target_family、target_vendor、target_env。
  2. Cargo.toml 里不得有按平台区分的依赖（[target.'cfg(...)'.dependencies]）。
  3. 不得直接依赖平台专用的包（windows、windows-sys、winapi、webview2-com、objc2 系列、core-foundation、cocoa 等）。
  这三个包在两个平台上编译的是同一份源码；第三方库内部怎么区分平台不在此检查。
  平台差异只能放在 shimmer-platform 和 src-tauri。
#>
param([string]$Workspace)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3

$packages = 'shimmer-core', 'shimmer-contract', 'shimmer-io', 'shimmer-export'
$bannedCrates = '^(windows|windows-sys|windows-core|windows-version|winapi|winreg|webview2-com|wry|tao|tauri|objc|objc2(-.*)?|block2|core-foundation(-sys)?|core-graphics|cocoa|security-framework|libc|nix|gtk|glib|webkit2gtk)$'
$cfgPattern = '\bcfg!?\s*\(.*\b(windows|unix|target_os|target_family|target_vendor|target_env)\b'

if (-not $Workspace) { $Workspace = Join-Path $PSScriptRoot '..\..\src' }
$Workspace = (Resolve-Path $Workspace).Path
$meta = & cargo metadata --format-version 1 --no-deps --manifest-path (Join-Path $Workspace 'Cargo.toml') | ConvertFrom-Json
if ($LASTEXITCODE -ne 0) { throw 'cargo metadata 失败' }

$problems = @()
foreach ($name in $packages) {
    $pkg = $meta.packages | Where-Object { $_.name -eq $name }
    if (-not $pkg) { $problems += "找不到包 $name"; continue }
    foreach ($dep in $pkg.dependencies) {
        if ($dep.target) { $problems += "${name}：依赖 $($dep.name) 只在 $($dep.target) 上使用，平台差异请放到 shimmer-platform" }
        if ($dep.name -match $bannedCrates) { $problems += "${name}：直接依赖了平台专用的包 $($dep.name)" }
    }
    $dir = Split-Path $pkg.manifest_path
    foreach ($f in Get-ChildItem $dir -Recurse -File -Include *.rs | Where-Object { $_.FullName -notmatch '[\\/]target[\\/]' }) {
        $lines = [IO.File]::ReadAllLines($f.FullName)
        for ($i = 0; $i -lt $lines.Count; $i++) {
            if ($lines[$i] -match $cfgPattern) {
                $problems += "$($f.FullName.Substring($Workspace.Length + 1)):$($i + 1)：按平台区分的条件编译 $($lines[$i].Trim())"
            }
        }
    }
}

if ($problems) {
    $problems | ForEach-Object { Write-Host $_ }
    Write-Host "平台无关检查失败：$($problems.Count) 处"
    exit 1
}
Write-Host "平台无关检查通过（$($packages -join '、')）"
