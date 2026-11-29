"""D12：标签管理弹窗新结构与重命名/合并/删除流程。"""

from __future__ import annotations

import os
from unittest.mock import patch

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

from PySide6.QtWidgets import QApplication

from app.db.repositories.book_repo import BookRepository
from app.services.library_service import LibraryService
from app.ui.dialogs import tag_dialog as tag_dialog_module
from app.ui.dialogs.tag_dialog import TagManagerDialog


def _seed(db):
    service = LibraryService(db)
    repo = BookRepository(db)
    first = repo.create(file_path="a.epub", quick_hash="hash-a", format="epub", title="第一本", status="ok")
    second = repo.create(file_path="b.epub", quick_hash="hash-b", format="epub", title="第二本", status="ok")
    service.set_tags([first], ["科幻", "待读"])
    service.set_tags([second], ["科幻"])
    return service, first, second


def test_no_selection_disables_actions_and_shows_reason(db):
    app = QApplication.instance() or QApplication([])
    service, *_ = _seed(db)
    dialog = TagManagerDialog(service)
    dialog.tag_list.setCurrentRow(-1)
    dialog._on_current_changed()
    assert not dialog.rename_button.isEnabled()
    assert not dialog.merge_button.isEnabled()
    assert not dialog.delete_button.isEnabled()
    assert "先选一个标签" in dialog.reason_label.text()
    app.processEvents()


def test_rename_merge_delete_workflow(db):
    app = QApplication.instance() or QApplication([])
    service, first, second = _seed(db)
    dialog = TagManagerDialog(service)

    dialog._select_name("待读")
    dialog.rename_input.setText("想读")
    dialog._rename()
    assert "想读" in [str(r["name"]) for r in service.tag_counts()]
    assert set(service.tags_for(first)) == {"科幻", "想读"}

    dialog._select_name("想读")
    dialog.merge_combo.setCurrentText("科幻")
    dialog._merge()
    assert service.tags_for(first) == ["科幻"]
    assert "想读" not in [str(r["name"]) for r in service.tag_counts()]

    with patch.object(tag_dialog_module.QInputDialog, "getText", return_value=("科幻", True)):
        dialog._select_name("科幻")
        dialog._delete()
    assert service.tag_counts() == []
    assert dialog.tag_stack.currentWidget() is dialog.empty_state
    app.processEvents()


def test_favorite_tag_is_hidden_from_manager(db):
    app = QApplication.instance() or QApplication([])
    service, first, _ = _seed(db)
    service.set_tags([first], ["收藏"])
    dialog = TagManagerDialog(service)
    names = [str(dialog.tag_list.item(i).data(256)) for i in range(dialog.tag_list.count())]
    assert "收藏" not in names
    app.processEvents()
