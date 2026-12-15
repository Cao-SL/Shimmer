// 匿名读取自动构建的结果：任务状态、没有成功的步骤、全部注解。不需要登录，每小时最多 60 次请求。
// 用法：node read-annotations.mjs [运行编号]      不给编号时列出最近的运行
const API = "https://api.github.com/repos/Cao-SL/Shimmer";
const get = async (path) => {
  const r = await fetch(API + path, { headers: { accept: "application/vnd.github+json" } });
  if (!r.ok) throw new Error(`${path}：${r.status} ${await r.text()}`);
  return r.json();
};

const run = process.argv[2];
if (!run) {
  for (const r of (await get("/actions/runs?per_page=10")).workflow_runs) {
    console.log(r.id, r.name, r.status, r.conclusion ?? "-", r.head_sha.slice(0, 7), r.created_at);
  }
} else {
  for (const job of (await get(`/actions/runs/${run}/jobs?per_page=50`)).jobs) {
    console.log(`\n===== ${job.name}：${job.status} ${job.conclusion ?? ""}`);
    for (const s of job.steps.filter((s) => s.conclusion !== "success")) {
      console.log(`步骤 ${s.number} ${s.name}：${s.status} ${s.conclusion ?? ""}`);
    }
    for (const a of await get(`/check-runs/${job.id}/annotations?per_page=100`)) {
      console.log(`[${a.annotation_level}] ${a.title ?? ""}\n${a.message}`);
    }
  }
}
