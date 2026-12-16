# 书格 BookShelf

本地电子书库与阅读器。**Rust 核心 + Tauri 2 桌面壳 + 纯静态 Web 前端**，单个安装包约 19 MB，不依赖额外运行时，不上传用户数据。

![书格书库界面](docs/09-截图与素材/screenshots/library.png)

- **当前版本：0.2.3** — [Release 483597268](https://github.com/zhengquanstudio/BookShelf/releases/tag/v0.2.3) · tag `v0.2.3`
- 许可：GPL-3.0-or-later
- 新账号 / 新会话接手先读：[技术路线规约（LOCKED）](docs/01-总纲与规约/书格-技术路线与跨端开发规约-v1-2026-12-06.md) · [版本日志索引](docs/版本日志/README.md) · [开发目录规范](docs/开发目录规范.md) · [项目硬约束](PROJECT_CONSTRAINTS.md)

## 能做什么

### 书库与导入

| 能力 | 说明 |
| --- | --- |
| 多格式导入 | EPUB / TXT / Markdown / DOCX / PDF / MOBI / AZW3 / FB2 / 漫画，Rust 解析统一走 `EbookParser` |
| 目录扫描 | 递归扫描、隐藏 / 体积 / 扩展名过滤、增量比对；`quick_hash`（前 64 KB + 体积）与 `full_md5` 两级指纹 |
| 导入与去重 | 复制 / 移动 / 移进回收站；两级查重 + 六级选优评分；按命名模板归档到作者 / 系列目录 |
| 多书库 | SQLite `library_roots`（v9）登记多个物理根目录，命名 / 计数 / 增删 / 切库 |
| 元数据 | 书内 OPF / CIP 版权页优先、在线四源补全、打分合并、写回留备份、清洗可查看原值 |
| 封面 | 磁盘缩略图缓存 `thumbs/`(256×384) + `thumbs-fit/`(512×768)，二次启动免解析、拔盘仍显示 |

### 阅读器

| 能力 | 说明 |
| --- | --- |
| 章节与目录 | 按章正文、NAV + NCX 双后端、H1 切章 / H2-H3 层级（Markdown / DOCX 同款） |
| 定位与标注 | CFI 三段式、进度记忆、划线以 `char_offset` 跨重开恢复、脚注气泡、章内小节目录 |
| 排版 | 单页 / 双页 / 连续三模式、中缝凹槽、横排右起 / 竖排右起、字号 / 行距 / 主题 / 页眉页脚 |
| 笔记闭环 | 笔记与书签新增 / 编辑 / 删除 / 导出，阅读统计与笔记页计数同口径 |

### 管理器

- 主界面「全部图书」重构（0.2.0–0.2.1）：分类视图、待读清单、卡片流与筛选 / 排序联动。
- 左栏 6 项扁平导航：书架 / 收藏 / 在读 / 笔记 / 书签 / 统计；顶栏「添加书籍▾ / 书库▾ / ⋯ / 设置」，离线帮助弹窗。
- 列表 / 网格 / 封面流、多列排序、分面筛选、右键菜单、批量操作与撤销、回收站。
- 主题 / 强调色 / 封面三档自适应、语言、文件关联三档、备份与恢复（含 `settings.json`）。

> 完整演进见 [版本日志索引](docs/版本日志/README.md)，最新一篇是 [v0.2.3](docs/版本日志/v0.2.3.md)。

## 下载

到 [Releases](https://github.com/zhengquanstudio/BookShelf/releases) 下载 Windows x64 安装包：

```
BookShelf-Setup-Windows-x64-0.2.3.exe
```

绿色版用 `BookShelf-Portable-Windows-x64-0.2.3.zip`。校验和与构建清单见 Release 附件 `SHA256SUMS` / `BUILD-MANIFEST.json`；本地归档在 `dist/v0.2.3/`（按版本分目录，每版四件套）。

要求 Windows 10/11 x64，全机安装（`installMode: perMachine`）。全程离线，不需要登录。

## 从源码构建

需要 **Rust 1.85+** 与 **Node.js**（仅用于重建静态前端，前端本身零 npm 业务依赖）。

```powershell
npm i -g @tauri-apps/cli@2

cd apps/desktop
node ui/build.mjs          # 生成 ui/dist（frontendDist 指向它）
tauri build --bundles nsis
# 产物：target/release/bundle/nsis/BookShelf_<版本>_x64-setup.exe
```

> 改了 `apps/desktop/ui/` 下任何一行，都必须先 `node ui/build.mjs` 再 `tauri build`——前端在编译期嵌入，`ui/dist` 不会自动刷新。CI 已加「测试前先构建 ui/dist」这一步。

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

发布前置检查：

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## 目录结构

```text
.
├── Cargo.toml                      # workspace：core + cli + desktop
├── PROJECT_CONSTRAINTS.md          # 改造硬约束
├── crates/
│   ├── bookshelf-core/             # 格式无关核心（约 46 个模块）
│   │   └── src/
│   │       ├── parser/             # EbookParser trait + epub / text / markdown / docx / mobi / pdf / fallback
│   │       ├── model.rs hash.rs scan.rs db.rs naming.rs
│   │       ├── book.rs cover.rs rewrite.rs cfi.rs thumb.rs
│   │       └── notes.rs bookmarks.rs stats.rs roots.rs backup.rs ...
│   └── bookshelf-cli/              # 命令行验证器（scan / parse / thumb）
├── apps/desktop/
│   ├── src/main.rs                 # Tauri 命令 + 自定义协议（thumb / res / chapter）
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

## 架构要点

- **三层分工**：解析归一化（Rust `bookshelf-core`）→ 渲染呈现（静态前端 + iframe + 自定义协议）→ 扩展能力（Rust trait 插件化，后续）。
- **技术栈锁定**：Tauri v2 + Rust + 原生 ES Module JS，禁止引入 React / Vue / Next / Vite / TS 构建链，禁止把 EPUB 解析搬到前端。
- **前后端唯一通道**：`apps/desktop/ui/js/ipc.js`，业务代码不直接写 Tauri API / fetch。
- **静态前端、无 npm 业务依赖**：`node ui/build.mjs` 重建 `ui/dist`，不需要 dev server。
- **自定义协议**：`/thumb/<key>`、`/res/<key>/<包内路径>`、`/chapter/<key>/<href>`，章节相对图片在读取时重写为绝对资源 URL。
- **只读优先**：扫描 / 解析 / 渲染无副作用；写库走显式命令，备份先于写回。
- **跨平台路线**：Windows 优先做稳；Web/Docker（`bookshelf-server` axum + `ipc.js` 双 transport）、macOS/Linux、网盘同步属后续阶段，见技术路线规约。

## 许可证

GPL-3.0-or-later，见 [LICENSE](LICENSE) 与 [NOTICE](NOTICE)。
