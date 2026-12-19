// 书格 BookShelf · 导入暂存区（0.2.6）
//
// 导入单文件/多文件/剪贴板后先进入这里：展示识别元数据与置信度，支持行内编辑，
// 逐行或批量决定「复制入库 / 移动入库 / 跳过」，commit 时走后端已有 import_file 管线。
// 只做前端交互编排，解析全在后端 import_stage_preview / import_stage_commit。

import { invoke, $ } from "./ipc.js";
import { sizeText } from "./format.js";

let rows = [];
let bulkAction = "copy";
let lastOnDone = null;

const SOURCE_LABEL = {
  embedded: "内嵌元数据",
  filename: "文件名推断",
  "copyright-page": "CIP 版权页",
  network: "网络匹配",
  manual: "手工",
  "未识别": "未识别",
};

function fmtOf(item) {
  return String(item.format || "txt").toLowerCase();
}

function renderRow(item) {
  const row = document.createElement("div");
  row.className = "stage-row" + (item.low_confidence ? " low" : "");
  row.dataset.id = item.id;

  // 0.2.8：格式渐变色块 + 书名占位封面
  const ph = document.createElement("div");
  ph.className = "stage-ph";
  ph.dataset.fmt = fmtOf(item);
  const fmtTag = document.createElement("b");
  fmtTag.textContent = fmtOf(item).toUpperCase();
  const coverTitle = document.createElement("span");
  coverTitle.textContent = item.title || "未命名";
  ph.append(fmtTag, coverTitle);
  row.appendChild(ph);

  const titleCell = document.createElement("div");
  titleCell.className = "stage-cell";
  const title = document.createElement("input");
  title.type = "text";
  title.value = item.title || "";
  title.title = "书名（可编辑）";
  titleCell.appendChild(title);
  row.appendChild(titleCell);

  const authorCell = document.createElement("div");
  authorCell.className = "stage-cell";
  const author = document.createElement("input");
  author.type = "text";
  author.value = item.author || "";
  author.title = "作者（可编辑）";
  authorCell.appendChild(author);
  row.appendChild(authorCell);

  const fmt = document.createElement("div");
  fmt.className = "stage-meta";
  const fmtName = document.createElement("b");
  fmtName.textContent = fmtOf(item).toUpperCase();
  const fmtSize = document.createElement("span");
  fmtSize.className = "src";
  fmtSize.textContent = sizeText(item.size);
  fmt.append(fmtName, fmtSize);
  row.appendChild(fmt);

  const src = document.createElement("div");
  src.className = "stage-meta";
  const label = SOURCE_LABEL[item.source] || item.source || "未识别";
  const srcLabel = document.createElement("span");
  srcLabel.textContent = label;
  const conf = document.createElement("span");
  const low = !!item.low_confidence;
  conf.className = "conf" + (low ? " low" : "");
  conf.textContent = low
    ? `低置信度 · ${Math.round(item.confidence || 0)}%`
    : `置信度 ${Math.round(item.confidence || 0)}%`;
  src.append(srcLabel, conf);
  row.appendChild(src);

  const act = document.createElement("div");
  act.className = "stage-row-act";
  // 1.5.1：「移动入库」会移走原文件，按钮明示并用 title 解释，避免误点后找不到源文件。
  const actMap = [
    ["copy", "复制", "复制文件到书库，原文件保留"],
    ["move", "移动", "移走原文件到书库（同卷改名 / 跨卷复制后删除，全文校验失败会保留原文件）"],
    ["skip", "跳过", "不入库、不改动原文件"],
  ];
  for (const [value, label, tip] of actMap) {
    const btn = document.createElement("button");
    btn.textContent = label;
    btn.dataset.act = value;
    btn.title = tip;
    if (value === item.action) btn.classList.add("on");
    btn.onclick = () => {
      item.action = value;
      act.querySelectorAll("button").forEach((b) => b.classList.toggle("on", b.dataset.act === value));
      updateHint();
    };
    act.appendChild(btn);
  }
  row.appendChild(act);

  title.oninput = () => (item.title = title.value);
  author.oninput = () => (item.author = author.value);
  return row;
}

function render() {
  const host = $("stageList");
  if (!host) return;
  host.replaceChildren();
  const head = document.createElement("div");
  head.className = "stage-row head";
  for (const h of ["封面", "书名", "作者", "格式/大小", "识别来源", "处置"]) {
    const c = document.createElement("span");
    c.textContent = h;
    head.appendChild(c);
  }
  host.appendChild(head);
  if (!rows.length) {
    const empty = document.createElement("div");
    empty.className = "stage-empty";
    empty.textContent = "暂存区是空的";
    host.appendChild(empty);
  } else {
    for (const item of rows) host.appendChild(renderRow(item));
  }
  const count = $("stageCount");
  if (count) count.textContent = `${rows.length} 本`;
  updateHint();
}

