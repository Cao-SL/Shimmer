@AGENTS.md

## Claude Code 补充

- 上面导入的 `AGENTS.md` 是本仓库唯一的规则来源；这里只写 Claude Code 特有的做法，不重复规则。
- 治理脚本（完整命令表见流程规范第 15 节），用 `powershell -File tools\governance\<脚本>` 运行：
  - 新建：`New-Change.ps1 -Module <模块> -Title <主题>` 建需求计划；加 `-Task` 建任务单；加 `-Discussion [-NoPlan]` 先建讨论稿；无法联网时加 `-Offline`。
  - 讨论结论确认后补建需求计划：`-PlanFor <ChangeId>`；开发完成后建 Review：`-ReviewFor <ChangeId>`；生成证据：`-EvidenceFor <ChangeId>`；按文件头同步索引：`-Sync`。
  - 检查：`Test-Governance.ps1`；提交前加 `-Staged`，或用 `-Base <commit>` 检查一段改动。
  - 改了治理脚本后重跑 `tools\governance\tests\Run-GovernanceTests.ps1`。
- 需要用户确认计划时，把要确认的范围在回复里说清楚，以单独一句问题结尾；不要把"等待确认"扩大到每个实现细节。
- 并行的子任务（调研、只读审查）可以交给子代理；会改文件的工作在同一时间只让一个执行方改同一组文件。
