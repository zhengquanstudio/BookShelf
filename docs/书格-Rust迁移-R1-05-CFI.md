# 书格 Rust 迁移 · R1-05 CFI 解析与生成

> 前置：R1-04 资源协议（`885112d`）
> 一句话：**老库里 23 条真实阅读位置（全是 CFI）现在 Rust 能读回、能往返、能给出章节序号，且与 foliate-js 双向一致。**

## 1. 结论先行

- **不是从规范抄例子，是拿真实数据反推的**。老客户端把阅读位置存在 `reading_state.locator_json`，里面 `cfi` 字段 23 条全部是 CFI 字符串，形态比教科书复杂：有 `parent,start,end` 三段式区间，有 `,,` 这种中间段为空的写法，有带 `[chapter]` 断言和 `#锚点` 的 href 并存。
- **往返逐字节一致**：23/23 条 `parse → toString` 与原串完全相同；与 foliate-js 比对 **23/23 一致**（含 spine 序号）。
- **章节序号对得上**：拿 CFI 里 `/6/30` 推出的章节序号去比书里同 href 的章节位置，**21/21 命中**（另外 2 本已从磁盘删除，无法核对）。
- **踩到一个真坑**：字符偏移必须写在**奇数文字步**上。写在偶数元素步（`/2:7`）时，foliate-js 序列化会静默丢掉 offset（它的 `partToString` 只对 `index % 2 === 1` 输出 `:offset`），位置退化成"整段开头"且不报错。已把生成器改成固定追加 `/1:{offset}`，并加了 `validate()` 主动报警。

## 2. 数据结构

```text
epubcfi( /6/30 ! /4 , /12/1:88 , /16/1:59 )
          └──┬──┘   └┬┘   └──┬──┘   └──┬──┘
           parent    !    start      end
```

- **parent**：`/6` 是 package 的 spine 元素，`/30` 是第 15 个 itemref（偶数步，`2*(n+1)`）；`!` 之后进入章节内容文档。
- **start / end**：只是挂在 parent 最后一段上的尾巴，可任意为空。
- 硬压缩成"两条完整路径"就会丢掉 parent，`epubcfi(/6/2!/4/2,,/2)` 这类往返必然失败——所以模型必须三段式。

| 类型 | 说明 | 例 |
|---|---|---|
| `Cfi::Path` | 单点 | `epubcfi(/6/4[chap01ref]!/4/body01/10/1:3[yyy])` |
| `Cfi::Range` | 区间（parent + start + end） | `epubcfi(/6/30!/4,/12/1:88,/16/1:59)` |
| `Segment.indirection` | 该段是否由 `!` 引入 | 第二段起为 true |
| `Step.offset` | 字符偏移，只允许奇数步 | `/1:88` |
| `Step.assertion` | `[id]`，`^` 转义已处理 | `/2[chapter]` |
| `Step.raw_extra` | 不认识的 `~`/`@` 尾巴，原样保留 | `/2~3.14` |

## 3. 接口

```rust
Cfi::parse(&str) -> Result<Cfi>        // 容错：允许不带 epubcfi() 包裹
Cfi::to_string() -> String
Cfi::start_path() -> &CfiPath          // 父路径
Cfi::char_offset() -> Option<usize>
Cfi::element_path() -> String          // 去掉字符偏移，用于段落级比较
Cfi::is_range() -> bool

cfi::spine_step(i) -> usize
cfi::chapter_cfi(spine_index, idref) -> String          // /6/{2*(i+1)}
cfi::element_cfi(spine_index, &[2,10,2]) -> String
cfi::point_cfi(spine_index, &[2,10,2], 7) -> String     // 末尾补 /1:7
cfi::spine_index_of(&Cfi) -> Option<usize>
cfi::validate(&Cfi) -> Vec<String>                      // 规则体检
```

CLI：

```powershell
bookshelf-cli cfi parse "epubcfi(/6/30!/4,/12/1:88,/16/1:59)"
bookshelf-cli cfi gen --spine 14 --steps 2,10,2 --offset 7
bookshelf-cli cfi index "F:\E-book\...\巨流河.epub"    # 全书章节 ↔ CFI 对照表
```

