
// 通用：生成封面网格数据
const TITLES=[["三体全集","刘慈欣","s2",62],["银河帝国","阿西莫夫","",100],["人类简史","赫拉利","s3",20],["活着","余华","s4",0],["百年孤独","马尔克斯","s5",45],["1984","奥威尔","",88],["红楼梦","曹雪芹","s3",12],["The Pragmatic Programmer","Hunt & Thomas","s2",0],["置身事内","兰小欢","s4",76],["枪炮、病菌与钢铁","戴蒙德","",5],["额尔古纳河右岸","迟子建","s5",0],["置身事内","兰小欢","s4",30],["设计心理学","诺曼","s2",0],["思考，快与慢","卡尼曼","s3",55],["万历十五年","黄仁宇","s4",0],["Sleep","Walker","",0],["禅与摩托","波西格","s5",100],["三体2 黑暗森林","刘慈欣","s2",0]];
function cards(n){let h='';for(let i=0;i<n;i++){const t=TITLES[i%TITLES.length];h+=`<div class="cardb"><div class="cover ${t[2]}">${t[0]}<div class="prog"><i style="width:${t[3]}%"></i></div></div><div class="t">${t[0]}</div><div class="a">${t[1]}</div></div>`}return h}
['gridA','gridB','gridC','gridD'].forEach(id=>{const e=document.getElementById(id);if(e)e.innerHTML=cards(id==='gridB'?8:id==='gridD'?9:18)});
// v4: 分页条后自动补 2:3 统一封面说明
const f=document.getElementById('flow');if(f){f.innerHTML='<div class="fltrack">'+TITLES.slice(0,9).map((t,i)=>`<div class="flc ${t[2]} ${i===3?'on':''}"><div>${t[0]}</div></div>`).join('')+'</div>'}

// v4: 为外壳内网格补页码条
document.querySelectorAll('[data-pager]').forEach(e=>{const t=e.dataset.pager;const wrap=document.getElementById(t);if(!wrap||wrap.dataset.paged)return;wrap.dataset.paged='1';
 const total=+wrap.dataset.total||267;const span=document.createElement('div');span.style.cssText='display:flex;justify-content:flex-end;align-items:center;gap:6px;padding:10px 0;font-size:12px;color:#6b7280';
 span.innerHTML=`共 ${total} 本 · 分 ${Math.ceil(total/60)} 批加载（每批 60）<button class="btn sm">加载下一批</button><span class="hint">滚动到底自动加载；首屏只渲染 60 张卡片（P-1）</span>`;
 wrap.after(span);});

// v4: 左栏主导航统一补口（在既有左栏顶部插入，不改原有子项；重复进入不重复插入）
document.querySelectorAll('.side').forEach(side=>{
  if(side.dataset.nav)return; side.dataset.nav='1';
  const cur=(document.body.dataset.page||'');
  const items=[['全部书籍','📚',''],['收藏','⭐',''],['在读','📖',''],['最近添加','🕘',''],['待整理','🧹',''],['我的笔记','✍','notes.html'],['书签','🔖',''],['阅读统计','📊','stats.html'],['回收站','🗑','']];
  const nav=document.createElement('div');
  nav.innerHTML='<div class="hint" style="padding:4px 10px">v4 主导航（笔记 / 统计已提至一级）</div>'+items.map(([t,i,href],k)=>`<a class="${k===0?'on':''}" ${href?`onclick="location.href='${href}'"`:''} style="cursor:pointer">${i} ${t}</a>`).join('');
  side.insertBefore(nav,side.firstChild);
});
// v4: Calibre 式多格式条目示意（dup.html 等页面表格中 .fmtgroup 元素自动标注）
document.querySelectorAll('[data-fmtgroup]').forEach(e=>{e.insertAdjacentHTML('beforeend',' <span class="tag b">EPUB</span><span class="tag">PDF</span><span class="tag">AZW3</span>')});
