# 书格 Rust 迁移 R5-07：笔记与摘录

版本：v0.1.22　日期：2026-12-02　分支：feat/rust-core-r0

## 目标

选中正文里的一段话就能摘下来，随手写批注，侧栏集中看，最后一键导出成 Markdown。

## 实现

### 核心（`crates/bookshelf-core/src/bookmarks.rs` 扩展）

书签和笔记共用 `bookmarks` 表，用 `kind` 区分：`bookmark` 普通书签，`excerpt` 摘录。

- 摘录去重规则和书签不同：书签只要同章、比例差千分之二以内就算同一处；摘录还要求**文字相同**才算，避免把紧挨着的两句话合并成一条。
- `update_note(key, id, note)`：写备注。库里同一本书可能有多条记录，先按 id 找到目标的「位置 + 类型 + 文字」，再把同一本书所有记录上的同一处一起改，不会只改一半。
- `export_markdown(key, title)`：把这本书的书签与摘录按章导出成 Markdown，带章标题、摘录/书签标签、备注和位置（`href @ 百分比`）。

### 桌面端（`apps/desktop/src/main.rs`）

- `add_bookmark` 增加 `kind` 参数，摘录走 `excerpt`。
- 新增 `update_bookmark_note`、`export_notes`；导出文件落在 `%APPDATA%\BookShelf\exports\<书名>-笔记-<时间>.md`，书名里的非法字符自动替换。

### 前端（`ui/index.html`）

- 正文里选中文字后，选区上方浮出「✎ 摘录」按钮（Shadow DOM 里用 `elementFromPoint` 命中的段落 + 选区范围算章节与比例）。
- 点摘录后自动打开右侧「笔记与摘录」面板，并把光标落到新那条的批注框里。
- 面板按章分组，每条带「摘录 / 书签」标签、原文、可编辑批注框（失焦即保存，旁边闪一下「已保存」）、删除按钮；点条目跳回原文位置。
- 面板顶部两个动作：「✎ 摘录选中文字」（没选区时提示先去选）和「导出 Markdown」，导出成功后 toast 里给出完整路径。
- 书签面板里摘录也带「摘录」标签，两种标记不再混在一起看不出来。

## 实测

| 项 | 结果 |
| --- | --- |
| 单元测试 | 105 个通过（新增 4 个：相邻不同摘录不合并、备注只改本书、导出分组、空书导出提示） |
| 连续模式摘录 | 选中段落浮出按钮，点击后写入 `kind=excerpt`，面板出现并聚焦新条目 |
| 单页模式摘录 | 选区跨 Shadow DOM 正常识别，写入成功，自动展开面板 |
| 批注 | 输入后失焦保存，toast/「已保存」提示；`update_note` 覆盖重复记录副本 |
| 导出 | 生成 Markdown：两个章分组、摘录原文、备注、「位置：href @ 1%」齐全 |
| 持久化 | 重启后摘录与批注仍在 |

截图：`_audit/r5-07-final.png`。

## 踩坑

- `document.getSelection()` 拿到的选区在 Shadow DOM 里，`range.startContainer` 是影子树节点；判断归属必须用 `shadowRoot.contains(node)`，往上找 `.chap` 时别走到 `document`。
- 浮出的「摘录」按钮必须拦 `mousedown` 的默认行为，否则点按钮前一瞬间选区就被清掉，拿不到文字。
- 摘录如果沿用书签的「同位置去重」，同一屏内的两句摘录会互相覆盖，白白丢一条；所以按「位置 + 文字」双条件判断。
- `update_note` 不能只按当前 `id` 更新：重复记录上那份书签是另一个 `id`，只改一条会导致列表里看到旧备注。
- 导出按 `href` 排序，`front001.html` 会排在 `chapter011.html` 后面；不影响内容完整性，章标题仍是准的。

## 产物

- `BookShelf-Setup-Windows-0.1.22.exe`
- `BookShelf-Portable-Windows-0.1.22.zip`
- tag `书格-BookShelf-v0.1.22`
