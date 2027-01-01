// 书格 BookShelf · 导入暂存区（0.2.10）
//
// 所有导入入口（文件夹 / 文件 / 剪贴板 / 拖拽）先进入这里：
// 1) 后端轻量扫描（只枚举路径 + stat + 文件名推断，不读 OPF、不取封面）→ 立即弹窗；
// 2) 弹窗打开后再分批调用 extract_import_metadata_batch 补齐内嵌元数据；
// 3) 行内编辑 + 批量/逐行处置，最后分批 import_staging_items 入库。
// 解析与入库全在后端，本文件只做状态机与 DOM 编排。

import { invoke, $ } from "./ipc.js";
import { sizeText } from "./format.js";

const BATCH_ENRICH = 24;
const BATCH_IMPORT = 16;
const LOW_CONF = 60;

const state = {
  phase: "idle", // idle | scanning_light | staging_open_enriching | ready | importing | done
  rows: [],
  batchAction: null, // "copy" | "move" | "skip" | null
  progress: { total: 0, parsed: 0, imported: 0, skipped: 0, failed: 0 },
  importing: false,
  cancelled: false,
};
let lastOnDone = null;

const SOURCE_LABEL = {
  embedded: "内嵌元数据",
  filename: "文件名推断",
  "copyright-page": "CIP 版权页",
  network: "网络匹配",
  manual: "手工",
  "文件名推断": "文件名推断",
  待解析: "待解析",
  未识别: "未识别",
};

function fmtOf(row) {
  return String(row.format || "txt").toLowerCase();
}

function stripExt(name) {
  const i = String(name).lastIndexOf(".");
  return i > 0 ? String(name).slice(0, i) : String(name);
}

function setHint(text, warn) {
  const hint = $("stageHint");
  if (!hint) return;
  hint.textContent = text;
  hint.classList.toggle("warn", !!warn);
}

function statusText(s) {
  switch (s) {
    case "pending":
      return "待解析";
    case "enriching":
      return "解析中…";
    case "parsed":
      return "";
    case "importing":
      return "入库中…";
    case "imported":
      return "已入库";
    case "skipped":
      return "已跳过";
    case "failed":
      return "失败";
    default:
      return "";
  }
}

function headerStatus() {
  const count = $("stageCount");
  if (count) count.textContent = `${state.rows.length} 本`;
  const prog = $("stageProgress");
  if (!prog) return;
  if (state.phase === "staging_open_enriching") {
    prog.textContent = `· 解析中 ${state.progress.parsed}/${state.progress.total}`;
  } else if (state.phase === "importing") {
    const done = state.progress.imported + state.progress.skipped + state.progress.failed;
    prog.textContent = `· 入库中 ${done}/${state.progress.total}`;
  } else if (state.phase === "done") {
    prog.textContent = `· 完成 ${state.progress.imported} 成功 · ${state.progress.skipped} 跳过 · ${state.progress.failed} 失败`;
  } else {
    prog.textContent = "";
  }
}

function updateTally() {
  const cnt = $("stageBulkCount");
  const tally = { copy: 0, move: 0, skip: 0 };
  for (const r of state.rows) {
    const a = r.action || "copy";
    if (tally[a] != null) tally[a]++;
  }
  if (cnt) {
    cnt.textContent = `共 ${state.rows.length} 本 · 复制 ${tally.copy} · 移动 ${tally.move} · 跳过 ${tally.skip}`;
  }
}

function updateHint() {
  const hint = $("stageHint");
  if (!hint) return;
  const moves = state.rows.filter((r) => r.action === "move").length;
  if (moves > 0) {
    setHint(
      `其中 ${moves} 本选了「移动入库」：将从原位置移走文件（同卷改名 / 跨卷复制+校验后删除），全文校验失败会保留原文件`,
      true,
    );
  } else {
    setHint("低置信度行标橙，可直接改书名/作者后再入库；复制入库保留原文件，跳过不动原文件", false);
  }
}

