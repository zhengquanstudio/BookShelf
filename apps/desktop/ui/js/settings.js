// 书格 BookShelf · 设置同步底座（0.1.73 / P1 数据可同步化）
//
// 背景：rset 和 18 个 bookshelf.* 偏好原本只在 localStorage，备份包和将来的
// 网盘同步都带不走。规约 §4.2 要求把它们变成 SQLite 里的一等数据。
//
// 设计（刻意不动 app.js 里 30+ 处同步读写）：
// 1. Rust 用 plugin 的 js_init_script 在**页面任何脚本之前**把库里的偏好补进
//    localStorage —— 所以 boot.js 的主题、app.js 顶层的 rset 初始化都拿到新值。
// 2. 这里拦截 localStorage.setItem，对 bookshelf.* 防抖 400ms 批量写库。
// 3. 启动时 hydrateSettings() 再从库动态拉一次最新值：注入脚本是进程启动
//    那一瞬间的静态快照，恢复备份 / 新窗口 / 同进程 reload 后不会自动更新；
//    Web 版没有 Tauri 注入脚本，更要靠这一步。
// 4. pushAllSettings() 把 localStorage 全量灌一次库，完成老用户迁移。
// 5. 恢复备份时 applySettings 写 localStorage 也会自动触发落库。
//
// 唯一 IPC 通道仍是 ipc.js；本模块不碰 window.__TAURI__、不 fetch。
import { invoke } from "./ipc.js";

const PREFIX = "bookshelf.";
const FLUSH_MS = 400;

let pending = new Map();
let timer = null;
let installed = false;
let flushing = false;
let rawSetItem = null;

/// 读当前所有 bookshelf.* 偏好（同步，给备份快照用）
export function allPrefs() {
  const out = {};
  try {
    for (let i = 0; i < localStorage.length; i++) {
      const k = localStorage.key(i);
      if (k && k.startsWith(PREFIX)) out[k] = localStorage.getItem(k);
    }
  } catch (e) {
    console.warn("[settings] 读 localStorage 失败", e);
  }
  return out;
}

/// 启动时从 SQLite 拉最新偏好，补进 localStorage 里**缺失**的键。
/// 只补缺失、不覆盖本地已有值，避免把另一个窗口还没 flush 的改动回退掉。
/// 用原生 setItem 写入，补回来的值本来就在库里，不必再触发一次防抖落库。
export async function hydrateSettings() {
  let saved = {};
  try {
    saved = (await invoke("settings_get_all", {})) || {};
  } catch (e) {
    console.warn("[settings] 启动时读库失败，沿用本地副本", e);
    return 0;
  }
  const put = rawSetItem
    ? (k, v) => rawSetItem.call(window.localStorage, k, v)
    : (k, v) => window.localStorage.setItem(k, v);
  let n = 0;
  try {
    for (const [k, v] of Object.entries(saved)) {
      if (
        typeof k === "string" &&
        k.startsWith(PREFIX) &&
        window.localStorage.getItem(k) === null
      ) {
        put(k, String(v));
        n++;
      }
    }
  } catch (e) {
    console.warn("[settings] hydrate 写回 localStorage 失败", e);
  }
  return n;
}

function flushNow() {
  if (timer) {
    clearTimeout(timer);
    timer = null;
  }
  if (flushing) return Promise.resolve(0);
  if (!pending.size) return Promise.resolve(0);
  const items = Object.fromEntries(pending);
  pending = new Map();
  flushing = true;
  return invoke("settings_set_many", { items })
    .then((n) => n || 0)
    .catch((e) => {
      // 库还没建好 / 窗口正在关闭：把值放回队列，下次启动 pushAll 或定时器重试。
      // 不回滚 localStorage —— 它仍是同步工作副本，业务照常跑。
      console.warn("[settings] 落库失败，保留本地副本并排队重试", e);
      for (const [k, v] of Object.entries(items)) {
        if (!pending.has(k)) pending.set(k, v);
      }
      return 0;
    })
    .finally(() => {
      flushing = false;
      if (pending.size) schedule();
    });
}

function schedule() {
  if (timer) clearTimeout(timer);
  timer = setTimeout(() => {
    timer = null;
    flushNow();
  }, FLUSH_MS);
}

/// 立即把待写与全量快照一起落库。备份 / 退出前显式调一次。
export function flushSettings() {
  return flushNow();
}

/// 启动时把 localStorage 全量灌库：0.1.72 老用户升级后第一次运行的关键一步。
/// 幂等 upsert，重复跑不会丢数据。
export async function pushAllSettings() {
  const all = allPrefs();
  if (!Object.keys(all).length) return 0;
  try {
    return (await invoke("settings_set_many", { items: all })) || 0;
  } catch (e) {
    console.warn("[settings] 启动灌库失败", e);
    return 0;
  }
}

/// 安装 setItem 拦截。必须在 app.js 顶层任何 localStorage.setItem 之前调用，
/// 所以由 app.js 在 import 之后第一行同步调用（不 await）。
export function installSettingsSync() {
  if (installed) return;
  installed = true;
  try {
    rawSetItem = Storage.prototype.setItem;
    Storage.prototype.setItem = function (k, v) {
      const ret = rawSetItem.call(this, k, String(v));
      try {
        if (this === window.localStorage && typeof k === "string" && k.startsWith(PREFIX)) {
          pending.set(k, String(v));
          schedule();
        }
      } catch (e) {
        // 拦截逻辑绝不能影响业务写入
      }
      return ret;
    };
  } catch (e) {
    console.warn("[settings] 无法拦截 setItem，退化为启动/备份时全量同步", e);
  }
  // 关窗口 / 切后台时把最后一批冲掉，别等防抖
  const onHide = () => {
    if (document.visibilityState === "hidden") flushNow();
  };
  document.addEventListener("visibilitychange", onHide);
  window.addEventListener("pagehide", () => flushNow());
}
