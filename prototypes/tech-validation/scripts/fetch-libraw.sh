#!/usr/bin/env bash
# 取 LibRaw 快照版源码（CDDL-1.0 条款，ADR-0007 第 8 条），固定到指定提交。
# 用法：fetch-libraw.sh <目标目录>；编译时用环境变量 LIBRAW_DIR 指向该目录。
set -euo pipefail
commit=81b02b2d1a20fccdf6cc957fe4a689671be37554   # 0.23.0-Snapshot202611
dest="${1:?用法：fetch-libraw.sh <目标目录>}"
if [ "$(git -C "$dest" rev-parse HEAD 2>/dev/null || true)" = "$commit" ]; then echo "已有 LibRaw $commit"; exit 0; fi
git init -q "$dest"
git -C "$dest" fetch -q --depth 1 https://github.com/LibRaw/LibRaw.git "$commit"
git -C "$dest" checkout -q FETCH_HEAD
echo "LibRaw $commit"
