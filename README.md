# 浮光 Shimmer

AI 驱动的桌面修图软件，面向 Windows 和 macOS。用户可以拖滑块，也可以直接说出想要的效果；AI 先理解画面和意图，再把要求变成一步步可见、可调、可撤销的编辑操作。人像精修（指定部位祛斑、瘦脸、瘦身）和 NAS 共享目录中的照片是重点场景。

> Shimmer is an AI-assisted desktop photo editor for Windows and macOS. Source-available. Free to use; only the author may sell the software; the images you make with it are yours to sell (PolyForm Strict License 1.0.0 with the Shimmer Works Permission 1.0). Documentation is in Chinese.

**当前状态：早期设计阶段，还没有可以使用的程序。** 进度见 [当前状态与交接](docs/00-当前状态与交接.md)。

## 许可证

**源码公开，免费使用；软件只有作者可以出售；用浮光修出的照片可以自由出售。** 许可证是 PolyForm Strict License 1.0.0 加浮光成果许可 1.0，全文见 [LICENSE](LICENSE)（成果许可附中文参考译文，以英文为准）。按开放源代码促进会（OSI）的定义，它不属于开源许可证。

- **可以**：查看源码；免费用于个人学习和爱好等非商业用途；用浮光修图并把成果用于任何用途，包括商业摄影、接单修图、出售照片；公司和工作室可以装在任意台电脑上，由员工使用；为自己使用而修改源码。
- **不可以**：分发浮光的原版或修改版（免费的也不行）；把浮光或其任何部分放进提供给别人的软件或设备；把浮光的功能做成让别人使用的服务（网站、App、插件、编程接口等），例如"客户上传照片、软件自动出图"的网站。
- **用浮光修出的照片归你所有**，可以用于任何用途，包括出售。照片里含有的内置预设、色彩配置等，可以随照片一起使用，但不能单独拿出来卖。这一点写在成果许可的 "Your Outputs" 一节，详见 [ADR-0005](docs/04-决策记录/ADR-0005-许可证改为非商用许可加成果许可.md)。

Copyright 2026 Cao-SL

## 新加入的开发者和 AI 从哪读起

本项目由 AI 开发，按"计划 → 开发 → Review → 报告"的流程管理。依次阅读：

1. [AGENTS.md](AGENTS.md)：所有 AI 助手必须遵守的规则；
2. [当前状态与交接](docs/00-当前状态与交接.md)：现在做到哪、在等什么、下一步做什么；
3. [开发变更索引](docs/00-开发变更索引.md)：每一项变更的状态、计划和 Review；
4. [总览与路线图](docs/00-总览与路线图.md)、[产品需求总纲](docs/01-需求/产品需求总纲.md)、[决策记录](docs/04-决策记录/)。

## 目录

| 路径 | 内容 |
|---|---|
| `AGENTS.md`、`CLAUDE.md` | AI 助手的规则 |
| `docs/` | 全部文档：需求、设计、规范、决策、开发记忆、计划、Review |
| `tools/governance/` | 新建变更编号和文档的脚本 |
| `THIRD-PARTY-NOTICES.md` | 第三方组件和模型的许可登记 |

源码、测试和样张目录在工程骨架阶段建立。技术栈见 [ADR-0007](docs/04-决策记录/ADR-0007-技术栈.md)。

## 提交前必读

仓库托管在 GitHub，**推送即公开**，删除后仍可能留在历史和缓存里。禁止提交密钥和 Token、个人信息（真实姓名、手机号、证件号、住址、个人邮箱等）、内网地址和主机名、私人照片及用户数据。细则见 [AGENTS.md](AGENTS.md) 的"提交与敏感信息"一节。
