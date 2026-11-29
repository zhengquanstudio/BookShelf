"""S04：Stepper 边界、键盘越界钳制与 changed 信号时机。"""

from __future__ import annotations

import os

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

import pytest
from PySide6.QtCore import Qt, QEvent
from PySide6.QtGui import QKeyEvent
from PySide6.QtWidgets import QApplication

from app.ui.widgets.stepper import Stepper


@pytest.fixture(scope="module")
def qapp():
    return QApplication.instance() or QApplication([])


def _key(widget, key):
    event = QKeyEvent(QEvent.KeyPress, key, Qt.NoModifier)
    QApplication.sendEvent(widget, event)


def test_buttons_disabled_at_min_and_max(qapp):
    s = Stepper(0, 10, 1, 5)
    s.set_value(0)
    assert not s.minus_button.isEnabled()
    assert s.plus_button.isEnabled()
    s.set_value(10)
    assert s.plus_button.isEnabled() is False
    assert s.minus_button.isEnabled()


def test_keyboard_clamped_at_boundaries(qapp):
    s = Stepper(0, 10, 1, 10)
    _key(s, Qt.Key_Up)
    assert s.value() == 10  # 到上限不再增
    _key(s, Qt.Key_Plus)
    assert s.value() == 10
    s.set_value(0)
    _key(s, Qt.Key_Down)
    assert s.value() == 0  # 到下限不再减
    _key(s, Qt.Key_Minus)
    assert s.value() == 0


def test_keyboard_steps_between(qapp):
    s = Stepper(0, 10, 2, 4)
    _key(s, Qt.Key_Up)
    assert s.value() == 6
    _key(s, Qt.Key_Down)
    assert s.value() == 4


def test_changed_emits_only_on_real_change(qapp):
    s = Stepper(0, 10, 1, 5)
    received = []
    s.changed.connect(received.append)
    # 边界钳制：值未变，不应发信号
    s.set_value(100, emit=True)  # clamp 到 10，值确实变了
    assert received[-1] == 10
    s.set_value(10, emit=True)  # 已是 10，不发
    assert len(received) == 1
    # 直接写回原值不发
    s.set_value(10, emit=True)
    assert len(received) == 1


def test_long_press_no_overflow(qapp):
    s = Stepper(0, 10, 1, 9)
    for _ in range(20):
        s.step_by(1)
    assert s.value() == 10  # 连发也被 clamp，不越界
    for _ in range(20):
        s.step_by(-1)
    assert s.value() == 0
