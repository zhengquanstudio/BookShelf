// 前端 JS 语法门禁：对 apps/desktop/ui 下的源码 ES Module 逐个做 node --check，
// 与本地门禁同强度（CI 也跑这一份）。排除 dist/、node_modules/ 与构建脚本本身。
//
// 用法：node scripts/check-frontend.mjs
// 通过退出码 0，任一文件语法错误退出码 1 并打印文件与错误。

import { readdirSync, readFileSync, statSync } from "node:fs";
import { join, resolve } from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const root = resolve(fileURLToPath(new URL(".", import.meta.url)), "..");
const uiDir = join(root, "apps", "desktop", "ui");

const SKIP_DIRS = new Set(["dist", "node_modules", ".git"]);

function collect(dir, out) {
  for (const name of readdirSync(dir)) {
    const p = join(dir, name);
    if (SKIP_DIRS.has(name)) continue;
    const st = statSync(p);
    if (st.isDirectory()) collect(p, out);
    else if (name.endsWith(".js") || name.endsWith(".mjs")) out.push(p);
  }
}

const files = [];
collect(uiDir, files);
files.sort();

let failed = 0;
for (const f of files) {
  // node --check 默认按 CommonJS 解析 .js，含 import/export 的 ES Module 需要
  // --input-type=module；用 stdin 喂给 node --check 即可对任意 ESM 做纯语法检查。
  const r = spawnSync(process.execPath, ["--input-type=module", "--check"], {
    input: readFileSync(f),
    stdio: ["pipe", "pipe", "pipe"],
  });
  if (r.status === 0) {
    console.log(`  ok   ${f.replace(root + "/", "")}`);
  } else {
    failed++;
    console.error(`FAIL  ${f.replace(root + "/", "")}`);
    console.error(String(r.stderr || r.stdout).trim());
  }
}

if (failed) {
  console.error(`\n${failed} 个文件语法检查未通过`);
  process.exit(1);
}
console.log(`\n前端语法检查通过：${files.length} 个文件`);
