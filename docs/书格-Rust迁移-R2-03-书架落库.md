# R2-03 书架落库（books 表写入）

- 日期：2026-11-30
- 范围：`crates/bookshelf-core/src/db.rs` 新增写入能力；`crates/bookshelf-cli` 新增 `import` 命令
- 结论：Rust 端已经能把扫描结果写进真实 `library.db` 的 `books` 表；**同一 file_path 幂等**，重复导入只更新指纹，不动用户已有元数据；库结构与 `schema_version=5` 完全不变，Python 老客户端照旧能读。

## 1. 为什么这样做

迁移期文档（R0 骨架）定过一条口径：**旧库是 Python 主写、Rust 只读**。所以本轮不碰 `%APPDATA%\BookShelf\library.db`，写入必须显式 `--db` 指定目标；测试全程打在副本上（`_audit\db-copy\library.db`，用 SQLite backup API 冷拷，连 WAL 一起算进去）。

## 2. 写入规则

| 场景 | 行为 |
| --- | --- |
| 库里没有这个 `file_path` | 全量插入：指纹、大小、时间、格式、解析出的元数据一起写 |
| 库里已有这个 `file_path` | 只更新 `quick_hash / file_size / file_mtime / format / updated_at`；元数据一律 `COALESCE(旧值, 新值)` |
| 用户手工改过书名/作者/封面 | 旧值非空 → 永不覆盖（`meta_source='manual'` 也保持不变） |
| `confidence` | 取新旧最大值，不降级 |
| 新插入行的默认状态 | `status='pending'`、`read_state='unread'`、`favorite=0` |

```mermaid
flowchart LR
  A[扫描目录 scan_dir] --> B[逐本 parse 取元数据]
  B --> C{file_path 已存在?}
  C -- 否 --> D[INSERT 全量]
  C -- 是 --> E[UPDATE 指纹/大小/时间/格式 + COALESCE 元数据]
  D --> F[事务提交]
  E --> F
```

## 3. 命令

```
bookshelf-cli import <dir> --db <library.db> [--limit N] [--dry-run] [--min-size-kb N]
```

- `--dry-run`：只打印候选数与 3 本样书，不写库。
- 目标库 `schema_version=0`（空文件/新文件）时自动 `init_schema`；已有库不改版本号。
- 输出 JSON：`inserted / updated / failed / books_in_db / schema_version / integrity`。

## 4. 实测（真实库副本）

| 轮次 | 候选 | 插入 | 更新 | 失败 | 库内 books | integrity | schema_version |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 冷拷初始 | — | — | — | — | 1872 | ok | 5 |
| 第 1 次 import | 34 | 34 | 0 | 0 | 1906 | ok | 5 |
| 第 2 次 import（幂等） | 34 | 0 | 34 | 0 | 1906 | ok | 5 |

老数据对账（原库 vs 副本，按 `file_path` 比对 `title/author_raw/meta_source/added_at`）：

- 原库 1872 行 → **丢失 0 行、元数据被改 0 行**；新增正好 34 行；`PRAGMA integrity_check` = ok；`schema_version` 时间戳未变。

单测新增 `upsert_insert_then_update_keeps_manual_metadata`：先插一条，模拟用户手工改名，再用新解析结果重扫，断言书名/作者/`meta_source` 全部保持旧值、指纹与大小已更新、行数仍为 1。`bookshelf-core` 51 个测试全绿。

## 5. 还没做的（下一轮）

1. 桌面端接库：`scan_books` 走 `books` 表读（而不是每次现扫），并支持 `--db` 显式落库；需要异步化 + `spawn_blocking`（400 本 7–13 s）。
2. `cover_path`：目前写 NULL，等缩略图缓存目录定下来再补（要按 `quick_hash` 对账清理）。
3. 位置迁移：`rust-positions.json` → `reading_state(book_id, locator_json, percent)`，双写过渡。
4. 打包（R2-04）：等用户装好 NSIS 再做 `tauri build`。
