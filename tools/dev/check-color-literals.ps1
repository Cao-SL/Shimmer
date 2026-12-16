<#
.SYNOPSIS
  颜色字面量检查（铁律 6）：界面代码只能用设计 token，不能直接写颜色。
.DESCRIPTION
  检查 src/app/ui 下的 src/、index.html 里的 .ts .tsx .js .jsx .mjs .css .html 文件：
  - #rgb、#rgba、#rrggbb、#rrggbbaa；
  - rgb()、rgba()、hsl()、hsla()、hwb()、lab()、lch()、oklab()、oklch()、color()；
  - CSS 颜色属性里的颜色名（red、white 等）。
  不检查 tokens/（token 的源文件和生成结果本来就是颜色值）。
  某一行确实需要例外时，在同一行写注释 `color-literal-ok: <原因>`，Review 时逐条核对。
  -SelfTest 用内置样例检查本脚本自己。
#>
param([string]$Root, [switch]$SelfTest)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3

$hex = '(?<![\w&/-])#(?:[0-9a-fA-F]{3,4}|[0-9a-fA-F]{6}|[0-9a-fA-F]{8})(?![\w-])'
$func = '(?<![\w-])(?:rgba?|hsla?|hwb|lab|lch|oklab|oklch|color)\(\s*[^)\s]'
$names = 'black|white|red|green|blue|yellow|orange|purple|pink|gray|grey|silver|maroon|navy|teal|olive|lime|aqua|fuchsia|cyan|magenta|brown|gold|indigo|violet'
$prop = "(?i)(?<![\w-])(?:color|background(?:-color)?|border(?:-(?:top|right|bottom|left))?(?:-color)?|outline(?:-color)?|fill|stroke|accent-color|caret-color|text-decoration-color|column-rule-color|box-shadow|text-shadow)\s*[:=]\s*['""]?[^;'""]*\b(?:$names)\b"

function Find-ColorLiterals([string[]]$Lines) {
    $hits = @()
    for ($i = 0; $i -lt $Lines.Count; $i++) {
        $line = $Lines[$i]
        if ($line -match 'color-literal-ok:\s*\S') { continue }
        # URL 和 HTML 实体里的 # 不算
        $scan = $line -replace 'https?://\S+', '' -replace '&#\w+;', ''
        foreach ($p in @($hex, $func, $prop)) {
            $m = [regex]::Match($scan, $p)
            if ($m.Success) { $hits += [pscustomobject]@{ Line = $i + 1; Text = $m.Value.Trim() }; break }
        }
    }
    return , $hits
}

if ($SelfTest) {
    $bad = @(
        'color: #fff;', 'background: #1a1a1aCC;', "const c = '#a85f00'", 'border: 1px solid rgba(0, 0, 0, .1);',
        'fill: oklch(70% 0.1 200)', 'color: red;', "style={{ color: 'white' }}", 'box-shadow: 0 0 2px black', 'background-color:hsl(0 0% 50%)'
    )
    $good = @(
        'color: var(--color-text-primary);', "const id = '#root'", 'a[href="#top"] {}', 'https://example.com/#abcdef',
        "// red-team 不是颜色", 'border: var(--border-width) solid var(--color-border-subtle);', '&#1234;',
        'background: rgba(0,0,0,.1); /* color-literal-ok: 自检样例 */', 'const redraw = true', 'grid-area: canvas;'
    )
    $failed = 0
    foreach ($s in $bad) { if ((Find-ColorLiterals @($s)).Count -ne 1) { Write-Host "应报未报：$s"; $failed++ } }
    foreach ($s in $good) { if ((Find-ColorLiterals @($s)).Count -ne 0) { Write-Host "误报：$s"; $failed++ } }
    if ($failed) { Write-Host "颜色字面量检查自检失败 $failed 项"; exit 1 }
    Write-Host "颜色字面量检查自检通过（$($bad.Count + $good.Count) 个样例）"
    exit 0
}

if (-not $Root) { $Root = Join-Path $PSScriptRoot '..\..\src\app\ui' }
$Root = (Resolve-Path $Root).Path
$files = @(Get-ChildItem (Join-Path $Root 'src') -Recurse -File -Include *.ts, *.tsx, *.js, *.jsx, *.mjs, *.css, *.html)
$index = Join-Path $Root 'index.html'
if (Test-Path $index) { $files += Get-Item $index }

$total = 0
foreach ($f in $files) {
    $lines = [IO.File]::ReadAllLines($f.FullName)
    foreach ($h in (Find-ColorLiterals $lines)) {
        $rel = $f.FullName.Substring($Root.Length + 1)
        Write-Host "${rel}:$($h.Line): 颜色字面量 $($h.Text)（请改用设计 token，见 tokens/tokens.json）"
        $total++
    }
}
if ($total) { Write-Host "发现 $total 处颜色字面量"; exit 1 }
Write-Host "颜色字面量检查通过（$($files.Count) 个文件）"
