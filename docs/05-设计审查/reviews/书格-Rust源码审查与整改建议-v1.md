# 书格 BookShelf · Rust 版源码审查与整改建议

- 日期：2026-12-05
- 审查对象：`E:\BookShelf\_publish\BookShelf\`（独立 git 仓库，Rust 线真实源码）
- 审查方式：只读源码 + `cargo check` 客观验证，**未改动任何一行代码**
- 参考对照：`E:\BookShelf\参考代码\` 下 9 个同类开源项目
- 证据标注：🔴P0 必修 / 🟠P1 应修 / 🟡P2 可延后；标「未确认」的是未能读到实证的推断

---

## 0. 先说一件必须马上处理的事：源码目录出现了两份

`E:\BookShelf\rust\` 现在**只剩 `target\` 编译缓存**，`crates\`、`apps\` 等源码目录已不在；真实 Rust 工程位于 `E:\BookShelf\_publish\BookShelf\`，并且它自己是一个独立 git 仓库。

- 两份的 `apps\desktop` 内容不一致：`rust\` 那份曾有 `capabilities\default.json`，`_publish` 这份**没有 capabilities 目录**；`_publish` 版本号已到 0.1.59，比 `rust\` 那份新。
- 后果：`rust\target` 是无效缓存（占空间且误导），文档/脚本/构建若指向 `E:\BookShelf\rust` 会编不出东西。

建议：确认 `_publish\BookShelf` 为唯一源码真源后，把 `E:\BookShelf\rust\target` 清理掉或在 `.gitignore` 里显式标注废弃；所有 CI、构建脚本、`docs/书格-Rust迁移-*.md` 里的路径同步改指。此事需你确认哪份是权威，我不会代删。

`cargo check --workspace` 实测通过，仅 2 个死代码告警（`mobi.rs:455` 赋值未用、`mobi.rs:322` `fn esc` 未被调用）——工程可编译性没有问题，问题集中在安全边界与数据完整性。

---

## 1. 🔴 安全：三条 P0，都在「打开一本书」这条主路径上

### 1.1 恶意 EPUB 可在应用内执行任意代码（最高优先级）

链条完整、每一环都有证据：

1. 正文 XHTML 只改写资源 URL，**不剥离 `<script>`、不剥 `on*=` 事件属性**——`crates/bookshelf-core/src/rewrite.rs:10` 注释即写明"只改 URL 属性，不动正文文本"，全文件无 script/事件属性过滤。
2. 协议白名单反而**放行 `javascript:`**：`rewrite.rs:186-189` 的 `KEEP` 数组包含 `"javascript:"`（含义是"这类 URL 保持原样不重写"），于是 `javascript:` 链接原样落到 DOM。
3. 前端把正文节点直接搬进**同文档的 shadow DOM**：`apps/desktop/ui/index.html:5789` `parseFromString(c.html,"text/html")` → `:5795` `document.importNode(n,true)` → `:5762` `attachShadow({mode:"open"})`。shadow DOM 不是安全边界，`<script>` 在这里会执行。
4. `tauri.conf.json:24` `"csp": null` + `:10` `"withGlobalTauri": true` → 一旦脚本跑起来，能直接拿到 `window.__TAURI__`，调用注册表里全部 69 个命令，包括 `naming_apply`（移动/重命名文件）、`trash_purge`（删文件）、`import_file`。
5. 写侧还有越界落盘缺口：`crates/bookshelf-core/src/thumb.rs:101` `save_cover` 用 `covers.join(format!("{key}.jpg"))` **没有走同文件 `:204` 的 `sanitize_key`**（`:58` 与 `cover.rs:28` 都用了）；`main.rs:1334/1385`、`parse_cache_dir`(`main.rs:2932`) 同样裸拼 key。

也就是说：一份从网上下载的 EPUB，只要内嵌脚本，就能在你的机器上移动、删除书籍文件。对比同类实现：TXT/MD/HTML 走的 `textdoc.rs:413` 明确剥了 script/style/iframe/object/embed/form，OPF 有 `opf.rs:696,735` 的用例断言——**唯独正文这一路漏了**。

整改（按性价比排序）：
1. 正文渲染前加一道清洗：解析 DOM 后删除 `script/iframe/object/embed/form/link[rel=import]`、剥离全部 `on*` 属性、`javascript:` 协议 URL 直接丢弃（对齐 `textdoc.rs` 已有的做法，逻辑可复用）。
2. `needs_rewrite` 的 `KEEP` 去掉 `javascript:`（改为显式拒绝而非原样保留），`data:` 建议只放行 image/*。
3. 正文改放 **iframe sandbox**（`sandbox="allow-scripts"` 不给 `allow-same-origin`，即 opaque origin），与宿主文档彻底隔离——这是 Readest/Koodo 的通行做法。
4. 配 CSP：禁 `script-src` 外部源、`img-src bookshelf:` 白名单；关 `withGlobalTauri`，改为显式 `invoke` 白名单。
5. `thumb.rs:101` 补 `sanitize_key`，其余裸拼 key 的落盘点同样收口。

### 1.2 命令层没有路径围栏

`main.rs` 的 69 个命令中，`open_library`(`:416`)、`library_facets`(`:920`)、`library_books`(`:943`)、`rescan_library`(`:1024`)、`scan_books`(`:1957`) 直接采用前端传入的 `root`；`import_file`(`:1135-1143`) 接受任意绝对路径并 canonicalize 入库；`naming_apply`(`:3534-3651`) 可对任意目录做 rename/move/copy。全仓唯一的 `starts_with` 校验只出现在协议读取分支（`:3241-3245/3257-3261`），**写侧没有任何"必须落在已授权书库根目录内"的约束**。与 1.1 组合后，注入即可变成任意文件操作。

整改：建立「授权根集合」（用户显式添加过的目录），所有涉及文件系统的命令入口统一做一次 canonicalize + `starts_with` 校验；破坏性命令（move/delete/purge/overwrite）额外要求一次性确认 token。

### 1.3 zip 与图片无资源上限（zip bomb / OOM）

- 全仓无解压字节总量与条目数上限（`grep limits|max_file_size` 0 命中）；`comic.rs:97` 直接 `Vec::with_capacity(entry.size())` 按**条目自报大小**预分配，恶意 zip 可让进程瞬间申请超大内存；`book.rs:134-135` 同样按 `file.size()` 预分配；`parser/epub.rs:418-420` 读 container/OPF 无上限；`backup.rs:116` `fs::read` 读整库、`parser/pdf.rs:26` `fs::read` 读整个 PDF，都不设大小闸。
- 图片解码：`thumb.rs:94` 只在 `width>1400` 时 `resize(1400, u32::MAX)`（高度不设限），且 `load_from_memory` 已先把整图解进内存。

整改：统一一个 `safe_read_entry(max_bytes, max_total_bytes, max_entries)`；`with_capacity` 改为 min(声明值, 上限)；解码前先 `image::guess_dimensions` 设像素/宽高双阈值。

---

## 2. 🔴 数据完整性：三张表"建而未用"，撤销与审计是空转的

| 表 | 建在 | 实际读写 | 后果 |
|---|---|---|---|
| `library_items`（含 source_path/target/action/batch_id 全套字段） | `db.rs:1216-1229` | **全仓 0 条 INSERT**（`:1372` 只在测试里断言表存在） | 整理/移动/重命名无操作日志 |
| `task_log` | `db.rs:1286-1293` | 无读写 | 无法回溯任务历史 |
| `search_cache`（含 `expires_at`） | `db.rs:1231` | **0 读写** | 每次联网抓元数据都重新出网，无缓存 |

连锁问题：
- 🔴P0 **迁移失败被静默丢弃**：`db.rs:35` `let _ = migrate(&conn);`——迁移报错照样返回 Ok，之后依赖新列的 SQL 才炸，用户看到的是莫名其妙的失败。
- 🔴P0 **写失败被上报为成功**：`db.rs:896-901` 循环里 `Err(_) => stats.failed += 1` 之后仍然 `tx.commit()` 并返回 `Ok(stats)`；`db.rs:784` 循环内 `execute(...).unwrap_or(0)` 同样吞 SQL 错误后提交。
- 🟠P1 **撤销只活在内存**：`batch.rs:20-45` 的 `BookSnapshot`/`TrashItem` 由调用方持有，进程被杀即失去撤销能力；跨卷处理三处不一致——进回收站只 `fs::rename`、失败就 `eprintln!` 后跳过（`batch.rs:288-300`，无 copy 回退、无 EXDEV 判定），而 `trashbin::restore_one`(`:164-169`) 却有 copy+remove 回退；搬运全在库事务之外（先搬文件 `batch.rs:265-301`，再开事务 `:303-313`），中途失败会留下"文件已在回收站、库里状态没改"。
- 🟠P1 **OPF 写回的备份会被覆盖**：`opf_write.rs:425-426` 固定 `.epub.bak` 名且每次先删旧 bak，连续两次写回就丢掉最初的原始文件（其余设计是扎实的：tmp+rename+失败回滚 `:414-433`、mimetype 首位 stored `:286-295`）。
- 🟠P1 数据库无版本化迁移链：只有常量 `SCHEMA_VERSION=5`(`db.rs:16`)，`init_schema`(`:1117-1126`) 直接 `INSERT OR REPLACE` 写版本号而不比较逐版本升级，无 down 迁移；`open_readonly` 不设 `foreign_keys`，全仓未设 `busy_timeout`（macOS/Linux 网络卷、并发场景隐患），无连接池、每个命令各自新开 Connection（`main.rs:411/720/764/…`）。
- 🟡P2 大量 `unwrap_or_default/unwrap_or(0)` 把"库损坏"伪装成"没有数据"：`db.rs:132,148,162,599,611,1141`、`db.rs:574-583,660,670`。

整改要点：三张表补上写入路径（`library_items` 作为整理/移动的 oplog，撤销与"查看整理记录"都改为读它，跨进程可撤销）；`db.rs:35` 的 `let _ =` 改为向上冒泡；批量写失败要么整体 rollback 要么返回 `Err`，不许 commit 后报成功；备份文件名加时间戳并保留 N 份；引入 `MIGRATIONS: &[(i64, fn)]` 版本链 + 迁移前自动备份。

---

## 3. 🟠 性能与响应：主线程同步 IO 是最大短板

- `main.rs` 仅 3 处 `spawn_blocking`（`:756/1012/1950`），而 `open_book`(`:2063`) 整本解析、`book_body`(`:2278`，上限 1500 章)、`fill_covers`(`:1282`，单次最多 4000 行扫描 + `make_thumb` 生成缩略图)、`dup_scan`/`clean_library`/`normalize_library`/`backup_create`、协议回调里的 `make_thumb/make_fit`(`:3122/3157`) **全部同步执行**。`fill_covers` 还被前端 200 轮循环调用（`index.html:2604-2607`）。大书库下界面卡死几乎必然。
- 协议响应带 `Access-Control-Allow-Origin: *`（`main.rs:3045/3108`），本地服务不必如此宽。
- 35 处 `.lock().unwrap()`（锁中毒即 panic），且集中在**协议回调线程**（`main.rs:2039/2873/3117/3142`）——前端每开一本书、每加载一张图都会命中，一处中毒全盘崩。建议统一 `lock().unwrap_or_else(|e| e.into_inner())` 或换 `parking_lot`。
- 索引与查询不对照：所有筛选走 `file_path LIKE ?||'%'`（`db.rs:228,297,595,674,753`）而该列只有 `UNIQUE`；排序表达式 `ORDER BY COALESCE(b.updated_at,b.added_at)`（`db.rs:230,381`）无对应索引（`ix_books_updated` 只在 `maintenance.rs:113-114` 手动 reindex 时建）；`quick_hash` 是主查询键（`db.rs:531,934`、`batch.rs:65`）却无 DDL 索引。
- 前端无虚拟滚动/分页：`renderGrid`(`index.html:3210`)、`renderList`(`:3531`) 一次性 `appendChild` 全量；`open_library` 硬上限 4000 行（`main.rs:416`）、`library_books` limit 默认 -1 不限（`:968`）——1 万本级别会明显卡顿，且 4000 上限是"静默截断"（用户以为书少了）。

---

## 4. 🟠 架构：模型与工具函数重复，缺单一事实源

- 同一组元数据字段被定义了 6 份且语义不同（`volume: i64` vs `Option<String>`、`author` vs `author_raw`）：`model.rs:80-95 Metadata`、`db.rs:709-728 BookInput`、`db.rs:492-519 BookDetail`、`db.rs:963-974 BookPatch`、`meta_fetch.rs:78-92 Candidate`、`naming.rs TemplateVars`，无编译期约束保证同步。
- 同名工具函数各写两遍且**行为不一致**：`percent_decode`（`meta_fetch.rs:209` vs `parser/epub.rs:757`）、`strip_tags`（`meta_fetch.rs:244` vs `parser/epub.rs:392`，`&nbsp;` 只在其中一份处理）、`split_ext/strip_ext`（`naming.rs:349` vs `:619`）。
- `lib.rs:15-50` 导出 41 个 `pub mod`，`xmldom/textdoc/normalize/cleanup/dups/maintenance` 等实现细节模块全暴露；core 无 UI 依赖（方向干净），但 `opf_write.rs:9 use crate::db::BookPatch` 让格式写回反向依赖数据库类型，`rewrite.rs:12`、`book.rs:12-15` 依赖 `parser::epub` 的 `pub(crate)` 内部函数。
- `thiserror` 在 workspace 声明但 core 内**零使用**（grep 0 命中），所有 API 统一 `anyhow::Result`，调用方无法按错误类型分支（"文件不存在"与"权限拒绝"与"格式不支持"不可区分）；`main.rs` 命令错误一律返回中文字符串，前端只能整串显示。
- 时间口径三套混用同一列：`chrono::Local::now().to_rfc3339()`（`db.rs:100,773,801`；`batch.rs:131,153,185,308`）vs SQL `datetime('now','localtime')`（`db.rs:933,953,1043,1067`、`trashbin.rs:172`）vs `backup.rs:37` 的 `%Y-%m-%d %H:%M:%S`，于是 `ts_seconds`(`db.rs:198-212`) 必须做兼容解析。
- 元数据注册表不完整：`default_registry` 只注册 text/epub/pdf/mobi（`parser/mod.rs:76-81`），**fb2/cbz/docx 不在表内**（`:91` 自标 `stub`），入库走 `FallbackParser` 且必返 `Ok`、confidence 固定 30（`fallback.rs:37-59`）——真实解析（`fb2.rs:464`、`docx.rs:98`、`comic.rs:67`）是各自独立入口，不经注册表。结果就是"能读但入库信息是文件名级"，正是你说的"识别不准"的一类来源。
- CLI 与 desktop 重复实现：`cmd_rescan`(`cli:1210-1268`) ≈ `rescan_library_blocking`(`main.rs:1017-1100`)；`cmd_import` 的 `BookInput` 组装(`cli:1098-1122`) ≈ `main.rs:1043-1067`；`cmd_thumbs`(`cli:638-702`) ≈ `fill_covers`(`main.rs:1281-1358`)；CLI 还自带一份 `html_escape`(`:1040`)、`url_decode`(`:989`)。另外 CLI 支持 `--db`(`cli:1083-1086`)，desktop 固定 `platform::data_dir()/library.db`(`main.rs:208-210`)，两边可能操作不同库。

---

## 5. 🟠 格式解析真实完成度

| 格式 | 状态 | 证据与缺口 |
|---|---|---|
| EPUB | 较完整 | 容器→rootfile、大小写双索引校正、百分号解码、NAV 优先 NCX 兜底（`parser/epub.rs:41,424-458,660-683,719-727`）；**无 DRM/加密处理**（`drm_protected` 列有但无任何代码写入，`db.rs:1205`）；spine 重复 idref 不去重（`:82-96`）；不解析 CSS、不产 CFI |
| MOBI/AZW3 | 部分 | `mobi.rs:11` 自述不做 DRM/HUFF-CDIC/KF8 FDST/字体 CSS；`encryption!=0` 明确拒绝并提示不绕过（`:659-660`）；compression 17480 拒绝（`:685`）；`parser/mobi.rs:4` 只做元数据但 `parser/mod.rs:90` 已标为 `full`（状态与实现不符） |
| PDF | 仅元数据 | `parser/pdf.rs:1-7` 直扫原始字节取 `/Info` 与页数，正文交给前端 pdf.js；无 pdfium/mupdf 级栅格化与文本层（LightRead 有，见 §6） |
| FB2 / DOCX / CBZ | 可读但脱离注册表 | 各自独立入口可渲染；入库降级为文件名级（见 §4） |
| TXT/MD/HTML | 完整 | GB18030/UTF-8 嗅探、章节切分、字符偏移定位，且有 script 剥离（`textdoc.rs:413`） |

`unique_name`（`naming.rs:363-374`）冲突后缀 `index>=1000` 即返回可能重名候选；超长路径只判 `blocked` 不自动降级（`naming.rs:589-592`，`:6` 自述回退策略待实现）；**Windows 保留设备名（CON/NUL/COM1…）全仓无任何处理**（grep 仅命中 SQL 关键字）——`CON.epub` 这类书名会生成非法文件。`..` 穿越实际被 `clean_segment`（`naming.rs:90` 末尾点/横线裁切）阻断，这点是安全的。

---

## 6. 可借鉴清单（参考代码 9 项，含许可证边界）

**先划红线**：`readest-main`、`koodo-reader-dev`、`booklore-develop`、`bookorbit-main`、`LightRead-main`、`aireader-main`(GPL)、`modureader-main`(GPL)、`yuedu-main`(GPL) 均为 AGPL/GPL——**只能读来理解交互与算法思路，禁止复制代码与资源**（书格是 GPL-3.0-or-later，AGPL 代码混入会改变分发义务）。唯一例外：

> ✅ **`TidePage-main` 是 MIT**（`参考代码/TidePage-main/LICENSE`），且技术栈与书格几乎完全同构（Tauri 2 + Rust + rusqlite bundled + walkdir + quick-xml + zip + encoding_rs）。以下条目**可直接移植**，只需保留原版权声明并登记进 NOTICE。

### 6.1 可直接移植（MIT / TidePage）

1. **去重三阶段算法** `src-tauri/src/duplicates.rs`：≤24KB 全读、>24KB 先首尾 8KB 预筛、再读 mid 8KB、疑似组才做全文件流式 SHA-256（`:99-118,134,731-751`）；并查集 + size 相邻窗口 + 每本最多 15 次比较 + 卷/版次 token 必须全等（`:457-493`）；默认视图折叠用**纯 SQL 窗口函数** `FIRST_VALUE/ROW_NUMBER/COUNT OVER`（`:823`）。比书格现在的 `dups.rs` 更省 IO、误判更少。
2. **安全 stale 判定** `duplicates/scan` 的 `plan_stale`(`:517,831-846`)：walk 出错的目录本轮**不参与 stale 判定**，避免权限/挂载问题导致误删记录——直接对应书格 `scan.rs:136-139` 静默 `continue` 不计数的隐患。
3. **FTS5 `trigram` 中文全文搜索** `db.rs:890` + `fts_meta` 记录已写行数，可解锁书格目前的 LIKE 前缀搜索。
4. **`orphan_books` 软删 + 快照回收站**、**`sync_tombstones(kind,key,deleted_at)` 墓碑同步**（`:344-356` 等），与书格"回收站 + 未来同步"方向一致。
5. **简化进度模型 `Progress{chapter_index, chapter_ratio, pct, device}`**（`models.rs:81-88`）：非 CFI、跨设备稳定。建议书格做**双轨**——CFI 保精确、`chapter_ratio` 作同步/统计的降级锚点（解决 CFI 在改版后失效问题）。
6. 其他可搬：`notify` 文件监听（`:1074`）、`cover_ver` 版本号失效缓存（`models.rs:18-20`）、DPAPI 凭据加密 `secret.rs`、PBKDF2+AES-256-GCM 加密备份 `databackup.rs:485-755`、`Windows.Data.Pdf` 渲染超大 PDF `pdfnative.rs`、`memlog.rs` 启动耗时诊断。
7. `Cargo.toml` 依赖选型清单（`rayon` 并行、`chardetng`+`encoding_rs`、`fancy-regex`、`html5ever`、`trash`）可作为书格补依赖时的参考。

### 6.2 值得借鉴思路（AGPL/GPL，只抄设计不抄码）

1. **bookorbit 的元数据三层算法**（最值钱的借鉴）：
   - 相关度打分 `candidate-relevance.ts:10-26`：ISBN=100、作者包含=3、共享强词=1、**跨媒介罚 −3**、下限 MIN_RELEVANCE=3，并用 `SKIP_TITLE_PATTERNS`(`:28-31`) 过滤"解读/导读/工作簿"寄生书——直击书格"识别串书"。
   - **多源一致性投票** `candidate-agreement.ts:34-126`：先选 anchor（有 ISBN 用 ISBN，否则最高分），再逐源 `describesSameBook` 淘汰，防"标题来自 A、封面来自 B"。书格 `meta_fetch.rs:660-725` 目前只有打分 + 按归一化标题分组（同名不同书会被错误合并），这是明确的算法升级方向。
   - 完整度打分 `metadata-score.scorer.ts:34-93` 表驱动 + 可配权重。
2. **per-field 锁定**：bookorbit 用 `locked_fields text[]`（一个数组列），booklore 用 40+ 个 `xxx_locked` 列（`BookMetadataEntity:409`）——前者更优雅。书格现在只有表级 `locked`，用户手工改的单个字段会被下次抓取覆盖。
3. **两段式提案-审阅** `MetadataFetchProposalEntity`（booklore）：批量抓取先落"提案"、人工确认再写库。书格的批量重识别正好缺这一层安全垫。
4. **Book(1)→BookFile(N) 多文件模型**（booklore `BookFileEntity:34-119`，按 `formatPriority` 选主格式；bookorbit `book_files` 带 `ino` inode + `role ∈ content|cover|metadata|supplement` + `hash`）。书格现在是"一书一行一路径"，多版本/多格式只能靠去重视觉折叠——这是数据模型层面的最大差距。
5. **命名模板引擎**（bookorbit `pattern-resolver.ts`）：`<主|备选|兜底>` 分支(`:163-178` 返回 `usedFallback`)、修饰符 `:first|:sort|:initial|:max3|:upper|:fixed2`(`:81-120`)、多系列 `series[1]`(`:35`)、**Windows 保留名防护**(`:55-78,202-205`，正好补 §5 缺口)、255 字节截断 + FNV 哈希后缀防撞名(`:291-314`)。
6. **去重"敢不敢默认删"的判定** `duplicateGroupProvenIdentical:235`：要求组内所有 pair 都带 file_hash 且并查集连通才允许默认删除；跨库永不默认合并(`:262`)；三类 `duplicate/other_format/other_edition` 永不混组(`:12`)；输出 `reclaimableBytes`。
7. **设备同步的哈希版本机制**：`book_file_hash_history` + `koreader_hash_revision`（bookorbit `db/book-file-hash-history.ts:28-124`），任何外部改动 bump 版本，设备据此重读——书格将来接 KOReader/Kobo 同步可参考。
8. **KOReader CFI↔XPointer 双向转换**（booklore `CfiConvertor.java:85-105` + `EpubCfiService.java`）与 `ReadingSessionService` 的统计维度（热力图/阅读速度/峰值小时/完读竞速）。
9. **Bookdrop 投放目录**（booklore `FilenamePatternExtractor:63-71`，从 `{title:regex}|*` 反解书名/年份，带 preview）——一种比"扫整盘"轻得多的入库交互。
10. **PDF 双引擎与降级**（LightRead）：MuPDF wasm + PDFium 双栈、Worker 栅格化 + 位图内存预算 + 排队插队、**MuPDF 崩溃自动回退 PDFium**（`services/pdfium.ts`、`services/wasmCrash.ts`）。书格目前只有 pdf.js，深读（重排、文本层、超大文件）会撞天花板。
11. **正文不走自定义协议**（LightRead）：Rust 读字节 → 前端 `URL.createObjectURL`（`storage/tauri.ts:463,475`）；对照书格自研 `bookshelf://` + 同步 handler（`main.rs:3185`）。协议少一层，越界面也小一层，值得评估。
12. **阅读设置字段全集**（Readest `types/book.ts:599 ViewSettings` + `:269 BookLayout` + `:321 BookStyle` + `:362 BookFont`）：可直接对照出书格缺的字段——`userStylesheet` CSS 注入、`contrast` 对比度、`minimumFontSize`、`ignorePublisherFonts`、`backgroundTexture*` 纸纹、`highlightOpacity`、`dialogueHighlight*` 对话高亮、`spreadMode`/`duoBookMode` 双页、`webtoonMode`/`scrolledDirection` 长条漫画、`autoScrollSpeed`、`volumeKeysToFlip`、`isEink`、`invertImgColorInDark`、`allowScript`（**注意它是显式开关**，与 §1.1 直接相关）、`pageTurnStyle: 'push'|'slide'|'curl'|'flip'`。
13. **foliate-js 连续滚动 fork**（LightRead `vite.config.ts:21` 把 `paginator.js` 重定向到 fork 版）+ **wasm 中文分词与 JS 逐位一致**（`wasm/zh-segment`）——书格若做跨章连续滚动，这是已验证的实现路径（fork 的 paginator 源自 MIT 的 foliate-js 上游）。
14. **AI 作为 Rust 原生后台任务**（aireader）：`rig_core::DynModel` 多供应商抽象、`tauri::ipc::Channel` 流式回报 + 按 id 取消、**API Key 存系统 keychain**（`ai/config.rs KeyringStore`）、全书摘要分层缓存合并（`ai/tasks.rs:369 SummaryCache`）。书格将来接 AI 摘要/翻译可直接照这套任务模型（含"脱敏 `redact_query/mask_creds`"）。
15. **移动端受限沙箱的正解不在 yuedu（它是 Electron/Windows）**，而在 `modureader-main`（Flutter）：`ios/Runner/AppDelegate.swift:119-148` 的 `scope.bookmarkData(options: .minimalBookmark)` + 冷启动 `restoreLinks` 逐个容错（注释明确"一个失效 provider 不能阻塞整个书架"）+ `forgetLink` 显式释放 + `startAccessingSecurityScopedResource` 与 `stop` 配对；`lib/service/ios_linked_books.dart:5-12` 的关键原则：**设备本地 security-scoped bookmark 绝不写进同步数据库**，同步只存"相对根目录路径"。书格 Rust 侧应把这两类信息彻底分成两张表（对应 bookorbit 的 `rel_path` + `ino` 思路），否则 iCloud/WebDAV 同步会把别人机器的失效 bookmark 带过来。
16. 段落级滚动定位（yuedu `index.html:312-354`）：`ensureBlock` 分块懒渲染（百万字秒开）+ `scrollToPara(i, offsetRatio)` + **`keepPosition` 在改字号/行距后重算回位**——专治"改字号进度跑位"，实现成本极低。
17. `LightRead` 的 `tauri-plugin-global-shortcut`、`window_chrome.rs`、`stealth.rs`（摸鱼模式）、`plugins/ios-shell` 可作为功能灵感清单。

