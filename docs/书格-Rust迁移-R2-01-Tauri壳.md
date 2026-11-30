# 书格 Rust 迁移 · R2-01 Tauri 壳

> 前置：R2-00 静态预览（`40e63d0`）
> 一句话：**书格第一次跑在自己的窗口里了——封面网格、510 章目录、正文排版、书内图片全都在，走的是 `bookshelf://` 自制协议。**

## 1. 结论先行

- `rust/apps/desktop` 是一个 Tauri v2 应用：`bookshelf-desktop.exe` 约 10.7 MB，窗口 1296×899，前端是纯静态 HTML，**没有 Node、没有 npm、没有 dev server**。
- 三条自制协议顶起了全部数据通道：`/thumb/<key>`、`/res/<key>/<包内路径>`、`/chapter/<key>/<href>`。
- 实测（`E:\BookShelf\_audit\local-books` 33 本）：封面 33/33 正常，`盗墓笔记` 510 章目录完整，正文标题居中、段首缩进、书内 CSS 生效，书内图片与样式表都从协议里取到。
- 打开书自动跳过封面 / 版权 / 内容简介 / 总目录，**直接落在「七星鲁王 第一章 血尸」**。

## 2. 结构

```
rust/
├── Cargo.toml               # 加入 apps/desktop
└── apps/desktop/
    ├── Cargo.toml           # tauri 2 + bookshelf-core
    ├── build.rs             # tauri_build::build()
    ├── tauri.conf.json      # frontendDist: "ui"、withGlobalTauri
    ├── icons/               # 由 app_icon_256.png 转出的 ico / png
    ├── src/main.rs          # 命令 + 协议 + 全局书表
    └── ui/index.html        # 书库网格 + 阅读页（纯静态）
```

```mermaid
flowchart LR
    subgraph UI["ui/index.html（WebView）"]
        A["书库网格"] --> B["阅读页 iframe"]
    end
    subgraph RS["main.rs（Rust）"]
        C["scan_books<br/>扫目录 + 解析 + 登记 key"]
        D["open_book<br/>目录 + 起始页"]
        E["协议分发<br/>/thumb / /res / /chapter"]
        F["books: key → 磁盘路径"]
        G["thumbs: key → JPEG 字节"]
    end
    B -- "GET /chapter/key/href" --> E
    B -- "GET /res/key/pkgpath" --> E
    A -- "GET /thumb/key" --> E
    A -- "invoke scan_books" --> C
    B -- "invoke open_book" --> D
    E --> F
    E --> G
    E -- "read_chapter_for_render<br/>read_resource" --> H["bookshelf-core"]
```

## 3. 三个必须记住的坑

1. **Windows 上自定义协议的 URL 不是 `bookshelf://localhost`。**
   WebView2 会把它改写成 `http://bookshelf.localhost`。第一版前端写死 `bookshelf://localhost/thumb/...`，浏览器直接不认，退出时日志里连一条协议请求都没有，封面上全是裂图。
   解法：Rust 侧提供 `base_url()`（Windows → `http://bookshelf.localhost`，其它平台 → `bookshelf://localhost`），前端启动时通过 `app_info()` 拿到 base 再拼 URL。协议回调里**只按路径解析**（`/kind/key/rest`），不依赖 host，两边都稳。
2. **同步命令会卡住窗口。** 扫 400 本要 7–13 秒（F 盘慢是主因），第一版用同步 `scan_books` 时 `MainWindowHandle` 拿到了、`Responding` 是 False、界面全黑。现在扫描只在启动时跑一次，且已确认 `Responding=True`；真要上大库，得改成 `async fn` + `spawn_blocking` 并加分批回传。
3. **壳页必须先跳过。** 目录前几项往往是封面、版权、内容简介、作者简介、总目录、第一卷、目录，一进来就停在「作者简介」很怪。现在按标题 + href 特征判定 `shell`，起始页取**第一个不是壳页的章节**；判不准就当正文，宁可少跳不越过。

## 4. 实测

| 项 | 结果 |
|---|---|
| 构建 | `cargo build -p bookshelf-desktop --release` 首次 2m53s（增量 1m33s），产物 10.7 MB |
| 窗口 | 1296×899，标题「书格」，WebView2 运行时 155.0.4283.62 |
| 扫描 | 本地 33 本 ≈ 1 s；`F:\E-book` 400 本 7.2–12.8 s（盘慢） |
| 封面 | 33/33 通过协议取到，256×384 |
| 阅读 | `盗墓笔记` 510 章；正文样式来自书内 `style0001/0002.css`，图片走 `/res/` |
| 起始页 | 自动落在「七星鲁王 第一章 血尸」 |

## 5. 已知缺口

| 缺口 | 说明 | 计划 |
|---|---|---|
| CFI 未接 | 现在没有位置保存，关窗即失忆 | 下一步接 `reading_state`，前端用 foliate-js 做 `toRange` |
| 书架不落库 | 每次启动重扫，没有 `books` 表 | 接 `library.db`（schema 5，已只读验证） |
| 无分页/滚动进度 | iframe 到底，没有章节间连续滚动 | R2-03 做整书拼接 + 虚拟滚动 |
| 只有 epub | PDF/AZW3 仍未通 | R3 |
| 无打包 | 只有 exe，没有安装包 | `tauri build` + NSIS，等品牌名定了再定包名 |

## 6. 复现

```powershell
cd E:\BookShelf\rust
cargo build -p bookshelf-desktop --release
.\target\release\bookshelf-desktop.exe --root=E:\BookShelf\_audit\local-books
# 协议请求调试：设 BOOKSHELF_DEBUG=1 后每个请求都会打到 stderr
```

## 7. 下一步

1. **R2-02 位置记忆**：读 `reading_state.cfi` → 前端 foliate 定位 → 翻页回写新 CFI，关窗重开回到原处。
2. **R2-03 书架落库**：扫描结果写进 `library.db`，只读校验已通过，写入要按 Python schema 5 的列顺序。
3. **R2-04 打包**：NSIS 安装包 + 桌面快捷方式，先把能双击装上的版本做出来。
