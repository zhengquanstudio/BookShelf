// 书格 BookShelf · 前端入口（0.1.69 工程线拆出 ipc / constants / format 三个 module）
//
// 本文件仍是唯一入口，index.html 以 type="module" 加载它。
// 模块化只搬「不反向依赖本文件」的东西：能拆的判据是——搬出去的代码
// 不引用 app.js 里的任何全局状态（activeFilter / FORMAT_SPECS / baseBooks …）。
// 所以 volText、formatSpecFor 这类依赖全局状态的函数仍留在原处。
import { invoke, listen, $ } from "./js/ipc.js";
import { armLazyCover, coverUrlOf } from "./js/cover-lazy.js";
import { openImportStage } from "./js/import-stage.js";
// 0.2.10：暴露给 CDP 验收用（真实按钮入口走原生文件对话框，无头无法点击）；生产无副作用。
window.openImportStage = openImportStage;
import {
  allPrefs, hydrateSettings, installSettingsSync, pushAllSettings, flushSettings,
} from "./js/settings.js";
import {
  DEFAULT_ROOT, UI_THEMES, UI_ACCENTS, CV_DEFAULT,
  FILTER_LABEL, VIEW_LABEL, STATE_OPTIONS, COVER_OPTIONS,
} from "./js/constants.js";
import { sizeText, stateText, fileNameOf, matchQuery, formatAuthor as fmtAuthor } from "./js/format.js";
import { createMainHome, makeCoverPlaceholder, makeFormatBadge } from "./js/main-home.js";
import {
  currentRoots, rootPaths, hydrateRoots, addRoots, renameRoot, removeRoot, setDefaultRoot, defaultRoot, warmThumbs,
} from "./js/roots.js";
import {
  scanSections, noteIdFromHref, isFootnoteRef, isNoteContainer, findNoteInHtml,
} from "./js/reader-extras.js";

// 0.2.12 功能3：整条顶栏可拖动窗口。WebView2 下 data-tauri-drag-region 只对直接命中
// 属性的元素生效，顶栏被子元素铺满时只剩边缘 1–2px 可拖；改用 mousedown 冒泡到顶栏
// 容器统一调 start_dragging，排除交互元素，主窗口与阅读窗口通用。
function bindWindowDrag(el) {
  if (!el || el.__dragBound) return;
  el.__dragBound = true;
  el.addEventListener("mousedown", (e) => {
    if (e.button !== 0) return;
    if (e.target.closest("button,input,select,textarea,a,[role='button'],.tmenu")) return;
    e.preventDefault();
    invoke("plugin:window|start_dragging").catch(() => {});
  });
}
bindWindowDrag(document.querySelector("header.topbar"));
document.querySelectorAll(".reader-header").forEach(bindWindowDrag);

// 0.1.74：模块级 let 必须放文件头 —— 启动 IIFE / initNavGroups 可能在
// 定义之前就触发渲染，放后面会踩 TDZ（0.1.72 第二轮真实踩过）。
let rootsView = [];
let warmedOnce = false;
// 0.1.75：章内小节索引（开书时一次预扫）与脚注气泡状态
let sectionIndex = [];
let fnPop = null;
let fnAnchor = null;
let fnSectionTimer = 0;
let fnSectionLockUntil = 0;
// 0.1.77：右键菜单 / 重命名 / 批量编辑 / 新建书库的上下文，全放文件头避免 TDZ。
let ctxBook = null;            // 右键当前指向的书
let ctxFacet = null;           // 右键当前指向的分面项 { kind, old, label }
let renameTarget = null;       // 待重命名的分面项 { kind, old }
let newlibParent = "";         // 「新建书库」选中的父目录
let navSegState = {};          // 四段折叠状态（镜像进 app_settings）
let confirmAction = null;      // 0.1.78：通用二次确认弹窗的回调
let confirmCancelAction = null; // 0.2.9：通用二次确认弹窗的取消回调
let archivePreviewRows = [];   // 0.1.78：导入即归档的预览结果

// 0.1.76：封面三档（auto/s/m/l）与命名模板预设。都放文件头，避免 TDZ。
// 0.1.78：四套预设都带 [{国家}]；外国作者由后端填中文单字，中文作者空 [] 被 render_template 压掉。
const NM_PRESETS = {
  "author-year": "{作者} [{国家}] - {书名}{卷号} ({年份}).{扩展名}",
  "author":      "{作者} [{国家}] - {书名}{卷号}.{扩展名}",
  "title-year":  "{书名}{卷号} - {作者} [{国家}] ({年份}).{扩展名}",
  "title":       "{书名}{卷号} - {作者} [{国家}].{扩展名}",
};
function getCardSize() {
  let v = "auto";
  try { v = localStorage.getItem("bookshelf.view.cardSize") || "auto"; } catch (e) {}
  return ["auto", "s", "m", "l"].includes(v) ? v : "auto";
}
function applyCardSize(v) {
  const size = ["auto", "s", "m", "l"].includes(v) ? v : "auto";
  document.documentElement.dataset.cardsize = size;
  try { localStorage.setItem("bookshelf.view.cardSize", size); } catch (e) {}
  // 卡片档位改变会改列宽，虚拟网格要重算窗口；延迟到本轮脚本执行完，避开 TDZ
  setTimeout(() => scheduleVirtualRender(true), 0);
  return size;
}
applyCardSize(getCardSize());
window.getCardSize = getCardSize;
window.applyCardSize = applyCardSize;

// 0.1.80：列表密度（紧凑 / 标准 / 宽松）
function getDensity() {
  let v = "normal";
  try { v = localStorage.getItem("bookshelf.density") || "normal"; } catch (e) {}
  return ["compact", "normal", "loose"].includes(v) ? v : "normal";
}
function applyDensity(v) {
  document.documentElement.dataset.density = ["compact", "normal", "loose"].includes(v) ? v : "normal";
}
applyDensity(getDensity());

// 0.1.73 / P1：必须在 app.js 顶层任何 localStorage.setItem 之前装好拦截，
// 否则 0.1.72 老用户升级后这一轮的偏好改动不会进库。
installSettingsSync();

// 0.2.10：右键刷新兜底。主方案是 Rust 侧禁用 WebView2 默认刷新（browser_accelerator_keys），
// 但右键菜单里可能仍残留「刷新」项，这里把默认右键菜单整体关掉；输入框 / 文本域 /
// 可编辑区放行，保留系统复制粘贴菜单。捕获阶段拦截，不影响下方各元素自己的 oncontextmenu。
window.addEventListener("contextmenu", (e) => {
  const t = e.target;
  if (t && (t.tagName === "INPUT" || t.tagName === "TEXTAREA" || t.isContentEditable)) return;
  e.preventDefault();
}, { capture: true });

// 0.1.72：同一个 index.html 有两种用法 ——
//   ① 书库窗口（默认）
//   ② 独立阅读窗口：?mode=reader&key=<书 key>，一个窗口一本书
// 阅读层代码只写一份，窗口只决定「书库那套 DOM 要不要初始化」。
const URL_Q = new URLSearchParams(location.search);
const READER_MODE = URL_Q.get("mode") === "reader";
const READER_KEY = (URL_Q.get("key") || "").trim();
// 阅读窗口先把自己标出来，别让书库外壳先闪一下
if (READER_MODE && document.body) document.body.classList.add("win-reader");

// B0-01：外壳主题/强调色切换入口（控制台或 URL ?ui=night&accent=blue）
function setUITheme(theme, accent) {
  const t = UI_THEMES.includes(theme) ? theme : "paper";
  const a = UI_ACCENTS.includes(accent) ? accent : "bronze";
  document.documentElement.dataset.uiTheme = t;
  document.documentElement.dataset.accent = a;
  try {
    localStorage.setItem("bookshelf.uiTheme", t);
    localStorage.setItem("bookshelf.uiAccent", a);
  } catch (e) {}
  return { theme: t, accent: a };
}
function getUITheme() {
  return {
    theme: document.documentElement.dataset.uiTheme || "paper",
    accent: document.documentElement.dataset.accent || "bronze",
  };
}
window.setUITheme = setUITheme;
window.getUITheme = getUITheme;
window.UI_THEMES = UI_THEMES;
window.UI_ACCENTS = UI_ACCENTS;

// B2-05：封面显示偏好（裁切/完整 + 书脊/投影），存 localStorage 并落到 <html> 上
function getCvOpt() {
  let s = {};
  try { s = JSON.parse(localStorage.getItem("bookshelf.cover") || "{}") || {}; } catch (e) {}
  return {
    fit: s.fit === "contain" ? "contain" : "cover",
    spine: s.spine === "on" ? "on" : "off",
    shadow: s.shadow === "off" ? "off" : "on",
  };
}
function applyCvOpt(o) {
  const v = o || getCvOpt();
  const html = document.documentElement;
  html.dataset.cvfit = v.fit;
  html.dataset.cvspine = v.spine;
  html.dataset.cvshadow = v.shadow;
  try { localStorage.setItem("bookshelf.cover", JSON.stringify(v)); } catch (e) {}
  // 切模式后把已渲染的封面重新指一次（裁切用 /thumb，完整用 /fit）
  const useFit = v.fit === "contain";
  document.querySelectorAll("img[data-fit]").forEach((im) => {
    const n = useFit ? im.dataset.fit : im.dataset.thumb;
    if (n && im.getAttribute("src") !== n) im.src = n;
  });
  return v;
}
applyCvOpt();
window.getCvOpt = getCvOpt;
window.applyCvOpt = applyCvOpt;

let baseBooks = [];   // 当前分类（或全库）下的书，搜索在这堆里筛
let FORMAT_SPECS = []; // B0-02：格式注册表，由 Rust format_specs 命令下发
let bmCounts = new Map(); // R5-06：每本书的书签数，卡片角标用
let books = [];       // 搜索之后真正渲染的书
let pageNo = 1;       // 书库当前页（所有视图共用）
const storedPageSize = localStorage.getItem("bookshelf.pageSize") === null ? "-1" : localStorage.getItem("bookshelf.pageSize");
// 0.2.4：自适应分页按滚动容器实际高度计算，不再用 window.innerHeight
function autoPageSize() {
  const clamp = (n) => Math.max(12, Math.min(120, n));
  const area = document.querySelector("main");
  const avail = Math.max(180, (area && area.clientHeight) || window.innerHeight - 300);
  if (viewMode === "list") {
    // 列表用真实行高（随密度变化），留出表头与分页条高度
    const itemH = listRowHeight() + 2;
    return clamp(Math.floor((avail - 60) / itemH));
  }
  // 卡片 / 封面：一行约 240px，按容器宽度估列数再算行数
  const w = Math.max(320, (area && area.clientWidth) || window.innerWidth - 360);
  const cols = Math.max(1, Math.floor(w / 190));
  const rows = Math.max(1, Math.floor((avail - 60) / 240));
  return clamp(Math.max(1, rows) * cols);
}
// 0.2.7：autoPageSize 依赖 viewMode，模块初始化期先占位，boot 里再按容器高度计算
let pageSize = storedPageSize === "-1" ? 24 : Math.max(0, Number(storedPageSize) || 0);
let bgTaskText = ""; // 后台任务（扫描/导入）状态文案，显示在状态栏中间
function fmtScanTime(iso) {
  if (!iso) return "尚未扫描";
  const d = new Date(iso);
  if (isNaN(d.getTime())) return "尚未扫描";
  const day = d.toLocaleDateString("sv-SE");
  const today = new Date().toLocaleDateString("sv-SE");
  const hm = d.toTimeString().slice(0, 5);
  return day === today ? `今日 ${hm}` : `${day.slice(5)} ${hm}`;
}
function setLastScan() {
  localStorage.setItem("bookshelf.lastScan", new Date().toISOString());
  const s = $("sScan");
  if (s) s.textContent = `最近扫描 ${fmtScanTime(localStorage.getItem("bookshelf.lastScan"))}`;
}
let coverV = 0;       // 换封面后递增，避免 WebView 复用旧图
// 上次取数的来源与耗时，只用于顶栏提示
let libInfo = { kind: "库", ms: 0 };
// 协议地址由 Rust 侧给出（Windows 是 http://bookshelf.localhost）
let BASE = "bookshelf://localhost";
// 0.2.4：内置 pdf.js 静态资源。dev(http/https) 与打包后(Tauri 资源根)都挂在文档根，
// 统一用 document.baseURI 解析成绝对地址；裸相对 "./vendor/..." 在打包后会从 js/app.js
// 解析成 js/vendor/... 而取到 HTML（Unexpected token '<'），这是 0.2.4 之前的报错根因。
const PX_LIB = "vendor/pdfjs/pdf.min.mjs";
const PX_WORKER = "vendor/pdfjs/pdf.worker.min.mjs";
const PX_CMAPS = "vendor/pdfjs/cmaps/";
const PX_FONTS = "vendor/pdfjs/standard_fonts/";
const pxUrl = (p) => new URL(p, document.baseURI).href;
const pxIsDev = location.protocol === "http:" || location.protocol === "https:";
/// 0.1.72 第三轮：阅读窗口当前书的 book_detail 缓存（ⓘ 详情浮层用）
let readerDetail = null;
// 当前正在读的书与章节，用来落位置
let curKey = null;
let curTitle = "";
let curHref = null;
let pendingSeek = null;
// 默认视图：卡片；兼容 0.2.1 之前存下的 grid / flow
function normalizeViewMode(v) {
  if (v === "list") return "list";
  if (v === "cover" || v === "flow") return "cover";
  return "card";
}
let viewMode = normalizeViewMode(localStorage.getItem("bookshelf.view") || "card");
let libLoadSeq = 0;   // 异步取数序号，防止旧请求覆盖新页面

// 0.2.1：主页与五个筛选页共用同一视图模式，任一页切换即全局同步
function setViewMode(mode, opts) {
  const o = opts || {};
  viewMode = normalizeViewMode(mode);
  localStorage.setItem("bookshelf.view", viewMode);
  const sw = $("viewsw");
  if (sw) for (const b of sw.querySelectorAll("button")) b.classList.toggle("on", b.dataset.view === viewMode);
  const uv = $("uiViews");
  if (uv) for (const b of uv.children) b.classList.toggle("on", b.dataset.view === viewMode);
  if (!o.fromHome && typeof homeController !== "undefined" && homeController) homeController.setView(viewMode);
  // 0.2.7：自适应分页在切换视图后按新视图行高重新计算
  if ((localStorage.getItem("bookshelf.pageSize") || "-1") === "-1") pageSize = autoPageSize();
  if (o.render !== false) render(books);
}

// 0.1.72 补全：自动阅读 rAF 状态。必须放在模块最前面 —— 初始化时
// applyRset() 会走 syncAutoState() → stopAuto()，晚声明会踩 TDZ 让整个 app 起不来。
let autoRaf = 0, autoLast = 0, autoSpeed = 0, autoTarget = 0;
let autoRemainder = 0, autoScrollAcc = 0, autoUiTick = 0;

/// 0.2.5：当前是否有任一阅读器在前台（EPUB / PDF 共用自动翻页状态机）。
/// 用 DOM 判断而非 pdfx 变量，避免模块初始化期 TDZ。
function readerActive() {
  const rd = $("reader");
  const px = $("pdfx");
  return !!(rd && rd.classList.contains("on")) || !!(px && !px.hidden);
}

// ---------- 搜索：内存过滤，输入即筛 ----------
// R7 B2：左侧导航的四个专用视图

// 空格分词，全部命中才算（书名 / 作者 / 文件名任一字段即可）
/// 重新按当前的分类 + 搜索词 + 筛选条件筛一遍，排好序再渲染
// 0.2.12：搜索模式（meta = 书名 / 作者；fulltext = 书内全文），放在 refresh 之前避免 TDZ
let searchMode = "meta";
try { searchMode = localStorage.getItem("bs.searchMode") === "fulltext" ? "fulltext" : "meta"; } catch (e) {}

function refresh() {
  const q = $("q").value.trim();

  let list = baseBooks;
  // 0.2.12：全文模式下书架不按输入过滤，结果在搜索框下方的面板里
  if (q && searchMode !== "fulltext") list = list.filter((b) => matchQuery(b, q));
  // R7 B2-02：格式 / 状态 / 标签都改成多选，命中任一即可
  if (filterState.fmt.length) {
    const set = new Set(filterState.fmt);
    list = list.filter((b) => set.has((b.fmt || "epub").toLowerCase()));
  }
  if (filterState.state.length) {
    const set = new Set(filterState.state);
    list = list.filter((b) => set.has(b.state || "unread"));
  }
  if (filterState.cover === "yes") list = list.filter((b) => !!b.cover_meta);
  if (filterState.cover === "no") list = list.filter((b) => !b.cover_meta);
  if (filterState.tags.length) {
    const set = new Set(filterState.tags);
    list = list.filter((b) => (b.tags || []).some((t) => set.has(t)));
  }
  books = sortBooks(list);

  $("searchBox").classList.toggle("has", !!q);

  $("fCount").textContent = `显示 ${books.length} / ${baseBooks.length} 本`;
  renderChips();
  updateStatus();
  pageNo = 1;
  render(books);
  buildNavCats();
  if (homeOpen) homeController.render(baseBooks);
  // 0.1.71：右栏常驻后，列表变化要让右栏跟着走（默认展示第一本）
  syncDetailToList();
  // R7 B7-02：扫描进来的书没有封面，后台按格式现抽，抽到就换图
  clearTimeout(coverFillTimer);
  coverFillTimer = setTimeout(fillMissingCovers, 400);
}

// 0.2.6：封面补完交给后端后台队列（cover_queue_start），前端只订阅 covers-batch 换图。
// 旧版这里是 200 轮 ×6 本的紧凑轮询，启动瞬间把阻塞线程池吃满、首屏卡住；
// 现在首屏只显示占位，封面进视口才请求 /thumb，后台队列慢慢补齐并事件通知。
let coverFillTimer = 0;
let coverFilling = false;

// 1.5.3：收集当前已渲染、仍在视口附近（含 320px 预取带）且缺封面的书 key。
// 只扫 DOM 里真实存在的卡片，天然与虚拟滚动对齐；返回按视口从上到下排序。
function collectVisibleCoverlessKeys() {
  const out = [];
  const h = window.innerHeight || 0;
  const seen = new Set();
  document.querySelectorAll(
    '.card[data-key], .cover-cell[data-key], .frame[data-key], .row[data-key]'
  ).forEach((el) => {
    const key = el.dataset.key;
    if (!key || seen.has(key)) return;
    const b = baseBooks.find((x) => x.key === key);
    if (!b || b.cover_meta) return;
    const r = el.getBoundingClientRect();
    if (r.bottom < -320 || r.top > h + 320) return;
    seen.add(key);
    out.push({ key, top: r.top });
  });
  out.sort((a, b) => a.top - b.top);
  return out.slice(0, 12).map((x) => x.key);
}

async function fillMissingCovers() {
  if (coverFilling) return;
  if (!baseBooks.length) return;
  coverFilling = true;
  try {
    // 1.5.3：视口内缺封面的书优先补，其余交给后台队列按 added_at DESC 补全
    await invoke("cover_queue_start", { priority: collectVisibleCoverlessKeys() });
    // Rust 抽不出来的 PDF（首页得 pdf.js 画），这里补
    if (baseBooks.some((b) => (b.fmt || "").toLowerCase() === "pdf" && !b.cover_meta)) {
      await fillPdfCovers();
    }
  } catch (e) {
    console.warn("启动封面后台队列失败", e);
  } finally {
    coverFilling = false;
  }
}

// 1.5.3：滚动时对新进入视口、缺封面的书立即优先补（与后台队列并行，不占其闸门）。
let coverEnsureBusy = false;
let coverEnsureRaf = 0;
function scheduleVisibleCoverEnsure() {
  if (coverEnsureRaf) return;
  coverEnsureRaf = requestAnimationFrame(() => {
    coverEnsureRaf = 0;
    if (coverEnsureBusy) return;
    const keys = collectVisibleCoverlessKeys().filter(
      (k) => (bookByKey(k)?.fmt || "").toLowerCase() !== "pdf"
    );
    if (!keys.length) return;
    coverEnsureBusy = true;
    invoke("cover_ensure", { keys })
      .catch((e) => console.warn("视口优先补封面失败", e))
      .finally(() => { coverEnsureBusy = false; });
  });
}
function bookByKey(key) {
  return baseBooks.find((x) => x.key === key);
}

// 收到后台队列 / 视口优先补好的封面：标记元数据并换图。
// 1.5.3：一批（可能多次 emit）合并到一次 rAF 刷新，coverV 只 +1、DOM 只查一遍，
// 避免频繁重绘闪烁；coverUrlOf 判断已带当前版本的图不再重复 arm。
let pendingCoverKeys = new Set();
let coverFlushRaf = 0;
function onCoversBatch(e) {
  const keys = (e && e.payload && e.payload.keys) || [];
  if (!Array.isArray(keys) || !keys.length) return;
  for (const k of keys) pendingCoverKeys.add(k);
  if (coverFlushRaf) return;
  coverFlushRaf = requestAnimationFrame(() => {
    coverFlushRaf = 0;
    const batch = Array.from(pendingCoverKeys);
    pendingCoverKeys.clear();
    if (!batch.length) return;
    const keySet = new Set(batch);
    for (const b of baseBooks) {
      if (keySet.has(b.key)) { b.cover = true; b.cover_meta = true; }
    }
    coverV++;
    const v = coverV;
    const sel = batch.map(
      (k) => `.frame[data-key="${k}"] img, .cover-cell[data-key="${k}"] img, .card[data-key="${k}"] img`
    ).join(", ");
    document.querySelectorAll(sel).forEach((img) => {
      if (!img.dataset.thumb) return;
      const k = img.dataset.key || img.closest("[data-key]")?.dataset.key;
      if (!k || !keySet.has(k)) return;
      img.dataset.thumb = `${BASE}/thumb/${k}?v=${v}`;
      img.dataset.fit = `${BASE}/fit/${k}?v=${v}`;
      // 已是当前版本的图不重复 arm（cover-lazy 内部对相同 URL 也不会二次解码）
      if (coverUrlOf(img) === img.dataset.thumb) return;
      armLazyCover(img, getCvOpt().fit === "contain" ? img.dataset.fit : img.dataset.thumb);
    });
    // 占位块（无 img）现在有封面了，换成图
    for (const k of batch) swapCoverImg(k);
  });
}

// 把某张卡片上的占位块换成封面图（不整页重排）
function swapCoverImg(key) {
  const card = document.querySelector(`.card[data-key="${key}"]`);
  const frame = card && card.querySelector(".frame");
  if (!frame || frame.querySelector("img")) return;
  const ph = frame.querySelector(".ph");
  if (ph) ph.remove();
  coverV++;
  const img = document.createElement("img");
  img.loading = "lazy";
  img.dataset.thumb = `${BASE}/thumb/${key}?v=${coverV}`;
  img.dataset.fit = `${BASE}/fit/${key}?v=${coverV}`;
  img.src = getCvOpt().fit === "contain" ? img.dataset.fit : img.dataset.thumb;
  img.style.opacity = "0";
  img.style.transition = "opacity .25s";
  img.onload = () => { img.style.opacity = "1"; };
  img.onerror = () => { img.remove(); };
  frame.insertBefore(img, frame.firstChild);
}

// PDF 没有封面：借 pdf.js 画首页，回写书库（一次最多 3 本，别拖慢首屏）
const pdfCoverTried = new Set();
async function fillPdfCovers() {
  const list = baseBooks
    .filter((b) => !b.cover_meta && (b.fmt || "").toLowerCase() === "pdf" && !pdfCoverTried.has(b.key))
    .slice(0, 3);
  if (!list.length) return;
  let lib;
  try { lib = await pxLoadLib(); } catch (e) { return; }
  for (const b of list) {
    pdfCoverTried.add(b.key);
    let doc = null;
    try {
      // 0.2.4：同样改为字节直读，避免打包后 url 回退成 HTML（Unexpected token '<'）。
      const bytes = await pdfBookBytes(b.key);
      doc = await lib.getDocument({
        data: new Uint8Array(bytes),
        cMapUrl: pxUrl(PX_CMAPS),
        cMapPacked: true,
        standardFontDataUrl: pxUrl(PX_FONTS),
      }).promise;
      const page = await doc.getPage(1);
      const v0 = page.getViewport({ scale: 1 });
      const v = page.getViewport({ scale: Math.min(1.2, 480 / v0.width) });
      const canvas = document.createElement("canvas");
      canvas.width = Math.max(1, Math.floor(v.width));
      canvas.height = Math.max(1, Math.floor(v.height));
      const ctx = canvas.getContext("2d", { alpha: false });
      ctx.fillStyle = "#fff";
      ctx.fillRect(0, 0, canvas.width, canvas.height);
      await page.render({ canvasContext: ctx, viewport: v }).promise;
      const data = canvas.toDataURL("image/jpeg", 0.86).split(",")[1];
      await invoke("set_pdf_cover", { key: b.key, data });
      b.cover = true;
      b.cover_meta = true;
      swapCoverImg(b.key);
    } catch (e) {
      console.warn("PDF 封面失败", b.key, e);
    } finally {
      if (doc) { try { doc.destroy(); } catch (e) {} }
    }
  }
}

// R7 B2：底部 24px 状态条，显示书库规模 / 当前显示
function updateStatus() {
  const bar = $("statusbar");
  if (!bar) return;
  // 0.2.2：总数只用当前书库真实条目，和列表同口径（不再拿全库 facets 糊弄）
  const totalAll = baseBooks.length || (facetsData && facetsData.total) || 0;
  $("sTotal").textContent = `书库 ${totalAll} 本`;
  const mid = $("sMid");
  if (mid) {
    if (selection && selection.size > 0) mid.textContent = `已选 ${selection.size} 本`;
    else mid.textContent = bgTaskText || "";
  }
  const homeVisible = !!$("homePage") && !$("homePage").hidden;
  if (homeVisible) {
    // 主页：当前视图就是主页，只报在读书的数量
    const reading = baseBooks.filter(
      (b) => (b.status || "") !== "archived" && b.state !== "finished" && (b.state === "reading" || Number(b.percent) > 0)
    ).length;
    $("sShown").textContent = `当前：主页 · 在读 ${reading} 本`;
  } else {
    const viewLabel = activeFilter
      ? activeFilter.kind === "view"
        ? (VIEW_LABEL[activeFilter.value] || activeFilter.value)
        : activeFilter.value
      : "全部";
    $("sShown").textContent = `当前：${viewLabel}(${baseBooks.length}) · 显示 ${books.length} 本`;
  }
  const sc = $("sScan");
  if (sc && !sc.textContent) sc.textContent = `最近扫描 ${fmtScanTime(localStorage.getItem("bookshelf.lastScan"))}`;
}

// ---------- 筛选与排序 ----------
// R7 B2-02：格式 / 状态 / 标签是多选数组，封面是单选，排序单独
let filterState = { fmt: [], state: [], cover: "", tags: [], sort: "lastread" };
function hasAnyFilter() {
  return !!(filterState.fmt.length || filterState.state.length || filterState.cover || filterState.tags.length);
}

// 中文按拼音、英文按字母，数值型字段单独处理
const collator = new Intl.Collator("zh-Hans-CN", { numeric: true, sensitivity: "base" });

// R7 B2-04：系列视图里按卷号排，卡片上也标出第几卷
function inSeriesView() {
  return !!(activeFilter && activeFilter.kind === "series");
}
function volText(b) {
  return inSeriesView() && b.volume > 0 ? `卷 ${Math.round(b.volume)}` : "";
}

function sortBooks(list) {
  const arr = list.slice();
  // 系列里按 series_index（卷号）排，没记卷号的排最后
  if (inSeriesView()) {
    return arr.sort(
      (a, b) =>
        (a.volume > 0 ? a.volume : 1e9) - (b.volume > 0 ? b.volume : 1e9) ||
        collator.compare(a.title || "", b.title || "")
    );
  }
  switch (filterState.sort) {
    case "title":
      return arr.sort((a, b) => collator.compare(a.title || "", b.title || ""));
    case "author":
      return arr.sort(
        (a, b) => collator.compare(a.author || "", b.author || "") || collator.compare(a.title || "", b.title || "")
      );
    case "size":
      return arr.sort((a, b) => (b.size || 0) - (a.size || 0));
    case "format":
      return arr.sort((a, b) => collator.compare(a.fmt || "", b.fmt || "") || collator.compare(a.title || "", b.title || ""));
    case "added":
      return arr.sort((a, b) => (b.added || 0) - (a.added || 0) || collator.compare(a.title || "", b.title || ""));
    case "lastread":
      return arr.sort((a, b) => (b.last_read || 0) - (a.last_read || 0) || collator.compare(a.title || "", b.title || ""));
    default:
      return arr.sort((a, b) => (b.updated || 0) - (a.updated || 0) || collator.compare(a.title || "", b.title || ""));
  }
}

// B0-02：格式清单从 Rust 注册表取，前端只负责展示与排序
async function loadFormatSpecs() {
  try {
    const list = await invoke("format_specs");
    if (Array.isArray(list) && list.length) FORMAT_SPECS = list;
  } catch (e) {
    console.warn("format_specs 失败", e);
  }
}

function formatSpecFor(fmt) {
  const key = String(fmt || "epub").toLowerCase();
  return FORMAT_SPECS.find((s) => s.id === key || (s.extensions || []).includes(key)) || null;
}

function formatLabel(fmt) {
  const s = formatSpecFor(fmt);
  return s ? s.label : String(fmt || "epub").toUpperCase();
}

function formatRank(fmt) {
  const s = formatSpecFor(fmt);
  return s ? FORMAT_SPECS.indexOf(s) : 999;
}

// R7 B2-02：格式、状态、标签的数量统计集中算，浮层里带数字
let fmtOptions = [];

// 格式清单按注册表生成；未知格式仍保留，避免旧库数据被藏起来
function fillFormats() {
  const counts = new Map();
  for (const b of baseBooks) {
    const f = (b.fmt || "epub").toLowerCase();
    counts.set(f, (counts.get(f) || 0) + 1);
  }
  const opts = FORMAT_SPECS.map((s) => ({
    value: s.id,
    label: s.label,
    count: counts.get(s.id) || 0,
    rank: FORMAT_SPECS.indexOf(s),
  }));
  for (const [f, n] of counts) {
    if (!opts.some((o) => o.value === f)) {
      opts.push({ value: f, label: f.toUpperCase(), count: n, rank: 999 });
    }
  }
  opts.sort((a, b) => a.rank - b.rank || a.label.localeCompare(b.label));
  fmtOptions = opts.filter((o) => o.count > 0);
  // 已选格式如果在新库里不存在了，自动摘掉
  const alive = new Set(opts.map((o) => o.value));
  const kept = filterState.fmt.filter((f) => alive.has(f));
  if (kept.length !== filterState.fmt.length) {
    filterState.fmt = kept;
    saveFilters();
  }
}

function tagCounts() {
  const counts = new Map();
  for (const b of baseBooks) for (const t of b.tags || []) counts.set(t, (counts.get(t) || 0) + 1);
  return [...counts.entries()]
    .sort((a, b) => b[1] - a[1] || collator.compare(a[0], b[0]))
    .map(([name, count]) => ({ value: name, label: name, count }));
}

function saveFilters() {
  localStorage.setItem("bookshelf.filters", JSON.stringify(filterState));
}

// 旧版本的筛选是 4 个字符串，读进来统一折成新结构
function loadFilters() {
  let saved = {};
  try {
    saved = JSON.parse(localStorage.getItem("bookshelf.filters") || "{}") || {};
  } catch (e) {
    saved = {};
  }
  const arr = (v) => (Array.isArray(v) ? v.filter((x) => typeof x === "string" && x) : v ? [v] : []);
  filterState = {
    fmt: arr(saved.fmt),
    state: arr(saved.state),
    cover: ["yes", "no"].includes(saved.cover) ? saved.cover : "",
    tags: arr(saved.tags),
    sort: ["lastread", "title", "author", "added", "format", "size"].includes(saved.sort) ? saved.sort : "lastread",
  };
}

// 已选条件渲染成 chip：点 ✕ 摘掉单个条件，不用重新打开面板
function renderChips() {
  const box = $("fChips");
  const groups = [
    { key: "fmt", names: (v) => (fmtOptions.find((o) => o.value === v) || {}).label || v.toUpperCase() },
    { key: "state", names: (v) => stateText(v) },
    { key: "tags", names: (v) => v },
  ];
  box.innerHTML = "";
  for (const g of groups) {
    for (const v of filterState[g.key]) {
      const chip = document.createElement("span");
      chip.className = "fchip";
      const b = document.createElement("b");
      b.textContent = g.names(v);
      const x = document.createElement("button");
      x.type = "button";
      x.textContent = "✕";
      x.title = "移除这个条件";
      x.onclick = () => {
        filterState[g.key] = filterState[g.key].filter((x2) => x2 !== v);
        saveFilters();
        refresh();
        if (!$("fPop").hidden) renderFpop(popKind);
      };
      chip.append(b, x);
      box.appendChild(chip);
    }
  }
  if (filterState.cover) {
    const chip = document.createElement("span");
    chip.className = "fchip";
    const b = document.createElement("b");
    b.textContent = filterState.cover === "yes" ? "有封面" : "无封面";
    const x = document.createElement("button");
    x.type = "button";
    x.textContent = "✕";
    x.title = "移除这个条件";
    x.onclick = () => {
      filterState.cover = "";
      saveFilters();
      refresh();
      if (!$("fPop").hidden) renderFpop(popKind);
    };
    chip.append(b, x);
    box.appendChild(chip);
  }
  $("fReset").hidden = !hasAnyFilter();
  // 0.2.2：待读/收藏/归档这类集合页本身就是状态集合，再给「状态」筛选只会互相打架
  const coll = !!(activeFilter && activeFilter.kind === "view"
    && ["toread", "favorite", "archived", "reading"].includes(activeFilter.value));
  const stBtn = document.querySelector('.filters .fgroup[data-kind="state"]');
  if (stBtn) stBtn.style.display = coll ? "none" : "";
  for (const btn of document.querySelectorAll(".filters .fgroup")) {
    const k = btn.dataset.kind;
    const on = k === "cover" ? !!filterState.cover : filterState[k] === undefined ? false : filterState[k].length > 0;
    btn.classList.toggle("has", !!on);
  }
}

// ---------- 筛选浮层 ----------
let popKind = "";
function closeFpop() {
  $("fPop").hidden = true;
  popKind = "";
}
function openFpop(kind, anchor) {
  popKind = kind;
  renderFpop(kind);
  const pop = $("fPop");
  pop.hidden = false;
  const r = anchor.getBoundingClientRect();
  pop.style.left = `${Math.round(r.left)}px`;
  pop.style.top = `${Math.round(r.bottom + 6)}px`;
  pop.style.minWidth = `${Math.max(208, Math.round(r.width + 90))}px`;
}
function renderFpop(kind) {
  const pop = $("fPop");
  pop.innerHTML = "";
  let opts = [];
  if (kind === "fmt") opts = fmtOptions.length ? fmtOptions : [{ value: "", label: "还没读到格式", count: 0, disabled: true }];
  else if (kind === "state") {
    const counts = {};
    for (const b of baseBooks) counts[b.state || "unread"] = (counts[b.state || "unread"] || 0) + 1;
    opts = STATE_OPTIONS.map((o) => ({ ...o, count: counts[o.value] || 0 }));
  } else if (kind === "cover") {
    const yes = baseBooks.filter((b) => b.cover_meta).length;
    opts = COVER_OPTIONS.map((o) => ({ ...o, count: o.value === "yes" ? yes : baseBooks.length - yes }));
  } else if (kind === "tags") {
    opts = tagCounts();
  }
  const head = document.createElement("div");
  head.className = "fp-h";
  head.textContent = { fmt: "格式（可多选）", state: "阅读状态（可多选）", cover: "封面", tags: "标签（可多选）" }[kind] || "";
  pop.appendChild(head);
  if (!opts.length) {
    const em = document.createElement("div");
    em.className = "fp-empty";
    em.textContent = kind === "tags" ? "这个范围里还没有标签" : "没有可选项";
    pop.appendChild(em);
  }
  for (const o of opts) {
    const row = document.createElement("div");
    row.className = "fp-i";
    const on =
      kind === "cover"
        ? filterState.cover === o.value
        : (filterState[kind] || []).includes(o.value);
    row.classList.toggle("on", on);
    const bx = document.createElement("span");
    bx.className = "bx";
    bx.textContent = on ? "✓" : "";
    const nm = document.createElement("span");
    nm.className = "nm";
    nm.textContent = o.label;
    const c = document.createElement("span");
    c.className = "c";
    c.textContent = o.count || "";
    row.append(bx, nm, c);
    if (!o.disabled) {
      row.onclick = () => {
        if (kind === "cover") {
          filterState.cover = filterState.cover === o.value ? "" : o.value;
        } else {
          const arr = filterState[kind] || [];
          filterState[kind] = arr.includes(o.value) ? arr.filter((v) => v !== o.value) : arr.concat(o.value);
        }
        saveFilters();
        refresh();
        renderFpop(kind);
      };
    }
    pop.appendChild(row);
  }
  const foot = document.createElement("div");
  foot.className = "fp-f";
  const clear = document.createElement("button");
  clear.textContent = "清空本组";
  clear.onclick = () => {
    if (kind === "cover") filterState.cover = "";
    else filterState[kind] = [];
    saveFilters();
    refresh();
    renderFpop(kind);
  };
  const done = document.createElement("button");
  done.textContent = "收起";
  done.onclick = () => closeFpop();
  foot.append(clear, done);
  pop.appendChild(foot);
}

function bindFilters() {
  loadFilters();
  $("fSort").value = filterState.sort;
  $("fSort").onchange = () => {
    filterState.sort = $("fSort").value;
    saveFilters();
    refresh();
  };
  $("fPageSize").value = storedPageSize === "-1" ? "-1" : String(pageSize);
  $("fPageSize").onchange = () => {
    const v = Number($("fPageSize").value);
    localStorage.setItem("bookshelf.pageSize", String(v));
    pageSize = v === -1 ? autoPageSize() : Math.max(0, v || 0);
    // 切换每页数量时保留当前页，由 render() 夹紧到合法范围
    render(books);
  };
  // 自适应模式下，窗口尺寸变化时重算每页数量并刷新
  let resizeTimer = null;
  window.addEventListener("resize", () => {
    if ((localStorage.getItem("bookshelf.pageSize") || "-1") !== "-1") return;
    if (resizeTimer) clearTimeout(resizeTimer);
    resizeTimer = setTimeout(() => { pageSize = autoPageSize(); render(books); }, 180);
  });
  $("fPrev").onclick = () => {
    if (pageNo > 1) { pageNo--; render(books); }
  };
  $("fNext").onclick = () => {
    const totalPages = pageSize > 0 ? Math.max(1, Math.ceil(books.length / pageSize)) : 1;
    if (pageNo < totalPages) { pageNo++; render(books); }
  };
  for (const btn of document.querySelectorAll(".filters .fgroup")) {
    btn.onclick = (ev) => {
      ev.stopPropagation();
      const kind = btn.dataset.kind;
      if (!($("fPop").hidden) && popKind === kind) closeFpop();
      else openFpop(kind, btn);
    };
  }
  $("fReset").onclick = () => {
    filterState = { fmt: [], state: [], cover: "", tags: [], sort: filterState.sort };
    saveFilters();
    refresh();
    if (!$("fPop").hidden) renderFpop(popKind);
  };
  document.addEventListener("click", (ev) => {
    if ($("fPop").hidden) return;
    if (!$("fPop").contains(ev.target) && !ev.target.closest(".filters .fgroup")) closeFpop();
  });
  window.addEventListener("keydown", (ev) => {
    if (ev.key === "Escape" && !$("fPop").hidden) closeFpop();
  });
  window.addEventListener("resize", () => closeFpop());
}

// 主路径：先读库，库里没有这个目录的书再现场扫描
// ---------- 0.1.71 书库目录：可多选，跨盘 ----------
//
// 以前只能往输入框里粘一个路径，书散在 D 盘和移动硬盘上就得来回改。现在
// 「浏览…」一次可以选多个目录：选 1 个当作当前书库目录；选多个则记住这组目录，
// 扫描时逐个入库，书库视图显示"全部书库"（root 传空串 = 不过滤前缀）。
function libRoots() {
  // 0.1.74：以 SQLite library_roots 为准（roots.js 启动时 hydrate 过）。
  // 表为空时才回落到旧的 localStorage 工作副本。
  const fromDb = rootPaths();
  if (fromDb.length) return fromDb;
  try {
    const v = JSON.parse(localStorage.getItem("bookshelf.roots") || "[]");
    return Array.isArray(v) ? v.filter((x) => typeof x === "string" && x) : [];
  } catch (e) {
    return [];
  }
}
function setLibRoots(list) {
  // 仅同步本地工作副本；权威写入走 roots.js 的 addRoots/renameRoot/removeRoot。
  localStorage.setItem("bookshelf.roots", JSON.stringify(list || []));
}
function allRootsMode() {
  return libRoots().length > 1;
}
// 输入框为空时：多目录模式 = 全部书库（""），否则回落到默认目录
function curRoot() {
  const v = $("root").value.trim();
  if (v) return v;
  return allRootsMode() ? "" : (defaultRoot()?.path || DEFAULT_ROOT);
}

async function loadLibrary(opts) {
  const preserveHome = !!(opts && opts.preserveHome);
  // 异步取数序号：晚到的旧请求不得覆盖新页面
  const seq = ++libLoadSeq;
  // 切换到书库 / 文件夹时，先把「主页 / 统计 / 笔记」这些整页视图收掉，
  // 否则点左栏书库目录后屏幕还停在统计页，得再点一次统计/笔记才能回去。
  if (!preserveHome) closeHome();
  closeStats();
  closeNotes();
  const root = curRoot();
  if (root) localStorage.setItem("bookshelf.root", root);
  const boot = $("boot");
  if (boot) boot.remove();
  renderSkeleton();
  const t0 = performance.now();
  try {
    const view = await invoke("open_library", { root });
    if (seq !== libLoadSeq) return;
    if (view && view.books && view.books.length) {
      baseBooks = view.books;
      await refreshBmCounts();
      if (seq !== libLoadSeq) return;
      refreshNoteBadge();
      libInfo = { kind: "库", ms: Math.round(performance.now() - t0) };
      fillFormats();
      refresh();
      loadFacets(root);
      scheduleAutoBackup();
      warmFirstScreen(); // 0.1.74：首屏 60 张封面后台预热
      return;
    }
  } catch (e) {
    if (seq !== libLoadSeq) return;
    console.warn("open_library 失败", e);
    logLine("读库失败：" + e, "err");
    renderError("书库读不出来", e, [
      { label: "重试", primary: true, fn: () => loadLibrary() },
      { label: "重新扫描", fn: () => scan() },
      { label: "打开设置", fn: () => openUiSettings() },
    ]);
    return;
  }
  if (seq !== libLoadSeq) return;
  await scan();
}

// 兜底路径：现场扫描（Rust 侧已放阻塞线程池，窗口不会假死）
async function scan() {
  const seq = ++libLoadSeq;
  const root = curRoot();
  if (root) localStorage.setItem("bookshelf.root", root);
  const boot = $("boot");
  if (boot) boot.remove();
  renderSkeleton();
  // 多目录模式（输入框空、记住的目录多于一个）：逐个入库后读回全库
  if (!root) return scanAllRoots();
  logLine(`开始扫描：${root}`);
  const t0 = performance.now();
  try {
    baseBooks = await invoke("scan_books", { root });
    if (seq !== libLoadSeq) return;
  } catch (e) {
    if (seq !== libLoadSeq) return;
    logLine("扫描失败：" + e, "err");
    renderError("扫描失败", e, [
      { label: "重试", primary: true, fn: () => scan() },
      { label: "打开设置", fn: () => openUiSettings() },
    ]);
    return;
  }
  libInfo = { kind: "扫描", ms: Math.round(performance.now() - t0) };
  logLine(`扫描完成：${baseBooks.length} 本 · ${libInfo.ms} ms`);
  setLastScan();
  fillFormats();
  refresh();
  loadFacets(root);
  scheduleAutoBackup();
  warmFirstScreen(); // 0.1.74
}

// 多目录扫描：一次把记住的若干目录（可能跨盘）全部入库，再读回整个库
async function scanAllRoots() {
  const roots = libRoots();
  if (!roots.length) return scan();
  const boot = $("boot");
  if (boot) boot.remove();
  renderSkeleton();
  logLine(`开始扫描 ${roots.length} 个目录：${roots.join("；")}`);
  const t0 = performance.now();
  let out;
  try {
    out = await invoke("scan_roots", { roots });
  } catch (e) {
    logLine("扫描失败：" + e, "err");
    renderError("扫描失败", e, [
      { label: "重试", primary: true, fn: () => scanAllRoots() },
      { label: "打开设置", fn: () => openUiSettings() },
    ]);
    return;
  }
  baseBooks = out.books || [];
  libInfo = { kind: "扫描", ms: Math.round(performance.now() - t0) };
  logLine(`扫描完成：${baseBooks.length} 本 · ${roots.length} 个目录 · ${libInfo.ms} ms`);
  setLastScan();
  if (out.errors && out.errors.length) {
    for (const msg of out.errors) logLine("目录扫描失败：" + msg, "err");
    toast(`${out.errors.length} 个目录扫不进去，详情见操作日志`);
  }
  fillFormats();
  refresh();
  loadFacets("");
  scheduleAutoBackup();
  warmFirstScreen(); // 0.1.74
}

// 「浏览…」：调系统目录选择框（可多选、可跨盘），选完直接入库
async function browseFolders() {
  let picked;
  try {
    picked = await invoke("pick_folders");
  } catch (e) {
    // 用户点"取消"不是错误，不弹提示
    if (!String(e).includes("没有选择")) toast("打开目录选择器失败：" + e);
    return;
  }
  if (!picked || !picked.length) return;
  // 0.1.74：先写 SQLite（权威副本），再重绘左栏；失败才回落到旧本地清单
  try {
    await addRoots(picked);
    rootsView = currentRoots();
    renderLibraries();
  } catch (e) {
    console.warn("书库目录写库失败，回落到本地清单", e);
    setLibRoots(picked);
  }
  if (picked.length === 1) {
    $("root").value = picked[0];
    $("root").placeholder = "";
    await scan();
    return;
  }
  $("root").value = "";
  $("root").placeholder = `全部书库（${picked.length} 个目录）`;
  await scanAllRoots();
}

// 增量重扫：库里已有的书只比 mtime + size，没变的不读内容；消失的标记回收站
async function rescan() {
  const root = curRoot();
  if (root) localStorage.setItem("bookshelf.root", root);
  // 多目录模式：每个目录各跑一次增量扫描，汇总一行提示
  if (!root && allRootsMode()) {
    let added = 0, changed = 0, removed = 0, scanned = 0, failed = 0, dup = 0;
    bgTaskText = "正在扫描书库…";
    updateStatus();
    for (const r of libRoots()) {
      try {
        const x = await invoke("rescan_library", { root: r });
        added += x.added; changed += x.changed; removed += x.removed; scanned += x.scanned;
        dup += x.duplicates || 0;
      } catch (e) {
        failed += 1;
        logLine(`增量扫描失败：${r} · ${e}`, "err");
      }
    }
    bgTaskText = "";
    setLastScan();
    updateStatus();
    toast(`扫描完成：新增 ${added}，更新 ${changed}，跳过 ${dup} · 移除 ${removed} · 共扫 ${scanned} 本${failed ? ` · ${failed} 个失败` : ""}`);
    await loadLibrary();
    return;
  }
  let boot = $("boot");
  if (!boot) {
    boot = document.createElement("div");
    boot.id = "boot";
    $("grid").before(boot);
  }
  boot.textContent = "正在增量扫描（没变过的书不会重读）…";
  bgTaskText = "正在扫描书库…";
  updateStatus();
  try {
    const r = await invoke("rescan_library", { root });
    libInfo = { kind: "增量扫描", ms: r.ms };
    if (boot) boot.remove();
    toast(`扫描完成：新增 ${r.added}，更新 ${r.changed}，跳过 ${(Number(r.duplicates) || 0) + (Number(r.skip_total) || 0)}${r.skip_detail && r.skip_detail !== "无" ? `（${r.skip_detail}）` : ""} · 移除 ${r.removed} · 未变 ${r.unchanged} · 共扫 ${r.scanned} 本 · ${r.ms} ms`);
    await loadLibrary();
  } catch (e) {
    console.warn("rescan_library 失败，退回全量扫描", e);
    await scan();
  } finally {
    bgTaskText = "";
    setLastScan();
    updateStatus();
  }
}

function syncListPager(total, totalPages) {
  const pager = $("listPager");
  if (!pager) return;
  // 0.2.5：书库页才预留底栏高度，避免首页 / 统计页底部留空
  const libraryOn = !!($("libraryView") && !$("libraryView").hidden);
  $("shell")?.classList.toggle("has-pager", libraryOn && totalPages > 1);
  pager.hidden = !libraryOn || totalPages <= 1;
  $("fPageLabel").textContent = `${pageNo} / ${totalPages}`;
  $("fPrev").disabled = pageNo <= 1;
  $("fNext").disabled = pageNo >= totalPages;
  $("fCount").textContent = `显示 ${total} / ${baseBooks.length} 本`;
}

function render(list) {
  const viewTitles = { reading: "在读", favorite: "收藏", archived: "归档", wish: "待读" };
  const isCat = !!(activeFilter && activeFilter.kind === "category");
  $("libraryTitle").textContent = activeFilter && activeFilter.kind === "view"
    ? viewTitles[activeFilter.value] || VIEW_LABEL[activeFilter.value] || "全部"
    : isCat ? `分类 / ${activeFilter.value}` : "全部";
  // 仅在非系统分类下显示「重命名 / 删除」入口
  const ca = $("catActions");
  if (ca) ca.hidden = !(isCat && activeFilter.value !== "未分类");
  const totalPages = pageSize > 0 ? Math.max(1, Math.ceil(list.length / pageSize)) : 1;
  pageNo = Math.max(1, Math.min(totalPages, pageNo));
  const start = pageSize > 0 ? (pageNo - 1) * pageSize : 0;
  const pageList = pageSize > 0 ? list.slice(start, start + pageSize) : list;
  currentList = pageList;
  syncListPager(list.length, totalPages);
  // 切视图 / 重渲染前先摘掉旧的虚拟窗口，避免引用已移除的表格或网格
  resetVirtualView();
  if (viewMode === "list") {
    renderList(pageList);
  } else if (viewMode === "cover") {
    renderFlow(pageList);
  } else {
    renderGrid(pageList);
  }
  applySelMode();
  if (!homeOpen) autoSelectFirst(pageList);
}

// 0.2.1：进入任意筛选页自动选中并高亮第一本书，右侧加载它的详情。
function autoSelectFirst(list) {
  if (!list || !list.length) {
    clearDetail();
    return;
  }
  const keep =
    (currentKey && list.find((b) => b.key === currentKey)) ||
    (detailBook && list.find((b) => b.key === detailBook.key));
  const target = keep || list[0];
  setCurrent(target.key);
  if (!detailBook || detailBook.key !== target.key) showDetail(target, { auto: true });
}

// R7 B2：首屏骨架屏，按网格或列表给占位块，读库期间不空着
function renderSkeleton(n) {
  resetVirtualView();
  const grid = $("grid");
  const count = n || 12;
  if (viewMode === "list") {
    grid.className = "";
    let rows = "";
    for (let i = 0; i < Math.min(count, 10); i++) rows += '<div class="lskel"><i></i></div>';
    grid.innerHTML = `<div class="lskrow">${rows}</div>`;
    return;
  }
  grid.className = "";
  let cells = "";
  for (let i = 0; i < count; i++) {
    cells += '<div class="sc"><i class="pi"></i><i class="t1"></i><i class="t2"></i></div>';
  }
  grid.innerHTML = `<div class="skel">${cells}</div>`;
}

// R7 B2：错误态：一句话原因 + 至少一个能点的按钮
function renderError(title, detail, actions) {
  resetVirtualView();
  const grid = $("grid");
  grid.className = "";
  // 按钮文字走 textContent / DOM 构建，不再拼进 innerHTML（N-13）
  grid.innerHTML = '<div class="errbox"><b></b><p></p><div class="acts"></div></div>';
  const actsBox = grid.querySelector(".acts");
  (actions || []).forEach((a, i) => {
    const btn = document.createElement("button");
    if (a.primary) btn.className = "primary";
    btn.dataset.i = String(i);
    btn.textContent = a.label;
    btn.onclick = () => {
      const act = (actions || [])[i];
      if (act && act.fn) act.fn();
    };
    actsBox.appendChild(btn);
  });
  grid.querySelector("b").textContent = title;
  grid.querySelector("p").textContent = String(detail || "").replace(/^Error:\s*/, "").slice(0, 300);
  const boot = $("boot");
  if (boot) boot.remove();
}

// R7 B2：空库 / 当前视图没有书时的引导态
function renderEmpty(kind) {
  resetVirtualView();
  const grid = $("grid");
  grid.className = "";
  const info = {
    favorite: ["还没有收藏的书", "在书架上单选或多选一本书，点批量栏的「收藏」，或在右键菜单里收藏"],
    reading: ["还没有在读的书", "打开一本书读几页，有进度的书会出现在这里"],
    wish: ["待读是空的", "在书籍右键菜单里点「加入待读」，这本书就会出现在这里"],
    pending: ["没有待整理的书", "导入后还没确认过元数据的书会出现在这里"],
    archived: ["归档里是空的", "批量栏「归档」可以把不常看的书从书架主视图收起来"],
    failed: ["没有识别失败的书", "扫描时读不出元数据（书名 / 作者 / 封面的来源都没有）的书会集中在这里"],
    none: ["这个目录下还没书", "换一个书库目录，或点顶栏「扫描」把文件收进来"],
    search: ["没找到匹配的书", "换个更短的关键词，或者把筛选条件清掉再看"],
  }[kind] || ["这里没有书", ""];
  grid.innerHTML = `<div class="emptybox"><b></b><div></div></div>`;
  grid.querySelector("b").textContent = info[0];
  grid.querySelector(".emptybox div").textContent = info[1];
  // 筛空了就地把条件摘掉，不用再回顶栏找
  if (kind === "search") {
    const acts = document.createElement("div");
    acts.className = "eacts";
    if (hasAnyFilter()) {
      const b1 = document.createElement("button");
      b1.className = "btn";
      b1.textContent = "清空筛选条件";
      b1.onclick = () => {
        filterState = { fmt: [], state: [], cover: "", tags: [], sort: filterState.sort };
        saveFilters();
        refresh();
      };
      acts.appendChild(b1);
    }
    if ($("q").value.trim()) {
      const b2 = document.createElement("button");
      b2.className = "btn";
      b2.textContent = "清空关键词";
      b2.onclick = () => {
        $("q").value = "";
        refresh();
      };
      acts.appendChild(b2);
    }
    if (acts.children.length) grid.querySelector(".emptybox").appendChild(acts);
  }
}

// 大书库只挂载可视区与少量 overscan；选择仍以书籍 key 保存，不依赖 DOM。
const VIRTUAL_MIN = 120;
let virtualState = null;
let virtualRaf = 0;
let virtualForce = false;

function resetVirtualView() {
  virtualState = null;
  virtualForce = false;
  if (virtualRaf) cancelAnimationFrame(virtualRaf);
  virtualRaf = 0;
  const grid = $("grid");
  if (grid) {
    grid.style.height = "";
    delete grid.dataset.virtual;
    delete grid.dataset.rendered;
  }
}

function scheduleVirtualRender(force = false) {
  if (!virtualState) return;
  virtualForce = virtualForce || force;
  if (virtualRaf) return;
  virtualRaf = requestAnimationFrame(() => {
    virtualRaf = 0;
    const forceNow = virtualForce;
    virtualForce = false;
    if (!virtualState) return;
    if (virtualState.kind === "grid") updateVirtualGrid(forceNow);
    else if (virtualState.kind === "list") updateVirtualList(forceNow);
  });
}

const mainScroller = document.querySelector("main");
if (mainScroller) mainScroller.addEventListener("scroll", () => {
  scheduleVirtualRender(false);
  // 1.5.3：滚动到新区域时，视口内缺封面的书优先补（内部 rAF + busy 去重）
  if (typeof scheduleVisibleCoverEnsure === "function") scheduleVisibleCoverEnsure();
}, { passive: true });

// 无封面占位 / 格式徽章：复用 main-home.js 的唯一实现，避免书库 / 首页两套视觉
function coverPlaceholder(b) { return makeCoverPlaceholder(b); }

function gridCard(b, i) {
  const card = document.createElement("div");
  card.className = "card book-card";
  card.dataset.key = b.key;
  const tick = document.createElement("span");
  tick.className = "tick";
  tick.textContent = "";
  tick.title = "勾选（多选）";
  tick.onclick = (ev) => {
    ev.stopPropagation();
    toggleChecked(b, i);
  };
  card.appendChild(tick);
  const frame = document.createElement("div");
  frame.className = "frame book-cover";
  frame.dataset.fmt = String((b.fmt || "epub").toLowerCase());
  if (b.cover) {
    const img = document.createElement("img");
    img.loading = "lazy";
    img.draggable = false;
    img.dataset.thumb = `${BASE}/thumb/${b.key}?v=${coverV}`; img.dataset.fit = `${BASE}/fit/${b.key}?v=${coverV}`;
    // 0.2.6：书库卡片进视口才请求缩略图
    armLazyCover(img, getCvOpt().fit === "contain" ? img.dataset.fit : img.dataset.thumb);
    img.onerror = () => {
      img.remove();
      frame.appendChild(coverPlaceholder(b));
    };
    frame.appendChild(img);
  } else {
    frame.appendChild(coverPlaceholder(b));
  }
  // 0.2.7：有/无封面统一右上角小格式徽章
  frame.appendChild(makeFormatBadge(b));
  const t = document.createElement("div");
  t.className = "t";
  t.textContent = b.title || "(无标题)";
  const foot = document.createElement("div");
  foot.className = "card-foot";
  const a = document.createElement("div");
  a.className = "a";
  const vol = volText(b);
  a.textContent = vol ? `${vol} · ${authorLabel(b)}` : authorLabel(b);
  foot.appendChild(a);
  card.append(frame, t, foot);
  const bmN = bmCounts.get(b.key);
  if (bmN) {
    const badge = document.createElement("span");
    badge.className = "bmk";
    badge.textContent = "★ " + bmN;
    frame.appendChild(badge);
  }
  if (b.percent > 0) {
    const prog = document.createElement("div");
    prog.className = "prog";
    const done = b.percent >= 0.99 || b.state === "finished";
    const fill = document.createElement("i");
    fill.style.width = `${done ? 100 : Math.round(b.percent * 100)}%`;
    prog.appendChild(fill);
    const pct = document.createElement("div");
    pct.className = "pct" + (done ? " done" : "");
    pct.textContent = done ? "✓ 已读完" : b.percent >= 0.01 ? `已读 ${Math.round(b.percent * 100)}%` : "在读";
    foot.append(prog, pct);
  }
  card.onclick = (ev) => handleItemClick(b, i, card, ev);
  card.ondblclick = () => {
    if (!selMode) openBook(b);
  };
  if (selection.has(b.key)) card.classList.add("sel");
  if (b.key === currentKey) card.classList.add("selected");
  return card;
}

function updateVirtualGrid(force = false) {
  const v = virtualState;
  if (!v || v.kind !== "grid") return;
  const grid = v.grid;
  const main = document.querySelector("main");
  if (!main || !grid.isConnected || grid.offsetParent === null) return;
  const width = grid.clientWidth;
  if (width <= 0) return;
  const css = getComputedStyle(grid);
  const gapX = parseFloat(css.columnGap) || 0;
  const gapY = parseFloat(css.rowGap) || 0;
  const min = parseFloat(css.getPropertyValue("--card-min")) || 130;
  const cols = Math.max(1, Math.floor((width + gapX) / (min + gapX)));
  const trackW = (width - gapX * (cols - 1)) / cols;
  // 0.2.4：卡片封面宽约 130–150px，最大 150，封面固定 3 / 4.2，书名一行 + 作者/进度一行
  const cardW = Math.min(trackW, 150);
  const rowH = Math.ceil(cardW * (4.2 / 3) + 58);
  const rows = Math.ceil(v.list.length / cols);
  const changed = force || v.cols !== cols || Math.abs(v.trackW - trackW) > 0.5 || Math.abs(v.cardW - cardW) > 0.5 || v.rowH !== rowH || v.gapY !== gapY;
  if (changed) {
    v.cols = cols; v.trackW = trackW; v.cardW = cardW; v.rowH = rowH; v.gapY = gapY;
    grid.style.height = `${Math.max(0, rows * rowH + (rows - 1) * gapY)}px`;
  }
  const gridTop = grid.getBoundingClientRect().top - main.getBoundingClientRect().top + main.scrollTop;
  const stride = rowH + gapY;
  const firstRow = Math.max(0, Math.min(rows - 1, Math.floor((main.scrollTop - gridTop) / stride) - 3));
  const lastRow = Math.max(0, Math.min(rows - 1, Math.ceil((main.scrollTop + main.clientHeight - gridTop) / stride) + 3));
  const start = Math.min(v.list.length - 1, firstRow * cols);
  const end = Math.min(v.list.length, (lastRow + 1) * cols);
  if (!changed && start === v.start && end === v.end) return;
  const next = new Map();
  const frag = document.createDocumentFragment();
  for (let i = start; i < end; i++) {
    const card = (v.nodes && v.nodes.get(i)) || gridCard(v.list[i], i);
    const row = Math.floor(i / cols);
    const col = i % cols;
    card.style.width = `${cardW}px`;
    card.style.left = `${col * (trackW + gapX) + (trackW - cardW) / 2}px`;
    card.style.top = `${row * stride}px`;
    next.set(i, card);
    frag.appendChild(card);
  }
  grid.replaceChildren(frag);
  v.nodes = next;
  v.start = start; v.end = end;
  grid.dataset.rendered = String(end - start);
}

function renderGrid(list) {
  resetVirtualView();
  const grid = $("grid");
  grid.innerHTML = "";
  grid.onwheel = null;
  if (!list.length) {
    grid.className = "book-container view-card grid grid-view";
    const filtering = !!($("q").value.trim()) || hasAnyFilter();
    renderEmpty(activeFilter ? activeFilter.value : filtering ? "search" : "none");
    return;
  }
  if (list.length >= VIRTUAL_MIN) {
    grid.className = "book-container view-card grid grid-view virtual-grid";
    grid.dataset.virtual = "grid";
    virtualState = { kind: "grid", list, grid, nodes: new Map(), start: -1, end: -1, cols: 0, trackW: 0, cardW: 0, rowH: 0, gapY: 0 };
    updateVirtualGrid(true);
    return;
  }
  grid.className = "book-container view-card grid grid-view";
  for (let i = 0; i < list.length; i++) grid.appendChild(gridCard(list[i], i));
}

// ---------- 0.1.80：封面流视图（横向封面墙，中间项放大） ----------
let flowList = [];
let flowIndex = 0;

function renderFlow(list) {
  const grid = $("grid");
  flowList = list;
  grid.innerHTML = "";
  grid.className = "book-container view-cover flowwrap";
  if (!list.length) {
    const filtering = !!($("q").value.trim()) || hasAnyFilter();
    renderEmpty(activeFilter ? activeFilter.value : filtering ? "search" : "none");
    return;
  }
  if (flowIndex >= list.length) flowIndex = list.length - 1;
  if (flowIndex < 0) flowIndex = 0;

  // 0.1.86：纵向瀑布流（CSS columns），从上到下依次铺开，不再有横向滚动条。
  const track = document.createElement("div");
  track.className = "flowtrack";
  track.id = "flowTrack";
  let lastTap = { key: "", t: 0 };
  for (let i = 0; i < list.length; i++) {
    const b = list[i];
    const it = document.createElement("div");
    it.className = "flc";
    it.dataset.key = b.key;
    it.dataset.idx = String(i);
    it.title = `${b.title || "(无标题)"} · ${authorLabel(b)}`;
    const frame = document.createElement("div");
    frame.className = "fframe";
    frame.dataset.fmt = String((b.fmt || "epub").toLowerCase());
    const flowPh = () => {
      const ph = makeCoverPlaceholder(b);
      ph.classList.add("fph");
      return ph;
    };
    if (b.cover) {
      const img = document.createElement("img");
      img.loading = "lazy";
      img.draggable = false;
      img.dataset.thumb = `${BASE}/thumb/${b.key}?v=${coverV}`;
      img.dataset.fit = `${BASE}/fit/${b.key}?v=${coverV}`;
      // 0.2.6：封面墙进视口才请求缩略图
      armLazyCover(img, getCvOpt().fit === "contain" ? img.dataset.fit : img.dataset.thumb);
      img.onerror = () => {
        img.remove();
        frame.prepend(flowPh());
      };
      frame.appendChild(img);
    } else {
      frame.appendChild(flowPh());
    }
    // 0.2.7：有/无封面统一右上角小格式徽章
    frame.appendChild(makeFormatBadge(b));
    // 0.2.1：封面模式只保留封面本身，书名 / 作者 / 进度 / 说明文字全部不渲染
    const tick = document.createElement("span");
    tick.className = "tick";
    tick.title = "勾选（多选）";
    tick.onclick = (ev) => {
      ev.stopPropagation();
      toggleChecked(b, i);
    };
    it.append(frame, tick);
    if (selection.has(b.key)) it.classList.add("sel");
    if (b.key === currentKey) it.classList.add("selected");
    it.onclick = (ev) => {
      // 自己判定双击：不依赖原生 dblclick（首击若引起滚动/布局变化会丢事件）
      const now = Date.now();
      if (lastTap.key === b.key && now - lastTap.t < 420) {
        lastTap = { key: "", t: 0 };
        if (!selMode) { openBook(b); return; }
      }
      lastTap = { key: b.key, t: now };
      setFlowActive(i, false, false); // 单击不强制居中，避免封面从光标下移走
      handleItemClick(b, i, it, ev);
    };
    track.appendChild(it);
  }
  grid.appendChild(track);

  setFlowActive(flowIndex, false);
}

function setFlowActive(i, smooth, center = true) {
  if (!flowList.length) return;
  flowIndex = Math.max(0, Math.min(flowList.length - 1, i));
  const track = $("flowTrack");
  if (!track) return;
  for (let k = 0; k < track.children.length; k++)
    track.children[k].classList.toggle("on", k === flowIndex);
  const b = flowList[flowIndex];
  const info = $("flowInfo");
  if (info && b) {
    info.querySelector("b").textContent = b.title || "(无标题)";
    const pct = b.percent > 0 ? ` · ${Math.round(b.percent * 100)}%` : "";
    info.querySelector("span").textContent = `${authorLabel(b)} · ${(b.fmt || "epub").toUpperCase()}${pct}`;
  }
  const el = track.children[flowIndex];
  if (el && center) {
    el.scrollIntoView({ block: "nearest", inline: "nearest", behavior: smooth ? "smooth" : "auto" });
  }
}

// 封面流键盘：← → 切换，Enter 打开
document.addEventListener("keydown", (ev) => {
  if (viewMode !== "cover") return;
  if ($("reader").classList.contains("on")) return;
  if (document.querySelector(".modal.on")) return;
  const tag = (ev.target && ev.target.tagName || "").toLowerCase();
  if (tag === "input" || tag === "textarea" || tag === "select") return;
  if (["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"].includes(ev.key)) {
    ev.preventDefault();
    const back = ev.key === "ArrowLeft" || ev.key === "ArrowUp";
    setFlowActive(flowIndex + (back ? -1 : 1), true);
  } else if (ev.key === "Enter") {
    const b = flowList[flowIndex];
    if (b) openBook(b);
  }
});

// ---------- R7 B2-03 列表列：显隐 / 宽度 / 列序 ----------
const LIST_COLS = [
  { key: "cover", label: "封面", w: 56, min: 44 },
  { key: "title", label: "书名", w: 300, min: 120 },
  { key: "author", label: "作者", w: 150, min: 90 },
  { key: "category", label: "分类", w: 120, min: 80 },
  { key: "fmt", label: "格式", w: 76, min: 56 },
  { key: "size", label: "大小", w: 90, min: 64 },
  { key: "state", label: "状态", w: 88, min: 68 },
  { key: "percent", label: "进度", w: 76, min: 60 },
  { key: "publisher", label: "出版社", w: 150, min: 90 },
  { key: "publish_date", label: "出版日期", w: 108, min: 84 },
  { key: "added", label: "添加时间", w: 122, min: 92 },
  { key: "page_count", label: "页数", w: 72, min: 56 },
  { key: "language", label: "语言", w: 76, min: 56, hidden: true },
  { key: "tags", label: "标签", w: 140, min: 80, hidden: true },
];
const COL_DEF = new Map(LIST_COLS.map((c) => [c.key, c]));
let colState = LIST_COLS.map((c) => ({ key: c.key, w: c.w, hidden: !!c.hidden }));

function defaultCols() {
  return LIST_COLS.map((c) => ({ key: c.key, w: c.w, hidden: !!c.hidden }));
}
// 0.2.1：列表固定展示 12 个核心列，列设置只保留语言 / 标签两个可选列
const CORE_COLS = new Set([
  "cover", "title", "author", "category", "fmt", "size",
  "state", "percent", "publisher", "publish_date", "added", "page_count",
]);

function loadCols() {
  try {
    const saved = JSON.parse(localStorage.getItem("bookshelf.cols.v4") || "[]");
    if (!Array.isArray(saved) || !saved.length) return;
    const seen = new Set();
    const out = [];
    for (const it of saved) {
      const def = COL_DEF.get(it && it.key);
      if (!def || seen.has(def.key)) continue;
      seen.add(def.key);
      const w = Math.round(Number(it.w) || def.w);
      // 与拖拽共用同一上限；长书名只省略显示，不把整表撑破。
      const maxW = 520;
      // 核心列无论旧配置怎么写都强制显示，避免某个目录只剩三列
      out.push({ key: def.key, w: Math.max(def.min, Math.min(w, maxW)), hidden: CORE_COLS.has(def.key) ? false : !!it.hidden });
    }
    // 版本升级新加的列补在末尾
    for (const c of LIST_COLS) if (!seen.has(c.key)) out.push({ key: c.key, w: c.w, hidden: !!c.hidden });
    colState = out;
  } catch (e) {
    console.warn("列设置读不出来，用默认的", e);
  }
}
function saveCols() {
  localStorage.setItem("bookshelf.cols.v4", JSON.stringify(colState));
}
function visibleCols() {
  // 核心列强制显示（列设置里只能调整顺序/宽度，不能隐藏）
  const vis = colState.filter((c) => !c.hidden || CORE_COLS.has(c.key));
  return vis.length ? vis : colState.slice(0, 1);
}

// 时间：库里存的是秒，兜一下毫秒
function timeText(t) {
  if (!t) return "—";
  const ms = t > 1e12 ? t : t * 1000;
  const d = new Date(ms);
  if (isNaN(d.getTime())) return "—";
  const p = (n) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
}

// 0.2.2：全站唯一作者展示实现，见 js/format.js 的 formatAuthor
function authorLabel(b) {
  return fmtAuthor(b && b.author, b && b.nationality);
}

function colText(key, b) {
  switch (key) {
    case "title":
      return b.title || "(无标题)";
    case "author":
      return authorLabel(b);
    case "category":
      return b.category || "未分类";
    case "fmt":
      return (b.fmt || "epub").toUpperCase();
    case "size":
      return sizeText(b.size);
    case "state":
      if (b.state === "finished" || b.percent >= 0.99) return "已读完";
      if (b.state === "reading" || b.percent > 0) return "在读";
      return "未读";
    case "percent":
      if (b.percent >= 0.99 || b.state === "finished") return "100%";
      if (b.percent > 0) return `${Math.round(b.percent * 100)}%`;
      return "—";
    case "added":
      return timeText(b.added);
    // 0.1.77：Calibre 式扩充列
    case "publisher":
      return b.publisher || "—";
    case "publish_date":
      return fmtDate(b.publish_date) || "—";
    case "page_count":
      return b.page_count && b.page_count > 0 ? `${b.page_count} 页` : "—";
    case "language":
      return langLabel(b.language) || "—";
    case "tags":
      return (b.tags && b.tags.length) ? b.tags.join("、") : "—";
    default:
      return "";
  }
}

// 0.1.77：语言代码 → 中文（历史 zh-CN / chi 按前缀映射，不改库）
const LANG_LABELS = { zh: "中文", en: "英文", ja: "日文", ko: "韩文", fr: "法文", de: "德文", es: "西班牙文", ru: "俄文" };
function langLabel(v) {
  const s = String(v || "").trim();
  if (!s) return "";
  const head = s.split(/[-_]/)[0].toLowerCase();
  return LANG_LABELS[head] || (head === "chi" ? "中文" : s);
}

// ---------- 列设置浮层 ----------
let colPopFor = null;
function closeColPop() {
  $("colPop").hidden = true;
  colPopFor = null;
}
function openColPop(anchor) {
  renderColPop();
  const pop = $("colPop");
  pop.hidden = false;
  const r = anchor.getBoundingClientRect();
  pop.style.left = `${Math.round(Math.min(r.left, window.innerWidth - 260))}px`;
  pop.style.top = `${Math.round(r.bottom + 6)}px`;
}
function renderColPop() {
  const pop = $("colPop");
  pop.innerHTML = "";
  const head = document.createElement("div");
  head.className = "cp-h";
  head.textContent = "显示的列（顺序即列序）";
  pop.appendChild(head);
  if (visibleCols().length === 1) {
    // 只剩一列时提醒一句，不阻止
    const tip = document.createElement("div");
    tip.className = "cp-h";
    tip.textContent = "至少留一列，再取消就不让了";
    pop.appendChild(tip);
  }
  colState.forEach((c, idx) => {
    const def = COL_DEF.get(c.key);
    const fixed = CORE_COLS.has(c.key);
    const row = document.createElement("div");
    row.className = "cp-i" + (!c.hidden || fixed ? " on" : "") + (fixed ? " fixed" : "");
    const bx = document.createElement("span");
    bx.className = "bx";
    bx.textContent = !c.hidden || fixed ? "✓" : "";
    const nm = document.createElement("span");
    nm.className = "nm";
    nm.textContent = def.label;
    const mv = document.createElement("span");
    mv.className = "mv";
    const up = document.createElement("button");
    up.textContent = "↑";
    up.title = "往前挪";
    up.disabled = idx === 0;
    up.onclick = (ev) => {
      ev.stopPropagation();
      moveCol(idx, -1);
    };
    const dn = document.createElement("button");
    dn.textContent = "↓";
    dn.title = "往后挪";
    dn.disabled = idx === colState.length - 1;
    dn.onclick = (ev) => {
      ev.stopPropagation();
      moveCol(idx, 1);
    };
    mv.append(up, dn);
    row.append(bx, nm, mv);
    row.onclick = () => {
      if (fixed) {
        toast("核心列固定显示，只能调顺序和宽度");
        return;
      }
      if (!c.hidden && visibleCols().length <= 1) {
        toast("至少留一列");
        return;
      }
      c.hidden = !c.hidden;
      afterColChange();
    };
    pop.appendChild(row);
  });
  const foot = document.createElement("div");
  foot.className = "cp-f";
  const reset = document.createElement("button");
  reset.className = "btn";
  reset.textContent = "恢复默认";
  reset.onclick = () => {
    colState = defaultCols();
    afterColChange();
  };
  const done = document.createElement("button");
  done.className = "btn";
  done.textContent = "收起";
  done.onclick = () => closeColPop();
  foot.append(reset, done);
  pop.appendChild(foot);
}
function moveCol(idx, dir) {
  const to = idx + dir;
  if (to < 0 || to >= colState.length) return;
  const [it] = colState.splice(idx, 1);
  colState.splice(to, 0, it);
  afterColChange();
}
function afterColChange() {
  saveCols();
  renderColPop();
  if (currentList) renderList(currentList);
}

// 0.2.1：列表弹性列宽 —— 封面/格式/大小/状态/进度/日期/页数固定，书名限额，
// 作者/分类/出版社吸收剩余空间；总宽超过容器时外层横向滚动。
const LIST_FIXED = {
  cover: 56, fmt: 76, size: 90, state: 88, percent: 76,
  publish_date: 108, added: 122, page_count: 72,
  language: 76, tags: 140,
};
// 0.2.2：列宽先按声明宽度排版，宽了就等比压到各自下限，窄窗口才出现横向滚动；
// 还有余量就补给书名/出版社，保证表格 100% 铺满右侧，不留空白列。
function layoutListCols(cols, hostW) {
  const out = new Map();
  const avail = Math.max(320, Math.round(hostW || 960) - 30);
  const declared = (c) => Math.max(44, Number(c.w) || (COL_DEF.get(c.key) || {}).w || 90);
  // 0.2.7：收紧各列下限，1366/1440 常规窗口 12 列也能收进容器不裁切；1080p/2K 仍按声明宽度展开
  const minOf = (c) => {
    if (c.key === "title") return 100;
    if (c.key === "author") return 60;
    if (c.key === "category") return 56;
    if (c.key === "publisher") return 64;
    const d = COL_DEF.get(c.key) || {};
    return Math.max(40, Math.round((d.min || 56) * 0.72));
  };
  let total = 0;
  for (const c of cols) {
    const w = declared(c);
    out.set(c.key, w);
    total += w;
  }
  // 0.2.4：书名设上限，不吃满整行余量；固定列保持窄，弹性列吸收剩余宽度
  const titleMax = 220;
  if (out.has("title") && out.get("title") > titleMax) out.set("title", titleMax);
  total = 0;
  for (const c of cols) total += out.get(c.key);
  if (total > avail) {
    const slack = cols.reduce((s, c) => s + Math.max(0, out.get(c.key) - minOf(c)), 0);
    if (slack > 0) {
      const k = Math.min(1, (total - avail) / slack);
      for (const c of cols) {
        const cur = out.get(c.key);
        out.set(c.key, Math.round(cur - (cur - minOf(c)) * k));
      }
    }
  } else if (total < avail) {
    // 余量按权重分给作者 / 分类 / 出版社（弹性列），书名不再参与平分
    const weights = { author: 1.4, category: 1, publisher: 1.4 };
    const growable = cols.filter((c) => weights[c.key] && out.has(c.key));
    if (growable.length) {
      const rest = avail - total;
      const sum = growable.reduce((s, c) => s + weights[c.key], 0);
      let used = 0;
      growable.forEach((c, i) => {
        const add = i === growable.length - 1 ? rest - used : Math.floor(rest * weights[c.key] / sum);
        used += add;
        out.set(c.key, out.get(c.key) + add);
      });
    }
  }
  return out;
}
function syncListTableWidth(table, cols, widths) {
  if (!table) return;
  let total;
  if (cols && widths) {
    total = 30 + cols.reduce((sum, c) => sum + (widths.get(c.key) || c.w), 0);
  } else {
    total = 30;
    for (const el of table.querySelectorAll("colgroup col[data-col]")) total += parseFloat(el.style.width) || 0;
  }
  table.style.width = "100%";
  table.style.minWidth = `${Math.round(total)}px`;
}

// 表头拖拽调宽：用 pointer capture，保证每一列的竖线都能拖（不只是第一列）
function bindColGrip(th, col) {
  const grip = document.createElement("span");
  grip.className = "grip";
  grip.title = "左右拖动调宽";
  grip.addEventListener("pointerdown", (ev) => {
    ev.preventDefault();
    ev.stopPropagation();
    const x0 = ev.clientX;
    const w0 = col.w;
    const table = th.closest("table");
    const colEl = table && table.querySelector(`colgroup col[data-col="${col.key}"]`);
    grip.classList.add("on");
    document.body.classList.add("col-resizing");
    // 0.1.86：改用 window 上的监听。把手只有 7px，列变窄时把手会从光标下滑走，
    // 某些 WebView2 版本对 pointer capture 的移动事件补发不完整，表现为「向右能拖、
    // 向左拖不动」。window 监听不依赖把手位置，左右两个方向都能实时跟手。
    const move = (e2) => {
      const def = COL_DEF.get(col.key);
      const next = Math.max(def.min, Math.min(520, Math.round(w0 + (e2.clientX - x0))));
      if (next === col.w) return;
      col.w = next;
      if (colEl) colEl.style.width = `${next}px`;
      th.style.width = `${next}px`;
      syncListTableWidth(table);
    };
    const up = () => {
      grip.classList.remove("on");
      document.body.classList.remove("col-resizing");
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      window.removeEventListener("pointercancel", up);
      saveCols();
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
    window.addEventListener("pointercancel", up);
  });
  th.appendChild(grip);
}

// 表格宽度由 colgroup 决定（CSS max-content + min-width:100%），列宽变化会自动跟着走

// 列表行高随密度固定，虚拟滚动才能按行号直接算出可视窗口
function listRowHeight() {
  const d = getDensity();
  return d === "compact" ? 54 : d === "loose" ? 88 : 69;
}

function listRow(b, i, cols, rowH) {
  const tr = document.createElement("tr");
  tr.dataset.key = b.key;
  tr.dataset.idx = String(i);
  if (rowH) tr.style.height = `${rowH}px`;

  const tdTick = document.createElement("td");
  tdTick.className = "tickcell";
  const tick = document.createElement("span");
  tick.className = "tick";
  tick.textContent = "";
  tick.title = "勾选（多选）";
  tick.onclick = (ev) => {
    ev.stopPropagation();
    toggleChecked(b, i);
  };
  tdTick.appendChild(tick);
  tr.appendChild(tdTick);

  for (const c of cols) {
    const td = document.createElement("td");
    if (c.key === "cover") {
      td.className = "covercell";
      const thumb = document.createElement("div");
      thumb.className = "cover";
      thumb.dataset.fmt = String((b.fmt || "epub").toLowerCase());
      if (b.cover) {
        const img = document.createElement("img");
        img.loading = "lazy";
        img.dataset.thumb = `${BASE}/thumb/${b.key}?v=${coverV}`; img.dataset.fit = `${BASE}/fit/${b.key}?v=${coverV}`;
        // 0.2.6：列表缩略图进视口才请求
        armLazyCover(img, getCvOpt().fit === "contain" ? img.dataset.fit : img.dataset.thumb);
        img.onerror = () => {
          img.remove();
          thumb.appendChild(coverPlaceholder(b));
        };
        thumb.appendChild(img);
      } else {
        thumb.appendChild(coverPlaceholder(b));
      }
      // 0.2.7：列表小缩略图同样挂右上角小格式徽章
      thumb.appendChild(makeFormatBadge(b));
      td.appendChild(thumb);
    } else {
      if (c.key === "title") td.className = "t";
      else if (["fmt", "size", "state", "percent", "added", "publisher", "publish_date", "page_count", "language", "tags", "category"].includes(c.key)) td.className = "muted";
      td.textContent = colText(c.key, b);
      if (c.key === "title") {
        const v = volText(b);
        if (v) td.textContent = `${v} · ${td.textContent}`;
      }
      td.title = td.textContent;
    }
    tr.appendChild(td);
  }

  tr.onclick = (ev) => handleItemClick(b, i, tr, ev);
  tr.ondblclick = () => {
    if (!selMode) openBook(b);
  };
  if (selection.has(b.key)) tr.classList.add("sel");
  if (b.key === currentKey) tr.classList.add("selected");
  return tr;
}

// 可视区窗口渲染：上下用占位行撑出总高度，中间只挂当前窗口的行
function updateVirtualList(force = false) {
  const v = virtualState;
  if (!v || v.kind !== "list") return;
  const grid = v.grid;
  if (!grid.isConnected || grid.offsetParent === null) return;
  const main = document.querySelector("main");
  if (!main) return;
  if (!v.headH) v.headH = v.thead.getBoundingClientRect().height || 38;
  const n = v.list.length;
  const tableTop = v.table.getBoundingClientRect().top - main.getBoundingClientRect().top + main.scrollTop;
  const rowsTop = tableTop + v.headH;
  let start = Math.floor((main.scrollTop - rowsTop) / v.rowH) - 4;
  let end = Math.ceil((main.scrollTop + main.clientHeight - rowsTop) / v.rowH) + 4;
  start = Math.max(0, Math.min(n, start));
  end = Math.max(start, Math.min(n, end));
  if (!force && start === v.start && end === v.end) return;
  const next = new Map();
  const frag = document.createDocumentFragment();
  for (let i = start; i < end; i++) {
    const tr = v.nodes.get(i) || listRow(v.list[i], i, v.cols, v.rowH);
    next.set(i, tr);
    frag.appendChild(tr);
  }
  v.topRow.firstChild.style.height = `${start * v.rowH}px`;
  v.bottomRow.firstChild.style.height = `${(n - end) * v.rowH}px`;
  v.tbody.replaceChildren(v.topRow, frag, v.bottomRow);
  v.nodes = next;
  v.start = start;
  v.end = end;
  grid.dataset.rendered = String(end - start);
}

function renderList(list) {
  resetVirtualView();
  const grid = $("grid");
  grid.innerHTML = "";
  grid.onwheel = null;
  grid.className = "book-container view-list";
  if (!list.length) {
    const filtering = !!($("q").value.trim()) || hasAnyFilter();
    renderEmpty(activeFilter ? activeFilter.value : filtering ? "search" : "none");
    return;
  }
  const box = document.createElement("div");
  box.className = "list";
  grid.appendChild(box);

  const table = document.createElement("table");
  const cols = visibleCols();
  // 0.2.7：按列表容器实际宽度分配列宽，避免表格比容器宽被裁切（原来量的是 grid 宽度）
  const widths = layoutListCols(cols, box.clientWidth || grid.clientWidth || 960);
  syncListTableWidth(table, cols, widths);

  // 列宽由 colgroup 定；弹性列每次渲染按容器宽度重新分配
  const cg = document.createElement("colgroup");
  const cTick = document.createElement("col");
  cTick.style.width = "30px";
  cg.appendChild(cTick);
  for (const c of cols) {
    const col = document.createElement("col");
    col.dataset.col = c.key;
    col.style.width = `${widths.get(c.key)}px`;
    cg.appendChild(col);
  }
  table.appendChild(cg);

  const thead = document.createElement("thead");
  const hr = document.createElement("tr");
  hr.appendChild(document.createElement("th")).className = "tickcell";
  cols.forEach((c, idx) => {
    const th = document.createElement("th");
    const hn = document.createElement("span");
    hn.className = "hn";
    hn.textContent = COL_DEF.get(c.key).label;
    th.appendChild(hn);
    // 固定列可拖拽；最后一列不挂竖线，避免表格右侧出现多余小竖线
    if (LIST_FIXED[c.key] != null && idx < cols.length - 1) bindColGrip(th, c);
    hr.appendChild(th);
  });
  thead.appendChild(hr);
  table.appendChild(thead);

  const tbody = document.createElement("tbody");
  table.appendChild(tbody);
  box.append(table);

  if (list.length >= VIRTUAL_MIN) {
    const topRow = document.createElement("tr");
    topRow.className = "vsp";
    const topTd = document.createElement("td");
    topTd.colSpan = cols.length + 1;
    topRow.appendChild(topTd);
    const bottomRow = document.createElement("tr");
    bottomRow.className = "vsp";
    const bottomTd = document.createElement("td");
    bottomTd.colSpan = cols.length + 1;
    bottomRow.appendChild(bottomTd);
    tbody.append(topRow, bottomRow);
    virtualState = {
      kind: "list", list, grid, table, thead, tbody, topRow, bottomRow,
      rowH: listRowHeight(), headH: 0, nodes: new Map(), start: -1, end: -1, cols,
    };
    updateVirtualList(true);
    return;
  }

  for (let i = 0; i < list.length; i++) tbody.appendChild(listRow(list[i], i, cols, 0));
}

// ---------- 批量操作 ----------
let selMode = false;
let selection = new Set();   // 已勾选的 quick_hash
let lastIdx = -1;            // Shift 连选的锚点
let currentList = [];        // 当前渲染出来的书（全选要用）
let undoAvail = false;

function applySelMode() {
  // 批量栏只在真的有勾选时出现；单击高亮不触发批量态。
  const showBar = selection.size > 0;
  $("grid").classList.toggle("selmode", selMode || showBar);
  const bb = $("batchbar");
  if (bb) bb.classList.toggle("on", showBar);
  updateBar();
}

function updateBar() {
  $("bCount").textContent = `已选 ${selection.size} 本`;
  $("bUndo").disabled = !undoAvail;
  // A5：底栏三段计数里的「已选」随选择实时更新，没选就留空
  const sSel = $("sSel");
  if (sSel) sSel.textContent = selection.size ? `已选 ${selection.size} 本` : "";
}

function setSelMode(on) {
  selMode = on;
  if (!on) clearSelection();
  applySelMode();
}

function clearSelection() {
  selection.clear();
  lastIdx = -1;
  selMode = false;
  for (const el of document.querySelectorAll(".card.sel, tbody tr.sel, .flc.sel")) el.classList.remove("sel");
  applySelMode();
}

// 勾选框：只有点它（或 Ctrl/Shift 点选、框选）才进入多选
function toggleChecked(b, i) {
  if (selection.has(b.key)) selection.delete(b.key);
  else { selection.add(b.key); lastIdx = i; }
  selMode = selection.size > 0;
  refreshSelClasses();
  applySelMode();
}

// 单击 = 高亮 + 右侧详情，绝不自动勾选
function handleItemClick(b, i, el, ev) {
  // 0.1.77：刚从行起拖完，mouseup 可能落回同一行触发 click，别让单击覆盖框选结果
  if (marquee.suppressClickUntil && Date.now() < marquee.suppressClickUntil) return;
  if (ev.ctrlKey || ev.metaKey || ev.shiftKey) {
    ev.preventDefault();
    selMode = true;
    clickSelect(b, i, el, ev);
    return;
  }
  setCurrent(b.key);
  showDetail(b);
}

function clickSelect(b, i, el, ev) {
  if (ev.shiftKey && lastIdx >= 0) {
    // Shift 连选：把锚点到当前项之间整段纳入（不反转已选项）
    const [a, z] = lastIdx < i ? [lastIdx, i] : [i, lastIdx];
    for (let k = a; k <= z; k++) {
      const item = currentList[k];
      if (!item) continue;
      selection.add(item.key);
    }
  } else {
    if (selection.has(b.key)) selection.delete(b.key);
    else selection.add(b.key);
    lastIdx = i;
  }
  refreshSelClasses();
  applySelMode();
}

function refreshSelClasses() {
  for (const el of document.querySelectorAll(".card, tbody tr, .flc")) {
    el.classList.toggle("sel", selection.has(el.dataset.key));
  }
}

// 点页面空白处立即清空多选，批量栏随之消失（框选刚结束的那一下不算）
document.addEventListener("click", (ev) => {
  if (!selection.size) return;
  if (marquee.suppressClickUntil && Date.now() < marquee.suppressClickUntil) return;
  const t = ev.target;
  if (!t.closest) return;
  // 只有真正点空白才清空；点顶栏/左栏/详情/按钮/表格行都不清空
  if (t.closest(".topbar, .nav, #right-panel, #batchbar, .modal, button, a, input, select, textarea, #grid .card, #grid tbody tr, #grid .flc")) return;
  if (!(t.closest("#grid") || t.closest("main"))) return;
  clearSelection();
});

// ---------- R7 B2-03 网格 / 列表空白处拖框多选 ----------
const marquee = {
  on: false, sx: 0, sy: 0, ax: 0, ay: 0, moved: false, el: null, base: null,
  additive: false, suppressClickUntil: 0, scrollRaf: 0, row: null,
};

function marqStart(ev) {
  if (ev.button !== 0) return;
  const t = ev.target;
  // 0.1.77：允许从列表行起拖（「选中一个后按住下拉自动连选」）。
  // 只在真正交互控件上排除；从行空白/文字按下并拖过 5px 进入框选，单击仍走 clickSelect。
  // 网格卡片仍不走框选（已有从空白处起拖），避免和单击看图冲突。
  if (t.closest(".card, .flc, .flowwrap, thead, .lbar, .emptybox, .errbox, button, a, input, .tick, .tickcell")) return;
  marquee.on = true;
  marquee.sx = ev.clientX;
  marquee.sy = ev.clientY;
  marquee.ax = ev.clientX;
  marquee.ay = ev.clientY;
  marquee.moved = false;
  marquee.el = null;
  marquee.base = new Set(selection);
  marquee.additive = ev.ctrlKey || ev.metaKey || ev.shiftKey;
  const tr = t.closest("tbody tr[data-key]");
  marquee.row = tr ? { idx: Number(tr.dataset.idx) || 0, key: tr.dataset.key } : null;
}

/// 按当前指针位置重算框选命中（拖选与自动滚动共用）
function marqUpdate() {
  if (!marquee.moved || !marquee.el) return;
  const l = Math.min(marquee.sx, marquee.ax);
  const tp = Math.min(marquee.sy, marquee.ay);
  const w = Math.abs(marquee.ax - marquee.sx);
  const h = Math.abs(marquee.ay - marquee.sy);
  marquee.el.style.left = `${l}px`;
  marquee.el.style.top = `${tp}px`;
  marquee.el.style.width = `${w}px`;
  marquee.el.style.height = `${h}px`;
  const box = { l, t: tp, r: l + w, b: tp + h };
  // 每次移动按「起点集合 ∪ 框内」重算，拖出去的条件会自己退掉
  const next = marquee.additive ? new Set(marquee.base) : new Set();
  for (const node of document.querySelectorAll("#grid .card, #grid tbody tr, #grid .flc")) {
    const key = node.dataset.key;
    // 虚拟滚动的占位行没有 key，不参与框选
    if (!key) continue;
    const q = node.getBoundingClientRect();
    const hit = !(q.right < box.l || q.left > box.r || q.bottom < box.t || q.top > box.b);
    if (hit) {
      next.add(key);
      node.classList.add("sel");
    } else if (!next.has(key)) {
      node.classList.remove("sel");
    }
  }
  selection = next;
  applySelMode();
}

/// 列表行拖选：按 anchor 到当前命中行计算完整区间（虚拟列表滚出屏幕也不丢）
function marqRowUpdate() {
  if (!marquee.row || !marquee.moved) return;
  const rows = [...document.querySelectorAll("#grid tbody tr[data-key]")];
  if (!rows.length) return;
  let best = rows[0];
  let bestD = Infinity;
  for (const r of rows) {
    const q = r.getBoundingClientRect();
    const d = Math.abs(q.top + q.height / 2 - marquee.ay);
    if (d < bestD) { bestD = d; best = r; }
  }
  const cur = Number(best.dataset.idx);
  const a = marquee.row.idx;
  const lo = Math.min(a, cur);
  const hi = Math.max(a, cur);
  const next = marquee.additive ? new Set(marquee.base) : new Set();
  for (let k = lo; k <= hi; k++) {
    const item = currentList[k];
    if (item) next.add(item.key);
  }
  selection = next;
  refreshSelClasses();
  applySelMode();
}

/// 指针贴住容器上/下 20px 时持续滚动，支持跨屏连续选中
function marqScrollTick() {
  marquee.scrollRaf = 0;
  if (!marquee.on || !marquee.moved) return;
  const main = document.querySelector("main");
  if (!main) return;
  const r = main.getBoundingClientRect();
  let dy = 0;
  if (marquee.ay < r.top + 20) dy = -Math.ceil((r.top + 20 - marquee.ay) / 2) - 6;
  else if (marquee.ay > r.bottom - 20) dy = Math.ceil((marquee.ay - (r.bottom - 20)) / 2) + 6;
  if (dy) {
    const before = main.scrollTop;
    main.scrollTop = Math.max(0, before + dy);
    if (main.scrollTop !== before) {
      if (marquee.row) marqRowUpdate();
      else marqUpdate();
    }
    marquee.scrollRaf = requestAnimationFrame(marqScrollTick);
  }
}

function marqMove(ev) {
  if (!marquee.on) return;
  marquee.ax = ev.clientX;
  marquee.ay = ev.clientY;
  const dx = ev.clientX - marquee.sx;
  const dy = ev.clientY - marquee.sy;
  if (!marquee.moved) {
    if (Math.abs(dx) < 5 && Math.abs(dy) < 5) return;
    marquee.moved = true;
    if (!selMode) setSelMode(true);
    if (!marquee.additive) selection.clear();
    lastIdx = -1;
    const el = document.createElement("div");
    el.className = "marq";
    document.body.appendChild(el);
    marquee.el = el;
    $("grid").classList.add("dragging");
    const sel = window.getSelection && window.getSelection();
    if (sel) sel.removeAllRanges();
    if (!marquee.scrollRaf) marquee.scrollRaf = requestAnimationFrame(marqScrollTick);
  }
  if (marquee.row) marqRowUpdate();
  else marqUpdate();
  if (!marquee.scrollRaf) marquee.scrollRaf = requestAnimationFrame(marqScrollTick);
}

function marqEnd() {
  if (!marquee.on) return;
  const moved = marquee.moved;
  if (marquee.el) marquee.el.remove();
  if (marquee.scrollRaf) cancelAnimationFrame(marquee.scrollRaf);
  marquee.scrollRaf = 0;
  $("grid").classList.remove("dragging");
  marquee.on = false;
  marquee.moved = false;
  marquee.el = null;
  marquee.row = null;
  if (moved) {
    // 从行起拖后紧随的 click 会落在同一行上，短时抑制，避免覆盖框选
    marquee.suppressClickUntil = Date.now() + 250;
    refreshSelClasses();
    applySelMode();
    toast(selection.size ? `框选 ${selection.size} 本` : "框选没框到书");
  }
}

// R7 B2：会话日志（内存，最多 200 条），所有 toast 和关键动作都记一条
const LOG = [];
const LOG_MAX = 200;
function logLine(text, level) {
  if (!text) return;
  LOG.unshift({ t: Date.now(), text: String(text), level: level || "info" });
  if (LOG.length > LOG_MAX) LOG.pop();
  renderLog();
}

let toastTimer = 0;
function toast(msg) {
  const el = $("toast");
  el.textContent = msg;
  el.classList.add("on");
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => el.classList.remove("on"), 2600);
  // R7 B2：所有操作提示同时进状态条的会话日志
  logLine(msg, /失败|错误|失败：/.test(msg) ? "err" : "info");
}

// 0.2.10 启动兜底：首屏 8 秒还没出来时给出提示和重试入口，不再一直白屏。
// stage 是代码里写死的步骤名（bootStage），不是用户输入。
function showBootStall(stage) {
  if ($("bootStall")) return;
  const el = document.createElement("div");
  el.className = "boot-stall";
  el.id = "bootStall";
  el.innerHTML = '<b>启动时间比平时长</b><small>卡在步骤：' + stage + '</small><button type="button">重试</button>';
  el.querySelector("button").onclick = () => location.reload();
  document.body.appendChild(el);
  logLine("首屏加载超时（" + stage + "）", "err");
}

async function runBatch(kind, args, confirmText) {
  if (!selection.size) {
    toast("先选几本再操作");
    return;
  }
  const keys = [...selection];
  if (confirmText && !window.confirm(confirmText)) return;
  try {
    const out = await invoke(kind, Object.assign({ keys }, args || {}));
    toast((out && out.message) || "已处理");
    undoAvail = true;
  } catch (e) {
    toast("失败：" + e);
    return;
  }
  clearSelection();
  await reloadCurrent();
  applySelMode();
}

// 0.1.76：右上角批量按钮已移除；Esc 退出批量态。
window.addEventListener("keydown", (ev) => {
  if (ev.key === "Escape" && !READER_MODE && selMode) setSelMode(false);
});
$("bClear").onclick = () => setSelMode(false);
$("bUnread").onclick = () => runBatch("batch_state", { state: "unread" });
$("bReading").onclick = () => runBatch("batch_state", { state: "reading" });
$("bFinished").onclick = () => runBatch("batch_state", { state: "finished" });
$("bFav").onclick = () => runBatch("batch_favorite", { value: true });
$("bArchive").onclick = () => {
  const unarchive = activeFilter && activeFilter.kind === "view" && activeFilter.value === "archived";
  runBatch("batch_archive", { value: !unarchive });
};

$("bTag").onclick = () => {
  const input = $("bTagInput");
  const ok = $("bTagOk");
  const show = input.style.display === "none";
  input.style.display = show ? "" : "none";
  ok.style.display = show ? "" : "none";
  if (show) input.focus();
};
$("bTagOk").onclick = async () => {
  const tags = $("bTagInput").value.trim();
  if (!tags) return toast("标签不能为空");
  await runBatch("batch_tags", { tags });
  $("bTagInput").value = "";
  $("bTagInput").style.display = "none";
  $("bTagOk").style.display = "none";
};

$("bTrash").onclick = () =>
  runBatch("batch_trash", {}, `把选中的 ${selection.size} 本书移进回收站？文件会搬到本机应用数据目录，可撤销。`);

$("bUndo").onclick = async () => {
  try {
    const out = await invoke("batch_undo");
    toast((out && out.message) || "已撤销");
    undoAvail = false;
  } catch (e) {
    toast("撤销失败：" + e);
    return;
  }
  clearSelection();
  await reloadCurrent();
  applySelMode();
};

// ---------- 回收站（R6-03） ----------
let trashRows = [];
let trashSel = new Set();

function renderTrash() {
  const list = $("trList");
  list.innerHTML = "";
  if (!trashRows.length) {
    const empty = document.createElement("div");
    empty.className = "empty";
    empty.textContent = "回收站是空的";
    list.append(empty);
    return;
  }
  const total = trashRows.reduce((s, r) => s + (r.exists ? r.size : 0), 0);
  const bar = document.createElement("div");
  bar.className = "trbar";
  const all = document.createElement("input");
  all.type = "checkbox";
  all.checked = trashSel.size === trashRows.length;
  all.onchange = () => {
    if (all.checked) trashRows.forEach((r) => trashSel.add(r.key));
    else trashSel.clear();
    renderTrash();
  };
  const lab = document.createElement("span");
  lab.textContent = `${trashRows.length} 项`;
  const sz = document.createElement("span");
  sz.style.marginLeft = "auto";
  sz.textContent = `占用 ${sizeText(total)}`;
  bar.append(all, lab, sz);
  list.append(bar);

  for (const r of trashRows) {
    const row = document.createElement("div");
    row.className = "trrow" + (trashSel.has(r.key) ? " sel" : "") + (r.exists ? "" : " lost");
    row.dataset.key = r.key;
    const cb = document.createElement("input");
    cb.type = "checkbox";
    cb.checked = trashSel.has(r.key);
    cb.onclick = (ev) => ev.stopPropagation();
    cb.onchange = () => {
      if (cb.checked) trashSel.add(r.key);
      else trashSel.delete(r.key);
      renderTrash();
    };
    const tt = document.createElement("div");
    tt.className = "tt";
    const b = document.createElement("b");
    b.textContent = r.title || "(无标题)";
    const sub = document.createElement("span");
    sub.textContent = authorLabel(r);
    tt.append(b, sub);
    const op = document.createElement("div");
    op.className = "op";
    op.textContent = r.original_path || "—";
    op.title = r.original_path || "";
    const dt = document.createElement("div");
    dt.className = "dt";
    dt.textContent = (r.deleted_at || "").replace("T", " ").slice(0, 16) || "—";
    const sz2 = document.createElement("div");
    sz2.className = "sz";
    sz2.textContent = r.exists ? sizeText(r.size) : "文件缺失";
    row.onclick = () => {
      if (trashSel.has(r.key)) trashSel.delete(r.key);
      else trashSel.add(r.key);
      renderTrash();
    };
    row.append(cb, tt, op, dt, sz2);
    list.append(row);
  }
}

async function loadTrash() {
  const list = $("trList");
  list.innerHTML = '<div class="empty">正在读取回收站…</div>';
  try {
    trashRows = await invoke("trash_list");
  } catch (e) {
    trashRows = [];
    list.innerHTML = "";
    const err = document.createElement("div");
    err.className = "empty";
    err.textContent = "读取失败：" + e;
    list.append(err);
    return;
  }
  for (const k of [...trashSel]) {
    if (!trashRows.some((r) => r.key === k)) trashSel.delete(k);
  }
  renderTrash();
}

async function openTrash() {
  $("trModal").classList.add("on");
  await loadTrash();
}

async function trashAct(kind, confirmText, doneText) {
  if (!trashSel.size) {
    toast("先勾选要处理的条目");
    return;
  }
  if (confirmText && !window.confirm(confirmText)) return;
  const keys = [...trashSel];
  let out;
  try {
    out = await invoke(kind, { keys });
  } catch (e) {
    toast("失败：" + e);
    return;
  }
  toast(`${doneText} ${out.restored || out.purged || 0} 项${out.failed ? "，失败 " + out.failed + " 项" : ""}`);
  if (out.messages && out.messages.length) console.warn(out.messages.join("\n"));
  trashSel.clear();
  await loadTrash();
  await loadLibrary();
}

$("trClose").onclick = () => $("trModal").classList.remove("on");
$("trDone").onclick = () => $("trModal").classList.remove("on");
$("trSelectAll").onclick = () => {
  if (trashSel.size === trashRows.length) trashSel.clear();
  else trashRows.forEach((r) => trashSel.add(r.key));
  renderTrash();
};
$("trRestore").onclick = () =>
  trashAct("trash_restore", `把选中的 ${trashSel.size} 项恢复到原位置？原位置有同名文件时会自动改名。`, "已恢复");
$("trPurge").onclick = () =>
  trashAct("trash_purge", `彻底删除选中的 ${trashSel.size} 项？文件和书籍记录都会消失，不能撤销。`, "已彻底删除");
$("trEmpty").onclick = async () => {
  if (!window.confirm(`清空回收站？${trashRows.length} 项将被彻底删除，不能撤销。`)) return;
  try {
    const out = await invoke("trash_empty");
    toast(`已清空 ${out.purged} 项${out.failed ? "，失败 " + out.failed + " 项" : ""}`);
  } catch (e) {
    toast("清空失败：" + e);
    return;
  }
  trashSel.clear();
  await loadTrash();
  await loadLibrary();
};

// ---------- 备份与恢复（R6-04） ----------
function collectSettings() {
  return JSON.stringify(allPrefs());
}

function applySettings(text) {
  let obj;
  try {
    obj = JSON.parse(text);
  } catch (e) {
    return false;
  }
  if (!obj || typeof obj !== "object") return false;
  for (const [k, v] of Object.entries(obj)) {
    if (k.startsWith("bookshelf.") && typeof v === "string") localStorage.setItem(k, v);
  }
  return true;
}

function bkTime(ts) {
  if (!ts) return "还没有备份";
  return new Date(ts * 1000).toLocaleString("zh-CN", { hour12: false });
}

async function loadBackups() {
  const list = $("bkList");
  list.innerHTML = '<div class="empty">正在读取备份…</div>';
  let rows = [];
  try {
    rows = await invoke("backup_list");
  } catch (e) {
    list.innerHTML = "";
    const err = document.createElement("div");
    err.className = "empty";
    err.textContent = "读取备份失败：" + e;
    list.append(err);
    return;
  }
  list.innerHTML = "";
  if (!rows.length) {
    const empty = document.createElement("div");
    empty.className = "empty";
    empty.textContent = "还没有备份，点「立即备份」创建第一份";
    list.append(empty);
    return;
  }
  for (const r of rows) {
    const row = document.createElement("div");
    row.className = "bkrow";
    const bn = document.createElement("div");
    bn.className = "bn";
    const b = document.createElement("b");
    b.textContent = r.note || r.file;
    const sub = document.createElement("span");
    sub.textContent = r.file + (r.has_config ? " · 含界面设置" : "");
    bn.append(b, sub);
    const bs = document.createElement("div");
    bs.className = "bs";
    bs.textContent = (r.created_at || "").slice(5, 16) || "—";
    const bb = document.createElement("div");
    bb.className = "bb";
    bb.textContent = `${r.books} 本 · ${sizeText(r.size)}`;
    const ba = document.createElement("div");
    ba.className = "ba";
    const rb = document.createElement("button");
    rb.textContent = "恢复";
    rb.onclick = async () => {
      if (!window.confirm(`从「${r.file}」恢复？当前书库会被替换；恢复前会自动给当前库留一份备份。`)) return;
      rb.disabled = true;
      rb.textContent = "恢复中…";
      try {
        const rep = await invoke("backup_restore", { file: r.file });
        let note = `已恢复 ${rep.books} 本`;
        if (rep.config_json) {
          note += applySettings(rep.config_json) ? "，界面设置已还原" : "，界面设置格式不对已跳过";
        }
        toast(note);
      } catch (e) {
        toast("恢复失败：" + e);
        return;
      } finally {
        rb.disabled = false;
        rb.textContent = "恢复";
      }
      await loadLibrary();
      await loadBackups();
    };
    const db = document.createElement("button");
    db.textContent = "删除";
    db.className = "danger";
    db.onclick = async () => {
      if (!window.confirm(`删除备份「${r.file}」？`)) return;
      db.disabled = true;
      try {
        await invoke("backup_delete", { file: r.file });
        toast("已删除备份");
      } catch (e) {
        toast("删除失败：" + e);
        return;
      } finally {
        db.disabled = false;
      }
      await loadBackups();
    };
    ba.append(rb, db);
    row.append(bn, bs, bb, ba);
    list.append(row);
  }
}

function bkStatText(cfg) {
  const dir = cfg.dir || "%APPDATA%\\BookShelf\\backups";
  return `上次备份：${bkTime(cfg.last_backup_at)}　·　备份目录：${dir}`;
}

async function openBackup() {
  $("bkModal").classList.add("on");
  try {
    const cfg = await invoke("backup_config_get");
    $("bkEnabled").checked = !!cfg.enabled;
    const iv = [1, 3, 7, 30].includes(cfg.interval_days) ? cfg.interval_days : 7;
    $("bkInterval").value = String(iv);
    $("bkKeep").value = String(cfg.keep_last || 10);
    $("bkPath").value = cfg.path || "";
    $("bkStat").textContent = bkStatText(cfg);
  } catch (e) {
    $("bkStat").textContent = "读取备份设置失败：" + e;
  }
  await loadBackups();
}

$("bkClose").onclick = () => $("bkModal").classList.remove("on");
$("bkDone").onclick = () => $("bkModal").classList.remove("on");
$("bkBrowse") && ($("bkBrowse").onclick = async () => {
  try {
    const dirs = await invoke("pick_folders");
    if (dirs && dirs.length) $("bkPath").value = dirs[0];
  } catch (e) {
    toast("选择目录失败：" + e);
  }
});
$("bkOpenDir") && ($("bkOpenDir").onclick = async () => {
  try {
    const dir = await invoke("backup_open_dir");
    toast("已打开备份目录：" + dir);
  } catch (e) {
    toast("打开备份目录失败：" + e);
  }
});
$("bkSaveCfg").onclick = async () => {
  try {
    const cfg = await invoke("backup_config_set", {
      enabled: $("bkEnabled").checked,
      intervalDays: parseInt($("bkInterval").value, 10) || 7,
      keepLast: parseInt($("bkKeep").value, 10) || 10,
      path: $("bkPath").value.trim(),
    });
    $("bkPath").value = cfg.path || "";
    $("bkStat").textContent = bkStatText(cfg);
    toast("备份设置已保存");
  } catch (e) {
    toast("保存失败：" + e);
  }
};
$("bkNow").onclick = async () => {
  const btn = $("bkNow");
  btn.disabled = true;
  btn.textContent = "备份中…";
  try {
    const note = $("bkNote").value.trim() || "手动备份";
    // 0.1.73：先把防抖队列冲掉，保证 settings.json 含最后一次设置改动
    await flushSettings();
    await invoke("backup_create", { note, settingsJson: collectSettings() });
    $("bkNote").value = "";
    toast("备份完成");
    const cfg = await invoke("backup_config_get");
    $("bkStat").textContent = bkStatText(cfg);
    await loadBackups();
  } catch (e) {
    toast("备份失败：" + e);
  } finally {
    btn.disabled = false;
    btn.textContent = "立即备份";
  }
};

// ---------- 0.1.81 S3：选择性导出 / 导入 ----------
let selKind = "export";
function selOptions() {
  return {
    files: $("selFiles").checked,
    progress: $("selProgress").checked,
    notes: $("selNotes").checked,
  };
}
function openSelective(kind) {
  selKind = kind === "import" ? "import" : "export";
  const importing = selKind === "import";
  $("selTitle").textContent = importing ? "选择性导入" : "选择性导出";
  $("selGo").textContent = importing ? "选择备份并导入…" : "开始导出…";
  $("selGo").disabled = false;
  $("selFiles").checked = false;
  $("selProgress").checked = true;
  $("selNotes").checked = true;
  $("selHint").textContent = importing
    ? "导入只应用勾选的部分；未匹配的书会列出来，不会按标题硬挂。"
    : "冲突处理：相同内容跳过；阅读位置冲突保留本机并记录导入位置；文件冲突另存副本，不覆盖。";
  $("selModal").classList.add("on");
}
function closeSelective() {
  $("selModal").classList.remove("on");
}
$("selClose") && ($("selClose").onclick = closeSelective);
$("selCancel") && ($("selCancel").onclick = closeSelective);
$("selModal") && ($("selModal").onclick = (ev) => {
  if (ev.target === $("selModal")) closeSelective();
});
$("setSelExport") && ($("setSelExport").onclick = () => uiThen(() => openSelective("export")));
$("setSelImport") && ($("setSelImport").onclick = () => uiThen(() => openSelective("import")));
$("selGo") && ($("selGo").onclick = async () => {
  const btn = $("selGo");
  const opts = selOptions();
  if (!opts.files && !opts.progress && !opts.notes) {
    toast("至少选择一类数据");
    return;
  }
  if (selKind === "export") {
    btn.disabled = true;
    try {
      const s = await invoke("export_selective_package", opts);
      if (!s) return;
      closeSelective();
      toast(`已导出 ${s.books} 本书的记录：进度 ${s.progress} · 笔记 ${s.notes} · 文件 ${s.files}`);
    } catch (e) {
      toast("导出失败：" + e);
    } finally {
      btn.disabled = false;
    }
    return;
  }
  let path;
  try {
    path = await invoke("pick_backup_file");
  } catch (e) {
    toast("选择文件失败：" + e);
    return;
  }
  if (!path) return;
  btn.disabled = true;
  $("selHint").textContent = "正在导入…";
  bgTaskText = "正在导入…";
  updateStatus();
  try {
    const r = await invoke("import_selective_package", { path, ...opts });
    const lines = [
      `进度：新增 ${r.imported_progress} · 跳过 ${r.skipped_progress}`,
      `笔记：新增 ${r.imported_notes} · 跳过 ${r.skipped_notes}`,
      `文件：写入 ${r.imported_files} · 跳过 ${r.skipped_files}`,
    ];
    if (r.conflicts.length)
      lines.push(`冲突双留 ${r.conflicts.length} 项：${r.conflicts.slice(0, 3).map((c) => c.message).join("；")}`);
    if (r.unmatched.length)
      lines.push(`未匹配 ${r.unmatched.length} 本，未强行挂接：${r.unmatched.slice(0, 3).join("；")}`);
    if (r.errors.length)
      lines.push(`错误 ${r.errors.length} 项：${r.errors.slice(0, 2).join("；")}`);
    $("selHint").textContent = lines.join("\n");
    toast("导入完成");
    await refresh();
  } catch (e) {
    $("selHint").textContent = "导入失败：" + e;
  } finally {
    btn.disabled = false;
    bgTaskText = "";
    updateStatus();
  }
});

function fmtSize(n) {
  n = Number(n) || 0;
  if (n < 1024) return n + " B";
  if (n < 1024 * 1024) return (n / 1024).toFixed(1) + " KB";
  if (n < 1024 * 1024 * 1024) return (n / 1024 / 1024).toFixed(1) + " MB";
  return (n / 1024 / 1024 / 1024).toFixed(2) + " GB";
}
function mtSet(id, text, cls) {
  const el = $(id);
  el.className = "mtout" + (cls ? " " + cls : "");
  el.textContent = text;
}
async function loadCacheStats() {
  try {
    const s = await invoke("maintenance_cache_stats");
    const orphanPct = s.covers.files ? Math.round((s.covers_orphan.files / s.covers.files) * 100) : 0;
    const parsedOrphanPct = s.parsed.files ? Math.round((s.parsed_orphan.files / s.parsed.files) * 100) : 0;
    mtSet("mtCacheOut",
      `封面缓存：${s.covers.files} 个 / ${fmtSize(s.covers.bytes)}\n` +
      `其中未被书库引用：${s.covers_orphan.files} 个 / ${fmtSize(s.covers_orphan.bytes)}（${orphanPct}%）\n` +
      `转换缓存：${s.converted.files} 个 / ${fmtSize(s.converted.bytes)}\n` +
      `解析缓存（FB2/DOCX 内嵌图）：${s.parsed.files} 个 / ${fmtSize(s.parsed.bytes)}\n` +
      `其中书已不在库：${s.parsed_orphan.files} 个 / ${fmtSize(s.parsed_orphan.bytes)}（${parsedOrphanPct}%）\n` +
      `备份临时文件：${s.backup_temp.files} 个 / ${fmtSize(s.backup_temp.bytes)}\n` +
      `磁盘缩略图缓存：${(s.thumbs && s.thumbs.files) || 0} 个 / ${fmtSize((s.thumbs && s.thumbs.bytes) || 0)}（可再生成）\n` +
      `书库引用：${s.referenced} 条 cover_path　quick_hash：${s.hashes} 个`
    );
  } catch (e) {
    mtSet("mtCacheOut", "读取缓存失败：" + e, "bad");
  }
}
function readLastCheck() {
  try { return JSON.parse(localStorage.getItem("bookshelf.last_check") || "null"); } catch (e) { return null; }
}
function rememberCheck(r) {
  try {
    localStorage.setItem("bookshelf.last_check", JSON.stringify({
      at: Date.now(),
      ok: !!(r.ok && r.integrity === "ok" && r.foreign_key_errors === 0),
      integrity: r.integrity,
      foreign_key_errors: r.foreign_key_errors,
      indexes: r.indexes,
      schema_version: r.schema_version,
      books: r.books,
      missing_files: r.missing_files,
      elapsed_ms: r.elapsed_ms,
    }));
  } catch (e) {}
}
function fmtLastCheck() {
  const c = readLastCheck();
  if (!c) return "尚未体检";
  const d = new Date(c.at || Date.now());
  const p = (n) => String(n).padStart(2, "0");
  const t = `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
  return `${t} · ${c.ok ? "正常" : "异常"} · 索引 ${c.indexes} 个 · 缺失文件 ${c.missing_files} 本 · ${c.elapsed_ms} ms`;
}
async function loadPerfStats() {
  const box = $("perfStats");
  if (!box) return;
  try {
    const s = await invoke("maintenance_cache_stats");
    const thumbs = s.thumbs || { files: 0, bytes: 0 };
    const backups = s.backups || { files: 0, bytes: 0 };
    const trash = s.trash || { files: 0, bytes: 0 };
    const covers = s.covers || { files: 0, bytes: 0 };
    const converted = s.converted || { files: 0, bytes: 0 };
    const parsed = s.parsed || { files: 0, bytes: 0 };
    const backupTemp = s.backup_temp || { files: 0, bytes: 0 };
    const cacheTotal = thumbs.bytes + covers.bytes + converted.bytes + parsed.bytes + backupTemp.bytes;
    box.className = "mtout";
    box.textContent =
      `缩略图缓存：${thumbs.files} 个 / ${fmtSize(thumbs.bytes)}\n` +
      `备份目录：${backups.files} 个 / ${fmtSize(backups.bytes)}\n` +
      `回收站：${trash.files} 个 / ${fmtSize(trash.bytes)}\n` +
      `数据库：${fmtSize(s.db_bytes || 0)}\n` +
      `缓存总占用：${fmtSize(cacheTotal)}（封面 ${fmtSize(covers.bytes)} / 转换 ${fmtSize(converted.bytes)} / 解析 ${fmtSize(parsed.bytes)} / 备份临时 ${fmtSize(backupTemp.bytes)}）\n` +
      `最近体检：${fmtLastCheck()}`;
    const canUndo = await invoke("batch_undo_available").catch(() => undoAvail);
    if ($("perfUndoInfo")) $("perfUndoInfo").textContent = canUndo ? "当前有可撤销的批量操作" : "当前没有可撤销的批量操作";
  } catch (e) {
    box.className = "mtout bad";
    box.textContent = "读取缓存统计失败：" + e;
  }
}
async function perfRun(btn, busyText, fn, after) {
  if (!btn) return;
  const old = btn.textContent;
  btn.disabled = true;
  btn.textContent = busyText;
  try {
    await fn();
  } catch (e) {
    toast("操作失败：" + e);
    mtSet("perfMaintOut", "操作失败：" + e, "bad");
  } finally {
    btn.disabled = false;
    btn.textContent = old;
    await loadPerfStats();
    if (after) await after();
  }
}
$("perfRefresh") && ($("perfRefresh").onclick = () => loadPerfStats());
$("perfCleanThumbs") && ($("perfCleanThumbs").onclick = () => {
  if (!window.confirm("清理缩略图缓存？缩略图会在下次显示时按需重新生成，不会删除书籍文件。")) return;
  perfRun($("perfCleanThumbs"), "清理中…", async () => {
    const r = await invoke("maintenance_clean_thumbs");
    const extra = r.errors && r.errors.length ? `，${r.errors.length} 个文件未删除` : "";
    toast(`已清理缩略图 ${r.removed_thumbs || 0} 个，释放 ${fmtSize(r.freed_thumb_bytes || 0)}${extra}`);
  });
});
$("perfCleanTrash") && ($("perfCleanTrash").onclick = () => {
  if (!window.confirm("清空回收站？回收站内的文件与书籍记录将被彻底删除，不能恢复。")) return;
  perfRun($("perfCleanTrash"), "清理中…", async () => {
    const out = await invoke("trash_empty");
    toast(`已清空回收站 ${out.purged || 0} 项${out.failed ? "，失败 " + out.failed + " 项" : ""}`);
  }, async () => { await loadLibrary(); });
});
$("perfCleanBackups") && ($("perfCleanBackups").onclick = () => {
  if (!window.confirm("清理旧备份？仅保留最新 5 个备份，其余将被删除。")) return;
  perfRun($("perfCleanBackups"), "清理中…", async () => {
    const r = await invoke("backup_prune_old", { keep: 5 });
    const extra = r.errors && r.errors.length ? `，${r.errors.length} 个删除失败` : "";
    toast(`已删除旧备份 ${r.removed} 个，释放 ${fmtSize(r.freed_bytes)}，保留 ${r.kept} 个${extra}`);
  });
});
$("perfCheck") && ($("perfCheck").onclick = () => {
  perfRun($("perfCheck"), "体检中…", async () => {
    const r = await invoke("maintenance_check");
    rememberCheck(r);
    const ok = r.ok && r.integrity === "ok" && r.foreign_key_errors === 0;
    mtSet("perfMaintOut",
      `完整性：${r.integrity}　外键错误：${r.foreign_key_errors}　索引 ${r.indexes} 个　` +
      `书 ${r.books} 本（回收站 ${r.trashed}）　文件缺失：${r.missing_files} 本　耗时 ${r.elapsed_ms} ms`,
      ok && r.missing_files === 0 ? "ok" : ok ? "" : "bad");
    if (!ok) toast("数据库检查发现问题");
    else toast("体检完成");
  });
});
$("perfReindex") && ($("perfReindex").onclick = () => {
  perfRun($("perfReindex"), "重建中…", async () => {
    const r = await invoke("maintenance_reindex");
    mtSet("perfMaintOut",
      `索引重建完成（${r.indexes} 个索引）　quick_hash：${r.added_index ? "本次新建" : "已存在"}　` +
      `数据库 ${fmtSize(r.db_bytes_before)} → ${fmtSize(r.db_bytes_after)}　耗时 ${r.elapsed_ms} ms`,
      "ok");
    toast("索引已重建");
  });
});
async function openMaint() {
  $("mtModal").classList.add("on");
  mtSet("mtCheckOut", "检查数据库完整性、外键、索引与缺失文件。", "muted");
  mtSet("mtReindexOut", "补建 quick_hash / 更新时间索引，并 REINDEX + ANALYZE。", "muted");
  await loadCacheStats();
}
$("mtClose").onclick = () => $("mtModal").classList.remove("on");
$("mtDone").onclick = () => $("mtModal").classList.remove("on");
$("mtCheck").onclick = async () => {
  const btn = $("mtCheck");
  btn.disabled = true;
  mtSet("mtCheckOut", "检查中…", "muted");
  try {
    const r = await invoke("maintenance_check");
    rememberCheck(r);
    const ok = r.ok && r.integrity === "ok" && r.foreign_key_errors === 0;
    mtSet("mtCheckOut",
      `完整性：${r.integrity}　外键错误：${r.foreign_key_errors}\n` +
      `schema v${r.schema_version}　索引 ${r.indexes} 个\n` +
      `书 ${r.books} 本（在库 ${r.active} / 回收站 ${r.trashed}）\n` +
      `文件缺失：${r.missing_files} 本\n` +
      `数据库 ${fmtSize(r.db_bytes)}　WAL ${fmtSize(r.wal_bytes)}　耗时 ${r.elapsed_ms} ms`,
      ok && r.missing_files === 0 ? "ok" : ok ? "" : "bad"
    );
    if (!ok) toast("数据库检查发现问题");
  } catch (e) {
    mtSet("mtCheckOut", "检查失败：" + e, "bad");
  } finally {
    btn.disabled = false;
  }
};
$("mtReindex").onclick = async () => {
  const btn = $("mtReindex");
  btn.disabled = true;
  mtSet("mtReindexOut", "重建中…", "muted");
  try {
    const r = await invoke("maintenance_reindex");
    mtSet("mtReindexOut",
      `索引重建完成（${r.indexes} 个索引）\n` +
      `quick_hash 索引：${r.added_index ? "本次新建" : "已存在，已重建"}\n` +
      `数据库 ${fmtSize(r.db_bytes_before)} → ${fmtSize(r.db_bytes_after)}　耗时 ${r.elapsed_ms} ms`,
      "ok"
    );
    toast("索引已重建");
  } catch (e) {
    mtSet("mtReindexOut", "重建失败：" + e, "bad");
  } finally {
    btn.disabled = false;
  }
};
$("mtClean").onclick = async () => {
  const btn = $("mtClean");
  const includeConverted = $("mtConv").checked;
  btn.disabled = true;
  mtSet("mtCacheOut", "清理中…", "muted");
  try {
    const r = await invoke("maintenance_cache_clean", { includeConverted });
    const freed = r.freed_cover_bytes + r.freed_converted_bytes + r.freed_temp_bytes + (r.freed_parsed_bytes || 0);
    const errLine = r.errors && r.errors.length ? `\n有 ${r.errors.length} 个文件没删掉（可能被占用）` : "";
    const report =
      `已删除封面 ${r.removed_covers} 个（${fmtSize(r.freed_cover_bytes)}），保留 ${r.kept_covers} 个\n` +
      `转换缓存：${r.removed_converted} 个（${fmtSize(r.freed_converted_bytes)}）\n` +
      `解析缓存：${r.removed_parsed || 0} 本（${fmtSize(r.freed_parsed_bytes || 0)}）\n` +
      `备份临时文件：${r.removed_temp} 个（${fmtSize(r.freed_temp_bytes)}）\n` +
      `共释放 ${fmtSize(freed)}` + errLine;
    mtSet("mtCacheOut", `清理结果：\n${report}`, "ok");
    toast("缓存已清理");
    // 刷新统计时把清理报告一起留在上面，别让报告一闪就没
    await loadCacheStats();
    const stats = $("mtCacheOut").textContent;
    mtSet("mtCacheOut", `清理结果：\n${report}\n\n当前占用：\n${stats}`, "ok");
  } catch (e) {
    mtSet("mtCacheOut", "清理失败：" + e, "bad");
  } finally {
    btn.disabled = false;
  }
};

let bkAutoStarted = false;
function scheduleAutoBackup() {
  if (bkAutoStarted) return;
  bkAutoStarted = true;
  setTimeout(async () => {
    try {
      await flushSettings();
      const r = await invoke("backup_auto_check", { settingsJson: collectSettings() });
      if (r && r.created) toast("已按计划自动备份书库");
    } catch (e) {
      console.warn("自动备份没跑起来", e);
    }
  }, 1800);
}

// ---------- 详情面板 ----------
let detailBook = null;   // 当前详情面板对应的书
let detailData = null;   // 最近一次读到的完整详情（编辑弹窗的初值）
// 0.2.0：单击「当前」高亮，与批量 selection 完全分离
let currentKey = "";

// 0.1.76：出版日期显示层兜底 —— 历史数据里的 ISO 时间戳只留年月日。
function fmtDate(v) {
  if (!v) return v;
  const s = String(v);
  const head = s.split("T")[0].split(" ")[0];
  return head || s;
}

window.addEventListener("resize", () => scheduleVirtualRender(true));
// 0.2.1：窗口变宽变窄时列表弹性列重算，始终保持铺满
let listResizeRaf = 0;
// 0.2.10 收口：本模块执行期间若窗口大小先变化，回调里用到的 homeOpen 等变量还没初始化，
// 会报“无法在初始化前访问”。改为等 DOM 就绪后再挂 resize 监听（模块脚本先于该事件执行完）。
window.addEventListener("DOMContentLoaded", () => {
  // 首启把随包内置词典（Unihan 拼音 / ECDICT 精简）登记到数据目录；幂等。
  invoke("dict_seed_builtin").catch(() => {});
  window.addEventListener("resize", () => {
    if (listResizeRaf) return;
    listResizeRaf = requestAnimationFrame(() => {
      listResizeRaf = 0;
      if (!homeOpen && viewMode === "list" && books.length) render(books);
    });
  });
});
// 0.2.11：窗口缩放重绘兜底。拖拽改变窗口大小后，在下一帧写一次根变量，强制合成层按新尺寸重绘，
// 避免 WebView 内容区与窗口边界不同步。只触发重绘，不改任何布局逻辑。
let resizeRepaintRaf = 0;
window.addEventListener("resize", () => {
  if (resizeRepaintRaf) cancelAnimationFrame(resizeRepaintRaf);
  resizeRepaintRaf = requestAnimationFrame(() => {
    resizeRepaintRaf = 0;
    document.documentElement.style.setProperty("--vw", `${window.innerWidth}px`);
  });
});

function showDetailPane() {
  $("shell").classList.remove("no-detail");
  $("shell").classList.add("force-detail");
}

function closeDetail() {
  $("shell").classList.add("no-detail");
  $("shell").classList.remove("force-detail");
}

function clearDetail() {
  detailBook = null;
  detailData = null;
  $("insp-empty").hidden = false;
  $("insp-detail").hidden = true;
  const values = {
    "detail-title": "未选择书籍", "detail-author": "—", "detail-fmt": "—",
    "detail-desc": "当前没有可显示的书籍。", "detail-progress": "—",
    "detail-last-read": "—", "detail-pub": "—", "detail-date": "—",
    "detail-isbn": "—", "detail-size": "—", "detail-add-time": "—",
  };
  for (const [id, value] of Object.entries(values)) $(id).textContent = value;
  $("detail-cover").replaceChildren();
  $("detail-tags").replaceChildren();
  $("detail-bar").style.width = "0%";
  setDetailActions(false);
}

// 列表变了以后，保证右栏那本还在当前列表里；不在就跟到第一本，列表空了就留空态
function syncDetailToList() {
  if ($("shell").classList.contains("no-detail")) return;
  // 0.2.1：不再自动展示第一本书；没选中就回到「请选择一本书查看详情」
  if (detailBook && books.some((x) => x.key === detailBook.key)) return;
  clearDetail();
}

function setDetailActions(on) {
  for (const id of ["btn-start-read", "btn-edit-meta", "btn-move-file", "btn-translate", "btn-tts"]) {
    $(id).disabled = !on;
  }
}

function ratingFor(key) {
  try {
    const all = JSON.parse(localStorage.getItem("bookshelf.ratings") || "{}") || {};
    return Math.max(0, Math.min(5, Number(all[key]) || 0));
  } catch (e) { return 0; }
}

function saveRating(key, value) {
  try {
    const all = JSON.parse(localStorage.getItem("bookshelf.ratings") || "{}") || {};
    if (value) all[key] = value;
    else delete all[key];
    localStorage.setItem("bookshelf.ratings", JSON.stringify(all));
  } catch (e) {}
}

async function buildBookDetailModel(key, fallback = {}, detail = {}) {
  const d = detail || {};
  const defaults = { total_seconds: 0, total_pages: 0, sessions: 0, last_read_at: null };
  const [st, annots] = await Promise.all([
    invoke("book_reading_stats", { key }).catch(() => defaults),
    invoke("list_bookmarks", { key }).catch(() => []),
  ]);
  const items = Array.isArray(annots) ? annots : [];
  const livePct = key === curKey ? parseFloat(($("pctText") || {}).textContent) : NaN;
  const percent = Number.isFinite(livePct) ? livePct / 100 : Math.max(0, Number(fallback.percent) || 0);
  return {
    key, d, st: st || defaults,
    percent,
    title: d.title || fallback.title || "(无标题)",
    author: d.author || fallback.author || "未知作者",
    fmt: d.format || fallback.fmt || "epub",
    size: d.file_size || fallback.size || 0,
    pageText: key === curKey && $("ftPage") ? $("ftPage").textContent : `${Math.round(percent * 100)}%`,
    bookmarks: items.filter((x) => x.kind === "bookmark").length,
    notes: items.filter((x) => x.kind === "excerpt" || String(x.note || "").trim()).length,
    // 0.1.86：i 弹窗里直接列出来，可点击跳回原文
    bmItems: items.filter((x) => x.kind === "bookmark"),
    noteItems: items.filter((x) => x.kind === "excerpt" || String(x.note || "").trim()),
  };
}

/// 0.1.86：i 弹窗里的书签 / 笔记列表；只在阅读窗口且是当前书时可跳转。
function renderInfoLinks(m, kind) {
  const rows = kind === "bm" ? m.bmItems || [] : m.noteItems || [];
  const box = document.createElement("div");
  box.className = "ri-links";
  if (!rows.length) {
    const none = document.createElement("div");
    none.className = "ri-none";
    none.textContent = kind === "bm" ? "还没有书签" : "还没有笔记";
    box.appendChild(none);
    return box;
  }
  const canJump = m.key === curKey && typeof jumpBm === "function";
  for (const b of rows.slice(0, 12)) {
    const btn = document.createElement("button");
    btn.type = "button";
    const pct = document.createElement("em");
    pct.textContent = `${Math.round((Number(b.ratio) || 0) * 100)}%`;
    const txt = document.createElement("span");
    txt.textContent = (b.text || "").trim() || b.chapter || "（无文字）";
    btn.append(pct, txt);
    if (canJump) {
      btn.title = "跳回原文";
      btn.onclick = () => {
        if (typeof closeReaderInfo === "function") closeReaderInfo();
        jumpBm(b);
      };
    } else {
      btn.disabled = true;
      btn.style.cursor = "default";
    }
    box.appendChild(btn);
  }
  return box;
}

// 阅读器 i 弹窗与书库右侧详情共用的书籍概览。
function renderBookDetailOverview(m) {
  const d = m.d || {};
  const cols = document.createElement("div");
  cols.className = "ri-cols";
  const left = document.createElement("div");
  left.className = "ri-left";
  const cv = document.createElement("img");
  cv.className = "ri-cover";
  cv.alt = m.title;
  cv.src = `${BASE}/thumb/${encodeURIComponent(m.key)}?v=${coverV}`;
  cv.onerror = () => cv.remove();
  const pos = document.createElement("div");
  pos.className = "ri-pos";
  const pct = Math.round(Math.min(1, m.percent) * 100);
  const pctB = document.createElement("b");
  pctB.textContent = `${pct}%`;
  const pctS = document.createElement("span");
  pctS.textContent = "已读";
  pos.append(pctB, pctS);
  const bar = document.createElement("div");
  bar.className = "ri-bar";
  const fill = document.createElement("i");
  fill.style.width = `${pct}%`;
  bar.appendChild(fill);
  const page = document.createElement("div");
  page.className = "ri-sub";
  page.textContent = m.pageText || "—";
  left.append(cv, pos, bar, page);

  const main = document.createElement("div");
  main.className = "ri-main";
  const title = document.createElement("div");
  title.className = "ri-title";
  title.textContent = m.title;
  const sub = document.createElement("div");
  sub.className = "ri-sub";
  sub.textContent = [authorLabel(m), formatLabel(m.fmt), sizeText(m.size)].join(" · ");
  main.append(title, sub);

  riSec(main, "阅读进度与笔记");
  const progress = document.createElement("dl");
  riRow(progress, "当前进度", m.pageText || `${pct}%`);
  riRow(progress, "已读页数", `${m.st.total_pages || 0} 页`);
  riRow(progress, "阅读时长", fmtDuration(m.st.total_seconds));
  riRow(progress, "阅读次数", `${m.st.sessions || 0} 次`);
  riRow(progress, "最近阅读", m.st.last_read_at ? String(m.st.last_read_at).slice(0, 16).replace("T", " ") : "—");
  riRow(progress, "书签", `${m.bookmarks} 条`);
  riRow(progress, "笔记", `${m.notes} 条`);
  const ratingDt = document.createElement("dt");
  ratingDt.textContent = "评分";
  const ratingDd = document.createElement("dd");
  const rating = document.createElement("select");
  rating.className = "ri-rating";
  rating.setAttribute("aria-label", "个人评分");
  for (let n = 0; n <= 5; n++) rating.add(new Option(n ? `${n} 星` : "未评分", String(n)));
  rating.value = String(ratingFor(m.key));
  rating.onchange = () => saveRating(m.key, Number(rating.value) || 0);
  ratingDd.appendChild(rating);
  progress.append(ratingDt, ratingDd);
  main.appendChild(progress);

  riSec(main, "书签");
  main.appendChild(renderInfoLinks(m, "bm"));
  riSec(main, "笔记");
  main.appendChild(renderInfoLinks(m, "note"));

  riSec(main, "出版与文件");
  const meta = document.createElement("dl");
  riRow(meta, "文件大小", sizeText(m.size));
  riRow(meta, "格式", formatLabel(m.fmt));
  riRow(meta, "语言", d.language);
  riRow(meta, "页数", d.page_count);
  riRow(meta, "出版社", d.publisher);
  riRow(meta, "出版日期", fmtDate(d.publish_date));
  riRow(meta, "ISBN", d.isbn);
  riRow(meta, "系列", [d.series, d.volume].filter(Boolean).join(" · "));
  const copyright = [d.publisher, fmtDate(d.publish_date), d.isbn].filter(Boolean).join(" · ");
  riRow(meta, "版权页", copyright || "尚未读取");
  main.appendChild(meta);
  riSec(main, "简介");
  const desc = document.createElement("div");
  desc.className = "ri-desc";
  desc.textContent = d.description || "库里没有记简介。";
  main.appendChild(desc);
  cols.append(left, main);
  return cols;
}

function detailTime(value) {
  if (!value) return "—";
  if (typeof value === "string" && Number.isNaN(Number(value))) {
    return value.slice(0, 16).replace("T", " ");
  }
  return timeText(Number(value));
}

function renderInspector(b, d, stats) {
  const title = d.title || b.title || "(无标题)";
  const author = d.author || b.author || "未知作者";
  const nationality = d.nationality || b.nationality || "";
  const percent = Math.max(0, Math.min(100, Math.round((Number(b.percent) || 0) * 100)));
  const pageCount = Number(d.page_count || b.page_count) || 0;
  const currentPage = pageCount ? Math.round(pageCount * percent / 100) : 0;
  const tags = Array.isArray(d.tags) && d.tags.length ? d.tags : (b.tags || []);

  $("detail-title").textContent = title;
  $("detail-title").title = title;
  const detailAuthor = authorLabel({ author, nationality });
  $("detail-author").textContent = detailAuthor;
  $("detail-author").title = detailAuthor;
  $("detail-fmt").textContent = formatLabel(d.format || b.fmt || "epub");
  const detailDesc = d.description || "暂无简介。";
  $("detail-desc").textContent = detailDesc;
  $("detail-desc").title = detailDesc;
  $("detail-progress").textContent = pageCount
    ? `${percent}% (约 ${currentPage} / ${pageCount} 页)`
    : `${percent}%`;
  $("detail-bar").style.width = `${percent}%`;
  $("detail-last-read").textContent = detailTime(stats.last_read_at || b.last_read);
  $("detail-pub").textContent = d.publisher || b.publisher || "—";
  $("detail-date").textContent = fmtDate(d.publish_date || b.publish_date) || "—";
  $("detail-isbn").textContent = d.isbn || "—";
  $("detail-size").textContent = sizeText(d.file_size ?? b.size);
  $("detail-add-time").textContent = d.added_at
    ? String(d.added_at).slice(0, 10)
    : timeText(b.added).split(" ")[0];

  const cover = $("detail-cover");
  cover.replaceChildren();
  const fmt = d.format || b.fmt || "epub";
  cover.dataset.fmt = String(fmt).toLowerCase();
  if (b.cover || d.cover_path) {
    const img = document.createElement("img");
    img.alt = `${title}封面`;
    img.src = `${BASE}/fit/${encodeURIComponent(b.key)}?v=${coverV}`;
    img.onerror = () => {
      img.remove();
      cover.appendChild(makeCoverPlaceholder({ fmt, title }));
    };
    cover.appendChild(img);
  } else {
    // 0.2.7：无封面统一占位（格式渐变底 + 居中书名），不再用 title.slice(0, 4) 首字
    cover.appendChild(makeCoverPlaceholder({ fmt, title }));
  }
  // 0.2.10：详情右上角不再叠格式小徽章（格式已由 detail-fmt 标签展示），避免重复
  const tagBox = $("detail-tags");
  tagBox.replaceChildren();
  for (const name of tags) {
    const tag = document.createElement("span");
    tag.className = "tag";
    tag.textContent = name;
    tagBox.appendChild(tag);
  }
  // 0.2.12：纯图片漫画（CBZ/CBR/CB7）没有文本层，翻译/朗读按钮禁用并提示
  const noText = ["cbz", "cbr", "cb7"].includes(String(fmt).toLowerCase());
  for (const [id, tip] of [["btn-translate", "当前格式不支持翻译"], ["btn-tts", "当前格式不支持朗读"]]) {
    const btn = $(id);
    if (btn) { btn.disabled = noText; btn.title = noText ? tip : ""; }
  }
}

async function showDetail(b, opts) {
  detailBook = b;
  setDetailActions(true);
  // 0.2.11 第3步：窄窗（≤1040px，详情栏是浮层抽屉）下，「自动选中第一本」不弹抽屉盖住列表/主页；
  // 只有用户主动点书、点「查看详情」才弹。宽窗下详情栏是常驻侧列，行为不变。
  const auto = !!(opts && opts.auto);
  if (!(auto && window.matchMedia("(max-width: 1040px)").matches)) showDetailPane();
  $("insp-empty").hidden = true;
  $("insp-detail").hidden = false;
  const [d, stats] = await Promise.all([
    invoke("book_detail", { key: b.key }).catch((e) => {
      console.warn("详情读取失败", e);
      return null;
    }),
    invoke("book_reading_stats", { key: b.key }).catch(() => ({})),
  ]);
  if (detailBook !== b) return;
  detailData = d || {};
  renderInspector(b, detailData, stats || {});
}

$("close-inspector").onclick = closeDetail;
$("btn-start-read").onclick = () => {
  if (!detailBook) return;
  const target = detailBook;
  closeDetail();
  openBook(target);
};
$("btn-edit-meta").onclick = () => {
  if (detailBook) openMetaEditor(detailBook, detailData || {});
};
$("btn-move-file").onclick = () => {
  if (!detailBook) return;
  $("nmAction").value = "move";
  syncNmActions();
  openNaming([detailBook.key]);
};
$("btn-translate").onclick = () => {
  if (!detailBook) return;
  const desc = String((detailData && detailData.description) || "").trim();
  if (!desc) { toast("暂无简介可翻译"); return; }
  openLookup(desc);
};
$("btn-tts").onclick = async () => {
  if (!detailBook) return;
  const target = detailBook;
  // 0.2.12：原窗口内打开时直接在当前窗口读并朗读，不再另开窗口（避免同书双窗口）
  if (readerWindowMode() === "inline") {
    await openBook(target);
    ttsStart();
    return;
  }
  // 0.2.12：打开（或聚焦）阅读窗口并自动开始朗读；窗口已开着时由 Rust 侧发 reader-tts 事件
  invoke("open_reader_window", { key: target.key, title: target.title || "", autott: true }).catch(async (e) => {
    console.warn("阅读窗口开不出来，退回内嵌", e);
    await openBook(target);
    ttsStart();
  });
};

window.addEventListener("keydown", (ev) => {
  if (ev.key !== "Escape") return;
  if ($("metaModal").classList.contains("on")) {
    closeMetaEditor();
  } else if (!$("shell").classList.contains("no-detail") && !$("reader").classList.contains("on")) {
    closeDetail();
  } else if (selMode) {
    setSelMode(false);
  }
});

// ---------- 元数据编辑弹窗（R4-05） ----------
let pendingCover = null;
// 0.1.85：清洗前原值，供「查看原始值 / 恢复原值」使用
let metaOriginals = { title: "", intro: "", publisher: "" };

// 0.2.10：重建元数据编辑里的分类 datalist（新建分类后也复用它刷新）
function refreshCategoryDatalist() {
  const dl = $("fCategoryList");
  if (!dl) return;
  dl.innerHTML = "";
  for (const c of categoryData) {
    const opt = document.createElement("option");
    opt.value = c.name;
    dl.appendChild(opt);
  }
}

function openMetaEditor(b, d) {
  const H = (id) => $(id);
  H("fTitle").value = d.title || "";
  H("fSubtitle").value = d.subtitle || "";
  H("fAuthor").value = d.author || "";
  H("fIsbn").value = d.isbn || "";
  H("fPublisher").value = d.publisher || "";
  H("fDate").value = d.publish_date || "";
  setLangSelect(d.language || "");
  H("fSeries").value = d.series || "";
  H("fVolume").value = d.volume || "";
  // 0.2.1：手动编辑时也能归入分类
  if (H("fCategory")) H("fCategory").value = b.category || d.category || "未分类";
  refreshCategoryDatalist();
  H("fDesc").value = d.description || "";
  H("mCover").dataset.thumb = `${BASE}/thumb/${b.key}?v=${coverV}`; H("mCover").dataset.fit = `${BASE}/fit/${b.key}?v=${coverV}`; H("mCover").src = getCvOpt().fit === "contain" ? H("mCover").dataset.fit : H("mCover").dataset.thumb;
  H("mCoverHint").textContent = "当前封面";
  const isEpub = String(d.format || "").toLowerCase() === "epub";
  H("mWriteOpf").checked = false;
  H("mWriteOpf").disabled = !isEpub;
  H("mOpfHint").style.display = isEpub ? "none" : "block";
  H("mOpfHint").textContent = isEpub
    ? ""
    : "当前格式不支持写回内嵌元数据（PDF/MOBI 只改书库记录）";
  pendingCover = null;
  H("mCoverFile").value = "";
  metaOriginals = {
    title: d.original_title || "",
    intro: d.original_intro || "",
    publisher: d.original_publisher || "",
  };
  const ob = H("mOrigBox");
  if (ob) { ob.style.display = "none"; ob.textContent = ""; }
  H("metaModal").classList.add("on");
  H("fTitle").focus();
}

// 0.1.85：查看 / 恢复清洗前的原值（只动数据库副本）
$("mOrigView").onclick = () => {
  const box = $("mOrigBox");
  if (!box) return;
  if (box.style.display !== "none") {
    box.style.display = "none";
    return;
  }
  const rows = [
    ["原书名", metaOriginals.title],
    ["原出版社", metaOriginals.publisher],
    ["原简介", metaOriginals.intro],
  ];
  const has = rows.some(([, v]) => v);
  box.textContent = has
    ? rows.map(([k, v]) => `${k}：${v || "（未记录）"}`).join("\n\n")
    : "没有记录到原始值（只清洗过且确实改过字段的书才有）。";
  box.style.display = "block";
};

$("mOrigRestore").onclick = async () => {
  const b = detailBook;
  if (!b) return;
  if (!metaOriginals.title && !metaOriginals.intro && !metaOriginals.publisher) {
    toast("这本书没有可恢复的原始值");
    return;
  }
  if (!confirm("恢复清洗前的书名 / 出版社 / 简介？只改书库记录，不动电子书文件。")) return;
  $("mOrigRestore").disabled = true;
  try {
    await invoke("restore_original_meta", {
      key: b.key,
      fields: ["title", "intro", "publisher"],
    });
    const fresh = await invoke("book_detail", { key: b.key });
    openMetaEditor(b, fresh || {});
    toast("已恢复原始值");
  } catch (e) {
    toast("恢复失败：" + e);
  } finally {
    $("mOrigRestore").disabled = false;
  }
};

// 0.1.76：语言下拉 —— 历史值 zh-CN / chi 映射到内置项，其他落到自定义输入。
function setLangSelect(raw) {
  const sel = $("fLang");
  const other = $("fLangOther");
  if (!sel) return;
  const v = String(raw || "").trim();
  const base = v.split("-")[0].toLowerCase();
  const known = ["zh", "en", "ja", "ko", "fr", "de", "es", "ru"];
  if (known.includes(base)) {
    sel.value = base;
  } else if (v && v !== "chi") {
    sel.value = "other";
    other.value = v;
  } else {
    sel.value = "";
  }
  if (other) other.style.display = sel.value === "other" ? "" : "none";
}
function readLangSelect() {
  const v = $("fLang").value;
  if (v === "other") return $("fLangOther").value.trim();
  return v || "";
}
$("fLang").addEventListener("change", () => {
  $("fLangOther").style.display = $("fLang").value === "other" ? "" : "none";
});

function closeMetaEditor() {
  $("metaModal").classList.remove("on");
  pendingCover = null;
}

$("mClose").onclick = closeMetaEditor;
$("mCancel").onclick = closeMetaEditor;
// 0.2.10：元数据编辑里的分类「+」新建分类，成功后回填并刷新下拉
$("fCatAdd") && ($("fCatAdd").onclick = () => {
  openCategoryModal({
    mode: "create",
    onCreated: (name) => {
      const inp = $("fCategory");
      refreshCategoryDatalist();
      if (inp) inp.value = name;
    },
  });
});
$("metaModal").onclick = (ev) => {
  if (ev.target === $("metaModal")) closeMetaEditor();
};

$("mCoverFile").onchange = () => {
  const f = $("mCoverFile").files && $("mCoverFile").files[0];
  if (!f) return;
  if (f.size > 20 * 1024 * 1024) {
    toast("图片不能超过 20 MB");
    return;
  }
  const fr = new FileReader();
  fr.onload = () => {
    pendingCover = String(fr.result || "");
    $("mCover").src = pendingCover;
    $("mCoverHint").textContent = `待保存：${f.name}`;
  };
  fr.onerror = () => toast("读图片失败");
  fr.readAsDataURL(f);
};

$("mSave").onclick = async () => {
  const b = detailBook;
  if (!b) return;
  const patch = {
    title: $("fTitle").value,
    subtitle: $("fSubtitle").value,
    author: $("fAuthor").value,
    isbn: $("fIsbn").value,
    publisher: $("fPublisher").value,
    publish_date: $("fDate").value,
    language: readLangSelect(),
    series: $("fSeries").value,
    volume: $("fVolume").value,
    description: $("fDesc").value,
  };
  $("mSave").disabled = true;
  try {
    await invoke("save_metadata", { key: b.key, patch });
    // 0.2.1：分类单独写（未填按「未分类」）
    const cat = (($("fCategory") && $("fCategory").value) || "").trim() || "未分类";
    if (cat !== (b.category || "未分类")) {
      await invoke("set_category", { keys: [b.key], category: cat });
    }
    if (pendingCover) {
      await invoke("save_cover", { key: b.key, data: pendingCover });
      coverV += 1;
    }
    let target = b;
    if ($("mWriteOpf").checked && !$("mWriteOpf").disabled) {
      const r = await invoke("write_epub_metadata", { key: b.key, patch });
      target = { ...b, key: r.key };
      coverV += 1;
      // S0-3：写回后可撤销（批量栏 / 设置中心都读这个状态）
      undoAvail = await invoke("batch_undo_available").catch(() => undoAvail);
    }
    closeMetaEditor();
    toast(target.key === b.key ? "元数据已保存" : "元数据已保存并写回 EPUB");
    await loadLibrary();
    const fresh = baseBooks.find((x) => x.key === target.key || x.path === b.path) || target;
    showDetail(fresh);
  } catch (e) {
    toast("保存失败：" + e);
  } finally {
    $("mSave").disabled = false;
  }
};

// 0.1.72：书库窗口点书 → 开一个独立的阅读窗口（一窗一书，可以同时开多本）；
// 0.2.12 窗口模式双轨：阅读器打开方式（独立窗口 separate / 原窗口内打开 inline），默认独立窗口
function readerWindowMode() {
  try { return localStorage.getItem("bookshelf.reader.windowMode") || "separate"; }
  catch (e) { return "separate"; }
}

// 阅读窗口内部 → 直接在当前窗口里把书读出来。
// 窗口开不出来（极少见）就退回内嵌阅读，至少别让人点不动。
async function openBook(b, findQ) {
  if (READER_MODE || readerWindowMode() === "inline") return openBookInPlace(b);
  try {
    // 0.2.12：全文搜索点进来时带上查询词，阅读窗口打开后自动书内搜索并跳到第一个命中
    await invoke("open_reader_window", { key: b.key, title: b.title || "", find: findQ || null });
    renderRecent();
    return;
  } catch (e) {
    console.warn("阅读窗口开不出来，退回内嵌阅读", e);
    toast("阅读窗口打不开，先用内嵌阅读");
    return openBookInPlace(b);
  }
}

// 0.1.79：书名/作者/封面只在侧栏顶部卡片展示（顶栏书脊条已按反馈移除）
function setReaderBookMeta(b) {
  const title = (b && b.title) || "(无标题)";
  const author = (b && b.author) || "";
  const key = b && b.key;
  const authorText = authorLabel({ author }) || "未知作者";
  if ($("rsbTitle")) $("rsbTitle").textContent = title;
  if ($("rsbAuthor")) $("rsbAuthor").textContent = authorText;
  // 0.2.5：PDF 顶栏信息区复用同一份元数据，不另写填充逻辑
  if ($("pxRsbTitle")) $("pxRsbTitle").textContent = title;
  if ($("pxRsbAuthor")) $("pxRsbAuthor").textContent = authorText;
  // 0.2.7：EPUB 顶栏左上信息区（与 PDF 对齐）
  if ($("rdRsbTitle")) $("rdRsbTitle").textContent = title;
  if ($("rdRsbAuthor")) $("rdRsbAuthor").textContent = authorText;
  const thumb = key ? `${BASE}/thumb/${encodeURIComponent(key)}?v=${Date.now()}` : "";
  for (const id of ["rsbCover", "pxRsbCover", "rdRsbCover"]) {
    const cv = $(id);
    if (!cv) continue;
    if (thumb) {
      cv.src = thumb;
      cv.onerror = () => cv.removeAttribute("src");
    } else {
      cv.removeAttribute("src");
    }
  }
}

/// 0.2.8：顶栏中间统一显示当前章节标题（复用现有 #rstat，不新建第二套状态）
function readerChapterTitle(idx) {
  const ch = chapters[idx];
  return (ch && ch.title) || curTitle || "";
}
function setRstatTitle(text) {
  const el = $("rstat");
  if (el) el.textContent = text || curTitle || "";
}

async function openBookInPlace(b) {
  // 切书前先结算上一本的进度并清掉防抖定时器，避免旧位置写进新书
  flushPosition();
  curSection = null;
  setReaderBookMeta(b);
  bindReaderInfo();
  setRstatTitle(b.title || "");
  $("reader").classList.add("on");
  // 0.2.12 窗口模式：原窗口内打开时显示「返回书库」；独立阅读窗口保持隐藏
  if (!READER_MODE) {
    const back = $("back");
    if (back) { back.textContent = "← 书库"; back.hidden = false; }
  }
  // 0.2.11 第2步：当前格式写入 data-format，并按能力表给不支持的按钮加禁用态
  $("reader").dataset.format = normFormat(b.fmt);
  applyFormatCaps($("reader"));
  // 0.2.4：进入阅读器顶栏默认隐藏，鼠标移到顶部热区再滑出（EPUB / PDF 同一套）
  $("reader").classList.remove("show-chrome");
  $("reader").classList.remove("show-foot");
  applyRuler();
  $("toc").innerHTML = "";
  $("pages").scrollTop = 0;
  $("pages").scrollLeft = 0;

  curKey = b.key;
  curTitle = (b && b.title) || "";
  // 0.2.10 收口：切书时清掉上一本的自动翻页计时器与倒计时，避免倒计时残留到下一本书；
  // 是否重新开始自动翻页仍由阅读设置里的开关决定（loadBookPrefs → applyRset 会重新调度）
  stopAuto();
  ttsStop(); // 0.2.12：切书停止朗读、清高亮与音频
  // 0.1.72 补全：拉一次这本书的阅读节奏，底栏把「约剩 N 页」换算成分钟
  invoke("reading_pace", { key: curKey })
    .then((p) => { paceSec = p && p.sec_per_page > 0 ? p.sec_per_page : 0; })
    .catch(() => { paceSec = 0; });
  sessStart();
  // R7 B3-04：这本书有自己的阅读设置就先用它
  await loadBookPrefs(b.key);
  curHref = null;
  pendingSeek = null;
  pendingPdfSeek = null;
  chapters = [];
  sectionIndex = [];
  closeFootnote();
  tocMap.clear();
  bmItems = [];
  annots = [];
  if (window.CSS && CSS.highlights) { CSS.highlights.delete("hl-gold"); CSS.highlights.delete("hl-green"); CSS.highlights.delete("hl-blue"); CSS.highlights.delete("hl-rose"); }
  $("bmList").innerHTML = "";
  $("bmTotal").textContent = "";
  $("npList").innerHTML = "";
  $("npTotal").textContent = "";
  $("findList").innerHTML = "";
  if ($("findInput")) closeFind();
  hideSelBtn();
  closeAnnPop();
  if (obs) obs.disconnect();

  let startIndex = 0;
  let saved = null;
  try {
    const view = await invoke("open_book", { key: b.key });
    // R7 B5：CBZ 走漫画视图，不进重排阅读器
    if (view.kind === "comic") { openComic(b, view); return; }
    // R7 B6：PDF 走 pdf.js 视图
    if (view.kind === "pdf") { openPdf(b, view); return; }
    startIndex = view.start || 0;
    saved = view.position || null;
    // 目录先于正文：open_book 已带回章节列表，先把左侧目录铺出来，
    // book_body 解析 Markdown/DOCX 正文期间侧边栏不再是空的。
    if (Array.isArray(view.chapters) && view.chapters.length) renderToc(view.chapters);
  } catch (e) {
    $("statusText").textContent = "打开失败：" + e;
    return;
  }

  let body;
  try {
    body = await invoke("book_body", { key: b.key });
  } catch (e) {
    $("statusText").textContent = "读取正文失败：" + e;
    return;
  }
  chapters = (body.chapters || []).map((c) => ({
    ...c,
    content_type: String(c.href || "").startsWith("md:")
      ? "markdown-html"
      : String(c.href || "").startsWith("docx-") ? "docx-html" : "html",
  }));
  if (!chapters.length) {
    $("statusText").textContent = "这本书没有可显示的正文";
    return;
  }
  // 预渲染目录里点过章节的话，正文就绪后直接落到那一章
  if (tocPendingHref) {
    const pi = chapters.findIndex((c) => c.href === tocPendingHref);
    if (pi >= 0) {
      startIndex = pi;
      saved = null;
    }
    tocPendingHref = null;
  }
  // 0.1.75：轻量正则预扫章内小节，目录树要用；不解析整书 DOM
  sectionIndex = scanSections(chapters);
  // R7 B4-03：刚打开的这本顶到最近打开最前面
  renderRecent();
  // 0.2.11 第2步：这里不再读存库的 ratio 换算百分比，进度只由进度折算层按定位反算
  $("statusText").textContent = saved
    ? `${chapters.length} 章 · 从上次位置继续`
    : `${chapters.length} 章 · ${isPaged() ? "分页阅读" : "整书拼接 + 虚拟滚动"}`;

  chapTextCache.clear();
  pagedFind = null;
  const savedIdx = saved ? chapters.findIndex((c) => c.href === saved.href) : -1;
  paged.idx = savedIdx >= 0 ? savedIdx : Math.min(startIndex, chapters.length - 1);
  paged.page = 0;

  // 目录树一次建完，节点可折叠
  renderToc();
  renderRailTicks();
  $("tocFilter").value = "";
  paintSidebar();
  syncAutoState();

  const startRatio = saved ? saved.ratio : 0;
  if (isPaged()) {
    buildPagedChapter(paged.idx, startRatio, false, saved);
    loadAnnots();
    refreshSideLists();
    return;
  }
  const startHref = saved ? saved.href : chapters[Math.min(startIndex, chapters.length - 1)].href;
  // 从第几章开始的，就先只铺到那儿（见 buildFlow 的分批渲染）
  buildFlow(chapters, Math.max(0, chapters.findIndex((c) => c.href === startHref)));
  loadAnnots();
  refreshSideLists();
  requestAnimationFrame(() => {
    // 0.2.11：先按 CFI / 原文回到同一句话，失败再按章节 + 比例
    if (!(saved && seekToLocator(saved))) scrollToHref(startHref, startRatio);
    setTimeout(() => {
      if (!(saved && seekToLocator(saved))) scrollToHref(startHref, startRatio);
    }, 350);
  });
}

let chapters = [];
// 预览目录里点过的章节：正文解析完再落到这一章
let tocPendingHref = null;
const tocMap = new Map();
let obs = null;
let curSection = null;

// ---------------------------------------------------------------- R7 B5 漫画视图
// CBZ 一本书就是一个图片序列。这里只让 DOM 里存在「当前页 ±2」，
// 100 页的漫画也只挂 5 个 img，翻页靠 display 切换，不会把内存吃爆。
let comic = null;

function openComic(b, view) {
  const pages = (view.chapters || []).map((c) => ({ url: c.url, title: c.title }));
  if (!pages.length) { $("statusText").textContent = "这本漫画没有可显示的页"; return; }
  let idx = 0;
  const pos = view.position || null;
  if (pos) {
    if (typeof pos.href === "string" && pos.href.startsWith("page:")) {
      idx = parseInt(pos.href.slice(5), 10) || 0;
    } else if (typeof pos.ratio === "number") {
      idx = Math.round(pos.ratio * (pages.length - 1));
    }
  }
  comic = {
    key: b.key,
    title: b.title || "漫画",
    pages,
    idx: Math.max(0, Math.min(idx, pages.length - 1)),
    double: false,
    openedAt: Date.now(),
  };
  $("cmTitle").textContent = comic.title;
  $("cmTotal").textContent = "/ " + pages.length;
  // 0.2.11 第2步：漫画并入统一外壳 —— 侧栏书籍卡跟随本书，侧栏默认收起（漫画没有目录，宽度留给图）
  $("comic").dataset.format = "cbz";
  if ($("cmSideTitle")) $("cmSideTitle").textContent = comic.title;
  if ($("cmSideAuthor")) $("cmSideAuthor").textContent = authorLabel({ author: b.author }) || "未知作者";
  const cmThumb = b.key ? `${BASE}/thumb/${encodeURIComponent(b.key)}?v=${Date.now()}` : "";
  const cmCover = $("cmCover");
  if (cmCover) {
    if (cmThumb) { cmCover.src = cmThumb; cmCover.onerror = () => cmCover.removeAttribute("src"); }
    else cmCover.removeAttribute("src");
  }
  let cmSbOn = false;
  try { cmSbOn = localStorage.getItem("bookshelf.comic.sb") === "on"; } catch (e) {}
  $("comic").classList.toggle("sb-off", !cmSbOn);
  $("comic").hidden = false;
  syncSidebarPin();
  syncComicShell();
  renderComic();
  $("statusText").textContent = `漫画 · 共 ${pages.length} 页`;
  renderRecent();
}

function renderComic() {
  if (!comic) return;
  const box = $("cmImgs");
  const span = comic.double ? 2 : 1;
  const first = comic.idx;
  const last = Math.min(comic.pages.length - 1, first + span - 1);
  box.classList.toggle("double", comic.double);
  // 只保留当前页前后各两页：向前翻不用等网络，也不会挂满整本
  const lo = Math.max(0, first - 2);
  const hi = Math.min(comic.pages.length - 1, last + 2);
  const want = [];
  for (let i = lo; i <= hi; i++) want.push(i);
  const have = [...box.children].map((el) => Number(el.dataset.i));
  const same = want.length === have.length && want.every((v, i) => v === have[i]);
  if (!same) {
    box.innerHTML = "";
    for (const i of want) {
      const im = document.createElement("img");
      im.dataset.i = String(i);
      im.src = comic.pages[i].url;
      im.alt = "第 " + (i + 1) + " 页";
      im.draggable = false;
      box.appendChild(im);
    }
  }
  for (const el of box.children) {
    const i = Number(el.dataset.i);
    el.style.display = i >= first && i <= last ? "" : "none";
  }
  // 0.2.11 第2步：页码文字与进度条都从进度折算层取（image 定位），双页时显示跨页范围
  const prog = Progress.image(first, comic.pages.length);
  $("cmCount").textContent = span > 1 && last > first
    ? `第 ${first + 1}-${last + 1} / ${comic.pages.length} 页`
    : prog.displayText;
  const cmFill = $("cmProgFill");
  if (cmFill) cmFill.style.width = `${Math.round(prog.ratio * 100)}%`;
  $("cmJump").value = String(first + 1);
  for (const id of ["cmPrev", "cmPrev2"]) { const el = $(id); if (el) el.disabled = first <= 0; }
  for (const id of ["cmNext", "cmNext2"]) { const el = $(id); if (el) el.disabled = last >= comic.pages.length - 1; }
  saveComicPos();
}

function goComic(delta) {
  if (!comic) return;
  const step = delta > 0 ? (comic.double ? 2 : 1) : -(comic.double ? 2 : 1);
  const next = comic.idx + step;
  if (next < 0 || next >= comic.pages.length) return;
  comic.idx = next;
  renderComic();
}

function jumpComic(n) {
  if (!comic) return;
  const i = Math.max(1, Math.min(comic.pages.length, n)) - 1;
  comic.idx = i;
  renderComic();
}

// 0.2.11 第2步：漫画模式组（单页 / 双页）与电子书、PDF 共用 .mode-group；D 键在两者间切换
function syncComicShell() {
  if (!comic) return;
  const vm = $("cmViewModes");
  if (!vm) return;
  for (const b of vm.querySelectorAll("button")) b.classList.toggle("on", b.dataset.mode === (comic.double ? "double" : "single"));
}
function setComicMode(mode) {
  if (!comic) return;
  const dbl = mode === "double";
  if (comic.double === dbl) return;
  comic.double = dbl;
  // 双页模式下光标停在奇数页边界上更自然
  if (dbl && comic.idx % 2 === 1) comic.idx = Math.max(0, comic.idx - 1);
  syncComicShell();
  renderComic();
}
function toggleComicDouble() {
  if (!comic) return;
  setComicMode(comic.double ? "single" : "double");
}
function setComicSidebar(open) {
  const host = $("comic");
  if (!host || host.hidden) return;
  if (!open && !canCollapseSidebar()) return;
  host.classList.toggle("sb-off", !open);
  try { localStorage.setItem("bookshelf.comic.sb", open ? "on" : "off"); } catch (e) {}
}

async function saveComicPos() {
  if (!comic) return;
  const len = comic.pages.length;
  const secs = Math.round((Date.now() - comic.openedAt) / 1000);
  try {
    await invoke("save_position", {
      key: comic.key,
      href: "page:" + comic.idx,
      ratio: Progress.image(comic.idx, len).ratio,
      index: comic.idx,
      total: len,
      seconds: secs,
    });
  } catch (e) { /* 进度写不上不影响看 */ }
}

function closeComic() {
  if (!comic) return;
  saveComicPos();
  comic = null;
  $("comic").hidden = true;
  $("cmImgs").innerHTML = "";
  if (READER_MODE) { closeReaderWindow(); return; }
  // 复用阅读器的返回逻辑：清状态、刷新书库、重绘最近打开
  $("back").click();
}

$("cmPrev").onclick = () => goComic(-1);
$("cmNext").onclick = () => goComic(1);
if ($("cmPrev2")) $("cmPrev2").onclick = () => goComic(-1);
if ($("cmNext2")) $("cmNext2").onclick = () => goComic(1);
const cmVM = $("cmViewModes");
if (cmVM) cmVM.addEventListener("click", (ev) => {
  const b = ev.target.closest("button[data-mode]");
  if (b) setComicMode(b.dataset.mode);
});
// 0.2.11 第2步：漫画顶栏 / 侧栏 / 窗口控制（与电子书、PDF 同一组行为）
if ($("cmTocBtn")) $("cmTocBtn").onclick = () => setComicSidebar($("comic").classList.contains("sb-off"));
if ($("cmSideHideBtn")) $("cmSideHideBtn").onclick = () => setComicSidebar(false);
if ($("cmPinBtn")) $("cmPinBtn").onclick = toggleSidebarPin;
if ($("cmJumpBtn")) $("cmJumpBtn").onclick = () => { const inp = $("cmJump"); if (inp) { inp.focus(); inp.select(); } };
if ($("cmFullBtn")) $("cmFullBtn").onclick = () => { if (READER_MODE) setWinFull(!winFull); else setImmersive(!immers); };
if ($("cmClose")) $("cmClose").onclick = closeComic;
for (const [id, cmd] of [["cmMin", "minimize_window"], ["cmMax", "toggle_maximize_window"]]) {
  const el = $(id);
  if (el) el.onclick = () => { invoke(cmd).catch(() => {}); };
}
$("cmJump").onchange = () => jumpComic(parseInt($("cmJump").value, 10) || 1);
$("cmJump").addEventListener("keydown", (e) => {
  if (e.key === "Enter") { e.preventDefault(); jumpComic(parseInt($("cmJump").value, 10) || 1); }
});
addEventListener("keydown", (e) => {
  if (!comic) return;
  if (e.key === "ArrowLeft" || e.key === "PageUp") { e.preventDefault(); e.stopPropagation(); goComic(-1); }
  else if (e.key === "ArrowRight" || e.key === "PageDown") { e.preventDefault(); e.stopPropagation(); goComic(1); }
  else if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); closeComic(); }
  else if (e.key === "d" || e.key === "D") { e.preventDefault(); e.stopPropagation(); toggleComicDouble(); }
  else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "g") { e.preventDefault(); e.stopPropagation(); const inp = $("cmJump"); if (inp) { inp.focus(); inp.select(); } }
  else if (e.key === "F11") { e.preventDefault(); e.stopPropagation(); if (READER_MODE) setWinFull(!winFull); else setImmersive(!immers); }
}, true);

// ---------------------------------------------------------------- R7 B6 PDF 视图
// 内置 pdf.js（ui/vendor/pdfjs），0.2.4 起 Rust 侧直接把整本字节交给前端。
// 大文件策略：单页/双页只画当前页；连续模式用占位块，只渲染可视区 ±2 页，
// 滑远了就把 canvas 拆掉换回占位，500 页也只挂几张大图。
let pxLib = null;
let pdfx = null;
let pxToken = 0;
let pendingPdfSeek = null; // 0.2.7：PDF 打开中收到「定位到页」时先挂起，渲染完再跳
let pxSideTab = "toc";     // 0.2.7：PDF 侧栏当前页签 toc / bm / np

async function pxLoadLib() {
  if (pxLib) return pxLib;
  // 0.2.4：动态 import 必须传绝对 URL。裸相对 "./vendor/..." 是相对当前脚本 js/app.js
  // 解析的，打包后落在 js/ 下会去找 js/vendor/pdf.min.mjs（不存在→HTML fallback→Unexpected token '<'）。
  const mod = await import(/* @vite-ignore */ pxUrl(PX_LIB));
  // dev 与生产都指向打包后的同一相对资源根，用 baseURI 解析可同时覆盖两种环境；
  // 生产环境指向 Tauri 打包资源（http://bookshelf.localhost/vendor/pdfjs/），不再是 HTML 错误页。
  mod.GlobalWorkerOptions.workerSrc = pxIsDev ? "/vendor/pdfjs/pdf.worker.min.mjs" : pxUrl(PX_WORKER);
  pxLib = mod;
  return mod;
}

function pxInvertOn() { return !!(pdfx && pdfx.invert); }

// 舞台中央的那块提示：载入进度、出错、加密都往这里写。
// err=true 时套一层纸色卡片，深色纸面下也能一眼看清。
function pxSay(msg, isErr) {
  const el = $("pxLoading");
  if (!el) return;
  el.hidden = false;
  const err = !!isErr;
  if (el.classList.contains("err") !== err) el.classList.toggle("err", err);
  let s = el.querySelector("span");
  if (!s) {
    el.innerHTML = "";
    s = document.createElement("span");
    el.appendChild(s);
  }
  if (s.textContent !== msg) s.textContent = msg;
}

// 0.2.11：PDF 字节改走二进制 IPC —— `read_book_bytes_binary` 返回 ArrayBuffer，直接交给 pdf.js；
// 不再把几十 MB 拆成 JSON 数字数组（旧命令一本 50MB 的书要序列化上千万个数字）。
// 旧 `read_book_bytes` 保留作兜底：二进制命令不存在 / 返回异常时退回去。大文件打印耗时。
async function pdfBookBytes(key) {
  const t0 = performance.now();
  let bytes = null;
  try {
    const buf = await invoke("read_book_bytes_binary", { key });
    if (buf instanceof ArrayBuffer) bytes = new Uint8Array(buf);
    else if (buf && typeof buf === "object" && Number.isFinite(buf.byteLength)) bytes = new Uint8Array(buf.buffer, buf.byteOffset, buf.byteLength);
  } catch (e) {
    console.warn("PDF 二进制读取不可用，退回 JSON 读取", e);
  }
  if (!bytes) bytes = new Uint8Array(await invoke("read_book_bytes", { key }));
  if (bytes.length >= 8 * 1024 * 1024) {
    console.debug(`[pdf] 读取 ${(bytes.length / 1048576).toFixed(1)} MB 耗时 ${Math.round(performance.now() - t0)} ms`);
  }
  return bytes;
}

async function openPdf(b, view) {
  $("pdfx").hidden = false;
  applyFormatCaps($("pdfx"));
  // 0.2.5：左上信息区与 EPUB 同构 + 主题同步（去掉黑底）
  setReaderBookMeta(b);
  syncPdfPaper();
  // 0.2.5：书名已由 setReaderBookMeta 填进 #pxRsbTitle；旧的 #pxTitle 已随"返回书库"按钮一并移除
  $("pxTotal").textContent = "/ —";
  if ($("pxFindInput")) $("pxFindInput").value = "";
  if ($("pxFindList")) $("pxFindList").innerHTML = "";
  if ($("pxFindMeta")) $("pxFindMeta").textContent = "输入关键词后回车";
  if ($("pxFindCount")) $("pxFindCount").textContent = "";
  pxSyncHitButtons();
  if ($("pxStatusText")) $("pxStatusText").textContent = "PDF";
  $("pxList").innerHTML = "";
  $("pxToc").innerHTML = "";
  if ($("pxSideList")) $("pxSideList").innerHTML = "";
  pxSideTab = "toc";
  pxSyncSideTab();
  $("pxSide").classList.remove("on");
  $("pxTocBtn").classList.remove("on");
  if ($("pxBmBtn")) $("pxBmBtn").classList.remove("on");
  if ($("pxNpBtn")) $("pxNpBtn").classList.remove("on");
  if ($("pxFindBtn")) $("pxFindBtn").classList.remove("on");
  const loading = $("pxLoading");
  loading.style.whiteSpace = "pre-line";
  pxSay("正在载入 PDF…");

  let lib;
  try {
    lib = await pxLoadLib();
  } catch (e) {
    pxSay("pdf.js 没载起来：" + (e && e.message ? e.message : e), true);
    return;
  }
  let doc;
  try {
    // 0.2.4：不再用 url + Range fetch（打包后协议地址可能回退成 HTML），
    // 直接让 Rust command 把整本字节读出来交给 pdf.js。text layer 由 pdf.js 自己渲染，
    // 划词/高亮仍基于页面真实文字，不用 Rust 文本覆盖。
    const bytes = await pdfBookBytes(b.key);
    pxSay("正在解析 PDF…");
    const task = lib.getDocument({
      data: new Uint8Array(bytes),
      cMapUrl: pxUrl(PX_CMAPS),
      cMapPacked: true,
      standardFontDataUrl: pxUrl(PX_FONTS),
    });
    doc = await task.promise;
  } catch (e) {
    const name = (e && e.name) || "";
    if (name === "PasswordException") {
      pxSay("这份 PDF 加了密码，书格不会去尝试绕过。\n请在原来的软件里去掉密码（或另存一份未加密的）再导入。", true);
    } else if (name === "InvalidPDFException") {
      pxSay("这个文件不是有效的 PDF，或者已经损坏。", true);
    } else {
      pxSay("PDF 打不开：" + (e && e.message ? e.message : e), true);
    }
    return;
  }

  let page = 1;
  const pos = view.position || null;
  if (pendingPdfSeek && Number.isFinite(pendingPdfSeek.page)) {
    // 0.2.7：从书签 / 笔记页定位打开时，优先落在指定页
    page = pendingPdfSeek.page;
    pendingPdfSeek = null;
  } else if (pos && typeof pos.href === "string" && pos.href.startsWith("page:")) {
    page = (parseInt(pos.href.slice(5), 10) || 0) + 1;
  } else if (pos && typeof pos.ratio === "number") {
    page = Math.round(pos.ratio * (doc.numPages - 1)) + 1;
  }
  page = Math.max(1, Math.min(doc.numPages, page));
  curKey = b.key;
  pdfx = {
    key: b.key,
    title: b.title || "PDF",
    doc,
    pages: doc.numPages,
    page,
    mode: localStorage.getItem("bookshelf.pxMode") || "single",
    fit: localStorage.getItem("bookshelf.pxFit") || "width",
    zoom: 1,
    invert: localStorage.getItem("bookshelf.pxInvert") === "1",
    openedAt: Date.now(),
    toc: [],
    textCache: new Map(),
    dims: new Map(),
    results: [],
    resIdx: -1,
    q: "",
    contW: 0,
    annots: [],
  };
  $("pxTotal").textContent = "/ " + pdfx.pages;
  $("pxJump").max = String(pdfx.pages);
  $("pxStage").classList.toggle("dark", pdfx.invert);
  invoke("save_pdf_pages", { key: b.key, pages: pdfx.pages }).catch(() => {});
  if (!b.cover) pxMakeCover(b.key).catch(() => {});
  await pxBuildToc();
  // 0.2.8：有内嵌目录时默认展开左侧栏到「目录」页签；无目录保持隐藏
  if (pdfx.toc.length) pxOpenSide("toc");
  pxSyncButtons();
  pxSyncHitButtons();
  loading.hidden = true;
  loading.classList.remove("err");
  if (pdfx.mode === "cont") await pxRenderCont();
  else await pxRenderPaged();
  // 顶栏默认隐藏，触顶再滑出（与 EPUB 同一套隐藏状态机）
  $("pdfx").classList.remove("show-chrome");
  $("pdfx").classList.remove("show-foot");
  // 加载本书 PDF 高亮并按归一化坐标叠加到已渲染页面
  await pxLoadAnnots(b.key);
  // 打开过程中才收到的定位目标（书签 / 笔记页「定位」）在这里补跳
  if (pendingPdfSeek && Number.isFinite(pendingPdfSeek.page)) {
    const target = Math.max(1, Math.min(doc.numPages, pendingPdfSeek.page));
    pendingPdfSeek = null;
    await pxGoto(target);
  }
  pxUpdateChrome();
  renderRecent();
}

/// 拿第一页画成封面回写书库（书库卡片、最近打开都有图）
async function pxMakeCover(key) {
  if (!pdfx || pdfx.key !== key) return;
  const page = await pdfx.doc.getPage(1);
  const vp = page.getViewport({ scale: 1 });
  const scale = Math.min(1.4, 640 / vp.width);
  const v = page.getViewport({ scale });
  const canvas = document.createElement("canvas");
  canvas.width = Math.floor(v.width);
  canvas.height = Math.floor(v.height);
  const ctx = canvas.getContext("2d", { alpha: false });
  ctx.fillStyle = "#fff";
  ctx.fillRect(0, 0, canvas.width, canvas.height);
  await page.render({ canvasContext: ctx, viewport: v }).promise;
  const data = canvas.toDataURL("image/jpeg", 0.82).split(",")[1];
  await invoke("set_pdf_cover", { key, data });
  coverV++;
}

async function pxPageGeom(n) {
  if (pdfx.dims.has(n)) return pdfx.dims.get(n);
  const p = await pdfx.doc.getPage(n);
  const vp = p.getViewport({ scale: 1 });
  const g = { w: vp.width || 595, h: vp.height || 842 };
  pdfx.dims.set(n, g);
  return g;
}

function pxTargetWidth(geom, span) {
  const stage = $("pxStage");
  // 0.2.8：按实际 padding 与页间 gap 计算可用宽度，单页/双页左右边距一致；
  // 双页每页按自身宽高比在「可用宽度 / 可用高度」内等比缩放，避免宽图跨页溢出或大片白边。
  const cs = getComputedStyle(stage);
  const padX = (parseFloat(cs.paddingLeft) || 0) + (parseFloat(cs.paddingRight) || 0);
  const padY = (parseFloat(cs.paddingTop) || 0) + (parseFloat(cs.paddingBottom) || 0);
  const gap = span > 1 ? 10 : 0;
  const availW = Math.max(160, (stage.clientWidth - padX - gap) / span);
  const availH = Math.max(160, stage.clientHeight - padY);
  let w = availW;
  if (pdfx.fit === "page" || span > 1) w = Math.min(availW, (availH * geom.w) / geom.h);
  return Math.max(120, w * pdfx.zoom);
}

function pxPlaceholder(box, n) {
  const ph = document.createElement("div");
  ph.className = "px-ph";
  ph.style.height = "100%";
  ph.textContent = String(n);
  box.appendChild(ph);
}

// ---- 文本：偏移量与文本层共用一套切分，搜索和选中才对得上
function pxJoinText(items) {
  let text = "";
  const marks = [];
  let prevEnd = null;
  for (const it of items) {
    const s = it.str || "";
    if (!s) {
      if (it.hasEOL) { text += "\n"; prevEnd = null; }
      marks.push({ o: text.length, len: 0 });
      continue;
    }
    if (text && !/[\s\u3000]$/.test(text) && !/^[\s\u3000]/.test(s)) {
      const x = it.transform ? it.transform[4] : null;
      if (prevEnd !== null && x !== null && x - prevEnd > 1.2) text += " ";
    }
    marks.push({ o: text.length, len: s.length });
    text += s;
    if (it.transform && typeof it.width === "number") prevEnd = it.transform[4] + it.width;
    else prevEnd = null;
    if (it.hasEOL) text += "\n";
  }
  return { text, marks };
}

async function pxPageText(n) {
  const hit = pdfx.textCache.get(n);
  if (hit) return hit.text;
  const page = await pdfx.doc.getPage(n);
  const tc = await page.getTextContent();
  const j = pxJoinText(tc.items);
  pdfx.textCache.set(n, j);
  return j.text;
}

// ---- 画一页：canvas + 透明文本层
async function pxPaint(box, n, token) {
  const page = await pdfx.doc.getPage(n);
  if (token !== pxToken) return;
  const g = await pxPageGeom(n);
  const cssW = parseFloat(box.style.width) || box.clientWidth || 600;
  const scale = cssW / g.w;
  const dpr = Math.min(2, window.devicePixelRatio || 1);
  const vp = page.getViewport({ scale });
  const canvas = document.createElement("canvas");
  canvas.width = Math.max(1, Math.floor(vp.width * dpr));
  canvas.height = Math.max(1, Math.floor(vp.height * dpr));
  // 2.1：透明底，让 .px-page 的主题纸色（--r-paper）透出；不再写死 #ffffff。
  // 扫描件会自带整页图像覆盖纸色；纯文字页只画墨迹，背景跟随主题。
  const ctx = canvas.getContext("2d", { alpha: true });
  await page.render({
    canvasContext: ctx,
    viewport: vp,
    transform: dpr !== 1 ? [dpr, 0, 0, dpr, 0, 0] : undefined,
  }).promise;
  if (token !== pxToken) return;
  box.innerHTML = "";
  box.appendChild(canvas);
  box.dataset.painted = "1";
  // 彩页检测：反色 / 深色主题时彩色页保留原色，别把插画翻成负片
  box.dataset.color = pxHasColor(canvas) ? "1" : "0";
  box.classList.toggle("keepcolor", (pxInvertOn() || paperIsDark()) && box.dataset.color === "1");
  await pxTextLayer(box, page, vp, n);
  // 0.2.4：本页高亮按归一化坐标叠加，缩放 / 重排后自动重投影
  pxApplyAnnots(box, n - 1);
}

function pxHasColor(canvas) {
  try {
    const s = document.createElement("canvas");
    s.width = 64;
    s.height = 64;
    const c = s.getContext("2d");
    c.drawImage(canvas, 0, 0, 64, 64);
    const d = c.getImageData(0, 0, 64, 64).data;
    let colored = 0;
    let total = 0;
    for (let i = 0; i < d.length; i += 4) {
      const r = d[i], g = d[i + 1], b = d[i + 2];
      const mx = Math.max(r, g, b), mn = Math.min(r, g, b);
      total++;
      if (mx - mn > 36 && mx > 64) colored++;
    }
    return total > 0 && colored / total > 0.02;
  } catch (e) {
    return false;
  }
}

async function pxTextLayer(box, page, vp, n) {
  const tc = await page.getTextContent();
  const j = pxJoinText(tc.items);
  pdfx.textCache.set(n, j);
  const txt = document.createElement("div");
  txt.className = "txt";
  const frag = document.createDocumentFragment();
  const spans = [];
  tc.items.forEach((it, i) => {
    if (!it.str || !it.str.trim()) return;
    const tx = pxLib.Util.transform(vp.transform, it.transform);
    const fontH = Math.hypot(tx[2], tx[3]);
    if (!(fontH > 0.1)) return;
    const span = document.createElement("span");
    span.textContent = it.str;
    const m = j.marks[i] || { o: 0, len: it.str.length };
    span.dataset.o = String(m.o);
    span.dataset.len = String(m.len);
    span.dataset.w = String((it.width || 0) * vp.scale);
    span.style.left = tx[4].toFixed(2) + "px";
    span.style.top = (tx[5] - fontH).toFixed(2) + "px";
    span.style.fontSize = fontH.toFixed(2) + "px";
    frag.appendChild(span);
    spans.push(span);
  });
  txt.appendChild(frag);
  box.appendChild(txt);
  // 字体宽度和 PDF 量出来的宽度对不上时横向压一下，选中范围才准
  for (const span of spans) {
    const w = parseFloat(span.dataset.w || "0");
    if (!(w > 1)) continue;
    const mw = span.getBoundingClientRect().width;
    if (mw > 1 && Math.abs(w - mw) > 1.5) {
      const k = w / mw;
      if (k > 0.25 && k < 4) span.style.transform = `scaleX(${k.toFixed(3)})`;
    }
  }
  const hits = pdfx.results.filter((r) => r.page === n);
  if (hits.length) {
    const curHit = pdfx.resIdx >= 0 ? pdfx.results[pdfx.resIdx] : null;
    for (const span of spans) {
      const o = +span.dataset.o, l = +span.dataset.len;
      if (hits.some((h) => o < h.at + h.len && h.at < o + l)) span.classList.add("hl");
      if (curHit && curHit.page === n && o < curHit.at + curHit.len && curHit.at < o + l) {
        span.classList.add("cur");
      }
    }
  }
}

// ---- 单页 / 双页
async function pxRenderPaged() {
  const token = ++pxToken;
  const list = $("pxList");
  $("pxStage").classList.remove("cont");
  list.className = "px-list";
  const span = pdfx.mode === "double" ? 2 : 1;
  const nums = [];
  for (let i = 0; i < span; i++) {
    const n = pdfx.page + i;
    if (n <= pdfx.pages) nums.push(n);
  }
  list.innerHTML = "";
  const boxes = [];
  for (const n of nums) {
    const g = await pxPageGeom(n);
    // 0.2.8：双页每页按自身 geom 计算宽度，混合横竖页也等比适配容器
    const w = pxTargetWidth(g, nums.length);
    const box = document.createElement("div");
    box.className = "px-page";
    box.dataset.n = String(n);
    box.style.width = Math.round(w) + "px";
    box.style.height = Math.round((w * g.h) / g.w) + "px";
    pxPlaceholder(box, n);
    list.appendChild(box);
    boxes.push([n, box]);
  }
  pxUpdateChrome();
  for (const [n, box] of boxes) {
    if (token !== pxToken) return;
    await pxPaint(box, n, token);
  }
}

// ---- 连续（虚拟滚动）
async function pxRenderCont() {
  const token = ++pxToken;
  const list = $("pxList");
  $("pxStage").classList.add("cont");
  list.className = "px-list";
  list.innerHTML = "";
  const g1 = await pxPageGeom(1);
  if (token !== pxToken) return;
  const w = pxTargetWidth(g1, 1);
  pdfx.contW = w;
  const frag = document.createDocumentFragment();
  for (let n = 1; n <= pdfx.pages; n++) {
    const box = document.createElement("div");
    box.className = "px-page";
    box.dataset.n = String(n);
    box.style.width = Math.round(w) + "px";
    box.style.height = Math.round((w * g1.h) / g1.w) + "px";
    pxPlaceholder(box, n);
    frag.appendChild(box);
  }
  list.appendChild(frag);
  pxUpdateChrome();
  requestAnimationFrame(() => {
    pxScrollToPage(pdfx.page, false);
    pxContRefresh();
  });
}

function pxContTop(n) {
  const kids = $("pxList").children;
  const box = kids[n - 1];
  if (!box) return 0;
  const stage = $("pxStage");
  return box.getBoundingClientRect().top - stage.getBoundingClientRect().top + stage.scrollTop;
}

function pxContCurPage() {
  const stage = $("pxStage");
  const mid = stage.getBoundingClientRect().top + stage.clientHeight * 0.45;
  const kids = $("pxList").children;
  let best = 1;
  for (let i = 0; i < kids.length; i++) {
    const r = kids[i].getBoundingClientRect();
    if (r.top <= mid) best = i + 1;
    else break;
  }
  return best;
}

function pxContRefresh() {
  if (!pdfx || pdfx.mode !== "cont") return;
  const cur = pxContCurPage();
  if (cur !== pdfx.page) {
    pdfx.page = cur;
    pxUpdateChrome();
    pxSavePosSoon();
  }
  const lo = Math.max(1, cur - 2);
  const hi = Math.min(pdfx.pages, cur + 2);
  const kids = $("pxList").children;
  const token = pxToken;
  for (let n = 1; n <= kids.length; n++) {
    const box = kids[n - 1];
    if (!box) continue;
    if (n < lo || n > hi) {
      if (box.dataset.painted === "1" || box.dataset.busy === "1") {
        delete box.dataset.painted;
        delete box.dataset.busy;
        box.innerHTML = "";
        pxPlaceholder(box, n);
      }
      continue;
    }
    if (box.dataset.painted === "1" || box.dataset.busy === "1") continue;
    box.dataset.busy = "1";
    const page = n;
    pxPaint(box, page, token)
      .then(() => {
        delete box.dataset.busy;
        if (token !== pxToken) return;
        const g = pdfx.dims.get(page);
        if (!g) return;
        const want = Math.round((pdfx.contW * g.h) / g.w);
        if (Math.abs(want - box.offsetHeight) > 2) {
          const before = box.getBoundingClientRect().top;
          box.style.height = want + "px";
          const after = box.getBoundingClientRect().top;
          if (after !== before) $("pxStage").scrollTop += after - before;
        }
      })
      .catch(() => { delete box.dataset.busy; });
  }
}

function pxScrollToPage(n, smooth) {
  if (!pdfx || pdfx.mode !== "cont") return;
  const stage = $("pxStage");
  stage.scrollTo({ top: Math.max(0, pxContTop(n) - 10), behavior: smooth ? "smooth" : "auto" });
}

// ---- 目录
async function pxBuildToc() {
  const box = $("pxToc");
  let outline = null;
  try {
    outline = await pdfx.doc.getOutline();
  } catch (e) {
    outline = null;
  }
  if (!outline || !outline.length) {
    box.innerHTML = '<div class="px-none">这份 PDF 没有内嵌目录</div>';
    pdfx.toc = [];
    return;
  }
  const flat = [];
  const walk = (items, lv) => {
    for (const it of items) {
      flat.push({ title: (it.title || "(无题)").trim(), dest: it.dest, lv, page: 0 });
      if (it.items && it.items.length) walk(it.items, Math.min(4, lv + 1));
    }
  };
  walk(outline, 1);
  // 顺手把目的页解出来，侧栏高亮要用
  for (const it of flat) {
    try {
      let d = it.dest;
      if (typeof d === "string") d = await pdfx.doc.getDestination(d);
      if (!Array.isArray(d)) continue;
      const ref = d[0];
      it.page = (typeof ref === "number" ? ref : await pdfx.doc.getPageIndex(ref)) + 1;
    } catch (e) { /* 个别目的坏了不影响别的 */ }
  }
  pdfx.toc = flat;
  box.innerHTML = "";
  flat.forEach((it) => {
    const b = document.createElement("button");
    const t = document.createElement("span");
    t.textContent = it.title;
    const pg = document.createElement("i");
    pg.textContent = it.page > 0 ? `第 ${it.page} 页` : "";
    b.appendChild(t);
    b.appendChild(pg);
    if (it.lv > 1) b.className = "lv" + it.lv;
    b.onclick = () => { if (it.page > 0) pxGoto(it.page); };
    box.appendChild(b);
  });
}

// ---- 翻页
async function pxGoto(n) {
  if (!pdfx) return;
  const page = Math.max(1, Math.min(pdfx.pages, n | 0 || 1));
  pdfx.page = page;
  if (pdfx.mode === "cont") {
    pxScrollToPage(page, true);
    pxUpdateChrome();
  } else {
    await pxRenderPaged();
  }
  pxSavePosSoon();
}

// 0.2.8 Batch 5C.1：PDF 默认 curl 也用页级覆盖层（克隆当前页 canvas 位图 + 文本层），
// 旧页卷起、新页在下方静止；与 EPUB 同一套 3D 观感。
function buildPdfCurlOverlay(dir) {
  const stage = $("pxStage"), list = $("pxList");
  if (!stage || !list) return null;
  const sr = stage.getBoundingClientRect();
  const kids = [...list.children].filter((el) => el.classList.contains("px-page"));
  const rects = kids.map((el) => ({ el, r: el.getBoundingClientRect() })).filter((x) => x.r.width > 1 && x.r.height > 1);
  if (!rects.length) return null;
  const left = Math.min(...rects.map((x) => x.r.left));
  const top = Math.min(...rects.map((x) => x.r.top));
  const right = Math.max(...rects.map((x) => x.r.right));
  const bottom = Math.max(...rects.map((x) => x.r.bottom));
  const overlay = document.createElement("div");
  overlay.className = "px-turn-overlay";
  const sheet = document.createElement("div");
  sheet.className = "px-turn-sheet" + (rects.length > 1 ? " double" : "") + (dir < 0 ? " curl-back" : "");
  sheet.style.left = (left - sr.left) + "px";
  sheet.style.top = (top - sr.top) + "px";
  sheet.style.width = (right - left) + "px";
  sheet.style.height = (bottom - top) + "px";
  for (const { el, r } of rects) {
    const clone = el.cloneNode(true);
    const srcCv = el.querySelectorAll("canvas");
    const dstCv = clone.querySelectorAll("canvas");
    dstCv.forEach((dc, i) => {
      const sc = srcCv[i];
      if (!sc) return;
      dc.width = sc.width;
      dc.height = sc.height;
      try { dc.getContext("2d").drawImage(sc, 0, 0); } catch (e) {}
    });
    clone.style.position = "absolute";
    clone.style.left = (r.left - left) + "px";
    clone.style.top = (r.top - top) + "px";
    clone.style.width = r.width + "px";
    clone.style.height = r.height + "px";
    clone.style.margin = "0";
    sheet.appendChild(clone);
  }
  const shade = document.createElement("div");
  shade.className = "px-turn-shade";
  sheet.appendChild(shade);
  overlay.appendChild(sheet);
  stage.appendChild(overlay);
  return { overlay, sheet, shade, cols: rects.length };
}

function animatePdfCurlOverlay(cap, dir) {
  const { overlay, sheet, shade } = cap;
  const duration = 480;
  // 0.2.11 第4步：铰链固定在页面区左缘（正向）/ 右缘（反向），整张旧页绕边缘卷起，不再绕 1/3 处
  const s = dir > 0 ? -1 : 1;
  sheet.style.transformOrigin = dir > 0 ? "0% 50%" : "100% 50%";
  const frames = [
    { transform: "rotateY(0deg)", opacity: 1, offset: 0 },
    { transform: `rotateY(${s * 40}deg)`, opacity: .98, offset: 0.35 },
    { transform: `rotateY(${s * 100}deg)`, opacity: .7, offset: 0.72 },
    { transform: `rotateY(${s * 150}deg)`, opacity: 0, offset: 1 },
  ];
  let removed = false;
  const cleanup = () => { if (!removed) { removed = true; overlay.remove(); } };
  const timer = turnSetTimeout(cleanup, duration + 140);
  try {
    const a = sheet.animate(frames, { duration, easing: "cubic-bezier(.3,.05,.22,1)", fill: "forwards", id: "bs-pdf-curl" });
    a.finished.then(() => { turnClearTimeout(timer); cleanup(); }, () => { turnClearTimeout(timer); cleanup(); });
    if (shade && shade.animate) {
      try {
        const sa = shade.animate([{ opacity: 0 }, { opacity: 1, offset: 0.42 }, { opacity: 0 }], { duration: duration * 0.92, easing: "ease-in-out", id: "bs-pdf-curl-shade" });
        sa.finished.catch(() => {});
      } catch (e) {}
    }
    watchTurnPerf(duration);
  } catch (e) { turnClearTimeout(timer); cleanup(); }
}

function pxStep(delta) {
  if (!pdfx) return;
  const step = pdfx.mode === "double" ? 2 : 1;
  // 0.2.8：与 EPUB 共用 turnAnim 五档（none / fade / slide / cover / curl），
  // 尊重 prefers-reduced-motion；动画只作用在 .px-list，页面容器本身 overflow hidden。
  const anim = effectiveTurnAnim();
  const list = $("pxList");
  const stage = $("pxStage");
  if (stage) {
    const old = stage.querySelector(".px-turn-overlay");
    if (old) old.remove();
  }
  if (list && list.getAnimations) {
    try {
      for (const a of list.getAnimations()) if (a.id === "bs-pdf-turn") a.cancel();
    } catch (e) {}
  }
  if (anim === "curl") {
    const dir = delta > 0 ? 1 : -1;
    const cap = buildPdfCurlOverlay(dir);
    pxGoto(pdfx.page + delta * step);
    if (cap) animatePdfCurlOverlay(cap, dir);
    return;
  }
  if (anim !== "none" && list && list.animate) {
    const dx = delta > 0 ? 1 : -1;
    // 0.2.11 第4步：cover / slide 从阅读视口侧缘（整个页面区宽度）开始，不再只挪十几像素
    const vw = stage ? stage.clientWidth : (list.clientWidth || 400);
    let frames, duration, easing = "cubic-bezier(.22,.61,.36,1)";
    if (anim === "fade") {
      frames = [{ opacity: .12 }, { opacity: 1 }];
      duration = 260;
      easing = "ease-out";
    } else if (anim === "cover") {
      frames = [
        { opacity: .92, transform: `translateX(${dx * vw}px)` },
        { opacity: 1, transform: "translateX(0)" },
      ];
      duration = 280;
      easing = "cubic-bezier(.2,.7,.2,1)";
    } else {
      frames = [
        { opacity: .72, transform: `translateX(${dx * vw}px)` },
        { opacity: 1, transform: "translateX(0)" },
      ];
      duration = 300;
    }
    try {
      const a = list.animate(frames, { duration, easing, id: "bs-pdf-turn" });
      a.finished.catch(() => {});
      if (anim !== "fade") watchTurnPerf(duration);
    } catch (e) {}
  }
  pxGoto(pdfx.page + delta * step);
}

async function pxSetMode(mode) {
  if (!pdfx) return;
  pdfx.mode = mode;
  localStorage.setItem("bookshelf.pxMode", mode);
  pxSyncButtons();
  if (mode === "double") {
    // 双页从奇数页起更自然
    if (pdfx.page % 2 === 0) pdfx.page = Math.max(1, pdfx.page - 1);
  }
  if (mode === "cont") await pxRenderCont();
  else await pxRenderPaged();
}

async function pxSetFit(fit) {
  if (!pdfx) return;
  pdfx.fit = fit;
  localStorage.setItem("bookshelf.pxFit", fit);
  pdfx.zoom = 1;
  pxSyncButtons();
  if (pdfx.mode === "cont") await pxRenderCont();
  else await pxRenderPaged();
}

async function pxZoom(delta) {
  if (!pdfx) return;
  const next = Math.max(0.4, Math.min(4, Math.round((pdfx.zoom + delta) * 10) / 10));
  if (next === pdfx.zoom) return;
  pdfx.zoom = next;
  pxSyncButtons();
  if (pdfx.mode === "cont") await pxRenderCont();
  else await pxRenderPaged();
}

function pxToggleInvert() {
  if (!pdfx) return;
  pdfx.invert = !pdfx.invert;
  localStorage.setItem("bookshelf.pxInvert", pdfx.invert ? "1" : "0");
  $("pxStage").classList.toggle("dark", pdfx.invert);
  // 2.1：反色后纸面与墨迹一起翻转（syncPdfPaper 统一算 --r-paper / data-ink），
  // 已 painted 的页无需重绘 canvas，CSS filter 自动跟随 data-ink。
  syncPdfPaper();
  for (const box of $("pxList").children) {
    box.classList.toggle("keepcolor", (pdfx.invert || paperIsDark()) && box.dataset.color === "1");
  }
  pxSyncButtons();
}

function pxSyncButtons() {
  if (!pdfx) return;
  // 0.2.11 第2步：顶栏右侧只保留图标组（与 EPUB 同款三按钮），状态来自同一个 pdfx.mode；
  // 原来的「单页 / 双页 / 连续」文字按钮已删除
  const vm = $("pxViewModes");
  if (vm) for (const b of vm.querySelectorAll("button")) b.classList.toggle("on", b.dataset.mode === pdfx.mode);
  // 0.2.10 收口：适应方式按钮已图标化，状态改为标题 + .on 高亮，不再改按钮文字
  $("pxFit").title = pdfx.fit === "page" ? "整页（F 切换为适应宽度）" : "适应宽度（F 切换为整页）";
  $("pxFit").classList.toggle("on", pdfx.fit === "page");
  $("pxZoom").textContent = Math.round(pdfx.zoom * 100) + "%";
  $("pxInvert").classList.toggle("on", pdfx.invert);
  const sideOn = $("pxSide") && $("pxSide").classList.contains("on");
  $("pxTocBtn").classList.toggle("on", sideOn && pxSideTab === "toc");
  if ($("pxBmBtn")) $("pxBmBtn").classList.toggle("on", sideOn && pxSideTab === "bm");
  if ($("pxNpBtn")) $("pxNpBtn").classList.toggle("on", sideOn && pxSideTab === "np");
  if ($("pxFindBtn")) $("pxFindBtn").classList.toggle("on", sideOn && pxSideTab === "find");
}

function pxUpdateChrome() {
  if (!pdfx) return;
  const span = pdfx.mode === "double" ? 2 : 1;
  const last = Math.min(pdfx.pages, pdfx.page + span - 1);
  $("pxJump").value = String(pdfx.page);
  if ($("pxTotal")) $("pxTotal").textContent = "/ " + pdfx.pages;
  // 0.2.11 第2步：进度条与保存 / 书签用同一个比例（(页码-1)/(总页数-1)，首页 0%、末页 100%）
  const fill = $("pxProgFill");
  if (fill) fill.style.width = `${Math.round(Progress.page(pdfx.page, pdfx.pages).ratio * 100)}%`;
  $("pxPrev").disabled = pdfx.page <= 1;
  $("pxNext").disabled = last >= pdfx.pages;
  // 目录里高亮当前所在条
  const btns = $("pxToc").querySelectorAll("button");
  let cur = -1;
  pdfx.toc.forEach((it, i) => { if (it.page > 0 && it.page <= pdfx.page) cur = i; });
  btns.forEach((b, i) => b.classList.toggle("cur", i === cur));
  // 0.2.8：顶栏中间复用 #pxStatusText 显示当前章节标题（无目录条目时回退总页数）
  const st = $("pxStatusText");
  if (st) {
    const it = cur >= 0 ? pdfx.toc[cur] : null;
    st.textContent = (it && it.title) ? it.title : "PDF";
  }
}

// ---- 0.2.4 PDF 划词：复用 #selBar / addAnnotation，定位信息走 pdf 分支 ----
// 选区矩形按所在 .px-page 宽高归一化到 0..1，多行保存多个矩形。
const PX_LOCATOR_VERSION = 1;
function pxEncodeNote(extra, userNote) {
  // 结构化定位信息写进 note 字段（JSON），不新增数据库列 / Tauri 命令。
  const base = extra && typeof extra === "object" ? extra : {};
  if (userNote) base.userNote = userNote;
  return JSON.stringify(base);
}
function pxDecodeNote(raw) {
  try { const o = JSON.parse(raw || "{}"); return o && typeof o === "object" ? o : {}; }
  catch (e) { return {}; }
}
/// 0.2.7：note 字段兼容读取 —— PDF 摘录把定位元数据 JSON 存在 note 里，
/// 用户可见的笔记在 `userNote`；其余格式 note 就是纯文本。编辑时只改 userNote，
/// 不覆盖定位元数据，也不覆盖摘录原文（text 字段）。
function noteIsPdfMeta(raw) {
  const s = String(raw || "").trim();
  if (!s.startsWith("{")) return false;
  try {
    const o = JSON.parse(s);
    return !!(o && typeof o === "object" && o.locatorType === "pdf");
  } catch (e) { return false; }
}
function noteUserText(raw) {
  if (!noteIsPdfMeta(raw)) return String(raw || "");
  try { return String(pxDecodeNote(raw).userNote || ""); } catch (e) { return ""; }
}
function noteWithUserText(raw, userText) {
  if (!noteIsPdfMeta(raw)) return userText;
  try {
    const o = pxDecodeNote(raw);
    if (userText) o.userNote = userText;
    else delete o.userNote;
    return JSON.stringify(o);
  } catch (e) { return userText; }
}

function pdfSelectionSpot() {
  if (!pdfx) return null;
  const sel = window.getSelection();
  if (!sel || !sel.rangeCount || sel.isCollapsed) return null;
  const text = sel.toString().replace(/\s+/g, " ").trim();
  // 0.2.12 功能4：单字即可触发；纯空白/标点不弹。
  if (!text || !/[\u4e00-\u9fffA-Za-z0-9]/.test(text)) return null;
  const range = sel.getRangeAt(0);
  let node = range.startContainer;
  if (node.nodeType !== 1) node = node.parentElement;
  const pageBox = node && node.closest && node.closest(".px-page");
  if (!pageBox || !$("pxStage").contains(pageBox)) return null;
  const pageIndex = (parseInt(pageBox.dataset.n, 10) || 1) - 1;
  const pr = pageBox.getBoundingClientRect();
  if (!(pr.width > 0 && pr.height > 0)) return null;
  const rects = [];
  for (const rc of range.getClientRects()) {
    if (rc.width < 1 || rc.height < 1) continue;
    rects.push({
      x: +Math.max(0, Math.min(1, (rc.left - pr.left) / pr.width)).toFixed(5),
      y: +Math.max(0, Math.min(1, (rc.top - pr.top) / pr.height)).toFixed(5),
      w: +Math.min(1, rc.width / pr.width).toFixed(5),
      h: +Math.min(1, rc.height / pr.height).toFixed(5),
    });
  }
  if (!rects.length) return null;
  const cache = pdfx.textCache.get(pageIndex + 1) || { text: "" };
  const full = String(cache.text || "");
  const at = full.indexOf(sel.toString().replace(/\s+/g, " ").trim());
  const prefix = at >= 0 ? full.slice(Math.max(0, at - 40), at) : "";
  const suffix = at >= 0 ? full.slice(at + text.length, at + text.length + 40) : "";
  return {
    locatorType: "pdf", bookId: pdfx.key, pageIndex, rects,
    text: text.slice(0, 1200), prefix, suffix,
    ratio: Progress.page(pageIndex + 1, pdfx.pages).ratio,
    chapter: `第 ${pageIndex + 1} 页`, href: `pdf:page=${pageIndex}`,
    locatorVersion: PX_LOCATOR_VERSION,
  };
}

/// 重开 PDF 时按 pageIndex + 归一化 rects 叠加高亮；缩放后按百分比重新投影。
/// 只处理 kind=excerpt 的摘录高亮；普通书签（kind=bookmark）由侧栏列表 / 跳转消费。
function pxApplyAnnots(box, pageIndex) {
  if (!box) return;
  box.querySelectorAll(".px-annot").forEach((n) => n.remove());
  if (!pdfx) return;
  const list = pdfx.annots || [];
  for (const a of list) {
    if (a.kind !== "excerpt") continue;
    const meta = pxDecodeNote(a.note);
    if (meta.locatorType !== "pdf" || meta.pageIndex !== pageIndex) continue;
    const rects = Array.isArray(meta.rects) ? meta.rects : [];
    const color = (meta.color && HLS[meta.color] ? HLS[meta.color].color : a.color) || "#f2c86b";
    for (const r of rects) {
      if (!r || !Number.isFinite(r.x) || !Number.isFinite(r.y)) continue;
      const hl = document.createElement("div");
      hl.className = "px-annot";
      hl.dataset.id = String(a.id);
      hl.style.left = (r.x * 100).toFixed(3) + "%";
      hl.style.top = (r.y * 100).toFixed(3) + "%";
      hl.style.width = (r.w * 100).toFixed(3) + "%";
      hl.style.height = (r.h * 100).toFixed(3) + "%";
      hl.style.background = color;
      box.appendChild(hl);
    }
  }
}

async function pxLoadAnnots(key) {
  if (!pdfx || pdfx.key !== key) return;
  try { pdfx.annots = (await invoke("list_bookmarks", { key })) || []; }
  catch (e) { pdfx.annots = []; }
  for (const box of $("pxList").querySelectorAll(".px-page")) {
    pxApplyAnnots(box, (parseInt(box.dataset.n, 10) || 1) - 1);
  }
  renderPxSideList();
}

// ---- 0.2.7：PDF 侧栏（目录 / 书签 / 笔记） ----
function pxSyncSideTab() {
  const tabs = $("pxSideTabs");
  if (tabs) {
    for (const b of tabs.querySelectorAll("button[data-tab]")) {
      b.classList.toggle("on", b.dataset.tab === pxSideTab);
    }
  }
  const toc = $("pxToc"), list = $("pxSideList"), find = $("pxSideFind");
  if (toc) toc.hidden = pxSideTab !== "toc";
  if (list) list.hidden = pxSideTab === "toc" || pxSideTab === "find";
  if (find) find.hidden = pxSideTab !== "find";
}

function pxOpenSide(tab) {
  if (!pdfx) return;
  const side = $("pxSide");
  const same = side.classList.contains("on") && pxSideTab === tab;
  if (same) {
    if (!canCollapseSidebar()) return;
    side.classList.remove("on");
    pxSyncButtons();
    return;
  }
  pxSideTab = tab;
  side.classList.add("on");
  pxSyncSideTab();
  pxSyncButtons();
  if (tab === "bm" || tab === "np") renderPxSideList();
  else if (tab === "find") {
    const inp = $("pxFindInput");
    if (inp) { inp.focus(); inp.select(); }
  } else if (pdfx.mode !== "cont") pxUpdateChrome();
}

function pxAnnotPage(a) {
  const meta = pxDecodeNote(a && a.note);
  let pi = Number.isFinite(meta.pageIndex) ? meta.pageIndex : -1;
  if (pi < 0) {
    const m = /^pdf:page=(\d+)/.exec(String((a && a.href) || ""));
    if (m) pi = parseInt(m[1], 10);
  }
  if (pi < 0) pi = Math.round((Number(a && a.ratio) || 0) * Math.max(0, ((pdfx && pdfx.pages) || 1) - 1));
  return Math.max(0, pi);
}

let pxNpVisible = [];
let pxNpCur = -1;

function renderPxSideList() {
  const box = $("pxSideList");
  if (!box || !pdfx) return;
  if (pxSideTab !== "bm" && pxSideTab !== "np") return;
  box.innerHTML = "";
  const tab = pxSideTab;
  const prevSelId = tab === "np" && pxNpCur >= 0 && pxNpVisible[pxNpCur] ? pxNpVisible[pxNpCur].id : null;
  if (tab === "bm") {
    const add = document.createElement("button");
    add.className = "px-side-add";
    add.textContent = "＋ 在本页加书签";
    add.onclick = () => addPdfBmHere();
    box.appendChild(add);
  }
  const list = (pdfx.annots || []).filter((a) => (tab === "bm" ? a.kind !== "excerpt" : a.kind === "excerpt"));
  if (!list.length) {
    if (tab === "np") { pxNpVisible = []; pxNpCur = -1; }
    const e = document.createElement("div");
    e.className = "px-side-empty";
    e.textContent = tab === "bm"
      ? "这份 PDF 还没有书签。\n翻到想记的页，点顶栏「★ 书签」或划词条里的「★ 书签」。"
      : "这份 PDF 还没有摘录或笔记。\n选中文字后点高亮色或「✎ 笔记」。";
    box.appendChild(e);
    return;
  }
  const sorted = [...list].sort((a, b) => {
    const d = pxAnnotPage(a) - pxAnnotPage(b);
    if (d) return d;
    return String(a.created_at || "").localeCompare(String(b.created_at || ""));
  });
  // 0.2.8 Batch 5A.2：PDF 笔记页签的上/下一个，索引基于当前排序后的可见笔记
  let syncPxNav = null;
  if (tab === "np") {
    pxNpVisible = sorted;
    pxNpCur = prevSelId != null ? sorted.findIndex((a) => a.id === prevSelId) : -1;
    const nav = document.createElement("div");
    nav.className = "px-side-nav";
    const prevBtn = document.createElement("button");
    prevBtn.type = "button";
    prevBtn.title = "上一个笔记";
    prevBtn.textContent = "↑";
    const idxEl = document.createElement("span");
    const nextBtn = document.createElement("button");
    nextBtn.type = "button";
    nextBtn.title = "下一个笔记";
    nextBtn.textContent = "↓";
    syncPxNav = () => {
      const n = pxNpVisible.length;
      prevBtn.disabled = !n || pxNpCur <= 0;
      nextBtn.disabled = !n || pxNpCur >= n - 1;
      idxEl.textContent = n && pxNpCur >= 0 ? `${pxNpCur + 1}/${n}` : "";
      for (const r of box.querySelectorAll(".px-side-row")) {
        r.classList.toggle("cur", Number(r.dataset.idx) === pxNpCur);
      }
    };
    prevBtn.onclick = (ev) => {
      ev.stopPropagation();
      if (!pxNpVisible.length) return;
      pxNpCur = pxNpCur < 0 ? 0 : Math.max(0, pxNpCur - 1);
      syncPxNav();
      const row = box.querySelector(`.px-side-row[data-idx="${pxNpCur}"]`);
      if (row) row.scrollIntoView({ block: "nearest" });
      pxGoto(pxAnnotPage(pxNpVisible[pxNpCur]) + 1);
    };
    nextBtn.onclick = (ev) => {
      ev.stopPropagation();
      if (!pxNpVisible.length) return;
      pxNpCur = pxNpCur < 0 ? 0 : Math.min(pxNpVisible.length - 1, pxNpCur + 1);
      syncPxNav();
      const row = box.querySelector(`.px-side-row[data-idx="${pxNpCur}"]`);
      if (row) row.scrollIntoView({ block: "nearest" });
      pxGoto(pxAnnotPage(pxNpVisible[pxNpCur]) + 1);
    };
    nav.append(prevBtn, idxEl, nextBtn);
    box.appendChild(nav);
  }
  sorted.forEach((a, idx) => {
    const pi = pxAnnotPage(a);
    const row = document.createElement("div");
    row.className = "px-side-row";
    row.dataset.id = String(a.id);
    row.dataset.idx = String(idx);
    const tx = document.createElement("div");
    tx.className = "tx";
    if (a.kind === "excerpt") {
      const dot = document.createElement("i");
      dot.className = "cdot";
      dot.style.background = (HLS[colorKeyOf(a.color)] || HLS.gold).color;
      tx.appendChild(dot);
    }
    tx.appendChild(document.createTextNode((a.text && String(a.text).trim()) || `第 ${pi + 1} 页`));
    row.appendChild(tx);
    const note = noteUserText(a.note || "").trim();
    if (note) {
      const nt = document.createElement("div");
      nt.className = "nt";
      nt.textContent = note;
      row.appendChild(nt);
    }
    const mt = document.createElement("div");
    mt.className = "mt";
    const ch = (a.chapter || "").trim();
    mt.textContent = [`第 ${pi + 1} 页`, ch && ch !== `第 ${pi + 1} 页` ? ch : "", fmtBmTime(a.created_at)].filter(Boolean).join(" · ");
    row.appendChild(mt);
    // 0.2.8 Batch 5C.5：PDF 笔记项同样统一横排「复制 / 编辑 / 删除」；
    // 复制只取 userNote，不带 PDF locator JSON。
    const ops = document.createElement("div");
    ops.className = "ops";
    const copyBtn = document.createElement("button");
    copyBtn.type = "button";
    copyBtn.textContent = "复制";
    copyBtn.title = "复制笔记内容";
    copyBtn.onclick = async (ev) => {
      ev.stopPropagation();
      const userNote = noteUserText(a.note || "").trim();
      const txt = a.kind === "excerpt" ? userNote : [String(a.text || "").trim(), userNote].filter(Boolean).join("\n");
      if (!txt) { toast("这条没有可复制的笔记内容"); return; }
      const ok = await copyText(txt);
      toast(ok ? "已复制" : "复制失败");
    };
    const edit = document.createElement("button");
    edit.type = "button";
    edit.textContent = "编辑";
    edit.title = "编辑笔记";
    edit.onclick = (ev) => { ev.stopPropagation(); openAnnPop(a, ev.clientX, ev.clientY); };
    const del = document.createElement("button");
    del.type = "button";
    del.className = "danger";
    del.textContent = "删除";
    del.title = "删除";
    del.onclick = async (ev) => {
      ev.stopPropagation();
      try {
        await invoke("delete_bookmark", { key: pdfx.key, id: a.id });
        await pxLoadAnnots(pdfx.key);
        await refreshBmCounts();
        toast("已删除");
      } catch (e) { toast("删除失败：" + e); }
    };
    ops.append(copyBtn, edit, del);
    row.appendChild(ops);
    row.onclick = () => {
      if (tab === "np") { pxNpCur = idx; if (syncPxNav) syncPxNav(); }
      pxGoto(pi + 1);
    };
    box.appendChild(row);
  });
  if (syncPxNav) syncPxNav();
}

let pxSaveTimer = null;
function pxSavePosSoon() {
  if (pxSaveTimer) clearTimeout(pxSaveTimer);
  pxSaveTimer = setTimeout(pxSavePos, 700);
}

async function pxSavePos() {
  pxSaveTimer = null;
  if (!pdfx) return;
  const secs = Math.round((Date.now() - pdfx.openedAt) / 1000);
  try {
    await invoke("save_position", {
      key: pdfx.key,
      href: "page:" + (pdfx.page - 1),
      ratio: Progress.page(pdfx.page, pdfx.pages).ratio,
      index: pdfx.page - 1,
      total: pdfx.pages,
      seconds: secs,
    });
  } catch (e) { /* 进度写不上不影响看 */ }
}

async function closePdf() {
  if (!pdfx) return;
  stopAuto(); // 0.2.5：离开 PDF 立刻停掉共用自动翻页节拍
  await pxSavePos();
  const doc = pdfx.doc;
  pdfx = null;
  pxToken++;
  $("pdfx").hidden = true;
  $("pxList").innerHTML = "";
  if ($("pxSideList")) $("pxSideList").innerHTML = "";
  $("pxSide").classList.remove("on");
  if ($("pxFindInput")) $("pxFindInput").value = "";
  if ($("pxFindList")) $("pxFindList").innerHTML = "";
  if ($("pxFindMeta")) $("pxFindMeta").textContent = "输入关键词后回车";
  if ($("pxFindCount")) $("pxFindCount").textContent = "";
  pxSyncHitButtons();
  pendingPdfSeek = null;
  try { await doc.destroy(); } catch (e) { /* 关了就算了 */ }
  // 独立阅读窗口里看完就关窗；书库窗口里退回书架
  if (READER_MODE) { closeReaderWindow(); return; }
  // 复用阅读器的返回逻辑：清状态、刷新书库、重绘最近打开
  $("back").click();
}

// ---- 搜索
// 把命中片段安全地渲染成「文本节点 + <mark>」，不拼接 innerHTML（N-13）
function appendHighlighted(parent, text, query) {
  const q = String(query || "");
  if (!q) {
    parent.appendChild(document.createTextNode(text));
    return;
  }
  const re = new RegExp(q.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"), "gi");
  let last = 0;
  let m;
  while ((m = re.exec(text))) {
    if (m.index > last) parent.appendChild(document.createTextNode(text.slice(last, m.index)));
    const mark = document.createElement("mark");
    mark.textContent = m[0];
    parent.appendChild(mark);
    last = m.index + m[0].length;
    if (m[0].length === 0) re.lastIndex++;
  }
  if (last < text.length) parent.appendChild(document.createTextNode(text.slice(last)));
}

function pxSyncHitButtons() {
  const has = !!(pdfx && pdfx.results && pdfx.results.length);
  const prev = $("pxFindPrev"), next = $("pxFindNext");
  if (prev) prev.disabled = !has;
  if (next) next.disabled = !has;
}

/// 清掉文本层上的搜索高亮（关闭搜索 / 换词 / 切换书时调用）
function pxClearSearchMarks() {
  const list = $("pxList");
  if (!list) return;
  list.querySelectorAll(".txt span.hl, .txt span.cur").forEach((s) => {
    s.classList.remove("hl");
    s.classList.remove("cur");
  });
}

/// 把当前命中项的 .cur 类同步到已渲染文本层（连续模式不重绘整页时用）
function pxMarkCurHit() {
  if (!pdfx) return;
  const cur = pdfx.resIdx >= 0 ? pdfx.results[pdfx.resIdx] : null;
  const list = $("pxList");
  if (!list) return;
  for (const box of list.querySelectorAll(".px-page")) {
    const n = parseInt(box.dataset.n, 10) || 0;
    for (const span of box.querySelectorAll(".txt span")) {
      const o = +span.dataset.o, l = +span.dataset.len;
      const on = !!(cur && cur.page === n && o < cur.at + cur.len && cur.at < o + l);
      span.classList.toggle("cur", on);
    }
  }
}

async function pxShowHit(i) {
  if (!pdfx || !pdfx.results.length) return;
  const n = pdfx.results.length;
  pdfx.resIdx = ((i % n) + n) % n;
  const r = pdfx.results[pdfx.resIdx];
  const count = $("pxFindCount");
  if (count) count.textContent = `${pdfx.resIdx + 1}/${n} 处`;
  const box = $("pxFindList");
  if (box) for (const b of box.querySelectorAll("button[data-idx]")) b.classList.toggle("cur", +b.dataset.idx === pdfx.resIdx);
  await pxGoto(r.page);
  pxMarkCurHit();
}

async function pxSearch(q) {
  if (!pdfx) return;
  q = (q || "").trim();
  const listBox = $("pxFindList");
  const meta = $("pxFindMeta");
  const count = $("pxFindCount");
  if (!q) {
    pdfx.q = "";
    pdfx.results = [];
    pdfx.resIdx = -1;
    pxClearSearchMarks();
    pxSyncHitButtons();
    if (listBox) listBox.innerHTML = "";
    if (meta) meta.textContent = "输入关键词后回车";
    if (count) count.textContent = "";
    return;
  }
  const needle = q.toLowerCase();
  pdfx.q = q;
  pdfx.results = [];
  pdfx.resIdx = -1;
  pxClearSearchMarks();
  pxSyncHitButtons();
  if (meta) meta.textContent = "搜索中…";
  if (count) count.textContent = "";
  if (listBox) listBox.innerHTML = '<div class="px-side-empty">搜索中…</div>';
  const results = [];
  let textPages = 0;
  for (let n = 1; n <= pdfx.pages; n++) {
    if (pdfx.q !== q) return;
    let text = "";
    try {
      text = await pxPageText(n);
    } catch (e) {
      continue;
    }
    if (String(text || "").trim()) textPages++;
    const hay = text.toLowerCase();
    let from = 0;
    while (results.length < 300) {
      const at = hay.indexOf(needle, from);
      if (at < 0) break;
      results.push({
        page: n,
        at,
        len: q.length,
        snippet: text.slice(Math.max(0, at - 26), at + q.length + 26).replace(/\s+/g, " ").trim(),
      });
      from = at + Math.max(1, needle.length);
    }
    if (n % 25 === 0 && meta) meta.textContent = `搜索中… 已扫到第 ${n} 页`;
    if (results.length >= 300) break;
  }
  if (pdfx.q !== q) return;
  pdfx.results = results;
  pdfx.resIdx = -1;
  // 0.2.7：扫描版 / 纯图片 PDF 没有任何文本层时给出明确提示，不报错
  const noText = results.length === 0 && textPages === 0;
  const emptyMsg = noText ? "该书无文本层，暂不支持搜索" : "没找到";
  if (meta) meta.textContent = results.length ? `找到 ${results.length} 处，点一条跳过去` : emptyMsg;
  if (count) count.textContent = results.length ? `${results.length} 处` : "";
  pxSyncHitButtons();
  if (listBox) {
    listBox.innerHTML = "";
    if (!results.length) {
      const e = document.createElement("div");
      e.className = "px-side-empty";
      e.textContent = emptyMsg;
      listBox.appendChild(e);
    } else {
      results.slice(0, 200).forEach((r, i) => {
        // N-13：片段不再拼 innerHTML，用 DOM 文本节点 + <mark> 构建，天然免疫注入
        const b = document.createElement("button");
        b.dataset.idx = String(i);
        const pg = document.createElement("span");
        pg.className = "pg";
        pg.textContent = `第 ${r.page} 页`;
        b.appendChild(pg);
        appendHighlighted(b, String(r.snippet || ""), q);
        b.onclick = () => {
          pxShowHit(i);
        };
        listBox.appendChild(b);
      });
    }
  }
  if (results.length) pxShowHit(0);
}

// ---- 事件
// 0.2.5：PDF 顶栏按钮全部复用 EPUB 的既有函数，不另开新面板/新详情页。
// i 信息 → 同一 openReaderInfo()（读数用 READER_KEY || curKey，openPdf 里已设 curKey）
if ($("pxRsbInfoBtn")) $("pxRsbInfoBtn").onclick = (ev) => {
  if (ev) ev.stopPropagation();
  if (!$("pdfx") || $("pdfx").hidden) return;
  openReaderInfo();
};
// Aa 设置 → 同一阅读设置面板
if ($("pxSetBtn")) $("pxSetBtn").onclick = () => setRsetOpen(!$("rsetPanel").classList.contains("on"));
// 全屏 → 同一 setWinFull
if ($("pxFullBtn")) $("pxFullBtn").onclick = () => {
  // 0.2.8：独立阅读窗口用 setWinFull（Tauri 窗口全屏）；内嵌阅读窗口复用沉浸全屏
  if (READER_MODE) setWinFull(!winFull);
  else setImmersive(!immers);
};
// 自动翻页 → 复用 EPUB 的 rset.auto 状态；applyRset→syncAutoState→startAuto 统一调度，
// 翻页动作由 autoAdvance 的 PDF 分支完成，不另建计时器。
if ($("pxAutoBtn")) $("pxAutoBtn").onclick = () => {
  rset.auto = !rset.auto;
  applyRset();
};
$("pxPrev").onclick = () => pxStep(-1);
$("pxNext").onclick = () => pxStep(1);
// 0.2.5：PDF 底栏进度条，拖动/点击直接 pxGoto()，与 EPUB #rProg 等价
const pxProg = $("pxProg");
if (pxProg) {
  const pxProgPage = (clientX) => {
    if (!pdfx || !pdfx.pages) return 1;
    const r = pxProg.getBoundingClientRect();
    const f = r.width ? Math.max(0, Math.min(1, (clientX - r.left) / r.width)) : 0;
    return Math.max(1, Math.min(pdfx.pages, Math.round(f * pdfx.pages)));
  };
  pxProg.addEventListener("pointerdown", (ev) => {
    pxProg.classList.add("drag");
    try { pxProg.setPointerCapture(ev.pointerId); } catch (e) {}
    // 0.2.8 Batch 5C.2：拖 PDF 进度条只保持底栏，不调用顶栏 show
    footShow($("pdfx"));
    pxGoto(pxProgPage(ev.clientX));
  });
  pxProg.addEventListener("pointermove", (ev) => {
    if (!pxProg.classList.contains("drag")) return;
    pxGoto(pxProgPage(ev.clientX));
  });
  for (const evt of ["pointerup", "pointercancel"]) pxProg.addEventListener(evt, () => { pxProg.classList.remove("drag"); footArm($("pdfx"), 1200); });
}
// 0.2.11 第2步：M 键 / 图标组共用 —— 单页 → 双页 → 连续 循环
function pxCycleMode() {
  if (!pdfx) return;
  const order = ["single", "double", "cont"];
  pxSetMode(order[(order.indexOf(pdfx.mode) + 1) % order.length]);
}
const pxVM = $("pxViewModes");
if (pxVM) pxVM.addEventListener("click", (ev) => {
  const b = ev.target.closest("button[data-mode]");
  if (b) pxSetMode(b.dataset.mode);
});
$("pxFit").onclick = () => pxSetFit(pdfx.fit === "page" ? "width" : "page");
$("pxZoomIn").onclick = () => pxZoom(0.2);
$("pxZoomOut").onclick = () => pxZoom(-0.2);
$("pxInvert").onclick = pxToggleInvert;
$("pxTocBtn").onclick = () => pxOpenSide("toc");
if ($("pxSideTabs")) $("pxSideTabs").addEventListener("click", (ev) => {
  const b = ev.target.closest("button[data-tab]");
  if (!b || !pdfx) return;
  pxSideTab = b.dataset.tab;
  $("pxSide").classList.add("on");
  pxSyncSideTab();
  pxSyncButtons();
  if (pxSideTab === "bm" || pxSideTab === "np") renderPxSideList();
  else if (pxSideTab === "find") {
    const inp = $("pxFindInput");
    if (inp) { inp.focus(); inp.select(); }
  } else if (pdfx.mode !== "cont") pxUpdateChrome();
});
// 0.2.8 Batch 5A.7：PDF 页码跳转统一校验，Enter/失焦都可跳；非法/空值提示并恢复当前页
function jumpPdfByInput(raw) {
  if (!pdfx) return false;
  const input = $("pxJump");
  const text = String(raw == null ? "" : raw).trim();
  const n = /^\d+$/.test(text) ? parseInt(text, 10) : NaN;
  if (!Number.isFinite(n)) {
    toast(`请输入 1–${pdfx.pages} 的页码`);
    if (input) input.value = String(pdfx.page);
    return false;
  }
  if (n < 1 || n > pdfx.pages) {
    toast(`页码超出范围：1–${pdfx.pages}`);
    if (input) input.value = String(pdfx.page);
    return false;
  }
  if (input) input.value = String(n);
  if (n === pdfx.page) return true;
  pxGoto(n);
  return true;
}
$("pxJump").onchange = () => jumpPdfByInput($("pxJump").value);
$("pxJump").addEventListener("keydown", (e) => {
  if (e.key === "Enter") {
    e.preventDefault();
    if (jumpPdfByInput($("pxJump").value)) $("pxJump").blur();
  } else if (e.key === "Escape") {
    e.preventDefault();
    if (pdfx) $("pxJump").value = String(pdfx.page);
    $("pxJump").blur();
  }
});
// 0.2.8：PDF 搜索统一到左侧栏「搜索」页签（复用 pxSearch 匹配逻辑）
if ($("pxFindInput")) $("pxFindInput").addEventListener("keydown", (e) => {
  if (e.key === "Enter") {
    e.preventDefault();
    const q = $("pxFindInput").value.trim();
    if (pdfx && q && pdfx.q === q && pdfx.results && pdfx.results.length) {
      pxShowHit(pdfx.resIdx + (e.shiftKey ? -1 : 1));
    } else {
      pxSearch(q);
    }
  } else if (e.key === "Escape") {
    e.preventDefault();
    $("pxFindInput").value = "";
    pxSearch("");
  }
});
if ($("pxFindPrev")) $("pxFindPrev").onclick = () => { if (pdfx && pdfx.results.length) pxShowHit(pdfx.resIdx - 1); };
if ($("pxFindNext")) $("pxFindNext").onclick = () => { if (pdfx && pdfx.results.length) pxShowHit(pdfx.resIdx + 1); };
if ($("pxFindClose")) $("pxFindClose").onclick = () => {
  if ($("pxFindInput")) $("pxFindInput").value = "";
  pxSearch("");
};
// 0.2.8：顶栏搜索按钮是唯一搜索入口，打开左侧栏搜索页签并聚焦输入框
const pxOpenSearch = () => {
  if (!pdfx) return;
  const side = $("pxSide");
  if (!side || !side.classList.contains("on") || pxSideTab !== "find") pxOpenSide("find");
  else { pxSyncSideTab(); pxSyncButtons(); }
  const inp = $("pxFindInput");
  if (inp) { inp.focus(); inp.select(); }
};
if ($("pxFindBtn")) $("pxFindBtn").onclick = pxOpenSearch;
// 0.2.8：PDF 侧栏顶部工具行（隐藏 / 阅读设置），与 EPUB 侧栏对齐
if ($("pxSideHideBtn")) $("pxSideHideBtn").onclick = () => {
  if (!canCollapseSidebar()) return;
  const side = $("pxSide");
  if (side) side.classList.remove("on");
  pxSyncButtons();
};
if ($("pxPinBtn")) $("pxPinBtn").onclick = toggleSidebarPin;
if ($("pxSideSetBtn")) $("pxSideSetBtn").onclick = () => setRsetOpen(true);
// 0.2.7：关闭按钮行为与 EPUB 一致（独立窗口关窗，内嵌退回书库）
if ($("pxClose")) $("pxClose").onclick = () => {
  // 0.2.10 收口：与 EPUB 顶栏的关闭一致 —— 独立阅读窗口关窗，内嵌阅读回到书库
  if (READER_MODE) closeReaderWindow();
  else closePdf();
};
// 0.2.10 收口：顶栏窗口控制（最小化 / 最大化还原），复用 Rust 侧已有命令
for (const [id, cmd] of [["rdMin", "minimize_window"], ["pxMin", "minimize_window"], ["rdMax", "toggle_maximize_window"], ["pxMax", "toggle_maximize_window"]]) {
  const el = $(id);
  if (el) el.onclick = () => { invoke(cmd).catch(() => {}); };
}
// 0.2.7：PDF 书签按钮 = 在当前页加书签并展开侧栏书签列表（同一套书签表数据）
if ($("pxBmBtn")) $("pxBmBtn").onclick = async () => {
  if (!pdfx) return;
  const ok = await addPdfBmHere();
  if (!ok) return;
  const side = $("pxSide");
  if (!side.classList.contains("on") || pxSideTab !== "bm") {
    pxSideTab = "bm";
    side.classList.add("on");
    pxSyncSideTab();
    pxSyncButtons();
    renderPxSideList();
  }
};
if ($("pxNpBtn")) $("pxNpBtn").onclick = () => pxOpenSide("np");
// 0.2.5：PDF 点击左右 30% 区域翻页（Readest 式），只绑一次。
// 正在划词 / 点的是按钮或浮层时不翻，避免和选区、高亮点击冲突。
if ($("pxStage") && !$("pxStage").dataset.flipBound) {
  $("pxStage").dataset.flipBound = "1";
  $("pxStage").addEventListener("click", (ev) => {
    if (!pdfx || $("pdfx").hidden) return;
    const t = ev.target;
    // 2.2：header / 按钮 / 链接 / 输入 / 划词条 / 高亮 / 目录面板 / 搜索结果内点击不翻页。
    // 用更精确的排除集：只挡真正的交互元素，不挡书页 canvas / 文本层。
    if (t && t.closest && t.closest("header,button,a,input,textarea,select,#selBar,.px-annot,.px-side,.px-loading")) return;
    const sel = window.getSelection();
    if (sel && !sel.isCollapsed && String(sel).trim()) return; // 划词中，交给划词菜单
    // 2.2：以「点击所在的书页」自身宽度判定 30/70，而不是整个 stage——
    // 书页居中时 stage 两侧留白会让"点书页左侧"落进中间死区（旧 bug）。
    const page = t && t.closest ? t.closest(".px-page") : null;
    const r = (page || $("pxStage")).getBoundingClientRect();
    if (!r.width) return;
    const f = (ev.clientX - r.left) / r.width;
    if (f < 0.3) pxStep(-1);
    else if (f > 0.7) pxStep(1);
  });
  // 0.2.7：PDF 单页 / 双页模式滚轮翻页；连续模式交给页面正常滚动，不冲突
  let pxLastWheel = 0;
  $("pxStage").addEventListener("wheel", (ev) => {
    if (!pdfx || $("pdfx").hidden) return;
    if (pdfx.mode === "cont") return;
    if (!rset.wheel) return;
    const t = ev.target;
    if (t && t.closest && t.closest("input,textarea,select,button,a,#pxSide")) return;
    ev.preventDefault();
    const now = Date.now();
    if (now - pxLastWheel < 420) return;
    if (Math.abs(ev.deltaY) < 15 && Math.abs(ev.deltaX) < 15) return;
    pxLastWheel = now;
    resetAutoClock();
    pxStep(ev.deltaY > 0 || ev.deltaX > 0 ? 1 : -1);
  }, { passive: false });
}
// 0.2.4 PDF 划词：选区监听挂到 #pxStage，复用同一个 #selBar / updateSelBtn
let pxNoTextTipAt = 0;
for (const evt of ["mouseup", "keyup"]) $("pxStage").addEventListener(evt, () => {
  scheduleSelCheck();
  if (evt !== "mouseup" || !pdfx) return;
  const sel = window.getSelection();
  const text = sel && !sel.isCollapsed ? sel.toString().trim() : "";
  if (!text) return;
  const n = pdfx.mode === "cont" ? pxContCurPage() : pdfx.page;
  const cached = pdfx.textCache.get(n);
  // 扫描页：canvas 上虽有选区动作，但该页文本层为空 → 明确提示，不报错
  if ((!cached || !String(cached.text || "").trim()) && Date.now() - pxNoTextTipAt > 2500) {
    pxNoTextTipAt = Date.now();
    toast("该页无文本层，暂不支持划词");
    return;
  }
});
if (document.selection) document.addEventListener("selectionchange", scheduleSelCheck);
// 0.2.12 功能4：CBZ 漫画无文字层，划词时明确提示（节流，避免每次 mouseup 都弹）。
let comicNoTextTipAt = 0;
$("comic") && $("comic").addEventListener("mouseup", () => {
  if (!comic || $("comic").hidden) return;
  const sel = window.getSelection();
  if (sel && !sel.isCollapsed && sel.toString().trim()) return;
  if (Date.now() - comicNoTextTipAt > 2500) {
    comicNoTextTipAt = Date.now();
    toast("漫画页面不支持划词");
  }
});
$("pxStage").addEventListener("mousedown", (ev) => {
  if (!ev.target.closest || !ev.target.closest("#selBar")) hideSelBtn();
});
let pxScrollTick = null;
$("pxStage").addEventListener("scroll", () => {
  hideSelBtn();
  if (!pdfx || pdfx.mode !== "cont") return;
  if (pxScrollTick) return;
  pxScrollTick = requestAnimationFrame(() => {
    pxScrollTick = null;
    pxContRefresh();
  });
}, { passive: true });
// 窗口变了重排一次；连续模式记住当前页
let pxResizeTimer = null;
window.addEventListener("resize", () => {
  if (!pdfx) return;
  if (pxResizeTimer) clearTimeout(pxResizeTimer);
  pxResizeTimer = setTimeout(async () => {
    if (!pdfx) return;
    const page = pdfx.page;
    if (pdfx.mode === "cont") await pxRenderCont();
    else await pxRenderPaged();
    pdfx.page = page;
    if (pdfx.mode === "cont") pxScrollToPage(page, false);
  }, 260);
});
addEventListener("keydown", (e) => {
  if (!pdfx) return;
  const tag = (e.target && e.target.tagName) || "";
  if (tag === "INPUT" || tag === "TEXTAREA") {
    if (e.key === "Escape") { e.target.blur(); }
    return;
  }
  if (e.key === "ArrowLeft" || e.key === "PageUp") { e.preventDefault(); e.stopPropagation(); pxStep(-1); }
  else if (e.key === "ArrowRight" || e.key === "PageDown") { e.preventDefault(); e.stopPropagation(); pxStep(1); }
  else if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); closePdf(); }
  else if (e.key === "m" || e.key === "M") { e.preventDefault(); e.stopPropagation(); pxCycleMode(); }
  else if (e.key === "f" || e.key === "F") { e.preventDefault(); e.stopPropagation(); $("pxFit").click(); }
  else if (e.key === "i" || e.key === "I") { e.preventDefault(); e.stopPropagation(); pxToggleInvert(); }
  else if (e.key === "+" || e.key === "=") { e.preventDefault(); e.stopPropagation(); pxZoom(0.2); }
  else if (e.key === "-" || e.key === "_") { e.preventDefault(); e.stopPropagation(); pxZoom(-0.2); }
  else if (e.key === "t" || e.key === "T") { e.preventDefault(); e.stopPropagation(); $("pxTocBtn").click(); }
}, true);

// 用 Shadow DOM 渲染正文：EPUB 样式只在影子树内生效，不污染界面
const FLOW_CSS = `
    :host { display:block; min-height:100%; }
    .flow { max-width: var(--r-maxw, 780px); margin: 0 auto;
      /* 0.2.10 批次3：滚动模式左右边距消费 --r-ml/--r-mr（此前只有 .chap 固定 6px，
         四向边距里的左右在滚动模式是死变量）。box-sizing:border-box 保证 max-width
         为外框宽，左右 padding 在框内扣，正文不横向溢出。 */
      padding: 0 var(--r-mr, 26px) var(--r-flowpb, 140px) var(--r-ml, 26px);
      box-sizing: border-box; height: var(--r-flowh, auto);
      writing-mode: var(--r-wm, horizontal-tb);
      color: var(--r-ink, #26221c);
      font-family: var(--r-ff, "LXGW WenKai","霞鹜文楷","Noto Serif SC","Source Han Serif SC",serif);
      font-size: var(--r-fs, 17px); font-weight: var(--r-fw, 400); line-height: var(--r-lh, 1.9); letter-spacing: var(--r-ls, 0);
      font-kerning: normal; text-rendering: optimizeLegibility;
      line-break: strict; text-spacing-trim: trim-both; hanging-punctuation: allow-end;
      overflow-wrap: break-word; }
    .chap { content-visibility: auto; contain-intrinsic-size: auto 780px; padding: 0 6px; direction: var(--r-dir, ltr); overflow-x: hidden; }
    /* 竖排下 content-visibility 的固有尺寸按横排算，会撑错列宽，直接关掉 */
    :host([data-v="1"]) .chap { content-visibility: visible; }
    .chap + .chap { margin-top: 2.4em; padding-top: 1.4em; border-top: 1px solid #eee8dc; }
    .chap.shell { color:var(--muted); }
    .chap h1, .chap h2, .chap h3 { line-height:1.45; margin: 1.1em 0 .7em; }
    .chap p { margin: 0 0 var(--r-pg, .85em); text-align: var(--r-align, justify) !important;
      text-indent: var(--r-indent, 2em); }
    .chap img, .chap svg { display: block; max-width: 100%; max-height: 72vh; width: auto;
      height: auto; margin: .9em auto; object-fit: contain; border-radius: 3px; }
    .chap figure { margin: .9em 0; text-align: center; }
    .chap figcaption { font-size: .86em; color: var(--muted); margin-top: .35em; text-indent: 0; }
    .chap, .chap *:not(pre):not(code) { font-family: inherit !important; }
    .chap table { width:100%; table-layout: fixed; border-collapse: collapse; margin: 16px 0; font-size: .93em; display: block; overflow-x: auto; -webkit-overflow-scrolling: touch; }
    .chap th, .chap td { padding: 8px 12px; border: 1px solid var(--line-2, #ddd5c4); text-align: left; vertical-align: top; word-break: break-word; }
    .chap th { background: #f4efe3; font-weight: 600; }
    /* 写笔记后插入的极小标记 */
    .chap sup.nmark { display:inline-block; margin-left:2px; padding:0 2px; font-size:.68em;
      line-height:1.15; color:#b4762a; background:rgba(242,200,107,.22);
      border:1px solid rgba(180,118,42,.45); border-radius:4px; vertical-align:super; cursor:help; }
    .chap pre { background: #f6f2e8; border: 1px solid #e6ddcb; border-radius: 8px;
      padding: .85em 1em; overflow: auto; margin: 1.1em 0; line-height: 1.62; break-inside: avoid; }
    .chap pre code { background: transparent; padding: 0; border-radius: 0; font-size: .88em; }
    .chap :not(pre) > code { background: #f1ebdd; padding: .12em .38em; border-radius: 4px; font-size: .9em; }
    .chap pre, .chap code { font-family: ui-monospace, "Cascadia Mono", Consolas, "Courier New", monospace !important; }
    .chap blockquote { border-left: 3px solid #d9cfb8; margin: 1.1em 0; padding: .25em 0 .25em 1em;
      color: #6b6355; background: #faf7ef; border-radius: 0 6px 6px 0; }
    .chap hr { border: 0; border-top: 1px solid #e6ddcb; margin: 1.8em 0; }
    .chap ul, .chap ol { padding-left: 24px; margin: 8px 0; }
    .chap li { margin: .25em 0; }
    .chap h1 { font-size: 1.45em; }
    .chap h2 { font-size: 1.24em; }
    .broken { color:var(--danger); font-size:13px; }
    .flow .chap:first-child { border-top:0; margin-top:0; }
    ::selection { background: rgba(242,200,107,.38); color: inherit; }
    ::highlight(hl-gold) { background: rgba(242,200,107,var(--r-hla,.45)); }
    ::highlight(hl-green) { background: rgba(169,215,160,var(--r-hla,.45)); }
    ::highlight(hl-blue) { background: rgba(156,199,234,var(--r-hla,.45)); }
    ::highlight(hl-rose) { background: rgba(239,166,176,var(--r-hla,.45)); }
    .bfind { background: var(--r-hl, #ffe08a); border-radius:3px; box-shadow:0 0 0 2px var(--r-hl, #ffe08a); }
    .chap ::selection { background: var(--r-hl, #ffe08a); color: inherit; }
    /* 0.1.75 脚注引用：上标虚线，点击弹气泡；原书样式压不过这里 */
    .chap a.fnref { vertical-align:super; font-size:.72em; line-height:0;
      color:var(--r-link, #9a6b34); text-decoration:none; border-bottom:1px dotted currentColor;
      padding:0 1px; cursor:pointer; }
    .chap a.fnref:hover, .chap a.fnref.on { background:rgba(242,200,107,.34); border-radius:3px; }
    /* 0.2.12 朗读高亮：当前朗读块底色 + 左侧强调条，跟随主题高亮色（浅/深/纸黄通用） */
    .tts-sentence { background: var(--r-hl, #ffe08a); border-radius: 4px;
      box-shadow: -3px 0 0 0 var(--r-link, #9a6b34); }
`;

const PAGE_CSS = `
    :host { display:block; height:100%; position:relative; }
    /* 0.1.86：两张独立纸面 + 中间凹槽。凹槽用阅读器背景色，不再用渐变「挖空」，
       右页即使没内容也保留一张空白纸，不会塌陷。 */
    /* 0.2.10 C1 二修：.paged-viewport 是唯一几何容器 —— 由 measurePaged 写入的数值变量
       （--page-offset-x / --page-safe-top / --page-total-w / --page-content-h）精确定位并裁剪。
       纸面（stage）与文字（flow）都在 viewport 内，邻列文字不可能漏进 host padding 区。 */
    .paged-viewport {
      position:absolute;
      left: var(--page-offset-x, 0px);
      top: var(--page-safe-top, 0px);
      width: var(--page-total-w, 100%);
      height: var(--page-content-h, 100%);
      overflow: hidden;
      box-sizing: border-box;
    }
    /* 0.2.8 Batch 5C.4：纸页填满 viewport，四向边距由 viewport 的 offsetX/safeTop 已在
       外层扣除，纸页与文字严格同框（宽 = totalW，高 = contentH）。 */
    .paged-stage {
      /* 0.2.10 任务A（去纸页）：不再绘制纸张卡片 —— 阅读区是单层，底色统一由
         reader.css 的 .pages 用主题纸色给出，正文容器（.flow）在裁剪区内自适应居中。
         网格与两张 .page 保留在 DOM 里（翻页捕获层会克隆它），但不占位、不绘制。 */
      display:none;
      position:absolute; z-index:0; inset:0;
      width:100%; height:100%;
      grid-template-columns:repeat(var(--r-cols,1), var(--page-column-width, minmax(0,1fr)));
      column-gap:var(--page-column-gap, 28px); pointer-events:none;
      background:var(--r-gap-bg, var(--panel-2, #f1eee6));
    }
    .page { min-width:0; width:100%; height:100%; box-sizing:border-box;
      /* 0.2.10 批次4：显式 width:100% 填满 grid 单元格，米色卡片矩形与文字列所在单元格完全重合，
        杜绝卡片因 grid 默认拉伸行为产生的任何内缩/偏移，纸面外不再露相邻列文字。 */
      background-color:var(--r-paper,#fbf8f1);
      background-image:var(--r-tex-img, none);
      background-position:var(--r-tex-pos, 0 0);
      background-size:var(--r-tex-size, auto);
      background-repeat:repeat;
      border-radius:3px;
      box-shadow:0 1px 2px rgba(20,16,10,.10), 0 8px 20px rgba(20,16,10,.08),
        inset 0 0 0 1px rgba(255,255,255,.10), inset 0 0 18px rgba(20,16,10,.04); }
    /* 0.2.8：双页中缝轻书脊渐变阴影 + 极轻高光压痕（压在纸面之上、正文之下，不遮字） */
    :host([data-cols="2"]) .paged-stage::after {
      content:""; position:absolute; top:0; bottom:0; left:50%;
      width:calc(var(--r-gap, 28px) + 14px); transform:translateX(-50%);
      pointer-events:none; z-index:2;
      background:
        linear-gradient(90deg, rgba(255,255,255,0) 49%, rgba(255,255,255,.12) 50%, rgba(255,255,255,0) 51%),
        linear-gradient(90deg,
          rgba(20,16,10,0) 0%, rgba(20,16,10,.06) 26%,
          rgba(20,16,10,.17) 50%, rgba(20,16,10,.06) 74%, rgba(20,16,10,0) 100%);
    }
    :host([data-cols="1"]) .page-right { display:none; }
    /* 0.2.8：翻页瞬时阴影遮罩（cover / curl 用，动画结束即移除） */
    .turn-shade { position:absolute; z-index:0; pointer-events:none; opacity:0;
      inset:0; border-radius:3px; }
    .turn-shade.cover { background:linear-gradient(90deg, rgba(20,16,10,.20) 0%, rgba(20,16,10,.07) 14%, transparent 32%); }
    .turn-shade.cover.back { background:linear-gradient(270deg, rgba(20,16,10,.20) 0%, rgba(20,16,10,.07) 14%, transparent 32%); }
    .turn-shade.curl { background:linear-gradient(90deg, transparent 38%, rgba(20,16,10,.20) 50%, transparent 62%); }
    .flow { box-sizing:border-box; width:100%; margin:0;
      height:100%; min-height:0;
      position:relative; z-index:1; background:transparent;
      /* 0.2.10 任务A（去纸页）：正文是单层 —— 不留纸内边距，列宽由浏览器按
         「(容器宽 - 中缝) / 列数」自动分配（column-width:auto），容器宽 totalW、中缝、列数
         都是整数，列宽必为整数，与翻页步进 pageW+gap 严格一致。
         上下 padding 为 0：viewport 的 top(=safeTop) 与 height(=contentH) 已扣过顶栏/底栏，
         文字可用高度 = --page-content-h，单一来源。 */
      padding: 0;
      column-width: auto; column-count: var(--r-cols, 2);
      column-gap: var(--r-gap, 28px); column-fill: auto;
      overflow: visible;
      will-change: transform;
      color: var(--r-ink, #26221c);
      font-family: var(--r-ff, "LXGW WenKai","霞鹜文楷","Noto Serif SC","Source Han Serif SC",serif);
      font-size: var(--r-fs, 17px); font-weight: var(--r-fw, 400); line-height: var(--r-lh, 1.9); letter-spacing: var(--r-ls, 0);
      font-kerning: normal; text-rendering: optimizeLegibility;
      line-break: strict; text-spacing-trim: trim-both; hanging-punctuation: allow-end;
      overflow-wrap: break-word; }
    /* 0.2.8 Batch 5C.1：真实翻书 curl 的页级捕获覆盖层。
       0.2.11 第4步：覆盖层改为 position:fixed + 整个阅读视口矩形（#pages，含左右边距与顶/底安全区），
       由 JS 写入 left/top/width/height；卷页铰链在视口左/右缘（JS 写 transform-origin），不再绕正文 1/3。 */
    .turn-overlay {
      position:fixed; left:0; top:0; right:auto; bottom:auto; z-index:5; pointer-events:none; overflow:hidden;
      perspective:1800px; perspective-origin:50% 50%;
    }
    .turn-sheet {
      position:absolute; inset:0; z-index:1; overflow:hidden;
      background:var(--r-paper,#fbf8f1); border-radius:3px;
      transform-origin:0% 50%; transform-style:preserve-3d; backface-visibility:hidden;
      /* 0.2.10 任务A（去纸页）：翻页动画层不再带纸色与阴影，只翻转旧页正文；
         will-change 只挂在覆盖层上，覆盖层在动画结束/下一次翻页/关书时整体移除 */
      background:transparent; box-shadow:none; will-change:transform,opacity;
    }
    /* 0.2.11 任务4：cover 覆盖层 —— sheet 裁在正文视口内；旧页快照静止在下层，新页带主题纸色从侧面盖入 */
    .turn-sheet.cover { transform-origin:50% 50%; background:transparent; box-shadow:none; overflow:hidden; }
    .turn-overlay .turn-clip.turn-under { z-index:1; }
    .turn-overlay .turn-clip.turn-cover {
      position:absolute; left:0; top:0; width:100%; height:100%; overflow:hidden; z-index:2; will-change:transform;
      background-color:var(--r-paper,#fbf8f1); background-image:var(--r-tex-img, none);
      background-position:var(--r-tex-pos, 0 0); background-size:var(--r-tex-size, auto); background-repeat:repeat;
    }
    .turn-cover-edge {
      position:absolute; top:0; bottom:0; left:0; width:28px; z-index:3; pointer-events:none; opacity:.6;
      background:linear-gradient(90deg, rgba(20,16,10,.24), rgba(20,16,10,0));
    }
    .turn-overlay.cover.back .turn-cover-edge {
      left:auto; right:0; background:linear-gradient(270deg, rgba(20,16,10,.24), rgba(20,16,10,0));
    }
    .turn-overlay .turn-bg {
      position:absolute; inset:0 !important; z-index:0; display:grid;
      /* 0.2.10 批次4：与 .paged-stage 同用精确 --page-column-width 与 --page-column-gap，
         翻页捕获层的纸面与正文严格同框，不因 1fr 与显式列宽不一致而产生翻页错位。 */
      grid-template-columns:repeat(var(--r-cols,1), var(--page-column-width, minmax(0,1fr)));
      column-gap:var(--page-column-gap, var(--r-gap,28px)); background:transparent;
    }
    .turn-overlay .turn-clip { position:absolute; overflow:hidden; z-index:1; }
    .turn-overlay .turn-clone {
      position:absolute; left:0; top:0; margin:0 !important; max-width:none !important;
      pointer-events:none; z-index:1;
    }
    .turn-overlay .turn-curl-shade {
      position:absolute; inset:0; z-index:2; pointer-events:none; opacity:0;
      background:linear-gradient(90deg, rgba(20,16,10,0) 0%, rgba(20,16,10,.05) 24%,
        rgba(20,16,10,.20) 33%, rgba(255,255,255,.24) 36%, rgba(20,16,10,.12) 43%,
        rgba(20,16,10,0) 62%);
      background-size:220% 100%; background-repeat:no-repeat;
    }
    .turn-sheet.curl-back .turn-curl-shade {
      background:linear-gradient(270deg, rgba(20,16,10,0) 0%, rgba(20,16,10,.05) 24%,
        rgba(20,16,10,.20) 33%, rgba(255,255,255,.24) 36%, rgba(20,16,10,.12) 43%,
        rgba(20,16,10,0) 62%);
      background-size:220% 100%; background-repeat:no-repeat;
    }
    /* 0.2.8 Batch 5A.8：翻页动画统一由 goPage 的 WAAPI 驱动；清掉残留 [data-turn] CSS transition，
       避免与 WAAPI 叠加或被误当成硬平移来源 */
    @media (prefers-reduced-motion: reduce) {
      .turn-shade { display: none !important; }
      .turn-overlay { display: none !important; }
    }
    .chap { direction: var(--r-dir, ltr); }
    .chap.shell { color:var(--muted); }
    .chap h1, .chap h2, .chap h3 { line-height:1.45; margin: 1.1em 0 .7em; break-after: avoid; }
    .chap p { margin: 0 0 var(--r-pg, .85em); text-align: var(--r-align, justify) !important;
      text-indent: var(--r-indent, 2em); orphans:2; widows:2; }
    .flow img, .flow svg { max-width:100%; height:auto; }
    .chap img, .chap svg { display:block; max-width:100%; max-height:70vh; width:auto;
      height:auto; object-fit:contain; margin:.7em auto .5em; border-radius:3px;
      break-inside: avoid; }
    .chap figure { margin:.8em 0; text-align:center; }
    .chap figcaption { font-size:.86em; color:var(--muted); margin-top:.35em; text-indent:0; }
    .chap, .chap *:not(pre):not(code) { font-family: inherit !important; }
    /* 分页模式不要 display:block / overflow:auto：滚动容器在分栏里是整体块，
       长表格无法跨页拆分，会直接撑破单页；这里只保证固定列宽与自动换行。 */
    .chap table { width:100%; table-layout: fixed; border-collapse: collapse; margin: 16px 0; font-size: .93em; }
    .chap th, .chap td { padding: 8px 12px; border: 1px solid var(--line-2, #ddd5c4); text-align: left; vertical-align: top; word-break: break-word; }
    .chap th { background: #f4efe3; font-weight: 600; }
    /* 写笔记后插入的极小标记 */
    .chap sup.nmark { display:inline-block; margin-left:2px; padding:0 2px; font-size:.68em;
      line-height:1.15; color:#b4762a; background:rgba(242,200,107,.22);
      border:1px solid rgba(180,118,42,.45); border-radius:4px; vertical-align:super; cursor:help; }
    .chap pre { background: #f6f2e8; border: 1px solid #e6ddcb; border-radius: 8px;
      padding: .85em 1em; overflow: auto; margin: 1.1em 0; line-height: 1.62; break-inside: avoid; }
    .chap pre code { background: transparent; padding: 0; border-radius: 0; font-size: .88em; }
    .chap :not(pre) > code { background: #f1ebdd; padding: .12em .38em; border-radius: 4px; font-size: .9em; }
    .chap pre, .chap code { font-family: ui-monospace, "Cascadia Mono", Consolas, "Courier New", monospace !important; }
    .chap blockquote { border-left: 3px solid #d9cfb8; margin: 1.1em 0; padding: .25em 0 .25em 1em;
      color: #6b6355; background: #faf7ef; border-radius: 0 6px 6px 0; }
    .chap hr { border: 0; border-top: 1px solid #e6ddcb; margin: 1.8em 0; }
    .chap ul, .chap ol { padding-left: 24px; margin: 8px 0; }
    .chap li { margin: .25em 0; }
    .chap h1 { font-size: 1.45em; }
    .chap h2 { font-size: 1.24em; }
    .broken { color:var(--danger); font-size:13px; }
    ::selection { background: rgba(242,200,107,.38); color: inherit; }
    ::highlight(hl-gold) { background: rgba(242,200,107,var(--r-hla,.45)); }
    ::highlight(hl-green) { background: rgba(169,215,160,var(--r-hla,.45)); }
    ::highlight(hl-blue) { background: rgba(156,199,234,var(--r-hla,.45)); }
    ::highlight(hl-rose) { background: rgba(239,166,176,var(--r-hla,.45)); }
    .bfind { background: var(--r-hl, #ffe08a); border-radius:3px; box-shadow:0 0 0 2px var(--r-hl, #ffe08a); }
    .chap ::selection { background: var(--r-hl, #ffe08a); color: inherit; }
    /* 0.1.75 脚注引用：上标虚线，点击弹气泡；原书样式压不过这里 */
    .chap a.fnref { vertical-align:super; font-size:.72em; line-height:0;
      color:var(--r-link, #9a6b34); text-decoration:none; border-bottom:1px dotted currentColor;
      padding:0 1px; cursor:pointer; }
    .chap a.fnref:hover, .chap a.fnref.on { background:rgba(242,200,107,.34); border-radius:3px; }
    /* 0.2.12 朗读高亮：当前朗读块底色 + 左侧强调条，跟随主题高亮色（浅/深/纸黄通用） */
    .tts-sentence { background: var(--r-hl, #ffe08a); border-radius: 4px;
      box-shadow: -3px 0 0 0 var(--r-link, #9a6b34); }
`;

function prepareShadow(paged) {
  const host = $("bookHost");
  let root = host.shadowRoot;
  if (!root) root = host.attachShadow({ mode: "open" });
  root.innerHTML = "";
  const base = document.createElement("style");
  base.textContent = paged ? PAGE_CSS : FLOW_CSS;
  root.appendChild(base);
  // 0.2.4：影子树重建后重新挂划词选区监听（用 __selBound 防止重复绑定）
  try { if (typeof bindShadowSelection === "function") bindShadowSelection(); } catch (e) {}
  const seenCss = new Set();
  const addCss = (href) => {
    if (!href || seenCss.has(href)) return;
    seenCss.add(href);
    const link = document.createElement("link");
    link.rel = "stylesheet";
    link.href = href;
    root.appendChild(link);
  };
  return { root, addCss, parser: new DOMParser() };
}

// 0.1.75：把脚注引用标成可点击，并把同章注释源从正文流里收起。
// 跨章引用只打标记（data-fn-ch 为空），点击时再按 id 去 chapters 里找。
function decorateFootnotes(sec, chapterIdx) {
  let n = 0;
  for (const a of Array.from(sec.querySelectorAll("a[href]"))) {
    if (!isFootnoteRef(a)) continue;
    const id = noteIdFromHref(a.getAttribute("href"));
    if (!id) continue;
    const local = sec.querySelector('[id="' + CSS.escape(id) + '"]');
    a.setAttribute("data-fn", id);
    a.setAttribute("data-fn-ch", local ? String(chapterIdx) : "");
    a.setAttribute("role", "button");
    a.setAttribute("tabindex", "0");
    if (!a.getAttribute("title")) a.setAttribute("title", "查看脚注");
    a.classList.add("fnref");
    // 直接绑在元素上：Shadow DOM 的委托在 WebView2 里 retarget 后不稳，
    // makeSection 每次重建都会重新绑定，不会残留旧 handler。
    a.onclick = (ev) => {
      ev.preventDefault();
      ev.stopPropagation();
      openFootnote(a);
    };
    a.onkeydown = (ev) => {
      if (ev.key === "Enter" || ev.key === " ") {
        ev.preventDefault();
        openFootnote(a);
      }
    };
    if (local) {
      // 记下注释源：同章气泡优先从已渲染 DOM 取，不必再解析整章 HTML
      local.setAttribute("data-fn-note", id);
      if (isNoteContainer(local)) local.style.display = "none";
    }
    n++;
  }
  return n;
}

// ---------- 0.1.75 脚注气泡 ----------
function closeFootnote() {
  if (!fnPop) return;
  fnPop.remove();
  fnPop = null;
  if (fnAnchor) {
    fnAnchor.classList.remove("on");
    fnAnchor.removeAttribute("aria-expanded");
  }
  fnAnchor = null;
}

function openFootnote(anchor) {
  if (fnAnchor === anchor && fnPop) { closeFootnote(); return; }
  closeFootnote();
  const id = anchor.getAttribute("data-fn");
  if (!id) return;
  let html = null;
  // 同章注释在 makeSection 里已经收进 DOM，直接取；跨章的才现查 chapters。
  const ci = anchor.getAttribute("data-fn-ch");
  if (ci !== null && ci !== "") {
    const host = $("bookHost").shadowRoot;
    const el = host && host.querySelector('[data-fn-note="' + CSS.escape(id) + '"]');
    if (el) html = el.innerHTML;
  }
  if (!html) {
    for (const c of chapters) {
      html = findNoteInHtml(c.html || "", id);
      if (html) break;
    }
  }
  const box = document.createElement("div");
  box.id = "fnPopover";
  box.className = "fnpop";
  box.setAttribute("role", "dialog");
  box.setAttribute("aria-label", "脚注内容");
  const head = document.createElement("div");
  head.className = "fnpop-h";
  const label = document.createElement("span");
  label.textContent = "脚注";
  const x = document.createElement("button");
  x.type = "button";
  x.className = "fnpop-x";
  x.textContent = "×";
  x.title = "关闭脚注";
  x.onclick = closeFootnote;
  head.appendChild(label);
  head.appendChild(x);
  const body = document.createElement("div");
  body.className = "fnpop-b";
  if (html) {
    body.innerHTML = html;
    body.addEventListener("click", (ev) => {
      const a = ev.target.closest && ev.target.closest("a");
      if (a) ev.preventDefault();
    });
  } else {
    body.textContent = "未找到这条注释的内容。";
  }
  box.appendChild(head);
  box.appendChild(body);
  // 挂在 .reader 内：既跟着阅读窗口显示/隐藏，也能继承阅读器的主题变量
  $("reader").appendChild(box);
  fnPop = box;
  fnAnchor = anchor;
  anchor.classList.add("on");
  anchor.setAttribute("aria-expanded", "true");

  const r = anchor.getBoundingClientRect();
  const bw = box.offsetWidth;
  const bh = box.offsetHeight;
  let left = r.left;
  let top = r.bottom + 8;
  if (left + bw > window.innerWidth - 12) left = window.innerWidth - bw - 12;
  if (left < 12) left = 12;
  if (top + bh > window.innerHeight - 12) top = Math.max(12, r.top - bh - 8);
  box.style.left = Math.round(left) + "px";
  box.style.top = Math.round(top) + "px";
  setTimeout(() => document.addEventListener("click", onFnOutside, { once: true, capture: true }), 0);
}

function onFnOutside(ev) {
  if (!fnPop) return;
  // Shadow DOM 里的点击会 retarget 到 host，contains 判不出来；
  // composedPath 才能看到真正被点的脚注链接，否则「再点一次关闭」会先被这里关掉、
  // 再被 shadow 委托重新打开，看起来像关不掉。
  const path = ev.composedPath ? ev.composedPath() : [ev.target];
  if (path.indexOf(fnPop) >= 0 || (fnAnchor && path.indexOf(fnAnchor) >= 0)) return;
  closeFootnote();
}

document.addEventListener("keydown", (ev) => {
  if (ev.key === "Escape" && fnPop) {
    ev.stopPropagation();
    closeFootnote();
  }
}, true);

// 把一章 HTML 转成 <section>，同时收集该章的样式表
function makeSection(c, i, ctx) {
  const sec = document.createElement("section");
  sec.className = "chap" + (c.shell ? " shell" : "");
  sec.dataset.href = c.href;
  sec.dataset.idx = String(i);
  sec.id = "ch-" + i;
  if (i === 0) sec.dataset.first = "1";
  const contentType = String(c.href || "").startsWith("md:")
    ? "markdown-html"
    : String(c.href || "").startsWith("docx-") ? "docx-html" : "html";
  let doc = null;
  if (contentType === "markdown-html" || contentType === "docx-html") {
    // comrak / docboss 输出受控 HTML；仍使用 EPUB 的 .chap 容器，不增加 iframe。
    sec.innerHTML = c.html || "";
  } else {
    try {
      doc = ctx.parser.parseFromString(c.html, "text/html");
    } catch (e) {}
  }
  if (doc) {
    for (const l of doc.querySelectorAll('link[rel~="stylesheet"]')) ctx.addCss(l.getAttribute("href"));
    for (const s of doc.querySelectorAll("style")) sec.appendChild(document.importNode(s, true));
    const body = doc.body;
    if (body) for (const n of Array.from(body.childNodes)) sec.appendChild(document.importNode(n, true));
    decorateFootnotes(sec, i);
  }
  // 0.1.75：小节 id 必须与 scanSections 的预扫结果一一对应，目录跳转才找得到节点。
  const subDefs = sectionIndex[i] || [];
  Array.from(sec.querySelectorAll("h2,h3,h4,h5,h6")).forEach((h, k) => {
    const def = subDefs[k];
    if (!def) return;
    if (!h.getAttribute("id")) h.setAttribute("id", def.id);
    h.setAttribute("data-sec-id", def.id);
  });
  if (!sec.childNodes.length) {
    const p = document.createElement("p");
    p.textContent = "（本章无内容）";
    sec.appendChild(p);
  }
  return sec;
}

// 连续模式：整书拼成一篇，虚拟滚动
//
// 0.1.71 性能：以前一次性把**所有**章节 DOMParser 解析 + importNode 进 DOM，
// 100 章的书开书要卡 1~3 秒（每章一次 parseFromString）。现在只同步铺「目标章节
// 之前 + 2 章缓冲」，其余按空闲帧每批 8 章追加 —— 首屏立刻可读，滚动时后续章节
// 已经接上；IntersectionObserver 对每批新区块单独 observe。
function buildFlow(list, startIdx = 0) {
  const ctx = prepareShadow(false);
  const flow = document.createElement("div");
  flow.className = "flow";
  ctx.root.appendChild(flow);

  const pages = $("pages");
  obs = new IntersectionObserver(
    (entries) => {
      for (const en of entries) {
        if (!en.isIntersecting) continue;
        if (!curSection || en.intersectionRatio >= 0.01) curSection = en.target;
      }
      if (curSection) markCurrent(curSection.dataset.href);
    },
    { root: pages, rootMargin: "-30% 0px -55% 0px", threshold: [0, 0.2, 0.6] }
  );

  let built = 0;
  const append = (n) => {
    const end = Math.min(list.length, built + n);
    for (let i = built; i < end; i++) {
      const sec = makeSection(list[i], i, ctx);
      flow.appendChild(sec);
      obs.observe(sec);
    }
    built = end;
  };
  const schedule = (fn) =>
    window.requestIdleCallback ? requestIdleCallback(fn, { timeout: 400 }) : setTimeout(fn, 32);

  // 首屏：目标章必须同步铺出来（scrollToHref 要能找到节点），再多给 2 章
  append(Math.max(4, Math.min(list.length, startIdx + 2)));
  curSection = flow.querySelector(".chap");
  pages.onscroll = onPagesScroll;
  applyAnnotHighlights();
  updateReadingProgress();

  const step = () => {
    applyAnnotHighlights();
    if (built >= list.length) return;
    append(8);
    if (built < list.length) schedule(step);
  };
  if (built < list.length) schedule(step);
}

// ---------- R5-03 阅读模式：单页 / 双页 ----------
function isPaged() {
  return rset.mode === "single" || rset.mode === "double";
}

// 0.1.81：文字方向。vertical 用竖排横向滚动；rtl 只改正文文字走向。
function isVertical() {
  return rset.dir === "vertical";
}

/// 连续模式下「读到本节多少」：竖排按横向、横排按纵向，均折成 0~1
function sectionProgress(sec, pages) {
  if (!sec) return 0;
  const box = pages || $("pages");
  const pr = box.getBoundingClientRect();
  if (isVertical()) {
    const span = Math.max(1, sec.offsetWidth - box.clientWidth);
    return Math.min(1, Math.max(0, (sec.getBoundingClientRect().right - pr.right) / span));
  }
  const top = sec.getBoundingClientRect().top - pr.top + box.scrollTop;
  const span = Math.max(1, sec.offsetHeight - box.clientHeight);
  return Math.min(1, Math.max(0, (box.scrollTop - top) / span));
}

let paged = { idx: 0, page: 0, total: 1, step: 0 };
let changingMode = false;
const PAGED_GAP = 28;
function spreadCols() {
  const pages = $("pages");
  return rset.mode === "double" && pages && pages.clientWidth >= 760 ? 2 : 1;
}

function pagedRatio() {
  return paged.total > 1 ? paged.page / (paged.total - 1) : 0;
}

// 单章渲染进分栏容器，横向滚动即翻页
// 0.2.11：locator（{cfi, quote, href}）可选，首次定位优先按 CFI 回到同一句话，失败退回 ratio
function buildPagedChapter(idx, ratio, silent, locator) {
  if (!chapters.length) return;
  closeFootnote();
  if (obs) {
    obs.disconnect();
    obs = null;
  }
  idx = Math.min(chapters.length - 1, Math.max(0, idx));
  paged.idx = idx;
  paged.page = 0;
  const ctx = prepareShadow(true);
  const flow = document.createElement("div");
  flow.className = "flow";
  flow.appendChild(makeSection(chapters[idx], idx, ctx));
  // 双页的两张纸面各自独立；正文仍在同一分栏流中，选区与高亮不被复制。
  // 0.2.10 C1 二修：纸面与正文统一收进 .paged-viewport 内层容器，viewport 由
  // 数值变量（offsetX / safeTop / totalW / contentH）精确定位并裁剪，host 不再用 padding 扣边距。
  const viewport = document.createElement("div");
  viewport.className = "paged-viewport";
  const stage = document.createElement("div");
  stage.className = "paged-stage";
  const leftPage = document.createElement("div");
  leftPage.className = "page page-left";
  const rightPage = document.createElement("div");
  rightPage.className = "page page-right";
  stage.append(leftPage, rightPage);
  viewport.appendChild(stage);
  viewport.appendChild(flow);
  ctx.root.appendChild(viewport);
  $("pages").classList.add("paged");
  $("bookHost").style.height = "100%";
  curSection = ctx.root.querySelector(".chap");
  curHref = chapters[idx].href;
  markCurrent(chapters[idx].href);
  applyAnnotHighlights();

  // 0.2.11：首次定位标记。新窗口第一帧常常还没布局好（宽为 0 → measurePaged 量不出总页数），
  // 以前直接按 total=1 落到第 1 页，之后的「保留当前页」校准又把第 1 页保留下来，
  // 于是「从上次位置继续」失效。现在：布局未就绪就下一帧重试；首次定位完成前，
  // 保留模式也按初始定位（ratio / locator）处理。
  let placed = false;
  let placedAnchor = null;
  const place = (r, preserve, tries = 0) => {
    // 0.2.8 Batch 5A.8：延迟重排不能打断正在播放的翻页动画，也不能把用户已翻到的页重置回初始比例
    if (preserve && pagedTurnRunning()) {
      setTimeout(() => { if (isPaged() && paged.idx === idx) place(r, true); }, 280);
      return;
    }
    if (!flow.clientWidth || !$("bookHost").clientWidth) {
      if (tries < 40) requestAnimationFrame(() => { if (isPaged() && paged.idx === idx) place(r, preserve, tries + 1); });
      return;
    }
    measurePaged();
    const initial = !placed;
    placed = true;
    let target;
    if (initial) {
      // 首次定位：有 locator（CFI / 原文）就记下锚点 Range，之后字体替换、图片加载引起的
      // 重排都回到这句话所在页，而不是保留页码（页码在重排后对应的已是另一段文字）
      target = Math.round((r || 0) * (paged.total - 1));
      if (locator) {
        const anchor = locatorRange(locator);
        const pg = anchor ? pageOfRange(anchor) : null;
        if (pg != null) {
          target = pg;
          placedAnchor = anchor;
        }
      }
    } else {
      const pg = placedAnchor ? pageOfRange(placedAnchor) : null;
      target = pg == null ? Math.min(paged.page, paged.total - 1) : pg;
    }
    goPage(target, true);
  };
  requestAnimationFrame(() => {
    place(ratio, false);
    // 图片陆续加载、字体替换都会改变分栏高度与总页数，稍后再校一次
    setTimeout(() => { if (isPaged() && paged.idx === idx) place(ratio, true); }, 320);
    if (document.fonts && document.fonts.ready) {
      document.fonts.ready.then(() => {
        if (isPaged() && paged.idx === idx) place(ratio, true);
      });
    }
    for (const img of flow.querySelectorAll("img")) {
      if (img.complete) continue;
      img.addEventListener(
        "load",
        () => {
          if (isPaged() && paged.idx === idx) place(ratio, true);
        },
        { once: true }
      );
    }
  });
  if (!silent) {
    $("statusText").textContent = `第 ${idx + 1}/${chapters.length} 章 · ${chapters[idx].title}`;
  }
}

// 0.2.10 C1：把四向边距 / 单双页比例 / 中缝 gap / 顶栏底栏高度作为「数值」喂进分页计算，
// 不再依赖 CSS 布局结果或写死的 padding 间接推算。总可用宽 = host宽 - 左右边距只扣一次。
// 0.2.10 C1 二修：safeTop/Bottom 直接 = 顶栏/底栏 + 边距（不再 max 取大）；contentH = availH；
// 单双页 maxPageW 分离（双页 320–460、单页 520–780），由调用方 getMaxPageW(isDouble) 给出。
function computePagedMetrics({ hostW, hostH, mL, mR, mT, mB, gap, isDouble, topBarH, bottomBarH, maxPageW }) {
  const safeTop = (topBarH || 0) + mT;
  const safeBottom = (bottomBarH || 0) + mB;
  const availW = Math.max(0, hostW - mL - mR);
  const availH = Math.max(0, hostH - safeTop - safeBottom);
  const cols = isDouble ? 2 : 1;
  // 0.2.10 任务A：整像素契约 —— 页宽、中缝、纸内边距都是整数，由此推出的列宽(textW)、
  // 列间距(flowGap)、步进(step) 也全是整数。此前页宽可能带小数，而 column-width /
  // column-gap 各自取整、翻页步进用未取整值，三者每列差一点，长章节翻到后面会累计成偏移。
  const pageGap = isDouble ? Math.round(gap) : 0;
  // 0.2.10 任务B：没有纸张卡片，文字列本身就是一页。
  // 单页 = 页宽设置（560–820，由调用方 getMaxPageW(false) 给出），窄窗口下不超过可用宽；
  // 双页 = 两页总宽最大 1560，窄窗口下铺满可用宽；中缝从可用宽里先扣掉。每页最大 660。
  // 0.2.10 收口：1600×900 窗口实测 host 1252 / 可用宽 1236（正文区两侧外边距由 30 减到 12）/ 中缝 32 / 每页 602。
  let pageW = cols === 2
    ? Math.floor((Math.min(1560, availW) - pageGap) / 2)
    : Math.min(availW, Math.floor(maxPageW));
  // 每列（每页）最宽 660，避免大屏下一行字过长；整体仍由 offsetX 居中
  pageW = Math.max(80, Math.min(660, pageW));
  const totalW = pageW * cols + pageGap * (cols - 1);
  // 整体居中：多余宽度左右各分一半，落在边距之后
  const offsetX = mL + Math.max(0, (availW - totalW) / 2);
  // 去纸页后不再有「纸内边距」：文字列宽 = 页宽，列间距 = 中缝，翻页步进 = 页宽 + 中缝。
  const padX = 0;
  const textW = pageW;
  const flowGap = pageGap;
  return {
    availW, availH, cols, gap: pageGap, pageW, totalW,
    offsetX, safeTop, safeBottom,
    contentH: availH,
    padX, textW, flowGap,
    columnStep: cols * (pageW + pageGap),
  };
}

// 顶栏实际高度：header 在 .reader 网格里是 fixed 覆盖，取它可见时的高度；隐藏时回退变量默认值
function readTopBarH() {
  const head = document.querySelector("#reader header");
  let h = 0;
  if (head && head.getBoundingClientRect().height > 0 && getComputedStyle(head).opacity !== "0") {
    h = head.getBoundingClientRect().height;
  }
  if (h <= 0) h = parseFloat(getComputedStyle(document.documentElement).getPropertyValue("--topbar-h")) || 46;
  return Math.round(h);
}

// 底栏实际高度：.status 在网格文档流内占一行（非 immersive），取实际高度；沉浸/fixed 时回退变量
function readBottomBarH() {
  const st = document.querySelector("#reader .status");
  const rd = $("reader");
  const immers = rd && rd.classList.contains("immers");
  let h = 0;
  if (st && !immers && st.getBoundingClientRect().height > 0) {
    h = st.getBoundingClientRect().height;
  }
  if (h <= 0) h = parseFloat(getComputedStyle(document.documentElement).getPropertyValue("--bottombar-h")) || 28;
  return Math.round(h);
}

// 单页/双页每页最大宽度：0.2.10 任务B 调宽 —— 单页 560–820px（双页分支已不再使用，
// 双页宽度改由 computePagedMetrics 按「总宽最大 1440、每页最大 660」现算）。
// 单页按页宽设置收窄居中，不摊满整屏。
function getMaxPageW(isDouble) {
  const pw = Math.max(320, Number(rset.pagew) || 780);
  if (isDouble) return Math.min(460, Math.max(320, pw || 420));
  return Math.min(820, Math.max(560, pw || 780));
}

function measurePaged() {
  const pages = $("pages");
  const root = $("bookHost").shadowRoot;
  if (!root) return paged.total;
  const flow = root.querySelector(".flow");
  if (!flow) return paged.total;
  const host = $("bookHost");
  if (!host) return paged.total;
  // 隐藏 / 宽度为 0 时量不出列宽，保留上一次结果，等可见后再量
  if (!flow.clientWidth || !host.clientWidth) return paged.total;
  const cols = spreadCols();
  const gap = Math.min(32, Math.max(24, Number(rset.gap) || PAGED_GAP));
  // 四向边距解析成数值（与 applyRset 同一组钳制规则，避免对象引用缓存）
  const mT = Math.min(140, Math.max(0, Number(rset.mT ?? 38) || 0));
  const mB = Math.min(140, Math.max(0, Number(rset.mB ?? 46) || 0));
  const mL = Math.min(140, Math.max(0, Number(rset.mL ?? 26) || 0));
  const mR = Math.min(140, Math.max(0, Number(rset.mR ?? 26) || 0));
  const topBarH = readTopBarH();
  const bottomBarH = readBottomBarH();
  const metrics = computePagedMetrics({
    hostW: host.clientWidth,
    hostH: host.clientHeight,
    mL, mR, mT, mB,
    gap,
    isDouble: cols === 2,
    topBarH,
    bottomBarH,
    maxPageW: getMaxPageW(cols === 2),
  });
  // 把列间隙 / 整幅宽度 / 顶栏底栏高写回 CSS。0.2.10 任务A（去纸页）：列宽不再显式给出
  // （column-width:auto，由容器宽 totalW 与列数自动分配），这里只写列间距 = 中缝。
  flow.style.setProperty("--r-gap", Math.round(metrics.flowGap) + "px");
  // 以下变量供翻页捕获层（.turn-bg 网格）使用；纸张网格本身已不绘制（PAGE_CSS .paged-stage 隐藏）
  host.style.setProperty("--page-column-width", Math.round(metrics.pageW) + "px");
  host.style.setProperty("--page-text-width", Math.round(metrics.textW) + "px");
  host.style.setProperty("--page-column-gap", Math.round(metrics.gap) + "px");
  host.style.setProperty("--page-cols", String(metrics.cols));
  // 顶栏/底栏实际高度写到 #reader，向下继承到 .pages 的 scroll-padding 与 shadow 分栏安全区
  const rd = $("reader");
  if (rd) {
    rd.style.setProperty("--topbar-h", topBarH + "px");
    rd.style.setProperty("--bottombar-h", bottomBarH + "px");
  }
  // 0.2.10 C1 二修：viewport 几何变量全部落盘，供 .paged-viewport 精确定位/裁剪
  host.style.setProperty("--page-offset-x", Math.round(metrics.offsetX) + "px");
  host.style.setProperty("--page-safe-top", Math.round(metrics.safeTop) + "px");
  host.style.setProperty("--page-safe-bottom", Math.round(metrics.safeBottom) + "px");
  host.style.setProperty("--page-content-h", Math.round(metrics.contentH) + "px");
  // 0.2.10 批次3：纸内边距落到变量，供 .flow 左右 padding 消费（文字列在纸张内缩进）
  host.style.setProperty("--page-pad-x", Math.round(metrics.padX) + "px");
  // 纸面网格（.paged-stage）与文字列严格对齐：双页 = 两张纸宽 + 中缝，单页 = 一张纸宽
  host.style.setProperty("--page-total-w", Math.round(metrics.totalW) + "px");
  // 分页步进与总页数：列宽 / 列间隙由上面的数值决定，横向按整幅「纸面 + 中缝」滚动。
  // 步进 = textW + flowGap = (pageW-2padX) + (gap+2padX) = pageW+gap，与纸张步进一致。
  const colW = metrics.pageW;
  const step = metrics.columnStep;
  const sw = flow.scrollWidth;
  // 0.2.10 任务A：列间距 = 中缝 + 2×纸内边距，所以
  // scrollWidth = 列数 × (列宽 + 列间距) - 列间距 + 2×纸内边距 = 列数 × 步进 - 中缝。
  // 因此应补回「中缝」再除以「页宽 + 中缝」。旧写法补的是列间距、除的是「页宽 + 列间距」，
  // 列数多时会算少 1~2 列（实测 12/19/22 列被算成 11/17/20），末尾的页翻不到。
  const ncols = Math.max(1, Math.round((sw + metrics.gap) / (colW + metrics.gap)));
  const total = Math.max(1, Math.ceil(ncols / cols));
  paged.step = step;
  paged.total = total;
  paged.metrics = metrics;
  return total;
}

function pagedTurnRunning() {
  const host = $("bookHost");
  const root = host && host.shadowRoot;
  if (!root) return false;
  if (root.querySelector(".turn-overlay")) return true;
  const flow = root.querySelector(".flow");
  if (!flow || !flow.getAnimations) return false;
  return flow.getAnimations().some((a) => a.id === "bs-turn" && a.playState === "running");
}

// 0.2.8 Batch 5A.8：字号/页宽/边距重排时保留当前页，且等翻页动画播完再瞬移校准，避免动画被取消成硬切
function remeasurePagedPreserve(anchor) {
  if (!isPaged()) return;
  if (pagedTurnRunning()) {
    setTimeout(() => remeasurePagedPreserve(anchor), 280);
    return;
  }
  // 0.2.11：字号 / 页宽 / 边距重排前先记下视野第一句话（由 applyRset 在改样式之前取好传入），
  // 重排后回到这句话所在的页，而不是回到原来的页码（页码在换字号后对应的已是另一段文字）。
  // 没传锚点（窗口 resize 等外部调用）就按当前排版取一个。
  const a = anchor || (curSection ? firstVisibleRange(curSection, viewRect()) : null);
  const p = paged.page;
  measurePaged();
  const pg = a ? pageOfRange(a) : null;
  goPage(pg == null ? Math.min(p, paged.total - 1) : pg, true);
}

const TURN_ANIMS = ["none", "fade", "slide", "cover", "curl"];
// 用户在设置里选的翻页效果（不随运行时降级改变）
function turnAnimOf() {
  const a = rset && rset.turnAnim;
  return TURN_ANIMS.includes(a) ? a : "cover";
}
// 0.2.11 第4步：运行时实际使用的效果。系统「减少动态效果」→ none；本会话检测到掉帧 → cover/curl 退回 slide、slide 退回 none。
let turnPerfFallback = false;
function effectiveTurnAnim() {
  const a = turnAnimOf();
  if (prefersReducedMotion()) return "none";
  if (!turnPerfFallback) return a;
  return a === "slide" ? "none" : a === "none" || a === "fade" ? a : "slide";
}
function prefersReducedMotion() {
  try {
    return !!(window.matchMedia && window.matchMedia("(prefers-reduced-motion: reduce)").matches);
  } catch (e) { return false; }
}
// 翻页动画期间用 rAF 采样帧间隔：连续 3 帧超过 50ms 视为明显掉帧，本会话后续自动降级（只提示一次）
function watchTurnPerf(duration) {
  if (turnPerfFallback || !window.requestAnimationFrame) return;
  let last = 0, slow = 0, elapsed = 0, raf = 0;
  const tick = (t) => {
    if (!last) last = t;
    const dt = t - last; last = t; elapsed += dt;
    slow = dt > 50 ? slow + 1 : 0;
    if (slow >= 3) {
      turnPerfFallback = true;
      console.warn("[turn] 检测到翻页动画掉帧，本会话降级为", effectiveTurnAnim());
      toast("翻页动画出现掉帧，本次已自动降级为更轻的效果");
      updateTurnAnimNote();
      return;
    }
    if (elapsed < duration + 80) raf = requestAnimationFrame(tick);
  };
  raf = requestAnimationFrame(tick);
  turnRafs.add(raf);
}
const turnTimers = new Set();
const turnRafs = new Set();
// 定时器统一登记，关书 / 切章节 / 下一次翻页时一并清掉
function turnSetTimeout(fn, ms) {
  const id = setTimeout(() => { turnTimers.delete(id); fn(); }, ms);
  turnTimers.add(id);
  return id;
}
function turnClearTimeout(id) { if (id) { clearTimeout(id); turnTimers.delete(id); } }
function cancelTurnAnimations(root, flow) {
  try {
    if (root) {
      // 0.2.11 第4步：所有翻页覆盖层 / 遮罩一律清掉（快速连翻不叠层），不依赖固定选择器
      for (const el of root.querySelectorAll(".turn-overlay, .turn-shade")) {
        if (el.getAnimations) for (const a of el.getAnimations()) { try { a.cancel(); } catch (e) {} }
        el.remove();
      }
      const overlay = root.querySelector(".turn-overlay");
      if (overlay) overlay.remove();
    }
    const els = [flow, root && root.querySelector(".paged-stage")];
    for (const el of els) {
      if (!el || !el.getAnimations) continue;
      for (const a of el.getAnimations()) {
        if (a.id === "bs-turn" || a.id === "bs-turn-stage" || a.id === "bs-turn-shade" || a.id === "bs-turn-curl") {
          try { a.cancel(); } catch (e) {}
        }
      }
    }
    for (const id of turnTimers) clearTimeout(id);
    turnTimers.clear();
    for (const id of turnRafs) cancelAnimationFrame(id);
    turnRafs.clear();
  } catch (e) {}
}
// 设置面板「翻页效果」下方的运行时提示：系统减少动态效果 / 本会话掉帧降级，只反映状态不改正选项
function updateTurnAnimNote() {
  const note = $("turnAnimNote");
  if (!note) return;
  const reduced = prefersReducedMotion();
  const text = reduced
    ? "系统已开启「减少动态效果」，翻页动画暂不播放。"
    : turnPerfFallback
      ? `检测到翻页动画掉帧，本次已临时降级为「${{ none: "无", fade: "淡入淡出", slide: "滑动", cover: "覆盖", curl: "卷页" }[effectiveTurnAnim()]}」；重启后恢复。`
      : "";
  note.textContent = text;
  note.hidden = !text;
}
function showTurnShade(root, anim, dir, duration) {
  if (!root || anim !== "cover") return;
  const old = root.querySelector(".turn-shade");
  if (old) old.remove();
  const shade = document.createElement("div");
  shade.className = "turn-shade " + anim + (anim === "cover" && dir < 0 ? " back" : "");
  root.appendChild(shade);
  // 只动 opacity（0.2.11 第4步：翻页动画不再动 background-position 等绘制属性）
  const frames = [{ opacity: 0 }, { opacity: 1, offset: 0.4 }, { opacity: 0 }];
  turnSetTimeout(() => { if (shade.parentNode) shade.remove(); }, duration + 60);
  try {
    const a = shade.animate(frames, { duration, easing: "ease-out", id: "bs-turn-shade" });
    a.finished.then(() => shade.remove(), () => shade.remove());
  } catch (e) { shade.remove(); }
}

// 0.2.11 第4步：翻页覆盖层的坐标系 = 整个阅读视口（#pages：含左右边距与顶/底安全区），
// 不再是 .paged-viewport 正文块。返回视口矩形与正文块在其中的偏移。
function getReaderViewportRect(root) {
  const pages = $("pages");
  const host = $("bookHost");
  const base = pages && pages.clientWidth > 0 ? pages.getBoundingClientRect() : host ? host.getBoundingClientRect() : null;
  if (!base) return null;
  const vp = root && root.querySelector(".paged-viewport");
  const vpr = vp && vp.getBoundingClientRect();
  const m = paged.metrics || {};
  return {
    rect: base,
    // 正文块相对视口的偏移与尺寸（克隆的文字要贴回原位）
    vx: vpr ? vpr.left - base.left : (m.offsetX || 0),
    vy: vpr ? vpr.top - base.top : (m.safeTop || 0),
    vw: vpr ? vpr.width : (m.totalW || 0),
    vh: vpr ? vpr.height : (m.contentH || 0),
  };
}
function makeTurnOverlay(root, dir, cls) {
  const g = getReaderViewportRect(root);
  if (!g) return null;
  const overlay = document.createElement("div");
  overlay.className = "turn-overlay" + (cls ? " " + cls : "") + (dir < 0 ? " back" : "");
  overlay.setAttribute("aria-hidden", "true");
  // position:fixed + 视口矩形：覆盖层从阅读视口左/右缘开始，不受书页边距、居中留白影响
  overlay.style.cssText = `left:${g.rect.left}px;top:${g.rect.top}px;width:${g.rect.width}px;height:${g.rect.height}px`;
  const sheet = document.createElement("div");
  sheet.className = "turn-sheet" + (cls ? " " + cls : "") + (dir < 0 ? " curl-back" : "");
  sheet.style.cssText = "left:0;top:0;width:100%;height:100%";
  overlay.appendChild(sheet);
  root.appendChild(overlay);
  return { overlay, sheet, g };
}
// 克隆 .flow 并平移到第 page 页，裁剪在正文块（.paged-viewport 几何）内
function makeTurnClip(flow, page, g, cls) {
  const clip = document.createElement("div");
  clip.className = "turn-clip " + cls;
  clip.style.left = g.vx + "px";
  clip.style.top = g.vy + "px";
  clip.style.width = g.vw + "px";
  clip.style.height = g.vh + "px";
  const clone = flow.cloneNode(true);
  clone.classList.add("turn-clone");
  clone.removeAttribute("id");
  for (const el of clone.querySelectorAll("[id]")) el.removeAttribute("id");
  clone.style.width = flow.clientWidth + "px";
  clone.style.height = flow.clientHeight + "px";
  clone.style.transform = `translateX(${-page * paged.step}px)`;
  clone.style.transition = "none";
  clone.style.opacity = "1";
  clip.appendChild(clone);
  return clip;
}

// curl（卷页）：旧页克隆铺在正文块，整张 sheet 绕视口边缘（正向左缘 / 反向右缘）卷起。
// 0.2.11 第4步：铰链从「靠左 1/3」改到视口边缘，不再从正文内部开始翻。
function buildCurlOverlay(root, flow, prev, dir) {
  if (!flow || !root) return null;
  const cap = makeTurnOverlay(root, dir, "curl");
  if (!cap) return null;
  const { sheet, g } = cap;
  sheet.appendChild(makeTurnClip(flow, prev, g, "turn-under"));
  const shade = document.createElement("div");
  shade.className = "turn-curl-shade";
  sheet.appendChild(shade);
  return { overlay: cap.overlay, sheet, shade, dir, g };
}

// cover（覆盖）= 旧页快照静止在底层，新页作为带纸色的覆盖层从视口侧缘滑入盖住旧页。
// 0.2.11 第4步：覆盖层 = 整个阅读视口，起点为视口右缘（前进）/ 左缘（后退）。
function buildCoverOverlay(root, flow, prev, next, dir) {
  if (!flow || !root) return null;
  const cap = makeTurnOverlay(root, dir, "cover");
  if (!cap) return null;
  const { sheet, g } = cap;
  sheet.appendChild(makeTurnClip(flow, prev, g, "turn-under"));
  const cover = document.createElement("div");
  cover.className = "turn-clip turn-cover";
  cover.style.cssText = "left:0;top:0;width:100%;height:100%";
  cover.appendChild(makeTurnClip(flow, next, g, "turn-page"));
  const edge = document.createElement("div");
  edge.className = "turn-cover-edge";
  cover.appendChild(edge);
  sheet.appendChild(cover);
  return { overlay: cap.overlay, sheet, cover, edge, dir, g };
}

function animateCoverOverlay(cap) {
  const { overlay, cover, edge, dir, g } = cap;
  const duration = 280;
  const easing = "cubic-bezier(.2,.7,.2,1)";
  let removed = false;
  const cleanup = () => { if (!removed) { removed = true; overlay.remove(); } };
  const timer = turnSetTimeout(cleanup, duration + 140);
  try {
    // 起点 = 视口整宽（右缘 / 左缘），终点 = 原位
    const off = dir > 0 ? g.rect.width : -g.rect.width;
    const a = cover.animate(
      [{ transform: `translateX(${off}px)` }, { transform: "translateX(0px)" }],
      { duration, easing, fill: "forwards", id: "bs-turn-curl" }
    );
    a.finished.then(() => { turnClearTimeout(timer); cleanup(); }, () => { turnClearTimeout(timer); cleanup(); });
    if (edge.animate) {
      const ea = edge.animate([{ opacity: .6 }, { opacity: 0 }], { duration, easing, id: "bs-turn-shade" });
      ea.finished.catch(() => {});
    }
    watchTurnPerf(duration);
  } catch (e) {
    turnClearTimeout(timer);
    cleanup();
  }
}

function animateCurlOverlay(anim) {
  const { overlay, sheet, shade, dir } = anim;
  const duration = 480;
  const easing = "cubic-bezier(.3,.05,.22,1)";
  // 正向（下一页）：铰链在视口左缘，旧页从右向左绕左缘卷起；反向镜像到右缘
  const s = dir > 0 ? -1 : 1;
  sheet.style.transformOrigin = dir > 0 ? "0% 50%" : "100% 50%";
  const frames = [
    { transform: "rotateY(0deg)", opacity: 1, offset: 0 },
    { transform: `rotateY(${s * 40}deg)`, opacity: .98, offset: 0.35 },
    { transform: `rotateY(${s * 100}deg)`, opacity: .7, offset: 0.72 },
    { transform: `rotateY(${s * 150}deg)`, opacity: 0, offset: 1 },
  ];
  let removed = false;
  const cleanup = () => { if (!removed) { removed = true; overlay.remove(); } };
  // 兜底：动画 finished 不触发时也不能残留 overlay
  const timer = turnSetTimeout(cleanup, duration + 140);
  try {
    const a = sheet.animate(frames, { duration, easing, fill: "forwards", id: "bs-turn-curl" });
    a.finished.then(() => { turnClearTimeout(timer); cleanup(); }, () => { turnClearTimeout(timer); cleanup(); });
    if (shade && shade.animate) {
      try {
        const sa = shade.animate([{ opacity: 0 }, { opacity: 1, offset: 0.42 }, { opacity: 0 }], { duration: duration * 0.92, easing: "ease-in-out", id: "bs-turn-shade" });
        sa.finished.catch(() => {});
      } catch (e) {}
    }
    watchTurnPerf(duration);
  } catch (e) {
    turnClearTimeout(timer);
    cleanup();
  }
}

function goPage(p, instant) {
  p = Math.min(paged.total - 1, Math.max(0, p));
  const prev = paged.page;
  if (p !== paged.page) sessPage();
  paged.page = p;
  const root = $("bookHost").shadowRoot;
  const flow = root && root.querySelector(".flow");
  if (flow) {
    const anim = effectiveTurnAnim();
    const baseX = -p * paged.step;
    const base = `translateX(${baseX}px)`;
    const dir = p >= prev ? 1 : -1;
    cancelTurnAnimations(root, flow);
    // 0.2.8：动画统一交给 WAAPI，先清掉 CSS transition 防止叠加
    flow.style.transition = "none";
    if (instant || anim === "none" || p === prev) {
      flow.style.transform = base;
      flow.style.opacity = "";
      flow.style.transformOrigin = "";
    } else if (anim === "cover") {
      // 0.2.11 任务4：覆盖 —— 底层 flow 瞬移到新页，旧页克隆静止在底层，新页覆盖层从阅读视口侧缘滑入盖住旧页
      const cap = buildCoverOverlay(root, flow, prev, p, dir);
      flow.style.transform = base;
      flow.style.opacity = "";
      flow.style.transformOrigin = "";
      if (cap) animateCoverOverlay(cap);
    } else if (anim === "curl") {
      // 0.2.8 Batch 5C.1：页级捕获覆盖层——先捕获旧页，再把底层 flow 瞬移到新页，
      // 旧页在 overlay 内绕视口边缘卷起（0.2.11 第4步：铰链在视口左/右缘，不在正文内部）
      const cap = buildCurlOverlay(root, flow, prev, dir);
      flow.style.transform = base;
      flow.style.opacity = "";
      flow.style.transformOrigin = "";
      if (cap) animateCurlOverlay(cap);
    } else {
      flow.style.transform = base;
      flow.style.opacity = "";
      flow.style.transformOrigin = "";
      let frames, duration, easing = "cubic-bezier(.22,.61,.36,1)";
      if (anim === "fade") {
        frames = [{ opacity: 0.12 }, { opacity: 1 }];
        duration = 260;
        easing = "ease-out";
      } else {
        // slide：新页从阅读视口侧缘（整视口宽）滑入，不再只从 0.28 个翻页步进处开始
        const g = getReaderViewportRect(root);
        const vw = g ? g.rect.width : paged.step;
        frames = [
          { opacity: .72, transform: `translateX(${baseX + dir * vw}px)` },
          { opacity: 1, transform: base },
        ];
        duration = 300;
      }
      if (flow.animate) {
        try {
          const a = flow.animate(frames, { duration, easing, id: "bs-turn" });
          a.finished.catch(() => {});
          if (anim !== "fade") watchTurnPerf(duration);
        } catch (e) {}
      }
    }
  }
  updatePageUi();
  savePagedPosition();
}

function updatePageUi() {
  if (!isPaged()) return;
  $("pgInput").max = String(paged.total);
  $("pgInput").value = String(paged.page + 1);
  $("pgTotal").textContent = `/ ${paged.total}`;
  $("pnav").classList.add("on");
  setRstatTitle(readerChapterTitle(paged.idx));
  updateReadingProgress();
}

function scrollRatio() {
  const sec = curSection;
  if (!sec) return 0;
  return sectionProgress(sec);
}

function updateReadingProgress() {
  if (!chapters.length) {
    $("rProg").style.setProperty("--rp", "0");
    $("pctText").textContent = "0%";
    $("chapLeft").textContent = "";
    if ($("ftLeft")) $("ftLeft").textContent = "";
    if ($("ftPage")) $("ftPage").textContent = "—";
    return;
  }
  let pct = 0;
  let pgNow = 0, pgTot = 0;
  // 0.2.11 第2步：全书比例统一来自进度折算层 —— 重排格式由 locator 反算，改字号 / 切单双页后
  // 同一句话对应同一个比例；locator 暂时取不到时才退回几何比例
  const pr = Progress.now();
  if (isPaged()) {
    const per = Math.max(1, paged.total);
    pct = pr && pr.locatorType === "cfi" && pr.index === paged.idx ? pr.ratio : (paged.idx + (paged.page + 1) / per) / chapters.length;
    const left = Math.max(0, paged.total - paged.page - 1);
    const leftCh = Math.max(0, chapters.length - paged.idx - 1);
    $("chapLeft").textContent = leftCh ? `剩 ${leftCh} 章` : (left ? `最后一章 · 剩 ${left} 页` : "最后一页");
    pgNow = paged.idx * per + paged.page + 1;
    pgTot = chapters.length * per;
  } else {
    const idx = pr && pr.locatorType === "cfi" ? pr.index : Math.max(0, chapters.findIndex((c) => c.href === curHref));
    const ratio = scrollRatio();
    pct = pr ? pr.ratio : (idx + ratio) / chapters.length;
    const leftCh = Math.max(0, chapters.length - idx - 1);
    $("chapLeft").textContent = leftCh ? `剩 ${leftCh} 章` : "最后一章";
    $("pnav").classList.remove("on");
    const pg = $("pages");
    const vertical = isVertical();
    const screens = Math.max(1, Math.round((vertical ? pg.scrollWidth : pg.scrollHeight) / Math.max(1, vertical ? pg.clientWidth : pg.clientHeight)));
    pgTot = screens;
    pgNow = Math.min(screens, Math.max(1, Math.round(pct * screens)));
  }
  pct = Math.min(1, Math.max(0, pct));
  if ($("ftPage")) $("ftPage").textContent = pgTot > 1 ? `第 ${pgNow} / ${pgTot} 页` : "—";
  $("rProg").style.setProperty("--rp", pct.toFixed(4));
  $("pctText").textContent = Math.round(pct * 100) + "%";
  // 剩余页数：分页模式按「本章总页数」外推后面每章，够用且不瞎猜；连续模式按屏数折算
  const ft = $("ftLeft");
  if (ft) {
    if (isPaged()) {
      const per = Math.max(1, paged.total);
      const left = paged.total - paged.page - 1 + Math.max(0, chapters.length - paged.idx - 1) * per;
      const eta = etaText(left);
      ft.textContent = `约剩 ${left} 页${eta ? " · " + eta : ""}`;
    } else {
      const pg = $("pages");
      const screens = Math.max(1, pg.scrollHeight / Math.max(1, pg.clientHeight));
      ft.textContent = etaText((1 - pct) * screens);
    }
  }
  const pane = document.querySelector("#rsb .rsb-pane.on");
  if (pane && (pane.dataset.pane === "bm" || pane.dataset.pane === "np")) markSideCurrent();
  markFindCurrent();
}

// 0.1.79：底栏时钟 + 电量占位。桌面壳读不到电池，先显示 100%，
// App 版（Tauri mobile / 原生壳）接上电量接口后只改 setFtBatt 即可。
function tickFtClock() {
  const el = $("ftClock");
  if (!el) return;
  const d = new Date();
  el.textContent = `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
}
function setFtBatt(pct) {
  const box = $("ftBatt");
  if (!box) return;
  const v = Math.max(0, Math.min(100, Number(pct) || 0));
  const cell = box.querySelector("b");
  const num = box.querySelector("em");
  if (cell) cell.style.width = Math.max(4, v) + "%";
  if (num) num.textContent = Math.round(v) + "%";
  box.classList.toggle("low", v <= 20);
}
tickFtClock();
setInterval(tickFtClock, 30000);
if (navigator.getBattery) {
  navigator.getBattery().then((bt) => {
    const upd = () => setFtBatt(bt.level * 100);
    upd();
    bt.addEventListener("levelchange", upd);
  }).catch(() => setFtBatt(100));
} else {
  setFtBatt(100);
}

let pagedSaveTimer = null;
/// 每页耗时中位数（秒），reading_pace 拉的；0 表示没样本，底栏只显示页数
let paceSec = 0;

function etaText(pages) {
  if (!paceSec || pages <= 0) return "";
  const mins = Math.round((pages * paceSec) / 60);
  if (mins < 1) return "不到 1 分钟";
  if (mins < 60) return `约 ${mins} 分钟`;
  const h = Math.floor(mins / 60), m = mins % 60;
  return `约 ${h} 小时${m ? ` ${m} 分` : ""}`;
}
// 阅读秒数：阅读器开着且页面可见时每秒累加，随下一次保存上报
let readSeconds = 0;

// ---------- R7 B3-01 阅读场次 ----------
// 口径：最后人工操作后 5 分钟内继续计时（空闲截断到 5 分钟）；
// 离开阅读器时最后这一段最多补到「最后操作 + 2 分钟」；每 2 分钟落一次库，崩了最多丢 2 分钟。
const SESS_IDLE = 300;
const SESS_GRACE = 120;
const SESS_FLUSH = 120;
let sess = null;
let sessScrollAcc = 0;

function sessNow() {
  return Math.floor(Date.now() / 1000);
}

function sessStart() {
  if (!curKey) return;
  if (sess && sess.key === curKey) return;
  if (sess) sessFlush(true);
  const t = sessNow();
  sess = { key: curKey, start: t, lastUser: t, secs: 0, pages: 0, auto: false, touched: false };
  sessScrollAcc = 0;
}

function sessTouch() {
  if (!sess) {
    if ($("reader").classList.contains("on") && curKey) sessStart();
    return;
  }
  sess.lastUser = sessNow();
  sess.touched = true;
}

function sessPage() {
  if (sess) sess.pages += 1;
}

function sessFlush(leaving) {
  if (!sess) return;
  const t = sessNow();
  const end = leaving ? Math.max(sess.start, Math.min(t, sess.lastUser + SESS_GRACE)) : t;
  const span = Math.max(0, end - sess.start);
  const seconds = Math.min(sess.secs, span);
  if (span > 0 && (seconds > 0 || sess.pages > 0)) {
    invoke("log_reading_session", {
      key: sess.key,
      start: sess.start,
      end,
      seconds,
      pages: sess.pages,
      auto: !!sess.auto && !sess.touched,
    }).catch(() => {});
  }
  const stillActive = !leaving && t - sess.lastUser <= SESS_IDLE;
  if (stillActive) {
    sess.start = end;
    sess.secs = 0;
    sess.pages = 0;
    sess.auto = false;
    sess.touched = false;
  } else {
    sess = null;
  }
}

setInterval(() => {
  const on = $("reader").classList.contains("on");
  const visible = document.visibilityState === "visible";
  if (on && visible) readSeconds++;
  if (!sess) return;
  const t = sessNow();
  const idle = t - sess.lastUser;
  if (!visible) return sessFlush(true);
  if (idle > SESS_IDLE) {
    sessFlush(true);
    return;
  }
  sess.secs++;
  if (t - sess.start >= SESS_FLUSH) sessFlush(false);
}, 1000);

document.addEventListener("pointerdown", sessTouch, true);
document.addEventListener("keydown", sessTouch, true);
document.addEventListener("wheel", sessTouch, { passive: true, capture: true });
document.addEventListener("visibilitychange", () => {
  if (document.visibilityState !== "visible" && sess) sessFlush(true);
});

// ---------------------------------------------------------------- 0.2.11 第2步：进度折算层
// 顶栏 / 底栏 / 跳转 / 书签 / 保存位置都从这里取进度，不再各自算百分比。统一对象：
//   { locatorType: 'cfi' | 'page' | 'image', locator, displayText, ratio, chapterRatio, index }
// - cfi（EPUB / MOBI / TXT 等重排格式）：locator = 当前视野第一句话的 EPUB CFI；ratio 由它反算
//   （章序号 + 章内字符偏移 / 章长），排版变化（字号 / 单双页 / 边距）后同一句话得到同一个比例，
//   不读取任何存库的 ratio；存库的 ratio 只是这份派生值的快照，供书库列表显示百分比。
// - page（PDF）/ image（CBZ）：固定版式，ratio = (序号-1) / (总数-1)，可稳定保存。
const Progress = {
  // 某个文字点在章节里的字符偏移（与 textMapOf 同一套空白折叠规则）
  charOffset(sec, node, offset) {
    const walker = document.createTreeWalker(sec, NodeFilter.SHOW_TEXT);
    let n, count = 0, lastSpace = true;
    while ((n = walker.nextNode())) {
      const tag = n.parentElement && n.parentElement.tagName;
      if (tag === "SCRIPT" || tag === "STYLE") continue;
      const s = n.nodeValue || "";
      for (let i = 0; i < s.length; i++) {
        if (n === node && i >= offset) return count;
        if (/\s/.test(s[i])) {
          if (!lastSpace && count > 0) { count++; lastSpace = true; }
        } else { count++; lastSpace = false; }
      }
      if (n === node && offset >= s.length) return count;
    }
    return count;
  },
  // 重排格式：由 locator 反算进度；locator 解析不到返回 null，由调用方退回几何比例
  reflow(loc) {
    try {
      if (!loc || !chapters.length) return null;
      const rg = locatorRange(loc);
      if (!rg) return null;
      const node = rg.startContainer;
      let sec = node.nodeType === 1 ? node : node.parentNode;
      while (sec && !(sec.classList && sec.classList.contains("chap"))) sec = sec.parentNode;
      if (!sec) return null;
      const href = sec.dataset.href || loc.href || "";
      const idx = chapters.findIndex((c) => c.href === href);
      if (idx < 0) return null;
      const total = textMapOf(sec).norm.length;
      const offset = node.nodeType === 3 ? rg.startOffset : 0;
      const chapterRatio = total > 0 ? Math.min(1, this.charOffset(sec, node, offset) / total) : 0;
      let ratio = (idx + chapterRatio) / chapters.length;
      // 最后一章的最后一页 / 滚到底：算读完
      const last = idx === chapters.length - 1;
      const pages = $("pages");
      const atEnd = last && (isPaged()
        ? paged.idx === idx && paged.page >= paged.total - 1
        : !!pages && pages.scrollTop + pages.clientHeight >= pages.scrollHeight - 4);
      if (atEnd) ratio = 1;
      return {
        locatorType: "cfi", locator: loc.cfi || "", index: idx, chapterRatio,
        ratio: Math.min(1, Math.max(0, ratio)),
        displayText: `第 ${idx + 1} / ${chapters.length} 章`,
      };
    } catch (e) {
      return null;
    }
  },
  page(page, total) {
    const n = Math.max(1, Number(page) || 1);
    const t = Math.max(1, Number(total) || 1);
    return { locatorType: "page", locator: n, index: 0, chapterRatio: 0, ratio: t > 1 ? (n - 1) / (t - 1) : 0, displayText: `第 ${n} / ${t} 页` };
  },
  image(i, total) {
    const n = Math.max(0, Number(i) || 0);
    const t = Math.max(1, Number(total) || 1);
    return { locatorType: "image", locator: n, index: 0, chapterRatio: 0, ratio: t > 1 ? n / (t - 1) : 0, displayText: `第 ${n + 1} / ${t} 页` };
  },
  // 当前阅读进度：按正在显示的视图分派
  now() {
    try {
      if (typeof comic !== "undefined" && comic && !$("comic").hidden) return this.image(comic.idx, comic.pages.length);
      if (typeof pdfx !== "undefined" && pdfx && !$("pdfx").hidden) return this.page(pdfx.page, pdfx.pages);
      if (curKey && chapters.length) {
        const p = this.reflow(locatorAtView());
        if (p) return p;
        const a = currentAnchor();
        return {
          locatorType: "cfi", locator: "", index: a.idx, chapterRatio: a.ratio,
          ratio: Math.min(1, (a.idx + a.ratio) / chapters.length),
          displayText: `第 ${a.idx + 1} / ${chapters.length} 章`,
        };
      }
    } catch (e) {}
    return null;
  },
};

// ---------------------------------------------------------------- 0.2.11 第2步：格式能力表
// true = 支持；false = 该格式不具备（按钮禁用，title 说明原因）；"later" = 功能后续版本上线。
// 每种视图打开时把格式写进 data-format，再由 applyFormatCaps 统一处理带 data-cap 的按钮。
const FORMAT_CAPS = {
  epub: { toc: true, search: true, bm: true, np: true, highlight: true, translate: true, tts: true },
  mobi: { toc: true, search: true, bm: true, np: true, highlight: false, translate: true, tts: true },
  azw3: { toc: true, search: true, bm: true, np: true, highlight: false, translate: true, tts: true },
  txt: { toc: true, search: true, bm: true, np: true, highlight: true, translate: true, tts: true },
  pdf: { toc: true, search: true, bm: true, np: true, highlight: true, translate: true, tts: false },
  cbz: { toc: false, search: false, bm: false, np: false, highlight: false, translate: false, tts: false },
};
const CAP_REASON = {
  toc: "没有目录",
  search: "没有可搜索的文字层",
  bm: "暂不支持书签",
  np: "暂不支持笔记与摘录",
  highlight: "暂不支持划线摘录",
  translate: "后续版本支持",
  tts: "暂不支持朗读（无文字层）",
};
const FORMAT_LABEL = { epub: "EPUB", mobi: "MOBI", azw3: "AZW3", txt: "TXT", pdf: "PDF", cbz: "漫画" };
function normFormat(f) {
  const s = String(f || "").toLowerCase();
  if (s === "azw" || s === "prc") return "azw3";
  return FORMAT_CAPS[s] ? s : "epub";
}
function activeShell() {
  if (typeof comic !== "undefined" && comic && !$("comic").hidden) return $("comic");
  if (typeof pdfx !== "undefined" && pdfx && !$("pdfx").hidden) return $("pdfx");
  return $("reader");
}
function capOf(name) {
  const host = activeShell();
  const caps = (host && FORMAT_CAPS[host.dataset.format]) || FORMAT_CAPS.epub;
  return caps[name];
}
let capToastAt = 0;
function capToast(name) {
  const now = Date.now();
  if (now - capToastAt < 2500) return;
  capToastAt = now;
  const host = activeShell();
  toast(`${(host && FORMAT_LABEL[host.dataset.format]) || "当前格式"}：${CAP_REASON[name] || "暂不支持此功能"}`);
}
function applyFormatCaps(host) {
  if (!host) return;
  const fmt = host.dataset.format || "epub";
  const caps = FORMAT_CAPS[fmt] || FORMAT_CAPS.epub;
  const label = FORMAT_LABEL[fmt] || String(fmt).toUpperCase();
  for (const b of host.querySelectorAll("button[data-cap]")) {
    const cap = caps[b.dataset.cap];
    if (!b.dataset.title) b.dataset.title = b.title;
    const base = b.dataset.title;
    const reason = cap === "later" ? CAP_REASON[b.dataset.cap] : `${label} ${CAP_REASON[b.dataset.cap]}`;
    if (cap === false || cap === "later") {
      b.setAttribute("aria-disabled", "true");
      b.title = base.includes(reason) ? base : `${base}（${reason}）`;
    } else {
      b.removeAttribute("aria-disabled");
      b.title = base;
    }
  }
}

// R5-05：位置 + 进度一起上报，index/total 用来算整本百分比
// 0.2.11：同时带上当前页第一句话的 CFI 与原文（见下方 CFI 定位），Rust 校验后存进 locator_json
function posArgs(href, ratio) {
  const idx = Math.max(0, chapters.findIndex((c) => c.href === href));
  // 0.2.11 第2步：章内比例由 locator 反算（进度折算层），传入的几何比例只做兜底
  const pr = Progress.now();
  if (pr && pr.locatorType === "cfi" && pr.index === idx && chapters[idx] && chapters[idx].href === href) ratio = pr.chapterRatio;
  const seconds = readSeconds;
  readSeconds = 0;
  const loc = chapters.length ? locatorAtView() : null;
  const same = loc && loc.href === href;
  return {
    key: curKey, href, ratio, index: idx, total: chapters.length, seconds,
    cfi: same ? loc.cfi : null, quote: same ? loc.quote : null,
  };
}

// ---------------------------------------------------------------- 0.2.11 CFI：章内文字点定位
// 阅读位置以前只存「章节 href + 章内比例」，换字号 / 单双页后同一个比例对应的文字会漂移。
// 现在额外记下当前页第一句话的 EPUB CFI（章序号 + 元素路径 + 文字偏移，格式与 Rust
// cfi.rs 一致）和那句话原文；恢复时优先按 CFI 找回同一句话，找不到再按原文搜一次，
// 还找不到才退回旧的「章节 + 比例」，任何一步失败都不会白屏 / 卡死。
// 路径约定：epubcfi(/6/<2*章序号+2>!/4/2<从 body 到文字节点的步骤>/1:<字符偏移>)
//   元素步 = 2*k+2（第 k 个元素子节点），文字步 = 2*k+1（第 k 个文字子节点）。

function cfiFromPoint(sec, node, offset) {
  try {
    const idx = Number(sec && sec.dataset.idx);
    if (!sec || !(idx >= 0) || !node || node.nodeType !== 3) return null;
    const steps = [];
    let n = node;
    while (n && n !== sec) {
      const parent = n.parentNode;
      if (!parent) return null;
      if (n.nodeType === 3) {
        let k = 0;
        for (const c of parent.childNodes) { if (c === n) break; if (c.nodeType === 3) k++; }
        steps.push("/" + (2 * k + 1));
      } else if (n.nodeType === 1) {
        let k = 0;
        for (const c of parent.children) { if (c === n) break; k++; }
        if (k >= parent.children.length) return null;
        steps.push("/" + (2 * k + 2));
      } else {
        return null;
      }
      n = parent;
    }
    const off = Math.max(0, Math.min(node.data.length, offset | 0));
    return `epubcfi(/6/${2 * idx + 2}!/4/2${steps.reverse().join("")}:${off})`;
  } catch (e) {
    return null;
  }
}

const CFI_RE = /^epubcfi\(\/6\/(\d+)!\/4\/2((?:\/\d+(?::\d+)?)*)\)$/;
function resolveCfi(sec, cfi) {
  try {
    const m = CFI_RE.exec(String(cfi || ""));
    if (!m || !sec) return null;
    const want = Number(m[1]) / 2 - 1;
    if (Number(sec.dataset.idx) !== want) return null;
    const steps = m[2] ? m[2].slice(1).split("/").map((s) => s.split(":").map(Number)) : [];
    let node = sec;
    let off = 0;
    for (const [n, o] of steps) {
      if (n % 2 === 0) {
        const el = node.children[(n - 2) / 2];
        if (!el) return null;
        node = el;
      } else {
        const tn = Array.from(node.childNodes).filter((c) => c.nodeType === 3)[(n - 1) / 2];
        if (!tn) return null;
        node = tn;
        off = o || 0;
      }
    }
    const range = document.createRange();
    if (node.nodeType === 1) {
      const walker = document.createTreeWalker(node, NodeFilter.SHOW_TEXT);
      let t;
      while ((t = walker.nextNode())) { if (/\S/.test(t.data)) { node = t; break; } }
      if (node.nodeType === 1) return null;
      off = 0;
    }
    off = Math.max(0, Math.min(node.data.length - 1, off));
    range.setStart(node, off);
    range.setEnd(node, off + 1);
    return range;
  } catch (e) {
    return null;
  }
}

// CFI 路径在 DOM 里找不到时，按当时记下的那句话原文再找一次（空白差异容忍）
function findQuote(sec, quote) {
  try {
    const q = String(quote || "").trim();
    if (!sec || q.length < 6) return null;
    const walker = document.createTreeWalker(sec, NodeFilter.SHOW_TEXT);
    const nodes = [];
    const starts = [];
    let all = "";
    let t;
    while ((t = walker.nextNode())) { starts.push(all.length); all += t.data; nodes.push(t); }
    const esc = (s) => s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    const re = new RegExp(q.split(/\s+/).map(esc).join("\\s+"));
    const hit = all.search(re);
    if (hit < 0) return null;
    let i = nodes.length - 1;
    while (i > 0 && starts[i] > hit) i--;
    const range = document.createRange();
    range.setStart(nodes[i], hit - starts[i]);
    range.setEnd(nodes[i], hit - starts[i] + 1);
    return range;
  } catch (e) {
    return null;
  }
}

// 视野（分页：当前纸面；滚动：阅读区）内第一处可见文字的 Range
function firstVisibleRange(sec, r) {
  const walker = document.createTreeWalker(sec, NodeFilter.SHOW_TEXT);
  const range = document.createRange();
  const inside = (b) => b.right > r.left + 1 && b.left < r.right - 1 && b.bottom > r.top + 1 && b.top < r.bottom - 1;
  let node;
  while ((node = walker.nextNode())) {
    const len = node.data.length;
    if (!len || !/\S/.test(node.data)) continue;
    range.setStart(node, 0);
    range.setEnd(node, len);
    const box = range.getBoundingClientRect();
    if (!box.width && !box.height) continue;
    if (!inside(box)) continue;
    for (let i = 0; i < len; i++) {
      range.setStart(node, i);
      range.setEnd(node, i + 1);
      const c = range.getBoundingClientRect();
      if ((c.width || c.height) && inside(c)) return range;
    }
  }
  return null;
}

function viewRect() {
  const root = $("bookHost") && $("bookHost").shadowRoot;
  const vp = isPaged() && root && root.querySelector(".paged-viewport");
  return (vp || $("pages")).getBoundingClientRect();
}

// 当前视野第一句话的定位信息；PDF / 漫画 / 还没渲染正文时返回 null
// rect 可选：只看阅读区的某个子区域（双页切单页时用右半页）
function locatorAtView(rect) {
  try {
    if (!curKey || (pdfx && !$("pdfx").hidden) || !$("bookHost")) return null;
    const sec = curSection;
    if (!sec || !sec.isConnected || !chapters.length) return null;
    const range = firstVisibleRange(sec, rect || viewRect());
    if (!range || range.startContainer.nodeType !== 3) return null;
    const node = range.startContainer;
    const off = range.startOffset;
    const cfi = cfiFromPoint(sec, node, off);
    if (!cfi) return null;
    const quote = node.data.slice(Math.max(0, off - 16), off + 32).replace(/\s+/g, " ").trim();
    return { cfi, quote, href: sec.dataset.href };
  } catch (e) {
    return null;
  }
}

// 把保存的 locator（cfi / quote / href）解析回当前 DOM 里的 Range；三步都失败返回 null
function locatorRange(locator) {
  try {
    if (!locator || typeof locator !== "object") return null;
    const root = $("bookHost") && $("bookHost").shadowRoot;
    const href = locator.href || (isPaged() ? (chapters[paged.idx] || {}).href : curHref);
    const sec = root && href && root.querySelector(`.chap[data-href="${CSS.escape(String(href))}"]`);
    if (!sec) return null;
    return (locator.cfi && resolveCfi(sec, locator.cfi)) || findQuote(sec, locator.quote) || null;
  } catch (e) {
    return null;
  }
}

// 分页：某个 Range 落在第几页（按文字列几何算，与 measurePaged 同一套数值）
function pageOfRange(range) {
  const root = $("bookHost") && $("bookHost").shadowRoot;
  const flow = root && root.querySelector(".flow");
  const m = paged.metrics;
  if (!flow || !m) return null;
  const prev = flow.style.transform;
  flow.style.transform = "translateX(0)";
  const fr = flow.getBoundingClientRect();
  const rr = range.getBoundingClientRect();
  flow.style.transform = prev;
  if (!fr.width) return null;
  const col = Math.max(0, Math.floor((rr.left - fr.left + 1) / (m.pageW + m.gap)));
  return Math.min(paged.total - 1, Math.floor(col / m.cols));
}

// 连续滚动：把 locator 指向的那句话滚到视野上方；成功返回 true，失败由调用方退回比例
function seekToLocator(locator) {
  const range = locatorRange(locator);
  if (!range) return false;
  const pages = $("pages");
  const rr = range.getBoundingClientRect();
  const pr = pages.getBoundingClientRect();
  if (isVertical()) {
    pages.scrollLeft += rr.right - (pr.right - 40);
  } else {
    pages.scrollTop += rr.top - pr.top - 16;
  }
  const sec = (function (n) { while (n && n !== document) { if (n.classList && n.classList.contains("chap")) return n; n = n.parentNode; } return null; })(range.startContainer.nodeType === 1 ? range.startContainer : range.startContainer.parentNode);
  if (sec && sec.dataset.href) {
    curSection = sec;
    curHref = sec.dataset.href;
    markCurrent(curHref);
  }
  pendingSeek = null;
  return true;
}

function savePagedPosition() {
  if (!curKey || !isPaged()) return;
  clearTimeout(pagedSaveTimer);
  pagedSaveTimer = setTimeout(() => {
    invoke("save_position", posArgs(curHref, pagedRatio())).catch((e) => console.warn("进度保存失败", e));
  }, 700);
}

function turnPage(dir) {
  if (!isPaged() || !chapters.length) return;
  if (dir > 0 && paged.page >= paged.total - 1) {
    if (paged.idx + 1 < chapters.length) buildPagedChapter(paged.idx + 1, 0);
    return;
  }
  if (dir < 0 && paged.page <= 0) {
    if (paged.idx > 0) buildPagedChapter(paged.idx - 1, 1);
    return;
  }
  goPage(paged.page + dir, false);
}

// 0.1.72 补全：临时锚点书签 —— 只存内存、不写库，适合「回头看一眼」。
let tempAnchor = null;
function markTempAnchor() {
  if (!curKey || !chapters.length) return;
  const a = currentAnchor();
  tempAnchor = { key: curKey, idx: a.idx, ratio: a.ratio };
  toast("已打临时锚点 · Shift+R 回跳");
}
function backTempAnchor() {
  if (!tempAnchor || tempAnchor.key !== curKey) { toast("还没有临时锚点（Shift+B 打点）"); return; }
  gotoChapter(tempAnchor.idx, tempAnchor.ratio);
  toast("已回到临时锚点");
}

function currentAnchor() {
  if (isPaged()) {
    return { idx: paged.idx, ratio: pagedRatio() };
  }
  const idx = Math.max(0, chapters.findIndex((c) => c.href === curHref));
  if (!curSection) return { idx, ratio: 0 };
  return { idx, ratio: sectionProgress(curSection) };
}

function setMode(mode) {
  if (rset.mode === mode) return;
  // 0.1.81：竖排只支持连续滚动，切到分页时明确提示并回到横排
  if (rset.dir === "vertical" && mode !== "scroll") {
    rset.dir = "ltr";
    toast("竖排只支持连续滚动，已切回横排");
  }
  const anchor = curKey ? currentAnchor() : null;
  // 0.2.11：切换前先记下视野里第一句话的 CFI，新模式按它重新落位，不再按比例漂移
  const loc = curKey ? locatorAtView() : null;
  // 单 → 双 → 单：双页视野的「第一句」在左页，直接按它回单页会倒退一页；
  // 若右页第一句正是上次离开单页时记下的那句，优先用它，保证来回切换回到原处
  let useLoc = loc;
  if (curKey && isPaged() && mode !== "double" && lastSingleLoc) {
    // 上次单页位置的那句话还在这幅双页视野里 → 按它回单页
    const rg = locatorRange(lastSingleLoc);
    if (rg) {
      const rr = rg.getBoundingClientRect();
      const vr = viewRect();
      if (rr.right > vr.left && rr.left < vr.right && rr.bottom > vr.top && rr.top < vr.bottom) useLoc = lastSingleLoc;
    }
  }
  if (curKey && isPaged() && rset.mode !== "double" && loc) lastSingleLoc = loc;
  changingMode = true;
  rset.mode = mode;
  applyRset();
  changingMode = false;
  if (!curKey || !chapters.length) return;
  closeFind();
  $("pages").scrollLeft = 0;
  $("pages").scrollTop = 0;
  if (isPaged()) {
    buildPagedChapter(anchor.idx, anchor.ratio, false, useLoc || null);
  } else {
    $("pages").classList.remove("paged");
    $("bookHost").style.height = "";
    $("pnav").classList.remove("on");
    buildFlow(chapters, anchor.idx);
    const href = chapters[anchor.idx].href;
    const seek = () => { if (!(useLoc && seekToLocator(useLoc))) scrollToHref(href, anchor.ratio); };
    requestAnimationFrame(() => {
      seek();
      setTimeout(seek, 320);
    });
  }
}
// 上次处于单页模式时视野第一句的 locator（供 单→双→单 回位）
let lastSingleLoc = null;

$("viewModes").onclick = (ev) => {
  const b = ev.target.closest("button[data-mode]");
  if (!b) return;
  setMode(b.dataset.mode);
};
$("pgPrev").onclick = () => turnPage(-1);
$("pgNext").onclick = () => turnPage(1);
// 0.2.8 Batch 5A.7：EPUB 页码跳转统一校验，Enter 生效；非法/空值提示并恢复当前页
function jumpPagedByInput(raw) {
  const input = $("pgInput");
  const text = String(raw == null ? "" : raw).trim();
  const n = /^\d+$/.test(text) ? parseInt(text, 10) : NaN;
  if (!Number.isFinite(n)) {
    toast(`请输入 1–${Math.max(1, paged.total)} 的页码`);
    if (input) input.value = String(paged.page + 1);
    return false;
  }
  if (paged.total <= 0) return false;
  if (n < 1 || n > paged.total) {
    toast(`页码超出范围：1–${paged.total}`);
    if (input) input.value = String(paged.page + 1);
    return false;
  }
  if (n !== paged.page + 1) goPage(n - 1, true);
  if (input) input.value = String(paged.page + 1);
  return true;
}
$("pgInput").addEventListener("focus", () => $("pgInput").select());
$("pgInput").addEventListener("keydown", (ev) => {
  if (ev.key === "Enter") {
    ev.preventDefault();
    jumpPagedByInput($("pgInput").value);
    $("pgInput").blur();
  } else if (ev.key === "Escape") {
    $("pgInput").value = String(paged.page + 1);
    $("pgInput").blur();
  }
});
$("pgInput").addEventListener("change", () => {
  jumpPagedByInput($("pgInput").value);
});
let lastWheel = 0;
$("pages").addEventListener(
  "wheel",
  (ev) => {
    if (!isPaged()) {
      // 0.1.81 竖排：正文横向溢出，竖向滚轮换算成横向滚动（向下 = 向前）
      if (isVertical() && Math.abs(ev.deltaY) > Math.abs(ev.deltaX)) {
        ev.preventDefault();
        $("pages").scrollLeft -= ev.deltaY;
      }
      return;
    }
    if (!rset.wheel) return;
    ev.preventDefault();
    const now = Date.now();
    if (now - lastWheel < 550) return;
    if (Math.abs(ev.deltaY) < 15 && Math.abs(ev.deltaX) < 15) return;
    lastWheel = now;
    turnPage(ev.deltaY > 0 || ev.deltaX > 0 ? 1 : -1);
  },
  { passive: false }
);
window.addEventListener("keydown", (ev) => {
  if (!$("reader").classList.contains("on") || !isPaged()) return;
  if (ev.target && ev.target.closest && ev.target.closest("input,textarea")) return;
  if (ev.key === "ArrowRight" || ev.key === "PageDown" || ev.key === "ArrowDown") {
    ev.preventDefault();
    turnPage(1);
  } else if (ev.key === "ArrowLeft" || ev.key === "PageUp" || ev.key === "ArrowUp") {
    ev.preventDefault();
    turnPage(-1);
  } else if (ev.key === "Home") {
    ev.preventDefault();
    goPage(0, true);
  } else if (ev.key === "End") {
    ev.preventDefault();
    goPage(paged.total - 1, true);
  }
});
window.addEventListener("resize", () => {
  if (!isPaged() || !curKey) return;
  const p = paged.page;
  const cols = spreadCols();
  $("pages").style.setProperty("--r-cols", String(cols));
  const host = $("bookHost");
  host.dataset.cols = String(cols);
  const pw = Math.max(320, Number(rset.pagew) || 780);
  host.style.maxWidth = "none";
  host.style.width = cols === 2 ? "100%" : `min(100%, ${pw}px)`;
  measurePaged();
  goPage(Math.min(p, paged.total - 1), true);
});

function markCurrent(href) {
  const i = chapters.findIndex((c) => c.href === href);
  if (i >= 0) setRstatTitle(readerChapterTitle(i));
  const a = tocMap.get(href);
  if (!a) return;
  for (const el of $("toc").querySelectorAll(".trow.cur")) el.classList.remove("cur");
  a.classList.add("cur");
  // 展开当前条目所在的分组
  let p = a.parentElement;
  while (p && !p.classList.contains("toc")) {
    if (p.classList.contains("tkids") && p.classList.contains("off")) {
      p.classList.remove("off");
      const head = p.previousElementSibling;
      const caret = head && head.querySelector(".caret");
      if (caret) caret.classList.add("open");
    }
    p = p.parentElement;
  }
  a.scrollIntoView({ block: "nearest" });
  curHref = href;
  markFindCurrent();
}

// 搜索列表里标出当前章节
function markFindCurrent() {
  const rows = document.querySelectorAll("#findList .rrow");
  if (!rows.length) return;
  const cur = (curSection && curSection.dataset.href) || curHref || "";
  const ch = isPaged() ? (chapters[paged.idx] || {}) : {};
  const want = isPaged() ? ch.href || "" : cur;
  if (!want) return;
  let n = 0;
  for (const r of rows) {
    const idx = r.dataset.idx;
    const hit = chapters[idx] && chapters[idx].href === want;
    r.classList.toggle("cur", !!hit);
    if (hit) n++;
  }
}

// ---------- R5-04 目录树 ----------
function buildTocTree(list) {
  const root = { level: 0, children: [] };
  const stack = [root];
  list.forEach((c, i) => {
    const lv = Math.max(1, Math.min(6, c.level || 1));
    const node = {
      i,
      href: c.href,
      title: c.title,
      shell: !!c.shell,
      level: lv,
      children: [],
    };
    while (stack.length > 1 && stack[stack.length - 1].level >= lv) stack.pop();
    stack[stack.length - 1].children.push(node);
    stack.push(node);
  });
  return root.children;
}

function renderToc(list) {
  const toc = $("toc");
  // 传入 list 时是正文还在解析的预渲染：只出章级目录，点击先记下目标
  const preview = Array.isArray(list);
  const items = preview ? list : chapters;
  toc.innerHTML = "";
  tocMap.clear();
  const tree = buildTocTree(items);

  const make = (nodes, depth, parent) => {
    for (const n of nodes) {
      const row = document.createElement("div");
      row.className = "trow" + (n.shell ? " shell" : "");
      row.dataset.href = n.href;
      const caret = document.createElement("button");
      caret.className = "caret" + (n.children.length ? "" : " ph");
      caret.title = n.children.length ? "折叠 / 展开" : "";
      const a = document.createElement("a");
      a.textContent = n.title;
      a.href = "#";
      a.title = n.title;
      a.onclick = (ev) => {
        ev.preventDefault();
        if (preview) {
          tocPendingHref = n.href;
          toast("正文载入中，稍后跳到这一章");
          return;
        }
        if (isPaged()) buildPagedChapter(n.i, 0);
        else scrollToHref(n.href, 0);
      };
      row.appendChild(caret);
      row.appendChild(a);
      tocMap.set(n.href, row);

      // 0.1.75：章内小节挂在该章下面，默认收起，避免大书的目录一次铺满
      const subs = preview ? [] : sectionIndex[n.i] || [];
      if (subs.length) {
        const st = document.createElement("button");
        st.type = "button";
        st.className = "subtoggle";
        st.textContent = "▾ " + subs.length;
        st.title = `本节 ${subs.length} 个小节`;
        const list = document.createElement("div");
        list.className = "tkids sublist off";
        let filled = false;
        // 小节行等第一次展开再建 DOM：几百上千个小节时开书目录不卡
        const fill = () => {
          if (filled) return;
          filled = true;
          const frag = document.createDocumentFragment();
          for (const s of subs) {
            const sr = document.createElement("div");
            sr.className = "trow sub lv" + s.level;
            sr.dataset.secId = s.id;
            sr.dataset.chIdx = String(n.i);
            const ph = document.createElement("span");
            ph.className = "caret ph";
            const sa = document.createElement("a");
            sa.href = "#";
            sa.textContent = s.text;
            sa.title = s.text;
            sa.onclick = (ev) => {
              ev.preventDefault();
              gotoSection(n.i, s.id);
            };
            sr.appendChild(ph);
            sr.appendChild(sa);
            frag.appendChild(sr);
          }
          list.appendChild(frag);
        };
        st.onclick = (ev) => {
          ev.preventDefault();
          ev.stopPropagation();
          fill();
          const hidden = list.classList.toggle("off");
          st.classList.toggle("open", !hidden);
          st.textContent = (hidden ? "▾ " : "▴ ") + subs.length;
        };
        row.appendChild(st);
        parent.appendChild(row);
        parent.appendChild(list);
      } else {
        parent.appendChild(row);
      }

      if (n.children.length) {
        const kids = document.createElement("div");
        // 顶层分组默认展开，第二层起默认收起，书再大也不会一次铺满
        const open = depth === 0;
        kids.className = "tkids" + (open ? "" : " off");
        caret.classList.toggle("open", open);
        caret.onclick = () => {
          const hidden = kids.classList.toggle("off");
          caret.classList.toggle("open", !hidden);
        };
        parent.appendChild(kids);
        make(n.children, depth + 1, kids);
      }
    }
  };
  make(tree, 0, toc);
}

// ---------- 0.1.75 章内小节：跳转与当前位置 ----------
function gotoSection(chIdx, secId) {
  if (!chapters[chIdx]) return;
  closeFootnote();
  // 点击跳转后短时间内别让「视口顶部小节」把刚点选的高亮覆盖掉
  fnSectionLockUntil = Date.now() + 1200;
  const def = (sectionIndex[chIdx] || []).find((s) => s.id === secId);
  if (isPaged()) {
    // 分页是 CSS 多栏 + translateX，按小节在章内的字符比例落页最稳
    buildPagedChapter(chIdx, def ? def.ratio : 0);
    markCurrentSection(secId);
    return;
  }
  const root = $("bookHost").shadowRoot;
  const sel = '[data-sec-id="' + CSS.escape(secId) + '"]';
  if (!root || !root.querySelector(sel)) scrollToHref(chapters[chIdx].href, 0);
  requestAnimationFrame(() => {
    const r = $("bookHost").shadowRoot;
    const h = r && r.querySelector(sel);
    if (!h) return;
    const pages = $("pages");
    const top = h.getBoundingClientRect().top - pages.getBoundingClientRect().top + pages.scrollTop;
    pages.scrollTop = Math.max(0, top - 18);
    curSection = h.closest(".chap") || curSection;
    markCurrent(chapters[chIdx].href);
    markCurrentSection(secId);
  });
}

function markCurrentSection(secId) {
  const toc = $("toc");
  for (const el of toc.querySelectorAll(".trow.sub.cur")) el.classList.remove("cur");
  if (!secId) return;
  let row = null;
  try {
    row = toc.querySelector('.trow.sub[data-sec-id="' + CSS.escape(secId) + '"]');
  } catch (e) {
    return;
  }
  if (!row) return;
  row.classList.add("cur");
  const list = row.parentElement;
  if (list && list.classList.contains("off")) {
    list.classList.remove("off");
    const st = list.previousElementSibling;
    if (st && st.classList.contains("subtoggle")) {
      st.classList.add("open");
      st.textContent = "▴ " + list.children.length;
    }
  }
}

// 滚动时标出当前所在小节；140ms 防抖，避免整书几十个 heading 每帧量布局
function scheduleSectionMark() {
  clearTimeout(fnSectionTimer);
  fnSectionTimer = setTimeout(() => {
    if (isPaged() || !curKey || Date.now() < fnSectionLockUntil) return;
    const root = $("bookHost").shadowRoot;
    const pages = $("pages");
    if (!root || !pages) return;
    const edge = pages.getBoundingClientRect().top + 42;
    let cur = null;
    for (const h of root.querySelectorAll("[data-sec-id]")) {
      if (h.getBoundingClientRect().top > edge) break;
      cur = h;
    }
    if (cur) markCurrentSection(cur.getAttribute("data-sec-id"));
  }, 140);
}

// ---------- B1-04 统一侧栏：目录 / 书签 / 笔记 / 搜索 ----------
const RSB_TABS = ["toc", "bm", "np", "find"];
let rsbTab = "toc";
let bmSort = "chapter";
let npSort = "chapter";

// 0.2.11 第2步：侧栏图钉 = 固定左侧栏。固定后 EPUB / PDF / 漫画的「收起左侧栏」一律拦下并提示，
// 直到再点一次图钉取消固定。三种视图共用一个开关，状态记在 localStorage。
let sbPinned = false;
try { sbPinned = localStorage.getItem("bookshelf.reader.sbpin") === "on"; } catch (e) {}
function syncSidebarPin() {
  for (const id of ["rsbPinBtn", "pxPinBtn", "cmPinBtn"]) {
    const b = $(id);
    if (!b) continue;
    b.classList.toggle("on", sbPinned);
    b.setAttribute("aria-pressed", sbPinned ? "true" : "false");
    b.title = sbPinned ? "取消固定左侧栏" : "固定左侧栏：固定后不会被快捷键或顶栏按钮收起";
  }
  for (const id of ["rsbHideBtn", "tocBtn", "pxSideHideBtn", "cmSideHideBtn", "cmTocBtn"]) {
    const b = $(id);
    if (!b) continue;
    if (sbPinned) {
      if (!b.dataset.title) b.dataset.title = b.title;
      b.setAttribute("aria-disabled", "true");
      b.title = "左侧栏已固定：先点图钉取消固定，再收起";
    } else if (b.hasAttribute("aria-disabled")) {
      b.removeAttribute("aria-disabled");
      if (b.dataset.title) b.title = b.dataset.title;
      delete b.dataset.title;
    }
  }
}
function toggleSidebarPin() {
  sbPinned = !sbPinned;
  try { localStorage.setItem("bookshelf.reader.sbpin", sbPinned ? "on" : "off"); } catch (e) {}
  syncSidebarPin();
  toast(sbPinned ? "左侧栏已固定" : "已取消固定左侧栏");
}
function canCollapseSidebar() {
  if (!sbPinned) return true;
  toast("左侧栏已固定，先点图钉取消固定");
  return false;
}
// 禁用态按钮：点击只提示原因（title），不触发原行为；宽屏保留位置，窄窗由 .optional 收起
document.addEventListener("click", (ev) => {
  const b = ev.target && ev.target.closest ? ev.target.closest("button[aria-disabled='true']") : null;
  if (!b) return;
  ev.preventDefault();
  ev.stopImmediatePropagation();
  toast(b.title || "当前格式不支持此功能");
}, true);
syncSidebarPin();
function setSidebar(open) {
  if (!open && $("reader").classList.contains("on") && !$("reader").classList.contains("sb-off") && !canCollapseSidebar()) return;
  $("reader").classList.toggle("sb-off", !open);
  try {
    localStorage.setItem("bookshelf.reader.sb", open ? "on" : "off");
  } catch (e) {}
}

function paintSidebar() {
  for (const b of $("rsbTabs").children) b.classList.toggle("on", b.dataset.tab === rsbTab);
  for (const p of document.querySelectorAll("#rsb .rsb-pane")) p.classList.toggle("on", p.dataset.pane === rsbTab);
}

async function openSidebar(tab) {
  setSidebar(true);
  if (RSB_TABS.includes(tab)) rsbTab = tab;
  paintSidebar();
  try {
    localStorage.setItem("bookshelf.reader.sbtab", rsbTab);
  } catch (e) {}
  if (!curKey) return;
  if (rsbTab === "bm") {
    await loadBms();
    markSideCurrent();
  } else if (rsbTab === "np") {
    await loadNotes();
    markSideCurrent();
  } else if (rsbTab === "find") {
    $("findInput").focus();
    $("findInput").select();
  }
}

$("rsbTabs").onclick = (ev) => {
  const b = ev.target.closest("button[data-tab]");
  if (b) openSidebar(b.dataset.tab);
};

$("tocBtn").onclick = () => {
  const open = $("reader").classList.contains("sb-off");
  setSidebar(open);
  if (open) markSideCurrent();
};
// 0.2.8：左侧栏顶部工具行（隐藏 / 阅读设置）
if ($("rsbHideBtn")) $("rsbHideBtn").onclick = () => setSidebar(false);
if ($("rsbPinBtn")) $("rsbPinBtn").onclick = toggleSidebarPin;
if ($("rsbSetBtn")) $("rsbSetBtn").onclick = () => setRsetOpen(true);
try {
  // 0.2.10：左侧栏默认展开，并按上次选择记忆（bookshelf.reader.sb = on / off；首次缺省展开）
  const saved = localStorage.getItem("bookshelf.reader.sb");
  $("reader").classList.toggle("sb-off", saved === "off");
  const t = localStorage.getItem("bookshelf.reader.sbtab");
  if (RSB_TABS.includes(t)) rsbTab = t;
} catch (e) {}
paintSidebar();

// 目录筛选
$("tocFilter").addEventListener("input", () => {
  const q = $("tocFilter").value.trim().toLowerCase();
  let shown = 0;
  for (const row of $("toc").querySelectorAll(".trow")) {
    const hit = !q || (row.textContent || "").toLowerCase().includes(q);
    row.style.display = hit ? "" : "none";
    if (hit) shown++;
  }
  for (const kids of $("toc").querySelectorAll(".tkids")) {
    if (!q) {
      kids.classList.remove("off");
      continue;
    }
    const any = [...kids.children].some((r) => r.classList.contains("trow") && r.style.display !== "none");
    kids.classList.toggle("off", !any);
    const head = kids.previousElementSibling;
    const caret = head && head.querySelector(".caret");
    if (caret) caret.classList.toggle("open", any);
  }
  $("tocFilter").title = q ? `${shown} 个章节匹配` : "";
});

// 当前阅读位置：章 + 章内比例，用来在书签/笔记里标“当前项”
function curSpot() {
  if (!chapters.length) return { href: "", ratio: 0 };
  // 0.2.11 第2步：当前位置 = locator 反算出的章 + 章内比例（与进度条同一数据源）
  const pr = Progress.now();
  if (pr && pr.locatorType === "cfi" && chapters[pr.index]) {
    return { href: chapters[pr.index].href || "", ratio: pr.chapterRatio };
  }
  if (isPaged()) {
    const ch = chapters[paged.idx] || {};
    return { href: ch.href || "", ratio: paged.total ? (paged.page + 1) / paged.total : 0 };
  }
  const href = (curSection && curSection.dataset.href) || curHref || "";
  let ratio = 0;
  try {
    ratio = scrollRatio();
  } catch (e) {}
  return { href, ratio };
}

function refreshSideLists() {
  if (!curKey) return;
  if (rsbTab === "bm") loadBms();
  else if (rsbTab === "np") loadNotes();
}

function markSideCurrent() {
  const spot = curSpot();
  for (const id of ["bmList", "npList"]) {
    const rows = [...$(id).querySelectorAll(".brow")];
    let best = null;
    let bestD = Infinity;
    for (const r of rows) {
      r.classList.remove("cur");
      if (!spot.href || r.dataset.href !== spot.href) continue;
      const d = Math.abs(parseFloat(r.dataset.ratio || "0") - spot.ratio);
      if (d < bestD) {
        bestD = d;
        best = r;
      }
    }
    if (id === "npList") {
      // 0.2.8 Batch 5A.2：保留用户选中的可见笔记索引；未选中时跟随当前页最近笔记
      if (npCur < 0 && best) npCur = Number(best.dataset.idx);
      for (const r of rows) r.classList.toggle("cur", Number(r.dataset.idx) === npCur);
      syncNpNav();
      continue;
    }
    if (best) best.classList.add("cur");
  }
}

// ---------- R5-06 书签 ----------
let bmItems = [];
let annots = [];
let npColor = "";
const textMapCache = new WeakMap();

function colorKeyOf(color) {
  const c = String(color || "").toLowerCase();
  for (const [k, v] of Object.entries(HLS)) if (c === v.color.toLowerCase()) return k;
  if (c.includes("ffe08a") || c.includes("f2c86b")) return "gold";
  if (c.includes("a9d7a0")) return "green";
  if (c.includes("9cc7ea")) return "blue";
  if (c.includes("efa6b0")) return "rose";
  return "gold";
}

function syncAnnots() {
  annots = bmItems.filter((b) => b.kind === "excerpt");
  applyAnnotHighlights();
}

async function loadAnnots() {
  if (!curKey) {
    annots = [];
    applyAnnotHighlights();
    return;
  }
  const key = curKey;
  try {
    const rows = (await invoke("list_bookmarks", { key })) || [];
    if (key !== curKey) return; // 期间切了书，丢弃上一本的结果
    annots = rows.filter((b) => b.kind === "excerpt");
  } catch (e) {
    if (key !== curKey) return;
    annots = [];
    console.warn("读高亮失败", e);
  }
  applyAnnotHighlights();
}

// 把一个章节的文本节点压成“字符 → 节点/偏移”映射，空白折叠成单个空格
function textMapOf(sec) {
  let norm = "";
  const map = [];
  let lastSpace = true;
  const walker = document.createTreeWalker(sec, NodeFilter.SHOW_TEXT);
  let node;
  while ((node = walker.nextNode())) {
    const tag = node.parentElement && node.parentElement.tagName;
    if (tag === "SCRIPT" || tag === "STYLE") continue;
    const s = node.nodeValue || "";
    for (let i = 0; i < s.length; i++) {
      const ch = s[i];
      if (/\s/.test(ch)) {
        if (!lastSpace && norm) {
          norm += " ";
          map.push({ node, offset: i });
          lastSpace = true;
        }
      } else {
        norm += ch;
        map.push({ node, offset: i });
        lastSpace = false;
      }
    }
  }
  return { norm, map };
}

// 在章节里找摘要文字，多个命中取最接近保存位置的那个
function rangeOfQuote(sec, quote, ratio, charOffset) {
  const q = String(quote || "").replace(/\s+/g, " ").trim();
  if (!q) return null;
  let tm = textMapCache.get(sec);
  if (!tm) {
    tm = textMapOf(sec);
    textMapCache.set(sec, tm);
  }
  const { norm, map } = tm;
  let best = Number.isInteger(charOffset)
    && charOffset >= 0
    && norm.slice(charOffset, charOffset + q.length) === q
    ? charOffset
    : -1;
  if (best < 0) {
    let at = norm.indexOf(q);
    if (at < 0) return null;
    best = at;
    let bestScore = Infinity;
    while (at >= 0) {
      const score = Math.abs(at / Math.max(1, norm.length) - (ratio || 0));
      if (score < bestScore) {
        bestScore = score;
        best = at;
      }
      at = norm.indexOf(q, at + 1);
    }
  }
  const start = map[best];
  const end = map[Math.min(map.length - 1, best + q.length - 1)];
  if (!start || !end) return null;
  try {
    const r = document.createRange();
    r.setStart(start.node, start.offset);
    r.setEnd(end.node, end.offset + 1);
    return r;
  } catch (e) {
    return null;
  }
}

function applyAnnotHighlights() {
  const root = $("bookHost").shadowRoot;
  if (!root || !window.CSS || !CSS.highlights || typeof Highlight === "undefined") return;
  const groups = { gold: [], green: [], blue: [], rose: [] };
  for (const a of annots) {
    if (!a.text || !a.href) continue;
    const sec = root.querySelector(`.chap[data-href="${CSS.escape(a.href)}"]`);
    if (!sec) continue;
    const r = rangeOfQuote(sec, a.text, a.ratio, a.char_offset);
    if (r) groups[colorKeyOf(a.color)].push(r);
  }
  for (const k of Object.keys(groups)) {
    const name = "hl-" + k;
    if (groups[k].length) CSS.highlights.set(name, new Highlight(...groups[k]));
    else CSS.highlights.delete(name);
  }
}

// ---------- 0.2.2：点已有高亮 → 查看 / 编辑 / 删除笔记 ----------
let annPopItem = null;
let annPopNewSpot = null;

function annPopTitle() {
  const inPdf = !!(pdfx && !$("pdfx").hidden);
  const title = (inPdf ? (pdfx && pdfx.title) : curTitle) || "";
  return title ? `笔记 · 《${title}》` : "笔记";
}

function annPopAutoGrow() {
  const ta = $("annPopNote");
  if (!ta) return;
  ta.style.height = "auto";
  ta.style.height = Math.min(220, Math.max(72, ta.scrollHeight)) + "px";
}

function placeAnnPop(x, y) {
  const p = $("annPop");
  const w = p.offsetWidth || 300;
  const h = p.offsetHeight || 220;
  p.style.left = Math.min(Math.max(12, x - 24), Math.max(12, window.innerWidth - w - 12)) + "px";
  p.style.top = Math.min(Math.max(12, y + 14), Math.max(12, window.innerHeight - h - 12)) + "px";
}

// 点击点是否落在某条高亮（摘录）上：逐条比对 Range 的屏幕矩形
function annAtPoint(x, y) {
  const root = $("bookHost").shadowRoot;
  if (!root) return null;
  for (const a of annots) {
    if (!a.text || !a.href) continue;
    const sec = root.querySelector(`.chap[data-href="${CSS.escape(a.href)}"]`);
    if (!sec) continue;
    const r = rangeOfQuote(sec, a.text, a.ratio, a.char_offset);
    if (!r) continue;
    for (const rc of r.getClientRects()) {
      if (x >= rc.left - 1 && x <= rc.right + 1 && y >= rc.top - 1 && y <= rc.bottom + 1) return a;
    }
  }
  return null;
}

function closeAnnPop() {
  annPopItem = null;
  annPopNewSpot = null;
  const p = $("annPop");
  if (p) p.hidden = true;
}

function openAnnPop(a, x, y) {
  annPopItem = a;
  annPopNewSpot = null;
  $("annPopKind").textContent = annPopTitle();
  $("annPopQuote").textContent = (a.text || "").trim() || "（这条没有摘录原文）";
  // 0.2.7：PDF 摘录的 note 是定位元数据 JSON，编辑框只显示/编辑 userNote
  const ta = $("annPopNote");
  ta.value = noteUserText(a.note || "");
  $("annPopDel").hidden = false;
  const p = $("annPop");
  p.hidden = false;
  syncReaderThemeVars();
  annPopAutoGrow();
  placeAnnPop(x, y);
  ta.focus();
}

// 0.2.8：划词「写笔记」改用主题化弹窗，不再走原生 prompt（标题会带 tauri.local）
function openNotePopNew(spot, x, y) {
  annPopItem = null;
  annPopNewSpot = spot;
  $("annPopKind").textContent = annPopTitle();
  $("annPopQuote").textContent = (spot && spot.text || "").trim() || "（这条没有摘录原文）";
  const ta = $("annPopNote");
  ta.value = "";
  $("annPopDel").hidden = true;
  const p = $("annPop");
  p.hidden = false;
  syncReaderThemeVars();
  annPopAutoGrow();
  placeAnnPop(x, y);
  ta.focus();
}

/** 高亮点击入口：选区为空时才响应，避免和划词菜单抢事件 */
function bindAnnPop() {
  $("annPopClose").onclick = closeAnnPop;
  if ($("annPopCancel")) $("annPopCancel").onclick = closeAnnPop;
  if ($("annPopNote")) $("annPopNote").addEventListener("input", annPopAutoGrow);
  $("annPopSave").onclick = async () => {
    const note = $("annPopNote").value.trim();
    if (annPopNewSpot) {
      if (!note) { toast("笔记为空，未保存"); return; }
      const spot = annPopNewSpot;
      const id = await addAnnotation(spot, "gold", false, note);
      if (id == null) { toast("笔记保存失败"); return; }
      closeAnnPop();
      return;
    }
    const a = annPopItem;
    if (!a) return;
    // PDF 摘录：只更新 userNote，保留定位元数据，不覆盖摘录原文
    const raw = noteWithUserText(a.note || "", note);
    try {
      await invoke("update_bookmark_note", { key: curKey, id: a.id, note: raw });
      closeAnnPop();
      if (pdfx && !$("pdfx").hidden) await pxLoadAnnots(pdfx.key); else await loadBms();
      toast(note ? "笔记已保存" : "已清空笔记");
    } catch (e) {
      toast("保存笔记失败：" + e);
    }
  };
  $("annPopDel").onclick = async () => {
    const a = annPopItem;
    if (!a) return;
    try {
      await invoke("delete_bookmark", { key: curKey, id: a.id });
      closeAnnPop();
      if (pdfx && !$("pdfx").hidden) await pxLoadAnnots(pdfx.key); else await loadBms();
      await refreshBmCounts();
      toast("已删除这条标记");
    } catch (e) {
      toast("删除失败：" + e);
    }
  };
  $("pages").addEventListener("click", (ev) => {
    if (!curKey || !chapters.length) return;
    const sel = document.getSelection();
    if (sel && !sel.isCollapsed && String(sel).trim()) return; // 正在选字，交给划词菜单
    const a = annAtPoint(ev.clientX, ev.clientY);
    if (a) openAnnPop(a, ev.clientX, ev.clientY);
    else closeAnnPop();
  });
  $("pages").addEventListener("scroll", closeAnnPop, { passive: true });
  // 0.2.4：点 PDF 高亮块 → 复用同一个笔记弹窗查看 / 编辑 / 删除
  $("pxStage").addEventListener("click", (ev) => {
    if (!pdfx) return;
    const sel = window.getSelection();
    if (sel && !sel.isCollapsed && String(sel).trim()) return;
    const hl = ev.target.closest && ev.target.closest(".px-annot");
    if (!hl) { closeAnnPop(); return; }
    const a = (pdfx.annots || []).find((x) => String(x.id) === hl.dataset.id);
    if (a) openAnnPop(a, ev.clientX, ev.clientY);
  });
}
bindAnnPop();

async function refreshBmCounts() {
  try {
    const rows = await invoke("bookmark_counts");
    bmCounts = new Map(rows || []);
  } catch (e) {
    bmCounts = new Map();
  }
}

// 当前位置：章文件 + 章内比例 + 章标题
function bmSpot() {
  const a = currentAnchor();
  const href = isPaged()
    ? (chapters[paged.idx] || {}).href
    : (curSection && curSection.dataset.href) || curHref || "";
  let idx = chapters.findIndex((c) => c.href === href);
  if (idx < 0) idx = Math.min(chapters.length - 1, Math.max(0, a.idx));
  const ch = chapters[idx] || {};
  return { idx, href, ratio: a.ratio, chapter: ch.title || "" };
}

// 取视野中间那段话，做成书签摘要
function excerptAtView() {
  const root = $("bookHost").shadowRoot;
  if (!root) return "";
  const pages = $("pages");
  const r = pages.getBoundingClientRect();
  let el = null;
  try {
    el = root.elementFromPoint(r.left + r.width * 0.45, r.top + Math.min(120, r.height * 0.2));
  } catch (e) {}
  const tags = ["P", "LI", "BLOCKQUOTE", "H1", "H2", "H3", "TD"];
  while (el && el.nodeType === 1 && !tags.includes(el.tagName)) el = el.parentElement;
  const t = (el && el.textContent ? el.textContent : "").replace(/\s+/g, " ").trim();
  return t.slice(0, 80);
}

function renderBms() {
  const box = $("bmList");
  box.innerHTML = "";
  $("bmTotal").textContent = bmItems.length ? ` ${bmItems.length}` : "";
  if (!bmItems.length) {
    const e = document.createElement("div");
    e.className = "bempty";
    e.textContent = "这本书还没有书签。\n滚到想记的地方，点上面的「＋ 在这里加书签」。";
    box.appendChild(e);
    return;
  }
  // 排序：章节顺序（章 → 章内比例）或添加时间（新 → 旧）
  const order = (b) => {
    const i = chapters.findIndex((c) => c.href === b.href);
    return i < 0 ? 9999 : i;
  };
  const tv = (b) => {
    const t = new Date(b.created_at || 0).getTime();
    return isNaN(t) ? 0 : t;
  };
  let entries;
  if (bmSort === "time") {
    entries = [["最近添加", [...bmItems].sort((a, b) => tv(b) - tv(a))]];
  } else {
    const groups = new Map();
    for (const b of bmItems) {
      const key = b.chapter || "未命名章节";
      if (!groups.has(key)) groups.set(key, []);
      groups.get(key).push(b);
    }
    entries = [...groups.entries()].sort((a, b) => {
      const ia = order(a[1][0]);
      const ib = order(b[1][0]);
      if (ia !== ib) return ia - ib;
      return a[1][0].ratio - b[1][0].ratio;
    });
    entries = entries.map(([n, rows]) => [n, rows.sort((a, b) => a.ratio - b.ratio)]);
  }

  for (const [name, rows] of entries) {
    const h = document.createElement("div");
    h.className = "bgroup";
    const l = document.createElement("span");
    l.textContent = name;
    const c = document.createElement("span");
    c.textContent = rows.length + " 条";
    h.append(l, c);
    box.appendChild(h);

    for (const b of rows) {
      const row = document.createElement("div");
      row.className = "brow";
      row.dataset.href = b.href || "";
      row.dataset.ratio = String(b.ratio || 0);
      row.title = "跳到这里";
      const tx = document.createElement("div");
      tx.className = "bx";
      if (b.kind === "excerpt") {
        const k = document.createElement("span");
        k.className = "kind excerpt";
        k.textContent = "摘录";
        tx.appendChild(k);
      }
      tx.append((b.text && b.text.trim()) || `第 ${Math.round(b.ratio * 100)}% 处`);
      row.appendChild(tx);
      if (b.note && b.note.trim()) {
        const nt = document.createElement("div");
        nt.className = "bn";
        nt.textContent = b.note;
        row.appendChild(nt);
      }
      const tm = document.createElement("div");
      tm.className = "bt";
      tm.textContent = bmSort === "time"
        ? [fmtBmTime(b.created_at), b.chapter].filter(Boolean).join(" · ")
        : fmtBmTime(b.created_at);
      row.appendChild(tm);
      const del = document.createElement("button");
      del.className = "del";
      del.textContent = "✕";
      del.title = "删除书签";
      del.onclick = async (ev) => {
        ev.stopPropagation();
        try {
          await invoke("delete_bookmark", { key: curKey, id: b.id });
          await loadBms();
          await refreshBmCounts();
        } catch (e) {
          toast("删书签失败：" + e);
        }
      };
      row.appendChild(del);
      row.onclick = () => jumpBm(b);
      box.appendChild(row);
    }
  }
  markSideCurrent();
}

function fmtBmTime(s) {
  if (!s) return "";
  const d = new Date(s);
  if (isNaN(d.getTime())) return "";
  const p = (n) => String(n).padStart(2, "0");
  return `${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
}

async function loadBms() {
  const key = curKey;
  try {
    const rows = (await invoke("list_bookmarks", { key })) || [];
    if (key !== curKey) return; // 期间切了书，别把上一本的书签铺过来
    bmItems = rows;
  } catch (e) {
    if (key !== curKey) return;
    bmItems = [];
    toast("读书签失败：" + e);
  }
  renderBms();
  if ($("npList")) renderNotes();
  syncAnnots();
}

function jumpBm(b) {
  if (!b) return;
  const href = String(b.href || "");
  // 0.2.7：PDF 书签 / 摘录按页码跳转（href 形如 pdf:page=N，N 为 0 基页索引）
  if (href.startsWith("pdf:page=")) {
    const pi = parseInt(href.slice("pdf:page=".length), 10);
    if (pdfx && !$("pdfx").hidden) pxGoto((Number.isFinite(pi) && pi >= 0 ? pi : 0) + 1);
    return;
  }
  if (!href) return;
  const idx = chapters.findIndex((c) => c.href === href);
  if (idx < 0) return;
  if (isPaged()) {
    buildPagedChapter(idx, b.ratio, false, { href, cfi: b.cfi, quote: b.text });
    return;
  }
  const seek = () => { if (!seekToLocator({ href, cfi: b.cfi, quote: b.text })) scrollToHref(href, b.ratio); };
  seek();
  setTimeout(seek, 320);
}

async function addPdfBmHere() {
  if (!pdfx) return false;
  const pageIndex = pdfx.page - 1;
  let text = "";
  try {
    const cache = pdfx.textCache.get(pdfx.page) || { text: "" };
    text = String(cache.text || "").replace(/\s+/g, " ").trim().slice(0, 80);
  } catch (e) {}
  try {
    await invoke("add_bookmark", {
      key: pdfx.key,
      href: `pdf:page=${pageIndex}`,
      ratio: Progress.page(pageIndex + 1, pdfx.pages).ratio,
      chapter: `第 ${pdfx.page} 页`,
      text,
      note: "",
      color: "#ffe08a",
      kind: "bookmark",
    });
    await pxLoadAnnots(pdfx.key);
    await refreshBmCounts();
    toast("已加书签");
    return true;
  } catch (e) {
    toast("加书签失败：" + e);
    return false;
  }
}

/// 0.2.7：解除对 chapters 的硬依赖 —— PDF 走当前页定位，EPUB 用 bmSpot/excerptAtView；
/// 划词条传入 spot 时按选区位置落书签。
async function addBmHere(spot) {
  if (!curKey) return false;
  const sel = spot && typeof spot === "object" && typeof spot.text === "string" ? spot : null;
  if (!sel && pdfx && !$("pdfx").hidden) return addPdfBmHere();
  if (!sel && !chapters.length) return false;
  const target = sel || bmSpot();
  if (!target.href) return false;
  const btn = $("bmAdd");
  if (btn) {
    btn.disabled = true;
    btn.textContent = "记…";
  }
  try {
    const text = (sel ? sel.text : excerptAtView() || "").replace(/\s+/g, " ").trim().slice(0, 120);
    // 0.2.11：书签带 CFI（划词处或当前视野第一句话），跳转时按它精确定位
    const cfi = (sel && sel.cfi) || (sel ? null : (locatorAtView() || {}).cfi) || null;
    await invoke("add_bookmark", {
      key: curKey,
      href: target.href,
      ratio: target.ratio || 0,
      chapter: target.chapter || "",
      text,
      note: "",
      color: "#ffe08a",
      kind: "bookmark",
      cfi,
    });
    if (pdfx && !$("pdfx").hidden) await pxLoadAnnots(pdfx.key);
    else await loadBms();
    await refreshBmCounts();
    toast("已加书签");
    return true;
  } catch (e) {
    toast("加书签失败：" + e);
    return false;
  } finally {
    if (btn) {
      btn.disabled = false;
      btn.textContent = "＋ 在这里加书签";
    }
  }
}

$("bmBtn").onclick = () => openSidebar("bm");
$("bmAdd").onclick = () => addBmHere();
$("bmSort").onchange = () => {
  bmSort = $("bmSort").value;
  try {
    localStorage.setItem("bookshelf.reader.bmsort", bmSort);
  } catch (e) {}
  renderBms();
};
try {
  const v = localStorage.getItem("bookshelf.reader.bmsort");
  if (v === "time" || v === "chapter") {
    bmSort = v;
    $("bmSort").value = v;
  }
} catch (e) {}

// ---------- R5-07 笔记与摘录 ----------
let selSpot = null;

function hideSelBtn() {
  selSpot = null;
  $("selBar").classList.remove("on");
}

// 选中文字的位置：所在章 + 章内比例 + 章标题 + 文字
/// 0.2.4：正文在 #bookHost 的 Shadow DOM 里，选区要从 shadowRoot 取，
/// 顶层 document.getSelection 在很多 WebView 里拿不到影子树内的 range。
function readerSelection() {
  const host = $("bookHost");
  const root = host && host.shadowRoot;
  try {
    if (root && typeof root.getSelection === "function") {
      const s = root.getSelection();
      if (s && s.rangeCount) return s;
    }
  } catch (e) {}
  const top = window.getSelection();
  // 顶层选区只有落在影子树内才算正文选区
  if (top && top.rangeCount && root && root.contains(top.anchorNode)) return top;
  return null;
}

function selectionSpot() {
  if (!curKey || !chapters.length) return null;
  const sel = readerSelection();
  if (!sel || !sel.rangeCount || sel.isCollapsed) return null;
  const text = sel.toString().replace(/\s+/g, " ").trim();
  // 0.2.12 功能4：单字（汉字/字母/数字）即可触发；纯空白/标点不弹。
  if (!text || !/[\u4e00-\u9fffA-Za-z0-9]/.test(text)) return null;
  const root = $("bookHost").shadowRoot;
  const range = sel.getRangeAt(0);
  let node = range.startContainer;
  if (node.nodeType !== 1) node = node.parentElement;
  if (!root || !node || !root.contains(node)) return null;
  let sec = null;
  let cur = node;
  while (cur && cur !== root && !sec) {
    if (cur.classList && cur.classList.contains("chap")) sec = cur;
    cur = cur.parentElement;
  }
  if (!sec) return null;
  const href = sec.dataset.href;
  if (!href) return null;
  const idx = Math.max(0, chapters.findIndex((c) => c.href === href));
  const pg = $("pages");
  let ratio = 0;
  if (isPaged()) {
    ratio = pagedRatio();
  } else {
    const secTop = sec.getBoundingClientRect().top - pg.getBoundingClientRect().top + pg.scrollTop;
    const span = Math.max(1, sec.offsetHeight - pg.clientHeight);
    const rect = range.getBoundingClientRect();
    ratio = Math.min(1, Math.max(0, (pg.scrollTop + rect.top - pg.getBoundingClientRect().top - secTop) / span));
  }
  let locationType = "cfi";
  let charOffset = null;
  let cfi = null;
  if (href.startsWith("md:") || href.startsWith("docx-")) {
    const prefix = document.createRange();
    prefix.selectNodeContents(sec);
    prefix.setEnd(range.startContainer, range.startOffset);
    charOffset = prefix.toString().replace(/\s+/g, " ").trimStart().length;
    locationType = "char_offset";
  } else if (range.startContainer.nodeType === 3) {
    // 0.2.11：EPUB 摘录同时记 CFI，书签跳转时按它回到这句话
    cfi = cfiFromPoint(sec, range.startContainer, range.startOffset);
  }
  return { href, idx, ratio, chapter: (chapters[idx] || {}).title || "", text: text.slice(0, 1200), locationType, charOffset, cfi };
}

function updateSelBtn() {
  const inPdf = !!(pdfx && !$("pdfx").hidden);
  const inComic = !!(comic && !$("comic").hidden);
  // 0.2.12 功能4：CBZ 漫画无文字层，不支持划词（提示由 comic mouseup 节流给出）。
  if (inComic) return hideSelBtn();
  if (!inPdf && !$("reader").classList.contains("on")) return hideSelBtn();
  const spot = inPdf ? pdfSelectionSpot() : selectionSpot();
  if (!spot) return hideSelBtn();
  selSpot = spot;
  const sel = inPdf ? window.getSelection() : readerSelection();
  if (!sel || !sel.rangeCount) return hideSelBtn();
  const rect = sel.getRangeAt(0).getBoundingClientRect();
  const bar = $("selBar");
  // 无高亮能力的格式（MOBI/AZW3）仍可复制/查词/翻译，仅隐藏高亮色点。
  bar.classList.toggle("no-hl", capOf("highlight") === false);
  bar.classList.add("on");
  const w = bar.offsetWidth || 280;
  const h = bar.offsetHeight || 34;
  // 0.2.7：单行横条靠近视口边缘时夹紧；上方放不下翻到选区下方，仍越界则夹在视口内
  const left = Math.min(Math.max(8, rect.left + rect.width / 2 - w / 2), Math.max(8, window.innerWidth - w - 8));
  let top = rect.top - h - 8;
  if (top < 6) top = rect.bottom + 8;
  if (top + h > window.innerHeight - 6) top = Math.max(6, window.innerHeight - h - 6);
  bar.style.left = left + "px";
  bar.style.top = top + "px";
}

// 0.2.4：选区监听必须覆盖 Shadow DOM。rAF 合并 mouseup/keyup/selectionchange，
// 顶层 document 只做兜底；正文的 mouseup/keyup 绑到 bookHost.shadowRoot。
let selRaf = 0;
function scheduleSelCheck() {
  if (selRaf) return;
  selRaf = requestAnimationFrame(() => { selRaf = 0; updateSelBtn(); });
}
document.addEventListener("mouseup", scheduleSelCheck);
document.addEventListener("keyup", scheduleSelCheck);
document.addEventListener("selectionchange", () => {
  // 0.2.8：PDF 选区在顶层 document，不走 Shadow DOM；否则划词后 selectionchange 会误隐藏 #selBar
  const inPdf = !!(pdfx && !$("pdfx").hidden);
  const sel = inPdf ? window.getSelection() : readerSelection();
  if (!sel || sel.isCollapsed || !sel.toString().trim()) hideSelBtn();
  else scheduleSelCheck();
});
function bindShadowSelection() {
  const root = $("bookHost") && $("bookHost").shadowRoot;
  if (!root || root.__selBound) return;
  root.__selBound = true;
  root.addEventListener("mouseup", scheduleSelCheck);
  root.addEventListener("keyup", scheduleSelCheck);
  if (typeof root.getSelection === "function") {
    try {
      root.addEventListener("selectionchange", () => {
        const sel = root.getSelection();
        if (!sel || sel.isCollapsed || !sel.toString().trim()) hideSelBtn();
        else scheduleSelCheck();
      });
    } catch (e) {}
  }
}

$("selBar").onmousedown = (ev) => ev.preventDefault(); // 别把选区点没了
$("selBar").onclick = (ev) => {
  const dot = ev.target.closest(".dot");
  if (!dot || !selSpot) return;
  addHighlight(selSpot, dot.dataset.color);
};
// 写剪贴板，先走 Clipboard API，900ms 超时或失败时退回 execCommand
async function copyText(text) {
  try {
    await Promise.race([
      navigator.clipboard.writeText(text),
      new Promise((_, rej) => setTimeout(() => rej(new Error("timeout")), 900)),
    ]);
    return true;
  } catch (e) {
    const ta = document.createElement("textarea");
    ta.value = text;
    ta.style.cssText = "position:fixed;left:-9999px;top:0;opacity:0";
    document.body.appendChild(ta);
    ta.select();
    let ok = false;
    try {
      ok = document.execCommand("copy");
    } catch (e2) {}
    ta.remove();
    return ok;
  }
}

$("selCopy").onclick = async () => {
  const spot = selSpot;
  if (!spot) return;
  hideSelBtn();
  toast((await copyText(spot.text)) ? "已复制到剪贴板" : "复制失败，请手动复制");
};
$("selQuote").onclick = async () => {
  const spot = selSpot;
  if (!spot) return;
  const isPdf = spot.locatorType === "pdf";
  const title = isPdf ? (pdfx ? pdfx.title : "") : (curTitle || "未知书名");
  const ch = isPdf ? (spot.chapter || "") : (((chapters[spot.idx] || {}).title || "").trim());
  const where = isPdf ? ch : [ch, `${Math.round((spot.ratio || 0) * 100)}%`].filter(Boolean).join(" ");
  const quote = `“${spot.text}” ——《${title || "未知书名"}》${where ? " " + where : ""}`;
  hideSelBtn();
  toast((await copyText(quote)) ? "引用已复制" : "复制失败，请手动 Ctrl+C");
};
// 0.2.2：「笔记」直接落库（bookmarks.kind=excerpt + note），不再只写 localStorage
$("selWriteNote").onclick = async () => {
  const spot = selSpot;
  if (!spot) return;
  const inPdf = !!(pdfx && !$("pdfx").hidden);
  const sel = inPdf ? window.getSelection() : readerSelection();
  let rect = null;
  try { if (sel && sel.rangeCount) rect = sel.getRangeAt(0).getBoundingClientRect(); } catch (e) {}
  hideSelBtn();
  const x = rect ? rect.left + rect.width / 2 : window.innerWidth / 2;
  const y = rect ? rect.bottom : window.innerHeight / 2;
  openNotePopNew(spot, x, y);
};
// 0.2.12 功能3：划词「查词/翻译」打开统一面板（实际绑定在功能3代码块，此处保留入口语义）
$("selTranslate") && ($("selTranslate").onclick = () => {
  const spot = selSpot;
  hideSelBtn();
  openLookup(spot ? spot.text : "");
});
// 选区浮层只保留复制、高亮、书签与笔记读后感。
$("selBookmark").onclick = async () => {
  const spot = selSpot;
  if (!spot) return;
  hideSelBtn();
  await addBmHere(spot);
};
$("selNote") && ($("selNote").onclick = async () => {
  const spot = selSpot;
  if (!spot) return;
  hideSelBtn();
  try { await addExcerpt(spot); toast("已加入札记 / 摘录"); } catch (e) { toast("写札记失败"); }
});
document.addEventListener("mousedown", (ev) => {
  if (!ev.target.closest || !ev.target.closest("#selBar")) hideSelBtn();
});

let npVisible = [];
let npCur = -1;

function syncNpNav() {
  const prev = $("npPrev"), next = $("npNext");
  const n = npVisible.length;
  if (prev) prev.disabled = !n || npCur <= 0;
  if (next) next.disabled = !n || npCur >= n - 1;
  const idx = $("npIndex");
  if (idx) idx.textContent = n && npCur >= 0 ? `${npCur + 1}/${n}` : "";
}

function npSelectIndex(i, scroll) {
  npCur = i;
  const box = $("npList");
  if (box) {
    for (const r of box.querySelectorAll(".brow")) {
      r.classList.toggle("cur", Number(r.dataset.idx) === npCur);
    }
    if (scroll) {
      const row = box.querySelector(`.brow[data-idx="${npCur}"]`);
      if (row) row.scrollIntoView({ block: "nearest" });
    }
  }
  syncNpNav();
}

function npJump(dir) {
  const n = npVisible.length;
  if (!n) return;
  let i;
  if (npCur < 0) i = dir > 0 ? 0 : n - 1;
  else i = Math.min(n - 1, Math.max(0, npCur + dir));
  npSelectIndex(i, true);
  jumpBm(npVisible[i]);
}

function renderNotes() {
  const box = $("npList");
  box.innerHTML = "";
  const prevSelId = npCur >= 0 && npVisible[npCur] ? npVisible[npCur].id : null;
  const list = npColor ? bmItems.filter((b) => b.kind === "excerpt" && colorKeyOf(b.color) === npColor) : bmItems;
  $("npTotal").textContent = list.length ? ` ${list.length}` : "";
  if (!list.length) {
    npVisible = [];
    npCur = -1;
    syncNpNav();
    const e = document.createElement("div");
    e.className = "bempty";
    e.textContent = npColor
      ? "这个颜色还没有高亮。"
      : "还没有笔记。\n在正文里选中一段话，点高亮色或「摘录」，也可以先加个书签再写批注。";
    box.appendChild(e);
    return;
  }
  const order = (b) => {
    const i = chapters.findIndex((c) => c.href === b.href);
    return i < 0 ? 9999 : i;
  };
  const tv = (b) => {
    const t = new Date(b.created_at || 0).getTime();
    return isNaN(t) ? 0 : t;
  };
  const sorted = [...list].sort((a, b) =>
    npSort === "time" ? tv(b) - tv(a) : (order(a) - order(b)) || (a.ratio - b.ratio)
  );
  npVisible = sorted;
  npCur = prevSelId != null ? sorted.findIndex((b) => b.id === prevSelId) : -1;
  let last = "";
  sorted.forEach((b, idx) => {
    const chapter = b.chapter || "未命名章节";
    if (chapter !== last && npSort !== "time") {
      const h = document.createElement("div");
      h.className = "bgroup";
      h.textContent = chapter;
      box.appendChild(h);
      last = chapter;
    }
    const row = document.createElement("div");
    row.className = "brow";
    row.dataset.id = String(b.id);
    row.dataset.idx = String(idx);
    row.dataset.href = b.href || "";
    row.dataset.ratio = String(b.ratio || 0);
    const tx = document.createElement("div");
    tx.className = "bx";
    const tag = document.createElement("span");
    tag.className = "kind " + (b.kind === "excerpt" ? "excerpt" : "bookmark");
    if (b.kind === "excerpt") {
      const dot = document.createElement("i");
      dot.className = "cdot";
      dot.style.background = (HLS[colorKeyOf(b.color)] || HLS.gold).color;
      tag.append(dot);
    }
    tag.append(b.kind === "excerpt" ? "高亮" : "书签");
    tx.appendChild(tag);
    tx.append((b.text && b.text.trim()) || `第 ${Math.round(b.ratio * 100)}% 处`);
    row.appendChild(tx);

    // 0.2.8 Batch 5A.9：批注默认完整多行显示；点编辑/双击/「＋ 批注」切行内 textarea，保存/取消，不再自动失焦保存
    const nbox = document.createElement("div");
    nbox.className = "nbox";
    const showNote = () => {
      nbox.innerHTML = "";
      const bn = document.createElement("div");
      bn.className = "bn" + (b.note && b.note.trim() ? "" : " empty");
      bn.textContent = (b.note && b.note.trim()) || "暂无批注";
      bn.title = "双击编辑批注";
      bn.ondblclick = (ev) => { ev.stopPropagation(); openEditor(true); };
      nbox.appendChild(bn);
    };
    const openEditor = (focus) => {
      nbox.innerHTML = "";
      const ta = document.createElement("textarea");
      const lines = Math.ceil((String(b.note || "").length || 1) / 22);
      ta.rows = Math.min(8, Math.max(2, lines));
      ta.placeholder = "写点批注…";
      ta.value = b.note || "";
      const bar = document.createElement("div");
      bar.className = "nact";
      const save = document.createElement("button");
      save.type = "button";
      save.className = "nsave";
      save.textContent = "保存";
      const cancel = document.createElement("button");
      cancel.type = "button";
      cancel.className = "ncancel";
      cancel.textContent = "取消";
      const saved = document.createElement("span");
      saved.className = "saved";
      const commit = async () => {
        const val = ta.value;
        if (val === (b.note || "")) { showNote(); return; }
        try {
          await invoke("update_bookmark_note", { key: curKey, id: b.id, note: val });
          b.note = val;
          saved.textContent = "已保存";
          await loadBms();
          toast(val.trim() ? "笔记已保存" : "已清空笔记");
        } catch (e) {
          toast("备注保存失败：" + e);
        }
      };
      save.onclick = (ev) => { ev.stopPropagation(); commit(); };
      cancel.onclick = (ev) => { ev.stopPropagation(); showNote(); };
      ta.onkeydown = (ev) => {
        if (ev.key === "Escape") { ev.preventDefault(); ev.stopPropagation(); showNote(); }
        else if (ev.key === "Enter" && (ev.ctrlKey || ev.metaKey)) { ev.preventDefault(); commit(); }
      };
      bar.append(save, cancel, saved);
      nbox.append(ta, bar);
      if (focus) {
        ta.focus();
        const len = ta.value.length;
        try { ta.setSelectionRange(len, len); } catch (e) {}
      }
      return ta;
    };
    row.__expandNote = () => openEditor(true);
    showNote();
    row.appendChild(nbox);

    // 0.2.8 Batch 5C.5：每条笔记统一横排「复制 / 编辑 / 删除」
    const actions = document.createElement("div");
    actions.className = "row-actions";
    const copyBtn = document.createElement("button");
    copyBtn.type = "button";
    copyBtn.textContent = "复制";
    copyBtn.title = "复制摘录与笔记";
    copyBtn.onclick = async (ev) => {
      ev.stopPropagation();
      const txt = [String(b.text || "").trim(), String(b.note || "").trim()].filter(Boolean).join("\n");
      if (!txt) { toast("没有可复制的内容"); return; }
      const ok = await copyText(txt);
      toast(ok ? "已复制" : "复制失败");
    };
    const editBtn = document.createElement("button");
    editBtn.type = "button";
    editBtn.textContent = "编辑";
    editBtn.title = "编辑这条笔记";
    editBtn.onclick = (ev) => { ev.stopPropagation(); openEditor(true); };
    const del = document.createElement("button");
    del.type = "button";
    del.className = "danger";
    del.textContent = "删除";
    del.title = "删除这条标记";
    del.onclick = async (ev) => {
      ev.stopPropagation();
      try {
        await invoke("delete_bookmark", { key: curKey, id: b.id });
        await loadBms();
        await refreshBmCounts();
      } catch (e) {
        toast("删除失败：" + e);
      }
    };
    actions.append(copyBtn, editBtn, del);
    row.appendChild(actions);

    row.onclick = (ev) => {
      if (nbox.contains(ev.target) || actions.contains(ev.target)) return;
      npSelectIndex(idx);
      jumpBm(b);
    };
    box.appendChild(row);
  });
  syncNpNav();
  markSideCurrent();
}

let npSavedTimer = null;

async function loadNotes() {
  try {
    bmItems = (await invoke("list_bookmarks", { key: curKey })) || [];
  } catch (e) {
    bmItems = [];
    toast("读笔记失败：" + e);
  }
  renderNotes();
  syncAnnots();
}

async function addAnnotation(spot, colorKey, openNotes, noteText = "") {
  const bookKey = (spot && spot.bookId) || curKey;
  if (!bookKey || !spot || !String(spot.text || "").trim()) return null;
  const key = HLS[colorKey] ? colorKey : "gold";
  const isPdf = spot.locatorType === "pdf";
  try {
    const newId = await invoke("add_bookmark", {
      key: bookKey,
      href: isPdf ? spot.href
        : spot.locationType === "char_offset"
          ? `${spot.href}#char_offset=${spot.charOffset}`
          : spot.href,
      ratio: spot.ratio,
      chapter: spot.chapter,
      text: spot.text,
      note: isPdf
        ? pxEncodeNote({
            locatorType: "pdf", locatorVersion: spot.locatorVersion,
            pageIndex: spot.pageIndex, rects: spot.rects,
            prefix: spot.prefix, suffix: spot.suffix, color: key,
          }, noteText)
        : noteText || "",
      color: HLS[key].color,
      kind: "excerpt",
      cfi: isPdf ? null : (spot.cfi || null),
    });
    hideSelBtn();
    const sel = window.getSelection();
    if (sel) sel.removeAllRanges();
    if (isPdf) {
      await pxLoadAnnots(bookKey);
      await refreshBmCounts();
      toast(noteText ? "笔记已保存" : `已高亮 · ${HLS[key].label}`);
      return newId;
    }
    // 0.2.8 Batch 5A.1：划词保存后同步刷新书签/笔记列表，侧栏正打开时立即出现新条目
    await loadBms();
    await refreshBmCounts();
    if (openNotes) {
      await openSidebar("np");
      const row = $("npList").querySelector(`.brow[data-id="${newId}"]`);
      if (row && row.__expandNote) row.__expandNote();
      toast(`已摘录（${HLS[key].label}）`);
    } else if (noteText) {
      toast("笔记已保存");
    } else {
      toast(`已高亮 · ${HLS[key].label}`);
    }
    return newId;
  } catch (e) {
    toast("保存高亮失败：" + e);
    return null;
  }
}

function addHighlight(spot, colorKey) {
  return addAnnotation(spot, colorKey, false);
}

async function addExcerpt(spot) {
  return addAnnotation(spot, rset.hl, true);
}

$("npFilter").onclick = (ev) => {
  const b = ev.target.closest("button[data-color]");
  if (!b) return;
  npColor = b.dataset.color || "";
  for (const x of $("npFilter").children) x.classList.toggle("on", x === b);
  renderNotes();
};
if ($("npPrev")) $("npPrev").onclick = () => npJump(-1);
if ($("npNext")) $("npNext").onclick = () => npJump(1);

$("npBtn").onclick = () => openSidebar("np");
$("npSort").onchange = () => {
  npSort = $("npSort").value;
  try {
    localStorage.setItem("bookshelf.reader.npsort", npSort);
  } catch (e) {}
  renderNotes();
};
try {
  const v = localStorage.getItem("bookshelf.reader.npsort");
  if (v === "time" || v === "chapter") {
    npSort = v;
    $("npSort").value = v;
  }
} catch (e) {}
$("npGrab").onclick = () => {
  if (selSpot) addExcerpt(selSpot);
  else toast("先在正文里选中一段文字");
};
$("npExport").onclick = async () => {
  if (!curKey) return;
  try {
    const path = await invoke("export_notes", { key: curKey });
    toast("已导出到 " + path);
  } catch (e) {
    toast("导出失败：" + e);
  }
};

function scrollToHref(href, ratio) {
  const root = $("bookHost").shadowRoot;
  if (!root) return;
  const sec = root.querySelector(`.chap[data-href="${CSS.escape(href)}"]`);
  if (!sec) return;
  const pages = $("pages");
  const t = Math.min(1, Math.max(0, ratio || 0));
  if (isVertical()) {
    // 竖排从右往左读：向左滚动即前进
    const span = Math.max(1, sec.offsetWidth - pages.clientWidth);
    pages.scrollBy({ left: -(t - sectionProgress(sec, pages)) * span });
  } else {
    const top = sec.getBoundingClientRect().top - pages.getBoundingClientRect().top + pages.scrollTop;
    const span = Math.max(1, sec.offsetHeight - pages.clientHeight);
    pages.scrollTop = Math.max(0, top + t * span);
  }
  curSection = sec;
  curHref = href;
  markCurrent(href);
  pendingSeek = null;
}

let saveTimer = null;
function onPagesScroll() {
  if (fnPop) closeFootnote();
  if (!curKey || !curSection) return;
  const pages = $("pages");
  // 滚动模式按「翻过一屏」近似计页（竖排横向滚动同理）
  const pos = isVertical() ? -pages.scrollLeft : pages.scrollTop;
  const view = isVertical() ? pages.clientWidth : pages.clientHeight;
  sessScrollAcc += Math.abs(pos - (onPagesScroll.lastPos || 0));
  onPagesScroll.lastPos = pos;
  if (view > 0 && sessScrollAcc >= view * 0.9) {
    sessScrollAcc = 0;
    sessPage();
  }
  const sec = curSection;
  const ratio = sectionProgress(sec, pages);
  curHref = sec.dataset.href;
  updateReadingProgress();
  clearTimeout(saveTimer);
  saveTimer = setTimeout(() => {
    invoke("save_position", posArgs(curHref, ratio)).catch((e) => console.warn("进度保存失败", e));
  }, 700);
  scheduleSectionMark();
}

// ---------- R5-02 / R7 B1-01 阅读设置 ----------
const RS_KEY = "bookshelf.reader.settings";
const PAPERS = [
  { id: "paper", label: "纸白", bg: "#fbf8f1", fg: "#26221c", link: "#8a6a3f" },
  { id: "gray", label: "素雅灰", bg: "#f3f2ef", fg: "#282825", link: "#5f6b73" },
  { id: "sepia", label: "旧韵米黄", bg: "#f4e8cf", fg: "#3a3021", link: "#9a6b34" },
  { id: "meadow", label: "青草", bg: "#e9f1de", fg: "#24301e", link: "#4f7a43" },
  { id: "rose", label: "樱粉", bg: "#fbeeef", fg: "#3a252a", link: "#a35d6a" },
  { id: "azure", label: "天青", bg: "#e8f0f5", fg: "#21313a", link: "#3f6f8c" },
  { id: "dawn", label: "日晖", bg: "#f7ecd6", fg: "#3a2d1b", link: "#a67a36" },
  { id: "sand", label: "暖沙", bg: "#ece1cb", fg: "#3a3021", link: "#9a6b34" },
  { id: "navy", label: "墨蓝", bg: "#1e2733", fg: "#c3c9d1", link: "#8aa7c4" },
  { id: "night", label: "夜间", bg: "#1c1c1e", fg: "#c8c4ba", link: "#8fa6c4" },
];
const BLACK_PAPER = { id: "black", label: "纯黑", bg: "#000", fg: "#aaaaaa", link: "#7a94b3" };
const HLS = {
  gold: { label: "琥珀", color: "#f2c86b" },
  green: { label: "青草", color: "#a9d7a0" },
  blue: { label: "天青", color: "#9cc7ea" },
  rose: { label: "樱粉", color: "#efa6b0" },
};
// 阅读尺配色：accent 跟随当前主题
const RULER_COL = {
  accent: "var(--accent)",
  gold: "#f2c86b",
  green: "#a9d7a0",
  blue: "#9cc7ea",
  rose: "#efa6b0",
};
const RS_DEF = {
  font: "wenkai",
  fs: 17,
  lh: 1.9,
  pg: 0.85,
  ls: 0,
  margin: 30,
  mT: 38,
  mB: 46,
  mL: 26,
  mR: 26,
  gap: 28,
  pagew: 780,
  align: "justify",
  paper: "paper",
  oled: false,
  autoTheme: false,
  hl: "gold",
  weight: 400,
  indent: true,
  mode: "single",
  dir: "ltr",
  sheet: "sheet",
  wheel: true,
  clickTurn: true,
  // 0.2.8 Batch 5C.1：默认真实翻书动效 curl；slide/fade/cover/none 保留可选
  turnAnim: "cover",
  tex: "none",
  texA: 0.55,
  hdrPage: true,
  hdrLeft: true,
  hdrTime: true,
  hdrBatt: true,
  ruler: false,
  rulerMode: "band",
  rulerCol: "accent",
  rulerA: 0.16,
  rulerLW: 2,
  rulerShade: true,
  rulerH: 56,
  rulerO: 0.28,
  auto: false,
  autoSec: 15,
};
const RS_FONT = {
  wenkai: '"LXGW WenKai","霞鹜文楷","LXGW WenKai GB","Noto Serif SC","Source Han Serif SC",serif',
  sarasa: '"Sarasa Gothic SC","更纱黑体","Microsoft YaHei","Noto Sans SC",sans-serif',
  sourcehan: '"Source Han Sans CN","思源黑体","Microsoft YaHei","Noto Sans SC",sans-serif',
  songti: '"Songti SC","SimSun","Noto Serif SC",serif',
  heiti: '"PingFang SC","Microsoft YaHei","Noto Sans SC",sans-serif',
  system: 'system-ui,"Segoe UI","Microsoft YaHei",sans-serif',
};

let rset = { ...RS_DEF };
try {
  const saved = JSON.parse(localStorage.getItem(RS_KEY) || "{}");
  Object.assign(rset, saved || {});
  // 0.1.72 第三轮：新默认「单页 / 不自动翻页 / 阅读尺关」。老 localStorage 里
  // 存过 mode=scroll 的升级时一次性拉回新默认，之后用户手动改的值不再被覆盖。
  if (!localStorage.getItem("bookshelf.rset.defaults.v3")) {
    rset.mode = "single";
    rset.auto = false;
    rset.ruler = false;
    localStorage.setItem("bookshelf.rset.defaults.v3", "1");
  }
  // 0.2.8 Batch 5C.1：旧版默认 slide 一次性迁移到真实翻书 curl；之后用户手动选的值不再覆盖
  if (!localStorage.getItem("bookshelf.rset.defaults.v4")) {
    rset.turnAnim = "curl";
    localStorage.setItem("bookshelf.rset.defaults.v4", "1");
  }
  // 0.2.11 任务4：翻页效果默认改为 cover（覆盖）；旧默认 curl 一次性迁移，用户之后手动选的值不再覆盖。
  // 迁移结果同时写回 localStorage：阅读窗口 / 主窗口各自初始化时，后初始化的那个也能读到迁移后的值。
  if (!localStorage.getItem("bookshelf.rset.defaults.v5")) {
    if (rset.turnAnim === "curl") {
      rset.turnAnim = "cover";
      try { localStorage.setItem(RS_KEY, JSON.stringify({ ...(saved || {}), turnAnim: "cover" })); } catch (e) {}
    }
    localStorage.setItem("bookshelf.rset.defaults.v5", "1");
  }
  // 旧版 4 套主题迁移到 8 套纸面：eye → 青草，black → 夜间 + 纯黑开关
  const legacy = { paper: "paper", eye: "meadow", night: "night", black: "night" };
  if (!saved.paper && saved.theme) rset.paper = legacy[saved.theme] || "paper";
  if (!PAPERS.some((p) => p.id === rset.paper)) rset.paper = "paper";
  if (saved.theme === "black") rset.oled = true;
  delete rset.theme;
  if (!HLS[rset.hl]) rset.hl = "gold";
  if (![400, 500, 600].includes(+rset.weight)) rset.weight = 400;
  // 0.1.81：文字方向 ltr / rtl / vertical。竖排只支持连续滚动，冲突值回落横排。
  if (!["ltr", "rtl", "vertical"].includes(rset.dir)) rset.dir = "ltr";
  if (rset.dir === "vertical" && rset.mode !== "scroll") rset.dir = "ltr";
  rset.pagew = Math.min(960, Math.max(560, +rset.pagew || 780));
  rset.gap = Math.min(32, Math.max(24, +rset.gap || PAGED_GAP));
  if (!["none", "fade", "slide", "cover", "curl"].includes(rset.turnAnim)) rset.turnAnim = "cover";
  // R7 B1-07 阅读尺新参数兜底
  if (!["band", "line", "both"].includes(rset.rulerMode)) rset.rulerMode = "band";
  if (!RULER_COL[rset.rulerCol]) rset.rulerCol = "accent";
  rset.rulerA = Math.min(0.5, Math.max(0.04, +rset.rulerA || 0.16));
  rset.rulerLW = Math.min(8, Math.max(1, Math.round(+rset.rulerLW || 2)));
  if (!["none", "fiber", "line", "parchment", "grid"].includes(rset.tex)) rset.tex = "none";
  if (!["off", "sheet", "book"].includes(rset.sheet)) rset.sheet = "sheet";
  rset.texA = Math.min(1, Math.max(0.05, +rset.texA || 0.4));
} catch (e) {}
// R5-09 自动翻页的计时器状态先声明，避免 applyRset() 初始化时踩到暂时性死区
let autoTimer = null;
let autoLeft = 0;

// ---------- 0.2.12 朗读 TTS 设置 ----------
// 全局偏好（引擎/语音/语速/音高/自定义接口），存 localStorage `bookshelf.tts`，
// 由现有 setItem 拦截随备份同步到 app_settings。API Key 仅本机保存，UI 掩码显示。
const TTS_KEY = "bookshelf.tts";
const TTS_DEF = {
  engine: "system", // system | edge | custom
  voice: "",
  rate: 1.0,
  pitch: 1.0,
  autoTurn: true,
  custom: { baseUrl: "", apiKey: "", model: "tts-1", voice: "alloy" },
};
const TTS_EDGE_VOICES = [
  { id: "zh-CN-XiaoxiaoNeural", name: "晓晓（女·温柔）" },
  { id: "zh-CN-YunxiNeural", name: "云希（男·阳光）" },
  { id: "zh-CN-XiaoyiNeural", name: "晓伊（女·活泼）" },
  { id: "zh-CN-YunjianNeural", name: "云健（男·沉稳）" },
];
let ttsCfg = { ...TTS_DEF, custom: { ...TTS_DEF.custom } };
try {
  const saved = JSON.parse(localStorage.getItem(TTS_KEY) || "{}");
  Object.assign(ttsCfg, saved || {});
  ttsCfg.custom = { ...TTS_DEF.custom, ...(saved && saved.custom ? saved.custom : {}) };
} catch (e) {}
if (!["system", "edge", "custom"].includes(ttsCfg.engine)) ttsCfg.engine = "system";
ttsCfg.rate = Math.min(2, Math.max(0.5, +ttsCfg.rate || 1));
ttsCfg.pitch = Math.min(2, Math.max(0.5, +ttsCfg.pitch || 1));
function saveTtsCfg() {
  try { localStorage.setItem(TTS_KEY, JSON.stringify(ttsCfg)); } catch (e) {}
}

// ===== 0.2.12 功能3：翻译 + 离线词典（统一查词/翻译面板 + 设置中心「翻译与词典」） =====
// 偏好存 localStorage `bookshelf.translate`，随既有 setItem 拦截同步到 app_settings。
const TR_KEY = "bookshelf.translate";
const TR_DEF = { engine: "free", targetLang: "auto", openai: { baseUrl: "", apiKey: "", model: "gpt-4o-mini" } };
let translateCfg = { ...TR_DEF, openai: { ...TR_DEF.openai } };
try {
  const s = JSON.parse(localStorage.getItem(TR_KEY) || "{}");
  Object.assign(translateCfg, s || {});
  translateCfg.openai = { ...TR_DEF.openai, ...(s && s.openai ? s.openai : {}) };
} catch (e) {}
if (!["free", "openai"].includes(translateCfg.engine)) translateCfg.engine = "free";
if (!["auto", "zh-CN", "en"].includes(translateCfg.targetLang)) translateCfg.targetLang = "auto";
// 0.2.12 功能4：清理测试 mock 残留（127.0.0.1 / localhost 临时端点），迁移为空并回退免费引擎。
if (/^https?:\/\/(127\.0\.0\.1|localhost)(:\d+)?/i.test(translateCfg.openai.baseUrl || "")) {
  translateCfg.openai.baseUrl = "";
  if (translateCfg.engine === "openai") translateCfg.engine = "free";
  saveTranslateCfg();
}
function saveTranslateCfg() {
  try { localStorage.setItem(TR_KEY, JSON.stringify(translateCfg)); } catch (e) {}
}
function trRequest(text, dstOverride) {
  return {
    text, engine: translateCfg.engine, src: "auto", dst: dstOverride || translateCfg.targetLang,
    baseUrl: translateCfg.openai.baseUrl || undefined,
    apiKey: translateCfg.openai.apiKey || undefined,
    model: translateCfg.openai.model || undefined,
  };
}
/// 英文短词（优先词典）：无中文、≤40 字符、以字母开头、只含字母/连字符/单空格。
function isShortEnglish(s) {
  const t = s.trim();
  return t.length > 0 && t.length <= 40 && /^[A-Za-z][A-Za-z\- ]*$/.test(t) && !/ {2,}/.test(t);
}
const lookupState = { word: "", target: "auto", dict: null, trans: "", transErr: "" };
function openLookup(text) {
  const w = String(text || "").trim();
  if (!w) { toast("请先选中要查的词或句子"); return; }
  lookupState.word = w;
  lookupState.target = translateCfg.targetLang;
  $("lookupWord").textContent = w.length > 60 ? w.slice(0, 60) + "…" : w;
  $("lookupTarget").value = lookupState.target;
  $("lookupPanel").hidden = false;
  runLookup();
}
function closeLookup() { $("lookupPanel").hidden = true; }
async function runLookup() {
  const w = lookupState.word;
  const body = $("lookupBody");
  lookupState.dict = null; lookupState.trans = ""; lookupState.transErr = "";
  body.innerHTML = '<div class="lookup-load">查询中…</div>';
  const wantDict = w.length <= 40; // 长句只翻译，不查词典
  const offline = typeof navigator !== "undefined" && navigator.onLine === false;
  const jobs = [];
  if (wantDict) {
    jobs.push(invoke("dict_lookup", { word: w })
      .then((r) => { lookupState.dict = r; renderLookup(); }) // 本地词典先渲染
      .catch((e) => { lookupState.dict = { error: String(e) }; renderLookup(); }));
  }
  if (offline) {
    lookupState.transErr = "当前离线：已优先显示本地词典结果，联网后可重试翻译。";
    renderLookup();
  } else {
    jobs.push(invoke("translate_text", { req: trRequest(w, lookupState.target) })
      .then((t) => { lookupState.trans = t; renderLookup(); })
      .catch((e) => { lookupState.transErr = String(e); renderLookup(); }));
  }
  await Promise.all(jobs);
  renderLookup();
}
function speakWord(w) {
  const text = String(w || "").trim();
  if (!text) return;
  try {
    window.speechSynthesis.cancel();
    const u = new SpeechSynthesisUtterance(text);
    u.lang = /[\u4e00-\u9fff]/.test(text) ? "zh-CN" : "en-US";
    u.rate = 0.9;
    window.speechSynthesis.speak(u);
  } catch (e) { toast("发音失败：" + e); }
}
const KIND_LABEL = { pronunciation: "读音", definition: "释义", translation: "双语" };
function hitHtml(hit) {
  const py = (hit.pinyin && hit.pinyin.length)
    ? `<div class="lk-py">${hit.pinyin.map((p) => `<span class="lk-pychip">${escHtml(p)}</span>`).join("")}</div>` : "";
  const ph = (hit.phonetic && hit.kind !== "pronunciation")
    ? `<div class="lk-ph">${escHtml(hit.phonetic)}</div>` : "";
  const def = hit.definition ? `<div class="lk-def">${escHtml(hit.definition).replace(/\n/g, "<br>")}</div>` : "";
  const lic = hit.license ? `<span class="lk-lic">${escHtml(hit.license)}</span>` : "";
  return `<div class="lk-entry"><div class="lk-word">${escHtml(hit.word)}<span class="lk-dict">${escHtml(hit.dict)}</span>${lic}<button class="lk-speak" data-speak="${escHtml(hit.word)}" title="发音">🔊</button></div>${py}${ph}${def}</div>`;
}
function dictSectionHtml() {
  const d = lookupState.dict;
  if (!d) return "";
  if (d.error) return `<div class="lk-sec"><div class="lk-h">词典</div><div class="lk-err">${escHtml(d.error)}</div></div>`;
  let h = '<div class="lk-sec"><div class="lk-h">词典</div>';
  const exact = d.exact || [];
  const prefix = d.prefix || [];
  // 按 kind 分组：读音 → 释义 → 双语 → 其它。
  const order = ["pronunciation", "definition", "translation"];
  const groups = {};
  for (const hit of exact) (groups[hit.kind || "definition"] ||= []).push(hit);
  const kinds = order.filter((k) => groups[k]).concat(Object.keys(groups).filter((k) => !order.includes(k)));
  for (const k of kinds) {
    h += `<div class="lk-kind">${escHtml(KIND_LABEL[k] || k)}</div>`;
    for (const hit of groups[k]) h += hitHtml(hit);
  }
  // 单汉字拼音兜底（无词典命中时）。
  if (!exact.length && d.pinyin && d.pinyin.length) {
    h += `<div class="lk-kind">读音</div><div class="lk-entry"><div class="lk-word">${escHtml(d.word)}<span class="lk-dict">拼音兜底</span><button class="lk-speak" data-speak="${escHtml(d.word)}" title="发音">🔊</button></div><div class="lk-py">${d.pinyin.map((p) => `<span class="lk-pychip">${escHtml(p)}</span>`).join("")}</div></div>`;
  }
  if (d.online) {
    h += `<div class="lk-entry"><div class="lk-word">在线词典<span class="lk-dict">dictionaryapi.dev</span></div><div class="lk-def">${escHtml(d.online).replace(/\n/g, "<br>")}</div></div>`;
  }
  if (!exact.length && !d.online && !(d.pinyin && d.pinyin.length)) {
    // 有启用词典但没查到 ≠ 没装词典：两种空态分开提示。
    h += (d.enabledCount > 0)
      ? '<div class="lk-empty">本地词典无该词条，可看下方翻译结果，或在 设置→翻译与词典 下载更大的词典</div>'
      : '<div class="lk-empty">未导入或启用词典，可在 设置→翻译与词典 导入/启用内置词典</div>';
  }
  if (prefix.length) {
    h += '<div class="lk-prefix">前缀：' + prefix.map((p) => `<button class="lk-pf" data-w="${escHtml(p.word)}">${escHtml(p.word)}</button>`).join("") + "</div>";
  }
  h += "</div>";
  return h;
}
function transSectionHtml() {
  const engineLabel = translateCfg.engine === "openai" ? "自定义接口" : "免费 MyMemory";
  // 中文词本地词典无命中时，翻译就是兜底来源，明确标出来。
  const d = lookupState.dict;
  const fallback = d && !d.error && !(d.exact || []).length && /[\u4e00-\u9fff]/.test(lookupState.word);
  let h = `<div class="lk-sec"><div class="lk-h">翻译<span class="lk-dict">${engineLabel}</span>${fallback ? '<span class="lk-dict">翻译兜底</span>' : ""}</div>`;
  if (lookupState.transErr) {
    h += `<div class="lk-err">${escHtml(lookupState.transErr)}</div>`;
    h += '<div class="lk-errbtns"><button class="lk-mini" id="lkRetry">重试</button><button class="lk-mini" id="lkSwitch">切换引擎</button><button class="lk-mini" id="lkOpenSet">打开设置</button></div>';
  } else if (lookupState.trans) {
    h += `<div class="lk-def lk-trans">${escHtml(lookupState.trans).replace(/\n/g, "<br>")}</div>`;
  } else {
    h += '<div class="lk-empty">翻译中…</div>';
  }
  h += "</div>";
  return h;
}
function isSingleToken(s) {
  const t = String(s || "").trim();
  if (/^[\u4e00-\u9fff]$/.test(t)) return true; // 单汉字
  return /^[A-Za-z][A-Za-z'-]*$/.test(t); // 单个英文单词
}
function renderLookup() {
  // 单字/单词：词典在前；短语/句子：翻译在前。
  const dictFirst = isSingleToken(lookupState.word) || isShortEnglish(lookupState.word);
  $("lookupBody").innerHTML = dictFirst
    ? dictSectionHtml() + transSectionHtml()
    : transSectionHtml() + dictSectionHtml();
  for (const b of $("lookupBody").querySelectorAll(".lk-pf")) {
    b.onclick = () => { lookupState.word = b.dataset.w; $("lookupWord").textContent = b.dataset.w; runLookup(); };
  }
  for (const b of $("lookupBody").querySelectorAll(".lk-speak")) {
    b.onclick = () => speakWord(b.dataset.speak);
  }
  const retry = $("lkRetry"); if (retry) retry.onclick = () => runLookup();
  const sw = $("lkSwitch"); if (sw) sw.onclick = () => { translateCfg.engine = translateCfg.engine === "openai" ? "free" : "openai"; saveTranslateCfg(); runLookup(); };
  const os = $("lkOpenSet"); if (os) os.onclick = () => { closeLookup(); openUiSettings(); switchUiPane("translate"); };
}
function lookupPlainText() {
  const parts = [];
  const d = lookupState.dict;
  if (d && !d.error) {
    for (const hit of d.exact || []) {
      const py = (hit.pinyin && hit.pinyin.length) ? " " + hit.pinyin.join(" ") : "";
      const ph = hit.phonetic ? " " + hit.phonetic : "";
      parts.push(`【${hit.dict}】${hit.word}${ph}${py}\n${hit.definition}`);
    }
    if (d.pinyin && d.pinyin.length && !(d.exact || []).length) parts.push(`【拼音】${d.word} ${d.pinyin.join(" ")}`);
    if (d.online) parts.push(`【在线词典】\n${d.online}`);
  }
  if (lookupState.trans) parts.push(`【翻译】\n${lookupState.trans}`);
  return parts.join("\n\n");
}
// 面板按钮
$("lookupClose").onclick = closeLookup;
$("lookupSettings").onclick = () => { closeLookup(); openUiSettings(); switchUiPane("translate"); };
$("lookupTarget").onchange = () => { lookupState.target = $("lookupTarget").value; runLookup(); };
$("lookupRetranslate").onclick = () => runLookup();
$("lookupCopy").onclick = async () => {
  const txt = lookupPlainText();
  if (!txt) { toast("暂无可复制的结果"); return; }
  toast((await copyText(txt)) ? "已复制到剪贴板" : "复制失败，请手动复制");
};
document.addEventListener("mousedown", (ev) => {
  if (!$("lookupPanel").hidden && !ev.target.closest("#lookupPanel") && !ev.target.closest("#selBar")) closeLookup();
});
// 划词浮层「查词/翻译」入口
$("selTranslate") && ($("selTranslate").onclick = () => {
  const spot = selSpot;
  hideSelBtn();
  openLookup(spot ? spot.text : "");
});
// 朗读运行时状态（提前声明，自动翻页互斥会在初始化期读到它）。
// abortToken：停止/切书/切章时自增，旧回调凭它作废，防止旧 onended 推进新队列。
const ttsState = {
  active: false, paused: false, loading: false, engine: "system",
  queue: [], idx: 0, chapIdx: 0, currentEl: null,
  audio: null, audioUrl: null, utter: null, prefetch: null, abortToken: 0,
};

// ---------- R7 B3-04 每本书独立设置 ----------
// globalRset = 全局（localStorage），rset = 当前生效；本开关打开后改设置只写这本书
let globalRset = { ...rset };
let rsetScope = "global";
let prefsSaveTimer = null;

/// 本书设置只存与全局不同的键；读取时按「全局 + 差异」合并，
/// 这样用户只改过字体的书，仍能跟随之后调整的全局字号。
function rsetDiff() {
  const out = {};
  for (const [k, v] of Object.entries(rset)) {
    if (globalRset[k] !== v) out[k] = v;
  }
  return out;
}

function syncRsetScope() {
  const cb = $("rsBookOnly");
  if (!cb) return;
  cb.checked = rsetScope === "book";
  cb.disabled = !curKey;
  const hint = $("rsScopeHint");
  hint.textContent = rsetScope === "book" ? "只影响这本书，改完即存" : "跟随全局设置";
  hint.classList.toggle("own", rsetScope === "book");
  $("rsResetGlobal").disabled = rsetScope !== "book";
}

/// 存设置：本书模式写库（防抖 400ms），全局模式写 localStorage
function saveRset() {
  if (rsetScope === "book" && curKey) {
    const key = curKey;
    clearTimeout(prefsSaveTimer);
    prefsSaveTimer = setTimeout(() => {
      if (!key) return;
      invoke("book_prefs_set", { key, prefs: JSON.stringify(rsetDiff()) }).catch(() => {});
    }, 400);
    return;
  }
  globalRset = { ...rset };
  try { localStorage.setItem(RS_KEY, JSON.stringify(rset)); } catch (e) {}
}

/// 打开书时把这本书的设置叠到全局上；没设过就用全局
async function loadBookPrefs(key) {
  let saved = null;
  try { saved = await invoke("book_prefs_get", { key }); } catch (e) {}
  if (saved) {
    try {
      const own = JSON.parse(saved);
      rset = { ...globalRset, ...(own && typeof own === "object" ? own : {}) };
      rsetScope = "book";
    } catch (e) {
      rset = { ...globalRset };
      rsetScope = "global";
    }
  } else {
    rset = { ...globalRset };
    rsetScope = "global";
  }
  syncRsetScope();
  applyRset(false);
}

/// 打开/关掉「本书单独设置」；关掉时删掉这本书的记录并回到全局
async function setRsetScope(toBook) {
  if (toBook) {
    rsetScope = "book";
    if (curKey) {
      try { await invoke("book_prefs_set", { key: curKey, prefs: JSON.stringify(rsetDiff()) }); } catch (e) {}
    }
    syncRsetScope();
    toast("这本书已改为单独设置");
  } else {
    rsetScope = "global";
    if (curKey) {
      try { await invoke("book_prefs_clear", { key: curKey }); } catch (e) {}
    }
    rset = { ...globalRset };
    syncRsetScope();
    applyRset(false);
    toast("已恢复全局设置");
  }
}

$("rsBookOnly").onchange = (ev) => setRsetScope(ev.target.checked);
$("rsResetGlobal").onclick = () => setRsetScope(false);

function activePaper() {
  if (rset.autoTheme) {
    const dark = window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches;
    return PAPERS.find((p) => p.id === (dark ? "night" : "paper")) || PAPERS[0];
  }
  if (rset.oled) return BLACK_PAPER;
  return PAPERS.find((p) => p.id === rset.paper) || PAPERS[0];
}

function renderPapers() {
  const host = $("rsetTheme");
  if (!host) return;
  host.innerHTML = "";
  for (const p of PAPERS) {
    const b = document.createElement("button");
    b.type = "button";
    b.dataset.val = p.id;
    b.title = p.label;
    const pv = document.createElement("span");
    pv.className = "pv";
    pv.style.background = p.bg;
    pv.style.color = p.fg;
    pv.style.borderTopColor = p.link;
    const big = document.createElement("b");
    big.textContent = "Aa";
    const small = document.createElement("small");
    small.textContent = p.label;
    pv.append(big, small);
    b.append(pv);
    host.append(b);
  }
}

// R7 B1-08 纸张纹理：纸纹（SVG 噪点）/ 横格 / 方格，全部 CSS 生成，不加图片素材
function paperIsDark() {
  const m = /^#([0-9a-f]{6})$/i.exec(activePaper().bg || "");
  if (!m) return false;
  const n = parseInt(m[1], 16);
  const lum = ((n >> 16) & 255) * 0.299 + ((n >> 8) & 255) * 0.587 + (n & 255) * 0.114;
  return lum < 110;
}

function syncTex() {
  const pages = $("pages");
  const pdf = $("pdfx");
  if (!pages) return;
  // 0.2.8：纹理改走 --r-tex-* 变量，由纸页（分页 .page / 连续 #bookHost / PDF .px-page）叠加
  const setVars = (img, pos, size) => {
    for (const host of [pages, pdf]) {
      if (!host) continue;
      host.style.setProperty("--r-tex-img", img || "none");
      host.style.setProperty("--r-tex-pos", pos || "0 0");
      host.style.setProperty("--r-tex-size", size || "auto");
    }
  };
  // 清掉旧版直接写在 #pages 上的背景，避免与新纸页叠加
  pages.style.backgroundImage = "";
  pages.style.backgroundPosition = "";
  const kind = rset.tex || "none";
  if (kind === "none") {
    setVars("none");
    return;
  }
  const a = Math.min(1, Math.max(0.05, +rset.texA || 0.4));
  const dark = paperIsDark();
  const ink = dark ? "255,255,255" : "0,0,0";
  if (kind === "fiber") {
    // 浓度 0.05–1 映射到噪点透明度：浅纸 0.08–0.30，深色纸面白噪点更显眼，减到 0.03–0.12
    const op = (dark ? 0.03 + a * 0.09 : 0.08 + a * 0.22).toFixed(3);
    const fill = dark ? "#ffffff" : "#000000";
    const svg =
      `<svg xmlns='http://www.w3.org/2000/svg' width='200' height='200'>` +
      `<filter id='f'><feTurbulence type='fractalNoise' baseFrequency='0.55' numOctaves='4' stitchTiles='stitch'/>` +
      `<feColorMatrix type='saturate' values='0'/></filter>` +
      `<rect width='200' height='200' fill='${fill}' filter='url(#f)' opacity='${op}'/></svg>`;
    setVars(`url("data:image/svg+xml,${encodeURIComponent(svg)}")`);
    return;
  }
  if (kind === "parchment") {
    // 羊皮纸：暖色云斑 + 极轻纤维斜纹；深色纸面降低对比、改中性墨色
    const pInk = dark ? "255,255,255" : "96,68,34";
    const p1 = (dark ? 0.03 + a * 0.05 : 0.05 + a * 0.10).toFixed(3);
    const p2 = (dark ? 0.02 + a * 0.035 : 0.035 + a * 0.07).toFixed(3);
    const p3 = (dark ? 0.02 + a * 0.03 : 0.03 + a * 0.05).toFixed(3);
    const img = [
      `radial-gradient(circle at 22% 28%, rgba(${pInk},${p1}) 0, transparent 42%)`,
      `radial-gradient(circle at 76% 70%, rgba(${pInk},${p2}) 0, transparent 46%)`,
      `repeating-linear-gradient(115deg, rgba(${pInk},${p3}) 0 1px, transparent 1px 8px)`,
    ].join(", ");
    setVars(img, "0 0", "260px 200px");
    return;
  }
  // 横线 / 网格：格距跟着行高走，线压在行与行之间的空隙里；深色降低线对比
  const alpha = (dark ? 0.02 + a * 0.07 : 0.04 + a * 0.14).toFixed(3);
  const lh = (+rset.fs || 17) * (+rset.lh || 1.9);
  const gap = Math.max(16, Math.round(lh)) + "px";
  const pos = `0px ${Math.round(lh * 0.95)}px`;
  const hLines = `repeating-linear-gradient(to bottom, rgba(${ink},${alpha}) 0 1px, transparent 1px ${gap})`;
  if (kind === "line") {
    setVars(hLines, pos);
  } else {
    const vLines = `repeating-linear-gradient(to right, rgba(${ink},${alpha}) 0 1px, transparent 1px ${gap})`;
    setVars(`${hLines}, ${vLines}`, pos);
  }
}

/// 0.2.5：把当前阅读主题同步到 PDF 外壳，去掉写死的黑底。
/// 主题源仍是 activePaper()（与 EPUB 同一处），不新建第二套主题状态。
function syncPdfPaper() {
  const host = $("pdfx");
  if (!host) return;
  // 2.1：纸面与反色统一由这里决定（EPUB 主题源仍是 activePaper，不建第二套状态）。
  // 用户点「反色」或当前主题本身就是深色 → 墨迹反白、纸面转深色，保证白字落在深底。
  const invert = !!(pdfx && pdfx.invert);
  const base = activePaper();
  const dark = invert || paperIsDark();
  const paper = invert && !paperIsDark()
    ? (PAPERS.find((p) => p.id === "night") || BLACK_PAPER)
    : base;
  host.style.background = paper.bg;
  host.style.color = paper.fg;
  host.dataset.theme = paper.id;
  host.style.setProperty("--r-paper", paper.bg);
  host.style.setProperty("--r-fg", paper.fg);
  const stage = $("pxStage");
  if (stage) {
    if (dark) stage.dataset.ink = "light";
    else delete stage.dataset.ink;
  }
  for (const sel of [".px-stage", ".px-list", ".px-side", ".px-side .ph", ".px-side-tabs", ".px-foot"]) {
    host.querySelectorAll(sel).forEach((el) => {
      el.style.background = paper.bg;
      el.style.color = paper.fg;
    });
  }
  syncReaderThemeVars();
}

/// 0.2.7：把当前阅读主题 token 复制到挂在 body 下的浮层面板（Aa 设置 / 详情 / 跳转 / 划词条 / 笔记弹窗）。
/// PDF 在前台时从 #pdfx 取（含反色后的夜间纸面），否则从 #reader 取。
function syncReaderThemeVars() {
  const px = $("pdfx");
  const rd = px && !px.hidden ? px : $("reader");
  if (!rd) return;
  const cs = getComputedStyle(rd);
  const keys = [
    "--paper", "--ink", "--ink-2", "--ink-3", "--muted", "--muted-2",
    "--line", "--line-2", "--panel", "--panel-2", "--card", "--input",
    "--soft", "--hover", "--hover-2", "--selected", "--r-paper", "--r-fg",
  ];
  for (const id of ["rsetPanel", "rInfoPanel", "rJump", "selBar", "annPop"]) {
    const el = $(id);
    if (!el) continue;
    for (const k of keys) {
      const v = cs.getPropertyValue(k).trim();
      if (v) el.style.setProperty(k, v);
    }
  }
}

let lastLayoutKey = "";
function applyRset(save = true) {
  const pages = $("pages");
  if (!pages) return;
  // 0.2.11：改样式之前先记下分页视野里的第一句话（Range 不随 CSS 变化失效），
  // 重排校准时回到这句话所在的页；滚动模式 / 未开书 / 切模式时不取。
  const preAnchor =
    !changingMode && curKey && isPaged() && $("reader")?.classList.contains("on") && curSection
      ? firstVisibleRange(curSection, viewRect())
      : null;
  // 0.2.11 第2步：连续滚动模式同样在改样式前记下视野第一句话，排版真正变化后按它重新落位
  const preLoc =
    !changingMode && curKey && !isPaged() && $("reader")?.classList.contains("on") && curSection
      ? locatorAtView()
      : null;
  const paper = activePaper();
  syncPdfPaper();
  const rd = $("reader");
  rd.dataset.theme = paper.id;
  // 顶栏 / 底栏 / 详情弹层跟阅读主题同色（Readest 无边框窗口的做法）
  rd.style.setProperty("--r-paper", paper.bg);
  rd.style.setProperty("--r-fg", paper.fg);
  document.documentElement.style.setProperty("--r-paper", paper.bg);
  document.documentElement.style.setProperty("--r-fg", paper.fg);
  syncReaderThemeVars();
  pages.style.setProperty("--r-fs", rset.fs + "px");
  pages.style.setProperty("--r-lh", String(rset.lh));
  pages.style.setProperty("--r-pg", rset.pg + "em");
  const mg = Math.max(30, +rset.margin || 30);
  const mT0 = Math.min(140, Math.max(0, Number(rset.mT ?? 38) || 0));
  const mB0 = Math.min(140, Math.max(0, Number(rset.mB ?? 46) || 0));
  const mL0 = Math.min(140, Math.max(0, Number(rset.mL ?? 26) || 0));
  const mR0 = Math.min(140, Math.max(0, Number(rset.mR ?? 26) || 0));
  pages.style.setProperty("--r-px", mg + "px");
  pages.style.setProperty("--r-pt", Math.max(30, Math.round(mg * 0.85)) + "px");
  // 0.2.8：四向边距独立变量（连续模式 max-width / 纸页边界也复用同一组值）
  pages.style.setProperty("--r-mt", mT0 + "px");
  pages.style.setProperty("--r-mb", mB0 + "px");
  pages.style.setProperty("--r-ml", mL0 + "px");
  pages.style.setProperty("--r-mr", mR0 + "px");
  pages.style.setProperty("--r-maxw", rset.dir === "vertical" ? "none" : rset.pagew + "px");
  pages.style.setProperty("--r-pagew", rset.pagew + "px");
  pages.style.setProperty("--r-ff", RS_FONT[rset.font] || RS_FONT.wenkai);
  pages.style.setProperty("--r-fw", String(rset.weight));
  pages.style.setProperty("--r-align", rset.align);
  pages.style.setProperty("--r-indent", rset.indent ? "2em" : "0em");
  pages.style.setProperty("--r-ls", (Number(rset.ls) || 0) + "em");
  pages.style.setProperty("--r-gap", Math.min(32, Math.max(24, Number(rset.gap) || PAGED_GAP)) + "px");
  pages.style.setProperty("--r-cols", String(spreadCols()));
  pages.style.setProperty("--r-ink", paper.fg);
  pages.style.setProperty("--r-hl", (HLS[rset.hl] || HLS.gold).color);
  pages.style.setProperty("--r-hla", paper.id === "night" || paper.id === "black" ? "0.28" : "0.45");
  pages.classList.toggle("paged", isPaged());
  // 0.1.81：文字方向。vertical 走竖排横向滚动，rtl 只反转正文文字走向。
  const dir = rset.dir || "ltr";
  pages.dataset.dir = dir;
  pages.style.setProperty("--r-dir", dir === "rtl" ? "rtl" : "ltr");
  pages.style.setProperty("--r-wm", dir === "vertical" ? "vertical-rl" : "horizontal-tb");
  pages.style.setProperty("--r-flowpb", dir === "vertical" ? "34px" : "140px");
  pages.style.setProperty("--r-flowh", dir === "vertical" ? "100%" : "auto");
  // 书页呈现：满版 / 纸页 / 书本（双页时再加一道书缝）
  rd.dataset.sheet = rset.sheet || "off";
  rd.dataset.mode = rset.mode || "single";
  pages.classList.toggle("spread", rset.mode === "double" && (rset.sheet || "off") === "book");
  // 0.1.79：纸页宽度用 JS 直接落到 #bookHost 上 —— 双页必须是两张单页宽并排，
  // 不依赖 CSS 变量链，切换模式立刻生效。
  const host = $("bookHost");
  if (host) {
    host.dataset.v = dir === "vertical" ? "1" : "";
    host.dataset.cols = String(spreadCols());
    const mT = mT0, mB = mB0, mL = mL0, mR = mR0;
    // 0.2.10 C1 二修：host padding 置 0 —— 边距不再由 padding 双扣，改由
    // .paged-viewport 的 offsetX/safeTop 统一消费（hostW=clientWidth 已在测量时只扣一次 mL/mR）。
    host.style.padding = "0px";
    host.style.setProperty("--page-mT", `${mT}px`);
    host.style.setProperty("--page-mR", `${mR}px`);
    host.style.setProperty("--page-mB", `${mB}px`);
    host.style.setProperty("--page-mL", `${mL}px`);
    // 0.2.10 C1：顶栏 / 底栏实际高度同步到 #reader（供分页安全区与滚动 scroll-padding 消费），
    // 若此刻量不到（尚未布局）则回退 CSS 默认值，measurePaged 会再校准一次。
    rd.style.setProperty("--topbar-h", readTopBarH() + "px");
    rd.style.setProperty("--bottombar-h", readBottomBarH() + "px");
    if (rset.mode === "scroll") {
      host.style.width = "";
      host.style.maxWidth = "";
      host.style.margin = "";
    } else {
      const pw = Math.max(320, Number(rset.pagew) || 780);
      // 双页铺满正文区；单页（含窄窗回退）按设定页宽居中。
      host.style.width = spreadCols() === 2 ? "100%" : `min(100%, ${pw}px)`;
      host.style.maxWidth = "none";
      host.style.margin = "0 auto";
    }
  }
  // 页眉页脚：剩余章节 / 页数 / 时间 / 电量各自可关
  const vis = (id, on) => {
    const el = $(id);
    if (el) el.style.display = on ? "" : "none";
  };
  vis("ftPage", rset.hdrPage !== false);
  vis("chapLeft", rset.hdrLeft !== false);
  vis("ftLeft", rset.hdrLeft !== false);
  vis("ftClock", rset.hdrTime !== false);
  vis("ftBatt", rset.hdrBatt !== false);
  const turnNow = turnAnimOf();
  pages.dataset.turn = turnNow;
  if ($("bookHost")) $("bookHost").dataset.turn = turnNow;
  if (host && host.shadowRoot) cancelTurnAnimations(host.shadowRoot, host.shadowRoot.querySelector(".flow"));
  if (!isPaged()) {
    const flow = $("bookHost").shadowRoot && $("bookHost").shadowRoot.querySelector(".flow");
    if (flow) flow.style.transform = "";
  }
  if ($("viewModes"))
    for (const b of $("viewModes").children) b.classList.toggle("on", b.dataset.mode === rset.mode);
  if (!changingMode && curKey && isPaged() && $("reader").classList.contains("on")) {
    // 0.2.10 C1：四向边距 / 页宽 / 间隙变化后，列宽与分页数立刻重算 —— 同步量一次
    // 立即生效（无需切换其他设置或重开书），等字体替换后再补一次校准。
    // 0.2.11：锚点必须在样式改完之前取 —— 此时 DOM 未变但 CSS 已更新，所以 applyRset
    // 开头就先记下第一句话，三次校准都以它为准，位置不会一次比一次漂。
    const remeasure = () => remeasurePagedPreserve(preAnchor);
    remeasure();
    setTimeout(remeasure, 60);
    setTimeout(remeasure, 260);
    if (document.fonts && document.fonts.ready) document.fonts.ready.then(remeasure);
  }
  // 0.2.11 第2步：只有影响排版的设置变了才重新落位（切主题 / 纹理不滚动）
  const lk = layoutKeyOf();
  const relayout = lk !== lastLayoutKey;
  lastLayoutKey = lk;
  if (!changingMode && relayout && preLoc && curKey && !isPaged() && $("reader").classList.contains("on")) {
    requestAnimationFrame(() => { if (seekToLocator(preLoc)) updateReadingProgress(); });
  }
  if (save) saveRset();
  syncRsetUi();
  applyRuler();
  syncTex();
  syncAutoState();
}
function layoutKeyOf() {
  return [rset.fs, rset.lh, rset.pg, rset.font, rset.weight, rset.margin, rset.mT, rset.mB, rset.mL, rset.mR,
    rset.pagew, rset.ls, rset.indent, rset.align, rset.dir, rset.gap, rset.sheet, spreadCols()].join("|");
}

function syncRsetUi() {
  const font = $("rsetFont");
  if (!font) return;
  font.value = rset.font;
  for (const b of $("rsetWeight").children) b.classList.toggle("on", +b.dataset.val === +rset.weight);
  $("rsFs").value = rset.fs;
  $("rsFsV").textContent = rset.fs + " px";
  $("rsLh").value = rset.lh;
  $("rsLhV").textContent = Number(rset.lh).toFixed(2);
  $("rsLs").value = rset.ls;
  $("rsLsV").textContent = Number(rset.ls).toFixed(2) + " em";
  $("rsPw").value = rset.pagew;
  $("rsPwV").textContent = rset.pagew + " px";
  $("rsPg").value = rset.pg;
  $("rsPgV").textContent = Number(rset.pg).toFixed(2) + " em";
  $("rsMt").value = rset.mT; $("rsMtV").textContent = rset.mT + " px";
  $("rsMb").value = rset.mB; $("rsMbV").textContent = rset.mB + " px";
  $("rsMl").value = rset.mL; $("rsMlV").textContent = rset.mL + " px";
  $("rsMr").value = rset.mR; $("rsMrV").textContent = rset.mR + " px";
  $("rsGap").value = rset.gap; $("rsGapV").textContent = rset.gap + " px";
  for (const b of $("rsetAlign").children) b.classList.toggle("on", b.dataset.val === rset.align);
  for (const b of $("rsetTheme").children) b.classList.toggle("on", b.dataset.val === rset.paper);
  for (const b of $("rsetHl").children) b.classList.toggle("on", b.dataset.val === rset.hl);
  for (const b of $("rsetTex").children) b.classList.toggle("on", b.dataset.val === (rset.tex || "none"));
  for (const b of $("rsetSheet").children) b.classList.toggle("on", b.dataset.val === (rset.sheet || "off"));
  $("rsTex").value = rset.texA;
  $("rsTexV").textContent = Number(rset.texA).toFixed(2);
  $("rsTex").classList.toggle("dim", (rset.tex || "none") === "none");
  $("rsOled").checked = !!rset.oled;
  if ($("rsAutoTheme")) $("rsAutoTheme").checked = !!rset.autoTheme;
  $("rsHdrPage").checked = rset.hdrPage !== false;
  $("rsHdrLeft").checked = rset.hdrLeft !== false;
  $("rsHdrTime").checked = rset.hdrTime !== false;
  $("rsHdrBatt").checked = rset.hdrBatt !== false;
  for (const b of $("rsetTurnAnim").children) b.classList.toggle("on", b.dataset.val === turnAnimOf());
  updateTurnAnimNote();
  $("rsClickTurn").checked = rset.clickTurn !== false;
  $("rsIndent").checked = !!rset.indent;
  for (const b of $("rsetMode").children) b.classList.toggle("on", b.dataset.val === rset.mode);
  if ($("rsetDir"))
    for (const b of $("rsetDir").children) b.classList.toggle("on", b.dataset.val === (rset.dir || "ltr"));
  $("rsWheel").checked = !!rset.wheel;
  if ($("rsRuler")) {
    $("rsRuler").checked = !!rset.ruler;
    for (const b of $("rsetRMode").children) b.classList.toggle("on", b.dataset.val === rset.rulerMode);
    for (const b of $("rsetRCol").children) b.classList.toggle("on", b.dataset.val === rset.rulerCol);
    $("rsRa").value = rset.rulerA;
    $("rsRaV").textContent = Number(rset.rulerA).toFixed(2);
    $("rsRh").value = rset.rulerH;
    $("rsRhV").textContent = rset.rulerH + " px";
    $("rsRlw").value = rset.rulerLW;
    $("rsRlwV").textContent = rset.rulerLW + " px";
    $("rsRShade").checked = !!rset.rulerShade;
    $("rsRo").value = rset.rulerO;
    $("rsRoV").textContent = Number(rset.rulerO).toFixed(2);
    // 单线模式不画色带、色带模式不画线，对应控件淡出提示
    const bandOn = rset.rulerMode !== "line";
    const lineOn = rset.rulerMode !== "band";
    $("rsRa").classList.toggle("dim", !bandOn);
    $("rsRh").classList.toggle("dim", !bandOn);
    $("rsRlw").classList.toggle("dim", !lineOn);
  }
  if ($("rsAuto")) {
    $("rsAuto").checked = !!rset.auto;
    $("rsAs").value = Math.min(90, Math.max(5, rset.autoSec));
    $("rsAsV").textContent = $("rsAs").value + " 秒";
  }
  const sample = $("rsSample");
  if (sample) {
    const paper = activePaper();
    sample.style.fontSize = rset.fs + "px";
    sample.style.lineHeight = rset.lh;
    sample.style.fontWeight = String(rset.weight);
    sample.style.fontFamily = RS_FONT[rset.font] || RS_FONT.wenkai;
    sample.style.textAlign = rset.align;
    sample.style.textIndent = rset.indent ? "2em" : "0";
    sample.style.letterSpacing = (Number(rset.ls) || 0) + "em";
    sample.style.color = paper.fg;
    sample.style.background = paper.bg;
  }
  syncRsetScope();
}

function setRsetOpen(open) {
  $("rsetPanel").classList.toggle("on", open);
  $("rsetMask").classList.toggle("on", open);
  if (open) showReaderBars();
  else armReaderBars();
}
$("rsetBtn").onclick = () => setRsetOpen(!$("rsetPanel").classList.contains("on"));
$("rsetClose").onclick = () => setRsetOpen(false);
$("rsetClose2").onclick = () => setRsetOpen(false);
$("rsetMask").onclick = () => setRsetOpen(false);
$("rsetTabs").onclick = (ev) => {
  const b = ev.target.closest("button[data-tab]");
  if (!b) return;
  for (const x of $("rsetTabs").children) x.classList.toggle("on", x === b);
  for (const p of $("rsetPanel").querySelectorAll(".pane"))
    p.classList.toggle("on", p.dataset.pane === b.dataset.tab);
  if (b.dataset.tab === "tts") fillTtsSettings();
};

// ---------- 0.2.12 朗读设置面板 ----------
function ttsFillVoiceSelect() {
  const sel = $("rsTtsVoice");
  if (!sel) return;
  sel.innerHTML = "";
  const eng = ttsCfg.engine;
  if (eng === "system") {
    let vs = [];
    try { vs = (window.speechSynthesis.getVoices() || []).filter((v) => /^zh/i.test(v.lang)); } catch (e) {}
    if (!vs.length) { const o = document.createElement("option"); o.value = ""; o.textContent = "系统默认中文语音"; sel.appendChild(o); }
    for (const v of vs) { const o = document.createElement("option"); o.value = v.name; o.textContent = `${v.name}（${v.lang}）`; sel.appendChild(o); }
    sel.disabled = false;
  } else if (eng === "edge") {
    for (const v of TTS_EDGE_VOICES) { const o = document.createElement("option"); o.value = v.id; o.textContent = v.name; sel.appendChild(o); }
    sel.disabled = false;
  } else {
    const o = document.createElement("option"); o.value = ttsCfg.custom.voice || "alloy"; o.textContent = `自定义：${ttsCfg.custom.voice || "alloy"}（在下方填写）`; sel.appendChild(o);
    sel.disabled = true;
  }
  sel.value = ttsCfg.voice || (sel.options[0] ? sel.options[0].value : "");
}

function fillTtsSettings() {
  for (const b of $("rsTtsEngine").children) b.classList.toggle("on", b.dataset.val === ttsCfg.engine);
  ttsFillVoiceSelect();
  $("rsTtsRate").value = ttsCfg.rate;
  $("rsTtsRateV").textContent = ttsCfg.rate.toFixed(1) + "×";
  $("rsTtsPitch").value = ttsCfg.pitch;
  $("rsTtsPitchV").textContent = ttsCfg.pitch.toFixed(1) + "×";
  $("rsTtsAutoTurn").checked = !!ttsCfg.autoTurn;
  $("rsTtsCustom").hidden = ttsCfg.engine !== "custom";
  $("rsTtsBaseUrl").value = ttsCfg.custom.baseUrl || "";
  $("rsTtsApiKey").value = "";
  $("rsTtsApiKey").placeholder = ttsCfg.custom.apiKey ? "已保存（留空不修改）" : "sk-...";
  $("rsTtsModel").value = ttsCfg.custom.model || "tts-1";
  $("rsTtsCustomVoice").value = ttsCfg.custom.voice || "alloy";
  // 未配置 custom 时禁用自定义引擎选项并说明原因
  const customBtn = $("rsTtsEngine").querySelector('[data-val="custom"]');
  const ready = !!(ttsCfg.custom.baseUrl && ttsCfg.custom.apiKey);
  if (customBtn) {
    customBtn.title = ready ? "自定义 OpenAI 兼容接口" : "需先在下方填写 Base URL 与 API Key";
    customBtn.classList.toggle("disabled", !ready && ttsCfg.engine !== "custom");
  }
}

$("rsTtsEngine").onclick = (ev) => {
  const b = ev.target.closest("button[data-val]");
  if (!b) return;
  ttsCfg.engine = b.dataset.val;
  if (ttsCfg.engine === "edge" && !ttsCfg.voice) ttsCfg.voice = TTS_EDGE_VOICES[0].id;
  if (ttsCfg.engine === "system") ttsCfg.voice = "";
  saveTtsCfg(); fillTtsSettings();
};
$("rsTtsVoice").onchange = () => { ttsCfg.voice = $("rsTtsVoice").value; saveTtsCfg(); };
$("rsTtsRate").oninput = () => { ttsCfg.rate = +$("rsTtsRate").value; $("rsTtsRateV").textContent = ttsCfg.rate.toFixed(1) + "×"; saveTtsCfg(); };
$("rsTtsPitch").oninput = () => { ttsCfg.pitch = +$("rsTtsPitch").value; $("rsTtsPitchV").textContent = ttsCfg.pitch.toFixed(1) + "×"; saveTtsCfg(); };
$("rsTtsAutoTurn").onchange = () => { ttsCfg.autoTurn = $("rsTtsAutoTurn").checked; saveTtsCfg(); };
$("rsTtsBaseUrl").onchange = () => { ttsCfg.custom.baseUrl = $("rsTtsBaseUrl").value.trim(); saveTtsCfg(); fillTtsSettings(); };
$("rsTtsApiKey").onchange = () => { const v = $("rsTtsApiKey").value.trim(); if (v) { ttsCfg.custom.apiKey = v; saveTtsCfg(); } $("rsTtsApiKey").value = ""; fillTtsSettings(); };
$("rsTtsModel").onchange = () => { ttsCfg.custom.model = $("rsTtsModel").value.trim() || "tts-1"; saveTtsCfg(); };
$("rsTtsCustomVoice").onchange = () => { ttsCfg.custom.voice = $("rsTtsCustomVoice").value.trim() || "alloy"; saveTtsCfg(); ttsFillVoiceSelect(); };
$("rsTtsTest").onclick = async () => {
  const msg = $("rsTtsTestMsg");
  msg.hidden = false; msg.textContent = "正在合成「你好」…";
  try {
    const buf = await invoke("tts_synthesize", { req: {
      engine: "custom", text: "你好，欢迎使用书格朗读。",
      voice: ttsCfg.custom.voice || "alloy", rate: ttsCfg.rate, pitch: ttsCfg.pitch,
      baseUrl: ttsCfg.custom.baseUrl, apiKey: ttsCfg.custom.apiKey, model: ttsCfg.custom.model || "tts-1",
    } });
    const url = URL.createObjectURL(new Blob([buf], { type: "audio/mpeg" }));
    const a = new Audio(url);
    a.onended = () => URL.revokeObjectURL(url);
    await a.play();
    msg.textContent = "测试成功：已播放合成音频。";
  } catch (e) {
    msg.textContent = "测试失败：" + String((e && e.message) || e);
  }
};
// 系统语音列表异步就绪后刷新下拉
try { window.speechSynthesis.addEventListener("voiceschanged", () => { if (ttsCfg.engine === "system" && $("rsTtsVoice")) ttsFillVoiceSelect(); }); } catch (e) {}
// 辅助面板里的「语音朗读」入口：跳到朗读 tab
$("rsOpenTts") && ($("rsOpenTts").onclick = () => {
  for (const x of $("rsetTabs").children) x.classList.toggle("on", x.dataset.tab === "tts");
  for (const p of $("rsetPanel").querySelectorAll(".pane")) p.classList.toggle("on", p.dataset.pane === "tts");
  fillTtsSettings();
});
$("rsOpenTranslate") && ($("rsOpenTranslate").onclick = () => { openUiSettings(); switchUiPane("translate"); });
$("rsetFont").onchange = () => {
  rset.font = $("rsetFont").value;
  applyRset();
};
$("rsetWeight").onclick = (ev) => {
  const b = ev.target.closest("button[data-val]");
  if (!b) return;
  rset.weight = +b.dataset.val;
  applyRset();
};
$("rsetAlign").onclick = (ev) => {
  const b = ev.target.closest("button[data-val]");
  if (!b) return;
  rset.align = b.dataset.val;
  applyRset();
};
$("rsetMode").onclick = (ev) => {
  const b = ev.target.closest("button[data-val]");
  if (!b) return;
  setMode(b.dataset.val);
};
// 0.1.81：文字方向。竖排若当前是分页，先切回连续滚动再改方向。
$("rsetDir").onclick = (ev) => {
  const b = ev.target.closest("button[data-val]");
  if (!b) return;
  const v = b.dataset.val;
  if (v === rset.dir) return;
  if (v === "vertical" && isPaged()) {
    rset.dir = "vertical";
    setMode("scroll");
    toast("竖排只支持连续滚动，已切到连续滚动");
    return;
  }
  // 换方向会重排版面，先记住当前读到哪，再滚回去
  const anchor = curKey && curSection ? currentAnchor() : null;
  rset.dir = v;
  applyRset();
  if (anchor && !isPaged() && chapters[anchor.idx]) {
    const href = chapters[anchor.idx].href;
    const seek = () => scrollToHref(href, anchor.ratio);
    requestAnimationFrame(() => {
      seek();
      setTimeout(seek, 220);
    });
  }
};
$("rsetTheme").onclick = (ev) => {
  const b = ev.target.closest("button[data-val]");
  if (!b) return;
  rset.paper = b.dataset.val;
  rset.oled = false;
  applyRset();
};
$("rsetHl").onclick = (ev) => {
  const b = ev.target.closest("button[data-val]");
  if (!b) return;
  rset.hl = b.dataset.val;
  applyRset();
};
$("rsOled").onchange = () => {
  rset.oled = $("rsOled").checked;
  applyRset();
};
$("rsAutoTheme").onchange = () => { rset.autoTheme = $("rsAutoTheme").checked; applyRset(); };
$("rsHdrPage").onchange = () => { rset.hdrPage = $("rsHdrPage").checked; applyRset(); };
$("rsHdrLeft").onchange = () => { rset.hdrLeft = $("rsHdrLeft").checked; applyRset(); };
$("rsHdrTime").onchange = () => { rset.hdrTime = $("rsHdrTime").checked; applyRset(); };
$("rsHdrBatt").onchange = () => { rset.hdrBatt = $("rsHdrBatt").checked; applyRset(); };
$("rsClickTurn").onchange = () => { rset.clickTurn = $("rsClickTurn").checked; applyRset(); };
$("rsetTurnAnim").onclick = (ev) => {
  const b = ev.target.closest("button[data-val]");
  if (!b) return;
  rset.turnAnim = b.dataset.val;
  applyRset();
};
$("rsetTex").onclick = (ev) => {
  const b = ev.target.closest("button[data-val]");
  if (!b) return;
  rset.tex = b.dataset.val;
  applyRset();
};
$("rsetSheet").onclick = (ev) => {
  const b = ev.target.closest("button[data-val]");
  if (!b) return;
  rset.sheet = b.dataset.val;
  applyRset();
};
$("rsTex").oninput = () => { rset.texA = +$("rsTex").value; applyRset(); };
$("rsFs").oninput = () => { rset.fs = +$("rsFs").value; applyRset(); };
$("rsLh").oninput = () => { rset.lh = +$("rsLh").value; applyRset(); };
$("rsLs").oninput = () => { rset.ls = +$("rsLs").value; applyRset(); };
$("rsPw").oninput = () => { rset.pagew = +$("rsPw").value; applyRset(); };
$("rsPg").oninput = () => { rset.pg = +$("rsPg").value; applyRset(); };
$("rsMt").oninput = () => { rset.mT = +$("rsMt").value; applyRset(); };
$("rsMb").oninput = () => { rset.mB = +$("rsMb").value; applyRset(); };
$("rsMl").oninput = () => { rset.mL = +$("rsMl").value; applyRset(); };
$("rsMr").oninput = () => { rset.mR = +$("rsMr").value; applyRset(); };
$("rsGap").oninput = () => { rset.gap = +$("rsGap").value; applyRset(); };
$("rsIndent").onchange = () => { rset.indent = $("rsIndent").checked; applyRset(); };
$("rsWheel").onchange = () => { rset.wheel = $("rsWheel").checked; applyRset(); };
$("rsRuler").onchange = () => { rset.ruler = $("rsRuler").checked; applyRset(); };
$("rsRh").oninput = () => { rset.rulerH = +$("rsRh").value; applyRset(); };
$("rsRo").oninput = () => { rset.rulerO = +$("rsRo").value; applyRset(); };
$("rsRa").oninput = () => { rset.rulerA = +$("rsRa").value; applyRset(); };
$("rsRlw").oninput = () => { rset.rulerLW = +$("rsRlw").value; applyRset(); };
$("rsRShade").onchange = () => { rset.rulerShade = $("rsRShade").checked; applyRset(); };
$("rsetRMode").onclick = (ev) => {
  const b = ev.target.closest("button[data-val]");
  if (!b) return;
  rset.rulerMode = b.dataset.val;
  applyRset();
};
$("rsetRCol").onclick = (ev) => {
  const b = ev.target.closest("button[data-val]");
  if (!b) return;
  rset.rulerCol = b.dataset.val;
  applyRset();
};
$("rsAuto").onchange = () => { rset.auto = $("rsAuto").checked; if (rset.auto && ttsState.active) ttsStop(); applyRset(); };
$("rsAs").oninput = () => {
  rset.autoSec = +$("rsAs").value;
  autoLeft = rset.autoSec;
  applyRset();
};
$("rsetReset").onclick = () => {
  const mode = rset.mode;
  rset = { ...RS_DEF, mode };
  applyRset();
};
renderPapers();
applyRset(false);
// 自动主题：跟随系统深色 / 浅色
try {
  matchMedia("(prefers-color-scheme: dark)").addEventListener("change", () => {
    if (rset.autoTheme) applyRset();
  });
} catch (e) {}

// ---------- R5-08 阅读尺 / R7 B1-07 色带 · 单线 · 线宽 · 浓度 ----------
let rulerY = 0;
let _rulerCache = { key: "", rgb: "122,92,58" };

// 把选中的颜色（含跟随主题的 accent）解析成 "r,g,b"，供 rgba 直接拼
function rulerRgb() {
  const accent = getComputedStyle(document.documentElement).getPropertyValue("--accent").trim();
  const key = rset.rulerCol + "|" + accent;
  if (_rulerCache.key === key) return _rulerCache.rgb;
  const fixed = { gold: "#f2c86b", green: "#a9d7a0", blue: "#9cc7ea", rose: "#efa6b0" };
  const c = fixed[rset.rulerCol] || accent || "#7a5c3a";
  const probe = document.createElement("span");
  probe.style.display = "none";
  probe.style.color = c;
  document.body.append(probe);
  const cs = getComputedStyle(probe).color;
  probe.remove();
  const m = cs.match(/(\d+)[,\s]+(\d+)[,\s]+(\d+)/);
  _rulerCache = { key, rgb: m ? `${m[1]},${m[2]},${m[3]}` : "122,92,58" };
  return _rulerCache.rgb;
}

// 三层跟着鼠标走：可关的两侧压暗、色带、定位线；只覆盖正文区，不压顶栏和侧栏
let rulerMouseX = -1;
function moveRuler(y) {
  rulerY = y;
  const pages = $("pages");
  if (!pages || !rset.ruler) return;
  // 0.2.5：阅读尺只覆盖当前正文列，不再横贯整个阅读区（连续/双页都不压空白与侧栏）
  let b = pages.getBoundingClientRect();
  const host = $("bookHost");
  const sr = host && host.shadowRoot;
  if (sr) {
    // 取鼠标所在的那一页 / 列；没有则取第一页。
    // 0.2.8：连续模式补上 .flow（正文列宽），分页模式命中 .page（单页正文宽 / 双页当前活动页宽），
    // 不再回退到整个 #pages 导致阅读尺撑满全屏。
    const sheets = [...sr.querySelectorAll(".page, .flow, .chap, .column, section[data-sheet], .sheet")];
    const hit = sheets.find((el) => {
      const r = el.getBoundingClientRect();
      return r.width > 0 && rulerMouseX >= r.left && rulerMouseX <= r.right;
    }) || sheets.find((el) => el.getBoundingClientRect().width > 0);
    if (hit) {
      const r = hit.getBoundingClientRect();
      if (r.width > 0 && r.height > 0) b = r;
    }
  }
  if (!b.height || !b.width) return;
  const h = Math.min(Math.max(20, +rset.rulerH || 56), b.height);
  const lw = Math.min(8, Math.max(1, +rset.rulerLW || 2));
  const cy = Math.max(0, Math.min(b.height, y - b.top));
  const mode = rset.rulerMode === "line" || rset.rulerMode === "both" ? rset.rulerMode : "band";
  const su = $("rShadeU"), sd = $("rShadeD"), band = $("rBand"), line = $("rLine");
  const shade = !!rset.rulerShade;

  su.classList.toggle("on", shade);
  sd.classList.toggle("on", shade);
  if (shade) {
    const up = Math.max(0, cy - h / 2);
    const dn = Math.max(0, cy + h / 2);
    su.style.cssText = `left:${b.left}px;width:${b.width}px;top:${b.top}px;height:${up}px`;
    sd.style.cssText = `left:${b.left}px;width:${b.width}px;top:${b.top + dn}px;height:${Math.max(0, b.height - dn)}px`;
  }

  band.classList.toggle("on", mode !== "line");
  if (mode !== "line") {
    const up = Math.max(0, cy - h / 2);
    const rgb = rulerRgb();
    const a = Math.min(0.5, Math.max(0.04, +rset.rulerA || 0.16));
    band.style.cssText = `left:${b.left}px;width:${b.width}px;top:${b.top + up}px;height:${Math.min(h, b.height - up)}px;background:rgba(${rgb},${a});box-shadow:inset 0 0 0 1px rgba(${rgb},${Math.min(0.55, a * 2)})`;
  }

  line.classList.toggle("on", mode !== "band");
  if (mode !== "band") {
    const top = Math.max(b.top, Math.min(b.top + b.height - lw, b.top + cy - lw / 2));
    line.style.cssText = `left:${b.left}px;width:${b.width}px;top:${top}px;height:${lw}px;background:rgba(${rulerRgb()},.95);box-shadow:0 0 0 1px rgba(0,0,0,.05)`;
  }
}

function applyRuler() {
  const on = !!rset.ruler && $("reader").classList.contains("on");
  $("ruler").classList.toggle("on", on);
  $("rulerBtn").classList.toggle("on", !!rset.ruler);
  const st = $("ruler").style;
  st.setProperty("--ro", String(rset.rulerO));
  if (on) moveRuler(rulerY || window.innerHeight * 0.55);
}

$("rulerBtn").onclick = () => {
  rset.ruler = !rset.ruler;
  applyRset();
};

// 0.2.12：TTS 耳机按钮 ——  idle 开始朗读，playing 暂停，paused 继续（停止在迷你控制条）
$("ttsBtn") && ($("ttsBtn").onclick = () => ttsToggle());
// 0.2.10 任务B：翻译入口占位（与朗读一样，功能留到后续版本）
$("trBtn") && ($("trBtn").onclick = () => {
  const inPdf = !!(pdfx && !$("pdfx").hidden);
  const sel = inPdf ? window.getSelection() : readerSelection();
  openLookup(sel ? String(sel).trim() : "");
});

document.addEventListener("keydown", (ev) => {
  if (ev.key !== "r" && ev.key !== "R") return;
  const t = ev.target;
  if (t && (t.tagName === "INPUT" || t.tagName === "TEXTAREA")) return;
  if (!$("reader").classList.contains("on")) return;
  if (ev.ctrlKey || ev.metaKey || ev.altKey) return;
  ev.preventDefault();
  rset.ruler = !rset.ruler;
  applyRset();
});

$("pages").addEventListener("mousemove", (ev) => {
  rulerMouseX = ev.clientX;
  moveRuler(ev.clientY);
});
$("pages").addEventListener("scroll", () => {
  if (rset.ruler) moveRuler(rulerY);
});
window.addEventListener("resize", () => {
  if (rset.ruler) moveRuler(rulerY);
});

// ---------- R5-12 沉浸阅读 / 全屏 / 快捷键 ----------

let immers = false;

function syncImmers() {
  $("reader").classList.toggle("immers", immers);
  // 进出沉浸都从"隐藏控件"开始，靠鼠标靠近边缘再滑出
  $("reader").classList.remove("show-chrome");
  $("reader").classList.remove("show-foot");
  $("immersBtn").textContent = immers ? "⛶ 沉浸中" : "⛶ 沉浸";
  $("immersBtn").classList.toggle("on", immers);
  $("immersExit").classList.toggle("on", immers);
}

async function setImmersive(on) {
  on = !!on;
  if (on === immers) return;
  immers = on;
  if (on) {
    clearTimeout(barTimer);
    $("reader").classList.remove("bar-idle");
    // 沉浸时收起设置面板，正文区全屏
    $("rsetPanel").classList.remove("on");
  } else {
    showReaderBars();
    armReaderBars();
  }
  syncImmers();
  try {
    await invoke("set_immersive", { on });
  } catch (e) {
    console.warn("沉浸窗口设置失败", e);
  }
  // 去掉边框 / 进全屏后窗口尺寸变了，分页要重新量一次
  requestAnimationFrame(() => {
    if (curKey && isPaged()) {
      measurePaged();
      goPage(Math.min(paged.page, paged.total - 1), true);
    }
    if (rset.ruler) moveRuler(rulerY);
  });
}

let barTimer = null;
let immersChromeTimer = null; // 旧调用点保留，避免 TDZ / 未声明

// 0.2.4：阅读器顶栏自动隐藏 —— EPUB(#reader) 与 PDF(#pdfx) 共用同一套 show/hide。
// 参数：距宿主顶部 <= 72px 热区滑出，离开 1.2s 自动收起；拖进度条 / 焦点在菜单 /
// 划词菜单打开 / header 悬停时不收。两套阅读器只共用这里的函数，不再各写一套。
const CHROME_HIDE_MS = 1200;
const CHROME_HOT_ZONE = 72;
let footTimer = null;

/// 当前活跃阅读器外壳：PDF 打开时优先 PDF，否则 EPUB
function activeChromeHost() {
  const pdf = $("pdfx");
  if (pdf && !pdf.hidden) return pdf;
  const rd = $("reader");
  if (rd && rd.classList.contains("on")) return rd;
  return null;
}

/// 这些状态下顶栏锁住不自动收起：焦点在菜单 / 划词条打开 / header 悬停
function chromeLocked(host) {
  const sel = $("selBar");
  if (sel && sel.classList.contains("on")) return true;
  const rset = $("rsetPanel");
  if (rset && rset.classList.contains("on")) return true;
  const rj = $("rJump");
  if (rj && rj.classList.contains("on")) return true;
  const head = host && host.querySelector("header");
  if (head && (head.matches(":hover") || head.contains(document.activeElement))) return true;
  return false;
}

/// 0.2.8 Batch 5C.2：底栏独立锁定判断（进度条拖拽 / 底栏悬停 / 菜单），不与顶栏共用
function footLocked(host) {
  const prog = $("rProg");
  if (prog && prog.classList.contains("drag")) return true;
  const pxProg = $("pxProg");
  if (pxProg && pxProg.classList.contains("drag")) return true;
  const sel = $("selBar");
  if (sel && sel.classList.contains("on")) return true;
  const rset = $("rsetPanel");
  if (rset && rset.classList.contains("on")) return true;
  const rj = $("rJump");
  if (rj && rj.classList.contains("on")) return true;
  const foot = host && host.querySelector(".status, .px-foot");
  if (foot && (foot.matches(":hover") || foot.contains(document.activeElement))) return true;
  return false;
}

function footShow(host, ms) {
  if (!host) return;
  clearTimeout(footTimer);
  host.classList.add("show-foot");
  if (ms) footArm(host, ms);
}

function footArm(host, ms = CHROME_HIDE_MS) {
  clearTimeout(footTimer);
  if (!host) return;
  footTimer = setTimeout(() => {
    if (!host.classList.contains("show-foot")) return;
    if (footLocked(host)) { footArm(host, ms); return; }
    host.classList.remove("show-foot");
  }, ms);
}

/// 显示顶栏；传 ms 则顺便安排收起
function chromeShow(host, ms) {
  if (!host) return;
  clearTimeout(barTimer);
  host.classList.add("show-chrome");
  host.classList.remove("bar-idle");
  if (ms) chromeArm(host, ms);
}

/// 安排顶栏在 ms 后收起；被锁住则继续等，避免改到一半工具栏消失
function chromeArm(host, ms = CHROME_HIDE_MS) {
  clearTimeout(barTimer);
  if (!host) return;
  barTimer = setTimeout(() => {
    if (!host.classList.contains("show-chrome")) return;
    if (chromeLocked(host)) { chromeArm(host, ms); return; }
    host.classList.remove("show-chrome");
  }, ms);
}

// 兼容既有调用点（不新建第二套实现）
function showReaderBars() {
  const host = activeChromeHost();
  if (!host) return;
  chromeShow(host);
  const rd = $("reader");
  if (rd && rd !== host) rd.classList.remove("bar-idle");
}
function armReaderBars(ms = CHROME_HIDE_MS) {
  const host = activeChromeHost();
  chromeArm(host, ms);
  footArm(host, ms);
}

document.addEventListener("mousemove", (ev) => {
  const host = activeChromeHost();
  if (!host) return;
  const r = host.getBoundingClientRect();
  // 0.2.8 Batch 5A.5：热区必须同时满足「宿主尺寸有效」且「鼠标在宿主/窗口内」；
  // 移到窗口外任务栏时 clientY 可能仍很小或为负，不能只算 clientY - top <= 72。
  const inside = r.width > 0 && r.height > 0 &&
    ev.clientX >= r.left && ev.clientX <= r.right &&
    ev.clientY >= r.top && ev.clientY <= r.bottom;
  if (!inside) {
    if (host.classList.contains("show-chrome")) chromeArm(host);
    if (host.classList.contains("show-foot")) footArm(host);
    return;
  }
  const nearTop = ev.clientY - r.top <= CHROME_HOT_ZONE;
  const nearBottom = ev.clientY >= r.bottom - CHROME_HOT_ZONE;
  const head = host.querySelector("header");
  const foot = host.querySelector(".status, .px-foot");
  // 0.2.8 Batch 5C.2：顶部热区只显示顶栏；底部热区只显示底栏；两者互不触发
  if (nearTop || (head && head.contains(ev.target))) {
    chromeShow(host);
    if (host.classList.contains("show-foot") && !(foot && foot.contains(ev.target))) footArm(host);
    return;
  }
  if (nearBottom || (foot && foot.contains(ev.target))) {
    footShow(host);
    if (host.classList.contains("show-chrome") && !(head && head.contains(ev.target))) chromeArm(host);
    return;
  }
  if (host.classList.contains("show-chrome")) chromeArm(host);
  if (host.classList.contains("show-foot")) footArm(host);
});
// 鼠标离开窗口 / 窗口失焦 / pointerleave 时延迟收起，避免移向任务栏时顶栏/底栏仍保持显示
const armChromeOnLeave = () => {
  const host = activeChromeHost();
  if (host && host.classList.contains("show-chrome")) chromeArm(host);
  if (host && host.classList.contains("show-foot")) footArm(host);
};
document.addEventListener("mouseleave", armChromeOnLeave);
document.documentElement.addEventListener("mouseleave", armChromeOnLeave);
document.addEventListener("pointerleave", armChromeOnLeave);
window.addEventListener("blur", armChromeOnLeave);
document.querySelector("#reader header").addEventListener("mouseenter", () => chromeShow($("reader")));
document.querySelector("#reader header").addEventListener("mouseleave", () => chromeArm($("reader")));
const pxHeaderEl = document.querySelector("#pdfx > header");
if (pxHeaderEl) {
  pxHeaderEl.addEventListener("mouseenter", () => chromeShow($("pdfx")));
  pxHeaderEl.addEventListener("mouseleave", () => chromeArm($("pdfx")));
}
const rdFootEl = document.querySelector("#reader .status");
if (rdFootEl) {
  rdFootEl.addEventListener("mouseenter", () => footShow($("reader")));
  rdFootEl.addEventListener("mouseleave", () => footArm($("reader")));
}
const pxFootEl = document.querySelector("#pdfx .px-foot");
if (pxFootEl) {
  pxFootEl.addEventListener("mouseenter", () => footShow($("pdfx")));
  pxFootEl.addEventListener("mouseleave", () => footArm($("pdfx")));
}
// 点正文任意处直接收起悬浮栏（和 Readest 一致）；菜单/进度条内点击不算
document.addEventListener("pointerdown", (ev) => {
  const host = activeChromeHost();
  if (!host) return;
  const t = ev.target;
  if (!t || !t.closest) return;
  if (t.closest("header, .status, .px-foot")) return;
  if (t.closest("#rsetPanel,#selBar,#rJump,#rInfoPanel,#rInfoMask,#annPop")) return;
  host.classList.remove("show-chrome");
  host.classList.remove("show-foot");
});
$("immersBtn").onclick = () => setImmersive(!immers);
$("immersExit").onclick = () => setImmersive(false);
window.addEventListener("keydown", (ev) => {
  const activeHost = activeChromeHost();
  if (!activeHost) return;
  if (ev.target && ev.target.closest && ev.target.closest("input,textarea,select")) return;
  // 0.2.8 Batch 5C.3：EPUB / PDF 共用 Ctrl+G 跳转弹窗
  if ((ev.ctrlKey || ev.metaKey) && ev.key.toLowerCase() === "g") {
    ev.preventDefault();
    openJump();
    return;
  }
  if (!$("reader").classList.contains("on")) return;
  if (ev.key === "F11") {
    ev.preventDefault();
    if (READER_MODE) {
      // 阅读窗口：F11 只切「无边框全屏 ↔ 带标题栏的窗口」，控件仍是触边滑出
      setWinFull(!winFull);
      return;
    }
    setImmersive(!immers);
  } else if (ev.key === "Escape") {
    if (READER_MODE && $("rJump").classList.contains("on")) {
      ev.preventDefault();
      closeJump();
      return;
    }
    if (immers) {
      ev.preventDefault();
      setImmersive(false);
    } else if (READER_MODE && winFull) {
      ev.preventDefault();
      setWinFull(false);
    }
  } else if ((ev.ctrlKey || ev.metaKey) && ev.key.toLowerCase() === "w" && READER_MODE) {
    ev.preventDefault();
    closeReaderWindow();
  } else if (!ev.ctrlKey && !ev.metaKey && !ev.altKey && ev.shiftKey && (ev.key === "b" || ev.key === "B")) {
    ev.preventDefault();
    markTempAnchor();
  } else if (!ev.ctrlKey && !ev.metaKey && !ev.altKey && ev.shiftKey && (ev.key === "r" || ev.key === "R")) {
    ev.preventDefault();
    backTempAnchor();
  } else if (!ev.ctrlKey && !ev.metaKey && !ev.altKey && !ev.shiftKey && (ev.key === "b" || ev.key === "B")) {
    ev.preventDefault();
    addBmHere();
  } else if (!ev.ctrlKey && !ev.metaKey && !ev.altKey && !ev.shiftKey && (ev.key === "a" || ev.key === "A")) {
    ev.preventDefault();
    rset.auto = !rset.auto;
    applyRset();
  }
});

// ---------- R5-09 自动翻页 ----------

// 0.2.10 任务B：EPUB 顶栏的自动翻页按钮已图标化，文字只保留状态与倒计时（放图标右侧）；
// PDF 顶栏的自动按钮仍是文字按钮，维持原样。
// 图标常量写在函数内部：本函数在页面初始化早期（applyRset）就会被调用，
// 放在函数外、脚本靠后的位置会因“尚未初始化”报错。
// 0.2.11 收口：图标随运行态切换 —— 未运行显示播放三角（▶），运行中显示暂停双竖线（⏸），
// 与 PDF 顶栏按钮、倒计时角标共用同一份 innerHTML；状态源只有 rset.auto + autoTimer/autoRaf。
function syncAutoBtn() {
  const PLAY_SVG = '<svg class="auto-ico-play" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><polygon points="6 3 20 12 6 21 6 3"/></svg>';
  const PAUSE_SVG = '<svg class="auto-ico-pause" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><line x1="8.5" y1="5" x2="8.5" y2="19"/><line x1="15.5" y1="5" x2="15.5" y2="19"/></svg>';
  const running = !!rset.auto && (!!autoTimer || !!autoRaf);
  const showCnt = running && !!autoTimer && autoLeft > 0;
  const title = running ? "暂停自动翻页" : "开始自动翻页";
  const html = (running ? PAUSE_SVG : PLAY_SVG) + `<span class="auto-badge"${showCnt ? "" : " hidden"}>${showCnt ? autoLeft + "s" : ""}</span>`;
  const b = $("autoBtn");
  if (b) {
    b.classList.toggle("on", running);
    b.classList.toggle("running", running);
    b.title = title;
    b.setAttribute("aria-label", title);
    b.innerHTML = html;
  }
  // 0.2.5：PDF 顶栏的自动按钮共用同一个 rset.auto 状态源（0.2.10 收口：同样图标 + 独立倒计时角标）
  const pb = $("pxAutoBtn");
  if (pb) {
    pb.classList.toggle("on", running);
    pb.classList.toggle("running", running);
    pb.title = title;
    pb.setAttribute("aria-label", title);
    pb.innerHTML = html;
  }
}

// 0.2.10 收口：自动翻页按钮 —— 倒计时不再写进按钮文字（会撑破图标，滚动模式下还会显示 0s），
// 改为按钮下方独立角标；只在分页模式的计时器确实在走、且剩余秒数大于 0 时显示。
// 复用现有 autoTimer / autoLeft，不另起一套计时器。

function stopAuto() {
  if (autoTimer) {
    clearTimeout(autoTimer);
    autoTimer = null;
  }
  if (autoRaf) {
    cancelAnimationFrame(autoRaf);
    autoRaf = 0;
  }
  autoLeft = 0;
  autoSpeed = 0;
  autoLast = 0;
  autoScrollAcc = 0;
  autoUiTick = 0;
  syncAutoBtn();
}

function autoAdvance() {
  if (!curKey) return false;
  // 0.2.5：PDF 复用同一套自动翻页节拍，只把"前进一页"换成 pxStep
  const px = $("pdfx");
  if (px && !px.hidden && pdfx) {
    if (pdfx.page >= pdfx.pages) return false;
    pxStep(1);
    sessMarkAuto();
    return true;
  }
  if (isPaged()) {
    measurePaged();
    if (paged.page < paged.total - 1) {
      goPage(paged.page + 1);
      sessMarkAuto();
      return true;
    }
    if (paged.idx < chapters.length - 1) {
      buildPagedChapter(paged.idx + 1, 0);
      sessMarkAuto();
      return true;
    }
    return false;
  }
  // 0.2.11 收口：连续模式不再有「倒计时结束跳一屏」的分支，一律由 autoFrame 连续滚动；
  // 定时器若在连续模式下被触发，autoTick 会改走 rAF，这里只作为到底/未启动的兜底返回 false
  return false;
}

function sessMarkAuto() {
  if (sess) sess.auto = true;
}

function autoTick() {
  autoTimer = null;
  if (!rset.auto || !readerActive()) return syncAutoBtn();
  // 0.2.11 收口：倒计时只服务 PDF 与分页模式；若开着自动翻页期间切到连续模式，
  // 不再「等倒计时 → 跳一屏」，直接改走 rAF 连续滚动（所有文字格式同一条路径）
  const pxOn = $("pdfx") && !$("pdfx").hidden;
  if (!pxOn && !isPaged()) { startAuto(); return; }
  if (autoLeft <= 1) {
    if (!autoAdvance()) {
      rset.auto = false;
      stopAuto();
      applyRset();
      toast("已到全书末尾，自动翻页已停止");
      return;
    }
    autoLeft = rset.autoSec;
  } else {
    autoLeft--;
  }
  if (rset.auto) autoTimer = setTimeout(autoTick, 1000);
  syncAutoBtn();
}

// ---------- 0.1.72 补全：连续模式的平滑自动滚动（LightRead 方案） ----------

function autoPxPerSec() {
  const pg = $("pages");
  const step = Math.max(160, Math.round(pg.clientHeight * 0.82));
  return step / Math.max(1, rset.autoSec);
}

function autoFrame(ts) {
  autoRaf = 0;
  const pxOn = $("pdfx") && !$("pdfx").hidden;
  if (!rset.auto || !$("reader").classList.contains("on") || !curKey) {
    stopAuto();
    return;
  }
  // 0.2.11 收口：连续滚动途中切到分页 / PDF，不改停而是换回「每 N 秒翻一页」的定时器
  if (isPaged() || pxOn) {
    startAuto();
    return;
  }
  if (!autoLast) {
    autoLast = ts;
    autoRaf = requestAnimationFrame(autoFrame);
    return;
  }
  // 一帧最多推进 1/30 秒：卡帧 / 切回标签页都不补「时间债」
  const dt = Math.min((ts - autoLast) / 1000, 1 / 30);
  autoLast = ts;
  // 速度用 120ms 时间常数指数过渡，调速不会突然跳一截
  autoSpeed += (autoTarget - autoSpeed) * (1 - Math.exp(-dt / 0.12));
  const pg = $("pages");
  const max = Math.max(0, pg.scrollHeight - pg.clientHeight);
  autoRemainder += autoSpeed * dt;
  const whole = Math.trunc(autoRemainder);
  autoRemainder -= whole; // 保留有符号残差，低速时也不抖
  if (whole) {
    const before = pg.scrollTop;
    pg.scrollTop = Math.min(max, before + whole);
    autoScrollAcc += Math.abs(pg.scrollTop - before);
    if (autoScrollAcc >= Math.max(1, pg.clientHeight)) {
      autoScrollAcc = 0;
      sessPage();
      sessMarkAuto();
    }
    // 进度条不必每帧刷：DOM 文本 + 侧栏命中检查放慢到 4 帧一次
    if (++autoUiTick % 4 === 0) updateReadingProgress();
  }
  if (pg.scrollTop >= max - 2) {
    rset.auto = false;
    stopAuto();
    applyRset();
    toast("已到全书末尾，自动阅读已停止");
    return;
  }
  autoRaf = requestAnimationFrame(autoFrame);
}

/// [ / ] 实时调速：改「每屏秒数」，速度按指数过渡跟上
function autoNudge(faster) {
  if (!rset.auto || isPaged()) return;
  rset.autoSec = Math.min(90, Math.max(2, rset.autoSec + (faster ? -1 : 1)));
  autoTarget = autoPxPerSec();
  toast(`自动阅读：约 ${rset.autoSec} 秒/屏`);
}

function startAuto() {
  stopAuto();
  if (!rset.auto || !curKey) return syncAutoBtn();
  if (ttsState.active) ttsStop(); // 自动翻页启动时停掉朗读，避免两个定时器同时翻页
  const pxOn = $("pdfx") && !$("pdfx").hidden;
  if (pxOn || isPaged()) {
    // 0.2.5：PDF 与 EPUB 分页一样走「每 N 秒翻一页」离散定时器，共用速度设置
    autoLeft = rset.autoSec;
    autoTimer = setTimeout(autoTick, 1000);
  } else {
    // 连续模式改 rAF 时间戳积分，不再一秒跳一大截
    autoLast = 0;
    autoSpeed = 0;
    autoTarget = autoPxPerSec();
    autoScrollAcc = 0;
    autoRemainder = 0;
    autoRaf = requestAnimationFrame(autoFrame);
  }
  syncAutoBtn();
}

function syncAutoState() {
  const want = !!rset.auto && readerActive() && !!curKey;
  if (want) {
    if (!autoTimer && !autoRaf) startAuto();
  } else {
    stopAuto();
  }
}

// 手动滚动 / 翻页 / 按键后把倒计时重置，别刚动完就被自动翻走
// 0.2.11 收口：用户主动滚动（滚轮 / 触摸）或按翻页键时，自动翻页一律停下并回到播放图标，
// 不再只重置倒计时（倒计时结束又把用户刚翻到的页翻走）。
const AUTO_NAV_KEYS = new Set(["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "PageUp", "PageDown", "Home", "End", " ", "Spacebar"]);
function userInterruptsAuto() {
  if (!rset.auto || !curKey || (!autoTimer && !autoRaf)) return false;
  rset.auto = false;
  stopAuto();
  applyRset();
  return true;
}
function resetAutoClock(ev) {
  if (ev && ev.type === "keydown") {
    const inField = ev.target && ev.target.closest && ev.target.closest("input,textarea,select");
    if (inField || !AUTO_NAV_KEYS.has(ev.key)) return;
  }
  userInterruptsAuto();
}

$("autoBtn").onclick = () => {
  rset.auto = !rset.auto;
  if (rset.auto && ttsState.active) ttsStop(); // 与朗读互斥
  applyRset();
};

$("pages").addEventListener("wheel", resetAutoClock, { passive: true });
$("pages").addEventListener("touchstart", resetAutoClock, { passive: true });
document.addEventListener("keydown", resetAutoClock);
document.addEventListener("visibilitychange", () => { if (autoRaf) autoLast = 0; });
document.addEventListener("keydown", (ev) => {
  if (ev.target && ev.target.closest && ev.target.closest("input,textarea,select")) return;
  if (ev.key === "[") autoNudge(true);
  else if (ev.key === "]") autoNudge(false);
});

// ---------- 0.2.12 朗读 TTS 引擎 ----------
// 三引擎统一播放接口：system 走 speechSynthesis（离线）；edge/custom 走后端
// tts_synthesize 拿 mp3 二进制 → Blob → Audio。切句排队、高亮跟随、自动翻页互斥。
const ttsSleep = (ms) => new Promise((r) => setTimeout(r, ms));

function ttsSectionOf(idx) {
  const root = $("bookHost").shadowRoot;
  return root ? root.querySelector(`.chap[data-idx="${idx}"]`) : null;
}

// 取一节里的「叶子朗读块」：候选块中不含其它候选块的那些，避免 li>p 重复朗读。
function ttsBlocksOf(sec) {
  if (!sec) return [];
  const all = Array.from(sec.querySelectorAll("p,h1,h2,h3,h4,h5,h6,li,blockquote,pre,figcaption,dt,dd,td,th"));
  const out = [];
  for (const el of all) {
    if (el.closest("title,style,script,head")) continue;
    if (all.some((o) => o !== el && el.contains(o))) continue;
    const text = (el.textContent || "").replace(/\s+/g, " ").trim();
    if (text) out.push({ el, text });
  }
  return out;
}

// 按 。！？!?；;\n 切句，单句 ≤ 200 字；过长再按逗号/空格硬切。
function ttsSplit(text) {
  const parts = text.split(/(?<=[。！？!?；;\n])/).map((s) => s.trim()).filter(Boolean);
  const out = [];
  for (let p of parts) {
    while (p.length > 200) {
      let cut = p.lastIndexOf("，", 200);
      if (cut < 80) cut = p.lastIndexOf(",", 200);
      if (cut < 80) cut = p.lastIndexOf(" ", 200);
      if (cut < 80) cut = 200;
      out.push(p.slice(0, cut + 1).trim());
      p = p.slice(cut + 1).trim();
    }
    if (p) out.push(p);
  }
  return out;
}

function ttsQueueChapter(idx, fromBlock) {
  const blocks = ttsBlocksOf(ttsSectionOf(idx));
  const q = [];
  blocks.forEach((b, bi) => {
    if (bi < (fromBlock || 0)) return;
    for (const s of ttsSplit(b.text)) q.push({ el: b.el, text: s, chap: idx });
  });
  return q;
}

function ttsCurrentChapIdx() {
  if (isPaged()) return paged.idx;
  const sec = curSection || ttsSectionOf(0);
  const i = sec ? Number(sec.dataset.idx) : 0;
  return Number.isFinite(i) ? i : 0;
}

function ttsBlockPage(el) {
  const root = $("bookHost").shadowRoot;
  const flow = root && root.querySelector(".flow");
  if (!flow || !paged.step) return 0;
  const x = el.getBoundingClientRect().left - flow.getBoundingClientRect().left;
  return Math.floor(Math.max(0, x) / paged.step);
}

// 从当前阅读位置所在块开始：分页取当前页第一块，滚动取视口顶部第一块。
function ttsStartBlock(idx) {
  const blocks = ttsBlocksOf(ttsSectionOf(idx));
  if (!blocks.length) return 0;
  if (isPaged()) {
    for (let i = 0; i < blocks.length; i++) if (ttsBlockPage(blocks[i].el) >= paged.page) return i;
    return 0;
  }
  const top = $("pages").getBoundingClientRect().top;
  for (let i = 0; i < blocks.length; i++) if (blocks[i].el.getBoundingClientRect().bottom >= top + 4) return i;
  return 0;
}

function ttsPickSystemVoice() {
  try {
    const vs = window.speechSynthesis.getVoices() || [];
    if (ttsCfg.voice) { const m = vs.find((v) => v.name === ttsCfg.voice); if (m) return m; }
    return vs.find((v) => /zh[-_]CN/i.test(v.lang)) || vs.find((v) => /^zh/i.test(v.lang)) || null;
  } catch (e) { return null; }
}

function ttsHighlight(el) {
  ttsClearHighlight();
  if (el) { el.classList.add("tts-sentence"); ttsState.currentEl = el; }
}
function ttsClearHighlight() {
  if (ttsState.currentEl) { try { ttsState.currentEl.classList.remove("tts-sentence"); } catch (e) {} ttsState.currentEl = null; }
}

function ttsEnsureVisible(el) {
  if (!el || !ttsCfg.autoTurn) return;
  if (isPaged()) {
    const pg = ttsBlockPage(el);
    if (pg !== paged.page && pg >= 0 && pg < paged.total) goPage(pg, true);
  } else {
    try { el.scrollIntoView({ block: "center", behavior: "smooth" }); } catch (e) {}
  }
}

// 后端合成（edge/custom），返回 ArrayBuffer。
async function ttsFetch(text) {
  const eng = ttsState.engine;
  const args = {
    engine: eng, text,
    voice: eng === "edge" ? (ttsCfg.voice || "zh-CN-XiaoxiaoNeural") : (ttsCfg.custom.voice || "alloy"),
    rate: ttsCfg.rate, pitch: ttsCfg.pitch,
  };
  if (eng === "custom") {
    args.baseUrl = ttsCfg.custom.baseUrl;
    args.apiKey = ttsCfg.custom.apiKey;
    args.model = ttsCfg.custom.model;
  }
  return await invoke("tts_synthesize", { req: args });
}

function ttsPrefetch(idx, token) {
  if (ttsState.engine === "system") return;
  const item = ttsState.queue[idx];
  if (!item) return;
  ttsFetch(item.text).then((buf) => {
    if (token === ttsState.abortToken) ttsState.prefetch = { idx, buf };
  }).catch(() => {});
}

function ttsPlaySystem(item, token) {
  try { window.speechSynthesis.cancel(); } catch (e) {}
  const u = new SpeechSynthesisUtterance(item.text);
  u.lang = "zh-CN"; u.rate = ttsCfg.rate; u.pitch = ttsCfg.pitch;
  const v = ttsPickSystemVoice(); if (v) u.voice = v;
  u.onend = () => { if (token === ttsState.abortToken) ttsNext(); };
  u.onerror = (e) => {
    if (token !== ttsState.abortToken) return;
    if (e && (e.error === "interrupted" || e.error === "canceled")) return;
    ttsNext();
  };
  ttsState.utter = u;
  try { window.speechSynthesis.speak(u); } catch (e) { toast("系统朗读不可用"); ttsStop(); }
}

async function ttsPlayRemote(item, token) {
  ttsState.loading = true; ttsSyncBtn();
  try {
    let buf = null;
    if (ttsState.prefetch && ttsState.prefetch.idx === ttsState.idx) { buf = ttsState.prefetch.buf; ttsState.prefetch = null; }
    if (!buf) buf = await ttsFetch(item.text);
    if (token !== ttsState.abortToken || !ttsState.active) return;
    ttsState.loading = false;
    const url = URL.createObjectURL(new Blob([buf], { type: "audio/mpeg" }));
    const audio = new Audio(url);
    ttsState.audio = audio; ttsState.audioUrl = url;
    audio.onended = () => { if (token === ttsState.abortToken) ttsNext(); };
    audio.onerror = () => { if (token === ttsState.abortToken) { toast("音频播放失败"); ttsNext(); } };
    await audio.play();
    ttsSyncBtn();
  } catch (e) {
    if (token !== ttsState.abortToken) return;
    ttsState.loading = false;
    const msg = String((e && e.message) || e);
    if (ttsState.engine !== "system") {
      ttsState.engine = "system";
      toast(`${msg}；已临时切到系统朗读`);
      ttsSyncBtn();
      ttsPlaySystem(item, token);
    } else { toast(msg); ttsStop(); }
  }
}

function ttsPlayCurrent() {
  const token = ttsState.abortToken;
  if (!ttsState.active || ttsState.paused) return;
  const item = ttsState.queue[ttsState.idx];
  if (!item) { ttsAdvanceChapter(); return; }
  ttsHighlight(item.el);
  ttsEnsureVisible(item.el);
  if (ttsState.engine === "system") ttsPlaySystem(item, token);
  else { ttsPlayRemote(item, token); ttsPrefetch(ttsState.idx + 1, token); }
  ttsSyncBar();
}

function ttsNext() {
  if (!ttsState.active || ttsState.paused) return;
  ttsState.idx++;
  if (ttsState.idx >= ttsState.queue.length) { ttsAdvanceChapter(); return; }
  ttsPlayCurrent();
}

async function ttsAdvanceChapter() {
  const token = ttsState.abortToken;
  let next = ttsState.chapIdx + 1;
  while (next < chapters.length) {
    // 空章（扉页/封面/空白）直接跳过，不渲染不等待，避免逐章 450ms 拖慢起播
    if (!chapterPlain(next).trim()) { next++; continue; }
    ttsState.chapIdx = next;
    if (isPaged()) { buildPagedChapter(next, 0); await ttsSleep(450); }
    else { scrollToHref(chapters[next].href, 0); await ttsSleep(120); }
    if (token !== ttsState.abortToken || !ttsState.active) return;
    const q = ttsQueueChapter(next, 0);
    if (q.length) { ttsState.queue = q; ttsState.idx = 0; ttsSyncBtn(); ttsShowBar(); ttsPlayCurrent(); return; }
    next++;
  }
  toast("已朗读到全书末尾");
  ttsStop();
}

async function ttsStart() {
  if (!curKey || !readerActive()) return;
  if (capOf("tts") !== true) { capToast("tts"); return; }
  if (rset.auto) { rset.auto = false; stopAuto(); applyRset(); } // 与自动翻页互斥
  ttsStop(true);
  const token = ++ttsState.abortToken;
  ttsState.active = true; ttsState.paused = false; ttsState.engine = ttsCfg.engine;
  const idx = ttsCurrentChapIdx();
  if (isPaged()) { if (paged.idx !== idx) { buildPagedChapter(idx, 0); await ttsSleep(420); } }
  else await ensureFlowBuilt();
  if (token !== ttsState.abortToken || !ttsState.active) return;
  ttsState.chapIdx = idx;
  ttsState.queue = ttsQueueChapter(idx, ttsStartBlock(idx));
  ttsState.idx = 0;
  if (!ttsState.queue.length) { ttsAdvanceChapter(); return; } // 当前章无文字（扉页/封面）→ 向后找有正文的章
  ttsSyncBtn(); ttsShowBar();
  ttsPlayCurrent();
}

function ttsPause() {
  if (!ttsState.active || ttsState.paused) return;
  ttsState.paused = true;
  if (ttsState.engine === "system") {
    // 系统引擎的 pause()/resume() 在部分 WebView2 环境不可靠（resume 后无续播甚至卡死）。
    // 改为取消当前句并记住句索引：abortToken++ 让被 cancel 的旧 onend/onerror 全部失效，
    // 继续时从当前句重新 speak()，不丢句、不串回调。
    ttsState.abortToken++;
    try { window.speechSynthesis.cancel(); } catch (e) {}
    ttsState.utter = null;
  } else if (ttsState.audio) ttsState.audio.pause();
  ttsSyncBtn(); ttsSyncBar();
}
function ttsResume() {
  if (!ttsState.active || !ttsState.paused) return;
  ttsState.paused = false;
  if (ttsState.engine === "system") {
    // 清掉任何残留语音后，从 ttsState.idx 指向的当前句重新起播（ttsPlayCurrent 会取新 token）。
    try { window.speechSynthesis.cancel(); } catch (e) {}
    ttsPlayCurrent();
  } else if (ttsState.audio) ttsState.audio.play().catch(() => {});
  ttsSyncBtn(); ttsSyncBar();
}

function ttsStop() {
  ttsState.abortToken++;
  ttsState.active = false; ttsState.paused = false; ttsState.loading = false;
  ttsState.queue = []; ttsState.idx = 0; ttsState.prefetch = null; ttsState.utter = null;
  try { window.speechSynthesis.cancel(); } catch (e) {}
  if (ttsState.audio) { try { ttsState.audio.pause(); } catch (e) {} ttsState.audio = null; }
  if (ttsState.audioUrl) { try { URL.revokeObjectURL(ttsState.audioUrl); } catch (e) {} ttsState.audioUrl = null; }
  ttsClearHighlight();
  ttsSyncBtn(); ttsHideBar();
}

function ttsToggle() {
  if (capOf("tts") !== true) { capToast("tts"); return; }
  if (!ttsState.active) { ttsStart(); return; }
  if (ttsState.paused) ttsResume(); else ttsPause();
}

// 顶栏耳机按钮图标随状态切换：idle 耳机 / playing 暂停 / paused 播放 / loading  spinner。
const TTS_ICO_HEADPHONE = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3 14h3a2 2 0 0 1 2 2v3a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-7a9 9 0 0 1 18 0v7a2 2 0 0 1-2 2h-3a2 2 0 0 1-2-2v-3a2 2 0 0 1 2-2h3"/></svg>';
const TTS_ICO_PAUSE = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" aria-hidden="true"><line x1="8.5" y1="5" x2="8.5" y2="19"/><line x1="15.5" y1="5" x2="15.5" y2="19"/></svg>';
const TTS_ICO_PLAY = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="9"/><polygon points="10 8 16 12 10 16 10 8"/></svg>';
function ttsSyncBtn() {
  const b = $("ttsBtn");
  if (!b) return;
  const on = ttsState.active;
  b.classList.toggle("on", on);
  b.classList.toggle("running", on && !ttsState.paused);
  let title = "朗读", ico = TTS_ICO_HEADPHONE;
  if (on && ttsState.loading) { title = "朗读合成中…"; ico = TTS_ICO_PAUSE; }
  else if (on && ttsState.paused) { title = "继续朗读"; ico = TTS_ICO_PLAY; }
  else if (on) { title = "暂停朗读"; ico = TTS_ICO_PAUSE; }
  b.title = title; b.setAttribute("aria-label", title);
  b.innerHTML = ico;
}

// 迷你控制条：状态 + 暂停/继续 + 停止（动态创建，挂在阅读区底部）。
function ttsBarEl() {
  let bar = $("ttsBar");
  if (!bar) {
    bar = document.createElement("div");
    bar.id = "ttsBar"; bar.className = "tts-bar"; bar.hidden = true;
    bar.innerHTML = '<span class="tts-bar-state"></span><button class="tts-bar-toggle" title="暂停/继续"></button><button class="tts-bar-stop" title="停止朗读">停止</button>';
    const host = $("reader");
    if (host) host.appendChild(bar);
    bar.querySelector(".tts-bar-toggle").onclick = () => ttsToggle();
    bar.querySelector(".tts-bar-stop").onclick = () => ttsStop();
  }
  return bar;
}
function ttsShowBar() { const b = ttsBarEl(); if (b) b.hidden = false; ttsSyncBar(); }
function ttsHideBar() { const b = $("ttsBar"); if (b) b.hidden = true; }
function ttsSyncBar() {
  const b = $("ttsBar");
  if (!b || b.hidden) return;
  const engName = { system: "系统语音", edge: "Edge TTS", custom: "自定义接口" }[ttsState.engine] || ttsState.engine;
  const st = ttsState.loading ? "合成中…" : (ttsState.paused ? "已暂停" : "朗读中");
  b.querySelector(".tts-bar-state").textContent = `${st} · ${engName} · 第 ${ttsState.chapIdx + 1} 章`;
  b.querySelector(".tts-bar-toggle").textContent = ttsState.paused ? "继续" : "暂停";
}

// ---------- 全书搜索：单个文档直接扫文本，跨章命中 ----------
let findHits = [];
let findAt = -1;
let findQuery = "";

function collectHits(q) {
  const root = $("bookHost").shadowRoot;
  if (!root || !q) return [];
  const ql = q.toLowerCase();
  const hits = [];
  const secs = root.querySelectorAll(".chap");
  for (const sec of secs) {
    const walker = document.createTreeWalker(sec, NodeFilter.SHOW_TEXT);
    let node;
    while ((node = walker.nextNode())) {
      const text = node.nodeValue || "";
      if (!text) continue;
      // 书名里的 <title>、样式表文本不算正文
      if (node.parentElement && node.parentElement.closest("title, style, script, head")) continue;
      const low = text.toLowerCase();
      let from = 0;
      while (hits.length < 3000) {
        const idx = low.indexOf(ql, from);
        if (idx < 0) break;
        hits.push({ sec, node, idx, len: q.length });
        from = idx + ql.length;
      }
      if (hits.length >= 3000) break;
    }
    if (hits.length >= 3000) break;
  }
  return hits;
}

function showHit(i) {
  if (!findQuery) return;
  clearFindMark();
  findHits = collectHits(findQuery);
  if (!findHits.length) {
    $("findCount").textContent = "0";
    return;
  }
  findAt = ((i % findHits.length) + findHits.length) % findHits.length;
  const hit = findHits[findAt];
  let mark = null;
  try {
    const range = document.createRange();
    range.setStart(hit.node, hit.idx);
    range.setEnd(hit.node, hit.idx + hit.len);
    mark = document.createElement("span");
    mark.className = "bfind";
    range.surroundContents(mark);
    findMark = mark;
  } catch (e) {
    mark = null;
  }
  const pages = $("pages");
  const top = hit.sec.getBoundingClientRect().top - pages.getBoundingClientRect().top + pages.scrollTop;
  pages.scrollTop = Math.max(0, top - 40);
  // content-visibility 未渲染的章节量不到文字坐标，等章节进入视口后再精调
  requestAnimationFrame(() => {
    if (!mark || !mark.isConnected) return;
    const r = mark.getBoundingClientRect();
    if (r.height <= 0) return;
    const pr = pages.getBoundingClientRect();
    pages.scrollTop += r.top - pr.top - pr.height / 3;
  });
  const secIdx = chapters.findIndex((c) => c.href === hit.sec.dataset.href);
  $("findCount").textContent = `${findAt + 1}/${findHits.length}`;
  setRstatTitle(readerChapterTitle(secIdx));
}

let findMark = null;
function clearFindMark() {
  if (!findMark) return;
  const p = findMark.parentNode;
  if (p) {
    p.replaceChild(document.createTextNode(findMark.textContent || ""), findMark);
    p.normalize();
  }
  findMark = null;
}

/// 连续模式的搜索靠扫 DOM，整本还没铺完就会漏章 —— 先等铺完（最多等 8 秒）
async function ensureFlowBuilt() {
  if (!chapters.length) return true;
  const count = () => {
    const r = $("bookHost").shadowRoot;
    return r ? r.querySelectorAll(".chap").length : 0;
  };
  if (count() >= chapters.length) return true;
  const t0 = Date.now();
  const meta = $("findMeta");
  if (meta) meta.textContent = `正在整理 ${chapters.length} 章正文，稍等…`;
  while (count() < chapters.length && Date.now() - t0 < 8000) {
    await new Promise((r) => setTimeout(r, 90));
  }
  if (meta) meta.textContent = "输入关键词后回车";
  return count() >= chapters.length;
}

async function runFind() {
  const q = $("findInput").value.trim();
  if (!q) {
    findHits = [];
    findAt = -1;
    findQuery = "";
    $("findCount").textContent = "";
    renderFindSide();
    return;
  }
  findQuery = q;
  renderFindSide();
  if (isPaged()) {
    pagedFind = null;
    await pagedFindNext(1);
    return;
  }
  const whole = await ensureFlowBuilt();
  findHits = collectHits(q);
  findAt = -1;
  if (!findHits.length) {
    $("findCount").textContent = whole ? "0" : "0（正文未铺完）";
    return;
  }
  if (!whole) $("findCount").textContent = `${findHits.length} 处·未铺完`;
  // 从当前章往后找第一个命中
  const cur = curSection ? curSection.dataset.href : "";
  let start = 0;
  if (cur) {
    const i = findHits.findIndex((h) => h.sec.dataset.href === cur);
    if (i >= 0) start = i;
  }
  showHit(start);
}

// ---------- R5-03 分页模式下的整书搜索 ----------
const chapTextCache = new Map();
let pagedFind = null;

function chapterPlain(i) {
  if (chapTextCache.has(i)) return chapTextCache.get(i);
  let text = "";
  try {
    const doc = new DOMParser().parseFromString(chapters[i].html || "", "text/html");
    if (doc.body) {
      const walker = document.createTreeWalker(doc.body, NodeFilter.SHOW_TEXT);
      let n;
      while ((n = walker.nextNode())) {
        const p = n.parentElement;
        if (p && p.closest("title,style,script,head")) continue;
        text += n.nodeValue || "";
      }
    }
  } catch (e) {}
  chapTextCache.set(i, text);
  return text;
}

function countOcc(t, q) {
  let c = 0;
  let i = 0;
  while ((i = t.indexOf(q, i)) >= 0) {
    c++;
    i += q.length;
  }
  return c;
}

async function pagedFindNext(dir) {
  const q = findQuery;
  if (!q || !chapters.length) return;
  if (!pagedFind || pagedFind.q !== q)
    pagedFind = { q, chap: paged.idx, off: dir > 0 ? 0 : chapterPlain(paged.idx).length };
  const N = chapters.length;
  for (let k = 0; k < N; k++) {
    const ci = pagedFind.chap;
    const text = chapterPlain(ci);
    let hit = -1;
    if (dir > 0) hit = text.indexOf(q, Math.min(pagedFind.off, text.length));
    else hit = text.lastIndexOf(q, Math.max(0, pagedFind.off - q.length));
    if (hit >= 0) {
      if (ci !== paged.idx) {
        buildPagedChapter(ci, 0);
        await new Promise((r) => setTimeout(r, 420));
      }
      const nth = countOcc(text.slice(0, hit), q) + 1;
      const total = countOcc(text, q);
      $("findCount").textContent = `${nth}/${total}`;
      await highlightPaged(hit, q);
      let ni = ci;
      let no = dir > 0 ? hit + q.length : hit;
      if (dir > 0 && no >= text.length) {
        ni = (ci + 1) % N;
        no = 0;
      } else if (dir < 0 && no <= 0) {
        ni = (ci + N - 1) % N;
        no = chapterPlain(ni).length;
      }
      pagedFind.chap = ni;
      pagedFind.off = no;
      return;
    }
    const ni = dir > 0 ? (ci + 1) % N : (ci + N - 1) % N;
    pagedFind.chap = ni;
    pagedFind.off = dir > 0 ? 0 : chapterPlain(ni).length;
  }
  $("findCount").textContent = "0";
}

function highlightPaged(off, q) {
  clearFindMark();
  const root = $("bookHost").shadowRoot;
  if (!root) return;
  const sec = root.querySelector(".chap");
  if (!sec) return;
  let node = null;
  let local = 0;
  let acc = 0;
  const walker = document.createTreeWalker(sec, NodeFilter.SHOW_TEXT);
  let n;
  while ((n = walker.nextNode())) {
    const p = n.parentElement;
    if (p && p.closest("title,style,script,head")) continue;
    const len = (n.nodeValue || "").length;
    if (off < acc + len) {
      node = n;
      local = off - acc;
      break;
    }
    acc += len;
  }
  if (!node) return;
  try {
    const range = document.createRange();
    range.setStart(node, local);
    range.setEnd(node, Math.min(node.nodeValue.length, local + q.length));
    const mark = document.createElement("span");
    mark.className = "bfind";
    range.surroundContents(mark);
    findMark = mark;
  } catch (e) {
    return;
  }
  measurePaged();
  const pages = $("pages");
  const flow = root.querySelector(".flow");
  const x = findMark.getBoundingClientRect().left - flow.getBoundingClientRect().left;
  const page = Math.floor(Math.max(0, x) / paged.step);
  goPage(page, true);
}

// 搜索结果列表：按章聚合，点一条直接跳到那一章的命中处
function renderFindSide() {
  const box = $("findList");
  if (!box) return;
  box.innerHTML = "";
  const q = findQuery;
  if (!q) {
    $("findMeta").textContent = "输入关键词后回车";
    return;
  }
  const rows = [];
  let total = 0;
  for (let i = 0; i < chapters.length; i++) {
    const t = chapterPlain(i);
    if (!t) continue;
    const c = countOcc(t, q);
    if (!c) continue;
    total += c;
    rows.push({ i, c, at: t.indexOf(q), text: t });
  }
  $("findMeta").textContent = rows.length ? `${total} 处 · ${rows.length} 章` : "没有找到";
  if (!rows.length) {
    const e = document.createElement("div");
    e.className = "bempty";
    e.textContent = "全书没有找到这个词。\n换个更短的词试试。";
    box.appendChild(e);
    return;
  }
  const curHrefNow = isPaged() ? ((chapters[paged.idx] || {}).href || "") : (curHref || "");
  for (const r of rows) {
    const chapter = chapters[r.i] || {};
    const row = document.createElement("div");
    row.className = "rrow" + (chapter.href === curHrefNow ? " cur" : "");
    row.dataset.idx = String(r.i);
    const top = document.createElement("div");
    top.className = "rt";
    const b = document.createElement("b");
    b.textContent = chapter.title || `第 ${r.i + 1} 章`;
    const c = document.createElement("i");
    c.textContent = `${r.c} 处`;
    top.append(b, c);
    const sn = document.createElement("div");
    sn.className = "rs";
    const s = Math.max(0, r.at - 18);
    sn.append((s > 0 ? "…" : "") + r.text.slice(s, r.at).replace(/\s+/g, " "));
    const em = document.createElement("em");
    em.textContent = q;
    sn.appendChild(em);
    sn.append(r.text.slice(r.at + q.length, r.at + q.length + 34).replace(/\s+/g, " ") + "…");
    row.append(top, sn);
    row.onclick = () => gotoFindChapter(r.i, r.at, r.c);
    box.appendChild(row);
  }
}

async function gotoFindChapter(i, at, c) {
  const q = findQuery;
  if (!q || !chapters[i]) return;
  if (c) $("findCount").textContent = `${c} 处`;
  if (isPaged()) {
    if (i !== paged.idx) {
      buildPagedChapter(i, 0);
      await new Promise((r) => setTimeout(r, 420));
    }
    await highlightPaged(at, q);
    markFindCurrent();
    return;
  }
  findHits = collectHits(q);
  const idx = findHits.findIndex((h) => h.sec.dataset.href === chapters[i].href);
  if (idx >= 0) {
    showHit(idx);
    return;
  }
  const len = chapterPlain(i).length;
  scrollToHref(chapters[i].href, len ? Math.min(0.99, at / len) : 0);
}

let findInputTimer = null;
$("findInput").addEventListener("input", () => {
  clearTimeout(findInputTimer);
  findInputTimer = setTimeout(() => {
    const q = $("findInput").value.trim();
    findQuery = q;
    findHits = [];
    findAt = -1;
    pagedFind = null;
    $("findCount").textContent = "";
    renderFindSide();
  }, 220);
});

$("findInput").addEventListener("keydown", (ev) => {
  if (ev.key === "Enter") {
    ev.preventDefault();
    if (isPaged()) pagedFindNext(ev.shiftKey ? -1 : 1);
    else if (findQuery && findHits.length) showHit(findAt + (ev.shiftKey ? -1 : 1));
    else runFind();
  } else if (ev.key === "Escape") {
    closeFind();
  }
});
$("findPrev").onclick = () => {
  if (isPaged()) pagedFindNext(-1);
  else showHit(findAt - 1);
};
$("findNext").onclick = () => {
  if (isPaged()) pagedFindNext(1);
  else showHit(findAt + 1);
};
$("findClose").onclick = closeFind;
function closeFind() {
  clearFindMark();
  $("findCount").textContent = "";
  $("findMeta").textContent = "输入关键词后回车";
  $("findList").innerHTML = "";
  findHits = [];
  findAt = -1;
  findQuery = "";
  pagedFind = null;
  $("findInput").value = "";
}
window.addEventListener("keydown", (ev) => {
  if (ev.key === "Escape" && $("selBar").classList.contains("on")) hideSelBtn();
  if (ev.key === "Escape" && statsOpen && !$("reader").classList.contains("on")) closeStats();
  if (ev.key === "Escape" && notesOpen && !$("reader").classList.contains("on")) closeNotes();
  if (ev.key === "Escape" && homeOpen && !$("reader").classList.contains("on")) closeHome();
  if ((ev.ctrlKey || ev.metaKey) && ev.key.toLowerCase() === "f" && $("reader").classList.contains("on")) {
    ev.preventDefault();
    openSidebar("find");
  }
});
$("findBtn").onclick = () => openSidebar("find");

// ---------- 左栏分类导航 ----------
let facetsData = null;
// 当前选中的分类：{ kind, value, label }，null 表示全部
let activeFilter = null;
// R7 B2：当前是否停在四个专用视图之一（favorite / pending / archived / failed）
let bookView = null;
// 0.2.1：五个书库入口共用一个 filter 状态（全部 / 在读 / 收藏 / 归档 / 待读）
let currentFilter = "all";
// filter → 后端 library_books 的 view 值
const FILTER_VIEW = { reading: "reading", favorite: "favorite", archived: "archived", toread: "wish" };
const FILTER_NAV = { all: "navAll", reading: "navReading", favorite: "navFav", archived: "navArchived", toread: "navWish" };

async function loadFacets(root) {
  try {
    facetsData = await invoke("library_facets", { root });
  } catch (e) {
    console.warn("分类聚合失败", e);
    return;
  }
  renderSide();
  // R7 B4-03：最近打开跟着书库刷新
  renderRecent();
}

// R7 B4-03：最近打开（侧栏最上面一组，双击/导入进来的书都在这里）
function agoText(iso) {
  if (!iso) return "";
  const t = Date.parse(iso);
  if (!t) return "";
  const s = Math.max(0, (Date.now() - t) / 1000);
  if (s < 90) return "刚刚";
  if (s < 3600) return `${Math.round(s / 60)} 分钟前`;
  if (s < 86400) return `${Math.round(s / 3600)} 小时前`;
  if (s < 86400 * 7) return `${Math.round(s / 86400)} 天前`;
  const d = new Date(t);
  return `${d.getMonth() + 1}-${d.getDate()}`;
}

let recentItems = [];

async function renderRecent() {
  const box = $("list-recent");
  if (!box) return;
  try {
    recentItems = await invoke("recent_opens", { limit: 10 });
  } catch (e) {
    recentItems = [];
  }
  box.innerHTML = "";
  const rc = $("cnt-recent");
  if (rc) rc.textContent = recentItems.length ? String(recentItems.length) : "";
  if (!recentItems.length) {
    box.classList.remove("empty");
    const d = document.createElement("div");
    d.className = "grp-empty";
    d.textContent = "还没有打开记录";
    box.appendChild(d);
    return;
  }
  box.classList.remove("empty");
  for (const it of recentItems) {
    const b = document.createElement("button");
    b.className = "row recent-row";
    b.title = it.file_path;
    const nm = document.createElement("span");
    nm.className = "nm";
    nm.textContent = it.title || it.file_path.split(/[\\/]/).pop();
    const c = document.createElement("span");
    c.className = "c";
    c.textContent = `${(it.format || "").toUpperCase()} · ${agoText(it.opened_at)}`;
    b.append(nm, c);
    b.onclick = () => {
      openBook({ key: it.quick_hash, title: it.title, author: it.author || "" });
    };
    box.appendChild(b);
  }
}

async function clearRecent() {
  if (!recentItems.length) return;
  try {
    await invoke("recent_clear");
  } catch (e) {
    $("statusText").textContent = "清空失败：" + e;
    return;
  }
  await renderRecent();
  $("statusText").textContent = "已清空最近打开";
}
// R7 B2-04：作者按拼音首字母分组，右侧 A–Z 面板直接跳
const ABC_ALL = "ABCDEFGHIJKLMNOPQRSTUVWXYZ".split("").concat(["#"]);
let authorGroups = {};
let lastAuthors = [];

function fillAuthors(items) {
  const box = $("list-authors");
  lastAuthors = items || [];
  if (!box) return; // 0.1.87：作者分面容器已移除
  box.innerHTML = "";
  authorGroups = {};
  if (!items || !items.length) {
    box.classList.add("empty");
    renderAbcBar(null);
    return;
  }
  box.classList.remove("empty");
  const expanded = !!facetMore["list-authors"];
  const shown = expanded ? items : items.slice(0, FACET_LIMIT);
  let cur = "";
  for (const it of shown) {
    const L = it.letter || "#";
    if (L !== cur) {
      cur = L;
      const h = document.createElement("div");
      h.className = "agrp-h";
      h.textContent = L;
      box.appendChild(h);
      authorGroups[L] = h;
    }
    const b = document.createElement("button");
    b.className = "row";
    b.dataset.kind = "author";
    b.dataset.value = it.name;
    const nm = document.createElement("span");
    nm.className = "nm";
    nm.textContent = it.name;
    const c = document.createElement("span");
    c.className = "c";
    c.textContent = it.count;
    b.append(nm, c);
    b.onclick = () => applyFilter("author", it.name);
    // 0.1.77：作者名右键 → 重命名 / 合并
    b.oncontextmenu = (ev) => {
      ev.preventDefault();
      ev.stopPropagation();
      ctxFacet = { kind: "author", old: it.name, label: it.name };
      openFacetMenu(ev.clientX, ev.clientY);
    };
    box.appendChild(b);
  }
  if (items.length > FACET_LIMIT) {
    facetMoreBtn(box, "list-authors", items, () => fillAuthors(lastAuthors));
  }
  // A–Z 按全量作者启用；点未展开的字母时 jumpAuthor 会自动展开
  renderAbcBar(new Set(items.map((it) => it.letter || "#")));
}

function renderAbcBar(has) {
  const pop = $("abcPop");
  pop.innerHTML = "";
  for (const L of ABC_ALL) {
    const b = document.createElement("button");
    b.textContent = L;
    const on = !has || has.has(L);
    b.classList.toggle("off", !on);
    if (on) {
      b.onclick = () => {
        jumpAuthor(L);
        closeAbcPop();
      };
    }
    pop.appendChild(b);
  }
}

function jumpAuthor(L) {
  // Top5 收起时先展开，再定位到字母分组
  if (!authorGroups[L] && !facetMore["list-authors"] && lastAuthors.length) {
    facetMore["list-authors"] = true;
    fillAuthors(lastAuthors);
  }
  const h = authorGroups[L];
  if (!h) return;
  const box = $("list-authors");
  if (!box) return; // 0.1.87：作者分面容器已移除
  const top = h.getBoundingClientRect().top - box.getBoundingClientRect().top + box.scrollTop;
  box.scrollTop = Math.max(0, top - 2);
}

function closeAbcPop() {
  $("abcPop").hidden = true;
}
function openAbcPop(anchor) {
  renderAbcBar(new Set(Object.keys(authorGroups)));
  const pop = $("abcPop");
  pop.hidden = false;
  const r = anchor.getBoundingClientRect();
  pop.style.left = `${Math.round(Math.min(r.left, window.innerWidth - 220))}px`;
  pop.style.top = `${Math.round(r.bottom + 6)}px`;
}

// 0.1.77：分面 kind → 后端 facet_rename 的 kind（区间/文件夹不可重命名）
const FACET_RENAME = {
  author: "author", series: "series", series_set: "series",
  tag: "tag", language: "language", publisher: "publisher",
};
// 0.1.80：分面默认只显示 Top5，其余收进「显示其余 N 项」
const FACET_LIMIT = 5;
const facetMore = Object.create(null);

function facetMoreBtn(box, id, items, rerender) {
  const more = document.createElement("button");
  more.className = "facet-more";
  const expanded = !!facetMore[id];
  more.textContent = expanded
    ? "收起 ▴"
    : `显示其余 ${items.length - FACET_LIMIT} 项 ▾`;
  more.onclick = (ev) => {
    ev.stopPropagation();
    facetMore[id] = !expanded;
    rerender();
  };
  box.appendChild(more);
}

function fillSide(id, items, kind) {
  const box = $(id);
  if (!box) return; // 0.1.87：左栏精简后 series/tags 等分面容器已移除
  box.innerHTML = "";
  if (!items || !items.length) {
    box.classList.add("empty");
    return;
  }
  box.classList.remove("empty");
  const shown = facetMore[id] ? items : items.slice(0, FACET_LIMIT);
  for (const it of shown) {
    const b = document.createElement("button");
    b.className = "row";
    b.dataset.kind = kind;
    b.dataset.value = it.name;
    const nm = document.createElement("span");
    nm.className = "nm";
    nm.textContent = kind === "language" ? (langLabel(it.name) || it.name) : it.name;
    const c = document.createElement("span");
    c.className = "c";
    c.textContent = it.count;
    b.append(nm, c);
    b.onclick = () => applyFilter(kind, it.name);
    // 0.1.77：可重命名的分面挂右键（重命名 / 合并）
    if (FACET_RENAME[kind]) {
      b.oncontextmenu = (ev) => {
        ev.preventDefault();
        ev.stopPropagation();
        ctxFacet = { kind: FACET_RENAME[kind], old: it.name, label: nm.textContent };
        openFacetMenu(ev.clientX, ev.clientY);
      };
    }
    box.appendChild(b);
  }
  if (items.length > FACET_LIMIT) {
    facetMoreBtn(box, id, items, () => fillSide(id, items, kind));
  }
}

function renderSide() {
  if (!facetsData) return;
  // 0.1.83：左栏精简后部分计数节点已不存在，统一走空值保护，避免整页渲染中断。
  const setText = (id, v) => { const el = $(id); if (el) el.textContent = v; };
  setText("allCount", facetsData.total != null ? facetsData.total : "—");
  // 0.2.10：「新增」= 全部图书按加入时间倒序，总数与全部一致
  setText("navRecentAddedCount", facetsData.total != null ? facetsData.total : "—");
  setText("favCount", facetsData.favorite != null ? facetsData.favorite : "—");
  setText("readingCount", facetsData.reading != null ? facetsData.reading : "—");
  setText("archCount", facetsData.archived != null ? facetsData.archived : "—");
  setText("wishCount", facetsData.toread != null ? facetsData.toread : "—");
  fillSide("list-series", facetsData.series, "series");
  fillSide("list-tags", facetsData.tags, "tag");
  // 0.1.83：作者 / 丛书 / 文件夹 / 语言 / 格式 / 出版方 分面不再显示；
  // 数据仍由后端返回，只是前端不渲染入口，磁盘与数据库内容一律不动。
  // 0.1.71：折叠状态下也要看得到每组有多少项
  const setCnt = (id, n) => { const el = $(id); if (el) el.textContent = n ? String(n) : ""; };
  setCnt("cnt-series", (facetsData.series || []).length);
  setCnt("cnt-tags", (facetsData.tags || []).length);
  renderLibraries(); // 0.1.74：书库目录分组跟着书库刷新（每库计数会变）
  markActive();
  // 0.2.1：分类计数跟书库一起刷新
  loadCategories();
}

// ---------- 0.1.74 左栏「书库目录」分组 ----------
//
// 每个根目录是一个可点的小书架：点它就把 root 输入框设成该目录并重新读库，
// 右侧计数是库里属于这个目录的书本数。✎ 改名、✕ 只移除目录登记（不删书文件）。
function renderLibraries() {
  const box = $("list-libraries");
  const extBox = $("list-external");
  if (!box || !extBox) return;
  const list = currentRoots();
  rootsView = list;
  const mainCount = list.filter((r) => r.is_default).length;
  const cnt = $("cnt-libraries");
  if (cnt) cnt.textContent = mainCount ? String(mainCount) : "";
  const extCnt = $("cnt-external");
  if (extCnt) extCnt.textContent = list.length - mainCount ? String(list.length - mainCount) : "";
  const addBtn = $("libAdd");
  if (addBtn && !addBtn.dataset.bound) {
    addBtn.dataset.bound = "1";
    addBtn.onclick = (ev) => {
      ev.stopPropagation();
      browseFolders();
    };
  }
  box.replaceChildren();
  extBox.replaceChildren();
  box.classList.remove("empty");
  extBox.classList.add("empty");
  if (!list.length) {
    const tip = document.createElement("div");
    tip.className = "libempty";
    tip.textContent = "还没有书库目录，点「＋」或顶栏「浏览…」添加";
    box.appendChild(tip);
    return;
  }
  const ordered = list.slice().sort((a, b) => Number(b.is_default) - Number(a.is_default));
  for (const r of ordered) {
    const short = r.path.split(/[\\/]/).filter(Boolean).pop() || r.path;
    const label = r.name || short;
    const row = document.createElement("button");
    row.className = "row librow" + (r.online === false ? " offline" : "");
    row.dataset.path = r.path;
    row.title = r.path + (r.online === false ? "（离线，仅显示已入库缓存）" : "");

    const nm = document.createElement("span");
    nm.className = "nm";
    nm.textContent = (r.online === false ? "［离线］ " : "") + label;
    const c = document.createElement("span");
    c.className = "c";
    c.textContent = r.book_count != null ? String(r.book_count) : "—";

    const ops = document.createElement("span");
    ops.className = "libops";
    const def = document.createElement("i");
    def.className = "libbtn";
    def.textContent = r.is_default ? "★" : "☆";
    def.title = r.is_default ? "默认主库" : "设为默认主库";
    def.onclick = async (ev) => {
      ev.stopPropagation();
      if (r.is_default) return;
      try {
        await setDefaultRoot(r.path);
        renderLibraries();
        toast(`默认主库已改为「${label}」`);
      } catch (e) {
        toast("设置默认主库失败：" + e);
      }
    };
    const ren = document.createElement("i");
    ren.className = "libbtn";
    ren.textContent = "✎";
    ren.title = "重命名";
    ren.onclick = async (ev) => {
      ev.stopPropagation();
      const name = window.prompt("给这个书库起个名字", label);
      if (name == null) return;
      try {
        await renameRoot(r.path, name.trim());
        renderLibraries();
      } catch (e) {
        toast("重命名失败：" + e);
      }
    };
    const del = document.createElement("i");
    del.className = "libbtn";
    del.textContent = "✕";
    del.title = "移除目录登记（不删书文件）";
    del.onclick = async (ev) => {
      ev.stopPropagation();
      if (!window.confirm(`从书库列表移除「${label}」？\n只移除目录登记，不会删除磁盘上的书文件。`)) return;
      try {
        await removeRoot(r.path);
        renderLibraries();
        if ($("root").value.trim() === r.path) {
          $("root").value = "";
          await loadLibrary();
        }
      } catch (e) {
        toast("移除失败：" + e);
      }
    };
    ops.append(def, ren, del);
    row.append(nm, c, ops);
    row.onclick = () => {
      $("root").value = r.path;
      $("root").placeholder = "";
      loadLibrary();
    };
    const target = r.is_default ? box : extBox;
    target.classList.remove("empty");
    target.appendChild(row);
  }
}

/// 首屏预热：只把前 60 张卡片的 key 交给后端生成磁盘缩略图，命中即跳过。
/// 每次启动只跑一次，fire-and-forget，不阻塞书库首屏。
function warmFirstScreen() {
  if (warmedOnce) return;
  warmedOnce = true;
  warmThumbs(baseBooks.slice(0, 60).map((b) => b.key));
}

// ---------- 0.1.71 左栏分组折叠（对标 Calibre 的标签浏览器） ----------
const NAV_OPEN_KEY = "bookshelf.navOpen";
const NAV_GROUPS = ["libraries", "external", "recent", "series", "tags"];
// 0.1.83：左栏只剩「书库 / 分类 / 视图」三段，工具段已并入主导航
const NAV_SEG_KEY = "bookshelf.navSeg";
const NAV_SEGS = ["libraries", "cats", "views"];

function loadNavOpen() {
  try {
    const o = JSON.parse(localStorage.getItem(NAV_OPEN_KEY) || "{}");
    return o && typeof o === "object" ? o : {};
  } catch {
    return {};
  }
}

function applyGrpOpen(name, open, remember) {
  const grp = $(`grp-${name}`);
  if (!grp) return;
  grp.classList.toggle("collapsed", !open);
  const t = grp.querySelector(".grp-t");
  if (t) t.setAttribute("aria-expanded", open ? "true" : "false");
  if (remember) {
    const st = loadNavOpen();
    st[name] = open;
    localStorage.setItem(NAV_OPEN_KEY, JSON.stringify(st));
  }
}

function initNavGroups() {
  const st = loadNavOpen();
  // 首次启动开「书库目录」和「最近打开」，作者/系列/文件夹/标签收起来，
  // 左栏一屏放得下；之后按用户自己折过的状态来。
  for (const name of NAV_GROUPS)
    applyGrpOpen(name, name in st ? !!st[name] : (name === "recent" || name === "libraries" || name === "external"), false);
  for (const t of document.querySelectorAll("#nav .grp-t")) {
    t.onclick = () => {
      const name = t.dataset.grp;
      const grp = $(`grp-${name}`);
      if (!grp) return;
      applyGrpOpen(name, grp.classList.contains("collapsed"), true);
    };
  }
}
initNavGroups();

// ---------- 0.1.77 左栏四段折叠（段状态存 app_settings，bookshelf.* 自动镜像） ----------
function loadNavSeg() {
  try {
    const o = JSON.parse(localStorage.getItem(NAV_SEG_KEY) || "{}");
    return o && typeof o === "object" ? o : {};
  } catch {
    return {};
  }
}
function applySegOpen(name, open, remember) {
  const seg = document.querySelector(`#nav .nav-seg[data-seg="${name}"]`);
  if (!seg) return;
  seg.classList.toggle("collapsed", !open);
  const h = seg.querySelector(".seg-h");
  if (h) h.setAttribute("aria-expanded", open ? "true" : "false");
  if (remember) {
    navSegState = loadNavSeg();
    navSegState[name] = open;
    localStorage.setItem(NAV_SEG_KEY, JSON.stringify(navSegState));
    pushAllSettings().catch(() => {});
  }
}
function initNavSegs() {
  navSegState = loadNavSeg();
  for (const name of NAV_SEGS)
    applySegOpen(name, name in navSegState ? !!navSegState[name] : true, false);
  for (const h of document.querySelectorAll("#nav .seg-h")) {
    h.onclick = () => {
      const seg = h.closest(".nav-seg");
      applySegOpen(h.dataset.seg, seg.classList.contains("collapsed"), true);
    };
  }
}
initNavSegs();

function markActive() {
  // 3.2：最近添加 = 无筛选 + 按加入时间倒序；与「全部」互斥高亮
  const recentOn = !activeFilter && !homeOpen && filterState.sort === "added";
  $("navAll").classList.toggle("on", !activeFilter && !homeOpen && !recentOn);
  const navRecent = $("navRecentAdded");
  if (navRecent) navRecent.classList.toggle("on", recentOn);
  $("navHome").classList.toggle("on", homeOpen);
  for (const b of $("nav").querySelectorAll("button.row[data-kind], button.row.view")) {
    let hit = false;
    if (activeFilter) {
      if (activeFilter.kind === "view") hit = b.dataset.view === activeFilter.value;
      else hit = b.dataset.kind === activeFilter.kind && b.dataset.value === activeFilter.value;
    }
    b.classList.toggle("on", !!hit);
  }
  // 归档视图里，批量栏那个按钮变成「取消归档」
  const arch = activeFilter && activeFilter.kind === "view" && activeFilter.value === "archived";
  const ba = $("bArchive");
  if (ba) ba.textContent = arch ? "取消归档" : "归档";
}

async function applyFilter(kind, value) {
  const seq = ++libLoadSeq;
  closeHome();
  closeStats();
  closeNotes();
  // 0.2.1：任何入口切换都先清空高亮 / 勾选 / 批量栏
  await clearAllSelection();
  if (seq !== libLoadSeq) return;
  activeFilter = { kind, value };
  closeAbcPop();
  markActive();
  const root = curRoot();
  const t0 = performance.now();
  $("grid").innerHTML = "";
  renderSkeleton(8);
  try {
    const view = await invoke("library_books", { root, kind, value });
    if (seq !== libLoadSeq) return;
    baseBooks = view.books;
    libInfo = { kind: "库", ms: Math.round(performance.now() - t0) };
  } catch (e) {
    if (seq !== libLoadSeq) return;
    logLine("筛选失败：" + e, "err");
    renderError("这个视图读不出来", e, [
      { label: "重试", primary: true, fn: () => applyFilter(kind, value) },
      { label: "回到全部", fn: () => $("navAll").click() },
    ]);
    return;
  }
  const boot = $("boot");
  if (boot) boot.remove();
  fillFormats();
  refresh();
}

// R7 B2：批量操作 / 撤销之后，回到"当前正在看的那个视图"，而不是一律回全部
async function reloadCurrent() {
  const root = curRoot();
  await loadFacets(root);
  if (activeFilter) await applyFilter(activeFilter.kind, activeFilter.value);
  else await loadLibrary();
}

// 0.2.1：五个书库入口（全部 / 在读 / 收藏 / 归档 / 待读）共用同一套渲染。
// 切换时先清空高亮、勾选与批量栏，再按 filter 重新取数 + 渲染。
async function clearAllSelection() {
  selection.clear();
  lastIdx = -1;
  currentKey = "";
  for (const el of document.querySelectorAll(
    "#grid .card.sel, #grid .card.selected, #grid tbody tr.sel, #grid tbody tr.selected, #grid .flc.sel, #grid .flc.selected"
  )) el.classList.remove("sel", "selected");
  applySelMode();
  clearDetail();
}
window.clearAllSelection = clearAllSelection;

async function handleFilterSwitch(filter) {
  currentFilter = Object.prototype.hasOwnProperty.call(FILTER_VIEW, filter) ? filter : "all";
  closeStats();
  closeNotes();
  closeHome();
  await clearAllSelection();
  if (currentFilter === "all") {
    activeFilter = null;
    bookView = null;
    // 0.2.7：点「全部」清空筛选/搜索并恢复默认排序，避免残留 sort=added 被误判成「新增」
    filterState = { fmt: [], state: [], cover: "", tags: [], sort: "lastread" };
    saveFilters();
    if ($("fSort")) $("fSort").value = "lastread";
    if ($("q")) $("q").value = "";
    markActive();
    await loadLibrary();
    return;
  }
  bookView = FILTER_VIEW[currentFilter];
  // 0.2.2：集合页不再叠加「状态」筛选，进页时清掉旧的状态条件，避免隐藏条件继续生效
  if (["toread", "favorite", "archived", "reading"].includes(currentFilter) && filterState.state.length) {
    filterState.state = [];
    saveFilters();
  }
  await applyFilter("view", bookView);
}
window.handleFilterSwitch = handleFilterSwitch;

// 所有入口都走 handleFilterSwitch，不再各写一套 onclick
$("navAll").onclick = () => handleFilterSwitch("all");
for (const f of ["reading", "favorite", "archived", "toread"]) {
  const el = $(FILTER_NAV[f]);
  if (el) el.onclick = () => handleFilterSwitch(f);
}

// 0.2.7：新增 = 全部视图 + 按加入时间倒序，一次点击直达；与「全部」互斥高亮
$("navRecentAdded") && ($("navRecentAdded").onclick = async () => {
  closeStats();
  closeNotes();
  closeHome();
  await clearAllSelection();
  activeFilter = null;
  bookView = null;
  filterState = { fmt: [], state: [], cover: "", tags: [], sort: "added" };
  if ($("fSort")) $("fSort").value = "added";
  if ($("q")) $("q").value = "";
  saveFilters();
  markActive();
  await loadLibrary();
});

// 0.1.83：书签提升为一级入口，打开笔记页并直接筛「书签」
$("navBookmarks") && ($("navBookmarks").onclick = () => {
  if (notesOpen && np2Entry === "bookmarks") return closeNotes();
  np2Entry = "bookmarks";
  np2Pill = "bookmark";
  openNotes();
});

// 0.1.83：回收站提升为一级入口
$("navTrash") && ($("navTrash").onclick = () => openTrash());

// ---------- R7 B3-02 统计页 ----------
const STAT_GOAL_KEY = "bookshelf.stat.goal";
const RING_LEN = 2 * Math.PI * 50;
let statsOpen = false;

function statGoal() {
  const n = Number(localStorage.getItem(STAT_GOAL_KEY));
  return Number.isFinite(n) && n > 0 ? n : 30;
}

/// 时长口径：<1 分钟显示「不到 1 分」，0 显示「—」（空数据不画假数字）。
function fmtDur(sec) {
  if (!sec || sec <= 0) return "—";
  if (sec < 60) return "不到 1 分";
  const m = Math.round(sec / 60);
  if (m < 60) return `${m} 分钟`;
  const h = Math.floor(m / 60);
  const r = m % 60;
  return r ? `${h} 小时 ${r} 分` : `${h} 小时`;
}

function fmtDurLong(sec) {
  if (!sec || sec <= 0) return "0 分钟";
  const m = Math.round(sec / 60);
  if (m < 60) return `${m} 分钟`;
  const h = (m / 60).toFixed(1);
  return `${h.replace(/\.0$/, "")} 小时`;
}

async function openStats() {
  statsOpen = true;
  closeNotes();
  closeHome();
  $("statPage").hidden = false;
  $("libraryView").hidden = true;
  $("shell") && $("shell").classList.add("no-detail"); // 统计页不展示右侧书籍详情
  $("navStats").classList.add("on");
  await loadStats();
}

function closeStats() {
  if (!statsOpen) return;
  statsOpen = false;
  $("statPage").hidden = true;
  $("libraryView").hidden = homeOpen;
  $("shell") && $("shell").classList.remove("no-detail");
  $("navStats").classList.remove("on");
}

function statBars(host, items) {
  const max = Math.max(1, ...items.map((x) => x.seconds));
  const hasData = items.some((x) => x.seconds > 0);
  host.innerHTML = "";
  host.classList.toggle("empty-bars", !hasData);
  items.forEach((it) => {
    const col = document.createElement("div");
    col.className = "col" + (it.on ? " on" : "") + (it.future ? " future" : "");
    const val = document.createElement("div");
    val.className = "val";
    val.textContent = it.future || !it.seconds ? "" : fmtDur(it.seconds).replace(" 分钟", "分");
    const stem = document.createElement("div");
    stem.className = "stem";
    const h = it.seconds > 0 ? Math.max(4, Math.round((it.seconds / max) * 100)) : 0;
    if (h > 0) {
      const i = document.createElement("i");
      i.style.height = `${h}%`;
      stem.appendChild(i);
    }
    const lab = document.createElement("div");
    lab.className = "lab";
    lab.textContent = it.label;
    col.append(val, stem, lab);
    const tipDate = it.date || it.label;
    col.title = it.future ? `${tipDate} · 还没到` : `${tipDate} · ${fmtDur(it.seconds)}`;
    host.appendChild(col);
  });
  if (!hasData) {
    const e = document.createElement("div");
    e.className = "bars-empty";
    e.textContent = "这段时间还没有阅读记录，去读几页吧。";
    host.appendChild(e);
  }
}

/// 里程碑：单位按 id 判定（时长 / 天 / 本），未达成的折叠收起，不占满版面
function statMiles(host, miles) {
  host.innerHTML = "";
  if (!miles || !miles.length) return;
  const unitOf = (m) =>
    m.id.startsWith("streak") ? "天" : m.id.startsWith("books") ? "本" : "小时";
  const valueOf = (m) => {
    if (m.id.startsWith("time")) {
      const h = (v) => `${+(v / 3600).toFixed(1)}`;
      return `${h(m.current)} / ${h(m.target)}`;
    }
    return `${m.current} / ${m.target}`;
  };
  const card = (m) => {
    const d = document.createElement("div");
    d.className = "mile" + (m.done ? " done" : "");
    const b = document.createElement("b");
    b.textContent = m.label;
    const t = document.createElement("div");
    t.textContent = `${valueOf(m)} ${unitOf(m)}`;
    const pg = document.createElement("div");
    pg.className = "pg";
    const i = document.createElement("i");
    i.style.width = `${Math.min(100, Math.round((m.current / (m.target || 1)) * 100))}%`;
    pg.appendChild(i);
    d.append(b, t, pg);
    return d;
  };
  const done = miles.filter((m) => m.done);
  const todo = miles.filter((m) => !m.done);
  for (const m of done) host.appendChild(card(m));
  if (!todo.length) return;
  // 未达成项默认折叠：达成一个才让它「跳」出来，版面不被灰卡占满
  const btn = document.createElement("button");
  btn.type = "button";
  btn.className = "mile-more";
  btn.textContent = `未达成 ${todo.length} 项 ▾`;
  const box = document.createElement("div");
  box.className = "miles-wall";
  box.hidden = true;
  for (const m of todo) box.appendChild(card(m));
  btn.onclick = () => {
    box.hidden = !box.hidden;
    btn.textContent = box.hidden ? `未达成 ${todo.length} 项 ▾` : "收起未达成 ▴";
  };
  host.append(btn, box);
}

function renderLibraryStats(o) {
  const host = $("spLibrary");
  host.innerHTML = "";
  const metrics = [
    ["藏书", `${o.library_books || 0} 本`, "当前书库，不含回收站"],
    ["已统计页数", (o.library_pages || 0).toLocaleString(), `已解析页数书籍的总页数 · ${o.books_with_pages || 0} 本有页数`],
    ["累计阅读", fmtDurLong(o.total_seconds || 0), `${o.total_sessions || 0} 次阅读记录`],
    ["累计翻页", `${o.total_pages || 0} 页`, "阅读行为，单位：页"],
    ["笔记与高亮", `${o.notes_total || 0} 条`, `笔记 ${o.notes_with_note || 0} 条`],
  ];
  for (const [name, value, detail] of metrics) {
    const card = document.createElement("div");
    card.className = "sp-libmetric";
    const s = document.createElement("span");
    s.textContent = name;
    const b = document.createElement("b");
    b.textContent = value;
    const sm = document.createElement("small");
    sm.textContent = detail;
    card.append(s, b, sm);
    host.appendChild(card);
  }
  // 精确重复组等次要指标归入「高级统计」折叠区，不占核心 KPI
  const adv = $("spAdvanced");
  if (adv) {
    adv.innerHTML = "";
    const advMetrics = [
      ["精确重复组", `${o.duplicate_groups || 0} 组`, "仅完整内容哈希已确认的重复"],
    ];
    for (const [name, value, detail] of advMetrics) {
      const card = document.createElement("div");
      card.className = "sp-libmetric";
      const s = document.createElement("span");
      s.textContent = name;
      const b = document.createElement("b");
      b.textContent = value;
      const sm = document.createElement("small");
      sm.textContent = detail;
      card.append(s, b, sm);
      adv.appendChild(card);
    }
  }
  const formats = $("spFormats");
  formats.innerHTML = "";
  const rows = o.formats || [];
  const totalFormats = Math.max(1, rows.reduce((sum, f) => sum + (f.count || 0), 0));
  for (const f of rows) {
    const share = Math.round(((f.count || 0) / totalFormats) * 100);
    const row = document.createElement("div");
    row.className = "spfmt";
    const name = document.createElement("span");
    name.className = "name";
    name.textContent = (f.format || "unknown").toUpperCase();
    const track = document.createElement("div");
    track.className = "track";
    const fill = document.createElement("i");
    fill.style.width = `${share}%`;
    track.appendChild(fill);
    const n = document.createElement("span");
    n.className = "n";
    n.textContent = `${f.count} 本 · ${share}%`;
    row.append(name, track, n);
    formats.appendChild(row);
  }
}

async function loadStats() {
  const goal = statGoal();
  for (const b of $("statPage").querySelectorAll(".sp-goal button")) {
    b.classList.toggle("on", Number(b.dataset.goal) === goal);
  }
  let o;
  try {
    o = await invoke("stats_overview", { root: curRoot(), goalMinutes: goal });
  } catch (e) {
    $("spSub").textContent = "读取失败：" + e;
    return;
  }
  const pct = Math.min(1, o.today / Math.max(1, o.goal_seconds));
  $("spRing").style.opacity = pct > 0 ? "1" : "0";
  $("spRing").style.strokeDasharray = `${pct * RING_LEN} ${RING_LEN}`;
  $("spRingBig").textContent = o.today > 0 ? fmtDur(o.today) : "0 分钟";
  $("spRingSub").textContent = `目标 ${Math.round(o.goal_seconds / 60)} 分钟 · ${Math.round(pct * 100)}%`;
  const bits = [];
  if (o.today_pages) bits.push(`翻页 ${o.today_pages} 页`);
  if (o.today_auto) bits.push(`其中自动 ${fmtDur(o.today_auto)}`);
  bits.push(`连续 ${o.streak} 天`);
  $("spMeta").textContent = bits.join(" · ");
  $("spSub").textContent = `累计 ${fmtDurLong(o.total_seconds)} · ${o.total_days} 天有记录 · 读完 ${o.books_finished} 本`;
  $("statStreak").textContent = `${o.streak} 天`;
  renderLibraryStats(o);

  const weekLabels = ["一", "二", "三", "四", "五", "六", "日"];
  const todayKey = new Date().toLocaleDateString("sv-SE");
  statBars(
    $("spWeek"),
    o.week.map((d, i) => ({
      label: weekLabels[i],
      date: d.day,
      seconds: d.seconds,
      on: d.day === todayKey,
      future: d.day > todayKey,
    }))
  );
  const weekSum = o.week.reduce((a, d) => a + d.seconds, 0);
  $("spWeekSum").textContent = weekSum ? `共 ${fmtDur(weekSum)}` : "本周还没读";

  statBars(
    $("spMonths"),
    o.months.map((m) => ({
      label: `${Number(m.month.slice(5))} 月`,
      date: m.month,
      seconds: m.seconds,
      on: m.month === todayKey.slice(0, 7),
    }))
  );
  const monSum = o.months.reduce((a, m) => a + m.seconds, 0);
  $("spMonSum").textContent = monSum ? `共 ${fmtDur(monSum)}` : "近半年还没有记录";

  statMiles($("spMiles"), o.milestones);

  // 接着读
  const cand = baseBooks
    .filter((b) => b.percent > 0 && b.percent < 0.99 && b.state !== "finished" && (b.status || "") !== "archived")
    .sort((a, b) => (b.last_read || 0) - (a.last_read || 0))[0];
  const box = $("spCont");
  box.innerHTML = "";
  if (!cand) {
    const e = document.createElement("div");
    e.className = "empty";
    e.textContent = "没有读到一半的书。打开一本读几页，这里会接着上次的位置。";
    box.appendChild(e);
  } else {
    const t = document.createElement("div");
    t.className = "title";
    t.textContent = cand.title || "(无标题)";
    const p = document.createElement("div");
    p.textContent = `已读 ${Math.round(cand.percent * 100)}%${cand.author ? " · " + authorLabel(cand) : ""}`;
    const bar = document.createElement("div");
    bar.className = "bar";
    const i = document.createElement("i");
    i.style.width = `${Math.round(cand.percent * 100)}%`;
    bar.appendChild(i);
    const go = document.createElement("button");
    go.className = "go";
    go.textContent = "继续阅读 →";
    go.onclick = () => {
      closeStats();
      openBook(cand);
    };
    box.append(t, p, bar, go);
  }
}

$("navStats").onclick = () => openStats();
$("spClose").onclick = () => closeStats();
$("statPage").addEventListener("click", (ev) => {
  const b = ev.target.closest(".sp-goal button");
  if (!b) return;
  localStorage.setItem(STAT_GOAL_KEY, b.dataset.goal);
  loadStats();
});

// ---------- 主页：Hero + 在读书架 ----------
let homeOpen = false;
const homeController = createMainHome({
  coverUrl: (book) => `${BASE}/fit/${encodeURIComponent(book.key)}?v=${coverV}`,
  initialView: viewMode,
  getRoot: () => curRoot(),
  onViewChange: (mode) => setViewMode(mode, { render: false, fromHome: true }),
  onOpenBook: (book) => openBook(book),
  onShowDetail: (book, opts) => {
    setCurrent(book.key);
    showDetail(book, opts);
  },
  // 0.2.5：三行「查看全部」跳对应筛选页；卡片操作统一右键，不再有 ⋯
  onShelfJump: (target) => {
    if (target === "reading" || target === "toread") {
      handleFilterSwitch(target);
    } else if (target === "recent") {
      const nav = $("navRecentAdded");
      if (nav) nav.click();
    }
  },
  // 0.2.5：统计小组件跳转——统计页 / 在读筛选页
  onStatJump: (target) => {
    if (target === "reading") {
      const nav = $("navReading");
      if (nav) nav.click();
    } else {
      openStats();
    }
  },
});

async function openHome() {
  homeOpen = true;
  closeStats();
  closeNotes();
  activeFilter = null;
  bookView = null;
  await clearAllSelection();
  if (!homeOpen) return;
  $("libraryView").hidden = true;
  $("shell").classList.remove("no-detail");
  // 0.2.11 第3步：窄窗（≤1040px，详情栏以抽屉形式浮在页面上）回到主页时自动收起抽屉，不遮住 Hero；
  // 宽窗下详情栏是常驻侧列，保持原样不动
  if (window.matchMedia("(max-width: 1040px)").matches) $("shell").classList.remove("force-detail");
  markActive();
  // 先用缓存立即出画面，再完整重取全库，避免从筛选页切回主页时空白或只显示子集
  homeController.open(baseBooks);
  await loadLibrary({ preserveHome: true });
}

function closeHome() {
  if (!homeOpen) return;
  homeOpen = false;
  homeController.close();
  $("libraryView").hidden = false;
  $("navHome").classList.remove("on");
}

$("navHome").onclick = () => openHome();

// 0.2.11 第3步：窗口从宽拖到窄（≤1040px）时详情栏会变成浮层抽屉；此时若正停在主页，自动收起抽屉，
// 避免盖住 Hero。用户点「查看详情」仍可重新打开。
window.addEventListener("resize", () => {
  if (!homeOpen) return;
  if (window.matchMedia("(max-width: 1040px)").matches) $("shell").classList.remove("force-detail");
});

// ---------- R7 B3-03 笔记 / 书签一级页（0.2.2 共用页面组件） ----------
let notesOpen = false;
// 入口：notes=笔记（默认划线 + 笔记） / bookmarks=书签（默认书签）
let np2Entry = "notes";
// 筛选胶囊：all / excerpt / note / bookmark；空串表示跟随入口默认
let np2Pill = "";
let np2Query = "";
let np2Last = null;
let np2Selected = new Set();

function np2HasNote(it) {
  return !!(it && noteUserText(it.note || "").trim());
}

// 客户端过滤：后端取当前 root 全部条目，这里按入口/胶囊决定显隐
function np2ItemVisible(it) {
  if (np2Pill === "excerpt") return it.kind === "excerpt";
  if (np2Pill === "note") return np2HasNote(it);
  if (np2Pill === "bookmark") return it.kind === "bookmark";
  if (np2Pill === "all") return true;
  // 未选胶囊：跟随入口默认
  if (np2Entry === "bookmarks") return it.kind === "bookmark";
  return it.kind === "excerpt" || np2HasNote(it); // 笔记入口：划线 + 笔记
}

// 对 overview 结果做客户端过滤，返回可见 books（重算每本书可见计数）
function np2FilterOverview(o) {
  if (!o || !Array.isArray(o.books)) return { total: 0, excerpt: 0, bookmark: 0, with_note: 0, books: [] };
  const books = [];
  let total = 0, excerpt = 0, bookmark = 0, with_note = 0;
  for (const b of o.books) {
    const items = (b.items || []).filter(np2ItemVisible);
    if (!items.length) continue;
    let ex = 0, bm = 0, wn = 0;
    for (const it of items) {
      if (it.kind === "excerpt") ex++; else bm++;
      if (np2HasNote(it)) wn++;
    }
    total += items.length; excerpt += ex; bookmark += bm; with_note += wn;
    books.push({ ...b, items, excerpt: ex, bookmark: bm, with_note: wn });
  }
  return { total, excerpt, bookmark, with_note, books };
}

async function openNotes() {
  notesOpen = true;
  closeStats();
  closeHome();
  $("notePage").hidden = false;
  $("libraryView").hidden = true;
  $("shell") && $("shell").classList.add("no-detail"); // 笔记页不展示右侧书籍详情
  $("navNotes") && $("navNotes").classList.toggle("on", np2Entry === "notes");
  $("navBookmarks") && $("navBookmarks").classList.toggle("on", np2Entry === "bookmarks");
  if ($("np2Title")) $("np2Title").textContent = np2Entry === "bookmarks" ? "书签" : "笔记";
  await loadNotesPage();
}

function closeNotes() {
  if (!notesOpen) return;
  notesOpen = false;
  $("notePage").hidden = true;
  $("libraryView").hidden = homeOpen;
  $("shell") && $("shell").classList.remove("no-detail");
  $("navNotes") && $("navNotes").classList.remove("on");
  $("navBookmarks") && $("navBookmarks").classList.remove("on");
}

// 取当前 root 下的条目，前端再按胶囊/入口过滤；query 与选中 keys 交后端减少回传。
// root 与书库列表同口径，避免虚高计数。
// 导出时把胶囊翻成后端能表达的过滤（excerpt / bookmark / 仅带备注），
// 「笔记」入口的「划线 + 笔记」后端表达不了，交给导出后的全量更安全 —— 保持不过滤。
function np2Args(forExport = false) {
  let kind = null;
  let onlyNote = false;
  if (forExport) {
    if (np2Pill === "excerpt") kind = "excerpt";
    else if (np2Pill === "bookmark") kind = "bookmark";
    else if (np2Pill === "note") onlyNote = true;
    else if (!np2Pill && np2Entry === "bookmarks") kind = "bookmark";
  }
  return {
    kind,
    onlyNote,
    query: np2Query.trim() || null,
    keys: forExport && np2Selected.size ? [...np2Selected] : null,
    root: curRoot(),
  };
}

function syncNp2Filters() {
  for (const b of $("np2Filters").querySelectorAll("button")) {
    b.classList.toggle("on", b.dataset.pill === np2Pill);
  }
}

/// 时间：今天的只显时分，其余显日期
function np2When(iso) {
  if (!iso || iso.length < 10) return "";
  const day = iso.slice(0, 10);
  const today = new Date().toLocaleDateString("sv-SE");
  if (day === today && iso.length >= 16) return iso.slice(11, 16);
  return day.slice(5);
}

// 在当前书库里找这本书（取封面 / 标签 / 定位打开用）
function np2FindBook(key) {
  return baseBooks.find((x) => x.key === key) || null;
}

function np2BookCover(key) {
  return `${BASE}/thumb/${encodeURIComponent(key)}?v=${coverV}`;
}

// 定位打开：开阅读窗口并跳到该条目的 href/ratio
function np2Locate(key, title, href, ratio) {
  const bk = np2FindBook(key);
  const arg = { key, title: title || (bk && bk.title) || "" };
  if (href) {
    // 章节地址去掉 char_offset 尾巴，阅读窗口按 href 匹配章节
    arg.href = String(href).split("#char_offset=")[0];
    arg.ratio = Number(ratio) || 0;
  }
  // 0.2.12：原窗口内打开时直接内嵌定位，不另开窗口（与退回内嵌分支同一套 openBook+seek）
  if (readerWindowMode() === "inline") {
    if (!bk) return;
    closeNotes();
    openBook(bk).then(() => {
      if (arg.href) applyReaderSeek({ href: arg.href, ratio: arg.ratio });
    });
    return;
  }
  invoke("open_reader_window", arg).catch(async (e) => {
    console.warn("阅读窗口开不出来，退回内嵌", e);
    if (bk) {
      closeNotes();
      await openBook(bk);
      if (arg.href) applyReaderSeek({ href: arg.href, ratio: arg.ratio });
    }
  });
}

/// 位置文案：绝不把 `OPS/chapter19.xhtml` 这类内部路径展示给用户
function np2LocText(it) {
  const pct = `${Math.round((Number(it && it.ratio) || 0) * 100)}%`;
  const href = String((it && it.href) || "");
  const lt = String((it && it.location_type) || "");
  if (href.startsWith("pdf:page=")) {
    const pi = parseInt(href.slice("pdf:page=".length), 10);
    if (Number.isFinite(pi) && pi >= 0) return `第 ${pi + 1} 页`;
  }
  if (lt === "char_offset" || href.startsWith("md:") || href.startsWith("docx-")) {
    const off = it && it.char_offset;
    return off != null ? `第 ${off} 字 · ${pct}` : pct;
  }
  return pct;
}

function renderNotesPage(raw) {
  const host = $("np2Books");
  host.innerHTML = "";
  const o = np2FilterOverview(raw);
  if (!o.books.length) {
    const e = document.createElement("div");
    e.className = "np2-empty";
    const noExcerpt = !(raw && raw.excerpt);
    if (np2Query) {
      e.textContent = "没有匹配的内容，换个关键词试试。";
    } else if (np2Entry === "bookmarks" && (!np2Pill || np2Pill === "bookmark")) {
      e.textContent = "还没有书签。阅读时想记下某一页，点书签按钮就能留一条，这里会按书收齐。";
    } else if ((np2Pill === "excerpt" || (np2Entry === "notes" && !np2Pill)) && noExcerpt) {
      e.textContent = "还没有划线摘录，阅读时选中文字即可添加。";
    } else {
      e.textContent = "这个筛选下没有内容。换个条件试试，或点「全部」。";
    }
    host.appendChild(e);
    return;
  }
  for (const b of o.books) {
    const card = document.createElement("div");
    card.className = "np2-bk";

    const head = document.createElement("div");
    head.className = "np2-bh";

    // 顶部：小封面缩略图 + 书名/作者（可点击定位）
    const thumb = document.createElement("div");
    thumb.className = "np2-thumb";
    const im = document.createElement("img");
    im.src = np2BookCover(b.key);
    im.alt = "";
    im.onerror = () => { im.style.display = "none"; thumb.classList.add("noimg"); thumb.textContent = (b.title || "?").slice(0, 1); };
    thumb.appendChild(im);

    const pick = document.createElement("label");
    pick.className = "np2-pick";
    pick.title = "选中后导出只包含这本书";
    const cb = document.createElement("input");
    cb.type = "checkbox";
    cb.checked = np2Selected.has(b.key);
    cb.onchange = () => {
      if (cb.checked) np2Selected.add(b.key); else np2Selected.delete(b.key);
      updateNp2Summary(o);
    };
    pick.appendChild(cb);

    const meta = document.createElement("div");
    meta.className = "np2-meta";
    const trow = document.createElement("div");
    trow.className = "np2-trow";
    const tbtn = document.createElement("button");
    tbtn.type = "button";
    tbtn.className = "np2-link";
    tbtn.textContent = `《${b.title}》`;
    tbtn.title = "定位打开这本书";
    const firstIt = b.items[0];
    tbtn.onclick = () => np2Locate(b.key, b.title, firstIt && firstIt.href, firstIt && firstIt.ratio);
    trow.appendChild(tbtn);
    const au = document.createElement("div");
    au.className = "np2-au";
    au.textContent = b.author ? authorLabel({ author: b.author, nationality: b.nationality }) : "未知作者";
    const cnt = document.createElement("div");
    cnt.className = "np2-cnt";
    const bits = [];
    if (b.excerpt) bits.push(`摘录 ${b.excerpt}`);
    if (b.bookmark) bits.push(`书签 ${b.bookmark}`);
    if (b.with_note) bits.push(`笔记 ${b.with_note}`);
    cnt.textContent = bits.join(" · ");
    meta.append(trow, au, cnt);

    head.append(thumb, pick, meta);
    card.appendChild(head);

    // 主体：每条摘录 / 书签
    for (const it of b.items) {
      const row = document.createElement("div");
      row.className = "np2-it";
      const top = document.createElement("div");
      top.className = "np2-it-top";
      const tag = document.createElement("span");
      tag.className = "tag" + (it.kind === "excerpt" ? "" : " bm");
      tag.textContent = it.kind === "excerpt" ? "摘录" : "书签";
      top.appendChild(tag);
      if (np2HasNote(it)) {
        const bd = document.createElement("span");
        bd.className = "np2-badge";
        bd.textContent = "笔记";
        top.appendChild(bd);
      }
      const right = document.createElement("span");
      right.className = "np2-it-right";
      const locBtn = document.createElement("button");
      locBtn.type = "button";
      locBtn.className = "np2-locate";
      locBtn.textContent = "定位";
      locBtn.title = "在阅读窗口中定位到这里";
      locBtn.onclick = () => np2Locate(b.key, b.title, it.href, it.ratio);
      right.appendChild(locBtn);
      // 0.2.8 Batch 5C.5：主窗口笔记项也统一「复制 / 编辑 / 删除」
      const copyBtn = document.createElement("button");
      copyBtn.type = "button";
      copyBtn.className = "np2-mini";
      copyBtn.textContent = "复制";
      copyBtn.title = "复制摘录与笔记";
      copyBtn.onclick = async () => {
        const isPdf = String(b.format || b.fmt || "").toLowerCase() === "pdf" ||
          /^pdf:/i.test(String(it.href || "")) || /"locator"/.test(String(it.note || ""));
        const userNote = noteUserText(it.note || "").trim();
        const txt = isPdf && it.kind === "excerpt"
          ? userNote
          : [String(it.text || "").trim(), userNote].filter(Boolean).join("\n");
        if (!txt) { toast(isPdf && it.kind === "excerpt" ? "这条没有可复制的笔记内容" : "没有可复制的内容"); return; }
        const ok = await copyText(txt);
        toast(ok ? "已复制" : "复制失败");
      };
      right.appendChild(copyBtn);
      // 0.2.8 Batch 5A.9：卡片行内编辑（保存/取消），不再用原生 prompt
      let openInlineEdit = null;
      const editBtn = document.createElement("button");
      editBtn.type = "button";
      editBtn.className = "np2-mini";
      editBtn.textContent = "编辑";
      editBtn.title = "编辑这条的笔记内容";
      editBtn.onclick = () => { if (openInlineEdit) openInlineEdit(); };
      right.appendChild(editBtn);
      const delBtn = document.createElement("button");
      delBtn.type = "button";
      delBtn.className = "np2-mini danger";
      delBtn.textContent = "删除";
      delBtn.title = "删除这条标记";
      delBtn.onclick = async () => {
        if (!confirm("删除这条标记？删除后阅读器里的高亮/书签也会一起消失，且不可恢复。")) return;
        try {
          await invoke("delete_bookmark", { key: b.key, id: it.id });
          toast("已删除");
          await loadNotesPage();
        } catch (e) {
          toast("删除失败：" + e);
        }
      };
      right.appendChild(delBtn);
      top.appendChild(right);
      row.appendChild(top);

      const body = document.createElement("div");
      body.className = "np2-body";
      const text = (it.text || "").trim();
      if (text) {
        const tx = document.createElement("div");
        tx.className = "tx";
        tx.textContent = text;
        body.append(tx);
      } else {
        // 无摘录的书签：补全章节 / 位置 / 百分比 / 时间 上下文，不只显示「第 0% 处」
        const ctx = document.createElement("div");
        ctx.className = "tx dim";
        const parts = [];
        const ch0 = (it.chapter || "").trim();
        if (ch0) parts.push(`章节：${ch0}`);
        parts.push(`位置：${np2LocText(it)}`);
        if (it.created_at) parts.push(np2When(it.created_at));
        ctx.textContent = parts.join(" · ");
        body.appendChild(ctx);
      }
      const note = np2HasNote(it) ? noteUserText(it.note || "").trim() : "";
      if (note) {
        const nt = document.createElement("div");
        nt.className = "nt";
        nt.textContent = note;
        body.appendChild(nt);
      }
      row.appendChild(body);

      openInlineEdit = () => {
        const old = body.querySelector(".np2-edit");
        if (old) { const ta = old.querySelector("textarea"); if (ta) ta.focus(); return; }
        const wrap = document.createElement("div");
        wrap.className = "np2-edit";
        const ta = document.createElement("textarea");
        ta.rows = 3;
        ta.placeholder = "写点笔记…";
        ta.value = noteUserText(it.note || "");
        const bar = document.createElement("div");
        bar.className = "np2-edit-bar";
        const save = document.createElement("button");
        save.type = "button";
        save.className = "np2-mini np2-save";
        save.textContent = "保存";
        const cancel = document.createElement("button");
        cancel.type = "button";
        cancel.className = "np2-mini";
        cancel.textContent = "取消";
        const close = () => wrap.remove();
        save.onclick = async () => {
          const v = ta.value.trim();
          try {
            // PDF 摘录只改 userNote，保留定位元数据，不覆盖摘录原文
            const raw = noteWithUserText(it.note || "", v);
            await invoke("update_bookmark_note", { key: b.key, id: it.id, note: raw });
            toast(v ? "笔记已保存" : "已清空笔记");
            await loadNotesPage();
          } catch (e) {
            toast("保存笔记失败：" + e);
          }
        };
        cancel.onclick = close;
        ta.onkeydown = (ev) => {
          if (ev.key === "Escape") { ev.preventDefault(); close(); }
          else if (ev.key === "Enter" && (ev.ctrlKey || ev.metaKey)) { ev.preventDefault(); save.click(); }
        };
        bar.append(save, cancel);
        wrap.append(ta, bar);
        body.appendChild(wrap);
        ta.focus();
        try { ta.setSelectionRange(ta.value.length, ta.value.length); } catch (e) {}
      };
      row.ondblclick = (ev) => {
        if (ev.target.closest && ev.target.closest("button,input,textarea,a")) return;
        if (openInlineEdit) openInlineEdit();
      };

      // 底部：章节 · 位置/百分比 · 时间 · 标签 chips
      const mt = document.createElement("div");
      mt.className = "mt";
      const ch = (it.chapter || "").trim() || "（未分章）";
      const pos = np2LocText(it);
      mt.textContent = [ch, pos, np2When(it.created_at)].filter(Boolean).join(" · ");
      const bk = np2FindBook(b.key);
      const tags = (bk && bk.tags) || [];
      for (const tg of tags.slice(0, 5)) {
        mt.appendChild(document.createTextNode(" · "));
        const c = document.createElement("span");
        c.className = "chip";
        c.textContent = tg;
        mt.appendChild(c);
      }
      row.appendChild(mt);

      card.appendChild(row);
    }
    host.appendChild(card);
  }
}

/// 左栏角标：当前书库总条数（root 同口径，避免读全库虚高）。失败留空，不打扰
async function refreshNoteBadge() {
  try {
    const o = await invoke("notes_overview", { root: curRoot() });
    $("noteCount").textContent = String(o.total || 0);
    // 0.2.2：书签单独一个角标，和「笔记」入口各显各的
    if ($("bmCount")) $("bmCount").textContent = String(o.bookmark || 0);
  } catch (e) {}
}

function updateNp2Summary(raw) {
  const o = np2FilterOverview(raw || np2Last);
  let sub = o.total
    ? `共 ${o.total} 条 · 摘录 ${o.excerpt} · 书签 ${o.bookmark} · 笔记 ${o.with_note} · ${o.books.length} 本书`
    : "共 0 条";
  if (np2Selected.size) sub += ` · 已选 ${np2Selected.size} 本用于导出`;
  $("np2Sub").textContent = sub;
  const cs = $("np2ClearSel");
  if (cs) cs.hidden = np2Selected.size === 0;
  // 0.2.2：没有可导出的内容时直接禁用导出入口
  const eb = $("np2ExportBtn");
  if (eb) eb.disabled = !o.total;
}

async function loadNotesPage() {
  syncNp2Filters();
  let o;
  try {
    o = await invoke("notes_overview", np2Args());
  } catch (e) {
    $("np2Sub").textContent = "读取失败：" + e;
    $("np2Books").innerHTML = "";
    return;
  }
  np2Last = o;
  $("noteCount").textContent = o.total ? `${o.total}` : "0";
  if ($("bmCount")) $("bmCount").textContent = o.bookmark ? `${o.bookmark}` : "0";
  updateNp2Summary();
  renderNotesPage(o);
}

async function np2Export(fmt, scope) {
  const useSel = scope === "sel";
  const vis = np2FilterOverview(np2Last);
  if (!vis.total) { toast("当前没有可导出的内容"); return; }
  if (useSel && !np2Selected.size) { toast("还没有选中任何书"); return; }
  try {
    const arg = np2Args(useSel);
    if (!useSel) arg.keys = null; // 导出全部忽略选中
    const path = await invoke("export_notes_all", { format: fmt, ...arg });
    toast(`已导出到 ${path}`);
  } catch (e) {
    toast("导出失败：" + e);
  }
}

$("navNotes").onclick = () => {
  if (notesOpen && np2Entry === "notes") return closeNotes();
  np2Entry = "notes";
  np2Pill = "";
  openNotes();
};
// R7 B4-03：清空最近打开
$("recentClear") && ($("recentClear").onclick = clearRecent);
$("np2Close").onclick = () => closeNotes();
$("np2Filters").addEventListener("click", (ev) => {
  const b = ev.target.closest("button");
  if (!b || !b.dataset.pill) return;
  np2Pill = b.dataset.pill;
  loadNotesPage();
});
let np2Timer = null;
$("np2Query").addEventListener("input", () => {
  np2Query = $("np2Query").value;
  clearTimeout(np2Timer);
  np2Timer = setTimeout(loadNotesPage, 220);
});
$("np2Query").addEventListener("keydown", (ev) => {
  if (ev.key === "Escape") {
    ev.stopPropagation();
    $("np2Query").value = "";
    np2Query = "";
    loadNotesPage();
  }
});
// 导出下拉：Markdown / TXT / Word / JSON / CSV，区分全部与选中
(() => {
  const btn = $("np2ExportBtn");
  const menu = $("np2ExportMenu");
  if (!btn || !menu) return;
  const close = () => { menu.hidden = true; };
  btn.onclick = (ev) => {
    ev.stopPropagation();
    menu.hidden = !menu.hidden;
  };
  menu.addEventListener("click", (ev) => {
    const b = ev.target.closest("button[data-fmt]");
    if (!b) return;
    close();
    np2Export(b.dataset.fmt, b.dataset.scope === "sel" ? "sel" : "all");
  });
  document.addEventListener("click", (ev) => {
    if (!menu.hidden && !menu.contains(ev.target) && ev.target !== btn) close();
  });
})();
$("np2ClearSel") && ($("np2ClearSel").onclick = () => {
  np2Selected.clear();
  for (const cb of $("np2Books").querySelectorAll(".np2-pick input")) cb.checked = false;
  updateNp2Summary();
});

// ---------- 搜索框事件 ----------
// 0.2.7：输入 180ms 防抖；回车 / 清空立即刷新，保留当前筛选与排序（refresh 本身不重置）
let qTimer = 0;
$("q").addEventListener("input", () => {
  clearTimeout(qTimer);
  if (searchMode === "fulltext") {
    qTimer = setTimeout(() => { qTimer = 0; runFullTextSearch(); }, 250);
    return;
  }
  qTimer = setTimeout(() => { qTimer = 0; refresh(); }, 180);
});
$("q").addEventListener("keydown", (ev) => {
  if (ev.key === "Escape") {
    clearTimeout(qTimer);
    qTimer = 0;
    $("q").value = "";
    if (searchMode === "fulltext") { $("ftPanel").hidden = true; $("searchBox").classList.remove("has"); refresh(); return; }
    refresh();
  } else if (ev.key === "Enter") {
    clearTimeout(qTimer);
    qTimer = 0;
    if (searchMode === "fulltext") { runFullTextSearch(); return; }
    refresh(); // 回车立即搜索，不等防抖
    // 只有一本命中时直接打开，省一次点击
    if (books.length === 1) openBook(books[0]);
  }
});
$("qclear").onclick = () => {
  clearTimeout(qTimer);
  $("q").value = "";
  $("q").focus();
  if (searchMode === "fulltext") { $("ftPanel").hidden = true; $("searchBox").classList.remove("has"); refresh(); return; }
  refresh();
};

// ---------- 0.2.12 书内全文搜索（FTS5 trigram，2 字走 LIKE 回退） ----------
// 模式按钮在输入框右侧；全文模式不改变书架过滤，结果列在输入框下方的面板里。
// 片段里的 `<mark>` 是后端加的高亮标记，前端先整体转义再把这一对标签放回来。
let ftTimer = 0, ftSeq = 0, ftIndexing = false, ftJobId = 0;

function escHtml(s) {
  return String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
}
function renderMark(s) {
  return escHtml(s).replace(/&lt;(\/?)mark&gt;/g, "<$1mark>");
}

function applySearchMode() {
  const full = searchMode === "fulltext";
  const m = $("qmode");
  if (m) {
    m.classList.toggle("on", full);
    m.textContent = full ? "全文" : "书名";
    m.title = full ? "当前：搜书内全文（点击切回书名 / 作者）" : "当前：搜书名 / 作者（点击切换为书内全文）";
  }
  $("q").placeholder = full ? "搜索书内全文（至少 2 个字）..." : "搜索书名、作者、标签或 ISBN...";
  $("ftPanel").hidden = true;
  if (full) runFullTextSearch();
  else if (baseBooks.length) refresh();
}

async function fetchIndexStatus() {
  try { return await invoke("search_index_status"); } catch (e) { return null; }
}

function renderFtStatus(st) {
  const el = $("ftStatus");
  if (!st) { el.innerHTML = ""; return; }
  const parts = [];
  if (st.indexed > 0) parts.push(`已建索引 <b>${st.indexed}</b> / ${st.eligible} 本${st.chars ? `，正文 ${st.chars > 1e6 ? (st.chars / 1e6).toFixed(1) + " M" : Math.round(st.chars / 1e3) + " k"} 字` : ""}`);
  else parts.push(`还没有建索引（PDF / 漫画不索引）`);
  if (st.empty) parts.push(`· ${st.empty} 本抽不出正文`);
  let action = "";
  if (st.pending > 0) action = st.indexed > 0 ? ` · 待建 ${st.pending} 本 <a id="ftBuild">继续建索引</a>` : ` <a id="ftBuild">立即建索引</a>`;
  else if (st.indexed > 0 && st.eligible > 0) action = ` · <a id="ftRebuild">重建</a>`;
  el.innerHTML = `<span>${parts.join(" ")}${action}</span>`;
  const build = $("ftBuild");
  if (build) build.onclick = () => buildFullTextIndex(false);
  const rebuild = $("ftRebuild");
  if (rebuild) rebuild.onclick = () => buildFullTextIndex(true);
}

// 建索引：一批 24 本循环到没有待建；rebuild=true 先清空再后台重建。
// 0.2.13：rebuild 走后台任务（search_rebuild_index 立即返回 job_id，进度经
// search-index-progress 事件推送，可取消）；continue 仍逐批调用 search_index_batch。
// 期间面板底部显示进度条 + 取消按钮，界面其余部分可继续操作。
async function buildFullTextIndex(rebuild) {
  if (ftIndexing) return;
  ftIndexing = true;
  const el = $("ftStatus");
  const paintProgress = (html) => {
    if (el) el.innerHTML = `<div class="ft-progress">${html}</div>`;
  };
  const cancelBtn = `<a id="ftCancel">取消</a>`;
  try {
    if (rebuild) {
      paintProgress(`正在清空并重建索引… ${cancelBtn}`);
      const c = $("ftCancel");
      if (c) c.onclick = () => { invoke("search_index_cancel").catch(() => {}); };
      const jobId = await invoke("search_rebuild_index");
      ftJobId = jobId;
      // 后续由 search-index-progress 事件驱动完成；这里 await 只等拿到 job_id，不阻塞 UI
      return;
    }
    for (let i = 0; i < 200; i++) {
      paintProgress(`正在建索引… ${cancelBtn}`);
      const c = $("ftCancel");
      if (c) c.onclick = () => { invoke("search_index_cancel").catch(() => {}); };
      const r = await invoke("search_index_batch", { limit: 24 });
      const st = await fetchIndexStatus();
      paintProgress(`正在建索引… 本批 ${r.items.length} 本，剩余 ${r.remaining} 本 ${cancelBtn}`);
      if (!st || st.pending <= 0 || r.items.length === 0) break;
      await new Promise((res) => setTimeout(res, 60));
    }
    toast("全文索引建好了");
  } catch (e) {
    toast(`建索引失败：${e}`);
  }
  ftIndexing = false;
  await runFullTextSearch(true);
}

// 0.2.13：重建/建索引进度事件。stage = running / done / cancelled / error。
function onIndexProgress(e) {
  const p = (e && e.payload) || {};
  if (p.job_id && ftJobId && p.job_id !== ftJobId) return; // 忽略过期任务的事件
  const el = $("ftStatus");
  if (!el) return;
  if (p.stage === "running") {
    const total = Number(p.total) || 0;
    const done = Number(p.done) || 0;
    const pct = total > 0 ? Math.min(100, Math.round((done / total) * 100)) : 0;
    const cur = p.current ? `，正在《${escHtml(p.current)}》` : "";
    el.innerHTML = `<div class="ft-progress"><span class="ft-bar"><i style="width:${pct}%"></i></span>` +
      `<span>已建 ${done} / ${total}${cur}</span><a id="ftCancel">取消</a></div>`;
    const c = $("ftCancel");
    if (c) c.onclick = () => { invoke("search_index_cancel").catch(() => {}); };
  } else if (p.stage === "done") {
    ftIndexing = false;
    ftJobId = 0;
    toast(`全文索引重建完成：${p.indexed ?? p.done ?? 0} 本（${((p.ms || 0) / 1000).toFixed(1)} s）`);
    finishIndexRefresh();
  } else if (p.stage === "cancelled") {
    ftIndexing = false;
    ftJobId = 0;
    toast("已取消重建，保留已完成部分");
    finishIndexRefresh();
  } else if (p.stage === "error") {
    ftIndexing = false;
    ftJobId = 0;
    toast(`重建失败：${p.error || "未知错误"}`);
    finishIndexRefresh();
  }
}
// 建索引/重建收尾：拉最新索引状态刷新状态栏，再刷新搜索结果。
// 不能只靠 runFullTextSearch——输入框为空时它会提前 return，状态栏就卡在进度条上。
async function finishIndexRefresh() {
  const st = await fetchIndexStatus();
  if (st) renderFtStatus(st);
  await runFullTextSearch(true);
}
try { listen("search-index-progress", onIndexProgress); } catch (e) { console.warn("索引进度订阅失败", e); }

async function runFullTextSearch(keepQuery) {
  if (searchMode !== "fulltext") return;
  const panel = $("ftPanel"), list = $("ftList");
  const q = (keepQuery ? $("q").value : $("q").value).trim();
  $("searchBox").classList.toggle("has", !!q);
  if (q.length < 2) {
    panel.hidden = true;
    return;
  }
  const seq = ++ftSeq;
  panel.hidden = false;
  list.innerHTML = `<div class="ft-empty">正在搜索书内全文…</div>`;
  const st = await fetchIndexStatus();
  if (st && st.indexed === 0) {
    list.innerHTML = `<div class="ft-empty">还没有建全文索引。<br>点下方「立即建索引」，PDF / 漫画会自动跳过。</div>`;
    renderFtStatus(st);
    return;
  }
  let r;
  try {
    r = await invoke("search_library_fulltext", { query: q, limit: 200 });
  } catch (e) {
    if (seq !== ftSeq) return;
    list.innerHTML = `<div class="ft-empty">搜索失败：${escHtml(String(e))}</div>`;
    renderFtStatus(st);
    return;
  }
  if (seq !== ftSeq) return;
  if (!r.hits.length) {
    list.innerHTML = `<div class="ft-empty">没有找到包含「${escHtml(q)}」的书内正文${q.length < 3 ? "（2 个字只能逐字匹配）" : ""}</div>`;
  } else {
    list.innerHTML = r.hits
      .map((h) => `<div class="ft-item" data-key="${escHtml(h.book_key)}" title="点击打开《${escHtml(h.title)}》">
        <div class="ft-head"><span class="ft-title">${renderMark(h.title) || "(无标题)"}</span><span class="ft-author">${renderMark(h.author)}</span><span class="ft-src">${escHtml(h.source)}</span></div>
        <div class="ft-snip">${renderMark(h.snippet)}</div></div>`)
      .join("") + (r.has_more ? `<div class="ft-empty">只显示前 ${r.hits.length} 条（共 ${r.total} 条），换个更具体的词试试</div>` : "");
    list.querySelectorAll(".ft-item").forEach((el) => {
      el.onclick = () => {
        const b = baseBooks.find((x) => x.key === el.dataset.key);
        if (b) openBook(b, q);
        else toast("这本书不在当前书架里（可能已移出书库）");
      };
    });
  }
  renderFtStatus(st);
}

$("qmode").onclick = () => {
  searchMode = searchMode === "fulltext" ? "meta" : "fulltext";
  try { localStorage.setItem("bs.searchMode", searchMode); } catch (e) {}
  applySearchMode();
  $("q").focus();
};
// 点到面板外面就收起
document.addEventListener("click", (ev) => {
  if (searchMode !== "fulltext") return;
  if ($("searchBox").contains(ev.target)) return;
  $("ftPanel").hidden = true;
});
applySearchMode();
window.addEventListener("keydown", (ev) => {
  if ((ev.ctrlKey || ev.metaKey) && ev.key.toLowerCase() === "f") {
    ev.preventDefault();
    $("q").focus();
    $("q").select();
  }
});

// 返回书库前把最后位置与进度结算一次（防抖中的那一次可能还没发出去）
function flushPosition() {
  if (!curKey || !chapters.length) return;
  const a = currentAnchor();
  const href = isPaged() ? curHref : (chapters[a.idx] && chapters[a.idx].href) || curHref;
  const pct = Math.min(1, (a.idx + a.ratio) / chapters.length);
  const args = posArgs(href, a.ratio);
  args.index = a.idx;
  invoke("save_position", args).catch((e) => console.warn("进度保存失败", e));
  // 同一 quick_hash 可能有重复记录，一起更新，免得书架两行显示不一致
  for (const b of baseBooks.filter((x) => x.key === curKey)) {
    if (pct > b.percent) b.percent = pct;
    b.last_read = Date.now() / 1000;
    // 已读完的不会被往前翻降级
    if (b.state !== "finished") b.state = b.percent >= 0.99 ? "finished" : "reading";
  }
  clearTimeout(saveTimer);
  clearTimeout(pagedSaveTimer);
}

/// 0.1.72 补全：独立阅读窗口写进度后，书库卡片立刻跟着走（不整页重排，
/// 免得打断正在进行的搜索 / 多选 / 滚动）。列表与统计等下一次 refresh 自然更新。
function applyReaderProgress(p) {
  if (READER_MODE || !p || !p.key) return;
  const pct = Math.min(1, Math.max(0, Number(p.percent) || 0));
  const done = pct >= 0.99;
  let hit = false;
  for (const b of baseBooks) {
    if (b.key !== p.key) continue;
    if (pct > b.percent) b.percent = pct;
    b.last_read = p.last_read || Math.floor(Date.now() / 1000);
    if (b.state !== "finished") b.state = b.percent >= 0.99 ? "finished" : "reading";
    hit = true;
  }
  if (!hit) return;
  for (const card of document.querySelectorAll(`.card[data-key="${CSS.escape(p.key)}"]`)) {
    let prog = card.querySelector(".prog");
    let pctEl = card.querySelector(".pct");
    if (!prog) {
      prog = document.createElement("div");
      prog.className = "prog";
      prog.appendChild(document.createElement("i"));
      pctEl = document.createElement("div");
      pctEl.className = "pct";
      card.append(prog, pctEl);
    }
    const fill = prog.querySelector("i");
    if (fill) fill.style.width = `${done ? 100 : Math.round(pct * 100)}%`;
    if (pctEl) {
      pctEl.classList.toggle("done", done);
      pctEl.textContent = done ? "✓ 已读完" : (pct >= 0.01 ? `已读 ${Math.round(pct * 100)}%` : "在读");
    }
  }
}

$("back").onclick = () => {
  // 独立阅读窗口：返回书库 = 把书库窗口提上来，自己留着（一窗一书，可并排读）
  if (READER_MODE) {
    backToLibrary();
    return;
  }
  sessFlush(true);
  flushPosition();
  if (immers) setImmersive(false);
  setRsetOpen(false);
  clearTimeout(barTimer);
  $("reader").classList.remove("on");
  $("reader").classList.remove("bar-idle");
  $("back").hidden = true;
  applyRuler();
  stopAuto();
  if (obs) obs.disconnect();
  const host = $("bookHost");
  if (host.shadowRoot) host.shadowRoot.innerHTML = "";
  $("pages").onscroll = null;
  curSection = null;
  refresh();
  if (statsOpen) loadStats();
  if (notesOpen) loadNotesPage();
  if (homeOpen) homeController.render(baseBooks);
};
$("rescan").onclick = rescan;

// 书库管理：批量管理模式 / 批量编辑元数据
$("miBatchMode").onclick = () => {
  setMenuOpen("libMenu", "libBtn", false);
  $("navAll").click();
  setSelMode(true);
};
$("miBulkEdit").onclick = () => {
  setMenuOpen("libMenu", "libBtn", false);
  openBulkEditModal();
};

// ---------- 0.1.76：顶栏「添加书籍▾」「书库▾」下拉 ----------
function setMenuOpen(menuId, btnId, on) {
  const menu = $(menuId);
  const btn = $(btnId);
  if (!menu || !btn) return;
  menu.hidden = !on;
  btn.setAttribute("aria-expanded", on ? "true" : "false");
}
function bindTopMenu(menuId, btnId) {
  const btn = $(btnId);
  const menu = $(menuId);
  if (!btn || !menu) return;
  btn.onclick = (ev) => {
    ev.stopPropagation();
    const open = menu.hidden;
    setMenuOpen("addMenu", "addBtn", false);
    setMenuOpen("libMenu", "libBtn", false);
    setMenuOpen("settingsMenu", "settingsBtn", false);
    setToolsOpen(false);
    setMenuOpen(menuId, btnId, open);
  };
  menu.addEventListener("click", (ev) => {
    if (ev.target.closest("button:not([disabled])")) setMenuOpen(menuId, btnId, false);
  });
}
bindTopMenu("addMenu", "addBtn");
bindTopMenu("libMenu", "libBtn");
bindTopMenu("settingsMenu", "settingsBtn");
document.addEventListener("click", (ev) => {
  if (!$("addMenu").hidden && !$("addTools").contains(ev.target)) setMenuOpen("addMenu", "addBtn", false);
  if (!$("libMenu").hidden && !$("libTools").contains(ev.target)) setMenuOpen("libMenu", "libBtn", false);
  if (!$("settingsMenu").hidden && !$("settingsTools").contains(ev.target)) setMenuOpen("settingsMenu", "settingsBtn", false);
});
window.addEventListener("keydown", (ev) => {
  if (ev.key === "Escape") {
    setMenuOpen("addMenu", "addBtn", false);
    setMenuOpen("libMenu", "libBtn", false);
    setMenuOpen("settingsMenu", "settingsBtn", false);
    setToolsOpen(false);
  }
});

// ---------- 0.2.9：关于独立页面（运行时版本 / 更新检查 / 仓库与诊断） ----------
const GITHUB_REPO = "https://github.com/zhengquanstudio/BookShelf";
const GITHUB_ISSUES = `${GITHUB_REPO}/issues`;
const GITHUB_RELEASES_LATEST = `${GITHUB_REPO}/releases/latest`;
async function refreshAppVersion() {
  try {
    const v = await invoke("app_version");
    if (!v) return "";
    const ver = String(v);
    if ($("aboutVer")) $("aboutVer").textContent = `版本 ${ver}`;
    if ($("setAboutVer")) $("setAboutVer").textContent = `当前 ${ver}`;
    return ver;
  } catch (e) {
    return "";
  }
}
refreshAppVersion();

function openAbout() {
  setMenuOpen("settingsMenu", "settingsBtn", false);
  $("aboutMsg").textContent = "";
  $("aboutNotes").hidden = true;
  $("aboutNotes").textContent = "";
  $("aboutOpen").hidden = true;
  refreshAppVersion();
  $("aboutModal").classList.add("on");
}
$("aboutBtn") && ($("aboutBtn").onclick = openAbout);
$("aboutClose") && ($("aboutClose").onclick = () => $("aboutModal").classList.remove("on"));
$("aboutModal") && ($("aboutModal").onclick = (ev) => {
  if (ev.target === $("aboutModal")) $("aboutModal").classList.remove("on");
});
let aboutRelease = null;
$("aboutCheck") && ($("aboutCheck").onclick = async () => {
  const btn = $("aboutCheck");
  btn.disabled = true;
  $("aboutOpen").hidden = true;
  $("aboutNotes").hidden = true;
  $("aboutNotes").textContent = "";
  $("aboutMsg").textContent = "检查中…";
  try {
    const st = await invoke("check_update");
    aboutRelease = st;
    if (st && st.current) {
      $("aboutVer").textContent = `版本 ${st.current}`;
      if ($("setAboutVer")) $("setAboutVer").textContent = `当前 ${st.current}`;
    } else {
      await refreshAppVersion();
    }
    if (!st.has_update) {
      $("aboutMsg").textContent = `当前已是最新版本 v${st.current}（GitHub 最新正式版 v${st.latest}）`;
      return;
    }
    $("aboutMsg").textContent = `发现新版本 v${st.latest}（当前 v${st.current}）`;
    const raw = (st.notes || "").trim();
    const summary = raw ? (raw.length > 800 ? raw.slice(0, 800) + "…" : raw) : "该版本未附更新摘要。";
    $("aboutNotes").textContent = summary;
    $("aboutNotes").hidden = false;
    $("aboutOpen").textContent = "前往 GitHub 下载";
    $("aboutOpen").hidden = false;
  } catch (e) {
    aboutRelease = null;
    $("aboutMsg").textContent = "检查更新失败：" + e;
    $("aboutOpen").textContent = "前往 GitHub Releases";
    $("aboutOpen").hidden = false;
  } finally {
    btn.disabled = false;
  }
});
$("aboutOpen") && ($("aboutOpen").onclick = () => {
  invoke("open_external_url", { url: GITHUB_RELEASES_LATEST }).catch((e) => toast(String(e)));
});
$("aboutGithub") && ($("aboutGithub").onclick = () => {
  invoke("open_external_url", { url: GITHUB_REPO }).catch((e) => toast(String(e)));
});
$("aboutIssues") && ($("aboutIssues").onclick = () => {
  invoke("open_external_url", { url: GITHUB_ISSUES }).catch((e) => toast(String(e)));
});
$("aboutCopyDiag") && ($("aboutCopyDiag").onclick = async () => {
  const btn = $("aboutCopyDiag");
  btn.disabled = true;
  try {
    const info = await invoke("app_info").catch(() => null);
    const ver = (await refreshAppVersion()) || (info && info.version) || "未知";
    const plat = (navigator.userAgentData && navigator.userAgentData.platform) || navigator.platform || navigator.userAgent || "未知";
    const diag = [
      `版本: ${ver}`,
      `平台: ${plat}`,
      `数据目录: ${(info && info.data_dir) || "未知"}`,
      `书库根目录: ${(info && (info.root || info.default_library)) || "未设置"}`,
      `上次体检: ${fmtLastCheck()}`,
    ].join("\n");
    const ok = await copyText(diag);
    toast(ok ? "已复制诊断信息" : "复制失败，请手动复制");
  } catch (e) {
    toast("复制诊断信息失败：" + e);
  } finally {
    btn.disabled = false;
  }
});

// 添加书籍三项
function currentImportOptions() {
  return {
    root: defaultRoot()?.path || "",
    mode: localStorage.getItem("bookshelf.import.mode") || "copy",
    unknown: localStorage.getItem("bookshelf.import.unknown") || "pending",
    conflict: localStorage.getItem("bookshelf.import.conflict") || "rename",
    template: localStorage.getItem("bookshelf.naming.template") || NM_DEFAULT,
  };
}
function renderRootNeeded() {
  const grid = $("grid");
  grid.className = "";
  grid.innerHTML = '<div class="emptybox"><b>还没有电子书主目录</b><div>选择主目录后，导入的书会默认复制进去；取消不会创建任何目录。</div><button id="rootEmptyPick" class="primary">设置主目录</button></div>';
  $("rootEmptyPick").onclick = openRootOnboarding;
}
let bootDefaultLibrary = "";
function openRootOnboarding() {
  $("rootOnboardPath").value = defaultRoot()?.path || bootDefaultLibrary || "";
  $("rootOnboardModal").classList.add("on");
}
$("rootOnboardBrowse").onclick = async () => {
  try {
    const picked = await invoke("pick_folders");
    if (picked && picked.length) $("rootOnboardPath").value = picked[0];
  } catch (e) {
    if (!String(e).includes("没有选择")) toast("打开目录选择器失败：" + e);
  }
};
$("rootOnboardCancel").onclick = () => {
  $("rootOnboardModal").classList.remove("on");
  renderRootNeeded();
};
$("rootOnboardOk").onclick = async () => {
  const path = $("rootOnboardPath").value.trim();
  if (!path) { toast("先选择电子书主目录"); return; }
  $("rootOnboardOk").disabled = true;
  try {
    await setDefaultRoot(path);
    rootsView = currentRoots();
    renderLibraries();
    $("root").value = defaultRoot()?.path || path;
    $("rootOnboardModal").classList.remove("on");
    await loadLibrary();
  } catch (e) {
    toast("设置主目录失败：" + e);
  } finally {
    $("rootOnboardOk").disabled = false;
  }
};
// 1.5.2：「导入文件夹」= 选目录、递归列出其中的电子书进暂存区预览后再入库，
// 与「书库▾ → 添加书库根目录」(browseFolders，直接扫描登记) 语义分开。
$("miFolder").onclick = async () => {
  if (!defaultRoot()) {
    openRootOnboarding();
    return;
  }
  let picked;
  try {
    picked = await invoke("pick_folders");
  } catch (e) {
    if (!String(e).includes("没有选择")) toast("打开目录选择器失败：" + e);
    return;
  }
  if (!Array.isArray(picked) || !picked.length) return;
  await openImportStage(picked, async (okCount, skipped = 0, failed = 0) => {
    if (okCount) {
      toast(`导入完成：成功 ${okCount}，跳过 ${skipped}${failed ? `，失败 ${failed}` : ""}`);
      await reloadCurrent();
    } else {
      toast("暂存区没有入库任何书");
    }
  });
};
$("miFile").onclick = async () => {
  if (!defaultRoot()) {
    openRootOnboarding();
    return;
  }
  try {
    // 0.2.6：先选路径进暂存区确认，不再直接入库
    const paths = await invoke("pick_files_paths");
    if (!Array.isArray(paths) || !paths.length) return;
    await openImportStage(paths, async (okCount, skipped = 0, failed = 0) => {
      if (okCount) {
        toast(`导入完成：成功 ${okCount}，跳过 ${skipped}${failed ? `，失败 ${failed}` : ""}`);
        await reloadCurrent();
      } else {
        toast("暂存区没有入库任何书");
      }
    });
  } catch (e) {
    if (!String(e).includes("没有选择")) toast("选文件失败：" + e);
  }
};
$("miPaste").onclick = () => {
  $("pasteTitle").value = "";
  $("pasteText").value = "";
  $("pasteModal").classList.add("on");
  setTimeout(() => $("pasteText").focus(), 50);
};
$("pasteClose").onclick = () => $("pasteModal").classList.remove("on");
$("pasteCancel").onclick = () => $("pasteModal").classList.remove("on");
$("pasteModal").addEventListener("click", (ev) => {
  if (ev.target === $("pasteModal")) $("pasteModal").classList.remove("on");
});
$("pasteOk").onclick = async () => {
  const text = $("pasteText").value;
  if (!text.trim()) { toast("先粘贴一些文字"); return; }
  let title = $("pasteTitle").value.trim();
  if (!title) title = text.split(/\r?\n/).find((l) => l.trim())?.trim().slice(0, 60) || "粘贴文本";
  try {
    // 0.2.6：剪贴板先落盘进暂存区，确认后再入库
    const path = await invoke("import_stage_paste", { title, text });
    $("pasteModal").classList.remove("on");
    await openImportStage([path], async (okCount, skipped = 0, failed = 0) => {
      if (okCount) {
        toast(`导入完成：成功 ${okCount}，跳过 ${skipped}${failed ? `，失败 ${failed}` : ""}`);
        await reloadCurrent();
      }
    });
  } catch (e) {
    toast("导入失败：" + e);
  }
};

// 设置中心「同步与备份」用到的两个入口（顶栏菜单已不再暴露）
async function restoreFromExternal() {
  let path;
  try { path = await invoke("pick_backup_file"); }
  catch (e) { toast("选择文件失败：" + e); return; }
  if (!path) return;
  openConfirm({
    title: "从备份文件恢复",
    text: "将用这个 zip 里的书库替换当前书库；恢复前会自动给当前库留一份备份，本机 device_id 不会被覆盖。",
    paths: [path],
    warn: "当前书库的后续改动会被替换，此操作不进撤销栈。",
    okText: "开始恢复",
    danger: true,
    onOk: async () => {
      try {
        const rep = await invoke("backup_restore_external", { path });
        let note = `已恢复 ${rep.books} 本`;
        if (rep.config_json) note += applySettings(rep.config_json) ? "，界面设置已还原" : "，界面设置格式不对已跳过";
        toast(note);
        await loadLibrary();
        await loadBackups();
      } catch (e) { toast("恢复失败：" + e); }
    },
  });
}

async function loadDataDir() {
  const pathEl = $("dataDirPath");
  const outEl = $("dataDirOut");
  const migEl = $("dataDirMig");
  const btnsEl = $("dataDirMigBtns");
  const usageEl = $("dataDirUsage");
  if (usageEl) usageEl.textContent = "占用：计算中…";
  try {
    const st = await invoke("migration_status");
    pathEl.textContent = st.target_dir || "未知";
    outEl.className = "mtout muted";
    outEl.textContent = "";
    if (st.pending) {
      migEl.hidden = false;
      migEl.className = "mtout";
      migEl.textContent = `检测到旧数据目录（${st.legacy_dir}，${st.legacy_books} 本书），可迁移到当前目录。`;
      btnsEl.hidden = false;
    } else {
      migEl.hidden = true;
      btnsEl.hidden = true;
    }
  } catch (e) {
    pathEl.textContent = "读取失败";
    outEl.className = "mtout bad";
    outEl.textContent = "读取数据目录失败：" + e;
  }
  // 0.2.12：只读统计数据目录占用（不含书库根目录），失败不阻塞页面
  try {
    const u = await invoke("data_dir_usage");
    if (usageEl) {
      usageEl.textContent = `占用约 ${fmtSize(u.bytes)} · ${u.files} 个文件${u.capped ? "（已截断统计）" : ""}`;
      usageEl.title = `统计目录：${u.path}`;
    }
  } catch (e) {
    if (usageEl) usageEl.textContent = "占用：无法统计";
  }
}
$("dataDirOpen").onclick = async () => {
  try { const p = await invoke("data_dir_open_dir"); toast("已打开：" + p); }
  catch (e) { toast("打开失败：" + e); }
};
$("dataDirMigrate").onclick = async () => {
  const btn = $("dataDirMigrate");
  btn.disabled = true;
  btn.textContent = "迁移中…";
  try {
    const target = await invoke("migrate_data_dir");
    toast("迁移完成，重启软件后生效：" + target);
    await loadDataDir();
  } catch (e) {
    toast("迁移失败：" + e);
  } finally {
    btn.disabled = false;
    btn.textContent = "迁移到新目录";
  }
};
$("dataDirSkip").onclick = async () => {
  try {
    toast("已取消迁移，正在重启并使用旧数据目录…");
    await invoke("migration_skip");
    await loadDataDir();
  } catch (e) {
    toast("操作失败：" + e);
  }
};
$("dataDirChange").onclick = async () => {
  let dir;
  try {
    const picked = await invoke("pick_folders");
    if (picked && picked.length) dir = picked[0];
  } catch (e) {
    if (!String(e).includes("没有选择")) toast("打开目录选择器失败：" + e);
    return;
  }
  if (!dir) return;
  try {
    const rec = await invoke("data_dir_recognize", { path: dir });
    if (rec.has_db) {
      openConfirm({
        title: "切换数据目录",
        text: `该目录已有 BookShelf 数据（${rec.books} 本书）。`,
        warn: "将直接加载该目录数据（当前数据不迁移），重启软件后生效。",
        okText: "切换并重启",
        danger: true,
        onOk: async () => {
          await invoke("data_dir_switch", { path: dir, copyCurrent: false });
          toast("已切换，重启软件后生效");
        },
      });
    } else {
      openConfirm({
        title: "切换数据目录",
        text: "该目录为空。",
        warn: "将把当前数据复制到该目录并切换，重启软件后生效。",
        okText: "复制并切换",
        danger: true,
        onOk: async () => {
          await invoke("data_dir_switch", { path: dir, copyCurrent: true });
          toast("已复制并切换，重启软件后生效");
        },
      });
    }
  } catch (e) {
    toast("识别目录失败：" + e);
  }
};
// 启动时检测旧数据迁移（只在满足条件时弹一次）
async function checkDataDirMigration() {
  try {
    const st = await invoke("migration_status");
    if (!st.pending) return;
    openConfirm({
      title: "检测到旧数据目录",
      text: `检测到旧数据目录（${st.legacy_dir}，${st.legacy_books} 本书），是否迁移到新的数据目录（${st.target_dir}）？`,
      warn: "迁移前会自动备份；暂不迁移则继续使用旧数据目录并重启，不再提示。",
      okText: "立即迁移",
      cancelText: "暂不迁移，继续使用旧目录",
      onOk: async () => {
        try {
          const target = await invoke("migrate_data_dir");
          toast("迁移完成，重启软件后生效：" + target);
        } catch (e) { toast("迁移失败：" + e); }
      },
      onCancel: async () => {
        try {
          toast("已取消迁移，正在重启并使用旧数据目录…");
          await invoke("migration_skip");
        } catch (e) {}
      },
    });
  } catch (e) {
    console.warn("旧数据迁移检测失败", e);
  }
}
// 0.1.71：路径行独立出来，回车/「读取」都能按当前输入重新读书库
// 0.1.79：顶栏「书库目录 + 读取」行已移除，根目录改由「添加书籍」设置

$("root").addEventListener("keydown", (ev) => {
  if (ev.key === "Enter") loadLibrary();
});


// ---------- R6-01 命名模板 ----------
// 0.1.76：默认 = 作者在前 + 书名 + 年份（年份取出版日期，见 Rust naming_items）
const NM_DEFAULT = NM_PRESETS["author-year"];
const NM_VARS = ["作者", "书名", "副标题", "系列", "卷号", "年份", "国家", "出版社", "ISBN", "作者全", "扩展名"];
// 0.1.85：卷号模板（arabic / zero / cn / bracket / none），默认 calibre 风格
function getNmVolumeStyle() {
  return localStorage.getItem("bookshelf.naming.volume_style") || "arabic";
}
// 0.1.78：0.1.76 的四套默认模板把「国家占位」留给了本版，升级用户如果还留着旧默认，
// 归档向导会一直渲染不出 [美]。只升「恰好等于旧默认」的，用户自定义过的模板一律保留。
(function upgradeNamingCountry() {
  try {
    if (localStorage.getItem("bookshelf.naming.country.v1") === "1") return;
    const OLD = {
      "{作者} - {书名}{卷号} ({年份}).{扩展名}": "author-year",
      "{作者} - {书名}{卷号}.{扩展名}": "author",
      "{书名}{卷号} - {作者} ({年份}).{扩展名}": "title-year",
      "{书名}{卷号} - {作者}.{扩展名}": "title",
    };
    const cur = localStorage.getItem("bookshelf.naming.template");
    const preset = cur && OLD[cur];
    if (preset) localStorage.setItem("bookshelf.naming.template", NM_PRESETS[preset]);
    localStorage.setItem("bookshelf.naming.country.v1", "1");
  } catch (e) {
    console.warn("[naming] 模板升级跳过", e);
  }
})();
let nmTpl = localStorage.getItem("bookshelf.naming.template") || NM_DEFAULT;
let nmTimer = null;
let nmBusy = false;
$("nmRoot").value = localStorage.getItem("bookshelf.naming.root") || "";
$("nmLayout").value = localStorage.getItem("bookshelf.naming.layout") || "author";
$("nmAction").value = localStorage.getItem("bookshelf.naming.action") || "rename";

let nmContextKeys = null;
function nmKeys() {
  if (nmContextKeys) return nmContextKeys;
  if (selection.size) return [...selection].slice(0, 40);
  return books.slice(0, 24).map((b) => b.key);
}

function renderNmVars() {
  const box = $("nmVars");
  box.innerHTML = "";
  for (const v of NM_VARS) {
    const b = document.createElement("button");
    b.type = "button";
    b.textContent = `{${v}}`;
    b.onclick = () => {
      const inp = $("nmTpl");
      const at = inp.selectionStart ?? inp.value.length;
      inp.value = inp.value.slice(0, at) + `{${v}}` + inp.value.slice(inp.selectionEnd ?? at);
      inp.focus();
      inp.selectionStart = inp.selectionEnd = at + v.length + 2;
      scheduleNmPreview();
    };
    box.appendChild(b);
  }
}

function renderNmRows(rows) {
  const list = $("nmList");
  list.innerHTML = "";
  if (!rows || !rows.length) {
    const e = document.createElement("div");
    e.className = "empty";
    e.textContent = "当前列表没有可预览的书";
    list.appendChild(e);
    return;
  }
  for (const r of rows) {
    const row = document.createElement("div");
    row.className = "nmrow " + (r.status === "conflict" ? "conflict" : r.status === "blocked" ? "blocked" : "");
    const old = document.createElement("div");
    old.className = "old";
    old.textContent = r.original_name || r.original_path;
    old.title = r.original_path;
    const arr = document.createElement("div");
    arr.className = "arr";
    arr.textContent = "→";
    const neu = document.createElement("div");
    neu.className = "new";
    neu.textContent = r.proposed_name || "（无法生成）";
    neu.title = r.proposed_path || "";
    const badge = document.createElement("div");
    badge.className = "badge";
    badge.textContent = r.status === "conflict" ? "⚠ 已加序号" : r.status === "blocked" ? "✕ 无法生成" : "✓ 就绪";
    if (r.message) badge.title = r.message;
    row.append(old, arr, neu, badge);
    list.appendChild(row);
  }
}

function nmArchiveMode() {
  return $("nmAction").value !== "rename";
}

function syncNmActions() {
  const arch = nmArchiveMode();
  $("nmLayout").disabled = !arch;
  $("nmRoot").disabled = !arch;
  localStorage.setItem("bookshelf.naming.action", $("nmAction").value);
  localStorage.setItem("bookshelf.naming.layout", $("nmLayout").value);
  localStorage.setItem("bookshelf.naming.root", $("nmRoot").value.trim());
}

async function renderNmPreview() {
  const tpl = $("nmTpl").value.trim() || NM_DEFAULT;
  const keys = nmKeys();
  const hint = $("nmHint");
  if (!keys.length) {
    $("nmList").innerHTML = '<div class="empty">当前列表没有可预览的书</div>';
    return;
  }
  syncNmActions();
  const arch = nmArchiveMode();
  if (arch && !$("nmRoot").value.trim()) {
    hint.textContent = "先填写归档根目录，再预览目标路径。";
    $("nmList").innerHTML = "";
    return;
  }
  hint.textContent = arch ? `按模板预览 ${keys.length} 本（归档路径）；不改文件。` : `按模板预览 ${keys.length} 本（原地改名）；不改文件。`;
  try {
    const rows = arch
      ? await invoke("naming_archive_preview", {
          template: tpl, keys, root: $("nmRoot").value.trim(), base: $("root").value.trim() || DEFAULT_ROOT,
          layout: $("nmLayout").value, limit: 40, volumeStyle: getNmVolumeStyle(),
        })
      : await invoke("naming_preview", { template: tpl, keys, limit: 40, volumeStyle: getNmVolumeStyle() });
    renderNmRows(rows);
    const c = rows.filter((r) => r.status === "conflict").length;
    const b = rows.filter((r) => r.status === "blocked").length;
    hint.textContent = `预览 ${rows.length} 本：就绪 ${rows.length - c - b}·冲突加序号 ${c}·无法生成 ${b}`;
  } catch (e) {
    hint.textContent = "预览失败：" + e;
    $("nmList").innerHTML = "";
  }
}

function scheduleNmPreview() {
  clearTimeout(nmTimer);
  nmTimer = setTimeout(renderNmPreview, 350);
}

function openNaming(keys) {
  nmContextKeys = Array.isArray(keys) ? keys : null;
  if ($("nmTpl").value !== nmTpl) $("nmTpl").value = nmTpl;
  $("nmModal").classList.add("on");
  renderNmPreview();
}

function closeNaming() {
  $("nmModal").classList.remove("on");
  nmContextKeys = null;
}

$("nmClose").onclick = closeNaming;
$("nmCancel").onclick = closeNaming;
$("nmTpl").addEventListener("input", scheduleNmPreview);
$("nmAction").onchange = () => { syncNmActions(); renderNmPreview(); };
$("nmLayout").onchange = () => { syncNmActions(); renderNmPreview(); };
$("nmRoot").addEventListener("input", scheduleNmPreview);
$("nmReset").onclick = () => {
  $("nmTpl").value = NM_DEFAULT;
  renderNmPreview();
};
$("nmSave").onclick = () => {
  nmTpl = $("nmTpl").value.trim() || NM_DEFAULT;
  localStorage.setItem("bookshelf.naming.template", nmTpl);
  toast("命名模板已保存");
  closeNaming();
};
$("nmApply").onclick = async () => {
  if (nmBusy) return;
  const tpl = $("nmTpl").value.trim() || NM_DEFAULT;
  const keys = nmKeys();
  const action = $("nmAction").value;
  const label = action === "rename" ? "原地重命名" : action === "move" ? "移动到归档目录" : "复制到归档目录";
  if (!keys.length) return toast("当前没有可处理的书");
  if (action !== "rename" && !$("nmRoot").value.trim()) return toast("请先填写归档根目录");
  const warn = action === "rename"
    ? `将按模板改名 ${keys.length} 本（不改目录）。继续？`
    : `${action === "move" ? "移动" : "复制"} ${keys.length} 本到：\n${$("nmRoot").value.trim()}\n继续？`;
  if (!confirm(warn)) return;
  nmBusy = true;
  $("nmApply").disabled = true;
  $("nmHint").textContent = "正在执行…";
  try {
    const r = await invoke("naming_apply", {
      template: tpl, keys, action, root: $("nmRoot").value.trim(),
      base: $("root").value.trim() || DEFAULT_ROOT, layout: $("nmLayout").value,
      volumeStyle: getNmVolumeStyle(),
    });
    localStorage.setItem("bookshelf.naming.root", $("nmRoot").value.trim());
    let msg = `完成 ${r.done} 本`;
    if (r.skipped) msg += ` · 跳过 ${r.skipped}`;
    if (r.failed) msg += ` · 失败 ${r.failed}`;
    if (r.errors && r.errors.length) msg += `：${r.errors.slice(0, 3).join("；")}`;
    toast(msg);
    closeNaming();
    await loadLibrary();
  } catch (e) {
    $("nmHint").textContent = "执行失败：" + e;
  } finally {
    nmBusy = false;
    $("nmApply").disabled = false;
  }
};
document.addEventListener("keydown", (ev) => {
  if (ev.key === "Escape" && $("nmModal").classList.contains("on")) closeNaming();
});
renderNmVars();
$("nmTpl").value = nmTpl;

for (const btn of $("viewsw").querySelectorAll("button")) {
  btn.classList.toggle("on", btn.dataset.view === viewMode);
  btn.onclick = () => {
    closeColPop();
    setViewMode(btn.dataset.view);
  };
}

// ======================================================================
// 0.1.72 独立阅读窗口：一个窗口一本书、无边框全屏、控件浮层
// ----------------------------------------------------------------------
// 窗口由 Rust 侧 `open_reader_window` 创建（decorations=false + fullscreen），
// 这里只负责：
//   ① 跳过书库初始化，直接把这本书读出来
//   ② 顶栏 / 底栏默认收起，鼠标触到屏幕上边或下边才滑出（对标 Readest）
//   ③ 关掉窗口前把阅读位置结算一次
// ======================================================================

let autoChrome = false;
let chromeTimer = null;

// ---------- 0.1.72 第三轮：ⓘ 书籍详情浮层 ----------
function riRow(dl, k, v) {
  const dt = document.createElement("dt");
  dt.textContent = k;
  const dd = document.createElement("dd");
  dd.textContent = v === null || v === undefined || v === "" ? "—" : String(v);
  dl.append(dt, dd);
}
function riSec(box, text) {
  const h = document.createElement("div");
  h.className = "ri-sec";
  h.textContent = text;
  box.appendChild(h);
}
function fmtDuration(sec) {
  const s = Math.max(0, Math.round(Number(sec) || 0));
  if (s < 60) return `${s} 秒`;
  const m = Math.floor(s / 60), h = Math.floor(m / 60);
  return h ? `${h} 小时 ${m % 60} 分` : `${m} 分钟`;
}
function appendReaderCopyrightTools(box, key) {
  riSec(box, "版权页扫描");
  const wrap = document.createElement("div");
  wrap.className = "ri-copyright";
  const scan = document.createElement("button");
  scan.textContent = "扫描书内版权页 / CIP";
  const rename = document.createElement("button");
  rename.textContent = "写回并预览重命名 / 移动";
  rename.disabled = true;
  const out = document.createElement("div");
  out.className = "ri-sub";
  out.textContent = "本地读取前几章，不联网。";
  scan.onclick = async () => {
    scan.disabled = true;
    out.textContent = "正在扫描…";
    try {
      const info = await invoke("scan_copyright", { key });
      out.replaceChildren();
      if (!info || !info.matched) {
        out.textContent = `未找到版权页（扫描 ${info ? info.scanned_files : 0} 个文档）`;
        return;
      }
      const parts = [
        ["书名", info.title], ["作者", info.author], ["译者", info.translator],
        ["ISBN", info.isbn], ["出版方", info.publisher], ["出版年", info.publish_date],
      ].filter((x) => x[1]);
      for (const [label, value] of parts) {
        const row = document.createElement("div");
        row.textContent = `${label}：${value}`;
        out.appendChild(row);
      }
      if (info.excerpt) {
        const excerpt = document.createElement("small");
        excerpt.textContent = info.excerpt;
        out.appendChild(excerpt);
      }
      rename.disabled = false;
      rename.onclick = async () => {
        rename.disabled = true;
        try {
          await invoke("apply_copyright", { key, info });
          readerDetail = await invoke("book_detail", { key });
          if (READER_MODE) {
            toast("版权页字段已写回");
            openReaderInfo();
          } else {
            toast("字段已写回；确认命名预览后才会移动或复制");
            openNaming([key]);
          }
        } catch (e) {
          toast("写回失败：" + e);
          rename.disabled = false;
        }
      };
    } catch (e) {
      out.textContent = "扫描失败：" + e;
    } finally {
      scan.disabled = false;
    }
  };
  wrap.append(scan, rename, out);
  box.appendChild(wrap);
}

async function openReaderInfo() {
  const panel = $("rInfoPanel"), box = $("rInfoBody"), mask = $("rInfoMask");
  if (!panel || !box) return;
  const key = READER_KEY || curKey || "";
  if (!readerDetail && key) {
    try { readerDetail = await invoke("book_detail", { key }); } catch (e) {}
  }
  panel.classList.remove("off");
  panel.setAttribute("aria-hidden", "false");
  if (mask) mask.classList.remove("off");
  box.innerHTML = '<div class="ri-sub">正在读取详情…</div>';
  const pdfOn = $("pdfx") && !$("pdfx").hidden;
  const model = await buildBookDetailModel(key, {
    title: pdfOn ? ($("pxRsbTitle") ? $("pxRsbTitle").textContent : "") : ($("rsbTitle") ? $("rsbTitle").textContent : ""),
    author: pdfOn ? ($("pxRsbAuthor") ? $("pxRsbAuthor").textContent : "") : ($("rsbAuthor") ? $("rsbAuthor").textContent : ""),
  }, readerDetail || {});
  box.innerHTML = "";
  box.appendChild(renderBookDetailOverview(model));
  appendReaderCopyrightTools(box, key);
}

/// 在详情弹层里直接编辑元数据（阅读窗口里没有书库那套编辑弹窗）
async function openReaderInfoEditor() {
  const box = $("rInfoBody");
  if (!box) return;
  const key = READER_KEY || curKey || "";
  const d = readerDetail || {};
  box.innerHTML = "";
  const form = document.createElement("div");
  form.className = "ri-form";
  const FIELDS = [
    ["title", "书名"], ["author", "作者"], ["publisher", "出版社"],
    ["publish_date", "出版日期"], ["isbn", "ISBN"], ["language", "语言"],
  ];
  const inputs = {};
  for (const [k, label] of FIELDS) {
    const row = document.createElement("label");
    row.className = "ri-f";
    const sp = document.createElement("span");
    sp.textContent = label;
    const inp = document.createElement("input");
    inp.value = d[k] || "";
    row.append(sp, inp);
    form.appendChild(row);
    inputs[k] = inp;
  }
  const rowDesc = document.createElement("label");
  rowDesc.className = "ri-f tall";
  const spD = document.createElement("span");
  spD.textContent = "简介";
  const ta = document.createElement("textarea");
  ta.rows = 6;
  ta.value = d.description || "";
  rowDesc.append(spD, ta);
  form.appendChild(rowDesc);
  const foot = document.createElement("div");
  foot.className = "ri-f-foot";
  const save = document.createElement("button");
  save.className = "primary";
  save.textContent = "保存";
  const cancel = document.createElement("button");
  cancel.textContent = "取消";
  cancel.onclick = () => openReaderInfo();
  save.onclick = async () => {
    const patch = {};
    for (const [k] of FIELDS) patch[k] = inputs[k].value.trim();
    patch.description = ta.value.trim();
    save.disabled = true;
    try {
      await invoke("save_metadata", { key, patch });
      toast("元数据已保存");
      try { readerDetail = await invoke("book_detail", { key }); } catch (e) {}
      setReaderBookMeta({ key, title: (readerDetail || {}).title, author: (readerDetail || {}).author });
      await openReaderInfo();
    } catch (e) {
      save.disabled = false;
      toast("保存失败：" + e);
    }
  };
  foot.append(save, cancel);
  form.appendChild(foot);
  box.appendChild(form);
  const first = form.querySelector("input");
  if (first) first.focus();
}
function closeReaderInfo() {
  const panel = $("rInfoPanel");
  if (!panel) return;
  panel.classList.add("off");
  panel.setAttribute("aria-hidden", "true");
  const mask = $("rInfoMask");
  if (mask) mask.classList.add("off");
}
function bindReaderInfo() {
  if (document.body.dataset.riBound) return;
  document.body.dataset.riBound = "1";
  const toggleInfo = (ev) => {
    if (ev) ev.stopPropagation();
    const p = $("rInfoPanel");
    if (p && !p.classList.contains("off")) closeReaderInfo();
    else openReaderInfo();
  };
  const btn = $("rsbInfoBtn");
  if (btn) btn.onclick = toggleInfo;
  // 0.2.8 Batch 5C.2：PDF 左侧栏书籍卡片上的 i 与 EPUB 复用同一开关
  const pxBtn = $("pxRsbInfoBtn");
  if (pxBtn) pxBtn.onclick = toggleInfo;
  const x = $("rInfoClose");
  if (x) x.onclick = closeReaderInfo;
  const ed = $("rInfoEdit");
  if (ed) ed.onclick = () => openReaderInfoEditor();
  const mask = $("rInfoMask");
  if (mask) mask.onclick = closeReaderInfo;
  document.addEventListener("keydown", (ev) => {
    if (ev.key !== "Escape") return;
    const p = $("rInfoPanel");
    if (p && !p.classList.contains("off")) closeReaderInfo();
  });
}

async function bootReaderWindow() {
  document.body.classList.add("win-reader");
  const rd = $("reader");
  rd.classList.add("windows-mode");
  // 默认打开不自动翻页（用户可能上次开着，阅读窗口一律从关闭态开始）
  rset.auto = false;
  // 0.2.10：左侧栏沿用模块初始化阶段读到的记忆状态（默认展开），阅读窗口不再强制收起
  autoChrome = false;
  // 0.1.72 第三轮：默认窗口化，Rust 恒传 windowed=1；F11 仍可临时切真全屏
  winFull = URL_Q.get("windowed") !== "1";
  const back = $("back");
  if (back) back.textContent = "← 书库";
  // 阅读窗口不走书库 boot()，这里单独同步自定义协议 base，封面才取得到
  try {
    const info = await invoke("app_info");
    if (info && info.base) BASE = info.base;
  } catch (e) {}
  let b = { key: READER_KEY, title: "", author: "", fmt: "", size: 0 };
  if (!READER_KEY) {
    rd.classList.add("on");
    $("statusText").textContent = "这个阅读窗口没有带书号，关掉重开一次";
    showReaderBars();
    return;
  }
  try {
    const d = await invoke("book_detail", { key: READER_KEY });
    if (d) {
      readerDetail = d;
      b.title = d.title || "";
      b.author = d.author || "";
      b.fmt = d.format || "";
      b.size = d.file_size || 0;
    }
  } catch (e) {
    console.warn("详情读不出来，按 key 直接开", e);
  }
  setReaderBookMeta({ key: READER_KEY, title: b.title, author: b.author });
  bindReaderInfo();
  await openBook(b);
  // 0.2.2：从笔记/书签页「定位」打开时，落在对应章节 + 比例
  const seek0 = readerSeekFromUrl();
  if (seek0) applyReaderSeek(seek0);
  // 这个窗口已经开着时，书库再点「定位」改走事件通知，避免重复开窗
  try {
    await listen("reader-seek", (e) => applyReaderSeek(e && e.payload));
  } catch (e) {}
  // 默认选中目录 tab，但不自动展开侧栏（只由用户主动打开）
  try {
    rsbTab = "toc";
    paintSidebar();
  } catch (e) {}
  // 0.2.12：书库全文搜索点进来（URL 带 find，或窗口已开着时收 reader-find 事件）：
  // 打开侧栏的书内搜索并跳到第一个命中，等于「定位到命中所在章节」。
  // 放在默认 toc 之后并 await，避免被 toc 重置盖掉。
  try {
    await listen("reader-find", (e) => readerOpenFind(e && e.payload && e.payload.q));
  } catch (e) {}
  const find0 = b64urlText((URL_Q.get("find") || "").trim());
  if (find0) await readerOpenFind(find0);
  // 0.2.12：详情页「语音朗读」入口打开时自动开始朗读；窗口已开着则收 reader-tts 事件
  try {
    await listen("reader-tts", () => { ttsStart(); });
  } catch (e) {}
  if (URL_Q.get("autott") === "1") setTimeout(() => ttsStart(), 420);
  // 默认不主动弹出顶部工具栏：鼠标移到屏幕上边缘再出来
}

/// 0.2.12：打开侧栏书内搜索并跳到第一个命中（全文搜索点进来时用）。
/// 正文可能还在铺，等一拍再搜；PDF / 漫画没有书内搜索，静默跳过。
async function readerOpenFind(q) {
  q = String(q || "").trim();
  if (!q || !curKey) return;
  if (!$("findInput") || $("reader").dataset.format === "pdf" || $("reader").dataset.format === "cbz") return;
  try {
    await openSidebar("find");
    $("findInput").value = q;
    await runFind();
  } catch (e) {}
}

/// 0.2.2：URL 里的 href 用 base64url 传（章节地址可能含空格 / 中文）
function b64urlText(s) {
  let t = String(s || "").replace(/-/g, "+").replace(/_/g, "/");
  while (t.length % 4) t += "=";
  try {
    const bin = atob(t);
    const bytes = Uint8Array.from(bin, (c) => c.charCodeAt(0));
    return new TextDecoder().decode(bytes);
  } catch (e) {
    return "";
  }
}

function readerSeekFromUrl() {
  const raw = (URL_Q.get("href") || "").trim();
  if (!raw) return null;
  const href = b64urlText(raw);
  if (!href) return null;
  return { href, ratio: Number(URL_Q.get("ratio")) || 0 };
}

/// 跳到指定章节 + 比例；分页模式整章重建，滚动模式直接定位锚点
function applyReaderSeek(seek) {
  if (!seek || !seek.href) return;
  // 0.2.7：PDF 书签 / 摘录定位（href 形如 pdf:page=N）按页码跳转；
  // PDF 还在载入时先挂起，openPdf 渲染完会补跳。
  if (String(seek.href).startsWith("pdf:page=")) {
    const pi = parseInt(String(seek.href).slice("pdf:page=".length), 10);
    const page = (Number.isFinite(pi) && pi >= 0 ? pi : 0) + 1;
    if (pdfx && !$("pdfx").hidden) pxGoto(page);
    else pendingPdfSeek = { page };
    return;
  }
  if (!chapters.length) return;
  // 章节地址可能带 `#char_offset=N`，匹配章节时只用前半段
  const base = String(seek.href).split("#char_offset=")[0];
  const ratio = Math.min(1, Math.max(0, Number(seek.ratio) || 0));
  const idx = chapters.findIndex((c) => c.href === base);
  if (isPaged()) {
    if (idx >= 0) buildPagedChapter(idx, ratio);
    return;
  }
  // 连续模式是从「上次位置」开始分批铺的，目标章可能在已铺范围之前 —— 先补铺
  const root = $("bookHost").shadowRoot;
  const inDom = root && root.querySelector(`.chap[data-href="${CSS.escape(base)}"]`);
  if (!inDom && idx >= 0) buildFlow(chapters, idx);
  scrollToHref(base, ratio);
  // 摘录类：等书签读完，用原文把位置对齐到字（Markdown / DOCX 的 char_offset 也走这里）
  const precise = () => {
    const sec = $("bookHost").shadowRoot
      && $("bookHost").shadowRoot.querySelector(`.chap[data-href="${CSS.escape(base)}"]`);
    if (!sec) return false;
    const hit = (annots || []).find(
      (a) => String(a.href || "").split("#char_offset=")[0] === base
        && Math.abs((Number(a.ratio) || 0) - ratio) < 0.03
        && a.text
    );
    if (!hit) return false;
    const r = rangeOfQuote(sec, hit.text, ratio, hit.char_offset);
    const el = r && r.startContainer.parentElement;
    if (el) { el.scrollIntoView({ block: "center", behavior: "smooth" }); return true; }
    return false;
  };
  if (!precise()) setTimeout(() => { if (!precise()) scrollToHref(base, ratio); }, 340);
}

/// 结算位置并把自己这个窗口关掉
async function closeReaderWindow() {
  // 0.2.11 第4步：关书时清掉所有翻页覆盖层 / 遮罩 / 定时器 / 帧率采样
  try {
    const host = $("bookHost");
    if (host && host.shadowRoot) cancelTurnAnimations(host.shadowRoot, host.shadowRoot.querySelector(".flow"));
    const st = $("pxStage");
    if (st) for (const el of st.querySelectorAll(".px-turn-overlay")) el.remove();
  } catch (e) {}
  try {
    sessFlush(true);
  } catch (e) {}
  flushPosition();
  try {
    stopAuto();
  } catch (e) {}
  try { ttsStop(); } catch (e) {} // 0.2.12：关阅读窗口停止朗读
  // 0.1.72 补全：窗口化退出时把尺寸位置记下来，下次开书恢复；全屏则保持默认
  invoke("save_window_geom", {
    w: window.innerWidth, h: window.innerHeight,
    x: window.screenX, y: window.screenY, windowed: !winFull,
  }).catch(() => {});
  // 给 save_position / 窗口几何一点时间落盘，再关窗
  setTimeout(() => {
    invoke("close_window").catch(() => window.close());
  }, 120);
}

/// 从阅读窗口切回书库（阅读窗口不关，多本可以一直开着）
async function backToLibrary() {
  try {
    sessFlush(true);
  } catch (e) {}
  flushPosition();
  try {
    await invoke("focus_main");
  } catch (e) {
    toast("书库窗口已经关了");
  }
}

// ---------------------------------------------------------------- 进度条：拖动 / 点击跳转
let railDrag = false;

function railPad() {
  return 10;
}

function railFractionAt(clientX) {
  const r = $("rProg").getBoundingClientRect();
  const pad = railPad();
  const w = Math.max(1, r.width - pad * 2);
  return Math.min(1, Math.max(0, (clientX - r.left - pad) / w));
}

function railLabel(f) {
  const n = chapters.length || 1;
  const i = Math.min(n - 1, Math.floor(f * n));
  const ch = chapters[i];
  const title = ch ? String(ch.title || "").trim().slice(0, 18) : "";
  return `${Math.round(f * 100)}%${title ? " · " + title : ""}`;
}

function paintRail(f) {
  $("rProg").style.setProperty("--rp", f.toFixed(4));
  $("rBubble").textContent = railLabel(f);
}

/// 章节刻度：按 i/n 画，和 updateReadingProgress 的进度口径一致
function renderRailTicks() {
  const box = $("rTicks");
  if (!box) return;
  box.innerHTML = "";
  const n = chapters.length;
  if (n < 2) return;
  const stepN = Math.max(1, Math.ceil(n / 60));
  for (let i = stepN; i < n; i += stepN) {
    const t = document.createElement("i");
    t.style.left = `${((i / n) * 100).toFixed(3)}%`;
    box.appendChild(t);
  }
}

/// 跳到「全书第 i 章 + 章内比例 ratio」
async function gotoChapter(i, ratio) {
  if (!chapters.length) return;
  i = Math.min(chapters.length - 1, Math.max(0, i));
  ratio = Math.min(0.999, Math.max(0, ratio));
  const href = chapters[i].href;
  // 0.1.72：拖进度条 / 快速跳转之后底栏仍显示上一章，这里同步章名
  $("statusText").textContent = `第 ${i + 1}/${chapters.length} 章 · ${chapters[i].title}`;
  if (isPaged()) {
    if (i === paged.idx) {
      measurePaged();
      goPage(Math.round(ratio * Math.max(0, paged.total - 1)), true);
    } else {
      buildPagedChapter(i, ratio);
    }
    return;
  }
  const pages = $("pages");
  pages.classList.remove("paged");
  $("bookHost").style.height = "";
  // 目标章已经铺出来了就只滚过去，别再整本重建一遍（远跳才需要重建）
  const root = $("bookHost").shadowRoot;
  const built = root && root.querySelector(`.chap[data-href="${CSS.escape(href)}"]`);
  if (built) {
    scrollToHref(href, ratio);
    return;
  }
  buildFlow(chapters, i);
  const seek = () => scrollToHref(href, ratio);
  requestAnimationFrame(() => {
    seek();
    setTimeout(seek, 320);
  });
}

async function jumpToFraction(f) {
  if (!chapters.length) return;
  f = Math.min(1, Math.max(0, f));
  const n = chapters.length;
  let i = Math.min(n - 1, Math.floor(f * n));
  let ratio = f * n - i;
  if (ratio >= 0.999) {
    ratio = 0;
    i = Math.min(n - 1, i + 1);
  }
  await gotoChapter(i, ratio);
}

$("rProg").addEventListener("pointerdown", (ev) => {
  if (!curKey || !chapters.length) return;
  railDrag = true;
  $("rProg").classList.add("drag");
  try {
    $("rProg").setPointerCapture(ev.pointerId);
  } catch (e) {}
  paintRail(railFractionAt(ev.clientX));
  footShow($("reader"));
});
$("rProg").addEventListener("pointermove", (ev) => {
  if (!railDrag) return;
  paintRail(railFractionAt(ev.clientX));
});
$("rProg").addEventListener("pointerup", (ev) => {
  if (!railDrag) return;
  railDrag = false;
  $("rProg").classList.remove("drag");
  jumpToFraction(railFractionAt(ev.clientX));
  footArm($("reader"), 1800);
});
$("rProg").addEventListener("pointercancel", () => {
  railDrag = false;
  $("rProg").classList.remove("drag");
});
$("rProg").addEventListener("mousemove", (ev) => {
  if (railDrag || !chapters.length) return;
  const f = railFractionAt(ev.clientX);
  $("rProg").style.setProperty("--rp", f.toFixed(4));
  $("rBubble").textContent = railLabel(f);
});
$("rProg").addEventListener("mouseleave", () => {
  if (railDrag) return;
  updateReadingProgress();
});

// ---------------------------------------------------------------- 快速跳转（Ctrl+G）
// 0.2.8 Batch 5C.3：EPUB/PDF 共用同一套解析规则：
//   纯数字 → 只按页码（1..totalPages），超范围提示；数字% → 百分比；
//   章节序号/章节名/首字 → 列出匹配目录条目（鼠标/上下键/回车），不自动跳转。
let jumpState = { ctx: null, mode: "empty", items: [], active: -1, hint: "", cls: "", pageN: null, pct: null, validPage: false };

function jumpIsPdf() {
  const px = $("pdfx");
  return !!(px && !px.hidden);
}

function jumpContext() {
  if (jumpIsPdf() && pdfx) {
    const total = Math.max(1, pdfx.pages || 1);
    return {
      kind: "pdf",
      totalPages: total,
      page: Math.max(1, Math.min(total, pdfx.page || 1)),
      chapters: (pdfx.toc || []).map((it, i) => ({ idx: i, title: it.title || `目录 ${i + 1}`, page: it.page || 0 })),
      pageTo: (n) => pxGoto(n),
      percentTo: (f) => pxGoto(Math.max(1, Math.min(total, Math.round(f * total)))),
      chapterTo: (it) => {
        if (it && it.page > 0) pxGoto(it.page);
        else toast("该目录项没有有效目标页");
      },
    };
  }
  const pagesEl = $("pages");
  const total = isPaged()
    ? Math.max(1, paged.total)
    : Math.max(1, Math.ceil((pagesEl.scrollHeight || 1) / Math.max(1, pagesEl.clientHeight || 1)));
  const now = isPaged()
    ? paged.page + 1
    : Math.min(total, Math.max(1, Math.round((pagesEl.scrollTop || 0) / Math.max(1, pagesEl.clientHeight || 1)) + 1));
  return {
    kind: "epub",
    totalPages: total,
    page: now,
    chapters: chapters.map((c, i) => ({ idx: i, title: (c && c.title) || `第 ${i + 1} 章`, page: 0 })),
    pageTo: (n) => {
      if (isPaged()) goPage(n - 1, true);
      else jumpToFraction(total > 1 ? (n - 1) / (total - 1) : 0);
    },
    percentTo: (f) => jumpToFraction(f),
    chapterTo: (it) => gotoChapter(it.idx, 0),
  };
}

function jumpChapterMatches(q, ctx) {
  const kw = String(q || "").trim().toLowerCase();
  if (!kw) return [];
  const m = kw.match(/^第?\s*(\d+)\s*章?$/);
  const num = m ? parseInt(m[1], 10) : null;
  const out = [];
  const seen = new Set();
  (ctx.chapters || []).forEach((c, i) => {
    if (seen.has(i)) return;
    const title = String(c.title || "");
    const tl = title.toLowerCase();
    const idxHit = num != null && i + 1 === num;
    const titleHit = tl.includes(kw) || (num != null && tl.includes(String(num)));
    if (idxHit || titleHit) {
      seen.add(i);
      out.push({ ...c, idx: i, chapterNo: i + 1 });
    }
  });
  return out.slice(0, 8);
}

function evaluateJump(raw, ctx) {
  const q = String(raw == null ? "" : raw).trim();
  if (!q) {
    return { mode: "empty", items: [], active: -1, pageN: null, pct: null, validPage: false, cls: "", hint: "输入页码、百分比（如 20%）或章节名/章节序号" };
  }
  const pctM = q.match(/^(\d+(?:\.\d+)?)\s*%$/);
  if (pctM) {
    const pct = parseFloat(pctM[1]);
    if (!(pct >= 0 && pct <= 100)) {
      return { mode: "invalid", items: [], active: -1, pageN: null, pct: null, validPage: false, cls: "err", hint: "百分比需在 0–100 之间" };
    }
    const page = ctx.kind === "pdf" ? Math.max(1, Math.min(ctx.totalPages, Math.round((pct / 100) * ctx.totalPages))) : null;
    return {
      mode: "percent", items: [], active: -1, pageN: page, pct, validPage: false, cls: "ok",
      hint: ctx.kind === "pdf" ? `${pct}% · 第 ${page} 页` : `按全书 ${pct}% 跳转`,
    };
  }
  const items = jumpChapterMatches(q, ctx);
  if (/^\d+$/.test(q)) {
    const n = parseInt(q, 10);
    const valid = n >= 1 && n <= ctx.totalPages;
    return {
      mode: "page", items, active: -1, pageN: valid ? n : null, pct: null, validPage: valid,
      cls: valid ? "ok" : "err",
      hint: valid ? `第 ${n} 页` : `页码超出范围：1–${ctx.totalPages}`,
    };
  }
  if (items.length) {
    const it = items[0];
    const extra = ctx.kind === "pdf" && it.page > 0 ? ` · 第 ${it.page} 页` : "";
    return { mode: "chapter", items, active: 0, pageN: null, pct: null, validPage: false, cls: "ok", hint: `第 ${it.chapterNo} 章 ${it.title}${extra}` };
  }
  return { mode: "chapter", items: [], active: -1, pageN: null, pct: null, validPage: false, cls: "err", hint: "没有匹配的章节" };
}

function paintJumpActive() {
  const box = $("rjList");
  const hintEl = $("rjHint");
  if (box) {
    [...box.querySelectorAll("button[data-idx]")].forEach((b) => {
      b.classList.toggle("on", Number(b.dataset.idx) === jumpState.active);
    });
  }
  if (hintEl) {
    let text = jumpState.hint, cls = jumpState.cls;
    const it = jumpState.active >= 0 ? jumpState.items[jumpState.active] : null;
    if (it) {
      text = `第 ${it.chapterNo} 章 ${it.title}` + (jumpState.ctx && jumpState.ctx.kind === "pdf" && it.page > 0 ? ` · 第 ${it.page} 页` : "");
      cls = "ok";
    }
    hintEl.textContent = text || "";
    hintEl.className = "rj-hint" + (cls ? " " + cls : "");
  }
}

function renderJumpList(q) {
  const box = $("rjList");
  if (!box) return;
  const ctx = jumpState.ctx || (jumpState.ctx = jumpContext());
  const st = evaluateJump(q, ctx);
  jumpState = { ...st, ctx };
  box.innerHTML = "";
  const raw = String(q == null ? "" : q).trim();
  if (!raw) {
    box.innerHTML = '<div class="rj-empty">输入页码、百分比（如 20%）或章节名/章节序号，回车直达</div>';
    paintJumpActive();
    return;
  }
  st.items.forEach((it, idx) => {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.dataset.idx = String(idx);
    const span = document.createElement("span");
    span.className = "rj-s";
    span.textContent = ctx.kind === "pdf" && it.page > 0 ? `第 ${it.page} 页` : `第 ${it.chapterNo} 章`;
    btn.append(document.createTextNode(it.title), span);
    btn.classList.toggle("on", idx === st.active);
    btn.onmouseenter = () => { jumpState.active = idx; paintJumpActive(); };
    btn.onclick = () => { jumpState.active = idx; submitJump(); };
    box.appendChild(btn);
  });
  if (!st.items.length && st.mode === "chapter") {
    box.innerHTML = '<div class="rj-empty">没有匹配的章节</div>';
  }
  paintJumpActive();
}

function openJump() {
  const box = $("rJump");
  if (!box) return;
  box.hidden = false;
  box.classList.add("on");
  showReaderBars();
  const ctx = jumpContext();
  jumpState = { ctx, mode: "empty", items: [], active: -1, hint: "", cls: "", pageN: null, pct: null, validPage: false };
  const inp = $("rjInput");
  inp.value = String(ctx.page || 1);
  renderJumpList(inp.value);
  inp.focus();
  inp.select();
}
function closeJump() {
  $("rJump").classList.remove("on");
  $("rJump").hidden = true;
  armReaderBars(1500);
}
function submitJump() {
  const inp = $("rjInput");
  const raw = inp.value.trim();
  const ctx = jumpState.ctx || (jumpState.ctx = jumpContext());
  if (!raw) {
    renderJumpList("");
    toast("请输入页码、百分比或章节名");
    return;
  }
  // 以当前输入重新求值，避免 IME / 粘贴后状态滞后
  const prevActive = jumpState.active;
  const st = evaluateJump(raw, ctx);
  st.ctx = ctx;
  if (st.items.length && prevActive >= 0) st.active = Math.min(st.items.length - 1, prevActive);
  jumpState = st;
  paintJumpActive();
  if (st.active >= 0 && st.items[st.active]) {
    const it = st.items[st.active];
    closeJump();
    ctx.chapterTo(it);
    return;
  }
  if (st.mode === "page" && st.pageN) {
    closeJump();
    ctx.pageTo(st.pageN);
    return;
  }
  if (st.mode === "percent" && st.pct != null) {
    closeJump();
    ctx.percentTo(st.pct / 100);
    return;
  }
  if (st.mode === "chapter" && st.items.length) {
    closeJump();
    ctx.chapterTo(st.items[0]);
    return;
  }
  toast(st.hint || "没有匹配的页码或章节");
}
$("rdJump").onclick = openJump;
if ($("pxJumpBtn")) $("pxJumpBtn").onclick = openJump;
$("rjClose").onclick = closeJump;
$("rjInput").addEventListener("input", () => renderJumpList($("rjInput").value));
$("rjInput").addEventListener("keydown", (ev) => {
  if (ev.key === "Enter") {
    ev.preventDefault();
    submitJump();
  } else if (ev.key === "ArrowDown") {
    ev.preventDefault();
    if (!jumpState.items.length) return;
    const n = jumpState.items.length;
    jumpState.active = jumpState.active < 0 ? 0 : (jumpState.active + 1) % n;
    paintJumpActive();
  } else if (ev.key === "ArrowUp") {
    ev.preventDefault();
    if (!jumpState.items.length) return;
    if (jumpState.mode === "chapter") jumpState.active = jumpState.active <= 0 ? jumpState.items.length - 1 : jumpState.active - 1;
    else jumpState.active = jumpState.active <= 0 ? -1 : jumpState.active - 1;
    paintJumpActive();
  } else if (ev.key === "Escape") {
    ev.preventDefault();
    closeJump();
  }
});
document.addEventListener("mousedown", (ev) => {
  const box = $("rJump");
  if (!box.classList.contains("on")) return;
  if (box.contains(ev.target) || ev.target.closest("#rdJump, #pxJumpBtn")) return;
  closeJump();
});

// ---------------------------------------------------------------- 窗口动作
let winFull = true;

/// 全屏 / 窗口化：全屏时无边框，退回窗口时把标题栏还给系统（不然没处拖也没处关）
async function setWinFull(on) {
  winFull = !!on;
  try {
    await invoke("set_immersive", { on: winFull });
  } catch (e) {
    console.warn("全屏切换失败", e);
  }
  // 窗口尺寸变了，分页要重新量一次
  requestAnimationFrame(() => {
    if (curKey && isPaged()) {
      measurePaged();
      goPage(Math.min(paged.page, paged.total - 1), true);
    }
    if (rset.ruler) moveRuler(rulerY);
  });
}

$("rdFull").onclick = () => {
  // 0.2.8：独立阅读窗口用 setWinFull；内嵌阅读窗口复用沉浸全屏（与 F11 一致）
  if (READER_MODE) setWinFull(!winFull);
  else setImmersive(!immers);
};
// 0.2.7：嵌入与独立窗口都提供关闭按钮；独立窗口关窗，内嵌阅读复用 #back 的关闭逻辑
if ($("rdClose")) {
  $("rdClose").onclick = () => {
    if (READER_MODE) closeReaderWindow();
    else $("back").click();
  };
}

// ---------------------------------------------------------------- 0.2.12 窄窗 ⋯ 溢出菜单
// 窄窗口下把带 .optional 的次要图标收进下拉菜单，避免直接 display:none 导致无法操作。
function rdMoreItems() {
  const head = document.querySelector("#reader.on header");
  if (!head) return [];
  return [...head.querySelectorAll("button.optional")];
}
function closeRdMore() {
  const m = $("rdMoreMenu");
  if (m) m.hidden = true;
  const b = $("rdMore");
  if (b) b.setAttribute("aria-expanded", "false");
}
function buildRdMore() {
  const menu = $("rdMoreMenu");
  if (!menu) return;
  menu.replaceChildren();
  for (const btn of rdMoreItems()) {
    const dis = btn.disabled || btn.getAttribute("aria-disabled") === "true";
    // 克隆当前图标（含自动翻页的实时状态），去掉绝对定位的倒计时角标避免在菜单里错位
    const clone = btn.cloneNode(true);
    clone.querySelectorAll(".auto-badge").forEach((n) => n.remove());
    const item = document.createElement("button");
    item.type = "button";
    item.className = "more-item";
    item.title = btn.title || btn.getAttribute("aria-label") || "";
    if (dis) { item.classList.add("disabled"); item.setAttribute("aria-disabled", "true"); }
    const label = btn.getAttribute("aria-label") || btn.title || "";
    item.innerHTML = clone.innerHTML + `<span>${escHtml(label)}</span>`;
    item.onclick = (ev) => {
      ev.stopPropagation();
      if (item.getAttribute("aria-disabled") === "true") return;
      closeRdMore();
      btn.click();
    };
    menu.appendChild(item);
  }
}
if ($("rdMore")) {
  $("rdMore").onclick = (ev) => {
    ev.stopPropagation();
    const menu = $("rdMoreMenu");
    if (!menu.hidden) { closeRdMore(); return; }
    buildRdMore();
    menu.hidden = false;
    $("rdMore").setAttribute("aria-expanded", "true");
  };
}
document.addEventListener("click", (ev) => {
  const menu = $("rdMoreMenu");
  if (!menu || menu.hidden) return;
  if (!menu.contains(ev.target) && ev.target !== $("rdMore")) closeRdMore();
});
document.addEventListener("keydown", (ev) => {
  if (ev.key === "Escape") closeRdMore();
});

// ---------------------------------------------------------------- 鼠标 / 键盘：点两侧翻页
let lastPageClick = 0;
$("pages").addEventListener("click", (ev) => {
  if (!curKey || !chapters.length) return;
  // 正文在 shadow DOM 里，点击会被重定向到 host —— 认链接/按钮必须看 composedPath
  const path = ev.composedPath ? ev.composedPath() : [];
  for (const n of path) {
    if (n && n.nodeType === 1 && /^(A|BUTTON|INPUT|TEXTAREA|SELECT)$/.test(n.tagName)) return;
  }
  if (ev.target.closest && ev.target.closest("a,button,input,textarea,select")) return;
  // 正在选字（准备高亮）就别翻页
  const sel = window.getSelection && window.getSelection();
  if (sel && sel.rangeCount && String(sel).trim().length) return;
  // 0.2.7：点在已有高亮上时交给笔记弹窗，不误翻页
  if (annAtPoint(ev.clientX, ev.clientY)) return;
  // 关掉「单击/点两侧翻页」后只保留键盘与滚动，但链接/按钮照常可点
  if (rset.clickTurn === false) return;
  const now = Date.now();
  if (now - lastPageClick < 220) return;
  lastPageClick = now;
  // 0.2.8 Batch 5A.4：分页模式按实际书页容器（#bookHost）宽度判定左右 30%；
  // 书页居中时 #pages 两侧留白会让书页内左/右 30% 落进死区。点书页外空白仍按 #pages 判定。
  let r = $("pages").getBoundingClientRect();
  if (isPaged()) {
    const hr = $("bookHost") ? $("bookHost").getBoundingClientRect() : null;
    if (hr && hr.width > 0 && ev.clientX >= hr.left && ev.clientX <= hr.right) r = hr;
  }
  const x = ev.clientX - r.left;
  const w = r.width;
  // 0.1.81 竖排：正文从右往左，点左侧=前进、点右侧=回退，滚动改横向
  if (!isPaged() && isVertical()) {
    const by = $("pages").clientWidth * 0.86;
    if (x < w * 0.32) $("pages").scrollBy({ left: -by, behavior: "smooth" });
    else if (x > w * 0.68) $("pages").scrollBy({ left: by, behavior: "smooth" });
    return;
  }
  if (x < w * 0.32) {
    if (isPaged()) turnPage(-1);
    else $("pages").scrollBy({ top: -$("pages").clientHeight * 0.86, behavior: "smooth" });
  } else if (x > w * 0.68) {
    if (isPaged()) turnPage(1);
    else $("pages").scrollBy({ top: $("pages").clientHeight * 0.86, behavior: "smooth" });
  }
});

(async () => {
  // 0.2.10：启动阶段标记 + 8 秒看门狗（showBootStall），并把各阶段耗时打到控制台。
  const bootT0 = performance.now();
  let bootStage = "设置读取";
  const markBoot = (name) => {
    bootStage = name;
    console.info("[boot]", name, Math.round(performance.now() - bootT0) + "ms");
  };
  const bootWatch = setTimeout(() => showBootStall(bootStage), 8000);
  markBoot("设置读取");
  // 0.1.73 / P1：先从库动态 hydrate（补本地缺失的键，覆盖「恢复备份后
  // reload / 新窗口 / Web 版无注入脚本」），再把本地全量灌库完成老用户迁移。
  // 阅读窗口也要跑（它是独立 WebView，有自己的 localStorage 实例）。
  await hydrateSettings();
  await pushAllSettings();
  // 0.1.74：书库目录以 SQLite 为权威，启动时 hydrate 覆盖 localStorage
  await hydrateRoots();
  rootsView = currentRoots();
  renderLibraries();
  if (READER_MODE) {
    clearTimeout(bootWatch);
    await bootReaderWindow();
    return;
  }
  bindFilters();
  if (storedPageSize === "-1") pageSize = autoPageSize();
  loadCols();
  // R7 B2-03：空白拖框多选 + 列设置浮层
  $("grid").addEventListener("mousedown", marqStart);
  window.addEventListener("mousemove", marqMove);
  window.addEventListener("mouseup", marqEnd);
  document.addEventListener("click", (ev) => {
    if ($("colPop").hidden) return;
    if (!$("colPop").contains(ev.target) && !ev.target.closest(".cbtn")) closeColPop();
  });
  document.addEventListener("click", (ev) => {
    if ($("abcPop").hidden) return;
    if (!$("abcPop").contains(ev.target) && !ev.target.closest("#abcBtn")) closeAbcPop();
  });
  $("abcBtn") && ($("abcBtn").onclick = (ev) => {
    ev.stopPropagation();
    if ($("abcPop").hidden) openAbcPop($("abcBtn"));
    else closeAbcPop();
  });
  window.addEventListener("keydown", (ev) => {
    if (ev.key === "Escape" && !$("colPop").hidden) closeColPop();
    if (ev.key === "Escape" && !$("abcPop").hidden) closeAbcPop();
  });
  window.addEventListener("resize", () => closeColPop());
  markBoot("格式规格");
  await loadFormatSpecs();
  let wantDetail = false;
  let wantSel = 0;
  let needsRoot = false;
  let info = null;
  try {
    markBoot("应用信息");
    info = await invoke("app_info");
    if (info && info.base) BASE = info.base;
    bootDefaultLibrary = (info && info.default_library) || "";
    needsRoot = !libRoots().length && !(info && info.root);
    // 命令行 --root 优先，其次多目录模式，最后上次输入的目录
    if (info && info.root) {
      $("root").value = info.root;
    } else if (allRootsMode()) {
      $("root").value = "";
      $("root").placeholder = `全部书库（${libRoots().length} 个目录）`;
    } else {
      $("root").value = localStorage.getItem("bookshelf.root") || defaultRoot()?.path || DEFAULT_ROOT;
    }
    // --search 预填搜索词
    if (info && info.search) {
      $("q").value = info.search;
    }
    // --sort 指定排序
    if (info && info.sort) {
      filterState.sort = info.sort;
      $("fSort").value = info.sort;
    }
    wantDetail = !!(info && info.detail);
    if (info && info.selmode) wantSel = Math.max(1, info.select || 1);
  } catch (e) {
    console.warn("app_info 失败", e);
    $("root").value = allRootsMode() ? "" : localStorage.getItem("bookshelf.root") || defaultRoot()?.path || DEFAULT_ROOT;
    needsRoot = !libRoots().length && !$("root").value.trim();
  }
  // 0.2.10：只有 Rust 启动时固化下来的「需要迁移检查」标记为真才跑；
  // F5 刷新后 needs_migration_check 为 false，不再重复触发迁移检测/重新解析路径。
  if (info && info.needs_migration_check) {
    checkDataDirMigration();
  }
  if (needsRoot) {
    renderRootNeeded();
    openRootOnboarding();
  } else {
    markBoot("书库加载");
    // 0.2.10：首屏取数失败不再让整个启动流程中断（那会停在空白页），提示后继续进首页
    try {
      await loadLibrary();
    } catch (e) {
      console.error("首屏书库加载失败", e);
      toast(`书库加载失败：${e && e.message ? e.message : e}`);
    }
  }
  markBoot("首页");
  openHome();
  clearTimeout(bootWatch);
  console.info("[boot] 首屏完成", Math.round(performance.now() - bootT0) + "ms");
  // 0.1.83：安装目录里若还残留旧 Library，只提示建议迁移，不自动搬移、不自动删除
  if (info && info.legacy_library) {
    toast(`检测到安装目录下的旧书库：${info.legacy_library}。不会自动搬移，可在「设置 → 书库与扫描」中把它添加为书库目录。`);
  }
  // 0.1.86：绿色版首次启动弹文件关联向导（安装版直接记跳过）
  maybeAssocWizard();
  // 0.1.72 补全：阅读窗口在另一个 WebView 里写进度，这里订阅后局部改进度条
  try {
    await listen("reader-progress", (e) => applyReaderProgress(e.payload));
  } catch (e) {
    console.warn("阅读进度订阅失败", e);
  }
  // 0.2.6：封面后台队列每补完一批就通知换图，前端不再 200 轮紧凑轮询
  try {
    await listen("covers-batch", onCoversBatch);
  } catch (e) {
    console.warn("封面队列订阅失败", e);
  }
  // 1.5.2：拖文件/文件夹进窗口 → 展开后进暂存区预览，不直接入库。
  // Tauri v2 的原生拖放走 tauri://drag-drop（capabilities 已放行 core:event:allow-listen）。
  try {
    await listen("tauri://drag-drop", (e) => {
      const p = e && e.payload;
      const paths = (p && Array.isArray(p.paths) && p.paths) ||
        (p && p.payload && Array.isArray(p.payload.paths) && p.payload.paths) || [];
      if (!paths.length) return;
      openImportStage(paths, async (okCount, skipped = 0, failed = 0) => {
        if (okCount) {
          toast(`导入完成：成功 ${okCount}，跳过 ${skipped}${failed ? `，失败 ${failed}` : ""}`);
          await reloadCurrent();
        }
      });
    });
  } catch (e) {
    console.warn("拖放入口订阅失败", e);
  }
  // R7 B4-02：启动参数 --open=<.opf> 带进来的书，入库后直接打开并提示
  try {
    const po = await invoke("pending_open");
    if (po && po.key) {
      await loadLibrary();
      // 库里不一定有这张卡（书库目录可能为空），直接用导入结果开
      await openBook({ key: po.key, title: po.title, author: po.author });
      if (po.message) $("statusText").textContent = po.message;
    }
  } catch (e) {
    console.warn("pending_open 失败", e);
  }
  // 冷启动文件打开失败（不支持格式等）→ 明确提示，不静默停在主页
  try {
    const perr = await invoke("pending_open_error");
    if (perr) toast(`无法打开：${perr}`);
  } catch (e) {
    console.warn("pending_open_error 失败", e);
  }
  // R7 B4-03：程序已经在跑时又双击了文件，第二个实例把路径转过来，这里直接翻开
  try {
    await listen("open-file", async (e) => {
      const po = e.payload;
      if (!po || !po.key) return;
      await loadLibrary();
      await openBook({ key: po.key, title: po.title, author: po.author || "" });
      if (po.message) $("statusText").textContent = po.message;
    });
  } catch (e) {
    console.warn("open-file 监听失败", e);
  }
  // 已运行实例又双击了不支持的文件 → 提示，不静默
  try {
    await listen("open-file-error", (e) => {
      if (e && e.payload) toast(`无法打开：${e.payload}`);
    });
  } catch (e) {
    console.warn("open-file-error 监听失败", e);
  }
  try {
    undoAvail = await invoke("batch_undo_available");
  } catch (e) {}  updateBar();
  if (wantSel) {
    setSelMode(true);
    for (let i = 0; i < Math.min(wantSel, currentList.length); i++) selection.add(currentList[i].key);
    refreshSelClasses();
    applySelMode();
  }
  // 0.2.1：详情栏由 render() 的 autoSelectFirst 统一选中第一本
})();

// ======================================================================
// R7 B2-01：工具菜单收纳 / 会话日志 / 状态条 / 设置弹层
// ======================================================================

// ---------- 顶栏工具菜单 ----------
function setToolsOpen(on) {
  const menu = $("toolsMenu");
  const btn = $("toolsBtn");
  if (!menu || !btn) return;
  menu.hidden = !on;
  btn.setAttribute("aria-expanded", on ? "true" : "false");
}
$("toolsBtn").onclick = (ev) => {
  ev.stopPropagation();
  const open = $("toolsMenu").hidden;
  // 顶栏四个下拉单例展开：打开「工具与扩展」时收起另外三个
  setMenuOpen("addMenu", "addBtn", false);
  setMenuOpen("libMenu", "libBtn", false);
  setMenuOpen("settingsMenu", "settingsBtn", false);
  setToolsOpen(open);
};
$("toolsMenu").addEventListener("click", (ev) => {
  // 菜单里的动作点完就收起；点空行不处理
  if (ev.target.closest("button")) setToolsOpen(false);
});
document.addEventListener("click", (ev) => {
  if (!$("toolsMenu").hidden && !$("tools").contains(ev.target)) setToolsOpen(false);
});
window.addEventListener("keydown", (ev) => {
  if (ev.key === "Escape" && !$("toolsMenu").hidden) setToolsOpen(false);
});

// ---------- 会话日志 ----------
function hhmmss(ts) {
  const d = new Date(ts);
  const p = (n) => String(n).padStart(2, "0");
  return `${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`;
}
function renderLog() {
  const box = $("logBody");
  if (!box) return;
  if (!LOG.length) {
    box.innerHTML = '<div class="lempty">本次会话还没有记录</div>';
    return;
  }
  box.innerHTML = "";
  for (const it of LOG) {
    const row = document.createElement("div");
    row.className = "ll" + (it.level === "err" ? " err" : "");
    const t = document.createElement("time");
    t.textContent = hhmmss(it.t);
    const s = document.createElement("span");
    s.textContent = it.text;
    row.append(t, s);
    box.appendChild(row);
  }
}
function setLogOpen(on) {
  $("logPop").hidden = !on;
  $("logBtn").classList.toggle("on", on);
}
$("logBtn").onclick = (ev) => {
  ev.stopPropagation();
  setLogOpen($("logPop").hidden);
};
$("logClose").onclick = () => setLogOpen(false);
$("logClear").onclick = () => {
  LOG.length = 0;
  renderLog();
};
document.addEventListener("click", (ev) => {
  if (!$("logPop").hidden && !$("logPop").contains(ev.target) && ev.target !== $("logBtn")) setLogOpen(false);
});

// ---------- 重复书（B2-06） ----------
let dupGroups = [];
let dupConfirm = false;
let dupScanning = false;
let dupCancelled = false;

// 3.4：后台查重进度条——收到 Rust 的 dup-scan-progress 事件就更新，不阻塞 UI
function onDupProgress(e) {
  const p = e && e.payload || {};
  const bar = $("dupProgress"), fill = $("dupProgressBar");
  if (!bar || !fill) return;
  if (p.stage === "cancelled") { dupCancelled = true; return; }
  bar.hidden = false;
  fill.style.width = `${Math.max(3, Math.min(100, Number(p.pct) || 0))}%`;
  if (p.stage === "done") setTimeout(() => { bar.hidden = true; }, 400);
}

async function scanDup() {
  if (dupScanning) return;
  dupScanning = true;
  const cancelBtn = $("dupCancel"), prog = $("dupProgress");
  $("dupSub").textContent = "后台扫描中…（可继续操作界面）";
  $("dupBody").innerHTML = '<div class="dempty">正在后台按文件指纹和书名比对…</div>';
  dupConfirm = false;
  dupCancelled = false;
  if (cancelBtn) cancelBtn.hidden = false;
  if (prog) { prog.hidden = false; const f = $("dupProgressBar"); if (f) f.style.width = "5%"; }
  try {
    dupGroups = await invoke("dup_scan");
  } catch (e) {
    dupGroups = [];
    const err = document.createElement("div");
    err.className = "dempty";
    err.textContent = `扫描失败：${e}`;
    $("dupBody").replaceChildren(err);
    $("dupSub").textContent = "扫描失败";
    return;
  } finally {
    dupScanning = false;
    if (cancelBtn) cancelBtn.hidden = true;
    if (prog) prog.hidden = true;
  }
  // 3.4：取消后不要显示成「没有重复书」，给明确的中止提示
  if (dupCancelled) {
    const msg = document.createElement("div");
    msg.className = "dempty";
    msg.textContent = "已取消本次查重，书库未作任何改动。可点「重新扫描」再来。";
    $("dupBody").replaceChildren(msg);
    $("dupSub").textContent = "已取消";
    return;
  }
  renderDup();
}

function dupKeepId(g, gi) {
  const r = document.querySelector(`input[name="dup${gi}"]:checked`);
  return r ? Number(r.value) : (g.books.find((b) => b.suggested) || g.books[0]).id;
}

function renderDup() {
  const body = $("dupBody");
  body.innerHTML = "";
  const total = dupGroups.reduce((n, g) => n + g.books.length, 0);
  const extra = total - dupGroups.length;
  // B-08：只有「字节级确认相同」的组能一键清；其余（缺指纹、同名同作者）必须人工点。
  const exactGroups = dupGroups.filter((g) => g.exact);
  const exactExtra = exactGroups.reduce((n, g) => n + g.books.length - 1, 0);
  const manual = dupGroups.length - exactGroups.length;
  $("dupSub").textContent = dupGroups.length
    ? `${dupGroups.length} 组 · ${total} 本｜可一键清 ${exactExtra} 本` +
      (manual ? `，另 ${manual} 组仅提示 / 合并` : "")
    : "没有发现重复书";
  $("dupAuto").disabled = !exactGroups.length;
  $("dupAuto").textContent = "全部按建议处理";
  $("dupAuto").title = exactGroups.length
    ? `只处理 ${exactGroups.length} 组字节级一模一样的书`
    : "没有字节级确认相同的书，只能逐组人工确认";

  if (!dupGroups.length) {
    body.innerHTML =
      '<div class="dempty">没有发现重复书 🎉<br><small>判定分五档：精确、高置信、疑似、版本、不可判定；只有内容哈希完全一致的「精确」组允许一键清理。</small></div>';
    return;
  }

  dupGroups.forEach((g, gi) => {
    const box = document.createElement("div");
    box.className = "dgroup";

    const head = document.createElement("div");
    head.className = "dgh";
    const title = document.createElement("b");
    title.textContent = g.label;
    const tag = document.createElement("span");
    tag.className = "dgtag" + (g.kind === "exact" && g.exact ? " file" : "");
    const KIND_LABEL = {
      exact: "精确 · 完整内容哈希一致",
      high: "高置信 · 同书证据充分",
      similar: "疑似 · 仅提示",
      version: "版本 · 不同版本",
      unknown: "不可判定 · 证据不足",
    };
    tag.textContent = KIND_LABEL[g.kind] || "不可判定";
    const cnt = document.createElement("span");
    cnt.className = "dgcount";
    cnt.textContent = `${g.books.length} 本`;
    head.append(title, tag);
    if (!g.exact) {
      const guess = document.createElement("span");
      guess.className = "dgtag guess";
      const multiFormat = new Set(g.books.map((b) => String(b.format || "").toLowerCase())).size > 1;
      const GUESS = {
        high: multiFormat ? "同书多格式 · 保留全部" : "同名同作者且有元数据佐证 · 不自动清理",
        similar: "quick hash 缺失完整哈希或标题相似 · 禁止一键清理",
        version: "ISBN / 出版方 / 日期 / 卷次有差异 · 保留所需版本",
        unknown: "文件不可读或只有同名同作者 · 禁止一键清理",
      };
      guess.textContent = GUESS[g.kind] || "证据不足 · 禁止一键清理";
      guess.title =
        g.kind === "similar"
          ? "quick hash 只比较文件大小与前 64KB；标题相似也不代表内容相同"
          : g.kind === "high"
            ? "高置信只用于提示合并或保留多格式，不表示文件字节相同"
            : g.kind === "version"
              ? "书名和作者相同，但版本字段存在差异"
              : "文件不可读或证据不足，无法可靠比较";
      head.append(guess);
    }
    head.append(cnt);

    const rows = document.createElement("div");
    const keepMark = () => {
      for (const r of rows.children) {
        const on = r.querySelector("input").checked;
        r.classList.toggle("dim", !on);
      }
      const keepId = dupKeepId(g, gi);
      const btn = box.querySelector(".dgf button");
      if (!btn) return;
      const n = g.books.filter((b) => b.id !== keepId).length;
      btn.textContent = `保留这本，其余 ${n} 本移入回收站`;
    };

    g.books.forEach((b) => {
      const row = document.createElement("label");
      row.className = "drow" + (b.suggested ? "" : " dim");
      const radio = document.createElement("input");
      radio.type = "radio";
      radio.name = `dup${gi}`;
      radio.value = String(b.id);
      radio.checked = !!b.suggested;
      radio.onchange = keepMark;

      const thumb = document.createElement("div");
      thumb.className = "dthumb";
      if (b.key) {
        const im = document.createElement("img");
        im.loading = "lazy";
        im.dataset.thumb = `${BASE}/thumb/${b.key}?v=${coverV}`;
        im.dataset.fit = `${BASE}/fit/${b.key}?v=${coverV}`;
        im.src = getCvOpt().fit === "contain" ? im.dataset.fit : im.dataset.thumb;
        im.onerror = () => im.remove();
        thumb.appendChild(im);
      }

      const info = document.createElement("div");
      info.className = "dinfo";
      const t = document.createElement("b");
      t.textContent = b.title || "（无书名）";
      const meta = document.createElement("small");
      const kb = b.size ? `${Math.round(b.size / 1024)} KB` : "大小未知";
      meta.textContent = [authorLabel(b) || "作者未知", (b.format || "").toUpperCase(), kb].filter(Boolean).join(" · ");
      const p = document.createElement("small");
      p.className = "dp";
      p.textContent = b.path;
      info.append(t, meta, p);

      const keep = document.createElement("span");
      keep.className = "dkeep";
      keep.textContent = "保留";

      row.append(radio, thumb, info, keep);
      rows.appendChild(row);
    });

    const foot = document.createElement("div");
    foot.className = "dgf";
    if (g.kind === "exact" && g.exact) {
      const btn = document.createElement("button");
      btn.textContent = `保留这本，其余 ${g.books.length - 1} 本移入回收站`;
      btn.onclick = () => {
        const keepId = dupKeepId(g, gi);
        const ids = g.books.filter((b) => b.id !== keepId).map((b) => b.id);
        trashDup(ids, `${g.label} 留一本，清掉 ${ids.length} 本`);
      };
      foot.appendChild(btn);
    } else {
      // S0-2：证据不足 / 多格式 / 不同版本 / 疑似相似，都不提供批量删除入口
      const note = document.createElement("span");
      note.className = "dgnote";
      note.textContent =
        g.kind === "high"
          ? "高置信：仅提示；多格式保留全部，不提供批量删除"
          : g.kind === "version"
            ? "版本：请保留需要的版本，不提供批量删除"
            : g.kind === "similar"
              ? "疑似：完整哈希缺失或标题相似，禁止一键清理"
              : "不可判定：文件不可读或证据不足，禁止一键清理";
      foot.appendChild(note);
    }

    box.append(head, rows, foot);
    body.appendChild(box);
  });
}

async function trashDup(ids, note) {
  if (!ids.length) return;
  try {
    const out = await invoke("dup_trash", { ids });
    logLine(out.message + (note ? `（${note}）` : ""));
    toast(out.message);
  } catch (e) {
    toast("移入回收站失败：" + e);
    return;
  }
  await loadLibrary();
  await scanDup();
}

$("dupBtn").onclick = async () => {
  $("dupModal").classList.add("on");
  await scanDup();
};
$("dupClose").onclick = () => $("dupModal").classList.remove("on");
$("dupDone").onclick = () => $("dupModal").classList.remove("on");
$("dupRescan").onclick = () => scanDup();
$("dupCancel").onclick = async () => {
  try { await invoke("dup_scan_cancel"); } catch (e) { console.warn("取消查重失败", e); }
  $("dupSub").textContent = "正在中止…";
};
// 3.4：导出重复清单为 CSV（不联网、纯本地 Blob 下载）
$("dupExport").onclick = () => {
  if (!dupGroups.length) { toast("当前没有可导出的重复清单"); return; }
  const esc = (v) => `"${String(v ?? "").replace(/"/g, '""')}"`;
  const head = ["分组", "判定", "书名", "作者", "格式", "大小(KB)", "路径", "建议保留"];
  const kindLabel = { exact: "精确", high: "高置信", similar: "疑似", version: "版本", unknown: "不可判定" };
  const lines = [head.map(esc).join(",")];
  for (const g of dupGroups) {
    const keepId = g.books.find((b) => b.suggested)?.id ?? g.books[0]?.id;
    for (const b of g.books) {
      lines.push([g.label, kindLabel[g.kind] || g.kind, b.title, b.author, b.format,
        b.size ? Math.round(b.size / 1024) : "", b.path, b.id === keepId ? "是" : "否"].map(esc).join(","));
    }
  }
  const blob = new Blob(["\ufeff" + lines.join("\r\n")], { type: "text/csv;charset=utf-8" });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = `书格-重复清单-${new Date().toISOString().slice(0, 10)}.csv`;
  a.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
  toast(`已导出 ${dupGroups.length} 组清单`);
};
// 3.4：订阅后台查重进度（只绑一次）
try { listen("dup-scan-progress", onDupProgress); } catch (e) { console.warn("查重进度订阅失败", e); }
$("dupModal").addEventListener("click", (ev) => {
  if (ev.target === $("dupModal")) $("dupModal").classList.remove("on");
});
$("dupAuto").onclick = async () => {
  // 两步确认：第一下换成"确认清掉 N 本"，第二下才真动手
  const ids = [];
  // B-08：一键只动「字节级确认相同」的组；其它组必须逐组点，避免误删
  dupGroups.forEach((g, gi) => {
    if (!g.exact) return;
    const keepId = dupKeepId(g, gi);
    for (const b of g.books) if (b.id !== keepId) ids.push(b.id);
  });
  if (!ids.length) return;
  if (!dupConfirm) {
    dupConfirm = true;
    $("dupAuto").textContent = `确认清掉 ${ids.length} 本？再点一次`;
    return;
  }
  dupConfirm = false;
  $("dupAuto").textContent = "全部按建议处理";
  await trashDup(ids, "全部按建议");
};

// ---------- 批量元数据识别（B2-07） ----------
let bmRunning = false;
let bmCancelFlag = false;

function bmPickedSources() {
  return [...document.querySelectorAll("#bmSources button.on")].map((b) => b.dataset.src);
}
function bmThreshold() {
  const b = document.querySelector("#bmScore button.on");
  return b ? Number(b.dataset.score) : 60;
}
function bmLogRow(name, text, kind) {
  const box = $("bmLog");
  const row = document.createElement("div");
  const a = document.createElement("span");
  a.textContent = name;
  const b = document.createElement("span");
  b.className = kind;
  b.textContent = text;
  row.append(a, b);
  box.prepend(row);
  while (box.children.length > 40) box.lastChild.remove();
}
function bmProgress(done, total, ok, miss, fail) {
  $("bmBar").style.width = `${total ? Math.round((done / total) * 100) : 0}%`;
  $("bmStat").innerHTML =
    `<span><b>${done}</b> / ${total} · 成功 ${ok} · 未匹配 ${miss} · 失败 ${fail}</span>` +
    `<span>${Math.round((performance.now() - bmT0) / 1000)} 秒</span>`;
}
let bmT0 = 0;

function openBm() {
  if (!selection.size) {
    toast("先选中要识别的书");
    return;
  }
  if (!bmPickedSources().length) return;
  $("bmSub").textContent = `已选 ${selection.size} 本`;
  $("bmLog").innerHTML = "";
  $("bmBar").style.width = "0%";
  $("bmNow").textContent = "";
  $("bmStat").innerHTML = `<span>待开始</span><span>0 / ${selection.size}</span>`;
  $("bmStart").textContent = "开始识别";
  $("bmModal").classList.add("on");
}

async function runBm() {
  const keys = [...selection];
  const sources = bmPickedSources();
  const th = bmThreshold();
  if (!sources.length) {
    toast("至少选一个数据源");
    return;
  }
  bmRunning = true;
  bmCancelFlag = false;
  bmT0 = performance.now();
  $("bmStart").textContent = "取消识别";
  bmProgress(0, keys.length, 0, 0, 0);
  let ok = 0;
  let miss = 0;
  let fail = 0;
  let done = 0;
  const CONC = 3; // 同时抓 3 本，抓取并发、写回串行（避免 SQLite 抢锁）
  let next = 0;
  let writeChain = Promise.resolve();
  const applyRemote = (key, cand) => {
    const job = writeChain.then(() => invoke("apply_fetched_metadata", { key, candidate: cand }));
    writeChain = job.catch(() => {});
    return job;
  };
  const worker = async () => {
    for (;;) {
      if (bmCancelFlag) return;
      const i = next;
      next += 1;
      if (i >= keys.length) return;
      const key = keys[i];
      const card = baseBooks.find((b) => b.key === key);
      const name = card ? card.title : key;
      $("bmNow").textContent = `正在识别 ${name}`;
      let rep;
      try {
        rep = await invoke("fetch_metadata", { key, sources });
      } catch (e) {
        rep = { error: String(e) };
      }
      if (bmCancelFlag && !rep) return;
      if (rep.error) {
        fail += 1;
        bmLogRow(name, "失败：" + rep.error, "fail");
      } else {
        const list = rep.candidates || [];
        const best = list.find((c) => c.score >= th && (c.title || c.isbn));
        if (best) {
          try {
            await applyRemote(key, best);
            ok += 1;
            // B-06：写回带快照，可撤销；顺便把「凭什么这个分」写在日志里
            const why = (best.why || []).slice(0, 2).join("·");
            bmLogRow(
              name,
              `${best.source_label} · 匹配 ${Math.round(best.score)}${why ? `（${why}）` : ""}`,
              "ok",
            );
          } catch (e) {
            fail += 1;
            bmLogRow(name, "写回失败：" + e, "fail");
          }
        } else {
          miss += 1;
          bmLogRow(name, list.length ? `最高 ${Math.round(list[0].score)} 分，低于阈值` : "没搜到候选", "miss");
        }
      }
      done += 1;
      bmProgress(done, keys.length, ok, miss, fail);
    }
  };
  await Promise.all(Array.from({ length: Math.min(CONC, keys.length) }, () => worker()));
  $("bmNow").textContent = "";
  bmRunning = false;
  const cancelled = bmCancelFlag;
  $("bmStart").textContent = "再识别一轮";
  const secs = Math.round((performance.now() - bmT0) / 1000);
  const msg = cancelled
    ? `已取消：处理 ${done} 本，成功 ${ok} 本`
    : `识别完成：成功 ${ok} 本，未匹配 ${miss} 本，失败 ${fail} 本，用时 ${secs} 秒`;
  $("bmSub").textContent = msg;
  logLine(msg);
  toast(msg);
  if (ok) {
    // B-06：这批写回已经存了元数据快照，「撤销」按钮这时候要亮起来
    try {
      undoAvail = await invoke("batch_undo_available");
    } catch (e) {
      console.warn("撤销状态查询失败", e);
    }
    updateBar();
    await loadLibrary();
  }
}

$("bMeta").onclick = () => openBm();
$("bmClose").onclick = () => {
  if (!bmRunning) $("bmModal").classList.remove("on");
};
$("bmDone").onclick = () => {
  if (!bmRunning) $("bmModal").classList.remove("on");
};
$("bmStart").onclick = () => {
  if (bmRunning) {
    bmCancelFlag = true;
    $("bmStart").textContent = "正在取消…";
    return;
  }
  if (!selection.size) {
    toast("选中项没了，重新选一下");
    return;
  }
  runBm();
};
$("bmSources").addEventListener("click", (ev) => {
  const b = ev.target.closest("button");
  if (!b || bmRunning) return;
  b.classList.toggle("on");
});
$("bmScore").addEventListener("click", (ev) => {
  const b = ev.target.closest("button");
  if (!b || bmRunning) return;
  for (const x of $("bmScore").children) x.classList.toggle("on", x === b);
});
$("bmModal").addEventListener("click", (ev) => {
  if (ev.target === $("bmModal") && !bmRunning) $("bmModal").classList.remove("on");
});

// ---------- 设置中心（九组：书库 / 导入 / 命名 / 元数据 / 阅读 / 朗读 / 同步 / 性能 / 关于） ----------
const UI_THEME_LABEL = { paper: "纸白", sand: "米黄", gray: "灰调", eye: "护眼", night: "夜读", black: "纯黑" };
const UI_ACCENT_COLOR = { bronze: "#a8794a", blue: "#4f8cf7", green: "#3fa06a", purple: "#8a72d8", amber: "#d99a2b", rose: "#d4607f" };
const UI_ACCENT_LABEL = { bronze: "棕", blue: "蓝", green: "绿", purple: "紫", amber: "琥珀", rose: "玫红" };

function renderUiNamingPreview() {
  const box = $("uiNamingPreview");
  if (!box) return;
  const volSample = {
    arabic: ".1", zero: ".01", cn: "（一）", bracket: "[1]", none: "",
  };
  const values = {
    作者: "Michael Crichton", 书名: "侏罗纪公园", 副标题: "", 系列: "侏罗纪公园",
    卷号: volSample[getNmVolumeStyle()] ?? ".1", 年份: "1990", 国家: "美", 出版社: "Example Press", ISBN: "9780000000002",
    作者全: "Michael Crichton", 扩展名: "epub",
  };
  let text = $("uiNamingTemplate").value.trim() || NM_DEFAULT;
  for (const [key, value] of Object.entries(values)) text = text.replaceAll(`{${key}}`, value);
  text = text.replace(/\{[^{}]+\}/g, "").replace(/\[\s*\]|\(\s*\)|（\s*）|【\s*】/g, "");
  text = text.replace(/\s{2,}/g, " ").replace(/\s+-\s+\./g, ".").trim();
  box.textContent = "实时预览：" + (text || "（模板为空）");
}
function initUiNamingVars() {
  const box = $("uiNamingVars");
  if (!box || box.children.length) return;
  for (const name of NM_VARS) {
    const b = document.createElement("button");
    b.type = "button";
    b.textContent = `{${name}}`;
    b.onclick = () => {
      const input = $("uiNamingTemplate");
      const at = input.selectionStart ?? input.value.length;
      input.value = input.value.slice(0, at) + `{${name}}` + input.value.slice(input.selectionEnd ?? at);
      input.focus();
      input.selectionStart = input.selectionEnd = at + name.length + 2;
      renderUiNamingPreview();
    };
    box.appendChild(b);
  }
}
function fillUiModal() {
  const cur = getUITheme();
  const themes = $("uiThemes");
  themes.innerHTML = "";
  for (const t of UI_THEMES) {
    const b = document.createElement("button");
    b.dataset.theme = t;
    b.textContent = UI_THEME_LABEL[t] || t;
    b.className = t === cur.theme ? "on" : "";
    b.onclick = () => {
      for (const x of themes.children) x.classList.remove("on");
      b.classList.add("on");
      // 0.1.76：点主题即时生效并落库（setUITheme 内部 setItem 会被同步层拦截）
      const cur = getUITheme();
      setUITheme(t, cur.accent);
    };
    themes.appendChild(b);
  }
  const accents = $("uiAccents");
  accents.innerHTML = "";
  for (const a of UI_ACCENTS) {
    const b = document.createElement("button");
    b.dataset.accent = a;
    b.className = a === cur.accent ? "on" : "";
    const dot = document.createElement("i");
    dot.style.background = UI_ACCENT_COLOR[a] || "#999";
    const nm = document.createElement("span");
    nm.textContent = UI_ACCENT_LABEL[a] || a;
    b.append(dot, nm);
    b.onclick = () => {
      for (const x of accents.children) x.classList.remove("on");
      b.classList.add("on");
      const cur = getUITheme();
      setUITheme(cur.theme, a);
    };
    accents.appendChild(b);
  }
  const views = $("uiViews");
  for (const b of views.children) b.classList.toggle("on", b.dataset.view === viewMode);
  const cs = getCardSize();
  for (const b of $("uiCardSize").children) b.classList.toggle("on", b.dataset.size === cs);
  const nk = localStorage.getItem("bookshelf.naming.preset") || "author-year";
  for (const b of $("uiNameTpl").children) b.classList.toggle("on", b.dataset.tpl === nk);
  $("setImportMode").value = localStorage.getItem("bookshelf.import.mode") || "copy";
  $("setImportUnknown").value = localStorage.getItem("bookshelf.import.unknown") || "pending";
  $("setImportConflict").value = localStorage.getItem("bookshelf.import.conflict") || "rename";
  $("uiNamingTemplate").value = localStorage.getItem("bookshelf.naming.template") || nmTpl;
  $("uiVolumeStyle").value = getNmVolumeStyle();
  initUiNamingVars();
  renderUiNamingPreview();
  const cv = getCvOpt();
  for (const b of $("uiCvFit").children) b.classList.toggle("on", b.dataset.fit === cv.fit);
  for (const b of $("uiCvFx").children) b.classList.toggle("on", cv[b.dataset.fx] === "on");
  for (const b of $("uiWinMode").children) b.classList.toggle("on", b.dataset.winmode === readerWindowMode());
  $("uiRoot").value = $("root").value.trim() || defaultRoot()?.path || DEFAULT_ROOT;
}
// 0.1.80：设置中心九组，左侧切换分组
let uiPane = "lib";
function switchUiPane(p) {
  uiPane = p;
  for (const b of $("uiTree").querySelectorAll("button[data-p]"))
    b.classList.toggle("on", b.dataset.p === p);
  for (const s of $("uiModal").querySelectorAll(".uipane"))
    s.classList.toggle("on", s.dataset.p === p);
  if (p === "assoc") renderAssocList();
  if (p === "perf") loadPerfStats();
  if (p === "translate") fillTranslatePane();
  if (p === "storage") loadDataDir();
}
$("uiTree").addEventListener("click", (ev) => {
  const b = ev.target.closest("button[data-p]");
  if (b) switchUiPane(b.dataset.p);
});
function openUiSettings() {
  fillUiModal();
  switchUiPane(uiPane);
  $("uiModal").classList.add("on");
}
function closeUiSettings() {
  $("uiModal").classList.remove("on");
}
// 0.2.12 功能3：设置中心「翻译与词典」页
function fillTranslatePane() {
  $("trEngine").value = translateCfg.engine;
  $("trTarget").value = translateCfg.targetLang;
  $("trOpenaiBox").hidden = translateCfg.engine !== "openai";
  $("trBaseUrl").value = translateCfg.openai.baseUrl || "";
  $("trApiKey").value = "";
  $("trApiKey").placeholder = translateCfg.openai.apiKey ? "已保存（留空不修改）" : "sk-...";
  $("trModel").value = translateCfg.openai.model || "gpt-4o-mini";
  refreshTrOpenaiWarn();
  renderDictList();
}
// 自定义引擎缺 Base URL / API Key 时给出禁用提示。
function refreshTrOpenaiWarn() {
  const missing = !translateCfg.openai.baseUrl || !translateCfg.openai.apiKey;
  $("trOpenaiWarn").hidden = !(translateCfg.engine === "openai" && missing);
}
const FMT_LABEL = { stardict: "StarDict", tsv: "TSV", jsonl: "JSONL" };
const KIND_BADGE = { pronunciation: "读音", definition: "释义", translation: "双语" };
async function renderDictList() {
  const box = $("trDictList");
  let list = [];
  try { list = await invoke("dict_list"); }
  catch (e) { box.innerHTML = '<div class="uihint">词典列表读取失败：' + escHtml(String(e)) + "</div>"; return; }
  box.innerHTML = "";
  if (!list.length) {
    box.innerHTML = '<div class="uihint">尚未启用词典。可点下方「恢复内置词典」启用随包词典，或导入自己的 TSV / StarDict。</div>';
  }
  for (const d of list) {
    const row = document.createElement("div");
    row.className = "dictrow";
    const badge = (d.builtin ? '<span class="dict-builtin">内置</span>' : "") +
      (KIND_BADGE[d.kind] ? '<span class="dict-kind">' + KIND_BADGE[d.kind] + "</span>" : "");
    const delBtn = d.builtin
      ? '<span class="dict-lock" title="内置词典不可删除，可停用或恢复">🔒</span>'
      : '<button class="dict-del" title="删除词典（含文件）">删除</button>';
    row.innerHTML =
      '<label class="dict-en" title="启用 / 停用"><input type="checkbox" ' + (d.enabled ? "checked" : "") + "></label>" +
      '<div class="dict-meta"><b>' + escHtml(d.name) + "</b>" + badge + "<span>" +
      (FMT_LABEL[d.format] || d.format) + " · " + d.entryCount + " 词条</span></div>" + delBtn;
    row.querySelector("input").onchange = (ev) => {
      invoke("dict_toggle", { id: d.id, enabled: ev.target.checked }).catch((e) => toast(String(e)));
    };
    const del = row.querySelector(".dict-del");
    if (del) del.onclick = async () => {
      if (!confirm(`删除词典「${d.name}」？词典文件将一并移除。`)) return;
      try { await invoke("dict_delete", { id: d.id }); toast("已删除词典"); renderDictList(); }
      catch (e) { toast(String(e)); }
    };
    box.appendChild(row);
  }
  // 恢复内置词典
  const reset = document.createElement("div");
  reset.className = "dict-actions";
  reset.innerHTML = '<button class="dict-reset">恢复内置词典</button>';
  reset.querySelector(".dict-reset").onclick = async () => {
    try { const n = await invoke("dict_reset_builtin"); toast(n > 0 ? `已恢复 ${n} 本内置词典` : "内置词典已是最新"); renderDictList(); }
    catch (e) { toast("恢复失败：" + e); }
  };
  box.appendChild(reset);
  renderCatalog(box);
}
// 可下载大词典目录
async function renderCatalog(box) {
  let cat = [];
  try { cat = await invoke("dict_catalog"); } catch (e) { return; }
  if (!cat.length) return;
  const sec = document.createElement("div");
  sec.className = "dict-catalog";
  sec.innerHTML = '<div class="dict-cat-h">可下载词典</div>';
  for (const c of cat) {
    const row = document.createElement("div");
    row.className = "dictrow";
    const size = c.sizeBytes > 0 ? (c.sizeBytes / 1048576).toFixed(1) + " MB" : "体积待核实";
    const status = c.verified ? "" : '<span class="dict-unverified">地址待核实</span>';
    row.innerHTML =
      '<div class="dict-meta"><b>' + escHtml(c.name) + "</b>" + status + "<span>" +
      escHtml(c.license || "") + " · " + size + "</span></div>" +
      '<button class="dict-dl"' + (c.verified ? "" : " disabled") + ">" + (c.verified ? "下载" : "不可用") + "</button>";
    const btn = row.querySelector(".dict-dl");
    // 下载中在旁边给一个取消按钮；失败后按钮变「重试」。
    const cancel = document.createElement("button");
    cancel.className = "dict-dl-cancel";
    cancel.textContent = "取消";
    cancel.hidden = true;
    cancel.onclick = () => { invoke("dict_download_cancel").catch(() => {}); cancel.disabled = true; cancel.textContent = "取消中…"; };
    btn.onclick = async () => {
      btn.disabled = true; btn.textContent = "下载中…";
      cancel.hidden = false; cancel.disabled = false; cancel.textContent = "取消";
      const stop = await listen("dict-download-progress", (ev) => {
        const p = ev.payload || {};
        if (p.id !== c.id) return;
        const pct = p.total > 0 ? Math.round((p.received / p.total) * 100) : 0;
        btn.textContent = p.total > 0 ? pct + "%" : "下载中…";
      });
      try {
        const info = await invoke("dict_download", { id: c.id });
        toast(`已下载「${info.name}」（${info.entryCount} 词条）`);
        btn.textContent = "已安装";
        renderDictList();
      } catch (e) {
        toast("下载失败：" + e);
        btn.disabled = false; btn.textContent = "重试";
      } finally { stop(); cancel.hidden = true; }
    };
    row.appendChild(cancel);
    sec.appendChild(row);
  }
  box.appendChild(sec);
}
$("trEngine").onchange = () => {
  translateCfg.engine = $("trEngine").value;
  $("trOpenaiBox").hidden = translateCfg.engine !== "openai";
  saveTranslateCfg();
  refreshTrOpenaiWarn();
};
$("trTarget").onchange = () => { translateCfg.targetLang = $("trTarget").value; saveTranslateCfg(); };
$("trBaseUrl").onchange = () => { translateCfg.openai.baseUrl = $("trBaseUrl").value.trim(); saveTranslateCfg(); refreshTrOpenaiWarn(); };
$("trApiKey").onchange = () => {
  const v = $("trApiKey").value.trim();
  if (v) { translateCfg.openai.apiKey = v; saveTranslateCfg(); $("trApiKey").value = ""; $("trApiKey").placeholder = "已保存（留空不修改）"; refreshTrOpenaiWarn(); }
};
$("trModel").onchange = () => { translateCfg.openai.model = $("trModel").value.trim() || "gpt-4o-mini"; saveTranslateCfg(); };
$("trDictRefresh").onclick = () => renderDictList();
$("trDictImport").onclick = async () => {
  let path = null;
  try { path = await invoke("dict_pick_file"); } catch (e) { toast(String(e)); return; }
  if (!path) return;
  try {
    const info = await invoke("dict_import", { path });
    toast(`已导入「${info.name}」（${info.entryCount} 词条）`);
    renderDictList();
  } catch (e) { toast("导入失败：" + e); }
};
// 0.2.0：设置改为下拉，settingsBtn 的开合由 bindTopMenu 接管；具体动作挂在菜单项上
$("miPref").onclick = () => { openUiSettings(); switchUiPane("lib"); };
$("miSyncBackup").onclick = () => { openUiSettings(); switchUiPane("sync"); };
$("miFileAssoc").onclick = () => { openUiSettings(); switchUiPane("assoc"); };
$("miHelpAbout").onclick = () => openHelp();
$("uiClose").onclick = () => closeUiSettings();
$("uiCancel").onclick = () => closeUiSettings();
$("uiViews").addEventListener("click", (ev) => {
  const b = ev.target.closest("button");
  if (!b) return;
  for (const x of $("uiViews").children) x.classList.remove("on");
  b.classList.add("on");
  // 0.1.76：启动视图即时生效，并与主页共用同一状态
  if (b.dataset.view !== viewMode) setViewMode(b.dataset.view);
});
// 0.2.12 窗口模式：独立窗口 / 原窗口内打开，点选即时生效（下次开始阅读时读取）
$("uiWinMode").addEventListener("click", (ev) => {
  const b = ev.target.closest("button");
  if (!b) return;
  for (const x of $("uiWinMode").children) x.classList.toggle("on", x === b);
  localStorage.setItem("bookshelf.reader.windowMode", b.dataset.winmode);
});
// 0.1.76：封面大小三档，点选即时生效并落库
$("uiCardSize").addEventListener("click", (ev) => {
  const b = ev.target.closest("button");
  if (!b) return;
  for (const x of $("uiCardSize").children) x.classList.toggle("on", x === b);
  applyCardSize(b.dataset.size);
});
// 0.1.76：命名模板预设，点选即写入 localStorage（命名面板打开时读同一个键）
$("uiNameTpl").addEventListener("click", (ev) => {
  const b = ev.target.closest("button");
  if (!b) return;
  for (const x of $("uiNameTpl").children) x.classList.toggle("on", x === b);
  localStorage.setItem("bookshelf.naming.preset", b.dataset.tpl);
  const tpl = NM_PRESETS[b.dataset.tpl];
  if (tpl) {
    localStorage.setItem("bookshelf.naming.template", tpl);
    // 命名面板的输入框同步（若已渲染）
    if ($("nmTpl")) $("nmTpl").value = tpl;
    if ($("uiNamingTemplate")) $("uiNamingTemplate").value = tpl;
    renderUiNamingPreview();
  }
  toast("命名模板已设为「" + b.textContent + "」");
});
$("uiNamingTemplate").addEventListener("input", renderUiNamingPreview);
// 0.1.85：卷号模板切换；方括号只用于状态标记，选它时提示一次
$("uiVolumeStyle").addEventListener("change", () => {
  const v = $("uiVolumeStyle").value;
  localStorage.setItem("bookshelf.naming.volume_style", v);
  renderUiNamingPreview();
  if (v === "bracket" && localStorage.getItem("bookshelf.naming.volume_bracket_hint") !== "1") {
    localStorage.setItem("bookshelf.naming.volume_bracket_hint", "1");
    toast("方括号建议只用于［未校对］［缺页］这类状态标记，和卷号混用容易混淆");
  }
});
// 0.1.76：书库目录浏览按钮
$("uiRootBrowse").onclick = async () => {
  try {
    const picked = await invoke("pick_folders");
    if (picked && picked.length) $("uiRoot").value = picked[0];
  } catch (e) {
    if (!String(e).includes("没有选择")) toast("打开目录选择器失败：" + e);
  }
};
// 0.2.9 3A：书库根目录「更换并迁移」——选新目录 → 确认 → 后台迁移 + 刷新
$("uiRootMigrate").onclick = async () => {
  const oldRoot = $("uiRoot").value.trim() || defaultRoot()?.path || $("root").value.trim();
  if (!oldRoot) { toast("请先填写当前书库根目录"); return; }
  let newRoot;
  try {
    const picked = await invoke("pick_folders");
    if (picked && picked.length) newRoot = picked[0];
  } catch (e) {
    if (!String(e).includes("没有选择")) toast("打开目录选择器失败：" + e);
    return;
  }
  if (!newRoot) return;
  if (newRoot === oldRoot) { toast("新目录与当前书库目录相同"); return; }
  openConfirm({
    title: "更换书库目录并迁移",
    text: `将把当前书库中的书移动到新目录；移动前自动备份数据库，失败不丢源文件。`,
    paths: [`旧目录：${oldRoot}`, `新目录：${newRoot}`],
    warn: "跨盘迁移会复制后校验再删源；目标同名文件会跳过并记录。",
    okText: "开始迁移",
    danger: true,
    onOk: async () => {
      const btn = $("uiRootMigrate");
      btn.disabled = true;
      btn.textContent = "迁移中…";
      try {
        const r = await invoke("migrate_library_root", { oldRoot, newRoot });
        const lines = [`迁移完成：共 ${r.total} 本，成功 ${r.moved}，跳过 ${r.skipped}，失败 ${r.failed}`];
        if (r.backup) lines.push(`已自动备份：${r.backup}`);
        if (r.errors.length) lines.push(`清单：${r.errors.slice(0, 5).join("；")}`);
        toast(lines.join("\n"));
        $("uiRoot").value = r.new_root;
        $("root").value = r.new_root;
        await hydrateRoots();
        rootsView = currentRoots();
        renderLibraries();
        await loadLibrary();
      } catch (e) {
        toast("迁移失败：" + e);
      } finally {
        btn.disabled = false;
        btn.textContent = "更换并迁移…";
      }
    },
  });
};
// 0.1.80：设置中心里的动作统一「先关设置，再转调既有入口」
const uiThen = (fn) => { closeUiSettings(); fn(); };
$("setScan").onclick = () => uiThen(() => $("rescan").click());
$("setArchive").onclick = () => uiThen(() => openArchiveModal());
$("setNaming").onclick = () => uiThen(() => openNaming());

// ---------- 0.1.86 文件关联 ----------
let assocCache = [];
const ASSOC_TIER = { recommended: "推荐", optional: "可选", reserved: "后续支持" };

// 把 ProgID 转成可读的程序名；转换不出回退到首段，全都没有返回空串。
function friendlyOwner(pid) {
  if (!pid) return "";
  const p = String(pid).toLowerCase();
  if (p.includes("wps")) return "WPS";
  if (p.includes("acroexch") || p.includes("acrobat") || p.startsWith("acro")) return "Adobe Acrobat";
  if (p.includes("word.document") || p.includes("docxfile")) return "Microsoft Word";
  if (p.includes("excel")) return "Microsoft Excel";
  if (p.includes("powerpoint")) return "Microsoft PowerPoint";
  if (p.includes("chrome")) return "Chrome";
  if (p.includes("msedge") || p.includes("edge")) return "Edge";
  if (p.includes("firefox")) return "Firefox";
  if (p.includes("foxit")) return "Foxit";
  if (p.includes("notepad")) return "记事本";
  const seg = String(pid).split(/[./\\]/)[0];
  return seg || "";
}

function assocRow(it) {
  const row = document.createElement("div");
  row.className = "assocrow" + (it.tier === "reserved" ? " reserved" : "");
  const e = document.createElement("span");
  e.className = "ae";
  e.textContent = `.${it.ext}`;
  const n = document.createElement("div");
  n.className = "an";
  const lb = document.createElement("div");
  lb.textContent = it.label;
  const tier = document.createElement("div");
  tier.className = "at";
  tier.textContent = ASSOC_TIER[it.tier] || it.tier;
  n.append(lb, tier);
  const st = document.createElement("span");
  const on = it.status === "已关联";
  const taken = it.status === "被其他程序占用";
  if (it.tier === "reserved") {
    st.className = "as muted";
    st.textContent = "暂不支持";
  } else {
    st.className = "as" + (on ? " on" : taken ? " taken" : "");
    if (on) {
      st.textContent = "已关联";
    } else if (taken) {
      const name = friendlyOwner(it.owner);
      st.textContent = name ? `当前默认：其他程序（${name}）` : "当前默认：其他程序";
    } else {
      st.textContent = "未关联";
    }
    st.title = it.owner || "";
  }
  row.append(e, n, st);
  if (it.tier !== "reserved") {
    const btn = document.createElement("button");
    btn.textContent = on ? "取消" : "关联";
    btn.onclick = async () => {
      btn.disabled = true;
      try {
        await invoke("file_assoc_set", { exts: [it.ext], on: !on });
        toast(`${on ? "已取消" : "已关联"} .${it.ext}`);
      } catch (err) {
        toast("操作失败：" + err);
      } finally {
        renderAssocList();
      }
    };
    row.appendChild(btn);
  }
  return row;
}

async function renderAssocList() {
  const box = $("assocList");
  if (!box) return;
  box.innerHTML = '<div class="uihint">读取中…</div>';
  try {
    assocCache = (await invoke("file_assoc_list")) || [];
    box.innerHTML = "";
    const groups = [
      ["recommended", "推荐格式"],
      ["optional", "可选格式"],
      ["reserved", "后续支持"],
    ];
    for (const [tier, title] of groups) {
      const items = assocCache.filter((x) => x.tier === tier);
      if (!items.length) continue;
      const gh = document.createElement("div");
      gh.className = "assocgroup";
      gh.textContent = title;
      box.appendChild(gh);
      for (const it of items) box.appendChild(assocRow(it));
    }
    $("assocHint").textContent = assocCache.some((x) => x.status === "已关联")
      ? "已关联的格式双击会用书格打开；被其他程序占用的格式需要先在系统设置里改回来。"
      : "当前没有关联任何格式；推荐先关联 EPUB / KEPUB / MOBI / AZW3 / AZW / FB2。";
  } catch (e) {
    box.innerHTML = `<div class="uihint">读取失败：${e}</div>`;
  }
}

async function assocQuick(kind) {
  try {
    if (kind === "recommended") await invoke("file_assoc_recommended", { on: true });
    else if (kind === "off") await invoke("file_assoc_clear_all");
    else if (kind === "refresh") await invoke("file_assoc_refresh_icons");
    toast(kind === "refresh" ? "已清理残留并刷新图标缓存" : "已更新文件关联");
  } catch (e) {
    toast("操作失败：" + e);
  }
  renderAssocList();
}
$("assocRecommended").onclick = () => assocQuick("recommended");
$("assocDisableAll").onclick = () => assocQuick("off");
$("assocRefreshIcons").onclick = () => assocQuick("refresh");

// 绿色版首次启动向导：只弹一次；安装版在安装时已登记候选，直接记跳过。
async function maybeAssocWizard() {
  try {
    if (localStorage.getItem("bookshelf.assoc.wizard") === "1") return;
    const portable = await invoke("file_assoc_portable");
    if (!portable) {
      localStorage.setItem("bookshelf.assoc.wizard", "1");
      return;
    }
    const list = (await invoke("file_assoc_list")) || [];
    const rec = list.filter((x) => x.tier === "default").map((x) => `.${x.ext}`).join("  ");
    if (rec) $("assocWizardList").textContent = rec;
    $("assocWizard").classList.add("on");
  } catch (e) {
    console.warn("关联向导读取失败", e);
  }
}
function closeAssocWizard() {
  $("assocWizard").classList.remove("on");
  localStorage.setItem("bookshelf.assoc.wizard", "1");
}
$("assocWizardSkip").onclick = () => {
  closeAssocWizard();
  toast("已跳过，可在「设置 → 文件关联」里修改");
};
$("assocWizardOk").onclick = async () => {
  $("assocWizardOk").disabled = true;
  try {
    await invoke("file_assoc_recommended", { on: true });
    closeAssocWizard();
    toast("已关联推荐格式");
  } catch (e) {
    toast("关联失败：" + e);
  } finally {
    $("assocWizardOk").disabled = false;
  }
};
$("setBackup").onclick = () => uiThen(() => openBackup());
$("setRestore").onclick = () => uiThen(() => openBackup());
$("setRestoreExt").onclick = () => uiThen(() => restoreFromExternal());
$("setMaint").onclick = () => uiThen(() => openMaint());
// S0-3：撤销上一次 OPF 写回（恢复 .bak 备份并还原书号）
$("setUndoWrite").onclick = () => uiThen(async () => {
  try {
    const out = await invoke("batch_undo");
    toast((out && out.message) || "已撤销");
    undoAvail = false;
    await loadLibrary();
  } catch (e) {
    toast("撤销失败：" + e);
  }
});
$("setAbout") && ($("setAbout").onclick = openAbout);

// B2-05：封面显示即时生效，不必等「保存」
$("uiCvFit").addEventListener("click", (ev) => {
  const b = ev.target.closest("button");
  if (!b) return;
  for (const x of $("uiCvFit").children) x.classList.toggle("on", x === b);
  applyCvOpt({ ...getCvOpt(), fit: b.dataset.fit });
});
$("uiCvFx").addEventListener("click", (ev) => {
  const b = ev.target.closest("button");
  if (!b) return;
  const cur = getCvOpt();
  const k = b.dataset.fx;
  cur[k] = cur[k] === "on" ? "off" : "on";
  b.classList.toggle("on", cur[k] === "on");
  applyCvOpt(cur);
});
$("uiSave").onclick = async () => {
  const theme = ($("uiThemes").querySelector("button.on") || {}).dataset?.theme;
  const accent = ($("uiAccents").querySelector("button.on") || {}).dataset?.accent;
  if (theme || accent) setUITheme(theme, accent);
  const view = ($("uiViews").querySelector("button.on") || {}).dataset?.view;
  if (view && view !== viewMode) {
    viewMode = view;
    localStorage.setItem("bookshelf.view", view);
    const sw = $("viewsw");
    for (const b of sw.children) b.classList.toggle("on", b.dataset.view === view);
    refresh();
  }
  localStorage.setItem("bookshelf.import.mode", $("setImportMode").value);
  localStorage.setItem("bookshelf.import.unknown", $("setImportUnknown").value);
  localStorage.setItem("bookshelf.import.conflict", $("setImportConflict").value);
  nmTpl = $("uiNamingTemplate").value.trim() || NM_DEFAULT;
  localStorage.setItem("bookshelf.naming.template", nmTpl);
  localStorage.setItem("bookshelf.naming.volume_style", $("uiVolumeStyle").value || "arabic");
  $("nmTpl").value = nmTpl;
  const root = $("uiRoot").value.trim();
  const oldDefault = defaultRoot()?.path || $("root").value.trim() || DEFAULT_ROOT;
  const changedRoot = root && root !== oldDefault;
  if (changedRoot) {
    try {
      await setDefaultRoot(root);
      rootsView = currentRoots();
      renderLibraries();
    } catch (e) {
      toast("保存主目录失败：" + e);
      return;
    }
  }
  if (root) $("root").value = defaultRoot()?.path || root;
  closeUiSettings();
  logLine("设置已保存" + (changedRoot ? "，按新主目录重读书库" : ""));
  if (changedRoot) {
    activeFilter = null;
    bookView = null;
    markActive();
    await loadLibrary();
  }
};
$("uiModal").addEventListener("click", (ev) => {
  if (ev.target === $("uiModal")) closeUiSettings();
});

// 启动时把日志区初始化，并把最近一次读库写进日志
renderLog();

// 预先把 pdf.js 的模块拉进来（只是 import + 定 worker 地址，不开文档），
// 这样点开 PDF 时不用现等模块解析；失败了不影响其它格式。
window.setTimeout(() => { pxLoadLib().catch(() => {}); }, 2500);

// ============================================================
// 0.2.0 主界面重构：分类折叠 / 单击当前行高亮
// ============================================================

// ---- 单击「当前」高亮：只加背景，不勾选（与批量 selection 完全分离） ----
function setCurrent(key) {
  currentKey = key;
  for (const el of document.querySelectorAll("#grid .card, #grid tbody tr, #grid .flc")) {
    el.classList.toggle("selected", el.dataset.key === key);
  }
}

// ---- 左侧分类：books.category 真实分类，可新建 / 右键重命名 / 删除 ----
let categoryData = [];   // [{ name, count }]
const CAT_EXTRA_KEY = "bookshelf.categories.extra";

function extraCategories() {
  try {
    const v = JSON.parse(localStorage.getItem(CAT_EXTRA_KEY) || "[]");
    return Array.isArray(v) ? v.filter((s) => typeof s === "string" && s.trim()) : [];
  } catch (e) {
    return [];
  }
}
function saveExtraCategories(list) {
  try {
    localStorage.setItem(CAT_EXTRA_KEY, JSON.stringify([...new Set((list || []).filter(Boolean))]));
  } catch (e) {}
}

/// 分类清单 = 库里真实分类（含书数）+ 用户新建但还没有书的空分类
async function loadCategories() {
  let rows = [];
  try {
    rows = await invoke("category_list", { root: curRoot() });
  } catch (e) {
    rows = [];
  }
  const map = new Map();
  for (const r of rows || []) map.set(r.name, r.count || 0);
  for (const n of extraCategories()) if (!map.has(n)) map.set(n, 0);
  categoryData = [...map.entries()]
    .map(([name, count]) => ({ name, count }))
    .sort((a, b) =>
      (a.name === "未分类") - (b.name === "未分类") ||
      b.count - a.count ||
      a.name.localeCompare(b.name, "zh"));
  buildNavCats();
}

function buildNavCats() {
  const box = $("navCats");
  if (!box) return;
  box.innerHTML = "";
  if (!categoryData.length) {
    const d = document.createElement("div");
    d.className = "recent-empty";
    d.style.padding = "4px 12px";
    d.textContent = "还没有分类";
    box.appendChild(d);
    return;
  }
  for (const c of categoryData) {
    const btn = document.createElement("button");
    btn.className = "row cat";
    btn.dataset.kind = "category";
    btn.dataset.value = c.name;
    const dot = document.createElement("span"); dot.className = "dot";
    const nm = document.createElement("span"); nm.className = "nm"; nm.textContent = c.name;
    const cnt = document.createElement("span"); cnt.className = "c"; cnt.textContent = String(c.count);
    btn.append(dot, nm, cnt);
    if (activeFilter && activeFilter.kind === "category" && activeFilter.value === c.name) btn.classList.add("on");
    btn.title = `按分类「${c.name}」筛选（右键重命名 / 删除）`;
    btn.onclick = () => applyFilter("category", c.name);
    btn.oncontextmenu = (ev) => {
      ev.preventDefault();
      ev.stopPropagation();
      openCatMenu(ev.clientX, ev.clientY, c.name);
    };
    box.appendChild(btn);
  }
}
// 分类折叠：状态记 localStorage
(function initNavCats() {
  const title = $("navCatTitle");
  const group = $("navCatGroup");
  if (!title || !group) return;
  if (localStorage.getItem("bookshelf.navcat") === "1") {
    group.classList.add("collapsed");
    title.classList.add("collapsed");
  }
  title.onclick = () => {
    const collapsed = group.classList.toggle("collapsed");
    title.classList.toggle("collapsed", collapsed);
    localStorage.setItem("bookshelf.navcat", collapsed ? "1" : "");
  };
})();

// ---------- 0.2.1：自定义分类弹窗（纳入 / 新建 / 重命名） ----------
let catModalMode = "pick";
let catModalKeys = [];
let catModalOld = "";
let catModalSel = "未分类";
let catModalOnCreated = null; // 0.2.10：新建分类成功后的回调（元数据编辑里用于回填输入框）

function closeCategoryModal() { $("catModal").classList.remove("on"); }

function catModalNames() {
  const names = categoryData.map((c) => c.name);
  if (!names.includes("未分类")) names.unshift("未分类");
  return names;
}

function renderCatList() {
  const box = $("catList");
  box.replaceChildren();
  for (const name of catModalNames()) {
    const row = document.createElement("button");
    row.type = "button";
    row.className = "cat-opt" + (name === catModalSel ? " on" : "");
    const bx = document.createElement("span");
    bx.className = "bx";
    bx.textContent = name === catModalSel ? "✓" : "";
    const nm = document.createElement("span");
    nm.className = "nm";
    nm.textContent = name;
    const cnt = document.createElement("span");
    cnt.className = "c";
    cnt.textContent = String(categoryData.find((c) => c.name === name)?.count ?? 0);
    row.append(bx, nm, cnt);
    row.onclick = () => { catModalSel = name; renderCatList(); };
    box.appendChild(row);
  }
}

async function openCategoryModal(opts) {
  const o = opts || {};
  catModalMode = o.mode || "pick";
  catModalKeys = o.keys || [];
  catModalOld = o.old || "";
  catModalSel = o.current || "未分类";
  catModalOnCreated = typeof o.onCreated === "function" ? o.onCreated : null;
  const isPick = catModalMode === "pick";
  $("catModal").classList.add("on");
  $("catTitle").textContent = isPick ? "纳入分类" : catModalMode === "rename" ? "重命名分类" : "新建分类";
  $("catHint").textContent = isPick
    ? `把 ${catModalKeys.length} 本书归入分类；也可以直接新建一个。`
    : catModalMode === "rename"
      ? `把「${catModalOld}」改成新名称，分类下的书会一起更新。`
      : "新建一个空分类，之后可在右键菜单把书纳入。";
  $("catList").hidden = !isPick;
  $("catNewBtn").hidden = !isPick;
  $("catNewInputWrap").hidden = isPick;
  $("catNewInput").value = catModalMode === "rename" ? catModalOld : "";
  if (isPick) {
    await loadCategories();
    if (!catModalNames().includes(catModalSel)) catModalSel = "未分类";
    renderCatList();
  } else {
    window.setTimeout(() => { $("catNewInput").focus(); $("catNewInput").select(); }, 30);
  }
}

$("catClose").onclick = closeCategoryModal;
$("catCancel").onclick = closeCategoryModal;
$("catModal").addEventListener("click", (ev) => { if (ev.target === $("catModal")) closeCategoryModal(); });
$("catNewBtn").onclick = () => {
  $("catNewInputWrap").hidden = false;
  $("catNewInput").focus();
};
$("catNewInput").addEventListener("keydown", (ev) => { if (ev.key === "Enter") $("catOk").click(); });

$("catOk").onclick = async () => {
  const typed = $("catNewInput").value.trim();
  if (catModalMode === "create" || catModalMode === "rename") {
    if (!typed) return toast("分类名称不能为空");
    if (typed === "未分类") return toast("「未分类」是系统分类");
    const exists = categoryData.some((c) => c.name === typed);
    if (catModalMode === "create") {
      if (exists) return toast(`分类「${typed}」已存在`);
      saveExtraCategories([...extraCategories(), typed]);
      await loadCategories();
      if (typeof catModalOnCreated === "function") catModalOnCreated(typed);
      closeCategoryModal();
      toast(`分类「${typed}」已创建`);
      return;
    }
    if (typed === catModalOld) { closeCategoryModal(); return; }
    try {
      const n = await invoke("rename_category", { old: catModalOld, new: typed });
      saveExtraCategories(extraCategories().map((v) => (v === catModalOld ? typed : v)));
      closeCategoryModal();
      await loadCategories();
      if (activeFilter && activeFilter.kind === "category" && activeFilter.value === catModalOld) {
        await applyFilter("category", typed);
      } else {
        await reloadCurrent();
      }
      toast(`已重命名，${n} 本书同步更新`);
    } catch (e) {
      toast("重命名失败：" + e);
    }
    return;
  }
  if (!catModalKeys.length) return toast("没有可操作的书");
  const name = typed || catModalSel || "未分类";
  if (name !== "未分类" && !categoryData.some((c) => c.name === name)) {
    saveExtraCategories([...extraCategories(), name]);
  }
  $("catOk").disabled = true;
  try {
    const n = await invoke("set_category", { keys: catModalKeys, category: name });
    closeCategoryModal();
    await loadCategories();
    toast(`已归入「${name}」，共 ${n} 本`);
    await ctxAfterRefresh();
  } catch (e) {
    toast("设置分类失败：" + e);
  } finally {
    $("catOk").disabled = false;
  }
};

// 0.2.1：分类标题右侧「+」新建分类，走自定义弹窗
$("navCatAdd") && ($("navCatAdd").onclick = (ev) => {
  ev.stopPropagation();
  openCategoryModal({ mode: "create" });
});

// 0.2.1：分类右键 → 重命名 / 删除
function openCatMenu(x, y, name) {
  const m = $("ctxMenu");
  m.innerHTML = "";
  const head = document.createElement("div");
  head.className = "ctx-h";
  head.textContent = name;
  m.appendChild(head);
  m.appendChild(ctxItem("重命名分类…", () => openCategoryModal({ mode: "rename", old: name })));
  m.appendChild(ctxItem("删除分类", () => deleteCatFlow(name)));
  ctxPlace(x, y);
}

// 0.2.2：删除分类流程（右键菜单与标题旁按钮共用，保证两处行为一致）
function deleteCatFlow(name) {
  if (!name) return;
  if (name === "未分类") return toast("「未分类」不能删除");
  openConfirm({
    title: "删除分类",
    text: `删除分类「${name}」后，该分类下的所有书籍会自动归入「未分类」。`,
    warn: "只改分类归属，不删除任何书籍或文件。",
    okText: "删除分类",
    danger: true,
    onOk: async () => {
      try {
        const n = await invoke("delete_category", { name });
        saveExtraCategories(extraCategories().filter((v) => v !== name));
        await loadCategories();
        if (activeFilter && activeFilter.kind === "category" && activeFilter.value === name) {
          await handleFilterSwitch("all");
        } else {
          await reloadCurrent();
        }
        toast(`分类已删除，${n} 本书归入未分类`);
      } catch (e) {
        toast("删除分类失败：" + e);
      }
    },
  });
}

// 0.2.2：分类面包屑旁的「重命名 / 删除」入口，与右键菜单走同一套逻辑
$("catRename") && ($("catRename").onclick = () => {
  const name = activeFilter && activeFilter.kind === "category" ? activeFilter.value : "";
  if (!name || name === "未分类") return;
  openCategoryModal({ mode: "rename", old: name });
});
$("catDelete") && ($("catDelete").onclick = () => {
  const name = activeFilter && activeFilter.kind === "category" ? activeFilter.value : "";
  deleteCatFlow(name);
});

// ============================================================================
// 0.1.77：右键菜单 / 分面重命名合并 / 批量编辑 / 新建书库
// 全部用事件委托挂到 document，不侵入既有卡片 / 行绑定。
// ============================================================================

function ctxClose() {
  const m = $("ctxMenu");
  if (m) { m.hidden = true; m.innerHTML = ""; }
}
function ctxItem(label, fn, off, note) {
  const b = document.createElement("button");
  b.className = "ctx-i" + (off ? " off" : "");
  const t = document.createElement("span");
  t.textContent = label;
  b.appendChild(t);
  if (note) { const s = document.createElement("small"); s.textContent = note; b.appendChild(s); }
  if (!off) b.onclick = () => { ctxClose(); fn(); };
  else b.disabled = true;
  return b;
}
function ctxSep() {
  const d = document.createElement("div");
  d.className = "ctx-sep";
  return d;
}
// 边界翻转定位：先显示量尺寸，越界就翻到左 / 上（照搬 Readest BookContextMenuPopup）
function ctxPlace(x, y) {
  const m = $("ctxMenu");
  m.hidden = false;
  m.style.left = "0px";
  m.style.top = "0px";
  const w = m.offsetWidth || 220;
  const h = m.offsetHeight || 240;
  const left = Math.max(4, Math.min(x, window.innerWidth - w - 8));
  const top = Math.max(4, Math.min(y, window.innerHeight - h - 8));
  m.style.left = `${left}px`;
  m.style.top = `${top}px`;
}

// ---------- 书籍右键菜单（网格卡片 / 列表行共用） ----------
function ctxSelectOnly(b) {
  setSelMode(true);
  selection.clear();
  selection.add(b.key);
  refreshSelClasses();
  applySelMode();
}
// 0.1.78：右键在已选中的书上 → 整批；否则只这一本
function ctxTargets() {
  if (ctxBook && selection.has(ctxBook.key) && selection.size > 1) return [...selection];
  return ctxBook ? [ctxBook.key] : [];
}
function ctxPaths(keys) {
  return keys.map((k) => (currentList || []).find((b) => b.key === k)?.path || k);
}
async function ctxBatch(kind, args, confirmText) {
  if (!ctxBook) return;
  // 右键在已选中的书上 → 对整批操作；否则只针对这一本
  if (!(selection.has(ctxBook.key) && selection.size > 1)) ctxSelectOnly(ctxBook);
  // 确认文案要等选中态定下来再算，否则数字是上一批的
  const text = typeof confirmText === "function" ? confirmText() : confirmText;
  await runBatch(kind, args, text);
}
async function ctxAfterRefresh() {
  clearAllSelection();
  await reloadCurrent();
}
function openBookCtx(x, y) {
  const m = $("ctxMenu");
  m.innerHTML = "";
  const b = ctxBook;
  if (!b) { ctxClose(); return; }
  const many = selection.size > 1 && selection.has(b.key);
  const head = document.createElement("div");
  head.className = "ctx-h";
  head.textContent = many ? `已选 ${selection.size} 本` : (b.title || "(无标题)").slice(0, 22);
  m.appendChild(head);
  m.appendChild(ctxItem("打开阅读", () => openBook(b)));
  // 收藏 / 待读 / 归档：按目标书当前状态动态切换文案
  m.appendChild(ctxItem(b.favorite ? "取消收藏" : "收藏", () =>
    ctxBatch("batch_favorite", { value: !b.favorite })));
  m.appendChild(ctxItem(b.toread ? "取消待读" : "加入待读", async () => {
    const keys = ctxTargets();
    try {
      const n = await invoke("batch_toread", { keys, value: !b.toread });
      toast(n ? `已更新 ${n} 本` : "没有可更新的书");
      await ctxAfterRefresh();
    } catch (e) {
      toast("更新待读失败：" + e);
    }
  }));
  const archived = (b.status || "") === "archived";
  m.appendChild(ctxItem(archived ? "取消归档" : "归档", () =>
    ctxBatch("batch_archive", { value: !archived })));
  m.appendChild(ctxSep());
  m.appendChild(ctxItem("编辑元数据", async () => {
    try {
      const d = await invoke("book_detail", { key: b.key });
      detailBook = b;
      openMetaEditor(b, d || {});
    } catch (e) { toast("读取详情失败：" + e); }
  }));
  m.appendChild(ctxItem("纳入分类…", () => {
    const keys = ctxTargets();
    const cur = (currentList || []).find((x) => x.key === b.key)?.category || "未分类";
    openCategoryModal({ mode: "pick", keys, current: cur });
  }));
  m.appendChild(ctxItem("在文件夹中显示", async () => {
    try {
      await invoke("reveal_in_folder", { path: b.path || "" });
    } catch (e) {
      toast("定位文件失败：" + e);
    }
  }));
  m.appendChild(ctxSep());
  // 0.2.5：更多操作子菜单 —— 未实现项置灰占位，不另建第二套动作实现
  const more = document.createElement("button");
  more.className = "ctx-i ctx-more";
  more.disabled = true;
  more.appendChild(Object.assign(document.createElement("span"), { textContent: "更多操作 ▸" }));
  m.appendChild(more);
  for (const label of ["导出笔记", "导出高亮", "导出封面", "复制图书链接", "预缓存", "删除预缓存"]) {
    const it = ctxItem(label, null, true, "未实现");
    it.classList.add("ctx-sub");
    m.appendChild(it);
  }
  m.appendChild(ctxSep());
  // 0.1.78：两个删除类动作实装，二次确认弹窗里逐条列真实路径
  m.appendChild(ctxItem("从书库移除（只删记录）", () => {
    const keys = ctxTargets();
    openConfirm({
      title: "从书库移除",
      text: `只删除书库里的 ${keys.length} 条记录，磁盘文件原样保留；下次扫描会重新入库。`,
      paths: ctxPaths(keys),
      warn: "不进撤销栈，但文件一个都不会丢。",
      okText: "移除记录",
      danger: false,
      onOk: async () => {
        try {
          const r = await invoke("remove_from_library", { keys });
          toast(`已移除 ${r.count} 条记录，文件仍在盘上`);
          await ctxAfterRefresh();
        } catch (e) { toast("移除失败：" + e); }
      },
    });
  }));
  m.appendChild(ctxItem("彻底删除本地文件", () => {
    const keys = ctxTargets();
    openConfirm({
      title: "彻底删除本地文件",
      text: `将永久删除 ${keys.length} 个书文件，并移除对应的书库记录。`,
      paths: ctxPaths(keys),
      warn: "不可撤销、不进回收站、不进撤销栈。请逐条核对上面的真实路径。",
      okText: "永久删除",
      danger: true,
      onOk: async () => {
        try {
          const r = await invoke("purge_local_files", { keys });
          toast(`已删除 ${r.removed_files} 个文件 / ${r.removed_rows} 条记录`);
          if (r.errors && r.errors.length) toast(r.errors[0]);
          await ctxAfterRefresh();
        } catch (e) { toast("删除失败：" + e); }
      },
    });
  }));
  ctxPlace(x, y);
}

// ---------- 分面项右键菜单（重命名 / 合并） ----------
function openFacetMenu(x, y) {
  const m = $("ctxMenu");
  m.innerHTML = "";
  if (!ctxFacet) { ctxClose(); return; }
  const head = document.createElement("div");
  head.className = "ctx-h";
  head.textContent = ctxFacet.label || ctxFacet.old;
  m.appendChild(head);
  m.appendChild(ctxItem("重命名 / 合并…", () => openRenameModal(ctxFacet)));
  m.appendChild(ctxItem("筛选这个分类", () => {
    const kind = { author: "author", series: "series", tag: "tag", language: "language", publisher: "publisher" }[ctxFacet.kind];
    if (kind) applyFilter(kind, ctxFacet.old);
  }));
  ctxPlace(x, y);
}

// 书籍右键委托：卡片 / 封面 / 列表三种视图统一生效，且不弹浏览器默认菜单
// 0.2.2：卡片 / 封面 / 列表（含主页）统一自定义右键菜单
function bindBookCtx(hostEl, listFn, itemSel) {
  if (!hostEl) return;
  hostEl.addEventListener("contextmenu", (ev) => {
    const el = ev.target.closest(itemSel);
    if (!el || !el.dataset.key) return; // 空白处的右键留给系统菜单
    ev.preventDefault();
    ctxFacet = null;
    const list = listFn() || [];
    ctxBook = list.find((b) => b.key === el.dataset.key) || null;
    if (!ctxBook) { toast("这本书不在当前列表里"); return; }
    openBookCtx(ev.clientX, ev.clientY);
  });
}

bindBookCtx($("grid"), () => currentList, ".card, tbody tr, .flc");
bindBookCtx($("homeGrid"), () => baseBooks, ".card");
bindBookCtx($("homeCover"), () => baseBooks, ".cover-cell");
bindBookCtx($("homeList"), () => baseBooks, ".list-row");
// 0.2.5：首页上方三行同样走统一右键菜单
bindBookCtx($("shelfContinueList"), () => baseBooks, ".card");
bindBookCtx($("shelfRecentList"), () => baseBooks, ".card");
bindBookCtx($("shelfToreadList"), () => baseBooks, ".card");

// 0.2.5：屏蔽 WebView 原生右键（图片「另存为 / 复制图片」），自定义菜单仍正常弹出。
// 捕获阶段只 preventDefault，不 stopPropagation，分面/分类的自定义菜单照旧触发。
document.addEventListener("contextmenu", (ev) => {
  ev.preventDefault();
  const img = ev.target && ev.target.closest && ev.target.closest("img");
  if (img) img.draggable = false;
}, { capture: true });
document.querySelectorAll("img").forEach((im) => { im.draggable = false; });

// 全局关闭：点外部 / Esc / 滚轮 / 窗口缩放
document.addEventListener("mousedown", (ev) => {
  const m = $("ctxMenu");
  if (m && !m.hidden && !m.contains(ev.target)) ctxClose();
}, true);
document.addEventListener("keydown", (ev) => { if (ev.key === "Escape") ctxClose(); });
window.addEventListener("resize", ctxClose);
window.addEventListener("blur", ctxClose);
$("grid").addEventListener("scroll", ctxClose, true);

// ---------- 重命名 / 合并弹窗 ----------
function openRenameModal(f) {
  renameTarget = { kind: f.kind, old: f.old };
  $("renameHint").textContent = `把「${f.label || f.old}」全库改名为新名称；若新名称已存在，将合并为一个分类项。`;
  $("renameNew").value = f.old;
  $("renameModal").classList.add("on");
  window.setTimeout(() => { $("renameNew").focus(); $("renameNew").select(); }, 30);
}
function closeRenameModal() { $("renameModal").classList.remove("on"); renameTarget = null; }
$("renameClose").onclick = closeRenameModal;
$("renameCancel").onclick = closeRenameModal;
$("renameModal").addEventListener("click", (ev) => { if (ev.target === $("renameModal")) closeRenameModal(); });
$("renameOk").onclick = async () => {
  if (!renameTarget) return;
  const nv = $("renameNew").value.trim();
  if (!nv) { toast("新名称不能为空"); return; }
  $("renameOk").disabled = true;
  try {
    const n = await invoke("facet_rename", { kind: renameTarget.kind, old: renameTarget.old, new: nv });
    closeRenameModal();
    toast(`已更新 ${n} 本`);
    activeFilter = null;
    await loadFacets(curRoot());
    await reloadCurrent();
  } catch (e) {
    toast("重命名失败：" + e);
  } finally {
    $("renameOk").disabled = false;
  }
};
$("renameNew").addEventListener("keydown", (ev) => { if (ev.key === "Enter") $("renameOk").click(); });

// ---------- 批量编辑弹窗 ----------
function openBulkEditModal() {
  $("bulkEditHint").textContent = `把已选 ${selection.size} 本书的同一个字段统一设为新值（其余元数据不变）。`;
  $("bulkEditValue").value = "";
  $("bulkEditModal").classList.add("on");
  window.setTimeout(() => $("bulkEditValue").focus(), 30);
}
function closeBulkEditModal() { $("bulkEditModal").classList.remove("on"); }
$("bulkEditClose").onclick = closeBulkEditModal;
$("bulkEditCancel").onclick = closeBulkEditModal;
$("bulkEditModal").addEventListener("click", (ev) => { if (ev.target === $("bulkEditModal")) closeBulkEditModal(); });
$("bulkEditOk").onclick = async () => {
  const field = $("bulkEditField").value;
  const value = $("bulkEditValue").value.trim();
  if (!value) { toast("填一个要统一设置的值（留空表示不改）"); return; }
  if (!selection.size) { toast("没有选中的书"); return; }
  $("bulkEditOk").disabled = true;
  try {
    const n = await invoke("batch_set_field", { keys: [...selection], field, value });
    closeBulkEditModal();
    toast(`已更新 ${n} 本`);
    clearSelection();
    await reloadCurrent();
  } catch (e) {
    toast("批量编辑失败：" + e);
  } finally {
    $("bulkEditOk").disabled = false;
  }
};
$("bulkEditValue").addEventListener("keydown", (ev) => { if (ev.key === "Enter") $("bulkEditOk").click(); });

// ---------- 新建书库文件夹 ----------
function openNewlibModal() {
  // 默认父目录取当前书库根的上一级，留空则让用户浏览
  newlibParent = $("root").value.trim() || "";
  if (newlibParent) {
    const seg = newlibParent.replace(/[\\/]+$/, "").split(/[\\/]/);
    seg.pop();
    newlibParent = seg.join("\\") || newlibParent;
  }
  $("newlibParent").value = newlibParent;
  $("newlibName").value = "";
  $("newlibModal").classList.add("on");
  window.setTimeout(() => $("newlibName").focus(), 30);
}
function closeNewlibModal() { $("newlibModal").classList.remove("on"); }
$("libNew") && ($("libNew").onclick = openNewlibModal);
$("newlibClose").onclick = closeNewlibModal;
$("newlibCancel").onclick = closeNewlibModal;
$("newlibModal").addEventListener("click", (ev) => { if (ev.target === $("newlibModal")) closeNewlibModal(); });
$("newlibBrowse").onclick = async () => {
  try {
    const picked = await invoke("pick_folders");
    if (picked && picked.length) {
      newlibParent = picked[0];
      $("newlibParent").value = newlibParent;
    }
  } catch (e) { toast("选择目录失败：" + e); }
};
$("newlibOk").onclick = async () => {
  const name = $("newlibName").value.trim();
  const parent = $("newlibParent").value.trim();
  if (!name) { toast("书库名不能为空"); return; }
  if (!parent) { toast("点「浏览…」选一个父目录"); return; }
  $("newlibOk").disabled = true;
  try {
    await invoke("create_library_root", { parent, name });
    // create_library_root 返回最新列表；走 roots.js 的 hydrateRoots 把内部状态
    // 与 SQLite 对齐（renderLibraries 读的是 currentRoots()，不是这里的返回值）
    await hydrateRoots();
    rootsView = currentRoots();
    renderLibraries();
    closeNewlibModal();
    toast(`书库「${name}」已创建（空文件夹，可再往里导入）`);
    await loadFacets(curRoot());
  } catch (e) {
    toast("创建失败：" + e);
  } finally {
    $("newlibOk").disabled = false;
  }
};

// ---------- 通用二次确认 / 导入即归档向导 ----------

// ---------- 通用二次确认（列真实路径 + 真实按钮，不用原生 confirm） ----------
function openConfirm(opt) {
  $("confirmTitle").textContent = opt.title || "确认操作";
  $("confirmText").textContent = opt.text || "";
  $("confirmWarn").textContent = opt.warn || "";
  $("confirmWarn").style.display = opt.warn ? "" : "none";
  const box = $("confirmPaths");
  box.innerHTML = "";
  for (const p of opt.paths || []) {
    const row = document.createElement("div");
    row.className = "pl";
    row.textContent = p;
    box.appendChild(row);
  }
  const ok = $("confirmOk");
  ok.textContent = opt.okText || "确认";
  ok.classList.toggle("danger", !!opt.danger);
  if ($("confirmCancel")) $("confirmCancel").textContent = opt.cancelText || "取消";
  confirmAction = typeof opt.onOk === "function" ? opt.onOk : null;
  confirmCancelAction = typeof opt.onCancel === "function" ? opt.onCancel : null;
  $("confirmModal").classList.add("on");
}
function closeConfirm() {
  $("confirmModal").classList.remove("on");
  confirmAction = null;
  confirmCancelAction = null;
}
function cancelConfirm() {
  const fn = confirmCancelAction;
  closeConfirm();
  if (fn) {
    try { fn(); } catch (e) {}
  }
}
$("confirmClose").onclick = cancelConfirm;
$("confirmCancel").onclick = cancelConfirm;
$("confirmModal").addEventListener("click", (ev) => {
  if (ev.target === $("confirmModal")) cancelConfirm();
});
$("confirmOk").onclick = async () => {
  const fn = confirmAction;
  closeConfirm();
  if (!fn) return;
  $("confirmOk").disabled = true;
  try { await fn(); } finally { $("confirmOk").disabled = false; }
};

// ---------- 导入即归档向导 ----------
function archKeys() {
  const sel = [...selection];
  if (sel.length) return sel;
  return (currentList || []).slice(0, 200).map((b) => b.key);
}
function archMode() {
  const r = document.querySelector('input[name="archMode"]:checked');
  return r ? r.value : "copy";
}
function syncArchOpts() {
  const copy = archMode() === "copy";
  $("archDelWrap").style.opacity = copy ? "1" : "0.45";
  $("archiveDelSrc").disabled = !copy;
  if (!copy) $("archiveDelSrc").checked = false;
}
function openArchiveModal() {
  // 已入库书籍默认整理进默认主库，按作者 / 系列聚合；源目录不重复登记为书库。
  const base = (defaultRoot()?.path || curRoot() || "").replace(/[\\/]+$/, "");
  $("archiveRoot").value = base;
  $("archiveTpl").value = nmTpl;
  $("archivePreset").value = "custom";
  $("archiveDelSrc").checked = false;
  const copyRadio = document.querySelector('input[name="archMode"][value="copy"]');
  if (copyRadio) copyRadio.checked = true;
  archivePreviewRows = [];
  $("archivePrev").innerHTML = '<div class="lempty">点「预览目标名」查看每本书将搬到哪里</div>';
  $("archiveCount").textContent = `当前将处理 ${archKeys().length} 本`;
  syncArchOpts();
  $("archiveModal").classList.add("on");
}
function closeArchiveModal() { $("archiveModal").classList.remove("on"); }
function renderArchPrev(rows) {
  const box = $("archivePrev");
  box.innerHTML = "";
  if (!rows.length) {
    box.innerHTML = '<div class="lempty">没有预览结果</div>';
    return;
  }
  for (const r of rows) {
    const row = document.createElement("div");
    row.className = "arow" + (r.status === "blocked" ? " blocked" : "");
    const a = document.createElement("div");
    a.className = "af";
    a.textContent = r.original_name || r.original_path;
    const arrow = document.createElement("span");
    arrow.className = "aa";
    arrow.textContent = "→";
    const t = document.createElement("div");
    t.className = "at";
    t.textContent = r.proposed_name || "（不搬）";
    const s = document.createElement("span");
    s.className = "as";
    s.textContent = r.status === "blocked" ? "拦下" : "可归档";
    row.append(a, arrow, t, s);
    if (r.status === "blocked" && r.message) row.title = r.message;
    box.appendChild(row);
  }
  const blocked = rows.filter((r) => r.status === "blocked").length;
  $("archiveCount").textContent = `${rows.length} 本：可归档 ${rows.length - blocked} · 拦下 ${blocked}`;
}
$("archiveClose").onclick = closeArchiveModal;
$("archiveCancel").onclick = closeArchiveModal;
$("archiveModal").addEventListener("click", (ev) => {
  if (ev.target === $("archiveModal")) closeArchiveModal();
});
$("archivePreset").onchange = () => {
  const v = $("archivePreset").value;
  if (v !== "custom") $("archiveTpl").value = NM_PRESETS[v] || NM_DEFAULT;
};
$("archiveTpl").oninput = () => { $("archivePreset").value = "custom"; };
document.querySelectorAll('input[name="archMode"]').forEach((r) => {
  r.onchange = syncArchOpts;
});
$("archiveBrowse").onclick = async () => {
  try {
    const picked = await invoke("pick_folders");
    if (picked && picked.length) $("archiveRoot").value = picked[0];
  } catch (e) { toast("选择目录失败：" + e); }
};
$("archivePreviewBtn").onclick = async () => {
  const root = $("archiveRoot").value.trim();
  const template = $("archiveTpl").value.trim();
  const keys = archKeys();
  if (!root) { toast("先填归档目录"); return; }
  if (!keys.length) { toast("没有可归档的书"); return; }
  $("archivePreviewBtn").disabled = true;
  try {
    archivePreviewRows = await invoke("archive_import_preview", { root, template, keys, layout: "author" });
    renderArchPrev(archivePreviewRows);
  } catch (e) {
    toast("预览失败：" + e);
  } finally {
    $("archivePreviewBtn").disabled = false;
  }
};
$("archiveOk").onclick = () => {
  const rows = archivePreviewRows;
  if (!rows.length) { toast("先点「预览目标名」"); return; }
  const good = rows.filter((r) => r.status !== "blocked" && r.proposed_path);
  if (!good.length) { toast("没有可归档的书（都被拦下了）"); return; }
  const mode = archMode();
  const del = mode === "copy" && $("archiveDelSrc").checked;
  openConfirm({
    title: "执行导入即归档",
    text: `按「${mode === "copy" ? "复制" : "移动"}」归档 ${good.length} 本${del ? "，并在校验成功后删除源文件" : ""}。`,
    paths: good.slice(0, 8).map((r) => r.proposed_path),
    warn: "归档后会更新书库路径；删源只在文件大小校验成功后执行，默认关闭。",
    okText: "开始归档",
    danger: del || mode === "move",
    onOk: async () => {
      try {
        const r = await invoke("archive_import_apply", {
          root: $("archiveRoot").value.trim(),
          template: $("archiveTpl").value.trim(),
          keys: archKeys(),
          layout: "author",
          mode,
          deleteSource: del,
        });
        toast(`归档完成 ${r.done} 本，失败 ${r.failed}`);
        if (r.errors && r.errors.length) toast(r.errors[0]);
        closeArchiveModal();
        await loadLibrary();
      } catch (e) { toast("归档失败：" + e); }
    },
  });
};


// ---------- 离线使用帮助弹窗 ----------

function openHelp() {
  const m = $("helpModal");
  if (m) m.classList.add("on");
  setToolsOpen(false);
  setMenuOpen("addMenu", "addBtn", false);
  setMenuOpen("libMenu", "libBtn", false);
}
function closeHelp() {
  const m = $("helpModal");
  if (m) m.classList.remove("on");
}
$("helpClose") && ($("helpClose").onclick = closeHelp);
$("helpModal") && $("helpModal").addEventListener("click", (ev) => {
  if (ev.target === $("helpModal")) closeHelp();
});
window.addEventListener("keydown", (ev) => {
  if (ev.key === "Escape" && $("helpModal") && $("helpModal").classList.contains("on")) closeHelp();
  // Ctrl+K：聚焦顶部搜索框
  if ((ev.ctrlKey || ev.metaKey) && ev.key.toLowerCase() === "k") {
    const q = $("q");
    if (q) { ev.preventDefault(); q.focus(); q.select(); }
  }
});