---

## 7. 🟠 跨平台与移动端：目前离"能发布"还有明确距离

| 项 | 现状 | 需要的动作 |
|---|---|---|
| 打包目标 | `tauri.conf.json:29-31` 只有 `nsis`；`:110-118` `perMachine` + 仅简体中文 | 补 `dmg`/`AppImage`/`deb`/`rpm`，Windows 建议 `perUser` 优先；`bundle.targets` 扩到 `"all"` 或分平台配置 |
| 图标 | `:37-41` 只有 32x32/128x128/ico | 补 `icon.icns`、Android 各密度 `mipmap`、iOS 各尺寸 |
| capabilities | `_publish` 份**无 capabilities 目录** | Tauri v2 移动端必须显式 capabilities；桌面也应声明最小权限集（现在只有 `core:default`，配合 1.1 的攻击面偏大） |
| 数据目录 | `platform.rs:41-87` 有 Win/macOS/XDG + `BOOKSHELF_DATA_DIR` 覆盖，但 **iOS 无独立分支**，会落到 XDG/HOME，iOS 通常无 `HOME` → 静默回退 `./BookShelf`(`:86`) | 加 `target_os="ios"/"android"` 分支（iOS 用 `Documents`/`Application Support`，Android 用 app-private dir，由宿主传入） |
| 文件模型 | `scan.rs:129-133` 任意根目录 `walkdir`；`backup.rs:180-190`、`maintenance.rs:62-67`、`dups.rs`、`cleanup.rs` 全量递归/stat | iOS 沙箱与 Android Scoped Storage 下不可用；需抽象"文件提供者"接口 + 安全作用域授权（见 §6.2 第 15 条） |
| Windows 硬编码 | `main.rs:3388 default_root` = `F:\E-book`、前端 `index.html:2431 DEFAULT_ROOT="F:\\E-book"`；`main.rs:953` 用 `format!("{base}\\{v}")` 反斜杠拼路径；`:1124-1132` 处理 `\\?\` | 移除盘符默认值（改为"未设置，引导用户选目录"）；路径一律 `PathBuf::join`；`library_books` 的 folder 过滤改平台无关 |
| 路径存库 | 一律 `to_string_lossy` 字符串前缀比较（`db.rs:241,232,297,473,686-688`），`platform.rs:9` 明确"不依赖分隔符细节" | 迁到 macOS/Linux 后原 Windows 库的盘符/大小写会全部对不上；需要一次性路径规范化迁移 + `path_relative` 列（存相对根路径，绝对路径由 root 派生） |
| WebView 差异 | 自研 `register_uri_scheme_protocol` 同步 handler + pdf.js module worker + Range 协议 | iOS WKWebView 的自定义协议与 worker/Range 限制需实测（**未确认**）；建议按 §6.2 第 11 条改用 createObjectURL 降复杂度 |
| 前端 | 字体栈 `Segoe UI`/`Microsoft YaHei`（`index.html:247`）；仅 2 个断点（`:712/718`）；打开书唯一入口是 `ondblclick`（`:3280/3634`），选中只靠 hover（60+ 条 hover 规则） | 补 `-apple-system`/`system-ui`/PingFang/Hiragino/Noto 栈；补触屏/窄屏交互（单击选中 + 显式按钮打开）；快捷键改 Cmd 系适配 |

---

## 8. 🟡 前端与工程质量（index.html 单文件 9952 行 / ≈7500 行 JS）

- 无框架、无模块（顶层 279 个 function，全局状态平铺 `:2488-2502`）。可维护性已到临界点，建议至少按「书库 / 阅读 / 设置 / 元数据」拆 4 个 ES module（Tauri 静态目录完全支持）。
- 重复实现：`renderGrid`(`:3210`) 与 `renderList`(`:3531`) 两套卡片渲染；`${BASE}/thumb/${key}?v=${coverV}` 拼接散落 4 处（`:2642/3233/3614/8828`）；Enter 键处理重复 6 处；搜索两套（整书 `:7963`、PDF `:5510`）；`localStorage` 读写 30+ 处无封装。
- 无障碍几乎为零：全文仅 1 处 `role=`、5 处 `aria-*`、**0 处 `tabindex`、0 处 `:focus-visible`、0 处 `aria-live`**，`.focus()` 8 处。
- 唯一未转义的注入点 `:9509` `扫描失败：${e}`（`e` 来自 Rust 错误文案）；`:5580` PDF 命中片段只转 `<>&` 不含引号。
- `app_info` 失败会导致全部图片失效（`:2496/9366/9384`）——`BASE` 先写死 `bookshelf://localhost` 再异步覆盖，存在竞态。
- 章节侧已有 `content-visibility:auto`(`:5673`) + IntersectionObserver(`:5814`)、图片 `loading="lazy"`，这块设计是对的。

