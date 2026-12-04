"""S01 数据目录迁移：引导解析、SQLite 安全复制与失败回滚。"""

from __future__ import annotations

import shutil
import sqlite3

import pytest

from app import config
from app.errors import ConfigError
from app.services.data_dir_service import DataDirMigrator


def _make_source(path) -> None:
    path.mkdir(parents=True)
    db = sqlite3.connect(path / "library.db")
    db.execute("CREATE TABLE books (id INTEGER PRIMARY KEY, title TEXT)")
    db.execute("INSERT INTO books (title) VALUES (?)", ("人类简史",))
    db.commit()
    db.close()
    (path / "config.json").write_text('{"library_root": "D:/books"}', encoding="utf-8")
    (path / "cache").mkdir()
    (path / "cache" / "a.txt").write_text("cache", encoding="utf-8")
    (path / "covers").mkdir()
    (path / "covers" / "1.jpg").write_bytes(b"cover")


def test_bootstrap_fallback_and_resolve(tmp_path, monkeypatch):
    monkeypatch.setenv("APPDATA", str(tmp_path / "appdata"))
    assert config.resolve_data_dir() == tmp_path / "appdata" / "BookShelf"

    target = tmp_path / "new-data"
    target.mkdir()
    config.write_data_dir_bootstrap(target)
    assert config.resolve_data_dir() == target.resolve()


def test_migrate_copies_database_and_files(tmp_path):
    source = tmp_path / "source"
    _make_source(source)
    bootstrap_root = tmp_path / "appdata"
    migrator = DataDirMigrator(source=source, bootstrap_root=bootstrap_root)

    result = migrator.migrate(tmp_path / "target")

    assert result.target.exists()
    assert result.bootstrap.exists()
    assert result.bootstrap.read_text(encoding="utf-8") == str(result.target)
    db = sqlite3.connect(result.target / "library.db")
    assert db.execute("SELECT title FROM books WHERE id=1").fetchone() == ("人类简史",)
    db.close()
    assert (result.target / "config.json").read_text(encoding="utf-8") == '{"library_root": "D:/books"}'
    assert (result.target / "cache" / "a.txt").read_text(encoding="utf-8") == "cache"
    assert (result.target / "covers" / "1.jpg").read_bytes() == b"cover"
    # 旧目录保留，不删除。
    assert (source / "library.db").exists()


def test_migrate_rejects_same_or_nested(tmp_path):
    source = tmp_path / "source"
    _make_source(source)
    migrator = DataDirMigrator(source=source, bootstrap_root=tmp_path / "appdata")

    with pytest.raises(ConfigError):
        migrator.migrate(source)
    with pytest.raises(ConfigError):
        migrator.migrate(source / "child")


def test_failed_migration_rolls_back_target(tmp_path, monkeypatch):
    source = tmp_path / "source"
    _make_source(source)
    target = tmp_path / "target"
    target.mkdir()
    bootstrap_root = tmp_path / "appdata"
    migrator = DataDirMigrator(source=source, bootstrap_root=bootstrap_root)

    def boom(*_args, **_kwargs):
        raise RuntimeError("disk full")

    monkeypatch.setattr(shutil, "copy2", boom)
    with pytest.raises(ConfigError):
        migrator.migrate(target)

    assert not (target / "library.db").exists()
    assert not (target / "config.json").exists()
    assert list(target.iterdir()) == []
    assert not (bootstrap_root / "data_dir.txt").exists()
