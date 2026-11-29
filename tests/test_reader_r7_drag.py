"""R07：阅读详情浮层拖动、越界钳制、位置持久化与双击归位。"""

from __future__ import annotations

import os

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

from PySide6.QtCore import QPoint, QSettings, Qt
from PySide6.QtTest import QTest
from PySide6.QtWidgets import QApplication, QWidget

from app.ui.widgets.book_detail_overlay import BookDetailOverlay


def _make_overlay(tmp_path):
    app = QApplication.instance() or QApplication([])
    parent = QWidget()
    parent.resize(1200, 800)
    store = QSettings(str(tmp_path / "reader.ini"), QSettings.IniFormat)
    overlay = BookDetailOverlay(
        parent,
        on_close=lambda: None,
        on_reveal=lambda: None,
        on_rename=lambda: None,
        position_store=store,
    )
    overlay.set_book_id(42)
    overlay.move(700, 60)
    overlay.resize(overlay.WIDTH, 520)
    overlay.show()
    app.processEvents()
    return parent, overlay, store, app


def test_drag_header_moves_overlay_and_persists_position(tmp_path):
    parent, overlay, store, app = _make_overlay(tmp_path)
    start = overlay.pos()

    QTest.mousePress(overlay, Qt.LeftButton, Qt.NoModifier, QPoint(20, 20))
    QTest.mouseMove(overlay, QPoint(120, 120))
    QTest.mouseRelease(overlay, Qt.LeftButton, Qt.NoModifier, QPoint(120, 120))
    app.processEvents()

    moved = overlay.pos()
    assert moved != start
    assert moved.x() > start.x()
    assert moved.y() > start.y()
    assert 8 <= moved.x() <= parent.width() - overlay.width() - 8
    assert 8 <= moved.y() <= parent.height() - overlay.height() - 8
    assert store.value("reader/detail_overlay_pos/42") == f"{moved.x()},{moved.y()}"


def test_drag_position_is_restored_for_same_book(tmp_path):
    parent, overlay, store, app = _make_overlay(tmp_path)
    store.setValue("reader/detail_overlay_pos/42", "300,210")
    store.sync()

    restored = overlay.restore_saved_position(42)
    assert restored is True
    assert overlay.pos() == QPoint(300, 210)


def test_drag_is_clamped_inside_parent(tmp_path):
    parent, overlay, store, app = _make_overlay(tmp_path)
    overlay._dragging = True
    overlay._drag_offset = QPoint(20, 20)
    # 父容器 1200×800，浮层 404×520：右下越界会被钳制到 8/272。
    overlay.move(overlay._constrained_position(QPoint(5000, 5000)))
    assert overlay.x() == parent.width() - overlay.width() - 8
    assert overlay.y() == parent.height() - overlay.height() - 8


def test_double_click_header_clears_saved_position_and_requests_reset(tmp_path):
    parent, overlay, store, app = _make_overlay(tmp_path)
    store.setValue("reader/detail_overlay_pos/42", "300,210")
    store.sync()
    reset = []
    overlay.reset_requested.connect(lambda book_id: reset.append(book_id))

    QTest.mouseDClick(overlay, Qt.LeftButton, Qt.NoModifier, QPoint(20, 20))
    app.processEvents()

    assert store.value("reader/detail_overlay_pos/42") in (None, "")
    assert reset == [42]
