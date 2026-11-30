# 书格 Rust 迁移 · R0 骨架与验证

> 日期：2026-11-30
> 基线：`E:\BookShelf` @ `feat/1.2-reading-loop`，Python 客户端 1.1.7 未改动
> 目标：在不影响老客户端的前提下，把 Rust 核心跑通到"能扫描、能打指纹、能读旧库、能解析真实 EPUB"。

## 1. 结论先行

R0 已经跑通，而且三个关键兼容点全部实测通过：

1. **指纹兼容**：Rust `quick_hash` / `full_md5` 与 Python `app/core/hashing.py` 输出**逐字节相同**（同一文件对拍一致），旧库 1872 本书的 `quick_hash` 不需要重算。
2. **旧库只读兼容**：Rust 以只读模式打开 `%APPDATA%\BookShelf\library.db`，读到 `schema_version=5`、`integrity_check=ok`、1872 本书。
3. **真实书解析可用**：随机抽 40 本真实 EPUB，**40/40 拿到书名**，合计 6218 个章节，平均 202 ms/本。

所以"保留老代码、新代码逐步接管"这条路在技术上是走得通的，不是纸面方案。

## 2. 实测数据

| 项目 | 结果 |
|---|---|
| 工具链 | rustc 1.100.1 (stable-x86_64-pc-windows-msvc) / cargo 1.100.1 |
| 依赖源 | rsproxy.cn 镜像（`~/.cargo/config.toml`），首次全量编译约 2 分钟 |
| 单元测试 | `cargo test --workspace` → **12 passed / 0 failed** |
| 指纹对拍 | `README.md`：quick `6d95ccb4…342f`、full `1ab65546…e350`，与 Python 完全一致 |
| 旧库检查 | `schema_version=5`、`integrity=ok`、`books=1872` |
| 目录扫描 | `F:\E-book` 下 2947 个候选、3 个过小跳过；与 Python `os.walk` 计数**完全一致** |
| 扫描耗时 | release **3.8 s**（含每个文件 64KB 指纹）；debug 81.5 s（仅用于开发） |
| EPUB 抽样 | 40 本随机真实 EPUB：成功 40、失败 0、带 warning 6、章节合计 6218、平均 202 ms/本 |
| 产物体积 | `bookshelf-cli.exe` release **2.4 MB** 单文件 |

> 说明：Python 那个 2.2 s 只是 `os.walk` 计数，没算指纹；Rust 的 3.8 s 是**含 2947 次哈希**的全流程，两者不可直接比。

## 3. 架构与边界

```mermaid
flowchart TB
  subgraph Old[老客户端 1.1.7 · 继续可用]
    PY[PySide6 界面 + QWebEngine 阅读]
    PYC[Python 扫描/解析/归档]
    PYW[(library.db 主写方)]
  end

  subgraph New[Rust 技术线 · R0]
    CLI[bookshelf-cli 验证器]
    subgraph Core[bookshelf-core]
      MODEL[model · BookManifest]
      HASH[hash · quick/full]
      SCAN[scan · 遍历/增量]
      DB[db · 只读旧库 / v5 建表]
      NAME[naming · 规则]
      PARSE[parser · trait + epub/text/fallback]
    end
  end

  subgraph Future[R1 之后]
    TAURI[Tauri 壳]
    WEB[Web 书架 + 阅读器]
    TTS[TTS / 翻译 trait]
  end

  PY --> PYW
  CLI --> Core
  Core -. 只读 .-> PYW
  TAURI --> Core
  WEB --> TAURI
  TTS --> Core
```

### 三条硬契约（R0 已落地）

