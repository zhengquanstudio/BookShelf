# 书格 Rust 迁移 · R4-03 元数据抽取补强（v0.1.10）

> 目标：让 PDF / MOBI / AZW3 在书架里不再是"只有文件名"的记录。
> 范围：只做元数据，不做正文渲染（PDF 分页渲染留在 R8-01，KF8 正文留给 R8-02）。

## 一、平台模块抽出（前置重构）

新增 `crates/bookshelf-core/src/platform.rs`，把原来散落在扫描器与桌面壳里的平台差异收口：

| 能力 | 接口 | Windows | macOS | Linux |
| --- | --- | --- | --- | --- |
| 数据目录 | `data_dir()` | `%APPDATA%\BookShelf` | `~/Library/Application Support/BookShelf` | `$XDG_DATA_HOME/BookShelf` 或 `~/.local/share/BookShelf` |
| 回收站 | `trash_dir()` | `<数据目录>\trash` | 同左 | 同左 |
| 隐藏判定 | `is_hidden(path, root, meta)` | `.` 前缀 + Hidden 属性 | `.` 前缀 | `.` 前缀 |
| 平台名 | `name()` | `windows` | `macos` | `linux` |
| 根前缀 | `root_prefix()` | 去尾部 `\` / `/` | 同左 | 同左 |

另支持 `BOOKSHELF_DATA_DIR` 环境变量覆盖数据目录，供测试、便携版和后续移动端壳使用。

改造点：

- `scan.rs` 删除本地 `is_hidden`，改调 `platform::is_hidden`，仍然复用同一份 `Metadata`，不额外 stat
- 桌面端 `library_db()`、`positions_file()`、`appdata_base()`、`trash_root()` 全部走 `platform`，不再直接读 `APPDATA`
- 以后移植 Linux / macOS 只改这一处，扫描与批量逻辑不动

## 二、PDF 元数据（`parser/pdf.rs`）

- 不引入 PDF 引擎，直接扫原始字节里的信息字典键：`/Title`、`/Author`、`/Subject`、`/Keywords`、`/CreationDate`、`/Producer`
- 支持三种字符串形态：`(...)`（含 `\(` `\)` `\\` `\n` `\ooo` 转义与嵌套括号）、`<hex>`、UTF-16BE（BOM 或高位字节）
- `D:20200102...` 归一为 `YYYY-MM-DD`
- 页数按 `/Type /Page` 对象计数，排除 `/Pages`
- 信息字典为空（很多中文 PDF 就是 `/Title()`）时，回落到文件名拆分（`作者 - 书名`），不会把整串文件名当书名
- `meta_source`：有信息字典为 `pdf-info`（confidence 60），否则 `filename`（35）

## 三、MOBI / AZW3 元数据（`parser/mobi.rs`）

- 解析 PalmDB 记录 0 → PalmDOC 头 → MOBI 头（书名偏移/长度、文本编码、locale）
- 解析 EXTH：100 作者、101 出版社、103 简介、104 ISBN、106 出版日期、503 书名、524 语言
- 兼容性处理：规范要求 EXTH 存在时 flags 的 `0x40` 位置位，但 calibre 生成的 MOBI 实测 flags 为 0 却带完整 EXTH，所以额外按 `EXTH` 标识符兜底
- locale 是 Windows LCID，映射常见语言；EXTH 524 为 `und` 时忽略
- 书名优先级：EXTH 503 → MOBI 头 Full Name → 文件名拆分

## 四、实测

真实库样本（`F:\E-book`）：

| 文件 | 结果 |
| --- | --- |
| `红书.mobi` | 书名 红书、作者「（瑞士）荣格（C.G.Jung）」、出版社 北京华章图文信息有限公司、语言 zh |
| `朱镕基答记者问.azw3` | 书名、作者「《朱镕基答记者问》编辑组」、出版社 epub掌上书苑 |
| `罗马史（上卷）.pdf` | 书名 罗马史（上卷）、作者 阿庇安（信息字典为空，走文件名拆分） |

单测：`cargo test -p bookshelf-core` **64 passed**（新增 PDF 2 个、MOBI 1 个、platform 3 个）。

## 五、修复记录

首版 `literal_string()` 在 `(` / `)` 分支忘记自增索引，导致解析进入死循环，测试进程吃满 CPU 把机器卡死；已改为每个分支显式 `i += 1`，并补了括号深度的下溢保护。教训：字节级扫描函数必须保证每条分支都推进索引。

## 六、产物

- 安装包：`BookShelf-Setup-Windows-0.1.10.exe`（3.35 MiB，SHA-256 `9D835AA67B82C5A62F6FEAB3D95BAAE4EB518974D900A33B34EBCBA3DDD42C40`）
- 免安装：`BookShelf-Portable-Windows-0.1.10.zip`
- 版本：`0.1.10`，tag `书格-BookShelf-v0.1.10`
