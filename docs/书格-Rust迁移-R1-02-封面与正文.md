# 书格 Rust 迁移 · R1-02/R1-03 封面与正文按需读取

> 日期：2026-11-30
> 分支：`feat/rust-core-r0`
> 前置：R0 骨架、R1-01 目录解析
> 顺序调整：原计划先做 CFI，改为**先做"能看到东西"的两件事**——封面与按章取正文。CFI 是定位精度问题，封面和正文是"有没有"的问题。

## 1. 结论先行

新客户端要显示一个书架，缺的从来不是元数据，而是三样东西：**封面图、章节正文、图片资源**。这三样现在都能从 Rust 直接取出来：

1. **封面 120/120 全部取到**（随机 120 本真实书，0 失败、0 无封面），平均 83 ms/本。
2. **封面四级兜底**跑通：前三级（`meta name=cover` / `properties=cover-image` / id 含 cover 的图片）覆盖绝大部分；第四级顺着 `cover.xhtml` 里的 `<img>` 再读一层，把此前判为"无封面"的 8/60 本救了回来（60 本样本 51 → 59）。
3. **按章取正文可用**：`read_chapter` 返回原样 XHTML 与锚点，实测多本书首章 0 失败。
4. **封面缓存二次命中 40/40**，键用 `quick_hash`，文件改名不失效；写入走临时文件 + rename，不会读到半截文件。

## 2. 实测数据

| 项目 | 结果 |
|---|---|
| 单元测试 | **27 passed / 0 failed**（R1-01 是 20） |
| 封面抽样 | 120 本随机真实 EPUB → **有封面 120、无 0、出错 0** |
| 封面体积 | 合计 21.1 MB，平均约 180 KB/张 |
| 封面耗时 | 平均 **83 ms/本**（含解压、写缓存） |
| 缓存二次命中 | **40/40**，40 本共 5.7 s（主要是进程冷启动） |
| 章节读取 | 抽样 3 本首 3 章：**9/9 成功**，分别 4.5 K / 2.7 K / 72.7 K 字符 |

## 3. 接口

```rust
// 打开一次，保留 ZIP 句柄；翻页不必重新解压
pub struct EpubBook { /* zip, 包内名索引, opf_dir, cover_href */ }

impl EpubBook {
    pub fn open(path: &Path) -> Result<Self>;
    pub fn cover_href(&self) -> Option<&str>;
    pub fn read_cover(&mut self) -> Result<Option<ResourceBytes>>;     // 没有封面返回 None，不报错
    pub fn read_resource(&mut self, href: &str) -> Result<ResourceBytes>; // 图片/字体/CSS
    pub fn read_chapter(&mut self, href: &str) -> Result<ChapterSource>;  // 原样 XHTML + 锚点
}
```

| 类型 | 字段 |
|---|---|
| `ResourceBytes` | `href`（包内真实路径）、`media_type`、`bytes` |
| `ChapterSource` | `href`、`fragment`、`media_type`、`text` |

配套工具：

- `book::guess_media_type(path)` — 按扩展名判 MIME
- `book::image_ext(media_type, href)` — 落盘用的后缀
- `CoverCache::new(dir)` / `.store(key, ext, bytes)` / `.file_for(key, ext)` / `.has(key, ext)`

CLI 验证命令：

```powershell
bookshelf-cli cover <epub> [--cache <dir>] [--out <file.jpg>]
bookshelf-cli cat   <epub> <href> [--chars 400]
bookshelf-cli res   <epub> <href> [--out <file>]
```

## 4. 封面四级兜底（真实库最有价值的一条）

```mermaid
flowchart TB
  A[meta name=cover] -->|命中| OK[cover_href]
  A -->|空| B[properties=cover-image]
  B -->|命中| OK
  B -->|空| C[id 含 cover 的 image 条目]
  C -->|命中| OK
  C -->|空| D{有 cover 页面 xhtml?}
  D -->|有| E[读页面里的 img src / svg image href]
  E --> F[按页面目录解析相对路径]
  F --> OK
  D -->|没有| NONE[无封面]
```

为什么必须加第四级：大量 EPUB2 的书里，图片条目就叫 `pic1.jpg`、`img_01.jpg`，没有任何 cover 语义，只有一个 `cover.xhtml` 包着 `<img src="../Images/pic1.jpg"/>`。只看 manifest 会把这类书判成"没封面"——实测 60 本里就有 8 本属于这种情况。

## 5. 缓存设计

| 决策 | 原因 |
|---|---|
| 键 = `quick_hash` | 与 Python 版同算法，改文件名不失效；一书本一图 |
| 扩展名从资源名取，取不到按 MIME 补 | 真实库 `jpg`/`jpeg` 混用，落盘后缀要真实 |
| 临时文件 + rename | 杀进程不会留下半截图，前端也不会读到 0 字节 |
| 键只保留字母数字与 `_-` | 防止 `../` 穿越；顺带有测试锁死 |
| 不做缩略图 | 核心不处理像素（R0 硬约束），缩放交前端/图像层 |

## 6. 已知缺口

- **CSS / 字体路径未重写**：`read_chapter` 返回的是原始 XHTML，里面的 `../Images/x.jpg`、`<link href="../Styles/main.css">` 还是包内相对路径。前端必须有一个**资源协议**（如 `bookshelf://resource/<book_id>/<包内路径>`）来解析这些相对引用，否则章节会缺图缺样式。这是 R1-04 要解决的第一件事。
- **无缩略图**：书架网格要 3:4 小图，得在前端或 Tauri 侧另做一次缩放；`cover-cache` 里存的是原图（平均 180 KB，2947 本约 500 MB，可接受但要给清理策略）。
- **未做章节内图片懒加载**：一次只取一章正文是对的，但一章里的图还是在渲染时逐张取。
- **CFI 仍未实现**（原 R1-02 顺延到 R1-04）。

## 7. 下一步

| 编号 | 任务 | 验收标准 |
|---|---|---|
| R1-04 | 资源协议 + 相对路径重写 | 章节打开后图片/样式全在，无 404；任意一章抽 3 张图都能取到 |
| R1-05 | CFI 生成与解析 | 同一位置 Rust 生成、foliate-js 解析可互认 |
| R1-06 | 封面缩略图（前端或 Tauri 侧） | 2947 本批量生成，无封面走占位图 |

## 8. 复现命令

```powershell
cd E:\BookShelf\rust
cargo test --workspace          # 27 passed
cargo build --release

$exe = ".\target\release\bookshelf-cli.exe"
& $exe cover "F:\E-book\齐邦媛\巨流河 (1043)\齐邦媛 - 巨流河.epub" --cache "E:\BookShelf\_audit\cover-cache"
& $exe cat   "F:\E-book\齐邦媛\巨流河 (1043)\齐邦媛 - 巨流河.epub" "OPS/chapter3.html" --chars 200
```
