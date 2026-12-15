#!/usr/bin/env bash
# D1 检查：下载官方预编译包做对照，再用同一方法检查我们的产物。官方包只读不运行，查完就删。
# 用法：check-official.sh <我们的产物目录> <结果.json>
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
. "$here/params.sh"
ours="${1:?}"; result="${2:?}"
# 哈希来自 GitHub 发布页
case "$(uname -s)" in
  Darwin) file="onnxruntime-osx-arm64-$ORT_VERSION.tgz"; want=8ddca23f532b9d4fbb279ba9b08dab6c0ac94fdc9aec2eb44a1db7049216c043 ;;
  *) file="onnxruntime-win-x64-$ORT_VERSION.zip"; want=aaa1d04fcf86bd31e84b90bc0cbde80e632bd0720dcc5d8ba05c4fe45c09d127 ;;
esac
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
curl -fsSL --retry 3 "https://github.com/microsoft/onnxruntime/releases/download/v$ORT_VERSION/$file" -o "$tmp/$file"
python - "$tmp/$file" "$want" "$tmp/official" <<'PY'
import hashlib, shutil, sys
path, want, dest = sys.argv[1:]
got = hashlib.sha256(open(path, "rb").read()).hexdigest()
if got != want:
    sys.exit(f"错误：官方包校验失败，实际 {got}")
shutil.unpack_archive(path, dest)
PY
python "$here/check_telemetry.py" --ours "$ours" --official "$tmp/official" --out "$result"
