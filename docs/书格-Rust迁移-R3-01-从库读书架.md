# R3-01 从库读书架 + 异步扫描

- 日期：2026-11-30
- 结论：打开应用不再每次现扫——真实库 1872 本**从 `library.db` 读，51 ms 出网格**；库里查不到该目录时才回落到现场扫描，且扫描已丢进阻塞线程池，**扫描全程窗口 `Responding=True`**，之前"打开假死几秒"的问题消失。

## 1. 做了什么

| 改动 | 位置 | 说明 |
| --- | --- | --- |
| `BookRow` 补字段 | `bookshelf-core/src/db.rs` | 增加 `quick_hash`（封面/协议键）与 `file_size` |
| `list_books_in_root` | 同上 | 按 `file_path` 前缀筛目录，`ORDER BY updated_at DESC`，`limit=0` 表示不限 |
| `open_library(root)` | `apps/desktop/src/main.rs` | 只读打开 `%APPDATA%\BookShelf\library.db`，命中多少本返回多少；库不存在/无记录返回 `source:"none"` |
| `scan_books` 异步化 | 同上 | `async fn` + `tauri::async_runtime::spawn_blocking`，实际扫描在 `scan_books_blocking` |
| 前端先库后扫 | `ui/index.html` | `loadLibrary()` 先调 `open_library`，空了才 `scan()`；状态栏显示"库 51 ms"/"扫描 N ms" |
| 封面懒加载 | 同上 | 列表里只放 `<img src=/thumb/<key>>`，滚动到才请求；`onerror` 退化成占位块，不出现破图 |

## 2. 实测

| 场景 | 结果 |
| --- | --- |
| `--root=F:\E-book`（库内 1872 本） | `1872 本 · 库 51 ms`，封面随滚动逐张加载 |
| `--root=E:\BookShelf\_audit\local-books`（库内无记录） | 回落扫描 34 本，2 s / 5 s / 6 s 三个采样点 `Responding=True` |
| 单元测试 | `bookshelf-core` 52 passed（新增 `list_books_filters_by_root_and_orders`） |

截图：`_audit\r3-db-shelf.png`（真实库 1872 本）。

## 3. 设计取舍

- **只读**：`open_library` 用 `OpenFlags::SQLITE_OPEN_READ_ONLY`，绝不写主库。写库仍走 `bookshelf-cli import --db`（显式）。
- **不预生成缩略图**：1872 本预生成会把打开时间从 51 ms 拉回几十秒。改成按需：滚动到哪张取哪张，缩略图仍走 256×384 缓存。
- **回落而不是报错**：库里没这个目录就当"新书库"，直接扫描，用户不用理解库与目录的关系。

## 4. 下一步

R3-02 的"扫描进度"还缺可见进度条（当前只有文字提示）；随后进 R3-03 列表视图、R3-04 分类导航。
