// 书格 BookShelf · IPC 底座（0.1.69 工程线从 app.js 拆出）
//
// R8 A2：withGlobalTauri 关掉后不再有 window.__TAURI__，
// 直接用 Tauri v2 注入的 internals（它一直都在，是 IPC 的底层）。
// 不往 window 上挂任何东西，正文里万一漏了脚本也摸不到命令入口。
const IPC = window.__TAURI_INTERNALS__;
export const invoke = IPC && IPC.invoke
  ? IPC.invoke.bind(IPC)
  : () => Promise.reject(new Error("IPC 不可用"));
// 事件订阅：plugin:event|listen 归 core:event 的权限管，靠 capabilities/default.json 放行
export function listen(event, cb) {
  if (!IPC || !IPC.invoke) return Promise.reject(new Error("IPC 不可用"));
  const handler = IPC.transformCallback((e) => cb({ id: e.id, payload: e.payload ?? e }));
  return IPC.invoke("plugin:event|listen", { event, target: { kind: "Any" }, handler })
    .then((id) => () => IPC.invoke("plugin:event|unlisten", { event, eventId: id }));
}
export const $ = (id) => document.getElementById(id);
