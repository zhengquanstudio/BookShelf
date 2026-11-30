# 书格 Rust 迁移 · R2-02 位置记忆

> 前置：R2-01 Tauri 壳（`a39349c`）
> 一句话：**关掉再打开，书还停在你上次看到的地方——跨源 iframe 的滚动位置用一段 40 行的小桥接回 Rust。**

## 1. 结论先行

- 现在每个书 key 记一条 `{href, ratio, updated}`，落在 `%APPDATA%\BookShelf\rust-positions.json`，Rust 侧滚动即写、防抖 700 ms。
- 实测：把 `Outlines of Psychology` 滚到章末 → 关进程 → 重开 → 状态栏显示「从上次位置继续（100%）」，正文停在原处。
- 顺带修了「启动目录被 localStorage 顶掉」的问题：`--root` 优先级最高，其次是上次手输的目录。

## 2. 为什么需要一座桥

章节页由协议 `http://bookshelf.localhost/chapter/...` 提供，主界面是 `tauri://localhost`，**两者不同源**。主界面读不到 iframe 的 `scrollTop`，也改不了它。

```
主界面(tаuri://localhost)  ──postMessage──▶  章节页(http://bookshelf.localhost)
        ▲                                        │
        └────────── {t:'bspos', r:0.42} ──────────┘
```

所以 Rust 在返回章节 HTML 时，往 `</body>` 前塞一段脚本：

- 滚动 260 ms 防抖后，把 `scrollTop / (scrollHeight - clientHeight)` 报到父窗口；
- 收到 `{t:'bpseek', r}` 时按比例设回去；
- 页面就绪主动发一次 `bready`，父窗口这时才能把「该恢复的比例」投进去。

## 3. 两个坑

1. **`document.documentElement` 不一定是滚动容器。** XHTML 书在 quirks 模式下滚动的是 `body`，第一版只读 `documentElement.scrollTop`，结果每次都写 `ratio=0.0`，看起来"存了但永远回到开头"。现在统一走 `document.scrollingElement`，没有就退回 `documentElement`/`body`。
2. **`maxScroll<=0` 时不能上报。** 短章节一屏放得下，`scrollHeight - clientHeight` 是 0，除出来会是 `NaN/0`；早先就是这样把 0.0 写进文件的。现在直接 return，不污染已有位置。

## 4. 接口

```rust
#[tauri::command] fn save_position(key, href, ratio) -> ()   // 前端防抖调用
#[tauri::command] fn get_position(key) -> Option<Position>
// open_book 的返回值里多了 position，前端据此挑起始章节并投 seek
```

```jsonc
// %APPDATA%\BookShelf\rust-positions.json
{
  "5dc1fbd422c9016d6ae89d624260f46c": {
    "href": "OPS/chapter1.html",
    "ratio": 1.0,
    "updated": 1796046326
  }
}
```

## 5. 实测

| 步骤 | 结果 |
|---|---|
| 滚到章末 | 写盘 `ratio: 1.0` |
| 强杀进程后重开 | 状态栏「从上次位置继续（100%）」 |
| 正文落点 | 与关闭前同一屏 |
| 单元测试 | `with_bridge` 注入位置、无 `</body>` 兜底、壳页识别，3 passed |

## 6. 缺口

| 缺口 | 说明 |
|---|---|
| 只记比例不记字符 | 换字号/换窗口后比例会漂 |
| 没有 CFI | 真正的定位应该写 CFI（R1-05 已能用、23 条老库位置已互认），等接 foliate-js 的 `toRange` 再换 |
| 没有合并进 `library.db` | 现在是独立 JSON，迁移到 `reading_state.locator_json` + `cfi` 列是下一步 |

## 7. 下一步

1. **R2-03 书架落库**：扫描结果写 `library.db`（schema 5 已只读验证），位置从 JSON 迁到 `reading_state`。
2. **R2-04 打包**：`tauri build` → NSIS 安装包，双击可装。
3. **R2-05 连续阅读**：整书拼接 + 虚拟滚动，替代「一章一个 iframe」。
