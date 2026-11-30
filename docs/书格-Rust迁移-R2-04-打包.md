# R2-04 首次打包（NSIS 安装包）

- 日期：2026-11-30
- 结论：**第一个能双击安装的 `书格.exe` 已经出来**——`rust\target\release\bundle\nsis\BookShelf_0.1.0_x64-setup.exe`，2.53 MiB，静默装完就能跑，实测 34 本扫描 3.4 s、封面全出。

## 1. 工具链

| 项 | 值 |
| --- | --- |
| tauri-cli | 2.13.0（`npm i -g @tauri-apps/cli@2`，全局，7 s 装完；不引入 node_modules） |
| NSIS | 3.13，装在 `D:\NSIS`（备用）；**实际用的是 Tauri 自己下载到 `%LOCALAPPDATA%\tauri\nsis-3.13`** |
| 主程序 | `rust\target\release\bookshelf-desktop.exe`，10.75 MB |
| 安装包 | `BookShelf_0.1.0_x64-setup.exe`，2,651,653 字节 |

所以：`tauri build` 确实自带 NSIS 下载逻辑，系统里的 `D:\NSIS` 只是离线兜底，两者不冲突。

## 2. 首次失败与重试（记住这条）

第一次跑 `tauri build --bundles nsis`：

```
Downloading https://github.com/tauri-apps/binary-releases/releases/download/nsis-3.13/nsis-3.13.zip
Info validating hash
Info extracting NSIS
failed to bundle project: `拒绝访问。 (os error 5)`
```

原因：解压 NSIS 到 `%LOCALAPPDATA%\tauri\nsis-3.13` 时，`makensis.exe` 刚落地就被杀毒/系统扫描占用，写入被拒。**同一命令原样重跑一次即成功**，之后的机制就都复用这份缓存了。

排查口诀：`os error 5` + 已经看到 `extracting NSIS` → 不是缺工具，是文件被占用，重试；重试还不行就把 `%LOCALAPPDATA%\tauri` 整个删掉重下。

## 3. 打包产物与验证

```powershell
cd E:\BookShelf\rust\apps\desktop
$env:Path += ";C:\Users\laisy\.cargo\bin"
tauri build --bundles nsis      # 增量 2m14s（含 tauri/macros 首次编译）
```

静默安装到测试目录验证：

```powershell
BookShelf_0.1.0_x64-setup.exe /S /D=E:\BookShelf\_audit\installed
```

结果：目录里只有 `bookshelf-desktop.exe`（10.75 MB）+ `uninstall.exe`；启动后窗口标题「书格」、1296×899、`Responding=True`，书库网格 34 本 / 3429 ms，封面全部渲染正常（截图 `_audit\nsis-run.png`）。

NSIS 唯一告警：`LangString "choowHowToInstall" is not set in language table of language English` —— Tauri 模板自带的多语言缺项，不影响中英文安装流程，暂不处理。

## 4. 现在的包是什么状态

- 应用名（安装目录/进程/exe）：`BookShelf`；窗口标题与界面：中文「书格」
- identifier：`studio.zhengquan.bookshelf`（改名没定，先不动）
- 版本：`0.1.0`（`tauri.conf.json` 里独立于 Python 的 1.1.7）
- 安装范围：per-user（默认装到 `%LOCALAPPDATA%`），无需管理员
- 目前不带 Python 老客户端、不带旧 `library.db`——纯新壳

## 5. 下一步

1. 桌面端接库：`scan_books` 从 `books` 表读，别再每次现扫（同时上 `async` + `spawn_blocking`，400 本 7–13 s 会卡窗）。
2. 位置从 `rust-positions.json` 迁到 `reading_state`。
3. 品牌定名后统一 `productName` / identifier / 安装包名，并打第一个带版本号的正式包。