// 构建一行 DOM；把关键节点引用挂到 row.refs，供解析/入库阶段原位补丁，不打断输入。
function renderRow(row) {
  const el = document.createElement("div");
  el.className = "stage-row";
  el.dataset.id = row.id;

  const ph = document.createElement("div");
  ph.className = "stage-ph";
  ph.dataset.fmt = fmtOf(row);
  const fmtTag = document.createElement("b");
  fmtTag.textContent = fmtOf(row).toUpperCase();
  const coverTitle = document.createElement("span");
  coverTitle.className = "ph-title";
  coverTitle.textContent = row.title || "未命名";
  ph.append(fmtTag, coverTitle);
  el.appendChild(ph);

  const titleCell = document.createElement("div");
  titleCell.className = "stage-cell";
  const titleInput = document.createElement("input");
  titleInput.type = "text";
  titleInput.value = row.title || "";
  titleInput.title = "书名（可编辑）";
  titleInput.oninput = () => {
    row.title = titleInput.value;
    row.edited = true;
  };
  titleCell.appendChild(titleInput);
  el.appendChild(titleCell);

  const authorCell = document.createElement("div");
  authorCell.className = "stage-cell";
  const authorInput = document.createElement("input");
  authorInput.type = "text";
  authorInput.value = row.author || "";
  authorInput.title = "作者（可编辑）";
  authorInput.oninput = () => {
    row.author = authorInput.value;
    row.edited = true;
  };
  authorCell.appendChild(authorInput);
  el.appendChild(authorCell);

  const fmt = document.createElement("div");
  fmt.className = "stage-meta";
  const fmtName = document.createElement("b");
  fmtName.textContent = fmtOf(row).toUpperCase();
  const fmtSize = document.createElement("span");
  fmtSize.className = "src";
  fmtSize.textContent = sizeText(row.size);
  fmt.append(fmtName, fmtSize);
  el.appendChild(fmt);

  const src = document.createElement("div");
  src.className = "stage-meta";
  const srcLabel = document.createElement("span");
  srcLabel.className = "src-label";
  const conf = document.createElement("span");
  conf.className = "conf";
  const stat = document.createElement("span");
  stat.className = "row-status";
  src.append(srcLabel, conf, stat);
  el.appendChild(src);

  const act = document.createElement("div");
  act.className = "stage-row-act";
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
    btn.classList.toggle("on", row.action === value);
    btn.onclick = () => {
      if (state.importing) return;
      row.action = value;
      clearBatchSelection();
      act.querySelectorAll("button").forEach((b) => b.classList.toggle("on", b.dataset.act === value));
      updateTally();
      updateHint();
    };
    act.appendChild(btn);
  }
  el.appendChild(act);

  row.refs = { el, coverTitle, srcLabel, conf, stat, titleInput, authorInput, act };
  patchRowMeta(row);
  return el;
}

// 原位补丁一行：来源/置信度/状态/低置信样式/封面占位；输入值仅在用户未编辑时回填。
function patchRowMeta(row) {
  const r = row.refs;
  if (!r) return;
  const low = !!row.low;
  r.el.classList.toggle("low", low);
  r.coverTitle.textContent = row.title || "未命名";
  r.srcLabel.textContent = SOURCE_LABEL[row.source] || row.source || "待解析";
  const c = Math.round(Number(row.confidence) || 0);
  r.conf.className = "conf" + (low ? " low" : "");
  r.conf.textContent = low ? `低置信度 · ${c}%` : `置信度 ${c}%`;
  r.stat.textContent = statusText(row.status);
  r.stat.className = "row-status " + (row.status || "pending");
  if (!row.edited) {
    if (r.titleInput !== document.activeElement) r.titleInput.value = row.title || "";
    if (r.authorInput !== document.activeElement) r.authorInput.value = row.author || "";
  }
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
  if (!state.rows.length) {
    const empty = document.createElement("div");
    empty.className = "stage-empty";
    empty.textContent = "暂存区是空的";
    host.appendChild(empty);
  } else {
    for (const r of state.rows) host.appendChild(renderRow(r));
  }
  headerStatus();
  updateTally();
  updateHint();
}

function updateBatchSelected() {
  const map = {
    stageAllCopy: "copy",
    stageAllMove: "move",
    stageAllSkip: "skip",
  };
  for (const [id, act] of Object.entries(map)) {
    const b = $(id);
    if (b) b.classList.toggle("on", state.batchAction === act);
  }
}

function clearBatchSelection() {
  state.batchAction = null;
  updateBatchSelected();
}