---

## 9. 整改优先级（建议按批次，每批可独立验证）

**批次 1 · 安全收口（最高优先，改动小、风险消除大）**
1. 正文 HTML 清洗 + `javascript:` 拒绝 + iframe sandbox（§1.1 ①②③）
2. 配 CSP、关 `withGlobalTauri`、补 capabilities（§1.1 ④）
3. 命令层路径围栏 + 破坏性命令确认（§1.2）
4. `thumb.rs:101` 等裸拼 key 落盘点收口（§1.1 ⑤）
5. zip/图片资源上限 + `with_capacity` 夹逼（§1.3）

**批次 2 · 数据完整性**
6. `db.rs:35` 迁移错误冒泡；批量写失败不再 commit-后报成功（`:896-901`、`:784`）
7. `library_items` oplog 落地 → 撤销/整理记录/崩溃恢复改为读表（§2）
8. 跨卷搬运统一（EXDEV → copy 回退），搬运与事务顺序调整
9. OPF 写回备份带时间戳并保留 N 份
10. 迁移版本链 + 迁移前自动备份 + `busy_timeout`/`foreign_keys` 统一设置

**批次 3 · 一致性与性能**
11. 元数据模型收敛为单一事实源；工具函数（`percent_decode/strip_tags/split_ext`）合并；`thiserror` 启用，命令返回结构化错误
12. 重 IO 命令全部 `spawn_blocking` + 进度事件；协议 handler 与 `fill_covers` 走后台队列
13. 补 `quick_hash` / `file_path` / 排序表达式索引，或建 `path_relative` 列并加索引
14. 前端虚拟滚动 + 分页（去掉 4000 静默上限）；拆 module；锁 unwrap 收口

