import { cp, mkdir, readdir, readFile, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

const uiDir = path.dirname(fileURLToPath(import.meta.url));
const distDir = path.join(uiDir, "dist");

await rm(distDir, { recursive: true, force: true });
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
