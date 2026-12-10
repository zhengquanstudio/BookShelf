# 书格 Rust 迁移 R6-04：备份与恢复

版本：v0.1.30　日期：2026-12-02　分支：feat/rust-core-r0

## 目标

书库的元数据、阅读进度、书签、笔记都集中在 `library.db`，界面偏好又散在 localStorage。这一版把两者打成一个备份包：平时按计划自动留底，需要时一键把书库恢复到某一份备份。

## 备份包长什么样

`%APPDATA%\BookShelf\backups\bookshelf-backup-YYYYmmdd-HHMMSS.zip`：

- `manifest.json`：创建时间、备份备注、书籍数量、库结构版本、是否含界面设置。
- `library.db`：用 SQLite `VACUUM INTO` 生成的一致快照，不是直接复制正在写的文件。
- `config.json`：前端 `bookshelf.*` 开头的 localStorage 设置（主题、字号、阅读模式、命名模板、书库根等）。

数据库快照先去 WAL 做 checkpoint，再 `VACUUM INTO`；老版本 SQLite 不支持时退回文件复制。

## 能做什么

| 操作 | 行为 |
| --- | --- |
| 立即备份 | 生成一份 zip，备注可空；文件名同名自动加 `-2` |
| 自动备份 | 按「每天 / 每 3 天 / 每周 / 每 30 天」检查上次备份时间，到期自动创建 |
| 保留份数 | 创建后只保留最近 N 份（1–100，默认 10），超出从最旧删 |
| 恢复 | 校验 zip 与数据库完整性，先把当前库自动备份为「恢复前自动备份」，再覆盖 |
| 恢复界面设置 | 备份里有 `config.json` 时写回 localStorage，书库根、主题、字号、命名模板一起还原 |
| 删除备份 | 单份删除，不影响当前书库 |

自动备份默认开启、每周一次、保留 10 份。书库为空或还没建库时不会创建无意义备份。

## 实现

### 核心（`crates/bookshelf-core/src/backup.rs`）

- `create(db_path, backup_dir, note, settings_json)`：
  - `VACUUM INTO` 临时快照 → 读 books 数量与 `schema_version` → 写 `manifest.json`、`library.db`、可选 `config.json`。
  - 失败时删掉半截 zip 与临时库。
- `list`：扫描备份目录，读每份 zip 的 manifest；按创建时间倒序。
- `read_meta` / `delete`：列表展示与单份删除；文件名只取 `file_name()`，防路径穿越。
- `restore`：
  - 解压 `library.db` 到临时目录，先跑 `PRAGMA integrity_check`，并确认能读到 `books` 表。
  - 当前库存在时先调用 `create` 生成「恢复前自动备份」。
  - 对当前库 `wal_checkpoint(TRUNCATE)`，删 `-wal/-shm`，再复制覆盖。
  - 解压 `config.json` 原样返回给前端，由前端写回 localStorage。
- 单测：建库 → 备份 1 本 → 再插 1 本 → 恢复 → 回到 1 本，且返回设置 JSON、自动留底存在。核心全量 **112 passed**。

### 桌面端（`apps/desktop/src/main.rs`）

- 设置文件 `%APPDATA%\BookShelf\backup-config.json`：`enabled / interval_days / keep_last / last_backup_at`。
- 命令：
  - `backup_config_get` / `backup_config_set`：读取、保存备份计划，参数夹取 1–365 天、1–100 份。
  - `backup_create(note, settings_json)`：创建后更新 `last_backup_at`，按 `keep_last` 清理旧包。
  - `backup_list` / `backup_delete`。
  - `backup_auto_check(settings_json)`：关闭、未到期、库为空都直接返回原因；到期才创建并返回新备份。
  - `backup_restore(file)`：恢复成功后清空内存书籍表、封面缓存，并按新库重新载入阅读位置。
- 恢复过程的自动留底走核心 `create`，不经过清理策略，避免把刚留的底又删掉。

### 前端（`ui/index.html`）

- 顶栏新增「备份」按钮。
- 弹窗顶部：自动备份开关、间隔、保留份数、保存设置；显示上次备份时间与备份目录。
- 中部：备注输入 +「立即备份」，备份中按钮禁用防重复点击。
- 列表：备注/文件名、时间、书籍数/大小、「含界面设置」标记，逐份「恢复 / 删除」。
- 恢复二次确认写明会替换当前书库；恢复完成后把 `config.json` 写回 localStorage，再刷新书库与列表。
- 书库首次加载后延迟触发一次 `backup_auto_check`，同一进程只检查一次。

## 实测（隔离库 `r6-03-test`，3 本真实 EPUB）

- 手动备份：生成 zip，manifest 记录 3 本 / schema v5 / 含设置；列表时间、大小正确。
- 增加第 4 本后恢复 3 本备份：恢复后书库回到 3 本；自动生成「恢复前自动备份」（4 本）。
- 恢复界面设置：备份前把 `bookshelf.naming.action` 改成 `copy`，恢复后回到备份里的 `move`。
- 重启应用：恢复后的 3 本仍在，说明覆盖后的库可直接使用。
- 定时备份：把 `last_backup_at` 归零后自动检查，返回「已创建定时备份」，manifest 记录 3 本。
- 保留份数：设成 2 后再备份，目录只剩最新 2 份。
- 未到期检查：返回「还没到备份时间」，不重复生成。
- 核心单测 112 passed。

## 已知边界

- 备份只含数据库与界面设置，不含书籍文件、封面缓存原图、导出目录；换机后书库根需要重新指向已有书目录。
- 恢复会覆盖 `library.db`，不做逐表合并；恢复前的自动备份可用于反悔。
- 自动备份在应用内检查，应用长期不打开就不会触发；没有常驻后台服务。
- 备份包未加密、未做异地同步；用户可自行复制 `backups` 目录到网盘。
- 恢复完成后阅读器若正开着，需要退回书库重新进书，内存里的旧路径已清空。