| 契约 | 含义 | 为什么必须有 |
|---|---|---|
| **只读旧库** | 迁移期 Rust 端 `open_readonly`，不写 `library.db` | 避免 Python 与 Rust 双写打架；主写方始终是 Python |
| **核心不排版** | `BookManifest` 只描述"有什么章节/资源/封面"，不产出 HTML 片段、不分页、不算行高 | 排版必须留 Web 层，否则以后换阅读器要重写核心 |
| **第三方 crate 包在 trait 后** | `EbookParser` / 后续 `TtsEngine`、`TranslationProvider` | ebook-rs、docboss、trad、kittentts 都还是 0.x，不隔离就换不动 |

## 4. 模块现状

| 模块 | 文件 | 状态 | 说明 |
|---|---|---|---|
| 书籍模型 | `model.rs` | ✅ | `BookFormat` / `Metadata` / `Chapter` / `ResourceEntry` / `BookManifest` / `LocatorScheme` |
| 指纹 | `hash.rs` | ✅ | 与 Python 同公式，含测试锁死；改动会立刻被测试拦下 |
| 扫描 | `scan.rs` | ✅ | 递归、隐藏过滤、体积过滤、扩展名过滤、`diff_incremental`（新增/变更/删除/未变） |
| 数据库 | `db.rs` | ✅ | 只读旧库、`inspect` 报告、`init_schema` 建 v5 全套表（含 v2–v5 增量列） |
| 命名规则 | `naming.rs` | ⚠️ 部分 | 已有：非法字符、控制符、模板渲染、空括号清理、长度上限、`plan_target`。<br>未做：NFKC、噪声括号、国别口径、卷号语义、冲突后缀探测 |
| EPUB 解析 | `parser/epub.rs` | ⚠️ 基础 | 已有：OPF 元数据（title/creator/language/publisher/date/identifier→ISBN）、书脊→章节、manifest→资源、封面（三级兜底：meta cover → `cover-image` → id 含 cover 的图片）。<br>未做：NAV/NCX 目录标题、CFI 生成、正文按章读取 |
| TXT/MD | `parser/text.rs` | ✅ | UTF-8/GB18030 嗅探、中文"第N章/序章"切章、字符偏移定位 |
| PDF/MOBI/AZW3/DOCX | `parser/fallback.rs` | ⚠️ 降级 | 只产文件名级元数据 + warning，**不假装能读**；这是刻意的，避免给出"能打开但排版全乱"的假象 |
| CLI | `crates/bookshelf-cli` | ✅ | `hash` / `scan` / `parse` / `db-check` / `init-db` |

## 5. R1–R5 路线与验收

每个阶段都能单独验证、单独发开发版，不追求一次做完。

### R1 · 核心补齐（让解析"够用"）

| ID | 任务 | 验收 |
|---|---|---|
| R1-01 | EPUB3 NAV / EPUB2 NCX 目录标题解析 | 抽样 40 本中，章节标题非空比例 ≥ 85% |
| R1-02 | CFI 生成与解析（章节 + 锚点） | 同一位置写入→读出→定位误差 0 章 |
| R1-03 | 封面提取 + 缓存目录落盘 | 40 本中封面落盘成功率 ≥ 90%，尺寸统一为长边 600px |
| R1-04 | 正文按章读取接口（`read_chapter`） | 只读单章，不整本加载；1 万章节级书内存峰值 < 200 MB |
| R1-05 | 命名规则补齐（NFKC、噪声、冲突后缀） | 与 Python `naming.clean_text` 在 100 条样本上输出一致 ≥ 98% |

工期：3–5 天（含对拍）。

### R2 · 新库与迁移（让 Rust 能独立存数据）

