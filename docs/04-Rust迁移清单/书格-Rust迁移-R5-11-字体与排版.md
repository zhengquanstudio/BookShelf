# 书格 Rust 迁移 R5-11：字体与排版细节

版本：v0.1.25　日期：2026-12-02　分支：feat/rust-core-r0

## 目标

把正文默认字体换成内置的霞鹜文楷，不依赖用户系统是否装字体；顺手把中西文混排、标点禁则和图片缩放补上，尽量贴近 1.1.7 的观感。

## 实现

### 内置字体

- 字体源改用 npm 包 `lxgw-wenkai-webfont@1.7.0`（GitHub Release 直链在本机被重置，下不动）。
- 只取 Regular 一个字重，按原包的 `unicode-range` 切成 97 个 woff2 分片，合计 **4.42 MB**，放在 `ui/fonts/files/`。
- `ui/fonts/lxgw-wenkai.css` 保留 97 条 `@font-face`，`font-display: swap`；浏览器只按当前页面用到的字符去拉对应分片，实测一页只请求 6 个切片。
- `index.html` 的 `<head>` 用 `<link>` 引入该 CSS；`RS_FONT.wenkai` 改为 `"LXGW WenKai","霞鹜文楷","LXGW WenKai GB","Noto Serif SC",serif`。
- 字体为 SIL OFL 授权，可随应用分发；安装包体积从 4.5 MB 涨到 8.82 MB，属预期。

### 排版

- 连续与分页两套影子树一起改：`font-kerning: normal`、`text-rendering: optimizeLegibility`、`line-break: strict`（标点禁则）、`overflow-wrap: break-word`。
- 额外尝试 `text-spacing-trim: trim-both` 与 `hanging-punctuation: allow-end`；当前 WebView2 不支持（`CSS.supports` 为 false），会被浏览器直接忽略，不影响排版。
- **关键修复**：不少 EPUB 自带 `@font-face cnepub` 并在正文写死 `p { font-family: cnepub }`，会把阅读设置里的字体彻底盖掉。两套 CSS 都加 `.chap, .chap *:not(pre):not(code) { font-family: inherit !important; }`，让正文统一走阅读字体，代码块保持等宽。
- 图片统一：`display:block`、`max-width:100%`、`max-height:72vh`（连续）/`70vh`（分页）、`width/height:auto`、`object-fit:contain`、居中、3px 圆角，不拉伸、不横向溢出。
- 新增 `figure` 居中、`figcaption` 小号灰字样式，适配带图注的 EPUB。
- 设置面板字体页提示改为「霞鹜文楷为内置字体（SIL OFL 授权），无需系统安装」。

## 实测

| 项 | 结果 |
| --- | --- |
| 字体加载 | `document.fonts.check('17px "LXGW WenKai"')` 为 true，97 个 face 注册成功 |
| 分片请求 | 打开一页只请求 6 个 woff2，均 200，未整包加载 |
| 影子树字体 | `.chap p` 计算值为 `"LXGW WenKai", 霞鹜文楷, …`，正文呈楷体笔形 |
| 覆盖书内字体 | 《沉默的大多数》原用 `cnepub`，加规则后正文改为霞鹜文楷 |
| 连续模式 | 首行缩进 2 字符、两端对齐、段距正常，封面图 291×453 原尺寸居中 |
| 单页模式 | 同一段文字分页正常，1/116 章、1/2 页，图片不超页 |
| 设置面板 | 字体页 4 个选项正常，默认选中霞鹜文楷，提示文案已更新 |
| 核心测试 | 105 个通过（本轮纯前端 + 资源，核心无改动） |

截图：`_audit/r5-11-flow2.png`（连续模式正文字体）、`_audit/r5-11-page.png`（单页模式）、`_audit/r5-11-panel.png`（字体设置页）。

## 踩坑

- GitHub `LxgwWenKai` Release 直链下载连接被重置（curl exit 56），npm registry 正常；后面要补 Light/Bold 也走 npm 包取。
- 字体切片经 `tauri.localhost` 取回时响应头 `Content-Type` 是 `text/html`，但字节是 woff2，WebView2 仍能正常解码，字体确实加载成功；不要只看响应头判断失败。
- 只加 `.flow` 的 `font-family` 不够：EPUB 内部样式会按元素覆盖，必须用 `!important` 下推到 `.chap` 所有子元素，同时排除 `pre/code`。
- `text-spacing-trim`、`hanging-punctuation` 在 WebView2 里还不支持，写了也无效；标点挤压目前只能靠字体本身的设计，真要压标点得自己做文本处理，放到以后。

## 产物

- `BookShelf-Setup-Windows-0.1.25.exe`（9,251,385 B，SHA-256 `3A73818AFB636CC3137268E3400827D85FC25C4F51C24F2B8357CFAE806AD3DC`）
- `BookShelf-Portable-Windows-0.1.25.zip`（10,822,347 B，SHA-256 `AF57341343D75759E3845A81BAF2F64717CFAAE200CA14EBC3E60D5903E1DE08`）
- tag `书格-BookShelf-v0.1.25`
