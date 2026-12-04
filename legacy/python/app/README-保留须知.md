# 这批 Python 为什么只剩这些

> 2026-12-05 清理：Rust 主线（`_publish/BookShelf`）已经把一批功能接管，对应的 Python 实现删掉了；
> 剩下的这些是**还没移植完的规则资产**，删了就没依据了。

## 已经删掉（Rust 有等价实现）

| 删掉的 | 现在的实现 | 完整快照 |
| --- | --- | --- |
| `app/ui/**`（38 个文件，13,342 行） | `apps/desktop/ui/index.html` 单文件前端 | `_archive/python-1.1.7-full/app/ui` |
| `app/reader/**`（重排阅读器 / bridge / converter / mobi） | 前端 flex 重排阅读器 + `crates/bookshelf-core/src/mobi.rs` | `…/app/reader` |
| `app/services/scan_service.py` | `scan.rs` + `rescan_library` / `open_library` 命令 | `…/app/services` |
| `app/ipc.py`、`main.py` | Tauri 单实例 + 文件关联（`tauri.conf.json`） | `…/main.py` |
| `BookShelf.spec`、`installer/`、`requirements.txt` 之外的打包脚本 | Tauri NSIS 打包 | `…/BookShelf.spec` |
| `.github/workflows/{ci,release}.yml`（Python 版） | Rust 版工作流待补（B8-09） | `…/workflows` |
| 39 个 PySide6 / GUI 测试 | 桌面端改用人工验收 + 前端自检 | `_archive/legacy-spec/tests-gui`、`tests-unmigrated` |

## 必须留着（等 Rust 对齐后再删）

| 留着的东西 | 为什么 | 什么时候能删 |
| --- | --- | --- |
| `app/core/metadata/opf_write.py` | OPF 写回的正确规则（按属性定位 identifier、自闭合元素），正好对应 B8-02 | Rust 写回测试全绿 |
| `app/net/kongfz.py` + `app/net/scoring.py` | 孔夫子源 + 来源评分/否决规则，Rust 目前只有 4 个源、评分未对齐 | 补完 Kongfz 后 |
| `app/services/settings_service.py` + `app/config.py` | 全局设置项清单（Rust 现在主要落 localStorage） | R7-03 全局设置 |
| `app/services/data_dir_service.py` | 数据目录迁移 + 回滚 + 拒绝嵌套 | R7-03 数据迁移 |
| `app/core/{naming,scanner,isbn,filename_meta,series,pinyin,trash,authors,countries}.py` | 命名 / 扫描 / ISBN / 文件名推断 / 系列合并规则 | 各自 Rust 测试覆盖后 |
| `app/db/{schema.sql,migrate.py}` | 旧库结构演进史，做老库兼容要查 | R7-03 兼容层落地 |
| `app/db/repositories/**`、`app/services/{library,metadata,organize,maintenance,author,series}_service.py` | 保留下来的规则模块依赖这层 SQL 与编排，留着才能让 `tests/` 继续跑 | 对应 Rust 实现 + 测试对齐后 |
| `tests/`（20 个文件 + `fixtures/`） | 迁移验收基线，现在全绿 | 逐条移植成 Rust 测试后 |

## 怎么跑

```powershell
cd E:\BookShelf
$env:PYTHONPATH='E:\BookShelf'
.\.venv\Scripts\python.exe -m pytest tests -q
```

## 怎么找回删掉的东西

```powershell
# 完整快照（含 UI、阅读器、旧 CI、打包脚本）
E:\BookShelf\_archive\python-1.1.7-full
# git 里也有一份（本地 tag，未推远端）
git checkout python-legacy-1.1.7 -- app/ui
```