| ID | 任务 | 验收 |
|---|---|---|
| R2-01 | 新客户端数据目录（`%APPDATA%\书格新名\`）与 v5 结构建库 | 空库初始化 → `db-check` 通过 |
| R2-02 | 旧库导入（只读源库 → 写新库） | 1872 本书、authors/series/tags/reading_state/bookmarks 全量导入，条数一致 |
| R2-03 | 增量扫描落库 | 二次扫描 0 新增；改一个文件只重扫 1 本 |
| R2-04 | 迁移日志与回滚 | 导入失败可一键回到空库，旧库不受影响 |

工期：4–6 天。

### R3 · Tauri 壳 + 书架（第一版能看见东西）

| ID | 任务 | 验收 |
|---|---|---|
| R3-01 | Tauri v2 工程（Windows）+ Web 前端骨架 | 双击出窗口，冷启动 < 1.5 s |
| R3-02 | 书架列表/网格（读 Rust 库） | 1872 本书列表滚动 60fps，筛选/搜索可用 |
| R3-03 | 书籍详情 + 封面显示 | 点书出详情，封面从核心取 |
| R3-04 | 文件选择/导入/扫描入口 | 选目录 → 扫描 → 入库全流程闭环 |

工期：7–10 天（UI 是大头）。

### R4 · 阅读器接入（最关键的一步）

| ID | 任务 | 验收 |
|---|---|---|
| R4-01 | Web 阅读器接入（Epub.js 先落地，foliate-js 备选） | 40 本抽样全部可打开，无白屏 |
| R4-02 | 进度回写（CFI → 新库 `reading_state`） | 关闭重开回到原位置 |
| R4-03 | 书签/高亮/笔记 | 新建→重启→仍在 |
| R4-04 | 阅读时长统计接入 `reading_sessions` | 挂机不虚增（沿用 M1 的空闲截断口径） |

工期：10–14 天。**这一步做完才算"新客户端能替代老客户端"的一半。**

### R5 · 格式扩展与听书翻译

| ID | 任务 | 验收 |
|---|---|---|
| R5-01 | PDF 后端（先 PDF.js 渲染，Rust 只给页码/元数据） | 100 页 PDF 翻页不卡，目录/页码正确 |
| R5-02 | MOBI/AZW3 后端（`ebook-rs` 试接，包一层 trait） | 抽样 20 本，文本可读率 ≥ 80% |
| R5-03 | 系统 TTS（`tts` crate / `tauri-plugin-tts`） | 中英文朗读可暂停/续读，无无声失败 |
| R5-04 | 翻译 provider（接口先留，默认不装模型） | 选中即译走通，模型体积为 0 |

工期：14–20 天，可按格式拆开单独发版。

## 6. 已知缺口与风险

| 风险 | 现状 | 处理 |
|---|---|---|
| EPUB 无目录标题 | 40 本中 6 本带 warning，章节标题为空 | R1-01 解决；当前 UI 可先显示"第 N 节" |
| 40 本样本仍是 EPUB 单一格式 | PDF/MOBI 未真解析 | R5 前不做承诺；UI 上明确"简化模式" |
| 该 40 本平均 202 ms 含进程启动 | 批量并发后会更低 | R2 引入并行，不阻塞主线程 |
| 中文路径/长路径 | 已用 `Path` 处理，未专门压测 | R2 加 260 字符边界用例 |
| `quick_hash` 一改就全量重扫 | 已被测试锁死 | 保持公式不动；若要改必须带版本号迁移 |
| ebook-rs / docboss 等 0.x | 尚未引入 | 先 EBookParser trait 包住再试接 |

## 7. 复现命令

```powershell
cd E:\BookShelf\rust
cargo test --workspace
cargo build --release

.\target\release\bookshelf-cli.exe db-check "$env:APPDATA\BookShelf\library.db"
.\target\release\bookshelf-cli.exe scan "F:\E-book" --min-size-kb 50
.\target\release\bookshelf-cli.exe parse "F:\E-book\齐邦媛\巨流河 (1043)\齐邦媛 - 巨流河.epub"
```

## 8. 下一步建议

按顺序做 **R1-01（目录标题）+ R1-02（CFI）+ R1-03（封面落盘）**，这三项决定"新客户端能不能看得像书"；
R2 的迁移脚本可以并行开工，因为它不依赖 UI。

不建议现在跳去做 Tauri 界面：核心还缺目录和 CFI，界面做出来也只能看假数据。
