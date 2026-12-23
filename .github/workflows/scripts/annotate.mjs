// 把文件内容发成 GitHub 注解。任务日志要登录才能看，注解可以匿名读取，所以关键内容都走注解。
// 用法：
//   node annotate.mjs <notice|warning|error> <标题> <文件> [最多几条]   从头发
//   node annotate.mjs failure <标题> <文件>                            摘出报错行一条，再发末尾几条
// 上限（GitHub 规定）：每条消息 4096 字符，每步每种 10 条，每个任务 50 条。
import { readFileSync } from "node:fs";

const CHUNK = 3800;
const [, , level, title, file, max = "3"] = process.argv;

const escape = (s) => s.replaceAll("%", "%25").replaceAll("\r", "%0D").replaceAll("\n", "%0A");
const escapeTitle = (s) => escape(s).replaceAll(":", "%3A").replaceAll(",", "%2C");
const emit = (kind, name, text) => console.log(`::${kind} title=${escapeTitle(name)}::${escape(text)}`);

const lines = readFileSync(file, "utf8")
  .replace(/\x1b\[[0-9;?]*[A-Za-z]/g, "")
  .split(/\r?\n/)
  .map((l) => l.trimEnd().slice(0, 1000))
  .filter(Boolean);

// 按整行切块，每块不超过上限
function chunks(list) {
  const out = [];
  let cur = "";
  for (const line of list) {
    if (cur && cur.length + line.length + 1 > CHUNK) {
      out.push(cur);
      cur = "";
    }
    cur += (cur ? "\n" : "") + line;
  }
  if (cur) out.push(cur);
  return out;
}

function send(kind, parts) {
  parts.forEach((p, i) => emit(kind, parts.length > 1 ? `${title}（${i + 1}/${parts.length}）` : title, p));
}

if (level === "failure") {
  const bad = /\berror\b|\bfatal\b|FAILED|panicked|错误|失败|不通过/i;
  // 通过的测试不算报错：名字里带"错误""失败"的测试、"0 failed"的小结都会被上面的规则误中
  const fine = /^test .* \.\.\. (ok|ignored)\b|^test result: ok\./;
  const picked = [];
  lines.forEach((l, i) => {
    if (bad.test(l) && !fine.test(l)) picked.push(...lines.slice(i, i + 4));
  });
  const first = chunks([...new Set(picked)])[0];
  if (first) emit("error", `${title}：报错行`, first);
  // 测试程序异常退出（崩溃）时，把它从开始到退出的输出整段发出来：哪些测试已经跑完，剩下的就是嫌疑
  const crashed = /process didn't exit successfully|test exited abnormally/;
  const blocks = [];
  lines.forEach((l, i) => {
    if (!crashed.test(l)) return;
    let from = i;
    while (from > 0 && !/^\s*Running /.test(lines[from])) from--;
    if (!blocks.some((b) => b[0] === from)) blocks.push([from, Math.min(lines.length, i + 3)]);
  });
  blocks.slice(0, 2).forEach(([from, to]) => {
    const parts = chunks(lines.slice(from, to)).slice(-3);
    parts.forEach((p, i) => emit("error", `${title}：异常退出的测试程序（${i + 1}/${parts.length}）`, p));
  });
  send("error", chunks(lines.slice(-90)).slice(-3));
} else {
  // JSON 去掉空白后按长度切，省注解条数；拼起来就是完整内容
  const json = file.endsWith(".json") && JSON.stringify(JSON.parse(readFileSync(file, "utf8")));
  const all = json ? json.match(new RegExp(`.{1,${CHUNK}}`, "gsu")) : chunks(lines);
  send(level, all.slice(0, Number(max)));
  if (all.length > Number(max)) console.log(`（注解只发了前 ${max} 条，完整内容见日志和产物）`);
}
