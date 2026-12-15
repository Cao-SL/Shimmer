#!/usr/bin/env bash
# 运行一条命令，日志照常输出；结束后用注解报告用时，失败时附上报错行和末尾内容。
# 用法：run.sh <标题> <命令> [参数…]
set -uo pipefail
title="$1"; shift
here="$(cd "$(dirname "$0")" && pwd)"
# 固定位置：步骤超时被强行结束时这个文件会留下来，由工作流最后一步补发注解
log="${RUNNER_TEMP:-${TMPDIR:-/tmp}}/ci-step.log"
echo "步骤：$title" > "$log"
start=$SECONDS
"$@" 2>&1 | tee -a "$log"
code=${PIPESTATUS[0]}
took=$((SECONDS - start))
if [ "$code" -eq 0 ]; then
  echo "::notice title=$title::完成，用时 ${took} 秒"
else
  echo "退出码 $code，用时 ${took} 秒" >> "$log"
  node "$here/annotate.mjs" failure "$title" "$log"
fi
rm -f "$log"
exit "$code"
