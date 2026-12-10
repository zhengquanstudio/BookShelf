# 书格 Rust 迁移 R5-02：阅读设置

版本：v0.1.17　日期：2026-12-01　分支：feat/rust-core-r0

## 目标

补齐 1.1.7 的阅读设置：字号、行距、段距、页边距、字体、对齐、四种主题、首行缩进，改完即时生效并记住。

## 实现

纯前端（`apps/desktop/ui/index.html`），不动 Rust 与数据库：

- 阅读器顶栏新增「Aa 设置」按钮，右侧抽屉 6 个标签页。
- 设置通过 CSS 变量注入 `#pages`，Shadow DOM 内的 `.flow` / `.chap p` 直接读变量：
  - `--r-fs` 字号、`--r-lh` 行距、`--r-pg` 段距
  - `--r-px` / `--r-pt` 左右与上下页边距
  - `--r-ff` 字体、`--r-align` 对齐、`--r-indent` 首行缩进（0 / 2em）
  - `--r-ink` 正文颜色随主题切换
- 字体四档：霞鹜文楷（未安装回退思源宋体/宋体）、宋体、黑体、系统默认。
- 主题四档：纸白、护眼、夜间、纯黑；只改阅读器（页、目录、顶栏、状态栏），书库界面不受影响。
- 对齐三档：两端 / 左对齐 / 居中。EPUB 自带 `text-align` 会抢先，规则加 `!important` 才能压住。
- 设置写 `localStorage["bookshelf.reader.settings"]`，重启保留；「恢复默认」一键回到 17px / 1.9 / 0.85em / 30px / 两端 / 纸白 / 缩进。

## 6 个标签页

| 标签页 | 内容 |
| --- | --- |
| 字体 | 霞鹜文楷 / 宋体 / 黑体 / 系统默认 |
| 字号 | 13–28 px 滑杆 + 实时样例 |
| 行距 | 1.30–2.40 倍 |
| 段距 | 0.20–2.00 em |
| 页面 | 页边距 10–90 px + 三档对齐 |
| 主题 | 四主题色块 + 首行缩进开关 |

## 验证

真界面 CDP 实测（《专注力训练课》）：

| 组合 | 结果 |
| --- | --- |
| 护眼 + 宋体 + 左对齐 + 不缩进 | `color rgb(36,48,30)`、`Songti SC`、`left`、`text-indent 0px` |
| 纯黑 + 黑体 + 居中 + 缩进 | `rgb(170,170,170)`、`PingFang SC`、`center`、`34px` |
| 纸白 + 系统 + 两端 | `rgb(38,34,28)`、`system-ui`、`justify` |
| 夜间 + 24px | 正文 24px、行高 45.6px、页面底色 `rgb(28,28,30)`，localStorage 已落盘 |

截图：`_audit/r5-02-panel.png`（字号页 + 纸白主题）、`_audit/r5-02-night.png`（夜间 24px）。

## 踩坑

- 对齐点击无效：EPUB 章节 CSS 给 `<p>` 写了 `text-align`，特异性高于影子树 `.chap p`；加 `!important` 后才生效。
- 主题只设置 `color` 不够，`.pages`、`.toc`、`header`、`.status` 都要按 `#reader[data-theme]` 分别改底色与文字色，否则夜间下目录仍是浅色。
- 设置面板和搜索条都在顶栏，窄窗口会挤；面板改成固定右侧抽屉覆盖，宽度 310px。

## 产物

- `BookShelf-Setup-Windows-0.1.17.exe`
- `BookShelf-Portable-Windows-0.1.17.zip`
- tag `书格-BookShelf-v0.1.17`
