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
  // 0.2.5：覆盖书名 / 作者 / 标签 / ISBN / 文件名；列表没下发 isbn/tags 时自然为空。
  const tags = Array.isArray(b.tags) ? b.tags.join(" ") : (b.tags || "");
  const hay = `${b.title || ""}\n${b.author || ""}\n${tags}\n${b.isbn || ""}\n${fileNameOf(b)}`.toLowerCase();
  return q
    .toLowerCase()
    .split(/\s+/)
    .filter(Boolean)
    .every((w) => hay.includes(w));
}

// ---------- 作者字段统一格式化（0.2.2） ----------
// 全站唯一实现：列表 / 卡片 / Hero / 详情 / 笔记卡片都调这里，避免各页各写一套。
const CN_NATIONS = new Set(["中国", "中", "cn", "chn", "zh", "zh-cn", "china"]);
const ROLE_WORDS = "著|编著|编|主编|编译|译|校注|注|绘|口述|整理|选编|编选";

function isCnNation(n) {
  return CN_NATIONS.has(String(n || "").trim().toLowerCase());
}

// 去掉「著 / 编著 / 译 / 主编」这类角色词，只留人名
function cleanAuthorName(name) {
  return String(name || "")
    .replace(new RegExp(`[（(【\\[\\s]*(?:${ROLE_WORDS})[）)】\\]\\s]`, "g"), "")
    .replace(new RegExp(`[\\s，,、;；]*(?:${ROLE_WORDS})$`), "")
    .trim();
}

// 多作者统一用顿号分隔；单作者原样返回
function splitAuthors(name) {
  return String(name || "")
    .split(/[，,、;；\/]+/)
    .map((x) => cleanAuthorName(x))
    .filter(Boolean);
}

/**
 * `作者名 [国籍]`：非中国作者加半角方括号；中国籍或空国籍不加。
 * @param {string} author 原始作者串，可能带「著」「(美)」等
 * @param {string} [nationality] 库里单独存的国籍字段
 */
export function formatAuthor(author, nationality) {
  let raw = String(author || "").trim();
  let nation = String(nationality || "").trim();
  const roleOnly = new RegExp(`^(?:${ROLE_WORDS})$`);
  // 前缀式「(美) 海明威」
  let m = raw.match(/^[（(【\[]\s*([^）)】\]]+?)\s*[）)】\]]\s*(.+)$/);
  if (m) {
    if (!nation) nation = roleOnly.test(m[1]) ? "" : m[1];
    raw = m[2];
  } else {
    // 后缀式「海明威(美)」
    m = raw.match(/^(.+?)\s*[（(【\[]\s*([^）)】\]]+?)\s*[）)】\]]$/);
    if (m) {
      raw = m[1];
      if (!nation) nation = m[2];
    }
  }
  if (roleOnly.test(nation)) nation = "";
  const names = splitAuthors(raw);
  const name = names.length ? names.join("、") : (cleanAuthorName(raw) || "未知作者");
  if (!nation || isCnNation(nation)) return name || "未知作者";
  return `${name} [${nation}]`;
}

/** 从 book 对象直接取格式化作者名 */
export function authorOf(book) {
  return formatAuthor(book && book.author, book && book.nationality);
}


