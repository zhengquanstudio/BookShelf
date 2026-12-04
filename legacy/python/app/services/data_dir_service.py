"""数据目录迁移服务：SQLite 安全备份 + 目录复制 + 引导文件原子切换。"""

from __future__ import annotations

import shutil
import sqlite3
from dataclasses import dataclass
from pathlib import Path

from .. import config
from ..db.connection import get_database
from ..errors import ConfigError


@dataclass(frozen=True)
class MigrationResult:
    target: Path
    source: Path
    bootstrap: Path


class DataDirMigrator:
    """把当前数据目录迁移到新位置，旧目录保留给用户手动清理。"""

    SKIP_NAMES = {"bookshelf.lock", "library.db", "library.db-wal", "library.db-shm"}

    def __init__(self, source: Path | None = None, bootstrap_root: Path | None = None) -> None:
        self.source = Path(source or config.DATA_DIR).resolve()
        self.bootstrap_root = Path(bootstrap_root or config.default_appdata_dir())
        self._created: list[Path] = []
        self._target_created = False
        self.target: Path | None = None

    def migrate(self, target_raw: str | Path) -> MigrationResult:
        target = Path(target_raw).expanduser().resolve()
        self.target = target
        self._validate_target(target)
        self._prepare_target(target)
        try:
            # 先关闭当前线程连接，避免 WAL 正在写时复制出不一致快照。
            get_database().close()
            self._backup_database(target)
            self._copy_contents(target)
            bootstrap = config.write_data_dir_bootstrap(target, self.bootstrap_root)
        except Exception as exc:  # noqa: BLE001 - 统一回滚并转成用户可读错误
            self._rollback()
            raise ConfigError(f"数据目录迁移失败：{exc}") from exc
        return MigrationResult(target=target, source=self.source, bootstrap=bootstrap)

    def _validate_target(self, target: Path) -> None:
        if target == self.source:
            raise ConfigError("新数据目录与当前数据目录相同")
        if self._is_nested(target, self.source) or self._is_nested(self.source, target):
            raise ConfigError("新旧数据目录不能互相包含")

    @staticmethod
    def _is_nested(child: Path, parent: Path) -> bool:
        try:
            return child.is_relative_to(parent)
        except ValueError:
            return False

    def _prepare_target(self, target: Path) -> None:
        if target.exists():
            if any(target.iterdir()):
                raise ConfigError("目标目录必须为空，请先清空或选择其他目录")
        else:
            target.mkdir(parents=True, exist_ok=True)
            self._target_created = True
        if not config._writable_dir(target):  # noqa: SLF001 - 同包复用目录可写校验
            raise ConfigError(f"目标目录不可写：{target}")

    def _backup_database(self, target: Path) -> None:
        src = self.source / "library.db"
        if not src.exists():
            return
        dest = target / "library.db"
        src_conn: sqlite3.Connection | None = None
        dest_conn: sqlite3.Connection | None = None
        try:
            src_conn = sqlite3.connect(f"file:{src}?mode=ro", uri=True, timeout=10)
            dest_conn = sqlite3.connect(str(dest), timeout=10)
            src_conn.backup(dest_conn)
        except sqlite3.Error as exc:
            raise ConfigError(f"数据库备份失败：{exc}") from exc
        finally:
            if dest_conn is not None:
                dest_conn.close()
            if src_conn is not None:
                src_conn.close()
        self._created.append(dest)

    def _copy_contents(self, target: Path) -> None:
        for item in sorted(self.source.iterdir()):
            if item.name in self.SKIP_NAMES or item.name.endswith(".tmp"):
                continue
            dest = target / item.name
            if dest.exists():
                raise ConfigError(f"目标目录已存在同名文件：{dest.name}")
            if item.is_dir():
                shutil.copytree(item, dest)
            else:
                shutil.copy2(item, dest)
            self._created.append(dest)

    def _rollback(self) -> None:
        for item in reversed(self._created):
            try:
                if item.is_dir():
                    shutil.rmtree(item)
                elif item.exists():
                    item.unlink()
            except OSError:
                pass
        self._created.clear()
        if self._target_created and self.target is not None:
            try:
                shutil.rmtree(self.target)
            except OSError:
                pass
