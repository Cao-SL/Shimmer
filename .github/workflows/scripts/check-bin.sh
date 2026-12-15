#!/usr/bin/env bash
# 运行一个检查程序，并把结果 JSON 发成注解。程序还没有写好时跳过，不算失败。
# 用法：check-bin.sh <程序名> [参数…]     会自动加上 --out results/<程序名>.json
set -uo pipefail
name="$1"; shift
here="$(cd "$(dirname "$0")" && pwd)"
bin="target/release/$name"
[ -f "$bin.exe" ] && bin="$bin.exe"
if [ ! -f "$bin" ]; then
  echo "::warning title=$name::没有这个程序，跳过"
  exit 0
fi
mkdir -p results
out="results/$name.json"
bash "$here/run.sh" "$name" "$bin" "$@" --out "$out"
code=$?
if [ -f "$out" ]; then node "$here/annotate.mjs" notice "$name 结果" "$out" 5; fi
exit $code
