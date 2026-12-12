# 书格 BookShelf

本地电子书库与阅读器。**Rust 核心 + Tauri 2 桌面壳 + 纯静态 Web 前端**，单个安装包约 11 MB（含全部前端资源与字体子集），不依赖额外运行时，不做云端上传。

![书格书库界面](docs/09-截图与素材/screenshots/library.png)

- 当前版本：**0.1.94**（[BookShelf-v0.1.94](https://github.com/zhengquanstudio/BookShelf/releases/tag/v0.1.94)，见 `apps/desktop/tauri.conf.json`）
- 许可：GPL-3.0-or-later
- **技术路线（LOCKED，换账号 / 换 AI 会话接手先读）**：[书格-技术路线与跨端开发规约-v1](docs/01-总纲与规约/书格-技术路线与跨端开发规约-v1-2026-12-06.md)（基础栈、Windows/macOS/Linux/Android/iOS/Web/Docker 各平台路线、网盘同步、发布与日志规约） · [版本日志索引](docs/版本日志/README.md) · [开发目录规范](docs/开发目录规范.md)（文档/产物/skill 各放哪里）

## 现在能做什么（v0.1.92）

| 能力 | 状态 |
| --- | --- |
| Markdown `parse_metadata` 按 YAML → 首个 H1 → 文件名回退，作者缺失补「未知作者」 | ✅ 0.1.92 |
| DOCX 经 html5ever 二次清洗补齐表格结构，宽表固定布局并可横向滚动 | ✅ 0.1.92 |
| 推送 `v*` 标签后由 GitHub Actions 自动构建并发布 Windows NSIS 安装包 | ✅ 0.1.92 |
| Markdown 解析 YAML Front Matter 的 `title` / `author`，缺失时回退首个 H1 与文件名 | ✅ 0.1.91 |
| DOCX 从 `docProps/core.xml` 补书名 / 作者，残缺表格自动补齐 `td` / `tr` | ✅ 0.1.91 |
| DOCX 经 docboss 输出语义 HTML，H1 切章、H2/H3 保留目录层级，列表 / 表格 / 脚注 / 图片可读 | ✅ 0.1.90 |
| DOCX 复用 HTML 阅读容器，划线以 `char_offset` 定位并跨重开恢复 | ✅ 0.1.90 |
| Markdown 经 comrak 输出 GFM HTML，H1 切章、H2/H3 保留目录层级，本地图片可读 | ✅ 0.1.89 |
| Markdown 复用 EPUB 阅读容器，划线以 `char_offset` 定位并跨重开恢复 | ✅ 0.1.89 |
| `EbookParser` 统一元数据 / 正文 / 资源 API，EPUB / TXT 经 trait 对象分派 | ✅ 0.1.88 |
| `StorageBackend` 只读存储抽象与本地文件系统实现，保留旧导入与打开行为 | ✅ 0.1.88 |
| 文件关联：推荐 / 可选 / 仅打开三档，设置页逐项开关、立即生效 | ✅ 0.1.86 |
| 绿色版首次启动关联向导；安装版登记「打开方式」候选 | ✅ 0.1.86 |
| 双页两张独立纸面 + 中缝凹槽；单页 / 双页 / 连续三模式页边距统一 | ✅ 0.1.86 |
| 阅读器顶栏平铺、正常文档流全宽；封面流纵向瀑布流；表头列宽双向拖拽 | ✅ 0.1.86 |
| 元数据清洗：剥 HTML、剪推广段、版权页联系信息不进简介 | ✅ 0.1.85 |
| 清洗留原值：书名 / 出版社 / 简介可「查看原始值」并一键恢复 | ✅ 0.1.85 |
| 套装册数识别（套装共N册 / 全N册 / 第1-N册），主标题去册数、归档文件夹带册数 | ✅ 0.1.85 |
| 卷号模板五选项：`.1` / `.01` / `（一）` / `[1]` / 不输出 | ✅ 0.1.85 |
| 导入模式：复制 / 移动 / 移动进系统回收站；移动前全文 MD5 复核 | ✅ 0.1.84 |
| 导入即算 full_md5 落库；查重按 quick + full 两级判定 | ✅ 0.1.84 |
| 重复选优六级评分：EPUB 优先 + 元数据评分，体积只作次要依据 | ✅ 0.1.84 |
| 书库目录外置：默认 `%USERPROFILE%\Documents\BookShelf\Library`，安装目录不建 Library | ✅ 0.1.83 |
| 左侧菜单精简：只留系列 / 标签分面，统计 / 笔记 / 书签 / 回收站提升为一级入口 | ✅ 0.1.83 |
| 目录扫描（递归 / 隐藏过滤 / 体积过滤 / 扩展名过滤 / 增量比对） | ✅ |
| 文件指纹 `quick_hash`（前 64 KB + 体积） | ✅ |
| EPUB 解析：OPF 元数据、书脊、资源、四级封面兜底 | ✅ |
| EPUB 目录：NAV + NCX 双后端、层级、锚点、标题回填 | ✅ |
| 按章正文、任意包内资源取字节、章节相对路径重写 | ✅ |
| 封面缩略图 256×384（短边贴满、居中裁切、不放大） | ✅ |
| CFI 解析与生成（`parent,start,end` 三段式） | ✅ |
| SQLite：按 v5 表结构建库、`books` 表幂等写入 | ✅ |
| 书库网格界面、章节阅读页、目录侧栏 | ✅ |
| 阅读位置记忆（重启后回到原处） | ✅ |
| 设置备份 / 恢复（SQLite `app_settings` + 备份包 `settings.json`） | ✅ 0.1.73 |
| 多书库目录：命名 / 计数 / 左栏分组 / 增删 | ✅ 0.1.74 |
| 封面缩略图磁盘缓存（二次启动免解析、拔盘仍显示） | ✅ 0.1.74 |
| 脚注气泡（同章 / 跨章）与章内小节目录 | ✅ 0.1.75 |
| 顶栏「添加书籍▾ / 书库▾」下拉、设置入左栏、封面三档自适应 | ✅ 0.1.76 |
| 主题 / 命名模板点击即生效、语言下拉、出版日期只留年月日 | ✅ 0.1.76 |
| 本地文件多选 / 粘贴文本导入 | ✅ 0.1.76 |
| 左栏四段折叠 + 6 类分面（丛书 / 语言 / 格式 / 出版方 / 大小 / 页数） | ✅ 0.1.77 |
| 列表扩 5 列、书籍 / 分面右键菜单、从行起拖连选 | ✅ 0.1.77 |
| 分面重命名合并、批量编辑只改一列、新建书库文件夹 | ✅ 0.1.77 |
| Windows NSIS 安装包 | ✅ |
| 列表视图 / 分类 / 搜索 / 筛选 / 排序 | ✅ 0.1.77 |
| 元数据抓取与编辑、OPF 写回 | ✅ 0.1.78（4 源在线抓取 + 打分合并，写回留备份） |
| 阅读设置、书签、笔记、朗读、统计 | ✅ 0.1.75–0.1.78（朗读走系统语音，保持离线） |
| PDF / MOBI / AZW3 渲染 | ✅（PDF 走前端 pdf.js；MOBI / AZW3 正文由 Rust 解析） |

完整路线见 [路线图](docs/01-总纲与规约/路线图.md)。

## 下载

到 [Releases](https://github.com/zhengquanstudio/BookShelf/releases) 下载：

```
BookShelf-Setup-Windows-0.1.92.exe
```

> 0.1.92 发布页：[BookShelf-v0.1.92](https://github.com/zhengquanstudio/BookShelf/releases/tag/v0.1.92)。历史版本 0.1.91 见 [Release](https://github.com/zhengquanstudio/BookShelf/releases/tag/书格-BookShelf-v0.1.91)。

安装包命名统一为 `BookShelf-Setup-Windows-<版本号>.exe`。Windows 10/11，x64，全机安装（`tauri.conf.json` 的 `installMode: perMachine`）。

## 从源码构建

需要 Rust 1.85+、Node.js（Tauri CLI 与静态前端重建）。

```powershell
npm i -g @tauri-apps/cli@2

cd apps/desktop
node ui/build.mjs
tauri build --bundles nsis
# 产物：target/release/bundle/nsis/BookShelf_<版本>_x64-setup.exe
```

只想跑起来看效果：

```powershell
cargo build --release
.\target\release\bookshelf-desktop.exe --root=D:\你的书库目录
```

命令行验证器（不依赖界面，用于回归）：

```powershell
cargo build --release
.\target\release\bookshelf-cli.exe scan  <书库目录> --json
.\target\release\bookshelf-cli.exe parse <某本.epub>
.\target\release\bookshelf-cli.exe thumb <某本.epub> --out .\thumbs
```

## 目录结构

```text
.
├── Cargo.toml                 # workspace
├── crates/
│   ├── bookshelf-core/        # 格式无关核心
│   │   └── src/
│   │       ├── model.rs       # BookManifest / Metadata / Chapter / ResourceEntry
│   │       ├── hash.rs        # quick_hash / full_md5
│   │       ├── scan.rs        # 目录扫描 + 增量比对
│   │       ├── db.rs          # SQLite 建表 / 只读检查 / books 表 upsert
│   │       ├── naming.rs      # 命名与归档路径规则
│   │       ├── book.rs        # 按需读取章节 / 资源 / 封面
│   │       ├── cover.rs       # 封面落盘缓存（原子写）
│   │       ├── rewrite.rs     # 章节相对引用 → bookshelf://res/
│   │       ├── cfi.rs         # CFI 解析 / 生成
│   │       ├── thumb.rs       # 封面缩略图缓存
│   │       └── parser/        # EbookParser trait + epub / epub_toc / text / fallback
│   └── bookshelf-cli/         # 命令行验证器
├── apps/
│   └── desktop/               # Tauri 2 桌面壳
│       ├── src/main.rs        # 命令 + 自定义协议（thumb / res / chapter）
│       ├── ui/index.html      # 静态前端源码入口
│       ├── ui/build.mjs       # 无依赖前端重建脚本，生成 ui/dist
│       ├── ui/js/reader-extras.js  # 0.1.75 脚注 / 章内小节纯函数
│       ├── ui/js/constants.js      # 0.1.76 排序 10 项等常量
│       └── tauri.conf.json
└── docs/                      # 路线图、打包与发版说明、截图
```

以下目录**不进版本库**（见 `.gitignore`），只在本机存在：

| 目录 | 用途 |
| --- | --- |
| `target/` | Cargo 构建缓存 |
| `archive/` | 历史快照：`_archive/python-1.1.7-full`（Python 1.1.7 完整可运行快照）、`python-repo-git`（Python 仓完整 `.git`）、`workbuddy-memory` |
| `audit/` | 发布物料、测试书库、验收截图、`_audit/.gh-token` |
| `references/` | 9 个同类开源项目源码，只读，用于对照实现（AGPL/GPL，只能借思路） |
| `releases/` | 本地留档的安装包 |

`legacy/python/`（**进版本库**）存放 Python 1.1.7 遗留规则与测试：`app/{core,net,services,db}` + `tests/`，可独立跑 pytest，不参与 Rust 构建。迁移待办见 `docs/01-总纲与规约/书格-整改总纲-v6-2026-12-05.md`。

## 架构要点

- **三层分工**：解析归一化（Rust，`bookshelf-core`）→ 渲染呈现（Web 前端，iframe + 自定义协议）→ 扩展能力（Rust trait 插件化，后续）。
- **静态前端、无 npm 业务依赖**：`node ui/build.mjs` 每次删除并重建 `frontendDist: "ui/dist"`，仅复制静态资源并调整 ES Module 入口路径；不需要 dev server。
- **自定义协议**：`/thumb/<key>`、`/res/<key>/<包内路径>`、`/chapter/<key>/<href>`，章节里的相对图片引用在读取时被重写成绝对资源 URL。
- **只读优先**：扫描、解析、渲染全部无副作用；写库走显式命令（`bookshelf-cli import`），不碰历史库。

## 许可证

GPL-3.0，见 [LICENSE](LICENSE)。
