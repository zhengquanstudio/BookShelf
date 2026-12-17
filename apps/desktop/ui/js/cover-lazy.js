// 书格 BookShelf · 封面视口惰性加载（0.2.6）
//
// 单一 IntersectionObserver 管住全站封面 <img>：
// - 进入视口（含 320px 预取带）才把真实 /thumb /fit URL 赋给 src；
// - 离开视口把 src 换成浅色占位，释放 WebView 的图片解码内存；
// - 同一元素只 observe 一次（WeakMap + dataset 标记），重复调用①不叠加监听、②不重复请求。
// 不依赖 app.js 的任何全局状态，可安全被 app.js / main-home.js 共同 import。

const recs = new WeakMap();
let observer = null;

// 1.5.3：视口预取带（与 observer rootMargin 一致），用于首屏/刚插入的图判断是否
// 立即加载真实 URL——命中磁盘缓存时瞬间显示，不再先闪一帧 BLANK。
const PREFETCH_PX = 320;

// 浅色占位：与无封面占位同一底色，离开视口不出现破图/alt 文字。
const BLANK =
  "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='3' height='4'%3E%3Crect width='3' height='4' fill='%23e9e5dc'/%3E%3C/svg%3E";

function nearViewport(img) {
  const r = img.getBoundingClientRect();
  const h = window.innerHeight || 0;
  return r.bottom > -PREFETCH_PX && r.top < h + PREFETCH_PX && r.width >= 0;
}

function getObserver() {
  if (observer) return observer;
  if (typeof IntersectionObserver === "undefined") return null;
  observer = new IntersectionObserver(
    (entries) => {
      for (const e of entries) {
        const rec = recs.get(e.target);
        if (!rec) continue;
        if (e.isIntersecting) {
          // 1.5.3：回视口时若 src 已是正确的缓存 URL 就不重复赋值（避免二次解码/闪烁）；
          // 否则赋真实 URL——磁盘缓存命中会立即显示。
          if (e.target.getAttribute("src") !== rec.url) e.target.src = rec.url;
          rec.inView = true;
        } else if (rec.inView) {
          // 离视口释放解码内存；URL 仍记在 rec.url，回视口再取（缓存已存在就直接命中）。
          e.target.src = BLANK;
          rec.inView = false;
        }
      }
    },
    { rootMargin: `${PREFETCH_PX}px 0px`, threshold: 0 },
  );
  return observer;
}

/**
 * 把一张封面图交给惰性加载器。
 * @param {HTMLImageElement} img 已插入 DOM 的封面 <img>
 * @param {string} [url] 真实图片 URL；省略时取 img.dataset.fit || img.dataset.thumb
 */
export function armLazyCover(img, url) {
  if (!img) return;
  const real = url || img.dataset.fit || img.dataset.thumb;
  if (!real) return;
  const inView = nearViewport(img);
  recs.set(img, { url: real, inView });
  img.dataset.coverLazy = "1";
  // 1.5.3：首屏/刚补好就进入视口的图直接加载真实 URL——磁盘缓存命中时立即显示，
  // 不再先置 BLANK 闪一帧；只有离视口的图才先 BLANK，进视口时由 observer 加载。
  img.src = inView ? real : BLANK;
  const io = getObserver();
  if (io) io.observe(img);
  else img.src = real; // 老 WebView 无 IO 时退回立即加载
}

/** 1.5.3：该图当前记录的真实 URL（供节流刷新判断是否需要换 v= 版本）。 */
export function coverUrlOf(img) {
  const rec = img && recs.get(img);
  return rec ? rec.url : "";
}

/** 元素被移除/换图前解绑，避免 observer 持有游离节点。 */
export function disarmLazyCover(img) {
  if (!img) return;
  const io = getObserver();
  if (io) io.unobserve(img);
  recs.delete(img);
}
