# 书格 BookShelf

[![版本](https://img.shields.io/badge/version-0.2.12-blue.svg)](https://github.com/zhengquanstudio/BookShelf/releases/tag/v0.2.12)
[![平台](https://img.shields.io/badge/platform-Windows%20x64-0078d4.svg)](https://github.com/zhengquanstudio/BookShelf/releases)
[![CI](https://github.com/zhengquanstudio/BookShelf/actions/workflows/ci.yml/badge.svg)](https://github.com/zhengquanstudio/BookShelf/actions/workflows/ci.yml)
[![许可证](https://img.shields.io/badge/license-GPL--3.0--or--later-green.svg)](LICENSE)

本地优先的个人电子书书库与桌面阅读器。

![书格书库界面](docs/09-截图与素材/screenshots/v0.2.10-01-home.png)

## 简介

书格 BookShelf 把本机电子书扫描成书库，按作者 / 分类 / 系列整理，提供卡片、封面、列表三种视图与筛选排序，并以网页排版阅读。所有书籍与元数据留在本机，全程离线、不需要登录、不上传用户数据。

技术栈为 **Rust 核心 + Tauri 2 桌面壳 + 纯静态 Web 前端**，单个安装包约 19 MB，不依赖额外运行时。新账号 / 新会话接手先读：[技术路线规约（LOCKED）](docs/01-总纲与规约/书格-技术路线与跨端开发规约-v1-2026-12-06.md) · [版本日志索引](docs/版本日志/README.md) · [开发目录规范](docs/开发目录规范.md) · [项目硬约束](PROJECT_CONSTRAINTS.md)。

## 界面预览（v0.2.10 截图，v0.2.12 沿用同一套外壳）

上图首页之外，阅读界面如下（截图取自 v0.2.10 实际运行界面，窗口 1600×900）。

| 电子书阅读（单页） | 电子书阅读（双页） |
| --- | --- |
| ![电子书阅读单页](docs/09-截图与素材/screenshots/v0.2.10-02-reader.png) | ![电子书阅读双页](docs/09-截图与素材/screenshots/v0.2.10-03-reader-double.png) |
| 顶栏全部为图标，标题居中；自动翻页按钮下方显示倒计时角标 | 双页模式，每页约 600 像素宽，整体居中 |

| PDF 阅读 |
| --- |
| ![PDF 阅读](docs/09-截图与素材/screenshots/v0.2.10-04-pdf.png) |
| PDF 与电子书共用同一套顶栏，右上角为最小化 / 最大化 / 关闭 |

## v0.2.12 更新内容

- **书库级全文搜索**：搜索框新增「书名 / 全文」双模式；全文模式搜进每本书正文，命中句子带高亮片段，点一下打开书并跳到命中章节；中文按 3 字符切分索引，不引入分词依赖。
- **朗读 TTS**：阅读器顶栏耳机按钮一键朗读，支持系统语音（离线）、Edge TTS（免费在线）、自定义 OpenAI 兼容接口三种引擎，逐句高亮跟随、自动翻页 / 滚动，与自动翻页互斥。
- **查词与翻译**：划词打开统一面板，英文短词优先查离线词典（内置 ECDICT 精简词库 + Unihan 拼音，可下载完整词典）、长句优先在线翻译；设置中心新增「翻译与词典」页。
- **窗口拖动修复**：主窗口与阅读窗口顶栏整栏可拖，不再只剩顶部边缘 1–2px。
- **全格式划词**：选中单个字即可弹出划词条；MOBI / AZW3 不支持高亮但仍可复制、查词、翻译；漫画划词明确提示不支持。
- **本轮修复**：阅读器顶栏图标在独立窗口 / 内嵌模式下位置统一；TTS 暂停后继续播放更稳定；拖拽 / 双击外部电子书自动登记并打开阅读器；新导入书籍出现在「最近添加」；Hero 封面与文字自适应。

完整说明与验收记录见 [v0.2.12 更新说明](docs/版本日志/v0.2.12.md)；上一版内容见 [v0.2.11 更新说明](docs/版本日志/v0.2.11.md)。

## v0.2.11 更新内容

- **阅读位置精确定位**：EPUB 阅读位置改为按“句子”记录，换字号、切单 / 双页、关书重开都回到同一句话；书签与摘录同样精确定位。
- **翻页效果**：默认「覆盖」——翻页时旧页作为整页快照停在底层，新页像一张纸从边缘滑入盖住旧页，不再有“文字条被平移”的感觉；「卷页」为实验性效果，仍可切换滑动 / 淡入 / 无动画；系统开启“减少动态效果”时自动不播放。
- **自动翻页**：按钮图标随状态切换（未启动为播放 ▶，运行中为暂停 ⏸）；连续（滚动）模式下所有文字格式统一为平滑连续滚动，不再出现“倒计时结束后跳一屏”；滚轮 / 触摸 / 翻页键会停下自动翻页并恢复播放图标。
- **PDF 与电子书外壳统一**：PDF 搜索 / 书签 / 笔记 / 跳转四个入口移到目录面板右侧，顶栏只留目录；侧栏顶部去重并改用图钉；单页 / 双页 / 连续按钮改为分组样式。
- **漫画 / CBZ**：单页按阅读区等比铺满，双页两张各占一半，不再溢出边距。
- **PDF 大文件**：52 MB 的 PDF 字节改走二进制通道，打开不再经过 JSON 数组，启动到可读明显更快。
- **窗口**：主窗口最小尺寸放宽到 960×600，初始尺寸按显示器可用区域自动收缩，小屏一开不再超出桌面。
- **主页**：首页封面与书籍信息改为纯 CSS 自适应居中；窄窗口下详情抽屉自动收起。

完整说明与验收记录见 [v0.2.11 更新说明](docs/版本日志/v0.2.11.md)；上一版内容见 [v0.2.10 更新说明](docs/版本日志/v0.2.10.md)。

## 功能特性

### 书库管理

- 递归扫描本机目录，按隐藏 / 体积 / 扩展名过滤，增量比对。
- 两级指纹查重（快速指纹 + 完整校验），六级选优评分，支持复制 / 移动 / 移进回收站。
- 按命名模板归档到作者 / 系列目录；支持多个书库的命名、计数、增删与切换。
- 书内版权页 / 内嵌元数据优先，在线四源补全，打分合并、写回留备份、清洗可查看原值。
- 磁盘缩略图缓存，二次启动免解析，拔盘仍显示。
- 无封面图书统一占位：右上角格式徽章 + 按格式渐变底 + 中间书名；首页 / 书库网格 / 列表 / 详情四处封面统一，格式徽章与书签 / 笔记星标分离。
- 左侧菜单固定顺序：主页 / 全部 / 在读 / 新增 / 待读 / 收藏 / 归档；「新增」显示计数并与「全部 / 新增」互斥高亮；Hero 简介预留固定高度、按钮与进度条间距优化；在读书架多行自适应铺满。
- 导入暂存区：支持全部复制 / 全部移动入库（二次确认，真正移动原文件，失败保留原文件）/ 全部跳过 / 先全部入库；行内显示封面占位、低置信度提示，批量栏吸底并实时显示计数。

### 阅读器

- 按章正文与目录；Markdown / DOCX 支持章节与层级目录。
- 定位与恢复：EPUB、Markdown / DOCX、PDF 均支持进度记忆与重开定位；脚注气泡。
- 单页 / 双页 / 连续三模式，横排右起 / 竖排右起，字号 / 行距 / 主题 / 页眉页脚；默认单页。
- 顶栏默认隐藏，鼠标进入顶部区域渐显，只覆盖右侧阅读区且不横跨左侧栏；电子书与 PDF 顶栏均为“左工具 / 居中标题 / 右工具”三栏，按钮全部为图标并带悬停说明，右上角为最小化 / 最大化 / 关闭；左侧栏保留封面 / 书名 / 作者 / 详情入口，不随顶栏移动；底栏统一进度条 / 页码 / 翻页按钮，PDF 底栏只保留一组页码。
- 单页 / 双页 / 连续模式均支持四向边距；双页以中缝分开两页；连续模式首末行不被顶栏 / 底栏遮挡；顶栏半透明覆盖不推动正文布局。
- 翻页：默认「覆盖」效果，整页快照 + 新页滑入，可切换滑动 / 卷页（实验性）/ 淡入 / 无动画；关闭动画仍可点击 / 滚轮翻页；自动翻页按钮在播放 ▶ / 暂停 ⏸ 之间切换，分页模式倒计时显示在按钮下方，连续模式为平滑连续滚动。
- 主题与质感：纸白 / 羊皮 / 护眼 / 夜间主题在 EPUB / PDF / Markdown / DOCX / HTML / FB2 全格式一致；PDF 页面支持纸面纹理 5 档（无 / 细纹 / 横线 / 羊皮纸 / 网格）；全屏退出恢复进入前的窗口状态。
- 搜索统一：EPUB / PDF 左侧栏统一为目录 / 书签 / 笔记 / 搜索页签，书内搜索入口统一为顶栏唯一搜索按钮；旧搜索条、底栏重复搜索按钮与重复页码已移除；PDF 双页等比缩放居中；PDF 存在目录时默认展开目录页签。
- 跳转弹窗：纯数字按页码跳转（超范围提示，不当作百分比）；数字 + 百分号按百分比跳转；输入章节序号 / 章节名 / 首字时列出匹配目录，支持鼠标点击、方向键选择与回车跳转；输入框下方实时显示解析结果。
- PDF 由内置 PDF 渲染器显示，支持翻页、缩放、文字选区、划词高亮 / 笔记 / 书签；支持点击书页左右翻页与滚轮翻页；顶栏提供书签 / 笔记 / 搜索 / 跳转 / 缩放入口。
- 划词菜单为单行横条（4 色高亮 + 笔记 + 复制引用 + 翻译占位 + 书签），颜色跟随阅读主题，靠近边缘自动翻转 / 夹紧；点击已有高亮可查看 / 编辑 / 删除笔记，重开自动恢复；笔记弹窗跟随阅读主题、多行自适应，保存不覆盖 PDF 摘录元数据。
- 笔记操作区：EPUB 侧栏 / PDF 侧栏 / 主窗口笔记页统一横排「复制 / 编辑 / 删除」；EPUB 复制摘录 + 批注，PDF 只复制用户笔记，不包含定位信息；支持行内编辑，保存 / 删除后列表实时刷新；笔记多行显示，上一个 / 下一个按当前可见列表切换。

### 内容管理

- 笔记与书签新增 / 编辑 / 删除 / 定位 / 复制 / 导出，阅读统计与笔记页计数口径一致；主窗口笔记 / 书签页列出 EPUB / PDF 条目并支持定位跳转；PDF 摘录导出与复制只使用用户笔记，不泄漏定位信息；EPUB 划词写笔记后侧栏实时刷新。
- 主界面左栏分为「书库 / 内容管理 / 分类」三组（主页、全部、新增、在读、待读、收藏、归档；笔记、书签、统计），提供离线帮助。
- 列表 / 网格 / 封面流三视图共用一套模式状态，筛选 / 排序 / 分页跨页继承。
- 书库搜索与书内搜索闭环：书库搜索覆盖书名 / 作者 / 标签 / ISBN，支持防抖、回车、清空并保留筛选排序；EPUB 与 PDF 书内搜索支持匹配数、上一个 / 下一个、上下文与跳页，无文本层 PDF 明确提示。
- 分面筛选、多列排序、右键菜单、批量操作与撤销、回收站。
- 主题 / 强调色 / 封面尺寸自适应、语言、文件关联三档、备份与恢复。

## 格式能力矩阵

以下为真实支持状态，未实现的格式不夸大。

| 格式 | 阅读 | 目录 | 进度记忆 | 划词笔记 | 备注 |
| --- | --- | --- | --- | --- | --- |
| EPUB / KEPUB | ✅ | ✅ | ✅ | ✅ | 一等支持，支持定位与写回备份；书签 / 笔记 / 书内搜索 / 主题全支持 |
| PDF | ✅ | ✅ | ✅ | ✅ | 内置 PDF 渲染，支持翻页 / 缩放 / 主题 / 划词高亮 / 书签 / 侧栏四页签 / 跳转 / 书内搜索；**扫描版无文本层时不可搜索 / 不可划词**，搜索会明确提示；元数据仅读取内置信息，缺失时回退文件名，不做正文前几页启发式，也不联网匹配 |
| MOBI / AZW3 | ✅ | ✅ | ✅ | ⛔ | 仅限无 DRM 文件可阅读；划词笔记暂不支持 |
| TXT | ✅ | ⚠️ | ✅ | ⚠️ | 纯文本降级目录 |
| Markdown (MD) | ✅ | ✅ | ✅ | ✅ | GFM，支持划线定位 |
| DOCX | ✅ | ✅ | ✅ | ✅ | 一等支持，表格兜底 |
| HTML / HTM / XHTML | ✅ | ⚠️ | ✅ | ✅ | 走文本渲染容器，脚本与外链一律不加载；纯文本降级目录 |
| FB2（含 .fb2.zip） | ✅ | ✅ | ✅ | ✅ | 0.2.5 起一等支持，整本渲染章节 + 内嵌图片 |
| CBZ | ✅ | ⚠️ | ✅ | ⛔ | 图片漫画视图，单页 / 双页，无文本划词 |
| CBR / CHM / OCR / RTF | ⛔ | ⛔ | ⛔ | ⛔ | 暂缓，仅解析占位；RTF 尚未实装 |

> ✅ 支持　⚠️ 部分支持　⛔ 暂不支持。带 DRM 的电子书一律不支持。

## 快速开始

### 环境要求

- Windows 10/11 x64
- 从源码构建需 Rust 1.85+ 与 Node.js（仅用于重建静态前端，前端本身零 npm 业务依赖）

### 下载运行

到 [Releases](https://github.com/zhengquanstudio/BookShelf/releases/tag/v0.2.12) 下载当前版本安装包 `BookShelf-Windows-v0.2.12-Setup.exe`；绿色版用 `BookShelf-Windows-v0.2.12-Portable.zip`（解压后运行 `bookshelf-desktop.exe`）。校验和与构建清单见 Release 附件 `SHA256SUMS` / `BUILD-MANIFEST.json`，本地归档在 `dist/v0.2.12/`。全机安装（`installMode: perMachine`），全程离线，不需要登录。

> 当前版本 v0.2.12（已发布，tag `v0.2.12`）。见 [Release 页](https://github.com/zhengquanstudio/BookShelf/releases/tag/v0.2.12)。

### 从源码构建

```powershell
npm i -g @tauri-apps/cli@2

cd apps/desktop
node ui/build.mjs          # 生成 ui/dist（frontendDist 指向它）
tauri build --bundles nsis
# 产物：target/release/bundle/nsis/BookShelf_0.2.12_x64-setup.exe
# 发布脚本 scripts\build_release.ps1 会重命名为 BookShelf-Windows-v0.2.12-Setup.exe 并生成便携包 / 校验和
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
- 扫描版 PDF 无文本层：页面可正常渲染、翻页、缩放，但不可搜索 / 划词，书内搜索会明确提示。
- PDF 元数据仅读取文件内置信息，缺失时回退文件名；不做正文前几页启发式，也不联网匹配。
- MOBI / AZW3 仅无 DRM 文件可阅读，划词笔记暂不支持。
- CBR / CHM / RTF / OCR 暂缓；FB2（含 .fb2.zip）与 HTML 已可完整阅读，CBZ 走漫画视图（无划词）。
- 网盘 / 云同步、跨平台（macOS / Linux / Web）尚未实现；目前只发布 Windows x64 安装包。
- 同内容多副本在批量操作中仍会一起处理，尚未支持按副本独立选中。
- 语音朗读依赖本机中文语音（系统引擎）或联网（Edge TTS / 自定义接口）；PDF / 漫画无文字层，不支持朗读。
- 数据目录切换或迁移后需重启软件生效（不做运行中热切换）；取消旧数据迁移会重启并继续使用旧数据目录。
- 「修复缺失路径」尚未实现，体检目前只报告缺失文件数量，不做自动重定位。
- 切换数据目录时按安全默认自动处理：空目录复制当前数据过去，已有数据目录直接加载，不提供手动二选一。
- 启动偶发白屏的问题在 v0.2.10 未能复现，根因未确认；已加入启动耗时日志和首屏超时提示，便于下次出现时定位。
- 当前版本为 v0.2.12（tag `v0.2.12`）；历史版本见 [Release 页](https://github.com/zhengquanstudio/BookShelf/releases)。

## 许可证与致谢

GPL-3.0-or-later，见 [LICENSE](LICENSE) 与 [NOTICE](NOTICE)。阅读器 PDF 渲染使用 Mozilla pdf.js（Apache-2.0）。
