
// 通用：生成封面网格数据
const TITLES=[["三体全集","刘慈欣","s2",62],["银河帝国","阿西莫夫","",100],["人类简史","赫拉利","s3",20],["活着","余华","s4",0],["百年孤独","马尔克斯","s5",45],["1984","奥威尔","",88],["红楼梦","曹雪芹","s3",12],["The Pragmatic Programmer","Hunt & Thomas","s2",0],["置身事内","兰小欢","s4",76],["枪炮、病菌与钢铁","戴蒙德","",5],["额尔古纳河右岸","迟子建","s5",0],["置身事内","兰小欢","s4",30],["设计心理学","诺曼","s2",0],["思考，快与慢","卡尼曼","s3",55],["万历十五年","黄仁宇","s4",0],["Sleep","Walker","",0],["禅与摩托","波西格","s5",100],["三体2 黑暗森林","刘慈欣","s2",0]];
function cards(n){let h='';for(let i=0;i<n;i++){const t=TITLES[i%TITLES.length];h+=`<div class="cardb"><div class="cover ${t[2]}">${t[0]}<div class="prog"><i style="width:${t[3]}%"></i></div></div><div class="t">${t[0]}</div><div class="a">${t[1]}</div></div>`}return h}
['gridA','gridB','gridC','gridD'].forEach(id=>{const e=document.getElementById(id);if(e)e.innerHTML=cards(id==='gridB'?8:id==='gridD'?9:18)});
const f=document.getElementById('flow');if(f){f.innerHTML='<div class="fltrack">'+TITLES.slice(0,9).map((t,i)=>`<div class="flc ${t[2]} ${i===3?'on':''}"><div>${t[0]}</div></div>`).join('')+'</div>'}
