"""1.1.7 / N02 + R02：统一图标出口与五图标工具条的离屏测试。"""

from __future__ import annotations

import os
from unittest.mock import patch

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

import pytest
from PySide6.QtWidgets import QApplication, QPushButton

from app.services.settings_service import SettingsService
from app.ui import icons
from app.ui.main_window import MainWindow
from app.ui.pages.reader_container import ReaderContainer
from app.ui.widgets.icon_button import IconButton


@pytest.fixture()
def qapp():
    app = QApplication.instance() or QApplication([])
    yield app
    app.processEvents()


@pytest.fixture()
def settings(tmp_path):
    return SettingsService(tmp_path / "config.json")


@pytest.fixture()
def window(db, tmp_path, qapp, qt_settings, settings):
    library_root = tmp_path / "library"
    library_root.mkdir()
    settings.set_library_root(str(library_root))
    win = MainWindow(db=db, settings=settings, qt_settings=qt_settings)
    win.show()
    qapp.processEvents()
    return win


@pytest.fixture()
def reader(qapp, db, settings):
    return ReaderContainer(db, settings, web_enabled=False)


def test_icon_registry_covers_required_icons(qapp):
    required = {
        "scan", "library", "meta", "organize", "settings",
        "bookmark", "search", "aa", "note", "detail", "toc", "more",
    }
    assert len(icons.ICON_NAMES) >= 17
    assert required <= set(icons.ICON_NAMES)
    for name in required:
        assert icons.colored_svg(name, "#123456").strip()
        assert not icons.icon(name, "#123456", 20).isNull()


def test_main_window_has_five_toolbar_icons(window, qapp):
    expected = {
        "ToolScan": "扫描新书",
        "ToolLibrary": "书库",
        "ToolMeta": "识别元数据",
        "ToolOrganize": "整理预览",
        "ToolSettings": "设置",
    }
    buttons = {}
    for name, prefix in expected.items():
        button = window.findChild(QPushButton, name)
        assert button is not None, name
        # 书库按钮 tooltip 为“选择书库根目录”，其余与期望一致且可能带快捷键
        assert prefix in button.toolTip()
        assert not button.icon().isNull()
        buttons[name] = button

    with (
        patch.object(window, "open_scan_dialog") as scan,
        patch.object(window, "_choose_library") as library,
        patch.object(window, "_open_editor") as meta,
        patch.object(window, "open_preview") as organize,
        patch.object(window, "_open_settings") as settings_,
    ):
        buttons["ToolScan"].click()
        buttons["ToolLibrary"].click()
        buttons["ToolMeta"].click()
        buttons["ToolOrganize"].click()
        buttons["ToolSettings"].click()
        qapp.processEvents()

    scan.assert_called_once()
    library.assert_called_once()
    meta.assert_called_once_with(auto_search=True)
    organize.assert_called_once()
    settings_.assert_called_once()


def test_reader_topbar_uses_detail_instead_of_more(reader, qapp):
    reader._book_id = 1
    reader._book = {}
    reader._sidebar_visible = False
    reader.resize(1200, 800)
    reader.show()
    qapp.processEvents()

    visible_names = {b.icon_name() for b in reader.topbar.findChildren(IconButton)}
    assert {"bookmark", "search", "aa", "note", "detail"} <= visible_names
    assert "more" not in visible_names
    assert reader.detail_button.icon_name() == "detail"

    with patch.object(reader, "_show_book_detail") as show:
        reader.detail_button.click()
        qapp.processEvents()
    show.assert_called_once()
