# 书格 Rust 迁移 · R4-05 元数据编辑（v0.1.12）

> 目标：在线抓不到、或抓错了的书，用户能自己改；改完列表和详情立刻变。
> 范围：标题、副标题、作者、ISBN、出版社、出版日期、语言、系列、卷、简介，外加封面替换。

## 一、写库（`db.rs`）

新增 `BookPatch` 与 `update_book_metadata(conn, quick_hash, &patch)`：

| 表单字段 | 落库位置 | 说明 |
| --- | --- | --- |
| 书名 / 副标题 / 作者 / ISBN / 出版社 / 出版日期 / 语言 / 简介 | `books` 同名列（作者进 `author_raw`） | 空字符串统一转 `NULL`，即“清空” |
| 系列 | `series` 表 + `books.series_id` | 先查同名系列，没有才插入，不产生重复系列 |
| 卷 | `books.volume_raw` 存原文，`books.volume` 抽第一个数字 | “第2卷” → raw=第2卷、volume=2 |

与 R4-04 的 `apply_metadata` 区别：

- `apply_metadata` 是“补空”，`COALESCE` 保护已有值
- `update_book_metadata` 是“以表单为准”，允许清空
- 两者都会把 `meta_source` 改成 `manual`（抓取是 `network`），`confidence=100`

封面单独走 `set_cover_path`，只更新 `cover_path`。

## 二、封面替换

`thumb::save_cover_image(dir, key, bytes)`：

1. `image::load_from_memory` 解码，坏图直接报错，不落盘
2. 宽度超过 1400 时等比缩到 1400，避免用户选 10 MB 大图撑爆数据目录
3. 统一编码 JPEG（quality 88），写到 `<数据目录>\covers\<key>.jpg`
4. 原子写：先写临时文件再 rename

读取侧 `thumb_for(key)` 改成两级：先查 `cover_path` 指向的文件，没有再回书里读内嵌封面。这样 PDF/MOBI 这类原本没有封面、或想换封面的书都能显示。换完封面会清掉内存缩略图缓存，前端 URL 加 `?v=<版本号>` 防 WebView 复用旧图。

## 三、界面

详情抽屉底部新增「编辑元数据」按钮，弹出居中对话框：

- 顶部封面预览 + 「选择图片」（`<input type=file accept=image/*>`，前端 FileReader 转 data URL，限制 20 MB）
- 10 个字段：书名、副标题、作者、ISBN、出版社、出版日期、语言、系列、卷、简介
- 保存时先写元数据，再写封面；成功后关闭弹窗、toast「元数据已保存」、重载书库并刷新当前详情
- Esc / 点遮罩 / 取消都能关，不会误保存

## 四、实测

用 WebView2 远程调试（`WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9222`）直接驱动真界面，数据目录指向隔离副本 `_audit\r4-05-test`，不动用户库：

| 操作 | 结果 |
| --- | --- |
| 打开《扶桑》详情 → 编辑元数据 | 弹窗带出原值，封面显示 |
| 改出版社=测试出版社、日期=2026-03、系列=测试系列、卷=第2卷、简介 | 保存后 `book_detail` 全部为新值 |
| 画一张 600×900 红底图当封面 | `covers\<key>.jpg` 18.5 KB；`/thumb/<key>?v=1` 返回 200、4.2 KB、256×384 |
| 保存后详情抽屉 | 新封面与新字段立即显示，`meta_source=manual`、`confidence=100` |
| 单测 | `cargo test -p bookshelf-core --lib` **70 passed** |

## 五、踩坑记录

1. **`COALESCE(volume, volume_raw)` 会把整行详情读崩**：`volume` 是 INTEGER、`volume_raw` 是 TEXT，COALESCE 返回整数后 `row.get::<Option<String>>` 报 `Invalid column type Integer`。改成 `COALESCE(volume_raw, CAST(volume AS TEXT))`，并补了回归测试。
2. **卷号解析不能只看开头**：“第2卷”开头是汉字，`take_while(is_digit)` 得到空串。改成先找第一个数字再取连续数字段。
3. **`RgbImage::save("x.jpg.tmp")` 不认扩展名**：临时文件后缀 `.tmp` 导致 `The file extension .tmp was not recognized`。改成显式 `JpegEncoder::new_with_quality(...).write_image(...)`，再走原子写。
4. **`std::fs::read` 不接受 `String`**：`cover_path` 读出来是 `String`，必须 `Path::new(&path)`。

## 六、已知限制

- 只改数据库，不改 EPUB 内部 `content.opf`（写回是 R4-06）
- 换封面只换书格自己的封面，不会把图片塞进电子书文件
- 一次只能编辑一本，没有多选批量改字段

## 七、产物

- 安装包：`BookShelf-Setup-Windows-0.1.12.exe`（4.04 MiB，SHA-256 `3D975C7547D5A6CCD05EA376E6804458208B3AAC104163918964B27705083173`）
- 免安装：`BookShelf-Portable-Windows-0.1.12.zip`（SHA-256 `E844CE7E186221B854B5ACF16451772FFA66C5206FB901FED8DBF4C6BB5CFD45`）
- 版本：`0.1.12`，tag `书格-BookShelf-v0.1.12`
- 界面截图：`_audit\r4-05-final.png`
