# 书格 Rust 迁移 R4-08：ISBN 校验转换 + 文件名推断 + 批量清洗

版本：v0.1.15　日期：2026-12-01　分支：feat/rust-core-r0

## 目标

把零散在文件名里的元数据利用起来，同时把 ISBN 这一列从「字符串」变成「可校验的标识」：

1. ISBN-10 / ISBN-13 校验位计算与双向转换，统一存 13 位。
2. 从文件名保守推断书名、作者、卷号。
3. 一条批量清洗通道：ISBN 归一 + 空字段补齐，默认干跑可回滚，只改库不动书文件。

## 1. ISBN（`crates/bookshelf-core/src/isbn.rs`）

- `compact()` 只保留数字与 `X`，容忍 `ISBN:`、连字符、全角符号。
- `isbn10_check_digit` / `isbn13_check_digit`：13 位必须 978/979 开头，权重 1/3 交替。
- `is_valid_isbn10` / `is_valid_isbn13`：位数、字符集、前缀、校验位全查。
- `isbn10_to_13`：加 978 前缀重算校验位；`isbn13_to_10`：979 段无法回 10 位，返回 `None`。
- `normalize_isbn`：10 位合法转 13 位，13 位合法原样保留，非法一律 `None`。
- `display_isbn`：`3-3-4-3` 分组，供详情抽屉展示。

单测覆盖：合法/非法、带连字符前缀、10↔13 双向、`X` 校验位（`097522980X` → `9780975229804`）、垃圾串、分组显示。

## 2. 文件名推断（`naming.rs`）

`InferredMeta { title, author, series, volume }` + `infer_from_filename()`，规则按顺序：

1. 去扩展名 → 下划线转空格。
2. 逐层剥尾部噪声括号：`(Z-Library)`、`【epub】`、`(扫描版)`、`(精校)`、纯数字年份。
3. 尾部作者括号：`活着 (余华)` / `活着（余华）`；国籍标签（`[美]`）不当作者，保留给下一步。
4. 开头 `[作者] 书名` / `【作者】书名`。
5. `作者 - 书名`：左侧 ≤24 字、无数字、无冒号逗号、不含「第/卷/合集/套装」。
6. 尾部卷号：`第2卷`、`第 3 册`、`第4部`、`第5集`，作者剥离之后再取，避免 `三体 第2卷 (刘慈欣)` 漏卷号。
7. 书名开头序号：`01 活着` → `活着`。
8. `tidy_name` 收敛空白与尾部标点。

**保守原则**：认不出的字段留空；`series` 暂不做推断（恒 `None`），避免误合并系列。

## 3. 批量清洗（`cleanup.rs`）

`CleanReport`：

| 字段 | 含义 |
| --- | --- |
| `applied` | 是否落库 |
| `isbn_checked` / `isbn_fixed` / `isbn_invalid` | 检查数 / 写法被归一数 / 非法数 |
| `filename_checked` | 有空字段、参与推断的书数 |
| `title_filled` / `author_filled` / `volume_filled` | 补上的字段数 |

`clean_library(conn, apply)`：

- 事务内先扫非回收站且 ISBN 非空的书籍，`normalize_isbn` 合法但写法不同才更新；**非法不清空、不猜**。
- 再扫非回收站书籍，title/author 为空或 volume 为空时用 `file_name` 推断，**只补空字段，不覆盖已有**；补卷号时 `volume_raw = '第N卷'`。
- `apply=false` 只统计不 commit，适合先看报告。

## 4. 入口

- CLI：`bookshelf-cli clean <library.db> [--apply]`
- 桌面：`clean_library` 命令 + 工具栏「清洗」按钮，toast 直接给出六项计数。
- 作者实体归一仍走 R4-07 的 `normalize`，清洗只动字段。

## 5. 验证

- 单测：`cargo test -p bookshelf-core --lib` → **88 passed**（新增 10 条：ISBN 6、推断 2、清洗 2）。
- 真库副本（1872 本）：

| 项 | 干跑 | apply | 再跑（幂等） |
| --- | --- | --- | --- |
| ISBN 检查 | 936 | 936 | 936 |
| ISBN 修正 / 非法 | 0 / 0 | 0 / 0 | 0 / 0 |
| 补作者 | 295 | 295 | 0 |
| 补卷号 | 4 | 4 | 0 |
| 耗时 | 7 ms | 17 ms | 7 ms |

库里 936 条 ISBN 本来就是干净的 13 位（历史抓取已去分隔符），所以修正是 0；非法为 0 说明这批数据全部校验通过。为验证「非法保留」与「10→13」，单测里单独造了 `9780306406158`（错校验位）和 `0-306-40615-2`（10 位带连字符）。

- 界面：WebView2 CDP 真点「清洗」，toast 返回 `ISBN 检查 936·修正 0·非法 0｜补书名 0·作者 295·卷号 4`，1872 本不变，按钮恢复「清洗」。

## 6. 踩坑记录

- `strip_trailing_noise` 用 `pos+1 .. len-1` 切括号内容，遇到全角 `）`/`【】` 直接 panic（3 字节字符），改为按 `open.len_utf8()` / `close.len_utf8()` 计算边界。
- 开头 `[美]` 被当作作者剥掉，只留下「美」；加 `is_country_tag()` 白名单（美英法德日俄苏意加澳韩印中台港 + `…国`），国籍标签不单独成作者。
- 卷号必须在作者剥离之后提取，否则 `三体 第2卷 (刘慈欣)` 的 `第2卷` 会被尾部作者括号逻辑吃掉。
- 书名序号裁剪曾按字符数切字节，`01 红楼梦` 之外的多字节标题会 panic，改成 `char_indices().nth(i)` 取字节位置。
- 一次 UPDATE 里同时写 `volume` 和依赖 `volume IS NULL` 的 `volume_raw`，SQLite 按旧值求值导致 `第N卷` 落不下去；拆成独立语句，并加 `WHERE volume IS NULL` 防覆盖。

## 7. 产物

- `BookShelf-Setup-Windows-0.1.15.exe`
- `BookShelf-Portable-Windows-0.1.15.zip`
- tag `书格-BookShelf-v0.1.15`
