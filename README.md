# 书格 BookShelf

[![版本](https://img.shields.io/badge/version-0.2.7-blue.svg)](https://github.com/zhengquanstudio/BookShelf/releases/tag/v0.2.7)
[![平台](https://img.shields.io/badge/platform-Windows%20x64-0078d4.svg)](https://github.com/zhengquanstudio/BookShelf/releases)
[![CI](https://github.com/zhengquanstudio/BookShelf/actions/workflows/ci.yml/badge.svg)](https://github.com/zhengquanstudio/BookShelf/actions/workflows/ci.yml)
[![许可证](https://img.shields.io/badge/license-GPL--3.0--or--later-green.svg)](LICENSE)

本地优先的个人电子书书库与桌面阅读器。

![书格书库界面](docs/09-截图与素材/screenshots/library.png)

## 简介

书格把本机电子书扫描成书库，按作者 / 分类 / 系列整理，提供卡片、封面、列表三种视图与筛选排序，并以网页排版阅读。所有书籍与元数据留在本机，全程离线、不需要登录、不上传用户数据。

技术栈为 **Rust 核心 + Tauri 2 桌面壳 + 纯静态 Web 前端**，单个安装包约 19 MB，不依赖额外运行时。新账号 / 新会话接手先读：[技术路线规约（LOCKED）](docs/01-总纲与规约/书格-技术路线与跨端开发规约-v1-2026-12-06.md) · [版本日志索引](docs/版本日志/README.md) · [开发目录规范](docs/开发目录规范.md) · [项目硬约束](PROJECT_CONSTRAINTS.md)。

## 功能特性

### 书库管理

- 递归扫描本机目录，隐藏 / 体积 / 扩展名过滤，增量比对。
- `quick_hash`（前 64 KB + 体积）与 `full_md5` 两级指纹查重，六级选优评分，复制 / 移动 / 移进回收站。
- 按命名模板归档到作者 / 系列目录；SQLite `library_roots`（v9）登记多书库，支持命名、计数、增删与切库。
- 书内 OPF / CIP 版权页优先，在线四源补全，打分合并、写回留备份、清洗可查看原值。
- 磁盘缩略图缓存 `thumbs/`(256×384) 与 `thumbs-fit/`(512×768)，二次启动免解析、拔盘仍显示。
- 无封面统一占位：右上角格式徽章 + 按格式渐变底 + 中间书名；设计令牌补齐（间距 / 字号 / 封面 / 格式渐变），首页 / 书库网格 / 列表 / 详情四处封面统一。
- 首页三行自适应铺满、在读书架 2–3 行自适应；左侧「新增」入口与「全部 / 新增」互斥高亮；列表表格列宽修复（1400 窗口实测不再被裁切）。

### 阅读器

- 按章正文与目录（NAV + NCX 双后端；Markdown / DOCX 为 H1 切章、H2-H3 层级）。
- 定位与恢复：EPUB 用 CFI、MD/DOCX 用 `char_offset`、PDF 用页码 + 归一化矩形；进度记忆、脚注气泡。
- 单页 / 双页 / 连续三模式、中缝凹槽、横排右起 / 竖排右起、字号 / 行距 / 主题 / 页眉页脚；默认单页，顶栏默认隐藏、鼠标到顶部滑出，左上角统一封面 / 书名 / 作者 / ⓘ，底栏统一进度条 / 页码 / 搜索。
- 翻页：slide / cover / none 动画；PDF 支持点击书页左右 30% 翻页、滚轮翻页、关闭按钮，边距与双页书脊 gap 与 EPUB 一致；纸白 / 羊皮 / 护眼 / 夜间主题在 EPUB / PDF / MD / DOCX / HTML / FB2 全格式一致。
- PDF 由内置 pdf.js 渲染，支持翻页、缩放、文字选区、划词高亮 / 笔记 / 书签；顶栏书签 / 笔记 / 搜索入口与侧栏三页签（目录 / 书签 / 笔记）可用。
- 划词菜单为单行横条（4 色高亮 + 笔记 + 复制引用 + 翻译占位 + 书签），颜色跟随阅读主题，靠近视口边缘自动翻转 / 夹紧，点击已有高亮可查看 / 编辑 / 删除笔记，重开自动恢复。

### 内容管理

- 笔记与书签新增 / 编辑 / 删除 / 定位 / 导出，阅读统计与笔记页计数同口径；主窗口笔记 / 书签页列出 EPUB / PDF 条目并支持定位跳转；PDF 摘录导出只显示用户笔记，不泄漏定位元数据 JSON。
- 主界面左栏分为「书库 / 内容管理 / 分类」三组（主页、全部、新增、在读、待读、收藏、归档；笔记、书签、统计），离线帮助弹窗。
- 列表 / 网格 / 封面流三视图共用一套模式状态（localStorage 持久化），筛选 / 排序 / 分页跨页继承。
- 书库搜索与书内搜索闭环：书库搜索覆盖书名 / 作者 / 标签 / ISBN（180ms 防抖、回车、清空、保留筛选排序）；EPUB 与 PDF 书内搜索支持匹配数、上一个 / 下一个、上下文与跳页，无文本层 PDF 明确提示。
- 分面筛选、多列排序、右键菜单、批量操作与撤销、回收站。
- 主题 / 强调色 / 封面尺寸自适应、语言、文件关联三档、备份与恢复（含 `settings.json`）。

## 格式能力矩阵

以下为真实支持状态，未实现的格式不夸大。

| 格式 | 阅读 | 目录 | 进度记忆 | 划词笔记 | 备注 |
| --- | --- | --- | --- | --- | --- |
| EPUB / KEPUB | ✅ | ✅ | ✅ | ✅ | 一等支持，CFI 定位、写回留备份；书签 / 笔记 / 书内搜索 / 主题全支持 |
| PDF | ✅ | ✅ | ✅ | ✅ | 内置 pdf.js 渲染，翻页 / 缩放 / 主题 / 划词高亮 / 书签 / 侧栏三页签 / 书内搜索；**扫描版无文本层时不可搜索 / 不可划词**，搜索会明确提示；元数据仅取 PDF Info dict（含 Publisher / ISBN），缺失则回退文件名——不做前 N 页文本启发式、不联网匹配 |
| MOBI / AZW3 | ✅ | ✅ | ✅ | ⛔ | 仅限无 DRM 文件可阅读；划词笔记暂不支持 |
| TXT | ✅ | ⚠️ | ✅ | ⚠️ | 纯文本降级目录 |
| Markdown (MD) | ✅ | ✅ | ✅ | ✅ | GFM，`char_offset` 划线定位 |
| DOCX | ✅ | ✅ | ✅ | ✅ | 一等支持，表格兜底 |
| HTML / HTM / XHTML | ✅ | ⚠️ | ✅ | ✅ | 走文本渲染容器，脚本与外链一律不加载；纯文本降级目录 |
| FB2（含 .fb2.zip） | ✅ | ✅ | ✅ | ✅ | 0.2.5 一等支持，整本渲染章节 + 内嵌图片 |
| CBZ | ✅ | ⚠️ | ✅ | ⛔ | 图片漫画视图，单页 / 双页，无文本划词 |
| CBR / CHM / OCR / RTF | ⛔ | ⛔ | ⛔ | ⛔ | 暂缓，仅解析占位；RTF 标「有限支持」尚未实装 |

> ✅ 支持　⚠️ 部分支持　⛔ 暂不支持。带 DRM 的电子书一律不支持。

## 快速开始

### 环境要求

- Windows 10/11 x64
- 从源码构建需 Rust 1.85+ 与 Node.js（仅用于重建静态前端，前端本身零 npm 业务依赖）

### 下载运行

到 [Releases](https://github.com/zhengquanstudio/BookShelf/releases) 下载最新版安装包 `BookShelf-Setup-Windows-x64-0.2.7.exe`；绿色版用 `BookShelf-Portable-Windows-x64-0.2.7.zip`。校验和与构建清单见 Release 附件 `SHA256SUMS` / `BUILD-MANIFEST.json`，本地归档在 `dist/v0.2.7/`。全机安装（`installMode: perMachine`），全程离线，不需要登录。

> 当前版本 v0.2.7（已发布）；见 [Release 页](https://github.com/zhengquanstudio/BookShelf/releases/tag/v0.2.7)。

### 从源码构建

```powershell
npm i -g @tauri-apps/cli@2

cd apps/desktop
node ui/build.mjs          # 生成 ui/dist（frontendDist 指向它）
tauri build --bundles nsis
# 产物：target/release/bundle/nsis/BookShelf_0.2.7_x64-setup.exe
```

> 改了 `apps/desktop/ui/` 下任何一行，都必须先 `node ui/build.mjs` 再 `tauri build`——前端在编译期嵌入，`ui/dist` 不会自动刷新。CI 已加「测试前先构建 ui/dist」这一步。

只想跑起来看效果：

```powershell
cargo build --release
.\target\release\bookshelf-desktop.exe --root=D:\你的书库目录
```

命令行验证器（不依赖界面，用于回归）：

```powershell
.\target\release\bookshelf-cli.exe scan  <书库目录> --json
.\target\release\bookshelf-cli.exe parse <某本.epub>
.\target\release\bookshelf-cli.exe thumb <某本.epub> --out .\thumbs
```

质量门禁：

```powershell
cargo fmt --all -- --check
cargo clippy -p bookshelf-core -p bookshelf-cli --all-targets -- -D warnings
cargo test --workspace
```

## 项目结构

```text
.
├── Cargo.toml                      # workspace：core + cli + desktop
├── PROJECT_CONSTRAINTS.md          # 改造硬约束
├── crates/
│   ├── bookshelf-core/             # 格式无关核心（约 46 个模块）
│   │   └── src/
│   │       ├── parser/             # EbookParser trait + epub / text / markdown / docx / mobi / pdf / fallback
│   │       └── model.rs hash.rs scan.rs db.rs naming.rs cfi.rs notes.rs bookmarks.rs stats.rs roots.rs backup.rs ...
│   └── bookshelf-cli/              # 命令行验证器（scan / parse / thumb）
├── apps/desktop/
│   ├── src/main.rs                 # Tauri 命令 + 自定义协议（thumb / res / chapter / pdf 字节）
│   ├── ui/index.html               # 静态前端源码入口
│   ├── ui/build.mjs                # 无依赖前端重建脚本，输出 ui/dist
│   ├── ui/js/                      # ipc.js / settings.js / main-home.js / format.js / roots.js ...
│   ├── ui/styles/                  # base / shell / panels / reader.css
│   └── tauri.conf.json
├── dist/<版本>/                    # 按版本归档：exe + zip + SHA256SUMS + BUILD-MANIFEST.json
├── docs/                           # 九类文档 + 版本日志（见开发目录规范）
├── scripts/                        # 打包与发版脚本
├── audit/                          # 验收与发布物料（gitignore）
├── archive/                        # Python 1.1.x 历史快照（gitignore，不参与构建）
└── references/                     # 同类开源项目源码，只读参考（gitignore）
```

架构要点：

- **三层分工**：解析归一化（Rust `bookshelf-core`）→ 渲染呈现（静态前端 + iframe + 自定义协议）→ 扩展能力（Rust trait 插件化，后续）。
- **技术栈锁定**：Tauri v2 + Rust + 原生 ES Module JS，禁止引入 React / Vue / Next / Vite / TS 构建链，禁止把 EPUB 解析搬到前端。
- **前后端唯一通道**：`apps/desktop/ui/js/ipc.js`，业务代码不直接写 Tauri API / fetch。
- **静态前端、无 npm 业务依赖**：`node ui/build.mjs` 重建 `ui/dist`，不需要 dev server。
- **只读优先**：扫描 / 解析 / 渲染无副作用；写库走显式命令，备份先于写回。
- **跨平台路线**：Windows 优先做稳；Web/Docker、macOS/Linux、网盘同步属后续阶段，见技术路线规约。

## 已知限制

- 带 DRM 的电子书不支持，也不会尝试绕过（含加密 PDF）。
- 扫描版 PDF 未做 OCR：页面可正常渲染、翻页、缩放，但没有文本层，不可搜索 / 划词，书内搜索会提示「该书无文本层，暂不支持搜索」。
- PDF 元数据只从文件内嵌的 Info dict 提取（Title / Author / Publisher / ISBN 等），缺字段时回退文件名；**不解析正文前几页做书名 / 作者启发式，也不联网匹配**，因此无 Info dict 的 PDF 书名可能就是文件名。
- MOBI / AZW3 可打开阅读，但划词笔记暂不支持。
- FB2（含 .fb2.zip）与 HTML 已可完整阅读；CBZ 走漫画视图（无划词）；CBR / CHM / RTF / OCR 仍暂缓。
- 网盘 / 云同步、跨平台（macOS / Linux / Web）尚未实现；目前只发布 Windows x64 安装包。
- 同内容多副本在批量操作中仍按 key 覆盖全部副本，尚未支持按 id 独立选中。
- 当前正式版为 v0.2.7；历史版本见 [Release 页](https://github.com/zhengquanstudio/BookShelf/releases)。

## 许可证与致谢

GPL-3.0-or-later，见 [LICENSE](LICENSE) 与 [NOTICE](NOTICE)。阅读器 PDF 渲染使用 Mozilla pdf.js（Apache-2.0）。
