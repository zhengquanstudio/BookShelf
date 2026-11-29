"""D12：标签管理弹窗（左列表 + 右详情 + 底部三键）。"""

from __future__ import annotations

from PySide6.QtCore import Qt
from PySide6.QtWidgets import (
    QComboBox,
    QDialog,
    QFrame,
    QHBoxLayout,
    QInputDialog,
    QLabel,
    QLineEdit,
    QListWidget,
    QListWidgetItem,
    QMessageBox,
    QPushButton,
    QSplitter,
    QStackedWidget,
    QVBoxLayout,
)

from ...services.library_service import FAVORITE_TAG, LibraryService
from ..widgets.empty_state import EmptyState


class TagManagerDialog(QDialog):
    def __init__(self, library: LibraryService, parent=None) -> None:
        super().__init__(parent)
        self.library = library
        self.setWindowTitle("标签管理")
        self.resize(860, 560)
        self.selected_value: str = ""

        root = QVBoxLayout(self)
        root.setContentsMargins(16, 16, 16, 16)
        root.setSpacing(12)

        self.search_box = QLineEdit()
        self.search_box.setPlaceholderText("搜索标签…")
        self.search_box.setClearButtonEnabled(True)
        self.search_box.textChanged.connect(lambda _text: self._filter_items(self.search_box.text()))
        root.addWidget(self.search_box)

        splitter = QSplitter(Qt.Horizontal)
        root.addWidget(splitter, 1)

        left = QFrame()
        left_layout = QVBoxLayout(left)
        left_layout.setContentsMargins(0, 0, 0, 0)
        left_layout.setSpacing(8)
        self.tag_list = QListWidget()
        self.tag_list.itemDoubleClicked.connect(lambda _item: self.apply())
        self.tag_list.currentItemChanged.connect(self._on_current_changed)
        self.tag_stack = QStackedWidget()
        self.tag_stack.addWidget(self.tag_list)
        self.empty_state = EmptyState(
            "还没有标签",
            "给书打上标签后，可以在这里重命名、合并或删除标签。",
            "",
            "empty_note",
            parent=self,
            compact=True,
        )
        self.tag_stack.addWidget(self.empty_state)
        left_layout.addWidget(self.tag_stack)
        splitter.addWidget(left)

        right = QFrame()
        right.setObjectName("TagDetailPanel")
        right_layout = QVBoxLayout(right)
        right_layout.setContentsMargins(16, 16, 16, 16)
        right_layout.setSpacing(10)
        self.detail_title = QLabel("先选一个标签")
        self.detail_title.setObjectName("PageTitle")
        right_layout.addWidget(self.detail_title)
        self.detail_count = QLabel("书数：—")
        self.detail_count.setObjectName("DetailSub")
        right_layout.addWidget(self.detail_count)
        self.detail_last = QLabel("最近使用：—")
        self.detail_last.setObjectName("DetailSub")
        right_layout.addWidget(self.detail_last)
        right_layout.addSpacing(6)
        rename_label = QLabel("重命名")
        rename_label.setObjectName("DetailSub")
        right_layout.addWidget(rename_label)
        self.rename_input = QLineEdit()
        self.rename_input.setPlaceholderText("输入新标签名")
        right_layout.addWidget(self.rename_input)
        right_layout.addStretch(1)
        self.reason_label = QLabel("先选一个标签")
        self.reason_label.setObjectName("DetailSub")
        right_layout.addWidget(self.reason_label)
        splitter.addWidget(right)
        splitter.setStretchFactor(0, 3)
        splitter.setStretchFactor(1, 2)

        bottom = QHBoxLayout()
        bottom.setSpacing(8)
        self.rename_button = QPushButton("重命名")
        self.rename_button.setObjectName("PrimaryButton")
        self.rename_button.clicked.connect(self._rename)
        bottom.addWidget(self.rename_button)
        self.merge_combo = QComboBox()
        self.merge_combo.setEditable(True)
        self.merge_combo.setInsertPolicy(QComboBox.NoInsert)
        self.merge_combo.setPlaceholderText("合并到…")
        bottom.addWidget(self.merge_combo, 1)
        self.merge_button = QPushButton("合并到…")
        self.merge_button.clicked.connect(self._merge)
        bottom.addWidget(self.merge_button)
        bottom.addStretch(1)
        self.delete_button = QPushButton("删除")
        self.delete_button.setObjectName("DangerButton")
        self.delete_button.clicked.connect(self._delete)
        bottom.addWidget(self.delete_button)
        self.close_button = QPushButton("关闭")
        self.close_button.clicked.connect(self.reject)
        bottom.addWidget(self.close_button)
        root.addLayout(bottom)

        self._refresh()
        self._on_current_changed()

    def _entries(self) -> list[dict]:
        return [row for row in self.library.tag_counts() if str(row.get("name")) != FAVORITE_TAG]

    def _refresh(self) -> None:
        entries = self._entries()
        self.tag_list.blockSignals(True)
        self.tag_list.clear()
        target_row = 0
        for index, row in enumerate(entries):
            item = QListWidgetItem(f"{row.get('name')}  ·  {row.get('count', 0)} 本")
            item.setData(Qt.UserRole, str(row.get("name")))
            self.tag_list.addItem(item)
        self.tag_list.blockSignals(False)
        self._filter_items(self.search_box.text())
        self.tag_stack.setCurrentWidget(self.tag_list if entries else self.empty_state)
        self._refresh_merge_targets()
        if entries:
            self.tag_list.setCurrentRow(max(0, target_row))
        else:
            self._on_current_changed()

    def _refresh_merge_targets(self, exclude: str = "") -> None:
        current_text = self.merge_combo.currentText()
        self.merge_combo.blockSignals(True)
        self.merge_combo.clear()
        for row in self._entries():
            name = str(row.get("name"))
            if name != exclude:
                self.merge_combo.addItem(name)
        if current_text and current_text != exclude:
            index = self.merge_combo.findText(current_text)
            self.merge_combo.setCurrentIndex(index if index >= 0 else 0)
        self.merge_combo.blockSignals(False)

    def _current_name(self) -> str:
        item = self.tag_list.currentItem()
        return str(item.data(Qt.UserRole)) if item else ""

    def _filter_items(self, text: str) -> None:
        keyword = (text or "").strip().lower()
        for i in range(self.tag_list.count()):
            item = self.tag_list.item(i)
            item.setHidden(bool(keyword) and keyword not in item.text().lower())

    def _on_current_changed(self, *_args) -> None:
        name = self._current_name()
        has_selection = bool(name)
        if has_selection:
            summary = self.library.tag_summary(name)
            self.detail_title.setText(name)
            self.detail_count.setText(f"书数：{summary['book_count']}")
            last_used = summary.get("last_used")
            self.detail_last.setText(f"最近使用：{str(last_used)[:10] if last_used else '—'}")
            self.rename_input.setText(name)
            self.reason_label.setText("")
        else:
            self.detail_title.setText("先选一个标签")
            self.detail_count.setText("书数：—")
            self.detail_last.setText("最近使用：—")
            self.rename_input.clear()
            self.reason_label.setText("先选一个标签，才能重命名、合并或删除")
        self.rename_button.setEnabled(has_selection)
        self.merge_button.setEnabled(has_selection)
        self.delete_button.setEnabled(has_selection)
        self.merge_combo.setEnabled(has_selection)
        self._refresh_merge_targets(name)

    def _rename(self) -> None:
        name = self._current_name()
        if not name:
            return
        new_name = self.rename_input.text().strip()
        if not new_name or new_name == name:
            QMessageBox.information(self, "重命名", "请输入不同于当前标签的新名称。")
            return
        self.library.rename_tag(name, new_name)
        self._refresh()
        self._select_name(new_name)

    def _merge(self) -> None:
        name = self._current_name()
        target = self.merge_combo.currentText().strip()
        if not name or not target or target == name:
            QMessageBox.information(self, "合并", "请选择一个不同的目标标签。")
            return
        self.library.rename_tag(name, target)
        self._refresh()
        self._select_name(target)

    def _delete(self) -> None:
        name = self._current_name()
        if not name:
            return
        summary = self.library.tag_summary(name)
        text, ok = QInputDialog.getText(
            self,
            "删除标签",
            f"将从 {summary['book_count']} 本书移除该标签。\n输入“{name}”确认删除：",
        )
        if not ok or text.strip() != name:
            return
        self.library.delete_tag(name)
        self._refresh()

    def _select_name(self, name: str) -> None:
        for i in range(self.tag_list.count()):
            item = self.tag_list.item(i)
            if str(item.data(Qt.UserRole)) == name:
                self.tag_list.setCurrentRow(i)
                return

    def apply(self) -> None:
        self.selected_value = self._current_name()
        self.accept()
