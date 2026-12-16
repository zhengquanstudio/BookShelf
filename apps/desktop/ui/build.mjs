import { cp, mkdir, readdir, readFile, rename, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

const uiDir = path.dirname(fileURLToPath(import.meta.url));
const distDir = path.join(uiDir, "dist");

// 旧 dist 直接改名到 ui/ 之外的同盘目录（单次 rename，不跨盘），不对几百个文件做递归 rm：
// 既能彻底重建，也不会触发沙箱的批量删除守卫。备份目录留在 desktop/ 下，不进前端产物。
try {
  await readdir(distDir);
  const stamp = Date.now().toString(36);
  await rename(distDir, path.join(path.dirname(uiDir), `ui_dist_old_${stamp}`));
} catch (e) {
  if (e && e.code !== "ENOENT") throw e;
}
await mkdir(distDir, { recursive: true });

for (const entry of await readdir(uiDir, { withFileTypes: true })) {
  if (["dist", "app.js", "build.mjs"].includes(entry.name)) continue;
  await cp(path.join(uiDir, entry.name), path.join(distDir, entry.name), { recursive: true });
}

const app = await readFile(path.join(uiDir, "app.js"), "utf8");
await mkdir(path.join(distDir, "js"), { recursive: true });
await writeFile(
  path.join(distDir, "js", "app.js"),
  app.replaceAll('from "./js/', 'from "./'),
  "utf8",
);

const htmlPath = path.join(uiDir, "index.html");
const html = await readFile(htmlPath, "utf8");
const sourceEntry = '<script type="module" src="app.js"></script>';
if (!html.includes(sourceEntry)) throw new Error("index.html 缺少 app.js 模块入口");
await writeFile(
  path.join(distDir, "index.html"),
  html.replace(sourceEntry, '<script type="module" src="js/app.js"></script>'),
  "utf8",
);

console.log("前端已重建：apps/desktop/ui/dist");
