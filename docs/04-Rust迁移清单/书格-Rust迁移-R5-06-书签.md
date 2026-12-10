# 书格 Rust 迁移 R5-06：书签

版本：v0.1.21　日期：2026-12-02　分支：feat/rust-core-r0

## 目标

给阅读器补上书签：随手标一处，侧栏能看全部书签，按章聚合，点一下就跳回原处；书架卡片上直接看到这本书有几个书签。

## 实现

### 核心（`crates/bookshelf-core/src/bookmarks.rs`，新增）

库里的 `bookmarks` 表早就建好了（`book_id / locator_json / chapter / text / note / color / kind / created_at`），这版把它用起来：

- `add(key, href, ratio, chapter, text, note, color, kind)`：写入一条书签。`locator_json` 统一成 `{"href":"...","ratio":0.42}`，和阅读位置同一套口径。
- 同一处重复添加（同章、比例差千分之二以内）改为更新原记录，不堆重复项；手抖连点也只会有一条。
- `list(key)`：按时间倒序取出全部书签，并把重复记录上的同一处合并成一条。
- `delete(key, id)`：先查目标书签的位置，再把同一本书所有记录上的同一处一起删，不会因为库里两条记录只删掉一半。
- `counts()`：每本书的书签数，同一处只算一条，供书架卡片角标用。

`quick_hash` 在库里不唯一（同一本书常有两条路径记录），增删查都按 key 覆盖所有 `book_id`。老 Python 版留下的 CFI 定位解析不出来，只保留原文当 href，位置退到章首，不影响书签本身。

### 桌面端（`apps/desktop/src/main.rs`）

新增四个命令：`add_bookmark`、`list_bookmarks`、`delete_bookmark`、`bookmark_counts`。

### 前端（`ui/index.html`）

- 顶栏新增「★ 书签」按钮，右侧滑出书签面板，带条数和「＋ 在这里加书签」。
- 加书签时自动抓当前视野里的那段话当摘要（Shadow DOM 里 `elementFromPoint` 找最近的段落），再配章标题和时间。
- 面板按章聚合：章名 + 该章条数，章内按位置从前往后排；每条显示摘要、备注、时间，右上角「✕」删除。
- 点条目直接跳回：连续模式滚到原位置，单页/双页模式切到对应章并按页定位。
- 书架封面右上角显示「★ N」角标；读完返回书库后角标即时更新。

## 实测

| 项 | 结果 |
| --- | --- |
| 单元测试 | 101 个通过（新增 7 个：写入/读取、重复记录、同处去重、近处不合并、删除、计数、未知书） |
| 连续模式加书签 | 抓到的摘要是当前段落原文；面板出现 1 条，按章分组正确 |
| 连续模式跳转 | 从章首跳回书签处，`scrollTop` 0 → 135276 |
| 单页模式跳转 | 切到对应章并按比例定位（第 122/343 章、第 3/7 页） |
| 删除 | 面板条目 1 → 0，返回书库后卡片角标消失 |
| 重复记录 | 同一 `quick_hash` 两条 `book_id` 各写一份，列表合并成 2 条，计数只算 2 |
| 持久化 | 重启后书签仍在，角标照常显示 |

截图：`_audit/r5-06-final.png`。

## 踩坑

- 书签位置不能只看 `curHref`：`scrollToHref` 之前没同步更新它，点目录后马上加书签会记到上一章的头上。改成优先取 `curSection.dataset.href`，并让 `scrollToHref` 顺手写回 `curHref`。
- 分页模式没有 `.chap` 段，`scrollToHref` 是空操作，加书签必须走 `paged.idx + pagedRatio()`；测试时先切回连续模式再验证跨章，否则两次都落在同一页。
- 重复记录上各写一份书签是必要的（每行都要能显示），但列表和计数必须合并，删除也必须按位置批量删，否则 UI 上会出现双份、删一个还剩一个。

## 产物

- `BookShelf-Setup-Windows-0.1.21.exe`
- `BookShelf-Portable-Windows-0.1.21.zip`
- tag `书格-BookShelf-v0.1.21`
