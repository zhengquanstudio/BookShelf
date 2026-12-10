# 书格 Rust 迁移 · R4-06 元数据写回 EPUB（OPF）

版本：**v0.1.13**（2026-12-01）
对应路线图：R4-06「编辑结果写回 EPUB 内部 content.opf（含封面）」
上一版：v0.1.12（R4-05 元数据编辑）

## 这一版做了什么

R4-05 之前，编辑元数据只改书库数据库；书还是那本书，换个播放器打开还是老标题。R4-06 把编辑结果真正写进 EPUB 内部：

1. 新增核心模块 `bookshelf-core/src/opf_write.rs`，只针对 `.epub`。
2. 定位 OPF：读 `META-INF/container.xml` 的 `rootfile full-path`，再按大小写不敏感匹配包里真实条目名。
3. 只改必要节点，`package` 里其它 XML 原样保留：`dc:title`、`dc:creator`、`dc:publisher`、`dc:date`、`dc:language`、`dc:description`、`dc:identifier`（ISBN）；有则替换、无则插入、传 `None` 则删除。
4. 系列/卷写入 `calibre:series`、`calibre:series_index`，写之前先清旧值，避免重复。
5. 有 `dcterms:modified` 就更新成当前 UTC 时间。
6. 文本统一做 XML 转义（`& < > " '`）。
7. 封面双协议识别：EPUB3 的 `properties="cover-image"`、EPUB2 的 `<meta name="cover" content="id"/>`。
   - 已有封面：沿用原条目路径，把字节换成 JPEG，并把 manifest 的 `media-type` 改 `image/jpeg`。
   - 没有封面：新增 `images/bookshelf-cover.jpg`（重名加时间戳）、manifest item（`bookshelf-cover-image` + `properties="cover-image"`），需要时补 EPUB2 的 `meta cover`。
8. 重打包 ZIP：`mimetype` 必须第一个且 `Stored`；其余条目沿用原压缩方式；目录条目走 `add_directory`；OPF 与封面写新内容；新增条目单独补写。
9. 安全落盘：先写 `<原名>.bookshelf-tmp-<pid>`，成功后把原文件改成 `.epub.bak`，临时文件改名顶替；任一步失败回滚备份。
10. 返回 `WriteOutcome { opf_path, cover_embedded, backup_path }`。

## 桌面端接线

新增命令 `write_epub_metadata(key, patch)`：

- 从库里读 `file_path` / `cover_path`，非 EPUB 直接报「只有 EPUB 支持写回」。
- 封面优先用已落盘的 `cover_path` 字节，所以「先换封面再写回」能把新封面一起嵌进书里。
- 写回后重算 `quick_hash`、`file_size`、`file_mtime`，调 `db::rekey_book` 把整行换到新 key（`file_path` 没有变，不会产生重复行）。
- 迁移周边缓存：`covers/<旧key>.jpg` 改名成 `<新key>.jpg` 并更新 `cover_path`；内存缩略图缓存换 key；`rust-positions.json` 里的阅读位置换 key。
- 命令整体包了一层 `catch_unwind`：内部 panic 转成错误文案回前端，不再把整个 WebView 进程带崩。

## 界面

「编辑元数据」弹窗底部新增勾选项：**同时写回 EPUB 文件（会改原文件，自动留 .bak 备份）**

- 只有 EPUB 可用；PDF/MOBI 自动置灰并提示「当前格式不支持写回内嵌元数据」。
- 默认不勾，避免误改原书。
- 保存顺序：`save_metadata` → （有选图）`save_cover` → `write_epub_metadata`。
- 写回成功后按 `file_path` 在刷新后的书库里重新定位这本书并重开详情，所以详情看到的是新 key、新封面。

## 修掉的坑

1. **新增封面没写进新 ZIP**：`write_zip` 只遍历原包条目，新加的 `bookshelf-cover.jpg` 不在列表里，manifest 写了、文件没写。修法：循环结束后把不在原条目列表里的封面单独补写。
2. **删除节点的切片 panic**：`set_element` 删值分支拿 `xml[open..].rfind('<')` 算起点，得到的是 open 之后的 `<`，`replace_range(start..end)` 直接 panic（`slice index starts at 7206 but ends at 337`），WebView2 回调里 panic 不能 unwind，整个进程 abort。改成起点就是 `open`。
3. **panic 不该带走进程**：桌面命令加 `catch_unwind`，最差情况给用户一句错误提示。
4. 单测里 `Metadata` 字段是 `author_raw`，不是 `author`。

## 验证

单测：`cargo test -p bookshelf-core --lib` → **74 passed / 0 failed**（新增 4 条：字段替换+回读、删节点、替换已有封面、无封面时新增）。

- `patches_dc_fields_and_keeps_zip_readable`：自建最小 EPUB，写回后检查 `mimetype` 仍 Stored、container 还在、OPF 含新标题/转义作者/系列/日期，并用 `EpubParser` 回读 title/author/language/publisher 一致。
- `replaces_existing_cover_entry_with_jpeg`：原 PNG 封面字节换成 JPEG，`media-type` 变 `image/jpeg`。
- `adds_cover_when_none_exists`：新增 manifest item 与 `OEBPS/images/bookshelf-cover.jpg` 条目都存在。
- `deletes_element_when_value_is_none`：`None` 能删掉旧 `dc:publisher`，不碰其它节点。

真界面（隔离库，不碰用户 `F:\E-book` 原书）：

1. 复制一本真实 EPUB 到 `_audit\r4-06-test\books\test.epub`，`init-db` + `rescan --apply` 建 1 本测试库。
2. `BOOKSHELF_DATA_DIR` 指向测试目录，开 `--remote-debugging-port=9222` 启 0.1.13，用 CDP 驱动「编辑元数据 → 勾写回 → 保存」。
3. 结果：弹窗关闭、toast「元数据已保存并写回 EPUB」；文件从 279,463 字节变成 277,328 字节；生成 `test.epub.bak`。
4. `bookshelf-cli parse` 回读：title「R4-06 写回测试」、author「豆包测试」、publisher「测试出版社」、language `en`；`query` 仍 1 本，没有重复行。
5. 换 600×900 绿色封面 + 写回：ZIP 里出现 `OPS/images/bookshelf-cover.jpg`（19,678 字节），`covers\<新key>.jpg` 同步改名，`cover_path` 指向新文件。
6. 再改一次标题，`rust-positions.json` 的 key 从 `3608…` 迁到 `843a…`，位置内容保留。

## 产物

- `E:\BookShelf\_audit\BookShelf-Setup-Windows-0.1.13.exe`
- `E:\BookShelf\_audit\BookShelf-Portable-Windows-0.1.13.zip`
- 截图：`_audit\r4-06-modal.png`（弹窗勾选项）、`_audit\r4-06-final.png`（写回后详情新封面）

## 还没做

- 只支持 EPUB；PDF/MOBI/AZW3 仍只改库。
- 不做 EPUB 内章节正文的元数据同步（只动 OPF 与封面条目）。
- 不做签名/加密 EPUB 的特殊处理，遇到 `META-INF/signatures.xml` 只原样带走（签名会因此失效，这类书建议别写回）。

## 下一步

R4-07：作者/系列归一（同名合并、别名映射、系列卷序整理）。
