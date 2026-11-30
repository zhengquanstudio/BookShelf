# 书格 Rust 迁移 · R1-01 目录解析

> 日期：2026-11-30
> 分支：`feat/rust-core-r0`（沿用，尚未合并）
> 前置：`docs/书格-Rust迁移-R0骨架.md`（R0 已跑通扫描/指纹/旧库/EPUB 基础解析）
> 范围：只做目录与标题，不动 UI，不动正文渲染，不写旧库。

## 1. 结论先行

EPUB 目录这条最影响"看起来像不像书"的环节已经补上，且**没有一处靠猜**：

1. **EPUB3 nav 与 EPUB2 NCX 双后端都实现**，随机 120 本真实书 **120/120 都拿到了目录**，0 本降级。
2. **每本平均标题率 96.9%**（章节合计 12703，已命名 10030，全局 79.0%——差值主要来自扫描版漫画这类"一章一张图"的书）。
3. 顺带修掉 R0 的一个真 bug：**包内路径大小写不一致**导致 3/40 本书整本解析失败，现在按真实 ZIP 文件名校正，0 失败。
4. 新增章节标题兜底：目录没覆盖到的章节，读它自己文档里的 `h1/h2/title`，90/120 本做到"章节全带标题"。

## 2. 实测数据

| 项目 | 结果 |
|---|---|
| 单元测试 | `cargo test --workspace` → **20 passed / 0 failed**（R0 是 12） |
| 抽样范围 | `F:\E-book` 随机 120 本 EPUB |
| 有目录 | **120 / 120** |
| 章节全带标题 | **90 / 120** |
| 完全降级为文件名记录 | **0** |
| 每本平均标题率 | **96.9%** |
| 全书解析耗时 | 平均 **~160–180 ms/本**（release，单进程冷启动） |
| 大书样本 | 《中华传统文化大百科》486 章、500+ 目录项：**485/486 带标题**，506 ms |
| toc_kind 分布 | 120 本全是 `ncx`（EPUB2 存量仍占绝对多数） |

> 覆盖率口径说明：全局 79% 会被"一章一张图"的扫描书拉低（一本 1500 章的漫画目录只有 122 项）。
> 看**每本平均标题率**更接近用户体感。

## 3. 做了什么

```mermaid
flowchart LR
  ZIP[EPUB zip] --> CT[container.xml]
  CT --> OPF[OPF]
  OPF --> META[元数据]
  OPF --> SPINE[书脊 → chapters]
  OPF --> NAVID[nav_id / spine@toc]
  NAVID --> TOCDOC{目录文档}
  TOCDOC -->|EPUB3| NAV[epub_toc::parse_nav]
  TOCDOC -->|EPUB2| NCX[epub_toc::parse_ncx]
  NAV --> ENT[TocEntry 标题+目标+层级]
  NCX --> ENT
  ENT --> MAP[按目标路径回填章节标题]
  ENT --> TOCV[manifest.toc 目录树]
  SPINE --> FILL[标题兜底：读 h1/h2/title]
  FILL --> CH[chapters 全带标题]
```

| 模块 | 变化 |
|---|---|
| `parser/epub_toc.rs` | **新增**。`parse_nav` / `parse_ncx` → `Vec<TocEntry{title, href, level}>` |
| `parser/epub.rs` | 定位目录文档、解析、回填章节标题、标题兜底、包内文件名索引 |
| `model.rs` | `Chapter` 新增 `fragment`（`#anchor`），`BookManifest.toc` 开始有内容 |
| `bookshelf-cli` | `parse` 输出新增 `toc_entries` / `toc_kind` / `titled_chapters` / `first_toc` |

## 4. 踩坑与设计取舍（可直接复用）

| 问题 | 现象 | 处理 |
|---|---|---|
| nav 里混入地标 | 目录里出现"封面/版权/致谢" | 只取 `epub:type="toc"` 的 `<nav>`；没有才退回第一个 |
| NCX 父子顺序倒置 | 子节点先于父节点输出 | 父节点的 `</navPoint>` 在子节点之后才闭合；改为**打开第一个子节点时先落盘父节点** |
| 文本节点被 trim | `第二章 <span>转角</span>` → `第二章转角` | `trim_text(false)`，取原始字符后再折叠空白（顺带修好 `第` + `一章` 被插空格） |
| 路径大小写 | `container.xml` 写 `ops/fb.opf`，包内是 `OPS/fb.opf` → **整本解析失败** | 建"小写 → 真实名"索引，OPF/资源/章节/目录路径全部校正为真实名 |
| 百分号编码 | `Text/%E4%B8%AD.xhtml` | 解码候选 + 原名候选，先查索引再读 |
| `<title>` 就是书名 | 每章标题都变成"巨流河" | 兜底顺序 h1 → h2 → title，且与书名相同则丢弃 |
| 漫画类 1500 章 | 逐篇读文档太慢 | 未命名章节 > 900 时跳过兜底并记 warning（实测 486 章只花 506 ms） |

## 5. 已知缺口

- **不带标题的少量章节**：扫描版漫画（一章一张图）、卷首分隔页，目录里本就没有条目，兜底也读不出 h1，属于源文件问题，不强行造标题。
- **CFI 仍未实现**：`locator_scheme` 声明 `Cfi`，但 `fragment` 只是 `#anchor` 原文，还没有 EPUB CFI 生成/解析（R1-02）。
- **目录去重未做**：部分书目录里同一文件出现多次（带不同 anchor），`manifest.toc` 会保留全部条目，这是对的（导航需要），但 UI 侧要按 `level` 处理折叠。
- **未做 PDF/MOBI 目录**：仍是降级记录。

## 6. 下一步（已按"先能看到东西"重排）

| 编号 | 任务 | 验收标准 |
|---|---|---|
| R1-02 / R1-03 | 封面落盘 + 按章取正文 ✅ 已完成 | 见 `docs/书格-Rust迁移-R1-02-封面与正文.md` |
| R1-04 | 资源协议 + 章节内相对路径重写 | 章节打开后图片/样式齐全，无 404 |
| R1-05 | CFI 生成与解析（EPUB3 优先，EPUB2 回落到章节+anchor） | 同一位置在 Rust 生成与 foliate-js 解析可互认 |
| R1-06 | 封面缩略图（前端或 Tauri 侧） | 2947 本批量生成，无封面走占位图 |

> 顺序调整说明：CFI 是"定位准不准"，封面和正文是"有没有东西可看"。
> 先在 Tauri 壳里能让一本书翻起来，再回来补定位精度。

## 7. 复现命令

```powershell
cd E:\BookShelf\rust
cargo test --workspace          # 20 passed
cargo build --release

# 单本看目录
.\target\release\bookshelf-cli.exe parse "F:\E-book\齐邦媛\巨流河 (1043)\齐邦媛 - 巨流河.epub"

# 批量：随机 120 本统计目录与标题覆盖率
# 脚本：workspace\toc_bench.ps1（-Count 120）
```
