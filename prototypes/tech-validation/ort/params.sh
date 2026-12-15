# ONNX Runtime 的编译参数。编译结果的缓存只看这个文件的哈希：改这里就会重新编译（几个小时）。

ORT_VERSION=1.32.0
ORT_COMMIT=fab30a46491a40f5e4c968b80e8a59acbbb91b53   # v1.32.0 标签指向的提交

ORT_COMMON_ARGS=(
  --config Release
  --build_shared_lib
  --no_telemetry                  # 不编入 1DS 上报组件
  --skip_tests
  --skip_submodule_sync           # 子模块只有网页版编译工具，用不到
  --compile_no_warning_as_error   # 编译器小版本不同会多出警告，不因此失败
  --cmake_extra_defines onnxruntime_BUILD_UNIT_TESTS=OFF
)
# DirectML 和 WebGPU 可以编进同一个库（上游发布 Node.js 包时也是这样编的）
ORT_WINDOWS_ARGS=(--use_dml --use_webgpu --cmake_generator "Visual Studio 17 2022")
ORT_MACOS_ARGS=(--use_coreml --use_webgpu --osx_arch arm64 --apple_deploy_target 14.0)
