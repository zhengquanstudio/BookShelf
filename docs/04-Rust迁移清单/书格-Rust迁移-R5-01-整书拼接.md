# 书格 Rust 迁移 R5-01：整书拼接与虚拟滚动

版本：v0.1.16　日期：2026-12-01　分支：feat/rust-core-r0

## 目标

把「一章一个 iframe」换成「整书一篇文档」，章节顺序连续，滚动不分段，并解决 500+ 章的性能与跨章搜索。

## 实现

### Rust 侧

`apps/desktop/src/main.rs` 新增 `book_body(key)` 命令：

- 只接受 EPUB（其他格式明确返回「暂只支持 EPUB」）。
- 解析目录后一次打开 `EpubBook`，按目录顺序调用 `read_chapter_for_render()`，把 `../Images/x.jpg` 统一改写成 `http://bookshelf.localhost/res/<key>/...`。
- 同一 `href` 只出现一次（目录里同文件多锚点不重复拼）。
- 上限 1500 章，超出记 `truncated`；单章损坏插入占位说明，不阻断整本。
- 返回 `FullBook { chapters: [{href,title,html,shell}], truncated }`。

实测 1471 章、335 MB 的《名侦探柯南（第11部）》：`book_body` **263 ms**，前端建 DOM 完成 **3.6 s**，滚动条总高 124 万 px，`content-visibility` 生效。

### 前端

- 去掉 `<iframe id="view">`，改为 `.pages` 滚动容器 + `#bookHost`。
- `#bookHost` 挂 **Shadow DOM**：整书拼进一个 `.flow`，每章一个 `<section class="chap">`；EPUB 的 `<link rel=stylesheet>` 去重后挂在影子根，样式只作用于正文，不污染书库界面。
- 每章 `content-visibility: auto; contain-intrinsic-size: auto 780px`，屏幕外的章节跳过布局与绘制，滚动按估算高度占位。
- 目录点击 → 滚动到对应 section；滚动时 IntersectionObserver 反查当前章，目录高亮 + 顶栏「n/N · 百分比」。
- 位置保存改用容器滚动：按「当前章 + 章内比例」防抖写回 `save_position`，重开按 href 定位再按比例恢复。旧 `rust-positions.json` 里的记录直接可用（href/ratio 语义没变）。

### 跨章搜索

- `Ctrl+F` 或顶栏搜索框唤出全书搜索条。
- `collectHits()` 用 TreeWalker 扫所有可见文本节点（跳过 `<title>`/`<style>`/`<script>`），单本 7 万字 **5–6 ms**，命中上限 3000。
- 命中处用临时 `<span class="bfind">` 包住并 `scrollIntoView`，黄底高亮；上一处/下一处循环，Esc 关闭时还原文本。
- 首次实测《专注力训练课》：306 处命中，跳转准确。

## 验证

| 项 | 结果 |
| --- | --- |
| 普通书（24 章） | 24 section、25 张图、25 个 CSS，全文 73,822 字，滚动高 33,051 px |
| 大书（1471 章 / 335 MB） | `book_body` 263 ms；1471 个 section；`content-visibility: auto` |
| 目录跳转 | 点第 16 项 → scrollTop 20,335，目录高亮「第十课」 |
| 位置恢复 | 关闭重开回到「第十课」，章节一致 |
| 全书搜索 | 306 命中，5–6 ms，命中黄底可见 |

截图：`_audit/r5-01-find5.png`（命中高亮 + 单篇连续正文）。

## 踩坑

- 影子 DOM 内 `window.getSelection()` 选不中，CSS `::highlight()` 也没染色；改成真实 `<span>` 包裹，既可见又能滚到精确文字。
- `content-visibility: auto` 下屏幕外章节的文字 `getBoundingClientRect()` 全是 0，`scrollIntoView` 无效；必须先滚到章节所在位置，下一帧再按命中文字坐标微调。
- TreeWalker 把 XHTML 里 `<title>` 的文本也算进正文，搜索「专注」时命中了隐藏的章节标题，标记 rect 为 0；加 `closest("title,style,script,head")` 过滤。
- 早期用 PowerShell `-replace` 注入 HTML 因 CRLF/LF 不匹配静默失败，页面 `findInput` 为 null 导致整个脚本中断、书库停在「正在读取书库…」。含中文/多行的 HTML 一律走 Edit 逐段改，改完 `node --check` 校验脚本。

## 产物

- `BookShelf-Setup-Windows-0.1.16.exe`
- `BookShelf-Portable-Windows-0.1.16.zip`
- tag `书格-BookShelf-v0.1.16`
