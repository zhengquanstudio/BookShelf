# R3-07 详情面板

> 版本：v0.1.6 · 日期：2026-11-30 · 对应里程碑：R3 书库页面对等 / R3-07
> 目标：把「点一本书能看到它的全部信息」这件事补齐 —— 大封面、元数据全字段、标签、简介、文件路径、开始阅读入口。

## 一、这一版做了什么

| 层 | 改动 |
| --- | --- |
| 核心（`bookshelf-core`） | 新增 `db::BookDetail`（25 个字段 + `tags: Vec<String>`）与 `db::book_detail(conn, quick_hash)` |
| 桌面（`apps/desktop`） | 新增命令 `book_detail(key)`，注册进 `invoke_handler`；`app_info` 增 `detail` 启动参数（自动化核对用） |
| 前端（`ui/index.html`） | 新增右侧详情抽屉 `.detail`：大封面 / 基础信息 / 元数据表 / 标签 chips / 简介滚动区 / 文件路径 + 复制 / 开始阅读 / ✕ / ESC |
| CLI（`bookshelf-cli`） | 新增 `detail <db> [--key H]`，与面板同源取数，便于无界面核对 |

交互约定：

- **单击** 卡片或列表行 → 打开详情抽屉（右侧滑入，不遮挡左栏导航）
- **双击** → 跳过详情，直接进阅读器（保留原来的快捷路径）
- 抽屉里点「开始阅读」→ 关闭抽屉并进阅读器；点「复制路径」→ 写剪贴板，按钮文字临时变「已复制」
- `Esc` 关闭抽屉；抽屉打开时再点另一本书，内容原地替换（用 `detailBook` 句柄丢弃过期异步结果，避免串书）

## 二、取数链路

```mermaid
flowchart LR
  A[前端 showDetail b] --> B[invoke book_detail key]
  B --> C{library.db 存在?}
  C -- 否 --> D[返回 None]
  C -- 是 --> E[db::open_readonly]
  E --> F[db::book_detail]
  F --> G[books LEFT JOIN series 取主行]
  G --> H[book_tags JOIN tags 取标签]
  H --> I[BookDetail 序列化回前端]
  I --> J[渲染抽屉：封面走 /thumb/key，字段走返回 JSON]
```

要点：

1. **只读打开**：详情只查不写，用 `open_readonly`（`SQLITE_OPEN_READ_ONLY`），不影响扫描/落库写入。
2. **系列名走 LEFT JOIN**：`books.series_id` 是外键，面板要显示中文系列名而不是 id。
3. **卷次 `COALESCE(volume, volume_raw)`**：老库只写了 `volume_raw`（原始字符串），新库写 `volume`（数值），一次取全。
4. **标签容错**：`book_tags` / `tags` 在某些库可能为空或缺失，查询失败一律 `unwrap_or_default()`，标签区自动隐藏，不阻断面板。
5. **封面仍走协议**：`/thumb/<key>` 已带缓存与原子写，面板直接复用；`onerror` 时退化成书名占位块，不出现破图。

## 三、字段口径（与 1.1.7 详情面板对齐）

| 面板项 | 取值 | 说明 |
| --- | --- | --- |
| 标题 / 副标题 | `title` / `subtitle` | 空则标题显示「(无标题)」 |
| 作者 | `author_raw` | 原始作者串，保留「王小波;李银河」这种多作者写法 |
| 系列 / 卷次 | `series.name` / `COALESCE(volume, volume_raw)` | 无系列留空，不占行 |
| 出版社 / 出版日期 / ISBN | `publisher` / `publish_date` / `isbn` | 空值行自动省略（`rowOf` 过滤） |
| 语言 / 页数 | `language` / `page_count` | |
| 格式 / 大小 | `format` / `file_size` | 大小按 KB 展示（与列表列一致） |
| 状态 | `read_state` | `unread / reading / finished` 映射为中文 |
| 收藏 | `favorite` | 仅收藏时显示一行 |
| 元数据来源 | `meta_source` | `embedded` = 从 EPUB 内 OPF 读出 |
| 更新时间 | `updated_at`，缺则 `added_at` | 库里是 TEXT（RFC3339），原样展示 |
| 标签 | `book_tags JOIN tags` | chips 展示，无标签则整块不显示 |
| 简介 | `description` | 无简介时提示「库里没有记简介（R4 抓取元数据时补）」 |
| 文件 | `file_path` | 等宽小字，可滚动，支持一键复制 |

## 四、实测

CLI 与真实库（`_audit\db-copy\library.db`，1906 行）：

```text
> bookshelf-cli detail <db> --key <quick_hash>
详情读取 0 ms
  标题      心理学大纲
  作者      1832-
  出版      1920
  格式/大小 epub / 272 KB
  状态      unread / 收藏 false
  标签      []
  路径      F:\E-book\1832-1920\心理学大纲 (2185)\1832-1920 - 心理学大纲.epub
```

界面（实机截图 `_audit\r3-detail.png`，启动参数 `--search=王小波 --detail`）：

- 搜索「王小波」后自动打开第一本《爱你就像爱生命》的详情
- 面板显示：封面大图（可点击缩略图来源一致）、`王小波;李银河 · EPUB · 227 KB`
- 元数据表：作者 / 出版社「北京理工大学出版社」/ 出版日期 `2011-03` / ISBN `9787564041663` / 语言 `zh-CN` / 格式 / 大小 / 状态 / 元数据来源 `embedded` / 更新时间
- 简介区显示兜底文案（该库未存简介），文件路径完整可读
- 底栏「开始阅读」「复制路径」常驻，列表区域仍可继续点击切书

## 五、踩坑

- **异步串书**：抽屉是复用的同一个 DOM，快速连点两本书时先发的请求可能后返回。用 `detailBook` 保存当前书对象，回调里比对引用，不一致就丢弃结果。
- **字段缺失导致面板塌陷**：一开始把所有字段都写死成 `<dt>/<dd>`，空值会留下大片空白行。改成 `rowOf()` 统一判空后跳过，面板高度随信息量自适应。
- **`page_count` 类型**：库里是整数列但可能为 NULL，`row.get::<_, Option<i64>>` 才不会 `Invalid column type Null`。
- **详情不该触发解析**：最初想复用 `open_book` 拿目录，但那会顺带生成章节预览文件（写盘 + 耗时）。本版详情只查库，目录留到 R5-04 目录面板统一做。

## 六、下一步

- **R3-08 批量操作**：网格/列表多选（Ctrl 点选、Shift 连选、全选），批量加标签、改状态、移入回收站、重抓元数据；需先补 `db` 侧批量写接口与「可撤销」的设计。
- R3 收尾后进入 **R4 扫描与元数据**：增量扫描（quick_hash + mtime + size）、在线抓取、元数据编辑与 OPF 写回。
