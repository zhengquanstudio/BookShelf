// 0.1.74 / P1 书库目录：SQLite 的 library_roots 是持久权威副本，
// localStorage["bookshelf.roots"] 保留为前端同步工作副本
//（沿用 0.1.73 的双副本策略：启动 hydrate 覆盖本地，写操作先写表）。
//
// 只经 ui/js/ipc.js 调后端，业务代码不碰 Tauri API。
import { invoke } from "./ipc.js";

const KEY = "bookshelf.roots";

let roots = [];

export function currentRoots() {
  return roots.slice();
}
export function rootPaths() {
  return roots.map((r) => r.path);
}

function readLocal() {
  try {
    const v = JSON.parse(localStorage.getItem(KEY) || "[]");
    return Array.isArray(v) ? v.filter((x) => typeof x === "string" && x) : [];
  } catch (e) {
    return [];
  }
}
function writeLocal(list) {
  try {
    localStorage.setItem(KEY, JSON.stringify(list));
  } catch (e) {}
}
function adopt(list) {
  if (!Array.isArray(list)) return roots;
  roots = list;
  writeLocal(roots.map((r) => r.path));
  return roots;
}

/** 启动 hydrate：以库为准覆盖本地。
 *  库为空但本地有旧目录时，把旧目录灌进表（前端再兜一层，
 *  后端 v9 迁移 / bootstrap_roots 已做过一次，这里幂等）。 */
export async function hydrateRoots() {
  try {
    const list = await invoke("roots_list");
    if (Array.isArray(list) && list.length) return adopt(list);
  } catch (e) {
    console.warn("roots_list 失败，回落到本地目录清单", e);
  }
  const local = readLocal();
  if (!local.length) return roots;
  try {
    return await addRoots(local);
  } catch (e) {
    roots = local.map((p, i) => ({
      id: -1 - i,
      path: p,
      name: "",
      added_at: "",
      book_count: 0,
      is_default: i === 0,
      online: true,
    }));
    return roots;
  }
}

export async function addRoots(paths) {
  const list = await invoke("roots_add_many", { paths: paths || [] });
  return adopt(list);
}
export async function addRoot(path, name = "") {
  const list = await invoke("roots_add", { path, name });
  return adopt(list);
}
export async function renameRoot(path, name) {
  const list = await invoke("roots_rename", { path, name });
  return adopt(list);
}
export async function removeRoot(path) {
  const list = await invoke("roots_remove", { path });
  return adopt(list);
}
export async function setDefaultRoot(path) {
  const list = await invoke("roots_set_default", { path });
  return adopt(list);
}
export function defaultRoot() {
  return roots.find((r) => r.is_default) || roots[0] || null;
}

/** 首屏封面预热：只把前 60 个 key 交给后端生成磁盘缓存，命中即跳过。
 *  fire-and-forget，不阻塞书库首屏；失败静默（缓存不是关键路径）。 */
export function warmThumbs(keys) {
  try {
    invoke("warm_thumbs", { keys: (keys || []).slice(0, 60) }).catch(() => {});
  } catch (e) {}
}
