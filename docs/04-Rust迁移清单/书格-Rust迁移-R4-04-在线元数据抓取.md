# 书格 Rust 迁移 · R4-04 在线元数据抓取（v0.1.11）

> 目标：书库里那些只有文件名、没有作者/出版社/简介的书，能联网一次补齐。
> 范围：在线检索 + 候选打分 + 手动应用写回。不做自动批量抓取（留给 R4-05 的编辑对话框一起考虑）。

## 一、核心模块 `meta_fetch.rs`

四类数据源统一成一个 `Candidate`：

| 字段 | 说明 |
| --- | --- |
| `source` / `source_label` | `douban` / `crossref` / `google-books` / `openlibrary` |
| `title` `author` `publisher` `publish_date` `isbn` `language` | 候选元数据，拿不到为 `null` |
| `description` `cover_url` `detail_url` | 简介、封面地址、详情页 |
| `score` | 本地打分，用于排序与写回 confidence |

流程：

1. `FetchQuery { title, author, isbn }`，`is_empty()` 防呆（标题和 ISBN 都空直接拒绝）
2. `fetch_all(&query, &sources)` **串行**跑各源，每源 15 秒超时；单源失败只进 `errors`，不影响其他源
3. `rank_and_merge` 统一打分、去重合并
4. 最多返回 12 条候选，按分数降序

打分规则：

- ISBN 命中 **+60**（忽略连字符后比较）
- 标题完全相等 **+30**；互相包含 **+22**；否则按字符覆盖率最多 **+15**
- 作者有交集 **+15**
- 有简介 **+2**
- 同标题候选合并：只补空字段，已填字段保留高分源的值（不让低分源覆盖豆瓣的书名）

## 二、各源实现

| 源 | 接口 | 解析要点 |
| --- | --- | --- |
| 豆瓣读书 | `douban.com/search?cat=1001&q=` | 按 `class="result"` 分块；`nbg` 的 `title` 取书名；`subject-cast` 拆作者/出版社/年份；`<p>` 取简介；`url=` 百分号解码出 `book.douban.com` 详情链接 |
| Crossref | `api.crossref.org/works?query.bibliographic=` | 有 ISBN 时用 ISBN 当检索词；取 title/author/publisher/日期/ISBN/language/abstract/URL |
| Google Books | `googleapis.com/books/v1/volumes?q=` | JSON，`volumeInfo` 直取 |
| OpenLibrary | `openlibrary.org/search.json?q=` | JSON，`docs` 数组直取 |

网络层用 `ureq`（`tls` + `gzip` + `json`，关闭默认特性），不引入 async 运行时；超时 15 秒，UA 固定 `BookShelf/0.1 (+https://github.com/zhengquanstudio/BookShelf)`。

## 三、写回数据库

`db::apply_metadata(conn, quick_hash, &Candidate)`：

- 用 `COALESCE(现有值, 新值)` 只补空字段，不覆盖用户已改过的数据
- `meta_source='network'`、`confidence = score`
- 同时更新 `updated_at`

桌面端两个命令：

- `fetch_metadata(key, sources)`：从库里读 title/author/isbn（标题为空回落到文件名），网络请求放 `spawn_blocking`，不卡 UI
- `apply_fetched_metadata(key, candidate)`：写回选中的候选

CLI 对应 `fetch`：

```text
bookshelf-cli fetch <title> [--author A] [--isbn X] [--sources douban,crossref] [--apply DB --key H]
```

## 四、界面（详情抽屉）

「简介」下方新增「在线补全元数据」区块：

- 四个数据源复选框，默认勾豆瓣 + Crossref
- 「检索元数据」按钮，检索中禁用并提示“每个源最多 15 秒”
- 候选列表：书名 + 分数、来源/作者/出版社/年份/ISBN、右侧「应用」按钮
- 失败的源在列表底部红字显示原因
- 应用成功 toast「已写回元数据」并刷新抽屉

## 五、实测

| 查询 | 结果 |
| --- | --- |
| `fetch "活着" --author 余华 --sources douban` | 《活着》/余华/作家出版社/2012/简介/`book.douban.com/subject/4913064/`，score 52，errors 空 |
| `fetch "红书" --author 荣格 --sources douban` | 第 1 条《红书》/荣格/中央编译出版社/2012；第 2 条《红书（彩图版）》作者与出版社、年份也正确识别 |
| `fetch "扶桑" --author 严歌苓 --apply 测试库 --key ...` | 写回 1 行；出版社 春风文艺出版社、年份 1998、简介补齐，原有标题/作者未被覆盖 |
| `--sources crossref`（中文 ISBN） | Crossref 无该 ISBN 记录，返回空候选 + 无异常 |
| Google Books / OpenLibrary | 本机网络 20 秒超时，代码保留，失败只进 `errors` |
| 豆瓣不带 `cat=1001` | 返回 15 KB 页面无结果；必须带 `cat=1001` |

单测：`cargo test -p bookshelf-core` **68 passed**（新增 meta_fetch 4 个）。

## 六、踩坑记录

1. **`abstract` 是 Rust 关键字**：结构体字段不能叫 `abstract`，改成 `abstract_text` + `#[serde(rename = "abstract")]`。
2. **测试 HTML 里的 `href="#"` 提前终止 `r#"` 原始字符串**：改用 `r##"..."##`。
3. **Crossref `select` 参数返回 400**：`select=title,...,ISBN,...` 组合不被接受；干脆去掉 `select`，拿完整条目本地挑字段。
4. **豆瓣 `subject-cast` 字段数不固定**：`作者 / 译者 / 出版社 / 出版年 / 价格`，按下标硬取会把译者当出版社；改成按特征识别——4 位年份归 `publish_date`，含「出版社/书局/印书馆/Press」的归 `publisher`，剩下的第一段当作者。
5. **豆瓣详情链接藏在 `link2/?url=` 的百分号编码里**：不能先找 `book.douban.com` 再截断，要取 `url=` 之后到 `&`/`"` 的整段再解码。

## 七、已知限制

- 豆瓣搜索结果页不含 ISBN，ISBN 只能靠 Crossref 补；中文书 Crossref 覆盖率低
- 封面只存 `cover_url`，还没有下载入库（封面抓取放 R4-05 之后统一做）
- 一次只补一本，没有“扫描后批量补全”
- Google Books / OpenLibrary 在本机网络下不可达，需要代理才能验证

## 八、产物

- 安装包：`BookShelf-Setup-Windows-0.1.11.exe`（4.02 MiB，SHA-256 `07B77CC854AC7F0E2C31688EDC85E2FACCC4DE78126B4560A060D92E987B1BEF`）
- 免安装：`BookShelf-Portable-Windows-0.1.11.zip`（SHA-256 `646432AB7705232A380D9F35F27C6A8918E2711C1EFCE1F42DD3686BA6643D4B`）
- 版本：`0.1.11`，tag `书格-BookShelf-v0.1.11`