**批次 4 · 功能补强（多数可从 §6 借鉴）**
15. 元数据：anchor 一致性投票 + `SKIP_TITLE_PATTERNS` + per-field 锁 + 提案-审阅 + `search_cache` 落地
16. 去重：TidePage 三阶段算法移植 + "全 pair 带 hash 才默认删"判定 + `reclaimableBytes`
17. 命名模板：分支/修饰符/保留名/字节截断+哈希防撞
18. 搜索：FTS5 trigram
19. 阅读：`Progress` 双轨锚点、`keepPosition` 改字号回位、设置字段按 §6.2 第 12 条补齐
20. PDF：pdfium 或 mupdf 栅格化 + 文本层（决定深读上限）

**批次 5 · 多平台**
21. `default_root` 去 Windows 硬编码、路径全走 `PathBuf`、路径规范化迁移
22. `platform.rs` iOS/Android 分支 + 文件提供者抽象 + security-scoped bookmark 双表设计
23. 打包目标/图标/capabilities 补齐，前端字体栈与触屏交互
24. `E:\BookShelf\rust` 与 `_publish` 二选一收口（需你确认权威目录）

---

## 10. 一句话总评

工程骨架是健康的：模块划分清晰、依赖方向干净、无 unsafe、可编译、几乎每个模块都带测试、原子写与回滚这类细节做得扎实。真正的短板是**外部输入的信任边界**（正文未清洗、命令无路径围栏、资源无上限）与**"建而未用"的数据通路**（oplog/task_log/search_cache 三张空表、迁移与批量写静默失败）——这两类问题在单机自用阶段不会暴露，一旦开始处理网上下载的书、或要发多平台给用户，就会变成事故。参考代码里 MIT 的 TidePage 可以直接搬（尤其去重与 stale 判定），AGPL/GPL 项目建议只借算法设计与字段清单，其中 bookorbit 的元数据投票/命名模板引擎、Readest 的设置字段集、modureader 的 iOS 书签方案，是投入产出比最高的四份参考。
