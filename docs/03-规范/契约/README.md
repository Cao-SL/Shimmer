# 契约目录

这里存放跨模块共享、需要长期兼容的数据形状。每份契约都带版本号，改动按 L3 处理，并写明旧版本如何升级。

## 现有契约

| 契约 | 说明 | Schema | 消费方 | 来源 |
|---|---|---|---|---|
| 编辑文档 | [编辑文档.md](编辑文档.md) | `edit-document.v1.0.schema.json` | 内核、工程文件、界面、AI | `CORE-20261216-01` |
| 操作登记表 | [操作登记表.md](操作登记表.md) | `operation-registry.v1.1.schema.json` | 内核、界面、以后的 AI 工具定义 | `CORE-20261216-01`、`CORE-20261225-02` |
| 通用操作接口 | [通用操作接口.md](通用操作接口.md) | `operation-interface.v1.0.schema.json` | 界面、测试、远程调试、AI | `CORE-20261216-01` |
| 工程文件 | [工程文件.md](工程文件.md) | `project-files.v1.0.schema.json` | 文件（N07）、导出（N09） | `CORE-20261216-01` |
| 远程调试协议 | [远程调试协议.md](远程调试协议.md) | `remote-debug.v1.0.schema.json` | 测试版的调试服务、开发机上的命令行工具（发布版不带） | `ARCH-20261216-02` |

示例在 [`示例/`](示例/)。决策见 ADR-0008；给其他模块的用法说明见 `docs/02-设计/CORE-契约与通用接口.md`。

计划中、还没有建立的契约：

| 契约 | 内容 | 随哪个需求建立 |
|---|---|---|
| AI 工具（AgentTools） | 暴露给大模型的工具名称、描述、参数 schema，由操作登记表生成 | N15 |
| 对话与意图记录 | `photos/<编号>/intents.json` 的格式 | N15 |
| 图像理解档案 | 人脸、人体、区域等分析结果 | N16 |
| 预设（Preset） | 可复用的编辑片段与适用条件 | N20 |

## 规则

- 一份契约 = 一个 Markdown 说明 + 一个 JSON Schema（`<名称>.v<主>.<次>.schema.json`）+ `示例\` 下的样例。
- 代码中只在唯一的模型模块（`src/crates/shimmer-contract`）里定义对应类型，其他模块引用它，不得各自复制一份数据形状。例外：远程调试协议的类型在 `src/crates/shimmer-remote/src/proto.rs`（同样只有一份），因为发布版不能带上它；它的 schema 由该包的测试 `tests/schema.rs` 核对，设环境变量 `SHIMMER_UPDATE_SCHEMA=1` 运行时重新生成。
- **Schema、登记表导出文件、示例的结果文件、界面用的 TypeScript 类型都由代码生成，不要手改。** 改了类型后在 `src` 下运行 `cargo run -p shimmer-contract --bin contract-gen -- --write`，检查差异后一起提交；`--check` 在有差异时失败（测试和 `verify.ps1` 都会跑）。手写的示例也会被改写成固定格式。
- 次版本号只允许向后兼容的新增；不兼容的变化升主版本号，并附"旧版 → 新版"的单向升级说明和升级代码（`version::MIGRATIONS`）。
- **草案期**：首个对外测试版（0.1）发布之前，四份契约可以用变更单直接修改而不写升级代码，因为还没有任何用户文件。
