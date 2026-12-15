@AGENTS.md

## Claude Code 补充

- 上面导入的 `AGENTS.md` 是本仓库唯一的规则来源；这里只写 Claude Code 特有的做法，不重复规则。
- 新建 ChangeId：`powershell -File tools\governance\New-Change.ps1 -Module <模块> -Title <主题> [-Light] [-Discussion [-NoPlan]]`；讨论结论确认后补建同号计划：`-PlanFor <ChangeId> [-LightPlan]`；开发完成后建 Review：`-ReviewFor <ChangeId>`。
- 需要用户确认计划时，把要确认的范围在回复里说清楚，以单独一句问题结尾；不要把"等待确认"扩大到每个实现细节。
- 并行的子任务（调研、只读审查）可以交给子代理；会改文件的工作在同一时间只让一个执行方改同一组文件。