function setBatchAction(action) {
  if (state.importing) return;
  state.batchAction = action;
  for (const r of state.rows) r.action = action;
  for (const r of state.rows) {
    if (!r.refs) continue;
    r.refs.act.querySelectorAll("button").forEach((b) => b.classList.toggle("on", b.dataset.act === action));
  }
  updateBatchSelected();
  updateTally();
  updateHint();
}

// 解析阶段只锁「执行」按钮（提交/先入库），批量选择按钮仍可点。
function setCommitButtonsDisabled(disabled) {
  const commit = $("stageCommit");
  const quick = $("stageAllQuick");
  if (commit) commit.disabled = disabled;
  if (quick) quick.disabled = disabled;
}

function setImportButtonsDisabled(disabled) {
  for (const id of ["stageCommit", "stageAllQuick", "stageAllCopy", "stageAllMove", "stageAllSkip"]) {
    const b = $(id);
    if (b) b.disabled = disabled;
  }
}

function close() {
  $("stageModal")?.classList.remove("on");
}

async function enrichStagingInBatches() {
  const pending = state.rows.filter((r) => r.status === "pending");
  for (let i = 0; i < pending.length; i += BATCH_ENRICH) {
    if (state.cancelled || state.phase !== "staging_open_enriching") break;
    const batch = pending.slice(i, i + BATCH_ENRICH);
    for (const r of batch) {
      r.status = "enriching";
      patchRowMeta(r);
    }
    headerStatus();
    let metas = [];
    try {
      metas = await invoke("extract_import_metadata_batch", { paths: batch.map((r) => r.path) });
    } catch (e) {
      for (const r of batch) {
        r.status = "parsed";
        r.error = String(e);
      }
      metas = [];
    }
    const byPath = new Map((metas || []).map((m) => [m.path, m]));
    for (const r of batch) {
      const meta = byPath.get(r.path);
      if (meta) {
        if (!r.edited) {
          if (meta.title) r.title = meta.title;
          if (meta.author) r.author = meta.author;
        }
        r.source = meta.source || r.source;
        r.confidence = meta.confidence ?? r.confidence;
        // 0.2.10：版权页补全的扩展字段（译者/出版社/出版日期/ISBN/简介），
        // 暂存区当前不逐行展示，但保留在 row 上，供后续 UI 批次接入「出版信息」列。
        if (meta.translator) r.translator = meta.translator;
        if (meta.publisher) r.publisher = meta.publisher;
        if (meta.publish_date) r.publish_date = meta.publish_date;
        if (meta.isbn) r.isbn = meta.isbn;
        if (meta.description) r.description = meta.description;
        r.low = (meta.confidence ?? 0) < LOW_CONF || !r.title || !r.author;
      }
      r.status = "parsed";
      patchRowMeta(r);
    }
    state.progress.parsed += batch.length;
    headerStatus();
    updateTally();
    await new Promise((res) => setTimeout(res, 0)); // 让出主线程
  }
  if (state.phase === "staging_open_enriching") {
    state.phase = "ready";
    headerStatus();
    setCommitButtonsDisabled(false);
  }
}

