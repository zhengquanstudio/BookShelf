/* ============================================================
   BookShelf UI Kit v2 — 交互脚本
   ============================================================ */
(function () {
  'use strict';

  /* ---------- 数据 ---------- */
  const BOOKS = [
    { t: '百年孤独', a: '加西亚·马尔克斯', c: ['#8c4a2a', '#3d2114'], cat: '小说', fmt: 'EPUB', pg: 656, p: 38, pub: '南海出版公司', pd: '2011-06', add: '2026-09-12', last: '2 小时前', st: 'reading', rate: 5, sz: '2.8 MB', notes: 73, drm: false },
    { t: '人类简史', a: '尤瓦尔·赫拉利', c: ['#3f6b57', '#1e3328'], cat: '历史', fmt: 'EPUB', pg: 448, p: 100, pub: '中信出版社', pd: '2014-11', add: '2026-08-02', last: '昨天', st: 'done', rate: 5, sz: '4.1 MB', notes: 57, drm: false },
    { t: '置身事内', a: '兰小欢', c: ['#2f5a80', '#172c40'], cat: '经济管理', fmt: 'PDF', pg: 320, p: 100, pub: '上海人民出版社', pd: '2021-08', add: '2026-10-19', last: '12-08', st: 'done', rate: 4, sz: '18.6 MB', notes: 31, drm: false },
    { t: '雪山大地', a: '杨志军', c: ['#8a5a2b', '#402715'], cat: '小说', fmt: 'MOBI', pg: 512, p: 12, pub: '作家出版社', pd: '2022-12', add: '2026-11-30', last: '12-06', st: 'reading', rate: 4, sz: '3.4 MB', notes: 8, drm: true },
    { t: '庄子今注今译', a: '陈鼓应', c: ['#6b3f5e', '#331e2c'], cat: '人文', fmt: 'AZW3', pg: 720, p: 4, pub: '商务印书馆', pd: '2007-01', add: '2026-11-02', last: '12-01', st: 'reading', rate: 5, sz: '5.2 MB', notes: 22, drm: false },
    { t: '海边的卡夫卡', a: '村上春树', c: ['#4a4a52', '#222226'], cat: '小说', fmt: 'EPUB', pg: 480, p: 0, pub: '上海译文出版社', pd: '2018-05', add: '2026-12-01', last: '—', st: 'new', rate: 0, sz: '1.9 MB', notes: 0, drm: false },
    { t: '枪炮、病菌与钢铁', a: '贾雷德·戴蒙德', c: ['#5c4a2f', '#2c2318'], cat: '历史', fmt: 'PDF', pg: 528, p: 62, pub: '中信出版社', pd: '2016-07', add: '2026-07-21', last: '12-04', st: 'reading', rate: 4, sz: '42.3 MB', notes: 44, drm: false },
    { t: ' ikke 人间失格', a: '太宰治', c: ['#3d5c76', '#1d2c3a'], cat: '小说', fmt: 'FB2', pg: 208, p: 100, pub: '译林出版社', pd: '2015-03', add: '2026-06-11', last: '11-28', st: 'done', rate: 4, sz: '820 KB', notes: 19, drm: false },
    { t: '算法图解', a: 'Aditya Bhargava', c: ['#4f7a4a', '#2b4528'], cat: '科技', fmt: 'EPUB', pg: 240, p: 26, pub: '人民邮电出版社', pd: '2017-03', add: '2026-11-18', last: '12-09', st: 'reading', rate: 3, sz: '6.7 MB', notes: 12, drm: false },
    { t: '中国大历史', a: '黄仁宇', c: ['#7d6ba8', '#443860'], cat: '历史', fmt: 'TXT', pg: 396, p: 0, pub: '生活·读书·新知', pd: '2014-09', add: '2026-12-08', last: '—', st: 'new', rate: 0, sz: '1.1 MB', notes: 0, drm: false },
    { t: '安静：内向性格的竞争力', a: '苏珊·凯恩', c: ['#b0835a', '#6b4c30'], cat: '人文', fmt: 'EPUB', pg: 312, p: 100, pub: '中信出版社', pd: '2012-11', add: '2026-05-30', last: '11-20', st: 'done', rate: 4, sz: '2.2 MB', notes: 26, drm: false },
    { t: '一九八四', a: '乔治·奥威尔', c: ['#8c3d3d', '#4a1f1f'], cat: '小说', fmt: 'EPUB', pg: 328, p: 88, pub: '上海译文出版社', pd: '2010-08', add: '2026-04-14', last: '12-02', st: 'reading', rate: 5, sz: '1.6 MB', notes: 41, drm: false }
  ];
  BOOKS[7].t = '人间失格';

  const ST_MAP = { reading: ['reading', '在读'], done: ['done', '已读完'], new: ['new', '未开始'], pause: ['pause', '搁置'] };

  /* ---------- 导航 ---------- */
  const screens = {};
  document.querySelectorAll('.screen').forEach(s => (screens[s.id] = s));
  function go(id) {
    if (!screens[id]) return;
    Object.values(screens).forEach(s => s.classList.remove('on'));
    screens[id].classList.add('on');
    document.querySelectorAll('.gallery-side .nav-i').forEach(n => n.classList.toggle('on', n.dataset.go === id));
    document.querySelector('.gallery-main').scrollTop = 0;
  }
  document.addEventListener('click', e => {
    const g = e.target.closest('[data-go]');
    if (g) { e.stopPropagation(); go(g.dataset.go); return; }
    const m = e.target.closest('[data-modal]');
    if (m) { e.stopPropagation(); openModal(m.dataset.modal); }
  });

  /* ---------- 外壳主题 ---------- */
  const APP_THEMES = [
    { id: 'warm', n: '暖纸', d: '默认 · 微黄中性', bg: '#faf8f4', ink: '#22201d', acc: '#b5643c' },
    { id: 'dark', n: '暗夜', d: '低照度环境', bg: '#1c1a18', ink: '#ece8e1', acc: '#ca7550' },
    { id: 'slate', n: '石板', d: '冷静灰蓝', bg: '#f7f9fa', ink: '#1e2328', acc: '#5d7f9e' },
    { id: 'midnight', n: '午夜', d: '深蓝紫 · 长时间工作', bg: '#14161f', ink: '#e7eaf2', acc: '#6f8cff' },
    { id: 'forest', n: '松墨', d: '低饱和绿', bg: '#f7f9f6', ink: '#1f2521', acc: '#4f7a63' },
    { id: 'sakura', n: '樱雪', d: '浅暖粉', bg: '#fdf8f9', ink: '#2a2225', acc: '#c0738c' }
  ];
  const ACCENTS = ['#b5643c', '#5d7f9e', '#4f7a63', '#c08a2e', '#c0738c', '#6b5b95', '#8c6a4a', '#3f7d78', '#a8484a', '#7d8791', '#8a9a3c', '#5b7a4a'];
  const READ_THEMES = [
    { id: 'paper', n: '纸白', d: '日光 · 高对比', bg: '#fbf9f4', ink: '#25221e', deco: '#ded6c6', acc: '#b5643c' },
    { id: 'sepia', n: '羊皮', d: '暖黄 · 最经典', bg: '#f3e6cd', ink: '#3d2f20', deco: '#e0cba6', acc: '#a8632f' },
    { id: 'eye', n: '护眼', d: '压低蓝光 · 长读', bg: '#dce8d6', ink: '#24301f', deco: '#c2d3b8', acc: '#4f7a4a' },
    { id: 'book', n: '真实书籍', d: '纸纤维质感', bg: '#efe6d4', ink: '#2e261c', deco: '#d8c9ae', acc: '#96612f' },
    { id: 'ink', n: '墨蓝', d: '暗色 · 柔和', bg: '#1b2330', ink: '#c8d6e5', deco: '#2c3849', acc: '#5b8dbf' },
    { id: 'night', n: '夜间', d: '深灰 · 不刺眼', bg: '#15171a', ink: '#c3c6cb', deco: '#2a2d33', acc: '#7d93c4' },
    { id: 'oled', n: 'OLED 纯黑', d: '省电 · 无漏光', bg: '#000000', ink: '#c9ccd1', deco: '#1c1c1c', acc: '#6b8dd6' },
    { id: 'coffee', n: '咖啡馆', d: '深棕暖调', bg: '#201914', ink: '#d6cabb', deco: '#332820', acc: '#b58a5a' }
  ];

  function renderAppThemes() {
    const box = document.getElementById('app-themes');
    if (!box) return;
    box.innerHTML = APP_THEMES.map(t => `
      <div class="theme-card${document.body.dataset.appTheme === t.id ? ' on' : ''}" data-app="${t.id}">
        <div class="tc-prev" style="background:${t.bg};color:${t.ink}">
          <i></i><i></i><i></i><i></i>
          <span class="tc-dot" style="background:${t.acc}"></span>
        </div>
        <div class="tc-foot"><div><b>${t.n}</b><span>${t.d}</span></div></div>
      </div>`).join('');
  }
  function renderAccents() {
    const box = document.getElementById('accent-sw');
    if (!box) return;
    const cur = getComputedStyle(document.body).getPropertyValue('--accent').trim();
    box.innerHTML = ACCENTS.map(c => `<span class="sw-c${c.toLowerCase() === cur.toLowerCase() ? ' on' : ''}" data-accent="${c}" style="background:${c}"></span>`).join('')
      + `<span class="sw-c add" title="自定义">+</span>`;
  }
  function renderReadThemes() {
    const box = document.getElementById('read-themes');
    if (!box) return;
    const cur = document.getElementById('rt-preview').dataset.readTheme;
    box.innerHTML = READ_THEMES.map(t => `
      <div class="rthumb${t.id === cur ? ' on' : ''}" data-read="${t.id}" style="background:linear-gradient(160deg,${t.bg},${t.deco});color:${t.ink}">
        <em style="color:${t.acc}">Aa</em><b>${t.n}</b>
      </div>`).join('');
  }

  document.addEventListener('click', e => {
    const a = e.target.closest('[data-app]');
    if (a) {
      document.body.dataset.appTheme = a.dataset.app;
      document.querySelectorAll('[data-app]').forEach(x => x.classList.toggle('on', x.dataset.app === a.dataset.app));
      document.querySelectorAll('.swatches [data-app]').forEach(x => x.classList.toggle('on', false));
      renderAppThemes(); renderAccents(); return;
    }
    const ac = e.target.closest('[data-accent]');
    if (ac) {
      document.body.style.setProperty('--accent', ac.dataset.accent);
      renderAccents(); renderAppThemes(); return;
    }
    const rt = e.target.closest('[data-read]');
    if (rt) {
      document.querySelectorAll('.reader-host').forEach(h => h.dataset.readTheme = rt.dataset.read);
      document.querySelectorAll('[data-pt]').forEach(b => b.classList.toggle('on', b.dataset.pt === rt.dataset.read));
      renderReadThemes(); return;
    }
    const tx = e.target.closest('[data-tex]');
    if (tx) {
      document.body.dataset.tex = tx.dataset.tex;
      document.querySelectorAll('#tex-grid .tex-c').forEach(x => x.classList.toggle('on', x === tx));
      return;
    }
    const pt = e.target.closest('[data-pt]');
    if (pt) {
      document.querySelectorAll('[data-pt]').forEach(b => b.classList.remove('on'));
      pt.classList.add('on');
      const pv = document.getElementById('rt-preview');
      if (pv) pv.dataset.readTheme = pt.dataset.pt;
      renderReadThemes(); return;
    }
  });

  /* ---------- 列表/封面渲染 ---------- */
  function coverInner(b, cls) {
    return `<div class="${cls}" style="--c1:${b.c[0]};--c2:${b.c[1]}">
      <span class="cfmt">${b.fmt}</span>
      <span class="ct">${b.t}</span>
      <span class="ca">${b.a}</span>
      ${b.p > 0 && b.p < 100 ? `<span class="cbadge">${b.p}%</span>` : ''}
      ${b.st === 'done' ? '<span class="cbadge">已读完</span>' : ''}
      <span class="cprog"><i style="width:${b.p}%"></i></span>
    </div>`;
  }
  function renderHome() {
    const g = document.getElementById('home-grid');
    if (g) g.innerHTML = BOOKS.slice(0, 6).map(b => `
      <div class="book" data-go="r-dual">
        <button class="book-menu" data-modal="info" title="图书信息">⋯</button>
        ${coverInner(b, 'cover')}
        <div class="book-meta"><h4>${b.t}</h4><p>${b.a}</p><div class="mp">读到 ${Math.round(b.pg * b.p / 100)} / ${b.pg} 页</div></div>
      </div>`).join('');
  }
  function renderLib() {
    const rows = document.getElementById('lib-rows');
    if (rows) rows.innerHTML = BOOKS.map((b, i) => `
      <div class="lt-row${i === 0 ? ' on' : ''}" data-go="r-dual">
        <span class="cell-n">${i + 1}</span>
        <div class="cell-t" style="display:flex;gap:10px;align-items:center">
          <span class="lt-thumb" style="--c1:${b.c[0]};--c2:${b.c[1]}"></span>
          <div>${b.t}<small>${b.a}${b.drm ? ' · <span style="color:#b83c3c">DRM</span>' : ''}</small></div>
        </div>
        <span class="cell-m">${b.cat}</span>
        <span class="fmt ${b.fmt.toLowerCase()}">${b.fmt}</span>
        <span class="cell-n">${b.pg}</span>
        <div class="pcell"><div class="pbar"><i style="width:${b.p}%"></i></div><span>${b.p}%</span></div>
        <span class="cell-m">${b.pub}<br><span style="color:var(--ink-4);font-size:10px">${b.pd}</span></span>
        <span class="cell-m">${b.add}<br><span style="color:var(--ink-4);font-size:10px">最近 ${b.last}</span></span>
        <div class="row-act" style="flex-direction:column;gap:3px;align-items:flex-end">
          <span class="st ${ST_MAP[b.st][0]}">${ST_MAP[b.st][1]}</span>
          <span style="font-size:9.5px;color:var(--ink-4)">${b.notes} 条笔记 · ${b.sz}</span>
        </div>
      </div>`).join('');

    const cv = document.getElementById('lib-covers');
    if (cv) cv.innerHTML = BOOKS.map(b => `
      <div class="book" data-go="r-dual">
        <button class="book-menu" data-modal="info" title="图书信息">⋯</button>
        ${coverInner(b, 'cover')}
        <div class="book-meta"><h4>${b.t}</h4><p>${b.a} · ${b.pg}页</p><div class="mp">${b.p === 100 ? '已读完' : b.p === 0 ? '未开始' : '读到 ' + b.p + '%'}</div></div>
      </div>`).join('');
  }
  function renderImport() {
    const box = document.getElementById('import-rows');
    if (!box) return;
    const items = [
      { n: '百年孤独.epub', s: '2.84 MB', st: 'ok', txt: '已识别 · 置信度 96%', d: 'OPF + 豆瓣' },
      { n: '人类简史.epub', s: '4.12 MB', st: 'ok', txt: '已识别 · 置信度 98%', d: '内嵌元数据完整' },
      { n: '置身事内.pdf', s: '18.6 MB', st: 'warn', txt: '部分缺失 · 缺 ISBN / 出版日期', d: 'PDF Info 仅含标题，待在线补全' },
      { n: 'The Art of Computer Programming, Vol.1.pdf', s: '42.3 MB', st: 'ok', txt: '已识别 · 置信度 92%', d: '目录层级 4 级，含索引' },
      { n: '雪山大地.mobi', s: '3.41 MB', st: 'ok', txt: '已识别 · 置信度 89%', d: 'EXTH 元数据' },
      { n: '庄子.txt', s: '1.06 MB', st: 'warn', txt: '编码 GB18030 → 已转 UTF-8', d: '按正则推断出 33 个章节' },
      { n: '2023年读书笔记合集（扫描件）.pdf', s: '128 MB', st: 'wait', txt: '正在 OCR 检测文本层…', d: '无文本层，将按图片页处理' },
      { n: '人間失格.fb2', s: '820 KB', st: 'ok', txt: '已识别 · 置信度 94%', d: 'FB2 description 完整' },
      { n: 'unnamed-book.epub', s: '1.94 MB', st: 'warn', txt: '元数据缺失 · 排队在线匹配', d: '文件名无法解析，已按首页文本检索' }
    ];
    box.innerHTML = items.map((r, i) => `
      <div class="imp-row">
        <div class="imp-ic">${r.st === 'ok' ? '<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="#4f7a63" stroke-width="3"><path d="M20 6 9 17l-5-5"/></svg>'
        : r.st === 'warn' ? '<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="#c08a2e" stroke-width="2.4"><path d="M12 4 2 20h20z"/><path d="M12 10v4M12 17h.01"/></svg>'
          : '<span class="spin"></span>'}</div>
        <div class="nm"><b>${r.n}</b><span>${r.d}</span></div>
        <span class="cell-m">${r.s}</span>
        <span class="st-txt ${r.st}">${r.txt}</span>
        <div style="display:flex;gap:2px;justify-content:flex-end">
          <button class="icon-btn" data-tip="编辑元数据" data-modal="info"><svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M4 20h4L20 8l-4-4L4 16z"/></svg></button>
          <button class="icon-btn" data-tip="${r.st === 'wait' ? '取消' : '重试'}"><svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M21 12a9 9 0 0 1-9 9 9 9 0 0 1-8-5"/><path d="M3 12a9 9 0 0 1 9-9 9 9 0 0 1 8 5"/><path d="M21 3v6h-6"/></svg></button>
        </div>
      </div>`).join('');
  }
  function renderHeat() {
    const h = document.getElementById('heat');
    if (!h) return;
    const v = [0, 1, 3, 2, 4, 1, 0, 2, 4, 3, 5, 2, 1, 0, 3, 4, 2, 5, 3, 1, 4, 2, 0, 1, 3, 5, 4, 2, 1, 3, 0, 2, 4, 5, 3, 1, 2, 4, 0, 3, 5, 2, 4, 1, 3, 0, 2, 4, 3, 5, 1, 2, 4, 0, 3, 5, 2, 1, 4, 3, 0, 2, 5, 4, 1, 3, 2, 0, 4, 5, 3, 1, 2, 4, 0, 3, 5, 2, 1, 4, 3, 0, 2, 5, 4, 1, 3, 2, 0, 4, 5, 3, 1, 2, 4, 0, 3, 5, 2, 1, 4, 3, 0, 2, 5, 4, 1, 3, 2, 0, 4, 5, 3, 1, 2, 4, 0, 3, 5, 2, 1, 4, 3, 0, 2, 5, 4, 1, 3, 2, 0, 4, 5, 3, 1, 2, 4, 0, 3, 5, 2, 1, 4, 3, 0, 2, 5, 4, 1, 3, 2, 0, 4, 5, 3, 1, 2, 4, 0, 3, 5, 2, 1, 4, 3, 0, 2, 5, 4, 1, 3, 2, 0, 4, 5, 3, 1, 2, 4, 0, 3, 5, 2, 1, 4, 3, 0, 2, 5, 4, 1, 3, 2, 0, 4, 5, 3, 1, 2, 4, 0, 3, 5, 2, 1, 4, 3, 0, 2, 5, 4, 1, 3, 2, 0, 4, 5, 3, 1, 2, 4, 0, 3, 5, 2, 1, 4, 3, 0, 2, 5, 4];
    h.innerHTML = v.slice(0, 126).map((n, i) => `<i style="background:${n === 0 ? 'var(--surface-3)' : `color-mix(in srgb,var(--accent) ${n * 20}%,var(--surface-3))`}" title="${n === 0 ? '未阅读' : n * 12 + ' 分钟'} · 第 ${Math.floor(i / 7) + 1} 周"></i>`).join('');
  }

  /* ---------- 视图切换 ---------- */
  function initViews() {
    const vb = document.getElementById('v-list'), vc = document.getElementById('v-cover');
    const lb = document.getElementById('view-list'), lc = document.getElementById('view-cover');
    if (vb) vb.onclick = () => { vb.classList.add('on'); vc.classList.remove('on'); lb.style.display = ''; lc.style.display = 'none'; };
    if (vc) vc.onclick = () => { vc.classList.add('on'); vb.classList.remove('on'); lc.style.display = ''; lb.style.display = 'none'; };
    const fp = document.getElementById('filter-panel');
    const fb = document.getElementById('btn-filter');
    if (fb && fp) fb.onclick = () => { fp.style.display = fp.style.display === 'none' ? '' : 'none'; fb.classList.toggle('on'); };
    document.querySelectorAll('#s-lib .lt-head .sortable').forEach(s => s.onclick = () => {
      document.querySelectorAll('#s-lib .lt-head .sortable').forEach(x => x.classList.remove('act'));
      s.classList.add('act');
    });
  }

  /* ---------- 阅读器：顶栏 / 侧栏 ---------- */
  function initReaders() {
    document.querySelectorAll('.reader-host').forEach(host => {
      const top = host.querySelector('.rd-top');
      const bot = host.querySelector('.rd-bot');
      const left = host.querySelector('.rd-left');
      const stage = host.querySelector('.rd-stage');
      if (!stage) return;

      function show() { top && top.classList.add('show'); bot && bot.classList.add('show'); }
      function hide() { if (!host.dataset.lock) { top && top.classList.remove('show'); bot && bot.classList.remove('show'); } }
      if (top || bot) {
        host.addEventListener('mousemove', e => {
          const r = host.getBoundingClientRect();
          if (e.clientY - r.top < 96) show(); else hide();
        });
        host.addEventListener('mouseleave', hide);
        host.addEventListener('click', e => {
          if (e.target.closest('.rd-top') || e.target.closest('.rd-bot') || e.target.closest('.rd-right')) return;
          if (top.classList.contains('show')) hide(); else show();
        });
      }

      // 左侧栏显隐
      const syncLeft = () => {
        if (!left) return;
        const hidden = left.classList.contains('hide');
        stage.classList.toggle('sb-open', !hidden);
        const btn = host.querySelector('[data-act="hide"]');
        if (btn) btn.classList.toggle('on', !hidden);
      };
      const tb = host.querySelector('[data-act="hide"]');
      if (tb) tb.onclick = () => { left.classList.toggle('hide'); syncLeft(); };
      host.querySelectorAll('[data-act="toc"]').forEach(b => b.onclick = () => { left.classList.remove('hide'); syncLeft(); show(); });
      syncLeft();

      // 右侧面板
      const right = host.querySelector('.rd-right');
      const openRight = (wide) => {
        if (!right) return null;
        right.classList.add('show');
        right.classList.toggle('wide', !!wide);
        stage.classList.toggle('rs-open-wide', !!wide);
        stage.classList.toggle('rs-open', !wide);
        return right;
      };
      const closeRight = () => { if (!right) return; right.classList.remove('show'); stage.classList.remove('rs-open', 'rs-open-wide'); };
      host.querySelectorAll('[data-act="set"],[data-act="theme"]').forEach(b => b.onclick = () => {
        const p = openRight(b.dataset.act === 'set');
        if (!p || !b.dataset.act) return;
        const tabs = p.querySelectorAll('.rp-tabs button');
        if (tabs.length) { tabs.forEach(t => t.classList.remove('on')); (tabs[b.dataset.act === 'set' ? 0 : 0]).classList.add('on'); }
        const h5 = p.querySelector('.rp-h h5'); if (h5) h5.textContent = b.dataset.act === 'set' ? '阅读设置' : '阅读主题';
      });
      host.querySelectorAll('.rd-top-btns [data-act="bm"],[data-act="note"],[data-act="word"]').forEach(b => b.onclick = () => {
        const p = openRight(); if (!p) return;
        const tabs = p.querySelectorAll('.rp-tabs button');
        const map = { bm: 1, note: 2, word: 3 };
        if (tabs.length) { tabs.forEach(t => t.classList.remove('on')); tabs[map[b.dataset.act]].classList.add('on'); }
      });
      const rc = host.querySelector('.rd-right .rd-ib');
      if (right) {
        const x = document.createElement('button');
        x.className = 'rd-ib'; x.dataset.tip = '关闭面板'; x.style.marginLeft = 'auto';
        x.innerHTML = '<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2"><path d="M18 6 6 18M6 6l12 12"/></svg>';
        x.onclick = closeRight;
        const h = right.querySelector('.rp-h'); if (h) h.appendChild(x);
        right.querySelectorAll('.rp-tabs button').forEach(t => t.onclick = () => {
          right.querySelectorAll('.rp-tabs button').forEach(y => y.classList.remove('on'));
          t.classList.add('on');
          const wide = t.textContent.includes('查找');
          right.classList.toggle('wide', wide);
          stage.classList.toggle('rs-open-wide', wide); stage.classList.toggle('rs-open', !wide);
        });
      }
      host.querySelectorAll('[data-act="voice"],[data-act="ai"],[data-act="trans"],[data-act="sync"]').forEach(b => b.onclick = () => {
        const labels = { voice: '语音朗读', ai: 'AI 助手', trans: '翻译', sync: '同步盘' };
        toast(`「${labels[b.dataset.act]}」为后续版本功能，交互骨架已定稿`);
      });

      // 章节 tooltip
      const scrub = host.querySelector('.rd-scrub');
      if (scrub) {
        const tip = document.createElement('div');
        tip.className = 'chap-tip'; host.appendChild(tip);
        const input = scrub.querySelector('input[type=range]');
        input.addEventListener('input', () => {
          const r = host.querySelector('.rd-scrub .pgn b');
          if (r) r.textContent = input.value;
          tip.textContent = input.value < 200 ? '第 6 章' : input.value < 280 ? '第 7 章 马孔多的雨' : input.value < 320 ? '第 8 章' : '第 9 章';
          tip.style.left = '50%'; tip.classList.add('show');
          pbarSync(host, input.value);
        });
        input.addEventListener('change', () => setTimeout(() => tip.classList.remove('show'), 600));
      }

      // 翻页按钮
      host.querySelectorAll('[data-nav]').forEach(b => b.onclick = () => {
        flip(host, b.dataset.nav);
      });

      // 目录点击
      host.querySelectorAll('.toc-i').forEach(t => t.onclick = () => {
        host.querySelectorAll('.toc-i').forEach(x => x.classList.remove('on'));
        t.classList.add('on');
        const tt = host.querySelector('.rd-tt h4');
        if (tt) tt.textContent = '百年孤独 · ' + t.querySelector('span').textContent;
        flip(host, 'next');
      });
    });
  }
  function pbarSync(host, v) {
    const max = 656;
    const pct = Math.round(v / max * 100);
    host.querySelectorAll('.rd-prog-mini .pbar i,.rd-bprog .pbar i').forEach(i => i.style.width = pct + '%');
    host.querySelectorAll('.rd-prog-mini span').forEach(s => s.textContent = pct + '% · ' + v + '/656 页');
    host.querySelectorAll('.rd-bprog .pl span').forEach((s, i) => s.textContent = i ? pct + '%' : v + '/656 页');
  }
  function flip(host, dir) {
    const p = host.querySelector('.rd-pages');
    if (!p) return;
    const cls = [...p.classList].find(c => c.startsWith('anim-'));
    if (cls) p.classList.remove(cls);
    void p.offsetWidth;
    p.classList.add(cls || 'anim-fade');
  }

  /* ---------- Toast ---------- */
  let toastTimer;
  function toast(msg) {
    let el = document.getElementById('toast');
    if (!el) {
      el = document.createElement('div'); el.id = 'toast';
      el.style.cssText = 'position:fixed;left:50%;bottom:34px;transform:translateX(-50%) translateY(14px);background:#2b2723;color:#f6f1e7;font-size:12.5px;padding:10px 18px;border-radius:22px;box-shadow:0 12px 34px -10px rgba(0,0,0,.55);z-index:999;opacity:0;transition:.26s cubic-bezier(.32,.72,0,1);font-family:system-ui;max-width:76vw;text-align:center';
      document.body.appendChild(el);
    }
    el.textContent = msg;
    requestAnimationFrame(() => { el.style.opacity = '1'; el.style.transform = 'translateX(-50%)'; });
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => { el.style.opacity = '0'; el.style.transform = 'translateX(-50%) translateY(14px)'; }, 2600);
  }

  /* ---------- 弹层 ---------- */
  function openModal() {
    closeModal();
    const host = document.querySelector('.screen.on .reader-host') || document.body;
    const m = document.createElement('div');
    m.className = 'modal'; m.id = 'modal';
    m.innerHTML = `<div class="modal-box" style="width:min(520px,92vw)">
      <div class="modal-h"><div class="rd-info-btn" style="width:26px;height:26px">i</div>
        <h4>功能占位</h4><button class="btn sm gho" data-close>关闭</button></div>
      <div class="modal-b">
        <p class="sub" style="margin-bottom:13px">这是设计套件中的<b>占位交互</b>。完整的图书信息编辑界面见左侧导航「04 元数据信息」，阅读器内浮层见「10 图书信息弹层」。</p>
        <div class="todo-row"><div class="ti"><svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><circle cx="12" cy="12" r="9"/><path d="M12 16v-4M12 8h.01"/></svg></div><b>查看 / 编辑元数据</b><span class="soon">→ 04 / 10</span></div>
        <div class="todo-row"><div class="ti"><svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M21 12a9 9 0 0 1-9 9 9 9 0 0 1-8-5"/><path d="M3 12a9 9 0 0 1 9-9 9 9 0 0 1 8 5"/></svg></div><b>在线获取（多源聚合）</b><span class="soon">→ 04</span></div>
        <div class="todo-row"><div class="ti"><svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M4 19.5A2.5 2.5 0 0 1 6.5 17H20"/><path d="M6.5 2H20v20H6.5A2.5 2.5 0 0 1 4 19.5v-15A2.5 2.5 0 0 1 6.5 2z"/></svg></div><b>更换封面</b><span class="soon">占位</span></div>
      </div>
      <div class="modal-f"><button class="btn" data-close>取消</button><button class="btn pri" data-close>知道了</button></div>
    </div>`;
    document.body.appendChild(m);
    if (host !== document.body) m.style.position = 'absolute';
    m.addEventListener('click', e => { if (e.target === m || e.target.closest('[data-close]')) closeModal(); });
  }
  function closeModal() { const m = document.getElementById('modal'); if (m) m.remove(); }
  document.addEventListener('keydown', e => { if (e.key === 'Escape') closeModal(); });

  /* ---------- 阅读设置实时预览 ---------- */
  function initReadSettings() {
    const page = document.getElementById('prev-page');
    if (!page) return;
    const host = page.closest('.reader-host');
    const set = (k, v) => host.style.setProperty(k, v);
    const bind = (id, fn, fmt) => {
      const r = document.getElementById(id); if (!r) return;
      const out = document.getElementById('v-' + id.split('-')[1]);
      const run = () => { const val = fn(r.value); if (out) out.textContent = fmt ? fmt(r.value, val) : val; };
      r.addEventListener('input', run); run();
    };
    const W = ['Thin', 'ExtraLight', 'Light', 'Regular', 'Medium', 'Semibold', 'Bold', 'ExtraBold', 'Black'];
    const WM = [100, 200, 300, 400, 500, 600, 700, 800, 900];
    let lh = 1.75, pg = 0.42;
    const applyPg = () => page.querySelectorAll('p').forEach(el => { if (!el.classList.contains('drop')) el.style.marginBottom = 'calc(var(--lh-base) * ' + pg + 'em)'; });
    const sl = (id, fn) => { const r = document.getElementById(id); if (r) r.addEventListener('input', fn); };
    sl('r-fs', e => { set('--fs-base', e.target.value + 'px'); document.getElementById('v-fs').textContent = e.target.value + ' px'; });
    sl('r-lh', e => { lh = e.target.value / 10; set('--lh-base', lh); document.getElementById('v-lh').textContent = lh.toFixed(2); applyPg(); });
    sl('r-tr', e => { set('--tracking', e.target.value / 10 + 'px'); document.getElementById('v-tr').textContent = (e.target.value / 10) + ' px'; });
    sl('r-wt', e => { const i = +e.target.value - 1; set('--weight', WM[i]); document.getElementById('v-wt').textContent = W[i] + ' ' + WM[i]; });
    sl('r-pg', e => { pg = e.target.value / 10; applyPg(); document.getElementById('v-pg').textContent = pg.toFixed(2) + ' em'; });
    // 初值
    (function init() {
      const g = id => document.getElementById(id);
      set('--fs-base', g('r-fs').value + 'px'); set('--lh-base', g('r-lh').value / 10);
      set('--tracking', g('r-tr').value / 10 + 'px'); set('--weight', WM[g('r-wt').value - 1]);
      pg = g('r-pg').value / 10; applyPg();
    })();
    document.querySelectorAll('[data-align]').forEach(b => b.onclick = () => {
      document.querySelectorAll('[data-align]').forEach(x => x.classList.remove('on'));
      b.classList.add('on'); set('--align', b.dataset.align);
    });
    document.querySelectorAll('[data-indent]').forEach(b => b.onclick = () => {
      document.querySelectorAll('[data-indent]').forEach(x => x.classList.remove('on'));
      b.classList.add('on'); set('--indent', b.dataset.indent);
    });
    const FM = { serif: '"Songti SC","Source Han Serif SC","Noto Serif SC",Georgia,serif', kai: '"LXGW WenKai","Kaiti SC",STKaiti,serif', sans: '"PingFang SC","Microsoft YaHei",system-ui,sans-serif', sans2: '"Sarasa Gothic","Inter",system-ui,sans-serif', serif2: 'Georgia,"Times New Roman",serif' };
    const fs = document.getElementById('font-sel');
    if (fs) fs.onchange = () => { host.style.fontFamily = FM[fs.value] || ''; };
  }

  /* ---------- 拖放反馈 ---------- */
  function initDrop() {
    const d = document.getElementById('drop'); if (!d) return;
    ['dragenter', 'dragover'].forEach(ev => d.addEventListener(ev, e => { e.preventDefault(); d.classList.add('drag'); }));
    ['dragleave', 'drop'].forEach(ev => d.addEventListener(ev, e => { e.preventDefault(); d.classList.remove('drag'); }));
    d.addEventListener('drop', () => toast('已加入导入队列（此处为 UI 演示，未真正读取文件）'));
  }

  /* ---------- 开关通用 ---------- */
  function initSwitches() {
    document.querySelectorAll('.sw:not(.rp-sw)').forEach(s => {
      if (s.dataset.bound) return; s.dataset.bound = '1';
      s.addEventListener('click', () => s.classList.toggle('on'));
    });
    document.querySelectorAll('.rp-sw').forEach(s => {
      if (s.dataset.bound) return; s.dataset.bound = '1';
      s.addEventListener('click', () => s.classList.toggle('on'));
    });
    document.querySelectorAll('.chip:not([data-app]):not([data-read])').forEach(c => {
      if (c.dataset.bound) return; c.dataset.bound = '1';
      c.addEventListener('click', () => c.classList.toggle('on'));
    });
    document.querySelectorAll('.opt').forEach(o => {
      if (o.dataset.bound) return; o.dataset.bound = '1';
      o.addEventListener('click', () => {
        const sib = o.parentElement;
        if (sib.classList.contains('pick') || sib.classList.contains('mini-grid')) sib.querySelectorAll('.opt,.mg').forEach(x => x.classList.remove('on'));
        o.classList.add('on');
      });
    });
    document.querySelectorAll('.mg').forEach(o => {
      if (o.dataset.bound) return; o.dataset.bound = '1';
      o.addEventListener('click', () => { o.parentElement.querySelectorAll('.mg').forEach(x => x.classList.remove('on')); o.classList.add('on'); });
    });
    document.querySelectorAll('.seg').forEach(seg => {
      seg.querySelectorAll('button').forEach(b => {
        if (b.dataset.bound) return; b.dataset.bound = '1';
        b.addEventListener('click', () => { seg.querySelectorAll('button').forEach(x => x.classList.remove('on')); b.classList.add('on'); });
      });
    });
    const fs = document.getElementById('follow-sys');
    if (fs) fs.addEventListener('click', () => toast('跟随系统：将按系统深色模式自动切换外壳主题'));
  }

  /* ---------- 悬浮提示（原生 title 风格已够用，跳过） ---------- */

  /* ---------- init ---------- */
  renderAppThemes(); renderAccents(); renderReadThemes();
  renderHome(); renderLib(); renderImport(); renderHeat();
  initViews(); initReaders(); initReadSettings(); initDrop(); initSwitches();
})();
