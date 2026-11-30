# 书格 Rust 迁移 · R1-04 资源协议与路径重写

> 对应提交：R1-04（`feat/rust-core-r0` 分支）
> 前置：R0 骨架（`d7aeb44`）、R1-01 目录（`cd32507`）、R1-02/R1-03 封面与正文（`0d42160`）
> 一句话：**章节 XHTML 里的 `../Images/x.jpg` 现在会被改写成 `bookshelf://res/OPS/Images/x.jpg`，WebView 按这个 URL 就能拿到字节。**

## 1. 结论先行

- **能力已闭环**：从"取到一章原样 XHTML"推进到"取到能直接塞进 WebView 的 XHTML"。图片、样式表、内部锚点链接都改写成协议 URL。
- **实测无遗漏**：120 本随机书 **120/120** 渲染成功，抽检 219 条引用 **218 条能按协议取回**；唯一 1 条取不到的是**书自身写坏了**（`重生：创业时代.epub` 的 `cover.xhtml` 引用了包里并不存在的 `stylesheet_20150610.css`），不是我们的解析问题。
- **顺手修掉一个真 bug**：`read_resource` 只按原样路径查索引，传入百分号编码的 URL 路径（`%E5%B0%81%E9%9D%A2%201.jpg`）会报"包内找不到资源"。**这正好是 WebView 协议回调会传入的形态**——不修，则任何中文名/带空格文件名的图片在界面上都会 404。现在四类写法（原样 / 解码后 / 包内绝对 / 相对 OPF 目录）都会归一。
- **进程内开销可忽略**：`renderall` 在单进程里连渲染 1653 章（12 本书）共 0.4 秒，**平均 0.3 ms/章**，引用 5874 条、缺失 0 条。翻页慢不慢以后由 WebView 排版决定，不在取文这一环。

## 2. 协议约定

| 项 | 约定 | 理由 |
|---|---|---|
| 协议名 | `bookshelf://res/` | 自定义 scheme，Tauri 注册后可在 WebView 内直接使用；不用 `file://`，避免绕开权限模型 |
| 路径部分 | **包内绝对路径**（相对 ZIP 根），不是文件系统路径 | 一本 EPUB 一个命名空间，天然隔离；也便于缓存键复用 |
| 字符编码 | 只保留 `A-Z a-z 0-9 - . _ ~` 与 `/`，其余按 RFC 3986 百分号编码 | 空格、中文、`#`、`?` 在 URL 里必须编码，否则 WebView 会当成 fragment/query |
| 锚点 | 章节自身锚点留在 `href` 的 `#` 后面，不进协议 URL | `#` 之后归前端定位，不归资源层 |
| 前缀可配置 | `read_chapter_for_render(href, prefix)` 第二个参数可换 | 换 Tauri 版本或换 scheme 名不用改核心 |
| 缺失上报 | `RewrittenChapter.missing` 列出包里查不到的引用 | 坏书很常见（改了图名没改正文），静默 404 最难查 |

URL 流转：

```mermaid
flowchart LR
    A["EPUB 内 XHTML<br/>img src=&quot;../Images/封面 1.jpg&quot;"] --> B["rewrite_refs()<br/>resolve_href 归一"]
    B --> C["包内绝对路径<br/>OPS/Images/封面 1.jpg"]
    C --> D["percent_encode_path()<br/>保留 / 与 unreserved"]
    D --> E["bookshelf://res/OPS/Images/%E5%B0%81%E9%9D%A2%201.jpg"]
    E --> F["WebView 请求"]
    F --> G["Tauri 协议处理器<br/>剥掉前缀"]
    G --> H["EpubBook::read_resource()<br/>四类写法归一 + 大小写校正"]
    H --> I["ZIP 真实条目字节<br/>+ 正确 Content-Type"]
```

## 3. 重写规则

只处理**属性值**，不做整篇 HTML 解析——避免把 XHTML 重排导致的正则/序列化风险。

| 情形 | 处理 | 例 |
|---|---|---|
| 相对路径（含 `../`、`./`） | 按章节所在目录归一成包内绝对路径，再编码 | `../Images/a.jpg` → `bookshelf://res/OPS/Images/a.jpg` |
| 已是包内绝对路径 | 直接编码 | `/OPS/a.css` → `bookshelf://res/OPS/a.css` |
| 纯锚点 | **不动** | `#note1` 保持原样 |
| 外链 | **不动** | `http(s):`、`//`、`mailto:`、`tel:`、`data:`、`javascript:`、`blob:`、`ftp:` |
| 带锚点的资源引用 | 拆开：路径改写，锚点接回 | `../a.html#sec2` → `bookshelf://res/OPS/a.html#sec2` |
| SVG 的 `xlink:href` | **要改**（很多封面页用 SVG 包图） | `<image xlink:href="../Images/c.jpg"/>` |
| 属性名边界 | 只在 `src`/`href`/`poster`/`xlink:href`/`data` 且左边界是空白或 `<`、`/` 时命中 | 不会误伤 `data-src`、`og:image` 之类 |
| 引号形式 | 双引号、单引号、**无引号**都支持 | `<img src=../a.jpg>` |
| 标签内的 `>` | 先扫到真正的标签结束（跳过引号内的 `>`） | 属性值里含 `>` 不会切错 |

