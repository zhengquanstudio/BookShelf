# 书格 Rust 迁移 R5-05：进度与阅读状态

版本：v0.1.20　日期：2026-12-02　分支：feat/rust-core-r0

## 目标

阅读位置从 JSON 文件搬进库里的 `reading_state`，并把「读了多少」变成看得见、能用的东西：书架卡片进度条、继续阅读入口、状态自动从「未读」推进到「在读 / 已读完」。

## 实现

### 核心（`crates/bookshelf-core/src/reading.rs`，新增）

- `ReadingState { locator, percent, last_read, total_seconds }`。
- `save(conn, quick_hash, locator, percent, seconds_delta)`：按 `book_id` upsert；`total_seconds` 累加本次阅读秒数（上限 86400/次，防异常上报）。
- 进度只增不减：`percent = MAX(旧值, 新值)`，回头翻不会把进度改小。
- `check_state`: 读到 99% 记 `finished`，其余读过记 `reading`；已 `finished` 的不会因为重看第 1 章掉回 `reading`。
- `quick_hash` 不唯一，库里同一本书可能有两条记录：写入时遍历所有匹配 `id`，两边一起更新。
- `all_positions` 给桌面端启动时铺平进内存缓存。

### 桌面端（`apps/desktop/src/main.rs`）

- 启动即 `positions()`：从库读回位置，若还留着 R5-01～R5-04 的 `rust-positions.json` 就整批迁进库，再把文件改名 `rust-positions.json.migrated` 留档。
- 启动顺带对齐老数据：`percent>0` 但状态还是 `unread` 的改成 `reading`，`percent>=0.99` 的改 `finished`（老 Python 版留下的 26 条 CFI 记录一次清干净）。
- `save_position(key, href, ratio, index, total, seconds)`：`percent = (index + ratio) / total`，位置和进度同一次落库。
- `BookCard` 增加 `percent` / `last_read`；书架查询 `books LEFT JOIN reading_state`（列表查询和分类筛选两条 SQL 都改了）。

### 前端（`ui/index.html`）

- 卡片底部进度条 + `已读 42%` / `✓ 已读完`（不足 1% 只显示「在读」，不显示 0%）。
- 列表视图「状态」列显示 `在读 13%`，读完只显示「已读完」。
- 筛选条下方新增「继续阅读」条：挑最近读过、没读完的那本，显示书名和进度，点「继续 →」直接进阅读器。
- 阅读器每秒累加 `readSeconds`（只在阅读器开着且页面可见时计），随每次保存上报；返回书库时 `flushPosition()` 结算一次位置、进度和秒数，并就地更新书架卡片。
- 同一 `quick_hash` 的重复卡片一起刷新。

## 实测

| 项 | 结果 |
| --- | --- |
| 单元测试 | 94 个通过（新增 6 个：首次写入、累加秒数、99% 判定、状态不回退、进度不倒退、重复记录） |
| 连续模式 | 343 章滚到第 298 章 → 保存 87%，卡片「已读 87%」 |
| 分页模式 | 双页跳最后一章末页 → 进度 100%，状态变 `finished` |
| 继续阅读条 | 读完的书自动退出候选，条上显示《情绪操控术》已读 13% |
| 累计时长 | 阅读 11 秒后 `total_seconds` 67→78 |
| 老位置迁移 | 造 `rust-positions.json` 启动后文件改名 `.migrated`，库里新增记录，位置 href 保留 |
| 老状态对齐 | 库里 26 条 `unread` 但 `percent>0` 的记录全部改成 `reading`，启动一次后不一致数为 0 |
| 重复记录 | 同一 `quick_hash` 两条记录（73%、finished）同步，书架两行一致 |

截图：`_audit/r5-05-final.png`。

## 踩坑

- `save_position` 参数变多，前端两处防抖调用（连续滚动、分页翻页）都要补齐 `index/total`，漏一处进度就永远是 0。
- 老库的 `reading_state` 是 Python 版写的，`locator_json` 里是 CFI 不是 `{href, ratio}`，解析不出来就只是不能恢复位置，进度百分比照常可用，所以要按 percent 单独对齐状态。
- `quick_hash` 在库里不唯一（同一本书两个路径），只按 `LIMIT 1` 取 id 会让书架另一行永远显示未读；必须遍历全部 id。
- 进度用 `MAX` 而不是覆盖：用户往回翻是常事，覆盖会把「已读完」变成 73%。
- 返回书库沿用内存里的 `baseBooks`，不重新读库，所以 `flushPosition` 要就地改 `percent/state`，否则界面要等下次启动才更新。

## 产物

- `BookShelf-Setup-Windows-0.1.20.exe`
- `BookShelf-Portable-Windows-0.1.20.zip`
- tag `书格-BookShelf-v0.1.20`
