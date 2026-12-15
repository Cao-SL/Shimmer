#!/usr/bin/env bash
# 按 samples/manifest.json 下载 CC0 样张并校验 SHA-256。已存在且校验通过的跳过。
# 用法：fetch-samples.sh <目标目录>
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
dest="${1:?用法：fetch-samples.sh <目标目录>}"
mkdir -p "$dest"
sha() { if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1; }
node -e '
  const m = JSON.parse(require("fs").readFileSync(process.argv[1], "utf8"));
  for (const s of m.samples) console.log([s.file, s.sha256, s.url].join("\t"));
' "$here/samples/manifest.json" | while IFS=$'\t' read -r file want url; do
  out="$dest/$file"
  if [ -f "$out" ] && [ "$(sha "$out")" = "$want" ]; then echo "已有 $file"; continue; fi
  curl -fsSL --retry 3 --max-time 600 "$url" -o "$out.part"
  got="$(sha "$out.part")"
  if [ "$got" != "$want" ]; then rm -f "$out.part"; echo "校验失败 $file" >&2; exit 1; fi
  mv "$out.part" "$out"; echo "已下载 $file"
done