物理实现（`rewrite.rs`）：

1. 扫描全部 `<tag ...>`，用 `find_tag_end` 找到标签边界；
2. 对每个标签收集 `edits: (起, 止, 新值)`，**最后一次性拼装**，避免边改边错位；
3. `refs` 按出现顺序去重收集，供预加载与自检。

## 4. 接口

```rust
// 核心
pub fn rewrite_refs(html: &str, chapter_href: &str, prefix: &str) -> RewriteResult
pub struct RewriteResult { pub html: String, pub refs: Vec<String> }

pub struct RewrittenChapter {
    pub href: String,
    pub fragment: Option<String>,
    pub html: String,
    pub refs: Vec<String>,    // 本章引用（去重，包内路径）
    pub missing: Vec<String>, // 包里查不到的引用
}

impl EpubBook {
    pub fn read_chapter_for_render(&mut self, href: &str, prefix: &str) -> Result<RewrittenChapter>;
    pub fn has_resource(&self, href: &str) -> bool; // 只查索引，不解压
    fn resource_candidates(&self, href: &str) -> Vec<String>; // 四类写法归一
}
```

旧的 `read_chapter()`（返回原样 XHTML）**保留**，给需要自己处理样式的调用方（比如以后自研排版）。

## 5. 实测

环境：Windows / release 构建 / `F:\E-book` 随机抽样。

| 指标 | 结果 |
|---|---|
| 随机 120 本首章渲染 | 120/120 成功 |
| 抽检引用可取回 | 218 / 219（1 条为书自身缺文件） |
| 15 本 × 前 5 章引用抽检 | 75 条（含 34 张图）全部取回 |
| 12 本全书渲染 | 1653 章 / 0.4 s / **0.3 ms 每章** |
| 引用总量（同上） | 5874 条，缺失 0 |
| 单元测试 | **34 passed**（新增 7 条：6 条重写 + 1 条协议往返） |

样本对照（`巨流河` 前言章）：

```json
{ "refs": 1, "refs_sample": ["OPS/css/main.css"],
  "preview": "...<link rel=\"stylesheet\" href=\"bookshelf://res/OPS/css/main.css\"/>..." }
```

## 6. 本轮踩的坑

1. **`read_resource` 不认编码路径**：协议 URL 一定是编码后的，必须先在索引里归一。
   `resolve_href_real` 不能直接兜底——它会把已经是包内绝对的路径再拼一次 OPF 目录，变成 `OPS/OPS/...`。
   解决办法是 `resource_candidates()` 列出 6 个候选（原样、解码、根归一、根归一解码、OPF 归一、OPF 归一解码）。
2. **`r#"..."#` 装不下含 `#` 的 HTML 片段**：`href="#note1"` 会提前终止原始字符串，测试改用 `r##"..."##`。
3. **`&str` 与 `&&str` 比较**：`for name in URL_ATTRS` 拿到的是 `&&str`，比较要写 `*name == "href"`。
4. **切片越界风险**：`xlink:` 前缀判断改用 `lower.as_bytes()` 而非 `str` 切片，避免切在多字节字符中间 panic。
5. **误判"取不到"**：先怀疑自己，最后发现是书的 `cover.xhtml` 引用了不存在的 CSS。**遇到单条异常先看书本身**，别急着改解析器；`missing` 字段就是为了让这种情况一眼可见。

## 7. 已知缺口（R1-05 之前不处理）

| 缺口 | 影响 | 计划 |
|---|---|---|
| CSS 内部 `url()` 未重写 | 背景图、内嵌字体可能不显示 | R1-05 后半或 Tauri 壳阶段，按需处理 |
| `srcset` / `imagesrcset` | 高清屏多图源只取 `src` | 同上，绝大多数中文 EPUB 不用 |
| 内联 `style="background:url(...)"` | 同上 | 同上 |
| HTML 实体 `&amp;` 在路径里 | 极少见，暂不解码属性值实体 | 观察真实书反馈 |
| `missing` 只是上报 | 界面上应显示占位图而不是空白 | Tauri 壳阶段 |

## 8. 复现命令

```powershell
cd E:\BookShelf\rust
cargo test --workspace
cargo build --release

$exe = ".\target\release\bookshelf-cli.exe"

# 单章：看 refs 是否变成协议 URL
& $exe render "F:\E-book\齐邦媛\巨流河 (1043)\齐邦媛 - 巨流河.epub" "OPS/chapter3.html"

# 单章：把改写后的 HTML 落盘，直接丢浏览器看效果（协议部分会 404，路径正确性可肉眼核对）
& $exe render "..." "..." --out .\_audit\ch.html

# 全书渲染 + 计时
& $exe renderall "F:\E-book\李野新 - 香奈儿和她的浪漫传奇.epub"

# 列出全书章节（供脚本抽样）
& $exe parse "..." --all
```

## 9. 下一步

**R1-05：CFI 生成与解析。** 验收口径：Rust 端对同一段落生成的 CFI，能被 foliate-js 解析到同一位置并回写一致；老 Python 客户端生成的历史阅读位置不能丢（迁移期要能互认或能一次性换算）。
之后才是 R1-06 封面缩略图批量（2947 本、无封面走占位），然后才进 Tauri 壳。
