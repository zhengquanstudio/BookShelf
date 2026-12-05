// 书格 BookShelf · 纯文本工具（0.1.69 工程线从 app.js 拆出）
//
// 这里的函数只依赖入参和本文件，不碰 DOM、不碰 IPC、不碰 app.js 的全局状态，
// 所以可以安全独立。带全局依赖的 volText / formatSpecFor 等仍留在 app.js。

export function sizeText(n) {
  if (!n) return "—";
  if (n < 1048576) return (n / 1024).toFixed(0) + " KB";
  return (n / 1048576).toFixed(1) + " MB";
}


export function stateText(s) {
  switch (s) {
    case "finished": return "已读完";
    case "reading": return "在读";
    case "unread": return "未读";
    default: return s || "未读";
  }
}


export function fileNameOf(b) {
  const p = b.path || "";
  const parts = p.split(/[\\/]/);
  return parts[parts.length - 1] || "";
}


export function matchQuery(b, q) {
  const hay = `${b.title || ""}\n${b.author || ""}\n${fileNameOf(b)}`.toLowerCase();
  return q
    .toLowerCase()
    .split(/\s+/)
    .filter(Boolean)
    .every((w) => hay.includes(w));
}

