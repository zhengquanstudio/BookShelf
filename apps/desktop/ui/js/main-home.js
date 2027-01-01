import { invoke, $ } from "./ipc.js";
import { sizeText, authorOf } from "./format.js";
import { armLazyCover } from "./cover-lazy.js";

const HOME_VIEW_KEY = "bookshelf.home.view";
const HOME_VIEWS = ["cover", "card", "list"];

function percentOf(book) {
  return Math.max(0, Math.min(100, Math.round((Number(book.percent) || 0) * 100)));
}

// 0.2.5：格式徽章/无封面占位全站唯一实现，app.js 的书库卡片直接复用，不另建一套。
export function fmtKey(book) {
  return String((book && book.fmt) || "epub").toLowerCase();
}
export function fmtLabel(book) {
  return fmtKey(book).toUpperCase();
}
export function makeFormatBadge(book) {
  const b = document.createElement("span");
  b.className = "fmt-badge";
  b.dataset.fmt = fmtKey(book);
  b.textContent = fmtLabel(book);
  return b;
}
// 0.2.7：无封面统一占位——格式渐变底（CSS --fmt-grad-*）+ 居中书名（最多 3 行），
// 格式徽章由各封面容器统一在右上角挂 makeFormatBadge，占位内部不再放大格式块/首字。
export function makeCoverPlaceholder(book) {
  const ph = document.createElement("div");
  ph.className = "ph";
  ph.dataset.fmt = fmtKey(book);
  const title = document.createElement("span");
  title.className = "ph-t";
  title.textContent = (book && book.title) || "未命名";
  ph.appendChild(title);
  return ph;
}

function recentStamp(book) {
  return Number(book.last_read || book.updated || book.added || 0) || 0;
}

// 国籍展示统一走 js/format.js 的 formatAuthor（全站唯一实现）
export { formatAuthor } from "./format.js";
export const authorText = (book) => authorOf(book);

export function stateLabel(book) {
  if (book.state === "finished" || Number(book.percent) >= 0.99) return "已读完";
  if (book.state === "reading" || Number(book.percent) > 0) return "在读";
  return "未读";
}

function dateOnly(value) {
  if (!value) return "—";
  if (typeof value === "string") {
    const text = value.trim();
    if (/^\d{4}$/.test(text)) return text;
    if (Number.isNaN(Number(text))) return text.slice(0, 10).replace("T", " ");
  }
  const n = Number(value);
  const date = new Date(n > 1e12 ? n : n * 1000);
  if (Number.isNaN(date.getTime())) return "—";
  const p = (v) => String(v).padStart(2, "0");
  return `${date.getFullYear()}-${p(date.getMonth() + 1)}-${p(date.getDate())}`;
}

function dateTimeText(value) {
  if (!value) return "—";
  if (typeof value === "string" && Number.isNaN(Number(value))) {
    return value.slice(0, 16).replace("T", " ");
  }
  const n = Number(value);
  const date = new Date(n > 1e12 ? n : n * 1000);
  if (Number.isNaN(date.getTime())) return "—";
  const p = (v) => String(v).padStart(2, "0");
  return `${date.getFullYear()}-${p(date.getMonth() + 1)}-${p(date.getDate())} ${p(date.getHours())}:${p(date.getMinutes())}`;
}

function agoText(value) {
  if (!value) return "—";
  const date = typeof value === "string" && Number.isNaN(Number(value))
    ? new Date(value)
    : new Date(Number(value) > 1e12 ? Number(value) : Number(value) * 1000);
  if (Number.isNaN(date.getTime())) return String(value);
  const minutes = Math.max(0, Math.floor((Date.now() - date.getTime()) / 60000));
  if (minutes < 1) return "刚刚";
  if (minutes < 60) return `${minutes} 分钟前`;
  if (minutes < 1440) return `${Math.floor(minutes / 60)} 小时前`;
  return dateTimeText(value);
}

