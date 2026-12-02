# 书格 Rust 迁移 R6-05：数据库体检、重建索引与缓存清理

版本：v0.1.31　日期：2026-12-02　分支：feat/rust-core-r0

## 目标

书库用久了会出现三类"不致命但让人不安"的问题：数据库或外键有异常、查询索引缺失导致变慢、封面缓存里堆着已经被删书籍的孤儿文件。这一版给书库加一个「维护」入口，一次把体检、重建索引、缓存对账清理都做完。

## 能做什么

| 操作 | 行为 |
| --- | --- |
| 数据库体检 | `PRAGMA integrity_check`、`PRAGMA foreign_key_check`、schema 版本、书籍/在库/回收站数量、索引数量、逐本检查文件是否存在、数据库与 WAL 大小 |
| 重建索引 | 补建 `ix_books_quick_hash`、`ix_books_updated`，再 `REINDEX` + `ANALYZE`，最后 WAL checkpoint |
| 缓存统计 | 封面总数/孤儿数量与体积、转换缓存、备份残留临时文件、书库引用数与 quick_hash 数 |
| 缓存清理 | 删除未被库引用的封面、可选清空 `cache/converted`、清掉 `backups` 下 `.tmp-*` / `.restore-*` 残留 |

体检只读，不改库；缓存清理只删"没有被任何书记录引用"的文件。

## 对账规则（避免误删在用封面）

一个封面文件算"在用"，满足任一条件：

1. 路径等于某本书的 `cover_path`（按文件名比对，兼容老版本 `1.jpg`、`4.jpg` 这种数字命名）。
2. 文件名（去扩展名）等于某本书的 `quick_hash`（新版本按哈希命名）。

其余文件才计入孤儿。正式库 1872 本书、1408 条 `cover_path`、1496 个封面文件，老数字命名大量存在，所以必须同时保留这两种引用。

## 实现

### 核心（`crates/bookshelf-core/src/maintenance.rs`）

- `DbCheck { ok, integrity, foreign_key_errors, schema_version, books, active, trashed, missing_files, indexes, db_bytes, wal_bytes, elapsed_ms }`，`check()` 用只读连接完成全部检查。
- `ReindexReport { ok, added_index, indexes, db_bytes_before/after, elapsed_ms }`，`reindex()` 判断 `ix_books_quick_hash` 是否原本存在，报告"本次新建"还是"已重建"。
- `CacheKind { files, bytes }`、`CacheStats { covers, covers_orphan, converted, backup_temp, referenced, hashes }`，`cache_stats()` 只读扫描。
- `CleanReport { removed_covers, freed_cover_bytes, removed_converted, freed_converted_bytes, removed_temp, freed_temp_bytes, kept_covers, errors }`，`cache_clean(include_converted)` 删除并统计；删不掉的单个文件记入 `errors`，不中断整体清理。
- 单测 2 个：3 个封面保留 2 删 1（同时覆盖 `cover_path` 与 `quick_hash` 两种引用）、重建后 `ix_books_quick_hash` 存在。核心全量 **114 passed**。

### 桌面端（`apps/desktop/src/main.rs`）

- 命令 `maintenance_check`、`maintenance_reindex`、`maintenance_cache_stats`、`maintenance_cache_clean(include_converted)`。
- 清理后清空内存封面缓存 `thumbs`，避免界面继续显示已删除封面。

### 前端（`ui/index.html`）

- 顶栏新增「维护」按钮，弹窗分三块：
  - 数据库体检：一键检查，结果按"完整性 / 外键 / schema / 索引 / 书数 / 缺失文件 / 数据库与 WAL 大小"分行显示；异常标红。
  - 重建索引：显示索引总数、quick_hash 索引是新建还是已存在、数据库大小变化与耗时。
  - 缓存清理：打开弹窗即读统计，展示封面总数、孤儿数量与占比、转换缓存、备份临时文件；勾选「同时清空转换缓存」后清理，结果列出删除数量、释放空间，失败文件单独提示。
- 所有按钮执行期间禁用，防重复点击。

## 实测（隔离库 `r6-03-test`，3 本真实 EPUB）

- 造数据：3 个封面（`1.jpg` 被 `cover_path` 引用、`b2a2...jpg` 与 `quick_hash` 同名、`99.jpg` 无引用）、2 个转换缓存、1 个 `.tmp-` 备份残留。
- 体检：`integrity=ok`、外键错误 0、schema v5、3 本、索引 9 个、缺失文件 0，耗时 6 ms。
- 缓存统计：封面 3 个 / 19 B，孤儿 1 个 / 8 B，转换 2 个 / 15 B，临时 1 个 / 5 B，`cover_path` 引用 1 条、quick_hash 3 个。
- 清理（不勾转换缓存）：删 1 个孤儿封面（8 B）、1 个临时文件（5 B），保留 2 个在用封面；转换缓存原样保留。
- 清理（勾转换缓存）：再删 2 个转换缓存（15 B）；再次统计孤儿 0、临时 0、转换 0。
- 重建索引：索引 9 → 11，`quick_hash 索引：本次新建`，数据库 856,064 → 872,448 B，耗时 19 ms；再点一次显示"已存在，已重建"，11 个索引，852.0 KB 不变。
- 界面：体检、重建、缓存统计三块均正常显示，异常/正常颜色区分正确。

## 已知边界

- 体检的"缺失文件"逐本 `is_file()`，1872 本约数秒内完成；网络盘或休眠机械盘会更慢。
- 重建索引会短暂写库，正在扫描或批量操作时建议等结束再点。
- 缓存清理只处理 `cache/covers`、`cache/converted`、`backups` 临时文件，不动书籍文件、导出文件、日志。
- 孤儿判定以数据库记录为准；如果用户手工把某本书的 `cover_path` 清空，其封面会在下次清理时被删（可从 EPUB 重新提取）。
- 转换缓存删除后，下次打开对应格式书籍会重新转换，首次打开会慢一些。
