# R4-02 扫描规则与扫描日志（v0.1.9）

> 目标：把"哪些文件不进书库、为什么"变成能看见的东西——每种跳过原因都有计数和可读文案，每次扫描落一行日志；临时/半成品文件不再被扫进书库。
> 验收：跳过原因与 1.1.7 口径一致（体积、扩展名、隐藏目录、临时文件），界面与日志都能查。

## 一、跳过规则

| 规则 | 判定 | 界面文案 |
| --- | --- | --- |
| 体积 | `size < min_size_kb`（默认 50 KB） | `文件过小（N 字节 < K KB）` |
| 扩展名 | 不属于 `epub/mobi/azw3/pdf/txt/md/html/fb2…` | 只计数「非书」 |
| 隐藏 | 路径段以 `.` 开头，或 Windows 文件带 `Hidden` 属性 | 只计数「隐藏」 |
| 临时文件 | `~$xxx`、`.~xxx`、`*.tmp/.part/.partial/.download/.crdownload/.!ut` | 只计数「临时」 |
| 读不到 | `stat` 失败（权限、拔盘、坏文件） | 进 `skipped` 明细 + 计数 |
| 指纹失败 | `quick_hash` 读不到前 64KB | 进 `skipped` 明细 + 计数 |

配置入口：`ScanOptions { min_size_kb, ignore_hidden, skip_temp, extensions, … }`；命令行 `scan --min-size-kb N --keep-temp --ext epub,md`。

设计取舍：

- **临时文件先于扩展名判定**，因为 `.epub.crdownload` 的扩展名是 `crdownload`、`~$书.epub` 扩展名却是 `epub`——后者只有按文件名前缀才拦得住。
- **隐藏/非书/临时只计数不建明细**：真实库里非书文件有 4659 个，逐条塞进 `entries` 会把结果撑爆；`too_small`、`unreadable`、`hash_error` 才是需要逐个排查的，保留明细。
- 计数结构 `SkipStats` 带 `total()` 和 `summary()`，界面、日志、CLI 共用一套文案，不会三处对不上。

## 二、扫描日志

位置：`%APPDATA%\BookShelf\scan-log.jsonl`，一行一次扫描，追加写。

```json
{"added":1078,"at":"2026-12-01T01:35:23.717912300+08:00","changed":0,"hashed":1078,
 "mode":"incremental","ms":7486,"removed":0,"root":"F:\\E-book","scanned":2950,
 "skip_detail":"隐藏 25 · 非书 4659","skipped":4684,"unchanged":1872}
```

字段：`at / root / mode / scanned / added / changed / removed / unchanged / hashed / skipped / skip_detail / ms`。
日志只追加、不清理；要排查"为什么某本书没进库"直接搜文件名或看 `skip_detail`。

## 三、界面

点「扫描」完成后提示条（toast）带跳过统计：

```text
扫描 2950 本 · 新增 1078 · 变更 0 · 移除 0 · 未变 1872 · 跳过 4684（隐藏 25 · 非书 4659） · 7486 ms
```

`无` 时不显示括号，避免出现「跳过 0（无）」。

## 四、实测

真实库 `F:\E-book`（2950 个 EPUB / 4659 个非书文件 / 25 个隐藏项）：

| 项 | 结果 |
| --- | --- |
| `accepted` | 2947（3 本小于 50 KB） |
| `too_small` | 3 |
| `hidden` | 25 |
| `temp` | 0 |
| `unsupported` | 4659 |
| `unreadable / hash_error` | 0 / 0 |

沙箱（34 本 + `~$draft.epub` + `half.epub.crdownload` + `.hidden\x.epub` + `readme.txt`）：

```text
accepted=34, temp=2, hidden=1, unsupported=1, too_small=0
```

实机点击「扫描」：日志落 `%APPDATA%\BookShelf\scan-log.jsonl`，`ms=7486`、`skip_detail="隐藏 25 · 非书 4659"`；扫描后书架 2950 本（PDF/MOBI/AZW3 也进了库，只是还没有封面与正文——R4-03/R8 处理）。

`cargo test -p bookshelf-core`：58 passed（新增跳过统计单测）。

## 五、下一步

R4-03 元数据抽取补强：PDF 读文档信息字典、MOBI/AZW3 读 EXTH，让上面这批 PDF 与 MOBI/AZW3 至少能出标题/作者/语言。
