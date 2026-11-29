"""D06：空态矢量插画统一出口与渲染。"""

from __future__ import annotations

import os

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

from PySide6.QtWidgets import QApplication

from app.ui import icons
from app.ui.widgets.empty_state import EmptyState


def test_empty_state_icons_registered_and_rendered():
    app = QApplication.instance() or QApplication([])
    required = {
        "empty_library",
        "empty_favorite",
        "empty_shelf",
        "empty_stats",
        "empty_note",
    }
    assert required <= set(icons.ICON_NAMES)

    for icon_name in required:
        state = EmptyState("空态标题", "空态说明", "去书库", icon_name)
        assert state.title_label.text() == "空态标题"
        assert state.desc_label.text() == "空态说明"
        assert state.action_button.text() == "去书库"
        pixmap = state.icon_label.pixmap()
        assert pixmap is not None and not pixmap.isNull()
    app.processEvents()
