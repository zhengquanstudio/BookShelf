# R2-05 仓库重建与 v0.1.0 发布

- 日期：2026-11-30
- 结论：GitHub 仓库 `zhengquanstudio/BookShelf` 的 `main` 已被**重写为全新 Rust 技术栈基线**（35 个文件、0 个 `.py`），并发布 `v0.1.0`（含安装包 `BookShelf-Setup-Windows-0.1.0.exe`）。旧提交仍可通过 tag `v1.1.7` 取回，历史 Release（v1.1.4–v1.1.7）保留未删。

## 1. 做了什么

| 动作 | 说明 |
| --- | --- |
| 清空代码 | `git push --force origin main`，`main` 指向全新孤立提交 `7b9e1a8` |
| 新仓库结构 | Rust workspace 提到仓库根（`Cargo.toml` / `crates/` / `apps/desktop`），不再有 `rust/` 前缀 |
| 文档重写 | 新 `README.md`（无历史实现痕迹）、`docs/路线图.md`、`docs/打包与发版.md`、`docs/screenshots/library.png` |
| 源码注释清洗 | 去掉所有指向历史实现的注释（`python_reference` → `reference_hash`、`PYTHON_SCHEMA_VERSION` → `LEGACY_SCHEMA_VERSION` 等），`cargo test` 51 passed |
| 发版 | tag `v0.1.0` + Release「书格 v0.1.0」，资产 `BookShelf-Setup-Windows-0.1.0.exe`（2,654,091 B） |

## 2. 命名规范（以后固定）

```
BookShelf-Setup-Windows-<版本号>.exe
```

Tauri 原名 `BookShelf_0.1.0_x64-setup.exe` 只是中间产物，上传前必须改名；本地 `target/release/bundle/nsis/` 里的原文件**保留不删**，另存一份到 `_audit\BookShelf-Setup-Windows-<版本>.exe` 再上传。

## 3. 保留的东西

- 历史 tag `v1.1.4 / v1.1.5 / v1.1.6 / v1.1.7` 与对应 Release 资产（4 个 Release 各 2 个资产）**未动**，可随时回退下载旧安装包。
- 本地 `E:\BookShelf` 完整历史与旧代码**未动**（分支 `feat/rust-core-r0` 仍是开发主线）。远端 `main` 被重写后，本地 `main` 已过期，**不要在本地 main 上再推**。
- `E:\BookShelf\rust` 仍是唯一开发源码；`E:\BookShelf\_publish\BookShelf` 是发布仓库克隆。

## 4. 以后怎么上传

```powershell
# 改完 rust/ 下的代码后
powershell -File E:\BookShelf\_publish\sync.ps1 -Message "R3-01 从库读书架" -Push
```

脚本只同步 `crates/ apps/desktop/{src,ui,icons,Cargo.toml,build.rs,tauri.conf.json} Cargo.toml Cargo.lock`；
`README.md` 与 `docs/` 由发布仓库自己维护，不会被覆盖（避免把内部迁移文档带上公开仓库）。

## 5. 遗留

- 品牌名仍未定，`tauri.conf.json` 里 `productName=BookShelf`、identifier `studio.zhengquan.bookshelf`，定名后统一改。
- 版本号两处要手动同步：`apps/desktop/tauri.conf.json` 的 `version` 与发版 tag。
- 首次打开窗口会"假死"数秒：`scan_books` 是同步命令，扫描期间阻塞 WebView。R3-02 异步化修掉。
