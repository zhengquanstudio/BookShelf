// 书格 BookShelf · 0.1.75 阅读器小修（脚注气泡 + 章内小节目录）
//
// 这个文件只放**纯函数**：不碰 app.js 的全局状态，也不反调 app.js。
// 所以可以继续沿用「原生 ES Module 零构建」的约束，app.js 单向 import 它。
// DOM 操作、事件绑定、跳转都留在 app.js 里。

const H_RE = /<h([1-6])([^>]*)>([\s\S]*?)<\/h\1\s*>/gi;
const ID_RE = /\bid\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))/i;
const TAG_RE = /<[^>]*>/g;
const ENTITIES = {
  amp: "&", lt: "<", gt: ">", quot: '"', apos: "'", nbsp: "\u00a0",
  hellip: "…", mdash: "—", ndash: "–", laquo: "«", raquo: "»",
};

export function decodeEntities(s) {
  return String(s == null ? "" : s).replace(/&(#x[0-9a-f]+|#\d+|[a-z]+);/gi, (m, e) => {
    if (e.charAt(0) === "#") {
      const hex = e.charAt(1) === "x" || e.charAt(1) === "X";
      const n = hex ? parseInt(e.slice(2), 16) : parseInt(e.slice(1), 10);
      return Number.isFinite(n) && n > 0 && n <= 0x10ffff ? String.fromCodePoint(n) : m;
    }
    return Object.prototype.hasOwnProperty.call(ENTITIES, e.toLowerCase()) ? ENTITIES[e.toLowerCase()] : m;
  });
}

export function plainText(html) {
  return decodeEntities(String(html == null ? "" : html).replace(TAG_RE, " "))
    .replace(/\s+/g, " ")
    .trim();
}

/// 用轻量正则预扫每章的 h1–h6，生成章内小节目录数据。
/// 不用 DOMParser 扫整书：0.1.71 刚为「不一次性解析 100 章」做过优化，这里不能倒退。
/// 返回的 id 与 makeSection 里补到真实 DOM 上的 id 一一对应。
export function scanSections(chapters) {
  return (chapters || []).map((c, i) => {
    const out = [];
    const html = c && c.html ? c.html : "";
    H_RE.lastIndex = 0;
    let m;
    let n = 0;
    while ((m = H_RE.exec(html)) !== null) {
      // h1 通常是章标题，目录里已经有同一条；收进「小节」会重复且无跳转价值
      if (m[1] === "1") { n++; continue; }
      const attrs = m[2] || "";
      const idm = ID_RE.exec(attrs);
      const realId = idm ? decodeEntities(idm[1] || idm[2] || idm[3] || "") : "";
      const text = plainText(m[3]);
      if (text) {
        out.push({
          id: realId || `sec-${i}-${n}`,
          text: text.length > 64 ? text.slice(0, 63) + "…" : text,
          level: Math.min(6, Math.max(1, parseInt(m[1], 10) || 1)),
          ratio: m.index / Math.max(1, html.length),
        });
      }
      n++;
    }
    return out;
  });
}

export function noteIdFromHref(href) {
  if (!href || href.charAt(0) !== "#") return null;
  try {
    return decodeURIComponent(href.slice(1));
  } catch (e) {
    return href.slice(1);
  }
}

const NOTE_ID_RE = /^(?:fn|ftn|note|fnote|endnote|footnote|note-ref)[-_.]?\d*$/i;

export function looksLikeNoteId(id) {
  return NOTE_ID_RE.test(id || "");
}

function attrOf(el, name) {
  return (el && el.getAttribute && el.getAttribute(name)) || "";
}

export function isNoteContainer(el) {
  if (!el || !el.tagName) return false;
  const tag = String(el.tagName).toLowerCase();
  const type = attrOf(el, "epub:type").toLowerCase();
  const cls = String(el.className || "").toLowerCase();
  if (tag === "aside") return true;
  if (/\b(?:note|footnote|endnote)\b/.test(type)) return true;
  return /footnote|endnote|\bnote\b|fn[-_]?note/.test(cls);
}

/// 判断一个链接是不是脚注引用：epub:type=noteref、脚注 class，或 #fn1 / #note2 这类 id。
export function isFootnoteRef(a) {
  if (!a || !a.getAttribute) return false;
  if (/\bnoteref\b/i.test(attrOf(a, "epub:type"))) return true;
  const cls = String(a.className || "").toLowerCase();
  if (/noteref|footnote|fnref/.test(cls)) return true;
  return looksLikeNoteId(noteIdFromHref(attrOf(a, "href")));
}

/// 从一章的 HTML 里取某个注释 id 的内容（去掉注释容器自身的 id 避免样式冲突）。
/// 只在用户点脚注时调用，不会在开书时扫全库。
export function findNoteInHtml(html, id) {
  if (!html || !id) return null;
  let doc;
  try {
    doc = new DOMParser().parseFromString(html, "text/html");
  } catch (e) {
    return null;
  }
  let el = doc.getElementById(id);
  if (!el) {
    try {
      el = doc.querySelector('[id="' + CSS.escape(id) + '"]');
    } catch (e) {
      return null;
    }
  }
  if (!el) return null;
  let note = el;
  // EPUB 常见写法：<aside id="note1" epub:type="note"> 里套 <p>，或反过来
  const parent = el.parentElement;
  if (parent && (isNoteContainer(parent) || !isNoteContainer(el))) note = parent;
  const box = doc.createElement("div");
  for (const child of Array.from(note.childNodes)) box.appendChild(child.cloneNode(true));
  box.removeAttribute("id");
  return box.innerHTML.trim();
}
