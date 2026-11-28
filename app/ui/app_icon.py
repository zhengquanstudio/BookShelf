"""应用图标的唯一入口：标题栏、关于框、阅读窗口、任务栏统一取这里。

图标源为 ``assets/app-icon.svg``，由 ``tools/build_ico.py`` 打包成
``app/ui/resources/app.ico``（16/24/32/48/64/128/256 七档）。
改图标只需重画 SVG，再跑一次打包脚本，不要手工改 ico。
"""

from __future__ import annotations

from pathlib import Path

from PySide6.QtGui import QIcon

APP_ICON_PATH = Path(__file__).with_name("resources") / "app.ico"


def app_icon() -> QIcon:
    """返回应用图标；文件缺失时返回空 QIcon，由调用方退回文字标。"""
    return QIcon(str(APP_ICON_PATH)) if APP_ICON_PATH.is_file() else QIcon()


__all__ = ["APP_ICON_PATH", "app_icon"]
