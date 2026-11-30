# 书格 Rust 核心（R0 → R2-03）

> 这是新客户端的技术线起点，**不替代** `E:\BookShelf` 下现有的 Python/PySide6 客户端。
> 迁移策略见 `docs/书格-Rust迁移-R0骨架.md`，目录解析见 `docs/书格-Rust迁移-R1-01-目录解析.md`，
> 封面与正文见 `docs/书格-Rust迁移-R1-02-封面与正文.md`，资源协议见 `docs/书格-Rust迁移-R1-04-资源协议.md`，
> CFI 见 `docs/书格-Rust迁移-R1-05-CFI.md`，缩略图见 `docs/书格-Rust迁移-R1-06-缩略图.md`：
> 老客户端继续可用，Rust 核心逐个模块接管，达到功能对等后再下线老代码。

## 目录

```text
rust/
├── Cargo.toml                  # workspace
├── crates/
│   ├── bookshelf-core/         # 共享核心（格式无关）
│   │   └── src/
│   │       ├── model.rs        # BookManifest / Metadata / Chapter / ResourceEntry
│   │       ├── hash.rs         # quick_hash / full_md5（与 Python 逐字节一致）
│   │       ├── scan.rs         # 目录扫描 + 增量比对
│   │       ├── db.rs           # SQLite（只读旧库 / v5 建表 / books 表 upsert）
│   │       ├── naming.rs       # 命名与归档路径规则
│   │       ├── book.rs         # 按需读取：章节正文 / 资源 / 封面（只读，保留 ZIP 句柄）
│   │       ├── cover.rs        # 封面落盘缓存（原子写，键为 quick_hash）
│   │       ├── rewrite.rs      # 章节内相对引用 → bookshelf://res/ 协议 URL
│   │       ├── cfi.rs          # CFI 解析 / 生成（与 foliate-js 双向一致）
│   │       ├── thumb.rs        # 封面缩略图（256×384 JPEG，原子写缓存）
│   │       └── parser/         # EbookParser trait + epub / epub_toc / text / fallback
│   └── bookshelf-cli/          # 命令行验证器
└── README.md
```

## 能力

| 能力 | 状态 | 说明 |
|---|---|---|
| `quick_hash` / `full_md5` | 已实现 | 公式与 `app/core/hashing.py` 完全一致，有测试锁死 |
| 目录扫描 | 已实现 | 递归、隐藏过滤、体积过滤、扩展名过滤、增量比对 |
| SQLite | 已实现（R2-03 增写入） | 只读打开旧库；新库按 v5 DDL 建表；`upsert_books` 幂等写 books 表 |
| 命名规则 | 部分实现 | 非法字符/清理/模板渲染/路径上限；NFKC、国别、冲突后缀留待后续 |
| EPUB 解析 | 已实现 | OPF 元数据、书脊、资源、封面；包内路径大小写不敏感校正 |
| EPUB 目录 | 已实现（R1-01） | NAV + NCX 双后端、层级、锚点、章节标题回填、标题兜底 |
| 封面取字节 + 缓存 | 已实现（R1-02） | 四级兜底（含顺封面页取图）、原子落盘、quick_hash 为键 |
| 按章取正文 / 资源 | 已实现（R1-03） | `EpubBook` 一次打开、按章返回原样 XHTML、任意资源取字节 |
| 资源协议 / 路径重写 | 已实现（R1-04） | `../Images/x.jpg` 改写为 `bookshelf://res/OPS/Images/x.jpg`；缺失引用可上报 |
| TXT / MD 解析 | 已实现 | GB18030/UTF-8 嗅探、章节切分、字符偏移定位 |
| PDF / MOBI / AZW3 / DOCX | 降级 | 只产文件名级记录 + warning，不假装能读 |
| CFI 生成/解析 | 已实现（R1-05） | parent,start,end 三段式；23 条老库真实 CFI 往返一致，与 foliate-js 双向一致 |
| 封面缩略图 | 已实现（R1-06） | 256×384 JPEG 等比裁切；24 ms/本；按尺寸命名、命中即跳过 |
| 静态预览 | 已实现（R2-00） | `preview` 一条命令导出书库页 + 阅读页，零依赖 |
| Tauri 壳 / Web 前端 | 已实现（R2-01/02） | 书库网格 + 阅读页 + 位置记忆 |

## 常用命令

```powershell
# 编译与测试
cd E:\BookShelf\rust
cargo build
cargo test --workspace

# 单文件指纹（与 Python 对拍用）
.\target\debug\bookshelf-cli.exe hash "D:\书库\活着.epub"

# 扫描目录
.\target\debug\bookshelf-cli.exe scan "D:\书库" --min-size-kb 50

# 解析单本书
.\target\debug\bookshelf-cli.exe parse "D:\书库\活着.epub"

# 渲染一章（引用已改成协议 URL）并看引用清单
.\target\release\bookshelf-cli.exe render "D:\书库\活着.epub" "OPS/chapter1.xhtml"

# 全书章节渲染 + 计时
.\target\release\bookshelf-cli.exe renderall "D:\书库\活着.epub"

# CFI 自检（解析 / 生成 / 章节对齐）
.\target\release\bookshelf-cli.exe cfi parse "epubcfi(/6/30!/4,/12/1:88,/16/1:59)"
.\target\release\bookshelf-cli.exe cfi index "D:\书库\活着.epub"

# 封面缩略图
.\target\release\bookshelf-cli.exe thumb  "D:\书库\活着.epub" --dir .\_thumbs
.\target\release\bookshelf-cli.exe thumbs "D:\书库" --out-dir .\_thumbs --limit 200 --verbose

# 只读检查现有库（不会写）
.\target\debug\bookshelf-cli.exe db-check "$env:APPDATA\BookShelf\library.db"

# 按 v5 结构新建空库（只在临时目录用）
.\target\debug\bookshelf-cli.exe init-db .\_tmp\new.db
```

## 三条硬约束

1. **迁移期 Rust 端只读旧库**。`library.db` 的主写方仍是 Python 客户端，避免双写打架。
2. **核心不排版**。`BookManifest` 只描述"有什么"，不描述"长什么样"；分页、字体、翻页动画归 Web 层。
3. **第三方 crate 一律包在 trait 后面**。`ebook-rs`、`docboss`、`trad`、`kittentts` 这些还是 0.x，
   直接散落在业务代码里以后换不动。