## 4. 与 foliate-js 的互认

`_audit/foliate-js/epubcfi.mjs`（临时比对用，未入仓）+ `interop.mjs` 做对照：

| 方向 | 用例 | 结果 |
|---|---|---|
| Rust 生成 → foliate 解析 | 6 个（chapter / element / point，横跨 spine 0–5） | 6/6 spine 一致、往返一致 |
| 老库真实 CFI → Rust 解析 | 23 条 | 23/23 往返一致 |
| 老库真实 CFI → foliate 解析 | 23 条 | 23/23 往返一致 |
| 两边 spine 序号比对 | 23 条 | 23/23 相同 |
| CFI 序号 ↔ 书内 href 位置 | 21 条（2 本文件已删） | 21/21 命中 |

foliate 的行为差异（记录在此，避免以后重新踩）：

1. `toString` 只对奇数步输出 `:offset`——偶数步上的 offset 会被吞。
2. `fake.toIndex(parts)` 吃的是**扁平** parts 列表，不是 `parse()` 返回的分段数组。
3. 它接受双逗号空段，`parse` 返回 `{parent, start, end}` 且任一段可为空数组。
4. `toString` 没有导出（内部函数），做比对时要自己补 `export`。

## 5. 迁移口径（阅读位置）

| 项 | 现状 | 迁移动作 |
|---|---|---|
| 存储 | `reading_state.locator_json`：`{type, cfi, href, label, page, total}` | Rust 直接读 `cfi` 字段，不必换算 |
| `href` | 带 `#锚点`（如 `OPS/chapter001.html#a002`） | 取前段作章节定位，锚点交前端 |
| `page/total` | 老客户端的"第 N 页 / 共 M 页"，与 CFI 两套口径 | 新一代按 CFI + 百分比；`percent` 字段可直接沿用 |
| 缺失处理 | 2 条记录指向已删文件 | 读到就打"文件缺失"，位置保留不丢 |

**新库建议**：`reading_state` 保留 `locator_json` 原样（老客户端还要用），另加一列 `cfi` 存归一后的字符串，双写不冲突。

## 6. 已知缺口

| 缺口 | 说明 | 计划 |
|---|---|---|
| CFI → DOM 实际定位 | 需要真 DOM（foliate 的 `toRange`/`partsToNode` 在浏览器里跑），Rust 端只做字符串层 | Tauri 壳阶段：前端解析 CFI 直接定位，Rust 只提供章节与资源 |
| TXT / PDF / MOBI | 没有 CFI 概念，老客户端用字符偏移 / 页码 | TXT 保留字符偏移；PDF 用页码+缩放；各自独立 locator |
| 生成侧元素路径 | 需要 DOM 才能算"第几个子节点"；Rust 只用调用方给的偶数步 | 由前端算好路径传给 Rust 落库，或 Rust 侧后续接一个轻量 DOM |
| 断言校验 | `[id]` 目前只保留不核对 | 需要时可回读章节 XHTML 校验 id 是否仍存在 |

## 7. 复现

```powershell
cd E:\BookShelf\rust
cargo test -p bookshelf-core cfi        # 12 条测试（含 18 个真实 CFI 串）
cargo build --release

# 双向互认（临时脚本，在 _audit 下）
cd E:\BookShelf\_audit\foliate-js
node interop.mjs "epubcfi(/6/30!/4,/12/1:88,/16/1:59)" "epubcfi(/6/2!/4/2,,/2)"
```

## 8. 下一步：R1-06 封面缩略图批量

CFI 字符串层已够用，真正定位要等 Web 层。下一件"能立刻看到效果"的事是**批量缩略图**：拿 `CoverCache` 跑全库 2947 本，产出统一尺寸（建议 256×384 或 320×480）的 webp/jpg，无封面走占位图。这一项做完，Tauri 书库页就有真实封面可看，不必等前端排版。
