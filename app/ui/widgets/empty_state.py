"""D06：统一的空态矢量插画组件。"""

from __future__ import annotations

from PySide6.QtCore import Qt, Signal
from PySide6.QtWidgets import QLabel, QPushButton, QVBoxLayout, QWidget

from .. import icons


class EmptyState(QWidget):
    action_requested = Signal()

    def __init__(
        self,
        title: str = "",
        desc: str = "",
        action_text: str = "",
        icon_name: str = "empty_note",
        *,
        parent: QWidget | None = None,
        color: str = "#8b9099",
        compact: bool = False,
    ) -> None:
        super().__init__(parent)
        self.setObjectName("EmptyState")
        self._icon_name = icon_name
        self._color = color
        self._icon_size = 64 if compact else 96

        layout = QVBoxLayout(self)
        layout.setContentsMargins(24, 36, 24, 36)
        layout.setSpacing(10)
        layout.addStretch(1)

        self.icon_label = QLabel()
        self.icon_label.setObjectName("EmptyStateIcon")
        self.icon_label.setAlignment(Qt.AlignCenter)
        layout.addWidget(self.icon_label)

        self.title_label = QLabel(title)
        self.title_label.setObjectName("PageTitle")
        self.title_label.setAlignment(Qt.AlignCenter)
        self.title_label.setWordWrap(True)
        layout.addWidget(self.title_label)

        self.desc_label = QLabel(desc)
        self.desc_label.setObjectName("DetailSub")
        self.desc_label.setAlignment(Qt.AlignCenter)
        self.desc_label.setWordWrap(True)
        layout.addWidget(self.desc_label)

        self.action_button = QPushButton(action_text)
        self.action_button.setObjectName("PrimaryButton")
        self.action_button.setMinimumWidth(160)
        self.action_button.setVisible(bool(action_text))
        self.action_button.clicked.connect(self.action_requested.emit)
        layout.addWidget(self.action_button, 0, Qt.AlignCenter)

        layout.addStretch(1)
        self.refresh_icon()

    def set_icon(self, icon_name: str) -> None:
        self._icon_name = icon_name
        self.refresh_icon()

    def set_icon_color(self, color: str) -> None:
        self._color = color
        self.refresh_icon()

    def refresh_icon(self) -> None:
        try:
            pixmap = icons.icon(self._icon_name, color=self._color, size=self._icon_size).pixmap(
                self._icon_size, self._icon_size
            )
        except Exception:
            pixmap = None
        self.icon_label.setPixmap(pixmap)
        self.icon_label.setVisible(pixmap is not None and not pixmap.isNull())

    def set_text(self, title: str | None = None, desc: str | None = None) -> None:
        if title is not None:
            self.title_label.setText(title)
        if desc is not None:
            self.desc_label.setText(desc)

    def set_action(self, text: str | None = None, enabled: bool | None = None) -> None:
        if text is not None:
            self.action_button.setText(text)
            self.action_button.setVisible(bool(text))
        if enabled is not None:
            self.action_button.setEnabled(enabled)


__all__ = ["EmptyState"]
