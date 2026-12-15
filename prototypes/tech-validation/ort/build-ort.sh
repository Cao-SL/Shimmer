#!/usr/bin/env bash
# 编译不带遥测的 ONNX Runtime。只在 GitHub Actions 上运行，不要在本机运行（要几个小时和几十 GB 空间）。
# 用法：build-ort.sh configure|build|collect <工作目录> [输出目录]
# 工作目录要短：Windows 上 DXC 的路径很长。中断后保留工作目录，再运行会接着编。
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
. "$here/params.sh"
step="${1:?}"; work="${2:?}"
src="$work/s"; build="$work/b"; tree="$build/Release"
case "$(uname -s)" in
  Darwin) os=macos; args=("${ORT_MACOS_ARGS[@]}") ;;
  MINGW* | MSYS*) os=windows; args=("${ORT_WINDOWS_ARGS[@]}") ;;
  *) echo "只支持 Windows 和 macOS" >&2; exit 2 ;;
esac

case "$step" in
configure)
  if [ "$(git -C "$src" rev-parse HEAD 2>/dev/null || true)" != "$ORT_COMMIT" ]; then
    git init -q "$src"
    git -C "$src" config core.longpaths true
    git -C "$src" config core.autocrlf false
    git -C "$src" fetch -q --depth 1 https://github.com/microsoft/onnxruntime.git "$ORT_COMMIT"
    git -C "$src" checkout -q FETCH_HEAD
  fi
  # --parallel 在 Windows 上决定每个项目同时编几个文件（/MP4）；只生成工程，编译在下一步
  python "$src/tools/ci_build/build.py" --update --build_dir "$build" --parallel 4 \
    "${ORT_COMMON_ARGS[@]}" "${args[@]}"
  # 再从生成结果里确认一遍，免得编几个小时才发现参数没生效
  cache="$tree/CMakeCache.txt"
  grep -E '^onnxruntime_USE_(TELEMETRY|1DS_TELEMETRY|WINDOWS_TELEMETRY|DML|WEBGPU|COREML):' "$cache" || true
  grep -q '^onnxruntime_USE_TELEMETRY:[A-Z]*=OFF' "$cache" || { echo "错误：遥测没有关掉" >&2; exit 1; }
  ;;
build)
  # 运行器只有 3～4 核、7～16 GB 内存，限制并行数。参数用短横线写法，避免 Git Bash 把 /m 当成路径改写
  if [ "$os" = windows ]; then jobs=(-maxcpucount:2 -nodeReuse:False -verbosity:minimal); else jobs=(-j3); fi
  cmake --build "$tree" --config Release --target onnxruntime -- "${jobs[@]}"
  ;;
collect)
  out="${3:?}"
  rm -rf "$out"; mkdir -p "$out/licenses"
  out="$(cd "$out" && pwd)"
  if [ "$os" = windows ]; then
    cp "$tree/Release/onnxruntime.dll" "$tree/Release/DirectML.dll" "$tree/Release/dxcompiler.dll" "$out/"
    cp "$build"/packages/Microsoft.AI.DirectML.*/LICENSE* "$out/licenses/" 2>/dev/null || echo "没找到 DirectML 许可证文件"
    cp "$tree/_deps/dawn-src/third_party/directx-shader-compiler/src/LICENSE.TXT" "$out/licenses/dxc-LICENSE.TXT"
  else
    cp -L "$tree/libonnxruntime.dylib" "$out/"
    minos="$(otool -l "$out/libonnxruntime.dylib" | awk '/minos/ {print $2; exit}')"
    [ "$minos" = 14.0 ] || { echo "错误：最低系统版本是 ${minos}，应为 14.0" >&2; exit 1; }
  fi
  compiler="$(sed -n 's/^set(CMAKE_CXX_COMPILER_\(ID\|VERSION\) "\(.*\)")$/\2/p' "$tree"/CMakeFiles/3.*/CMakeCXXCompiler.cmake | tr -d '\r' | xargs)"
  cp "$src/LICENSE" "$out/licenses/onnxruntime-LICENSE"
  cp "$src/ThirdPartyNotices.txt" "$out/licenses/onnxruntime-ThirdPartyNotices.txt"
  cp "$tree/_deps/dawn-src/LICENSE" "$out/licenses/dawn-LICENSE"
  {
    echo "ONNX Runtime $ORT_VERSION（$ORT_COMMIT），自行编译，编译时关闭遥测"
    echo "参数：${ORT_COMMON_ARGS[*]} ${args[*]}"
    echo "编译器：$compiler；CMake $(cmake --version | head -1 | cut -d' ' -f3)；运行器镜像 ${ImageOS:-?} ${ImageVersion:-?}"
    python - "$out" <<'PY'
import hashlib, pathlib, sys
for p in sorted(pathlib.Path(sys.argv[1]).iterdir()):
    if p.suffix in (".dll", ".dylib"):
        print(f"{p.name} {p.stat().st_size} 字节 sha256 {hashlib.sha256(p.read_bytes()).hexdigest()}")
PY
  } > "$out/BUILD-INFO.txt"
  cat "$out/BUILD-INFO.txt"
  ;;
*) echo "不认识的步骤 $step" >&2; exit 2 ;;
esac
