# 技术验证（ARCH-20261216-03）

只用来回答 ADR-0007 的技术栈行不行，**不是产品代码，不进产品**。范围和通过标准见
`docs/06-开发计划/20261216_ARCH-03_技术栈选型_需求计划.md`。

| 目录 | 内容 | 对应验证项 |
|---|---|---|
| `crates/tv-core` | 图像类型、三步调整、CPU 与 GPU 两种渲染器 | B |
| `crates/tv-raw-sys` | LibRaw 的薄 C 接口（LibRaw 源码不入库，用脚本取） | C |
| `crates/tv-decode` | 解码子进程、跨进程传图、超时与重启 | C |
| `crates/tv-cli` | 命令行测试工具，输出结果 JSON | 全部 |
| `app` | Tauri 验证界面：拖动延迟、传图方式比较、崩溃上报检查 | A、D |
| `samples/manifest.json` | CC0 样张清单；RAW 文件不入库 | C |
| `scripts` | 取依赖、取样张 | — |

结果 JSON 只含系统版本、显卡型号、驱动版本和数字，不含电脑名、用户名、路径和网络地址。