function setAll(action) {
  bulkAction = action;
  for (const item of rows) {
    item.action = action;
  }
  render();
  updateHint();
}

// 1.5.1：暂存区常驻提示随处置变化；一旦有「移动」行，明确告知会移走原文件。
function updateHint() {
  const hint = $("stageHint");
  const cnt = $("stageBulkCount");
  const tally = { copy: 0, move: 0, skip: 0 };
  for (const r of rows) {
    const a = r.action || bulkAction;
    if (tally[a] != null) tally[a]++;
  }
  if (cnt) cnt.textContent = `共 ${rows.length} 本 · 复制 ${tally.copy} · 移动 ${tally.move} · 跳过 ${tally.skip}`;
  if (!hint) return;
  const moves = tally.move;
  if (moves > 0) {
    hint.textContent = `其中 ${moves} 本选了「移动入库」：将从原位置移走文件（同卷改名 / 跨卷复制+校验后删除），全文校验失败会保留原文件`;
    hint.classList.add("warn");
  } else {
    hint.textContent = "低置信度行标橙，可直接改书名/作者后再入库；复制入库保留原文件，跳过不动原文件";
    hint.classList.remove("warn");
  }
}

function close() {
  $("stageModal")?.classList.remove("on");
}

async function commit(onDone, opts = {}) {
  const modal = $("stageModal");
  if (!modal || !rows.length) return;
  const payload = rows.map((r) => ({
    id: r.id,
    path: r.path,
    action: r.action || bulkAction,
    title: r.title || "",
    author: r.author || "",
  }));
  // 1.5.1：移动入库会移走原文件，提交前二次确认（复制/跳过不打扰）。
  const moveCount = payload.filter((r) => r.action === "move").length;
  if (moveCount > 0 && !opts.skipConfirm &&
      !window.confirm(`其中 ${moveCount} 本为「移动入库」，原文件会从当前位置移走（校验失败则保留）。确认继续？`)) {
    return;
  }
  const btn = $("stageCommit");
  if (btn) btn.disabled = true;
  try {
    const results = await invoke("import_stage_commit", { items: payload, mode: bulkAction });
    const ok = Array.isArray(results) ? results.filter((r) => r && r.key).length : 0;
    close();
    if (onDone) onDone(ok, results || []);
  } catch (e) {
    alert("入库失败：" + e);
  } finally {
    if (btn) btn.disabled = false;
  }
}

// 关闭 / 批量动作绑定（modal 常驻 DOM，只绑定一次）
function bindControls() {
  $("stageClose")?.addEventListener("click", close);
  $("stageCancel")?.addEventListener("click", close);
  $("stageAllCopy")?.addEventListener("click", () => setAll("copy"));
  $("stageAllSkip")?.addEventListener("click", () => setAll("skip"));
  $("stageAllQuick")?.addEventListener("click", () => setAll("copy"));
  // 0.2.8：全部移动入库 —— 二次确认后复用现有真移动语义（同卷 rename / 跨卷 copy+校验+删源 / 失败回滚）
  $("stageAllMove")?.addEventListener("click", () => {
    if (!rows.length) return;
    if (!window.confirm(`将把 ${rows.length} 本全部「移动入库」：原文件会从当前位置移走（同卷改名 / 跨卷复制+校验后删除，校验失败会保留原文件）。确认继续？`)) return;
    setAll("move");
    commit(lastOnDone, { skipConfirm: true });
  });
  $("stageModal")?.addEventListener("click", (ev) => {
    if (ev.target === $("stageModal")) close();
  });
}
bindControls();

/**
 * 打开暂存区：paths 为文件或文件夹的绝对路径数组。
 * 1.5.2：所有入口（单文件 / 多文件 / 文件夹 / 剪贴板 / 拖拽）都先经后端
 * import_stage_expand_paths 展开（文件夹递归、过滤扩展名），再统一预览。
 */
export async function openImportStage(paths, onDone) {
  if (!Array.isArray(paths) || !paths.length) return;
  lastOnDone = onDone;
  const modal = $("stageModal");
  if (!modal) return;
  let expanded;
  try {
    expanded = await invoke("import_stage_expand_paths", { paths });
  } catch (e) {
    alert("展开路径失败：" + e);
    return;
  }
  if (!Array.isArray(expanded) || !expanded.length) {
    alert("没有找到可导入的电子书（文件夹内仅识别受支持的格式）");
    return;
  }
  try {
    const items = await invoke("import_stage_preview", { paths: expanded });
    rows = (items || []).map((it) => ({ ...it, action: "copy" }));
  } catch (e) {
    alert("预览失败：" + e);
    return;
  }
  bulkAction = "copy";
  render();
  modal.classList.add("on");
  $("stageCommit").onclick = () => commit(onDone);
}
