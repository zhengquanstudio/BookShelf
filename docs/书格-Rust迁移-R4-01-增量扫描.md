# R4-01 增量扫描（v0.1.8）

> 目标：重扫书库时不要再把所有书读一遍。用 `size + mtime` 做快速判定，只有新增/变更的文件才算指纹、才解析元数据；文件消失的标记回收站而不是删行。
> 验收：1872 本二次扫描 ≤ 2 s。

## 一、判定口径

| 情况 | 判定 | 代价 |
| --- | --- | --- |
| 路径不在库里 | 新增 | 算 `quick_hash`（md5(前 64KB)）+ 解析元数据 |
| `size` 或 `mtime` 变了 | 候选变更，算 `quick_hash` | 读 64KB |
| 上面两步算出的指纹与库里相同 | 只当"时间戳被碰过"，仍算未变 | 读 64KB |
| `size` 和 `mtime` 都对得上 | 未变 | 只 stat |
| 库里在本根目录下、但本轮没走到 | 消失 → `status='trash'` | 一条 UPDATE |

关键点：**先比元信息，再决定要不要读文件内容**。库里 1872 本没动过，就只走 1872 次 `stat`，不打开任何一本书。

## 二、代码落点

| 位置 | 内容 |
| --- | --- |
| `crates/bookshelf-core/src/scan.rs` | `KnownEntry`（库里指纹）、`IncrementalScan`（结果分类）、`scan_dir_incremental()`；`is_hidden()` 改成复用同一份 `Metadata`，整库少一半 stat |
| `crates/bookshelf-core/src/db.rs` | `KnownBook` + `known_books(root)`（只取未在回收站的行）；`mark_missing(paths)`（单事务置 `status='trash'`，不删行） |
| `apps/desktop/src/main.rs` | 命令 `rescan_library(root)` → `RescanReport{scanned,added,changed,removed,unchanged,hashed,ms,total}`，整体 `spawn_blocking` |
| `apps/desktop/ui/index.html` | 顶栏「扫描」改走 `rescan_library`，完成后 toast：`扫描 N 本 · 新增 X · 变更 Y · 移除 Z · 未变 U · T ms`，随后重新读库 |
| `crates/bookshelf-cli/src/main.rs` | `rescan <db> <dir> [--apply]`，输出与界面同口径的 JSON，`--apply` 才写库，方便量化和回归 |

`scan_dir`（全量扫描）保持原样，首次建库和 CLI `import` 仍用它。

## 三、实测

测试库：`_audit\db-copy\rescan-test.db`（真实库副本 1872 行）；书库 `F:\E-book`（2950 个 EPUB）。

| 轮次 | 库内已知 | 走到文件 | 算指纹 | 未变 | 结果 | 扫描耗时 |
| --- | --- | --- | --- | --- | --- | --- |
| 第 1 轮（库里 1872 / 盘上 2950） | 1872 | 2950 | 1078 | 1872 | 新增 1078 | 37.8 s（冷盘，1078 本要读 64KB） |
| 第 2 轮（同一批新增，`--apply` 后） | 1872 | 2950 | 1078 | 1872 | 新增 1078 落库 | 4.5 s（盘已热） |
| 第 3 轮（2950 全部在库） | 2950 | 2950 | **0** | **2950** | 无变化 | **1.39 s / 1.46 s** |

- 稳态 2950 本 ≈ 1.4 s → 按 1872 本折算约 **0.9 s**，满足"二次扫描 ≤ 2 s"。
- 优化前同一场景 3.4 s，去掉 `is_hidden()` 里重复的 `metadata` 后降到 1.4 s。

沙箱功能验证（2 本小库）：

```text
init-db + import 2 本                    inserted=2
第一次 rescan --apply                     unchanged=2, hashed=0
给一本追加几字节 + 删掉另一本后 rescan    changed=1, updated=1, removed=1, trashed=1
```

## 四、行为说明

1. **消失的书不删行**：只把 `books.status` 改成 `trash`，`query_books` / `facets` 本来就把 trash 过滤掉，书架里自然消失。文件本身没动——如果是盘没插、书库盘掉线，重新挂上后把 `status` 改回来即可。
2. **回收站里的行不参与比对**：`known_books` 只取非 trash 的行，否则用户手动扔进回收站的书会在下次扫描时被"复活"。
3. **目录根变了**：`known_books` 按 `file_path LIKE root%` 取，只比对当前根目录下的记录，不会把别的盘的书记成"消失"。
4. **EPUB 之外的格式**：扫描层按扩展名收录，解析失败的照样入库（标题退回文件名），不会丢书。

## 五、下一步

R4-02 扫描规则：把跳过原因（文件过小、扩展名不符、隐藏目录、临时文件 `~$`/`.tmp`/`.crdownload`）补成可读文案 + 扫描日志，界面给出"跳过 N 个（原因分布）"。
