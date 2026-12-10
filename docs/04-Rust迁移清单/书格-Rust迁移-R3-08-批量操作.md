# R3-08 批量操作（附：启动黑框修复、安装包误报说明）

> 版本：v0.1.7 · 日期：2026-12-01 · 对应里程碑：R3 书库页面对等 / R3-08（R3 收官）
> 本版把「选一批书一起改」补齐，同时修掉两个影响观感的问题：发布版命令行黑框、安全软件误报。

## 一、批量操作做了什么

| 位置 | 改动 |
| --- | --- |
| 核心 `bookshelf-core/src/batch.rs`（新） | `snapshot` / `set_read_state` / `set_favorite` / `add_tags` / `trash` / `untrash` / `restore`，全部按行 id 改、单事务 |
| 桌面命令 | `batch_state`、`batch_favorite`、`batch_tags`、`batch_trash`、`batch_undo`、`batch_undo_available` |
| 前端 | 顶栏「批量」开关；卡片/列表行前的勾选圈；底部操作条；2.6 s 轻提示 toast |
| CLI | `batch <db> --action state|fav|tag --value X [--first N]`，便于无界面计时与回归 |

交互：

- 点「批量」进入多选：单击卡片/行切换勾选，`Shift` 连选（锚点到当前项整段纳入），`Esc` 退出
- 操作条按钮：加标签（输入框，中英文逗号/分号分隔多个）、未读 / 在读 / 已读、收藏、移入回收站、撤销、取消选择
- 操作完成后自动刷新书架并清空勾选；「撤销」只保留最近一步

```mermaid
flowchart TD
  A[勾选 N 本] --> B{选择动作}
  B -- 改状态/收藏/加标签 --> C[快照 books 行: read_state / favorite / tags]
  C --> D[事务内 UPDATE books 或 INSERT book_tags]
  D --> E[把快照写入 batch-undo.json]
  B -- 移入回收站 --> F[文件 rename 到 APPDATA\BookShelf\trash\批次\]
  F --> G[事务内 UPDATE status='trash'（保留原路径）]
  G --> E2[把搬运清单写入 batch-undo.json]
  E --> H[刷新书架 / 提示]
  E2 --> H
  H --> I[点撤销] --> J{记录类型}
  J -- Db --> K[按快照写回 read_state / favorite / 标签集合]
  J -- Trash --> L[按清单把文件搬回原路径, status 复原]
```

## 二、口径与取舍

1. **按行 id 改，不按 quick_hash 改**。库里 `quick_hash` 不唯一（同指纹的重复本共用一个 hash），按 hash 更新会把没勾选的重复本一起改掉、计数也虚高（实测曾出现「选 200 本、改了 277 本」）。现在 `rows_of()` 每个 key 只取一行，界面与数据库计数一一对应。
2. **回收站保留原路径**。文件搬到 `%APPDATA%\BookShelf\trash\<批次>\`，`books.file_path` 不动、只把 `status` 标 `trash`：
   - 书架查询（`query_books` / `facets`）统一过滤 `status <> 'trash'`，进回收站的书从界面消失；
   - 撤销时按原路径搬回，恢复原 `status`（新增/变更/待处理都能还原）；
   - 重新扫描不会因为路径变了而生成重复记录。
3. **撤销一步**。快照/搬运清单写到 `%APPDATA%\BookShelf\batch-undo.json`，撤销成功即删档；重启后按钮仍然可用（文件在即在）。
4. **标签唯一**。`tags.name` 有 UNIQUE 约束，采用「先查、没有则插、再按 name 取 id」，避免把 `last_insert_rowid` 误当标签 id（首版踩过：两个新标签拿到同一个 id，结果只进去一个）。

## 三、实测

CLI 在真实库副本（`_audit\db-copy\library.db`，1906 行）上跑 200 本：

```text
> bookshelf-cli batch <db> --action state --value finished --first 200
已把 200 本设为「已读」（46 ms，快照 200 本）
撤销：已撤销，复原 200 本

> bookshelf-cli batch <db> --action tag --value "批量测试,王小波" --first 200
已给 390 个书-标签关系加上「批量测试、王小波」（52 ms）
撤销：已撤销，复原 200 本
```

- 200 本改状态 46 ms、加两个标签 52 ms（目标 < 3 s）
- 390 = 200×2 减去库里已存在「王小波」标签的 10 条重复关系（`INSERT OR IGNORE` 去重）
- 界面勾选效果见 `_audit\r3-batch3.png`（搜索「王小波」后预选 7 本，底部条显示「已选 7 本」）

## 四、顺手修的两个问题

### 1) 启动弹出黑色 cmd 框

原因：`apps/desktop/src/main.rs` 没有声明 Windows 子系统，Rust 默认按控制台程序链接，双击 exe 就先开一个控制台窗口。

修法：

```rust
// 发布版不要黑框：把入口切到 windows 子系统（debug 版保留控制台方便看日志）
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
```

验证：发布版启动后枚举该进程的可见窗口，只有 `Tauri Window` 与 Tao 的事件窗口，没有 `ConsoleWindowClass`。

### 2) 安装包被杀软报木马

**这不是文件被感染，是启发式误报**，常见于 360 / 火绒 / Defender 对「未签名 + NSIS 自解压壳」的组合：

| 触发点 | 说明 |
| --- | --- |
| 没有代码签名 | exe 与安装包都没做 Authenticode 签名，厂商无法校验发布者，只能按行为打分 |
| NSIS 自解压壳 | 安装包本质是「解压器 + 载荷 exe」，会被解压到临时目录再执行，符合木马投放的行为特征 |
| 无下载信誉 | 新仓库、下载量小、文件哈希在厂商云查杀库里没有记录 |
| 应用会遍历磁盘 | 书库扫描要读 `F:\E-book` 下的几千个文件，行为上像「批量读取文档」，容易被打上可疑标签 |

可选对策（按成本从低到高）：

1. **换免安装 zip**：本版已随 Release 提供 `BookShelf-Portable-Windows-0.1.7.zip`，解压直接运行 `BookShelf.exe`，绕开 NSIS 壳，多数杀软不再拦（SmartScreen 仍可能提示「未知发布者」，选「仍要运行」即可）。
2. **提交误报**：把安装包哈希与下载链接提交给 360（开放平台）、火绒（论坛/邮箱）、微软（Microsoft Defender 提交页），一般 1–3 个工作日解除。
3. **本机加白**：安装目录或安装包加入杀软信任区，仅适合自用。
4. **代码签名**：OV 证书约 ¥1–2k/年、EV 约 ¥3–5k/年，签名后 SmartScreen 与主流杀软基本不再报；这是长期正解，但要花钱和做企业实名。

另：本版给安装包补了 `publisher`（Zhengquan Studio）、`copyright`、`category`、中英文描述等元信息，文件属性里能看到发布者，有助于少数按元信息打分的引擎。

## 五、R3 收官

R3 八个子项（从库读书架、异步化、列表、分类导航、搜索、筛选排序、详情、批量）全部完成，书库界面到 100%。下一步进入 **R4 扫描与元数据**：增量扫描（quick_hash + mtime + size 判定增删改）、扫描跳过规则与日志、PDF/MOBI/AZW3 元数据、在线抓取、元数据编辑与 OPF 写回。