export function createMainHome({ coverUrl, onOpenBook, onShowDetail, initialView, onViewChange, getRoot, onStatJump, onShelfJump }) {
  const page = $("homePage");
  const coverWall = $("homeCover");
  const grid = $("homeGrid");
  const list = $("homeList");
  const scrollArea = page.querySelector(".book-scroll-area");
  let books = [];
  let opened = false;
  let heroRequest = 0;
  // 0.2.2：Hero 选中的那本，书架同步选中它，右侧详情与 Hero 始终一致
  let heroPick = null;
  const savedView = localStorage.getItem("bookshelf.view") || localStorage.getItem(HOME_VIEW_KEY) || "card";
  let view = HOME_VIEWS.includes(initialView)
    ? initialView
    : HOME_VIEWS.includes(savedView) ? savedView : "card";
  let emptyBox = null;

  function setText(id, value) {
    $(id).textContent = value;
  }

  // 无封面占位：格式渐变底 + 居中书名，全站复用 makeCoverPlaceholder
  function makePlaceholder(book) {
    return makeCoverPlaceholder(book);
  }

  function makeCoverPh(book) {
    const ph = makeCoverPlaceholder(book);
    ph.classList.add("cover-ph");
    return ph;
  }

  function makeCover(book, className) {
    const cover = document.createElement("div");
    cover.className = className;
    cover.dataset.fmt = fmtKey(book);
    if (book.cover) {
      const img = document.createElement("img");
      img.alt = book.title || "书籍封面";
      img.loading = "lazy";
      img.draggable = false;
      // 0.2.6：进视口才请求缩略图，先让浅底占位撑住，不阻塞首屏
      armLazyCover(img, coverUrl(book));
      img.onerror = () => {
        img.remove();
        cover.appendChild(makeCoverPlaceholder(book));
      };
      cover.appendChild(img);
    } else {
      cover.appendChild(makeCoverPlaceholder(book));
    }
    // 0.2.7：有封面 / 无封面统一在右上角挂同一枚小格式徽章
    cover.appendChild(makeFormatBadge(book));
    return cover;
  }

  function clearCurrent() {
    for (const el of page.querySelectorAll(".book-card.cur, .cover-cell.cur, .list-row.cur")) {
      el.classList.remove("cur");
    }
  }

  // auto=true：进入主页时自动选中，不算用户主动查看详情（窄窗下不弹抽屉）
  function selectBook(book, element, auto) {
    clearCurrent();
    if (element) element.classList.add("cur");
    onShowDetail(book, auto ? { auto: true } : undefined);
  }

  function progressFill(book) {
    const wrap = document.createElement("div");
    wrap.className = "prog";
    const fill = document.createElement("i");
    fill.style.width = `${percentOf(book)}%`;
    wrap.appendChild(fill);
    return wrap;
  }

  function makeCard(book) {
    const card = document.createElement("div");
    card.className = "card book-card";
    card.dataset.key = book.key;
    const cover = makeCover(book, "frame book-cover");
    const title = document.createElement("div");
    title.className = "t";
    title.textContent = book.title || "(无标题)";
    title.title = book.title || "";
    const foot = document.createElement("div");
    foot.className = "card-foot";
    const author = document.createElement("div");
    author.className = "a";
    author.textContent = authorText(book);
    foot.append(author, progressFill(book));
    card.append(cover, title, foot);
    card.onclick = () => selectBook(book, card);
    card.ondblclick = () => onOpenBook(book);
    return card;
  }

  function makeCoverCell(book) {
    const cell = document.createElement("div");
    cell.className = "cover-cell";
    cell.dataset.key = book.key;
    cell.dataset.fmt = fmtKey(book);
    cell.title = book.title || "(无标题)";
    if (book.cover) {
      const img = document.createElement("img");
      img.alt = book.title || "书籍封面";
      img.loading = "lazy";
      img.draggable = false;
      // 0.2.6：进视口才请求缩略图
      armLazyCover(img, coverUrl(book));
      img.onerror = () => {
        img.remove();
        cell.prepend(makeCoverPh(book));
      };
      cell.appendChild(img);
    } else {
      cell.appendChild(makeCoverPh(book));
    }
    cell.appendChild(makeFormatBadge(book));
    cell.onclick = () => selectBook(book, cell);
    cell.ondblclick = () => onOpenBook(book);
    return cell;
  }

  function listCell(text, className) {
    const cell = document.createElement("div");
    if (className) cell.className = className;
    cell.textContent = text;
    cell.title = text;
    return cell;
  }

  function renderCards(reading) {
    grid.replaceChildren();
    for (const book of reading) grid.appendChild(makeCard(book));
  }

  function renderCovers(reading) {
    coverWall.replaceChildren();
    for (const book of reading) coverWall.appendChild(makeCoverCell(book));
  }

  function categoryOf(book) {
    if (book.category) return String(book.category);
    const tag = Array.isArray(book.tags) ? book.tags.find((t) => t && String(t).trim()) : "";
    return tag ? String(tag) : "—";
  }

  function renderList(reading) {
    list.replaceChildren();
    const head = document.createElement("div");
    head.className = "list-row head";
    for (const label of ["封面", "书名", "作者", "分类", "格式", "大小", "状态", "进度", "出版社", "出版日期", "添加时间", "页数"]) {
      head.appendChild(listCell(label));
    }
    list.appendChild(head);
    for (const book of reading) {
      const row = document.createElement("div");
      row.className = "list-row";
      row.dataset.key = book.key;
      const thumb = document.createElement("div");
      thumb.className = "row-cover";
      thumb.dataset.fmt = fmtKey(book);
      if (book.cover) {
        const img = document.createElement("img");
        img.alt = "";
        img.loading = "lazy";
        img.draggable = false;
        // 0.2.6：进视口才请求缩略图
        armLazyCover(img, coverUrl(book));
        img.onerror = () => {
          img.remove();
          thumb.appendChild(makeCoverPh(book));
        };
        thumb.appendChild(img);
      } else {
        thumb.appendChild(makeCoverPh(book));
      }
      thumb.appendChild(makeFormatBadge(book));
      row.appendChild(thumb);
      row.appendChild(listCell(book.title || "(无标题)", "row-title"));
      row.appendChild(listCell(authorText(book), "row-text"));
      row.appendChild(listCell(categoryOf(book), "row-text"));
      row.appendChild(listCell((book.fmt || "epub").toUpperCase()));
      row.appendChild(listCell(sizeText(book.size)));
      row.appendChild(listCell(stateLabel(book), "row-text"));
      row.appendChild(listCell(`${percentOf(book)}%`));
      row.appendChild(listCell(book.publisher || "—", "row-text"));
      row.appendChild(listCell(dateOnly(book.publish_date)));
      row.appendChild(listCell(dateOnly(book.added)));
      row.appendChild(listCell(book.page_count ? String(book.page_count) : "—", "row-text"));
      row.onclick = () => selectBook(book, row);
      row.ondblclick = () => onOpenBook(book);
      list.appendChild(row);
    }
  }

  function setEmpty(reading) {
    if (emptyBox) {
      emptyBox.remove();
      emptyBox = null;
    }
    if (reading.length) return;
    emptyBox = document.createElement("div");
    emptyBox.className = "empty home-empty";
    emptyBox.textContent = "还没有在读图书。打开一本书后，它会按最近阅读时间出现在这里。";
    scrollArea.appendChild(emptyBox);
  }

  function renderShelf() {
    const prevKey = page.querySelector(".cover-cell.cur, .card.cur, .list-row.cur")?.dataset.key || "";
    const reading = books
      .filter((book) => (book.status || "") !== "archived" && book.state !== "finished" && (book.state === "reading" || Number(book.percent) > 0))
      .slice()
      .sort((a, b) => recentStamp(b) - recentStamp(a));
    for (const button of $("homeViewSw").querySelectorAll("button")) {
      button.classList.toggle("on", button.dataset.homeView === view);
    }
    coverWall.hidden = view !== "cover" || !reading.length;
    grid.hidden = view !== "card" || !reading.length;
    list.hidden = view !== "list" || !reading.length;
    if (!reading.length) {
      coverWall.replaceChildren();
      grid.replaceChildren();
      list.replaceChildren();
      setEmpty(reading);
      // 0.2.7：在读书架为空时右侧仍默认选中 Hero / 全库第一本，避免右侧空白
      if (opened) {
        const available = books.filter((b) => (b.status || "") !== "archived" && (b.status || "") !== "trash");
        const target = (heroPick && available.find((b) => b.key === heroPick.key)) || available[0];
        if (target) selectBook(target, null, true);
      }
      return;
    }
    setEmpty(reading);
    // 0.2.8：卡片/封面模式不再按固定行数截断，全部渲染交给 auto-fill minmax 网格自然铺满；
    // 列表模式仍限制 8 条，避免首页纵向过长。
    const visible = view === "list" ? reading.slice(0, 8) : reading;
    if (view === "cover") renderCovers(visible);
    else if (view === "card") renderCards(visible);
    else renderList(visible);
    // 0.2.1：进入主页自动选中并高亮第一本，右侧加载它的详情；刷新时保留原选中
    if (opened) {
      const keep = prevKey && visible.find((book) => book.key === prevKey);
      // 0.2.2：没保留原选中时，优先跟 Hero 那本对齐
      const hero = heroPick && visible.find((book) => book.key === heroPick.key);
      const target = keep || hero || visible[0];
      if (target) {
        const el = page.querySelector(`[data-key="${String(target.key).replace(/["\\]/g, "\\$&")}"]`);
        selectBook(target, el || null, true);
      }
    }
  }

  async function renderHero() {
    const available = books.filter((book) => (book.status || "") !== "archived" && (book.status || "") !== "trash");
    const reading = available.filter((book) => book.state !== "finished" && Number(book.percent) > 0);
    const pool = reading.length ? reading : available;
    const pick = pool.slice().sort((a, b) => recentStamp(b) - recentStamp(a))[0];
    heroPick = pick || null;
    const hero = $("hero");
    if (!pick) {
      hero.hidden = true;
      return;
    }
    hero.hidden = false;
    const request = ++heroRequest;
    const cover = makeCover(pick, "hero-cover");
    $("heroCover").replaceWith(cover);
    cover.id = "heroCover";
    const heroTitle = pick.title || "(无标题)";
    setText("heroTitle", heroTitle);
    $("heroTitle").title = heroTitle;
    const heroAuthor = authorText(pick);
    setText("heroAuthor", heroAuthor);
    $("heroAuthor").title = heroAuthor;
    const tags = $("heroTags");
    tags.replaceChildren();
    for (const label of [(pick.fmt || "epub").toUpperCase(), sizeText(pick.size), `已读 ${percentOf(pick)}%`]) {
      const tag = document.createElement("span");
      tag.className = "tag";
      tag.textContent = label;
      tags.appendChild(tag);
    }
    const percent = percentOf(pick);
    $("heroBar").style.width = `${percent}%`;
    setText("heroPct", `已读 ${percent}%`);
    setText("heroRemain", pick.page_count ? `共 ${pick.page_count} 页` : "");
    setText("heroDesc", "正在读取简介…");
    setText("heroRead", percent > 0 ? "继续阅读" : "开始阅读");
    $("heroRead").onclick = () => onOpenBook(pick);
    $("heroDetail").onclick = () => onShowDetail(pick);
    try {
      const detail = await invoke("book_detail", { key: pick.key });
      if (opened && request === heroRequest) {
        const desc = detail?.description || "暂无简介。";
        setText("heroDesc", desc);
        $("heroDesc").title = desc;
      }
    } catch {
      if (opened && request === heroRequest) {
        setText("heroDesc", "暂无简介。");
        $("heroDesc").title = "暂无简介。";
      }
    }
  }

  // 0.2.6 / 3.1：上方三行固定紧凑卡片（A 方案，不随 viewMode 切换），一行自适应网格。
  // 复用 makeCard；不再 slice(0,8) 硬限制——列数由 CSS grid auto-fill 按容器宽度决定，
  // 宽屏铺满、缩窗自动减列；超出一行由「查看全部」进入对应筛选页。
  function renderShelfRows() {
    const rows = [
      ["shelfContinue", "shelfContinueList", books
        .filter((b) => (b.status || "") !== "archived" && b.state !== "finished" &&
          (b.state === "reading" || Number(b.percent) > 0))
        .sort((a, b) => recentStamp(b) - recentStamp(a))],
      ["shelfRecent", "shelfRecentList", books
        .filter((b) => (b.status || "") !== "archived")
        .sort((a, b) => (Number(b.added) || 0) - (Number(a.added) || 0))],
      ["shelfToread", "shelfToreadList", books
        .filter((b) => b.toread && (b.status || "") !== "archived")
        .sort((a, b) => recentStamp(b) - recentStamp(a))],
    ];
    // 0.2.7：每个板块默认最多 1 行（列数按容器宽度计算），超出部分由「查看全部」进入对应筛选页
    const colsOf = (host, minW, gap, fallback) => {
      const w = host.clientWidth || 0;
      return w > 0 ? Math.max(1, Math.floor((w + gap) / (minW + gap))) : fallback;
    };
    for (const [rowId, listId, items] of rows) {
      const row = $(rowId), host = $(listId);
      if (!row || !host) continue;
      row.hidden = !items.length;
      if (!items.length) { host.replaceChildren(); continue; }
      const visible = items.slice(0, colsOf(host, 130, 18, 8));
      host.replaceChildren();
      for (const book of visible) {
        const card = makeCard(book);
        card.classList.add("shelf-card");
        host.appendChild(card);
      }
    }
  }

  async function renderActivity() {
    // 0.2.5：4 个统计小组件（今日 / 本周 / 在读 / 连续），点击跳对应筛选 / 统计页
    const setStat = (id, val) => { const el = $(id); if (el) el.textContent = val; };
    try {
      const goal = Number(localStorage.getItem("bookshelf.stat.goal")) || 30;
      // 0.2.2：带上当前 root，主页的"今日阅读"与书库计数同口径
      const root = getRoot ? getRoot() : null;
      const stats = await invoke("stats_overview", { goalMinutes: goal, root: root || null });
      if (!opened) return;
      const minutes = Math.max(0, Math.round((Number(stats.today) || 0) / 60));
      const weekSec = Array.isArray(stats.week)
        ? stats.week.reduce((s, d) => s + (Number(d && d.seconds) || 0), 0)
        : 0;
      const weekH = Number((weekSec / 3600).toFixed(1));
      setStat("heroToday", `${minutes} 分`);
      setStat("heroWeek", `${weekH} 时`);
      setStat("heroStreak", `${Number(stats.streak) || 0} 天`);
    } catch {
      if (opened) {
        setStat("heroToday", "—");
        setStat("heroWeek", "—");
        setStat("heroStreak", "—");
      }
    }
    // 在读本数直接从当前书库算，与右侧详情 / 书架同口径
    const readingCount = books.filter((b) =>
      (b.status || "") !== "archived" && b.state !== "finished" &&
      (b.state === "reading" || Number(b.percent) > 0)).length;
    setStat("heroReading", String(readingCount));
    // 右栏辅助数据：累计读完 / 本月新增 / 待读，宽屏不留大片空白
    const finished = books.filter((b) => b.state === "finished" || Number(b.percent) >= 0.99).length;
    const monthStart = new Date();
    monthStart.setDate(1);
    monthStart.setHours(0, 0, 0, 0);
    const monthSec = Math.floor(monthStart.getTime() / 1000);
    const addedThisMonth = books.filter((b) => (Number(b.added) || 0) >= monthSec).length;
    const toreadCount = books.filter((b) => b.toread && (b.status || "") !== "archived").length;
    setText("heroAux", `累计读完 ${finished} 本 · 本月新增 ${addedThisMonth} 本 · 待读 ${toreadCount} 本`);
    const jumps = [
      ["statToday", "stats"], ["statWeek", "stats"],
      ["statReading", "reading"], ["statStreak", "stats"],
    ];
    for (const [id, target] of jumps) {
      const el = $(id);
      if (el) el.onclick = () => { if (onStatJump) onStatJump(target); };
    }
    try {
      const items = await invoke("recent_opens", { limit: 4 });
      if (!opened) return;
      const host = $("heroRecent");
      host.replaceChildren();
      if (!items?.length) {
        // 无动态时给一行简短统计，别让右栏空一大块
        const toread = books.filter((b) => b.toread && (b.status || "") !== "archived").length;
        const fav = books.filter((b) => b.favorite && (b.status || "") !== "archived").length;
        const empty = document.createElement("div");
        empty.className = "recent-empty";
        empty.textContent = `待读 ${toread} 本 · 收藏 ${fav} 本 · 开始阅读后这里会记录动态`;
        host.appendChild(empty);
        return;
      }
      for (const item of items) {
        const row = document.createElement("div");
        row.className = "recent-item";
        row.textContent = `• ${item.title || "未命名"} · ${agoText(item.opened_at)}`;
        host.appendChild(row);
      }
    } catch {
      if (opened) setText("heroRecent", "暂时无法读取最近动态");
    }
  }

  function render(nextBooks = books) {
    books = Array.isArray(nextBooks) ? nextBooks.slice() : [];
    if (!opened) return;
    renderHero();
    renderShelf();
    renderShelfRows();
    renderActivity();
  }

  function open(nextBooks = books) {
    opened = true;
    page.hidden = false;
    render(nextBooks);
  }

  function close() {
    opened = false;
    page.hidden = true;
    heroRequest++;
  }

  // 三行的「查看全部」跳对应筛选页，与左侧导航同一入口
  page.querySelectorAll("[data-shelf-jump]").forEach((btn) => {
    btn.onclick = () => { if (onShelfJump) onShelfJump(btn.dataset.shelfJump); };
  });

  $("homeViewSw").onclick = (event) => {
    const button = event.target.closest("button[data-home-view]");
    if (!button) return;
    view = button.dataset.homeView;
    // 与五个筛选页共用同一个全局视图模式
    localStorage.setItem("bookshelf.view", view);
    if (onViewChange) onViewChange(view);
    renderShelf();
  };

  function setView(next) {
    if (!HOME_VIEWS.includes(next)) return;
    view = next;
    for (const button of $("homeViewSw").querySelectorAll("button")) {
      button.classList.toggle("on", button.dataset.homeView === view);
    }
    if (opened) renderShelf();
  }

  // 0.2.7：窗口尺寸变化时重算首页三行/在读书架可容纳列数（三行保持 1 行，在读书架最多 3 行）
  let homeResizeTimer = 0;
  window.addEventListener("resize", () => {
    if (!opened) return;
    clearTimeout(homeResizeTimer);
    homeResizeTimer = setTimeout(() => {
      if (!opened) return;
      renderShelf();
      renderShelfRows();
    }, 150);
  });

  return {
    open,
    close,
    render,
    setView,
    get isOpen() { return opened; },
  };
}
