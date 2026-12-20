# 书格 BookShelf

[![版本](https://img.shields.io/badge/version-0.2.9-blue.svg)](https://github.com/zhengquanstudio/BookShelf/releases/tag/v0.2.9)
[![平台](https://img.shields.io/badge/platform-Windows%20x64-0078d4.svg)](https://github.com/zhengquanstudio/BookShelf/releases)
[![CI](https://github.com/zhengquanstudio/BookShelf/actions/workflows/ci.yml/badge.svg)](https://github.com/zhengquanstudio/BookShelf/actions/workflows/ci.yml)
[![许可证](https://img.shields.io/badge/license-GPL--3.0--or--later-green.svg)](LICENSE)

本地优先的个人电子书书库与桌面阅读器。

![书格书库界面](docs/09-截图与素材/screenshots/library.png)

## 简介

书格把本机电子书扫描成书库，按作者 / 分类 / 系列整理，提供卡片、封面、列表三种视图与筛选排序，并以网页排版阅读。所有书籍与元数据留在本机，全程离线、不需要登录、不上传用户数据。

技术栈为 **Rust 核心 + Tauri 2 桌面壳 + 纯静态 Web 前端**，单个安装包约 19 MB，不依赖额外运行时。新账号 / 新会话接手先读：[技术路线规约（LOCKED）](docs/01-总纲与规约/书格-技术路线与跨端开发规约-v1-2026-12-06.md) · [版本日志索引](docs/版本日志/README.md) · [开发目录规范](docs/开发目录规范.md) · [项目硬约束](PROJECT_CONSTRAINTS.md)。

## v0.2.9 更新内容

- **版本与更新**：版本号改为单一来源（由桌面应用配置自动读取，避免多处漂移）；「关于」页运行时显示真实版本号；新增「检查更新」——连接 GitHub 最新正式版，有新版时显示版本号与更新摘要并可前往 GitHub 下载，无新版提示已是最新，断网 / 失败有明确提示；不自动下载或安装。
- **稳定性**：同步 / 备份 / 恢复 / 维护 / 选择性导入等耗时操作改为后台执行，操作期间界面不再卡住、按钮防重复点击；Windows 下所有系统工具调用统一隐藏控制台窗口，不再闪现黑色命令行窗口。
- **书库目录**：设置 → 书库与扫描新增「更换并迁移」——把当前书库中的书搬到新目录，移动前自动备份数据库，逐本移动并同步更新书目路径，全部成功才切换主目录；目标同名文件跳过并记录，失败保留源文件不丢失。
- **数据目录**：默认数据目录改为「文档\BookShelf」；首次启动检测到旧版数据目录会提示是否迁移（迁移前自动备份，失败保留原数据；暂不迁移则继续使用旧数据目录并重启，不再提示）；支持更改数据目录位置或打开已有数据目录，重启软件后生效。
- **性能与缓存**：新增占用统计（缩略图 / 备份 / 回收站 / 数据库 / 缓存总占用）与最近体检时间；支持清理缩略图缓存、清空回收站、清理旧备份（默认保留最新 5 个）；体检 / 重建索引 / 撤销批量操作入口集中。
- **关于页**：独立「关于」页面（顶栏入口，不再埋在设置里）：显示版本与许可证、检查更新、GitHub 仓库与问题反馈、复制诊断信息、第三方许可折叠。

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
- 单页 / 双页 / 连续三模式，中缝凹槽，横排右起 / 竖排右起，字号 / 行距 / 主题 / 页眉页脚；默认单页。
- 顶栏默认隐藏，鼠标进入顶部区域渐显，只覆盖右侧阅读区且不横跨左侧栏，标题居中；左侧栏保留封面 / 书名 / 作者 / 详情入口，不随顶栏移动；底栏统一进度条 / 页码 / 翻页按钮，PDF 底栏只保留一组页码。
- 单页 / 双页 / 连续模式均支持四向边距；双页保留书脊间隙；连续模式首末行不被顶栏 / 底栏遮挡；顶栏半透明覆盖不推动正文布局。
- 翻页：默认真实翻书动效（旧页呈拱形卷起、新页静止；双页以中缝为轴），可切换滑动 / 覆盖 / 淡入 / 无动画；关闭动画仍可点击 / 滚轮翻页；PDF 支持点击书页左右翻页、滚轮翻页与关闭按钮。
- 主题与质感：纸白 / 羊皮 / 护眼 / 夜间主题在 EPUB / PDF / Markdown / DOCX / HTML / FB2 全格式一致；纸面纹理 5 档（无 / 细纹 / 横线 / 羊皮纸 / 网格）；全屏退出恢复进入前的窗口状态。
- 搜索统一：EPUB / PDF 左侧栏统一为目录 / 书签 / 笔记 / 搜索页签，书内搜索入口统一为顶栏唯一搜索按钮；旧搜索条、底栏重复搜索按钮与重复页码已移除；PDF 双页等比缩放居中；PDF 存在目录时默认展开目录页签。
- 跳转弹窗：纯数字按页码跳转（超范围提示，不当作百分比）；数字 + 百分号按百分比跳转；输入章节序号 / 章节名 / 首字时列出匹配目录，支持鼠标点击、方向键选择与回车跳转；输入框下方实时显示解析结果。
- PDF 由内置 PDF 渲染器显示，支持翻页、缩放、文字选区、划词高亮 / 笔记 / 书签；顶栏提供书签 / 笔记 / 搜索 / 跳转入口。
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

到 [Releases](https://github.com/zhengquanstudio/BookShelf/releases/tag/v0.2.9) 下载当前版本安装包 `BookShelf-Setup-Windows-x64-0.2.9.exe`；绿色版用 `BookShelf-Portable-Windows-x64-0.2.9.zip`。校验和与构建清单见 Release 附件 `SHA256SUMS` / `BUILD-MANIFEST.json`，本地归档在 `dist/v0.2.9/`。全机安装（`installMode: perMachine`），全程离线，不需要登录。

> 当前版本 v0.2.9（已发布，tag `v0.2.9`，提交 `d9e34e2`）。见 [Release 页](https://github.com/zhengquanstudio/BookShelf/releases/tag/v0.2.9)。

### 从源码构建

```powershell
npm i -g @tauri-apps/cli@2

cd apps/desktop
node ui/build.mjs          # 生成 ui/dist（frontendDist 指向它）
tauri build --bundles nsis
# 产物：target/release/bundle/nsis/BookShelf_0.2.9_x64-setup.exe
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
- 生词本、标签管理、复制引用 / 分享增强、词典、自由绘图、TTS、并排阅读、文字校对、有声书配对等留后续版本；语音朗读与划词翻译当前仅为界面占位。
- 数据目录切换或迁移后需重启软件生效（不做运行中热切换）；取消旧数据迁移会重启并继续使用旧数据目录。
- 「修复缺失路径」尚未实现，体检目前只报告缺失文件数量，不做自动重定位。
- 切换数据目录时按安全默认自动处理：空目录复制当前数据过去，已有数据目录直接加载，不提供手动二选一。
- 当前版本为 v0.2.9（tag `v0.2.9`，提交 `d9e34e2`）；历史版本见 [Release 页](https://github.com/zhengquanstudio/BookShelf/releases)。

## 许可证与致谢

GPL-3.0-or-later，见 [LICENSE](LICENSE) 与 [NOTICE](NOTICE)。阅读器 PDF 渲染使用 Mozilla pdf.js（Apache-2.0）。
