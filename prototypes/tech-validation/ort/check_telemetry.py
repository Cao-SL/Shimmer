"""D1 检查：在编译产物里查找遥测组件的痕迹。只用标准库，只读文件，不加载也不运行。

用法：python check_telemetry.py --ours <目录> --official <目录> --out <结果.json>

判定：
- 我们的产物：每个标记都必须 0 次；
- 官方包（对照）：“上报地址”和“上报组件代码”两组都至少命中 1 次，否则说明检查方法失效。
两条都满足才算通过。官方包不进产物。

例外要写明，不能当作没有：DirectML.dll 是微软编译好的闭源文件，我们无法去掉它自带的系统遥测事件。
它命中“系统遥测事件组”时单独列为“需要决定”，不算我们编译的库不通过；命中另外两组仍然不通过。
"""

import argparse
import hashlib
import json
import os
import sys
import uuid
from pathlib import Path

# 微软公开头文件里“微软遥测”事件组的编号。带这个编号的 Windows 事件会被系统的诊断数据服务收走上传。
MS_TELEMETRY_GROUP = uuid.UUID("4f50731a-89cf-4782-b3e0-dce8c90476ba").bytes_le

# 组名 -> {说明: 字节串}。文字同时按单字节和 UTF-16 两种写法查。
MARKERS = {
    "上报地址": {
        "events.data.microsoft.com": b"events.data.microsoft.com",
        "OneCollector": b"OneCollector",
    },
    "上报组件代码": {
        "1DS 类名（MSVC）": b"@Events@Applications@Microsoft@@",
        "1DS 类名（Clang）": b"9Microsoft12Applications6Events",
        "1DS 请求格式": b"application/bond-compact-binary",
        "ORT_DISABLE_TELEMETRY 开关": b"ORT_DISABLE_TELEMETRY",
    },
    "系统遥测事件组": {"微软遥测事件组编号": MS_TELEMETRY_GROUP},
}
PREBUILT = {"directml.dll"}
CONTROL_GROUPS = ("上报地址", "上报组件代码")

# 不是遥测的证据，但出现了就要人工看一眼：程序库为什么要用联网接口
NETWORK = [
    b"winhttp.dll", b"wininet.dll", b"ws2_32.dll", b"urlmon.dll", b"libcurl",
    b"CFNetwork.framework", b"Network.framework", b"SystemConfiguration.framework", b"NSURLSession", b"_getaddrinfo",
]
SUFFIXES = {".dll", ".dylib", ".so"}


def scan(path: Path) -> dict:
    data = path.read_bytes()
    lower = data.lower()
    hits = {}
    for group, items in MARKERS.items():
        for name, raw in items.items():
            count = data.count(raw)
            if raw.isascii():
                count += data.count(raw.decode().encode("utf-16-le"))
            hits[f"{group} / {name}"] = count
    return {
        "file": path.name,
        "bytes": len(data),
        "sha256": hashlib.sha256(data).hexdigest(),
        "hits": hits,
        "network": [n.decode() for n in NETWORK if n.lower() in lower],
    }


def scan_dir(root: Path) -> list[dict]:
    files = sorted(p for p in root.rglob("*") if p.suffix in SUFFIXES and p.is_file() and not p.is_symlink())
    if not files:
        sys.exit(f"{root.name} 里没有动态库，无法检查")
    return [scan(p) for p in files]


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--ours", type=Path, required=True)
    parser.add_argument("--official", type=Path, required=True)
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    sys.stdout.reconfigure(encoding="utf-8")

    ours, official = scan_dir(args.ours), scan_dir(args.official)
    problems, decisions = [], []
    for f in ours:
        for name, count in f["hits"].items():
            if count:
                known = f["file"].lower() in PREBUILT and name.startswith("系统遥测事件组 /")
                (decisions if known else problems).append(f"我们的 {f['file']} 命中 {name}：{count} 次")
    for group in CONTROL_GROUPS:
        total = sum(c for f in official for name, c in f["hits"].items() if name.startswith(group + " /"))
        if total == 0:
            problems.append(f"官方包没有命中“{group}”，检查方法可能失效，不能据此下结论")

    for title, files in (("我们的产物", ours), ("官方包（对照）", official)):
        print(f"== {title}")
        for f in files:
            found = [f"{n} {c} 次" for n, c in f["hits"].items() if c]
            print(f"{f['file']}（{f['bytes'] / 1e6:.1f} MB）：{'；'.join(found) or '没有命中'}")
            print(f"    联网接口：{', '.join(f['network']) or '无'}")
    print("结论：" + ("不通过\n" + "\n".join(problems) if problems else "通过"))
    for d in decisions:
        text = f"{d}（闭源文件自带，是否上传由系统的诊断数据设置决定）"
        # 在 GitHub Actions 里发成警告注解，不登录也能看到
        print(f"::warning title=D1 需要决定::{text}" if os.environ.get("GITHUB_ACTIONS") else f"需要决定：{text}")
    if args.out:
        result = {"passed": not problems, "problems": problems, "decisions": decisions, "ours": ours, "official": official}
        args.out.write_text(json.dumps(result, ensure_ascii=False, indent=2), encoding="utf-8")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