async function runRowWiseImport() {
  if (state.importing) return;
  if (state.phase === "staging_open_enriching") {
    setHint("元数据解析中，请稍候…", true);
    return;
  }
  const actionable = state.rows.filter((r) => r.action !== "skip");
  if (!actionable.length) {
    setHint("没有可入库的文件（全部为跳过）", true);
    return;
  }
  const moveCount = state.rows.filter((r) => r.action === "move").length;
  if (
    moveCount > 0 &&
    !window.confirm(
      `其中 ${moveCount} 本为「移动入库」，原文件会从当前位置移走（校验失败则保留）。确认继续？`,
    )
  ) {
    return;
  }

  state.importing = true;
  state.cancelled = false;
  state.phase = "importing";
  setImportButtonsDisabled(true);
  setHint("正在入库…", false);
  headerStatus();

  for (let i = 0; i < actionable.length; i += BATCH_IMPORT) {
    if (state.cancelled) break;
    const batch = actionable.slice(i, i + BATCH_IMPORT);
    for (const r of batch) {
      r.status = "importing";
      patchRowMeta(r);
    }
    try {
      const items = batch.map((r) => ({
        id: r.id,
        path: r.path,
        action: r.action,
        title: r.title || "",
        author: r.author || "",
      }));
      const results = await invoke("import_staging_items", { items });
      const byPath = new Map((results || []).map((res) => [res.path, res]));
      for (const r of batch) {
        const res = byPath.get(r.path);
        if (!res) {
          r.status = "failed";
          r.error = "后端未返回该行结果";
          state.progress.failed++;
        } else {
          r.status = res.status;
          r.error = res.error || null;
          if (res.status === "imported") state.progress.imported++;
          else if (res.status === "skipped") state.progress.skipped++;
          else state.progress.failed++;
        }
        patchRowMeta(r);
      }
    } catch (e) {
      for (const r of batch) {
        r.status = "failed";
        r.error = String(e);
        state.progress.failed++;
        patchRowMeta(r);
      }
    }
    headerStatus();
    updateTally();
    await new Promise((res) => setTimeout(res, 0));
  }

  // 剩余 skip 行统一标记，并补记跳过计数。
  for (const r of state.rows) {
    if (r.action === "skip" && r.status !== "skipped") {
      r.status = "skipped";
      patchRowMeta(r);
    }
  }
  state.progress.skipped = state.rows.filter((r) => r.action === "skip").length;

  state.importing = false;
  state.phase = "done";
  setImportButtonsDisabled(false);
  headerStatus();
  updateTally();

  const imported = state.progress.imported;
  const skipped = state.progress.skipped;
  const failed = state.progress.failed;
  const summary = `导入完成：成功 ${imported}，跳过 ${skipped}${failed ? `，失败 ${failed}` : ""}`;
  if (imported > 0) setHint(summary, false);

  close();
  if (lastOnDone) lastOnDone(imported, skipped, failed);
}

function bindControls() {
  $("stageClose")?.addEventListener("click", () => {
    if (state.importing) state.cancelled = true;
    close();
  });
  $("stageCancel")?.addEventListener("click", () => {
    if (state.importing) state.cancelled = true;
    close();
  });
  $("stageAllCopy")?.addEventListener("click", () => setBatchAction("copy"));
  $("stageAllMove")?.addEventListener("click", () => setBatchAction("move"));
  $("stageAllSkip")?.addEventListener("click", () => setBatchAction("skip"));
  $("stageAllQuick")?.addEventListener("click", () => {
    setBatchAction("copy");
    runRowWiseImport();
  });
  $("stageCommit")?.addEventListener("click", () => runRowWiseImport());
  $("stageModal")?.addEventListener("click", (ev) => {
    if (ev.target === $("stageModal")) {
      if (state.importing) state.cancelled = true;
      close();
    }
  });
}
bindControls();

/**
 * 打开暂存区：paths 为文件或文件夹的绝对路径数组。
 * 轻量扫描（不解析元数据）→ 立即弹窗 → 后台分批补齐元数据。
 */
export async function openImportStage(paths, onDone) {
  if (!Array.isArray(paths) || !paths.length) return;
  lastOnDone = onDone;
  const modal = $("stageModal");
  if (!modal) return;

  state.phase = "scanning_light";
  state.importing = false;
  state.cancelled = false;

  let list;
  try {
    list = await invoke("scan_import_paths", { paths });
  } catch (e) {
    alert("扫描失败：" + e);
    state.phase = "idle";
    return;
  }
  if (!Array.isArray(list) || !list.length) {
    alert("没有找到可导入的电子书（仅识别受支持的格式）");
    state.phase = "idle";
    return;
  }

  state.rows = list.map((f, i) => ({
    id: `imp_${i}_${f.path}`,
    path: f.path,
    fileName: f.file_name,
    format: f.format,
    size: f.size,
    title: f.title || stripExt(f.file_name),
    author: f.author || "",
    source: f.source || "待解析",
    confidence: f.confidence ?? 0,
    action: "copy",
    status: "pending",
    error: null,
    low: (f.confidence ?? 0) < LOW_CONF,
    edited: false,
  }));
  state.progress = { total: state.rows.length, parsed: 0, imported: 0, skipped: 0, failed: 0 };
  state.batchAction = null;

  render();
  modal.classList.add("on");
  state.phase = "staging_open_enriching";
  updateBatchSelected();
  setCommitButtonsDisabled(true);
  headerStatus();
  enrichStagingInBatches();
}
