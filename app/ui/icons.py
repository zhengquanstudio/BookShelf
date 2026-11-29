"""统一的线性图标出口（1.1.7 / N02 + R02）。

所有图标均来自 ``app/ui/resources/icons/*.svg``，使用 ``currentColor`` 占位，
运行期按主题色替换后渲染为 ``QIcon``。新增图标只需往该目录放入 SVG，无需改动调用方。
"""

from __future__ import annotations

from pathlib import Path

from PySide6.QtCore import QByteArray, Qt
from PySide6.QtGui import QIcon, QPainter, QPixmap
from PySide6.QtSvg import QSvgRenderer

ICONS_DIR = Path(__file__).resolve().parent / "resources" / "icons"
ICON_NAMES = sorted(path.stem for path in ICONS_DIR.glob("*.svg"))


def icon_path(name: str) -> Path:
    return ICONS_DIR / f"{name}.svg"


def svg_source(name: str) -> str:
    return icon_path(name).read_text(encoding="utf-8")


def colored_svg(name: str, color: str = "#7c848e") -> str:
    return svg_source(name).replace("currentColor", str(color))


def icon(name: str, color: str = "#7c848e", size: int = 20) -> QIcon:
    """把线性 SVG 渲染成 DPR 友好的 QIcon。"""
    renderer = QSvgRenderer(QByteArray(colored_svg(name, color).encode("utf-8")))
    ratio = 2
    pixmap = QPixmap(size * ratio, size * ratio)
    pixmap.fill(Qt.transparent)
    painter = QPainter(pixmap)
    try:
        renderer.render(painter)
    finally:
        painter.end()
    pixmap.setDevicePixelRatio(ratio)
    return QIcon(pixmap)
