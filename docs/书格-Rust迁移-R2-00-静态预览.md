# 书格 Rust 迁移 · R2-00 静态预览

> 前置：R1-06 缩略图（`3dcb3b1`）
> 一句话：**不用 Tauri，一条命令就能把书库页和阅读页导成静态 HTML，双击就看见——R2 的界面长什么样，先在这层验证。**

## 1. 结论先行

- `bookshelf-cli preview <目录> --out D --limit N` 一条命令产出 `index.html`（封面网格）+ `reader.html`（目录 + 正文 iframe）+ `res/`（图片、CSS）。
- 24 本实测：**全部有封面、0 失败**；阅读页正文 18,919 字/章，图片路径按协议规则改成相对路径后浏览器可直接读。
- 意义在于：R2 里的三件事——**封面怎么显示、正文怎么排版、图片怎么取**——在这里已经跑通了一遍，Tauri 只是把"本地文件"换成"自定义协议"。
- 这一步故意不进 Tauri：Tauri 要拉 WebView2、Node 脚手架、Rust 编译链三套东西，先用零依赖的静态页把界面口径试出来，返工成本最低。

## 2. 产物结构

```
preview/
├── index.html          书库网格（封面 + 书名 + 作者 + 哈希短码）
├── reader.html         左目录 / 右正文
├── chapter-1..3.html   正文（放在根目录，资源用相对路径）
├── covers/<key>.jpg    256×384 缩略图
└── res/<key>/...       包内资源原样导出（图片、CSS、字体）
```

```mermaid
flowchart LR
    A["epub 文件"] --> B["parse<br/>元数据 + 章节"]
    A --> C["quick_hash"]
    C --> D["make_thumb<br/>covers/key.jpg"]
    B --> E["read_chapter_for_render<br/>产出 bookshelf://res/ URL"]
    E --> F["read_resource<br/>导出到 res/key/"]
    E --> G["前缀替换<br/>bookshelf://res/ → res/key/"]
    G --> H["chapter-N.html（根目录）"]
    D --> I["index.html 网格"]
    F --> H
    G --> J["reader.html 目录 + iframe"]
```

## 3. 两个必须踩对的点

1. **章节文件必须放在输出根目录。** 一开始放到 `res/<key>/` 下，结果 `res/<key>/OPS/Images/a.jpg` 被解析成 `res/<key>/res/<key>/OPS/...`，图片全裂。移到根目录后一步到位。
2. **落盘文件名要百分号解码。** 协议 URL 里是 `%20`、`%E5%90%89` 这类编码，浏览器请求时按 URL 解码找文件；如果按编码串原样建文件，中文名/带空格的资源永远 404。导出时用解码后的名字，请求时编码路径，正好对上。

另外：`&amp;shy;` 这类"书自己把实体再转义一遍"的脏数据会原样显示成 `mind&shy;substance`——这是源文件缺陷（已验证输出字节与原文一致），不属解析问题，后续可以加一层文本清洗。

## 4. 实测

| 指标 | 结果 |
|---|---|
| 24 本书库页 | 24/24 有封面，0 失败，页面 1.5 MB 截图 |
| 阅读页 | 3 章正文 + 目录，正文 18,919 字/章，排版由书内 CSS 决定 |
| 资源导出 | 30 个文件 / 724 KB，CSS 与图片均落地 |
| 缩略图 | 25–39 KB / 张，网格 6 列不糊 |

## 5. 下一步（R2 正式开工）

1. Tauri v2 壳 + `tauri-plugin-*`：把 `preview` 的产物路径改成 `bookshelf://res/<包内路径>` 自定义协议，直接复用 `read_chapter_for_render`。
2. 前端：书库页接 `scan` + `thumb`，阅读页接 foliate-js 的 `toRange` 把 CFI 落到 DOM。
3. 验收：真实书打开、翻 3 章、图片在、退出重进回到同一位置。
