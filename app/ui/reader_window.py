"""独立阅读窗口：双击书籍时以单独窗口打开阅读器，类似 Calibre 的阅读窗口。"""

from __future__ import annotations

from PySide6.QtCore import QEvent, QPoint, Qt, Signal
from PySide6.QtGui import QCloseEvent
from PySide6.QtWidgets import QMainWindow, QSizeGrip

from ..db.connection import Database
from ..services.settings_service import SettingsService
from .app_icon import app_icon
from .pages.reader_container import ReaderContainer


class ReaderWindow(QMainWindow):
    """承载 ReaderContainer 的独立顶层窗口，关闭时保存阅读进度。"""

    book_changed = Signal(int)

    def __init__(
        self,
        db: Database,
        settings: SettingsService,
        book_id: int,
        title: str,
        *,
        stylesheet: str = "",
    ) -> None:
        super().__init__(None, Qt.FramelessWindowHint | Qt.Window)
        self.setObjectName("ReaderWindow")
        self.book_id = int(book_id)
        self.setWindowTitle(f"{title} · 阅读")
        self.setWindowIcon(app_icon())
        self.setAttribute(Qt.WA_DeleteOnClose, True)
        if stylesheet:
            self.setStyleSheet(stylesheet)
        self.reader = ReaderContainer(db, settings, parent=self)
        self.reader.back_requested.connect(self.close)
        self.reader.book_changed.connect(self.book_changed)
        self.setCentralWidget(self.reader)
        self.setMinimumSize(1000, 700)
        self.resize(1360, 920)
        # 无系统标题栏：顶栏空白处拖动窗口，右下角保留缩放手柄。
        self._drag_offset: QPoint | None = None
        self.reader.topbar.installEventFilter(self)
        self._size_grip = QSizeGrip(self)
        self._size_grip.setFixedSize(16, 16)
        self._size_grip.raise_()
        self.reader.open_book(self.book_id)
        self.reader.hide_chrome_initial()

    def resizeEvent(self, event) -> None:  # noqa: N802
        super().resizeEvent(event)
        grip = getattr(self, "_size_grip", None)
        if grip is not None:
            grip.move(self.width() - grip.width(), self.height() - grip.height())
            grip.raise_()

    def eventFilter(self, obj, event):  # noqa: N802
        if obj is self.reader.topbar:
            if event.type() == QEvent.MouseButtonPress and event.button() == Qt.LeftButton:
                self._drag_offset = (
                    event.globalPosition().toPoint() - self.frameGeometry().topLeft()
                )
                return True
            if event.type() == QEvent.MouseMove and self._drag_offset is not None:
                self.move(event.globalPosition().toPoint() - self._drag_offset)
                return True
            if event.type() == QEvent.MouseButtonRelease:
                self._drag_offset = None
        return super().eventFilter(obj, event)

    def closeEvent(self, event: QCloseEvent) -> None:  # noqa: N802
        self.reader.close_book()
        super().closeEvent(event)
