# 书格 Rust 迁移 · R1-06 封面缩略图

> 前置：R1-05 CFI（`d5225f7`）
> 一句话：**一本 EPUB 的封面约 24 ms 就能压成 256×384、约 26 KB 的 JPEG，33 本连做 0.8 秒。**

## 1. 结论先行

- 缩略图这一环已经能跑，尺寸、体积、视觉都对得上书库卡片的需要：**256×384、17–39 KB/张**，等比裁切不变形。
- 本地实测 **33 本 / 805 ms / 24.4 ms 每本 / 0 失败**，其中 1 本命中缓存直接跳过。
- 只对 **EPUB** 生成缩略图；PDF / AZW3 / MOBI 目前没有封面通道，直接跳过并计数，不再浪费时间"打开然后失败"。
- **顺手发现一个环境问题**：`F:\E-book` 有间歇性 I/O 卡顿/读失败——同一批 60 本复制到本地只成功 33 本，批量缩略图会**随机卡在某一本**（每次卡的书都不同）。换成 `E:` 上的本地副本后全程无卡顿。这不是代码 bug，整库批量前需要先确认盘的健康状态。

## 2. 设计

| 项 | 取值 | 理由 |
|---|---|---|
| 尺寸 | 256×384（2:3） | 书库网格 3–4 列时最省内存又不糊；封面绝大多数是 2:3 |
| 策略 | 短边贴满、长边居中裁切（`fill`） | 拉伸会让封面文字变形，比留白更难接受 |
| 放大小图 | 不放大 | 原件比目标还小就直接原样输出，交给前端 `object-fit` |
| 编码 | JPEG quality 82 | webp 体积更小但解码开销/兼容性权衡；82 在封面上肉眼无差 |
| 文件名 | `{quick_hash}_{W}x{H}.jpg` | 换尺寸不互相覆盖，缓存目录可直连复用；键过滤非字母数字，天然防穿越 |
| 写入 | 临时文件 + rename | 并发生成时不会读到半张图 |
| 缓存 | 已有文件即跳过 | 二次运行整库从几分钟降到秒级 |

```mermaid
flowchart LR
    A["EPUB 文件"] --> B["quick_hash<br/>（缓存键）"]
    B --> C{"缩略图已存在?"}
    C -- 是 --> D["跳过"]
    C -- 否 --> E["EpubBook::open<br/>四级兜底取封面"]
    E --> F{"有封面?"}
    F -- 否 --> G["no_cover 计数<br/>前端用占位卡"]
    F -- 是 --> H["image 解码"]
    H --> I["等比缩放 + 居中裁切"]
    I --> J["JPEG q82 编码"]
    J --> K["原子写 {hash}_{W}x{H}.jpg"]
```

## 3. 接口

```rust
pub const DEFAULT_THUMB_W: u32 = 256;
pub const DEFAULT_THUMB_H: u32 = 384;

pub fn make_thumb(original: &[u8], w: u32, h: u32) -> Result<Vec<u8>>;
pub fn thumb_for_book(book: &mut EpubBook, w: u32, h: u32)
    -> Result<Option<(String, Vec<u8>)>>;   // (cover_href, jpeg)

pub struct ThumbCache { /* root, width, height */ }
impl ThumbCache {
    pub fn new(root, w, h) -> Result<Self>;
    pub fn file_for(&self, key: &str) -> PathBuf;
    pub fn has(&self, key: &str) -> bool;
    pub fn ensure(&self, key: &str, original: &[u8]) -> Result<(PathBuf, bool)>;
    pub fn store(&self, key: &str, jpeg: &[u8]) -> Result<PathBuf>;
}
```

CLI：

```powershell
bookshelf-cli thumb  "F:\E-book\...\巨流河.epub" --dir .\_thumbs --size 256x384
bookshelf-cli thumbs "F:\E-book" --out-dir .\_thumbs --limit 200 --verbose
```

`thumbs` 的输出是 JSON 汇总：`seen / made / cached / no_cover / failed / skipped_non_epub / bytes_written / ms_per_book`。

## 4. 实测

| 场景 | 结果 |
|---|---|
| 单本（`巨流河`，封面 414 KB） | 46 ms → 16.9 KB，256×384 |
| 本地 33 本批量（首次） | 805 ms，32 张，834 KB，24.4 ms/本，0 失败 |
| 本地 33 本批量（二次） | 全部命中缓存，秒级 |
| 大封面（>1 MB） | 39 KB 上限，解码占比最高，未见超 100 ms |
| 坏图 / 空文件 | 返回错误计数，不 panic |

视觉核对（`_audit/thumbs-local` 里最大的那张，《中国最美的地方》）：图版裁切居中、书名与刊名清晰可读，无变形、无拉伸。

## 5. 踩的坑

1. **第一次跑整库"卡死"**：`F:\E-book` 随机在某本书的 `File::open` 上阻塞，CPU 0%、内存平稳，等 5 分钟不动。逐阶段打点后发现是 I/O 层，不是代码；同一批文件复制到本地后完全正常。**结论：F 盘有坏块/掉盘迹象，整库任务前先跑 `Copy-Item` 抽样验证。**
2. **PDF 白跑**：`thumbs` 原先对所有受支持扩展名都 `EpubBook::open`，PDF 必然失败。现在按扩展名分流，只处理 epub，其余计入 `skipped_non_epub`。
3. **`OutputType` 静态链接**：`image` crate 走纯 Rust 解码器，不需要系统 libjpeg，release 体积仍在 3 MB 量级。
4. **幂等性靠文件名**：尺寸写进文件名，避免"改尺寸后旧图还在"这种低级错误。

## 6. 已知缺口

| 缺口 | 影响 | 计划 |
|---|---|---|
| 无封面占位图 | 界面会缺一块 | 前端用 CSS 卡（书名首字 + 渐变底），不生成图片文件 |
| PDF 封面 | PDF 书没有缩略图 | 走 PDF.js 首页渲染，等 PDF 通道打开后补 |
| 缩略图清理 | 书删除后缓存残留 | 后续用 `quick_hash` 对账清理，或按时间 LRU |
| 整库 2947 本 | 未在 F 盘完整跑通（盘不稳） | 建议先镜像到本地盘，再跑全量（本地预计 ~70 s） |

## 7. 复现

```powershell
cd E:\BookShelf\rust
cargo test --workspace                       # 50 passed
cargo build --release

.\target\release\bookshelf-cli.exe thumb  "F:\E-book\齐邦媛\巨流河 (1043)\齐邦媛 - 巨流河.epub" --dir .\_audit\thumbs
.\target\release\bookshelf-cli.exe thumbs "E:\BookShelf\_audit\local-books" --out-dir .\_audit\thumbs-local --verbose
```

## 8. 下一步

R1 阶段"看得见的东西"到此齐了：**目录 → 封面 → 正文 → 资源协议 → 位置(CFI) → 缩略图**。下一步进 **R2：Tauri 壳 + Web 前端最小阅读闭环**，也就是把这六件事接到界面上：

1. 书库页：走 `scan` + `thumb`，网格展示真实封面；
2. 阅读页：`render` 一章 → iframe/`srcdoc` 加载 → 注册 `bookshelf://res/` 协议取图；
3. 位置：读 `reading_state.cfi` → 前端 foliate 定位 → 回写新 CFI；
4. 验收：打开一本真实书、能翻 3 章、图片正常、退出重进回到同一位置。
