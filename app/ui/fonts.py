"""字体目录：系统优先、缺则内嵌（1.1.7 / S03）。

唯一字体入口。阅读区用 WebEngine 的 @font-face 直接读 ``app/reader/assets/fonts``；
Qt 界面（设置窗下拉、预览）在这里做一次探测与注册：

1. 读 ``fonts.json`` 清单（label / group / family / file / default）；
2. 系统已装同 family → 用系统字体，不注册内置文件（source="system"）；
3. 系统未装 → ``QFontDatabase.addApplicationFont`` 注册内置文件，回验 family（source="embedded"）；
4. 文件缺失或注册失败 → available=False（下拉置灰，绝不静默换字体）；
5. 追加本机常见中文字体，归「系统」组。

注册只做一次；调用必须在 QApplication 创建之后。
"""

from __future__ import annotations

import json
from dataclasses import dataclass
from functools import lru_cache
from pathlib import Path

from PySide6.QtGui import QFontDatabase

FONTS_DIR = Path(__file__).resolve().parents[1] / "reader" / "assets" / "fonts"
MANIFEST = FONTS_DIR / "fonts.json"

# 常见系统中文字体/西文字体（按需扩展，不参与打包）
_SYSTEM_CJK = (
    "Microsoft YaHei UI",
    "Microsoft YaHei",
    "SimSun",
    "SimHei",
    "KaiTi",
    "FangSong",
    "DengXian",
    "Source Han Sans SC",
    "Noto Sans CJK SC",
)
_SYSTEM_LATIN = ("Georgia", "Consolas", "Cascadia Mono", "Segoe UI", "Courier New")


@dataclass(frozen=True)
class FontOption:
    key: str
    label: str
    family: str
    group: str
    source: str  # "system" | "embedded"
    available: bool
    path: Path | None = None
    is_default: bool = False
    kind: str = ""  # serif | sans | mono

    @property
    def display(self) -> str:
        if not self.available:
            return f"{self.label}（不可用）"
        return f"{self.label}（{'系统' if self.source == 'system' else '内置'}）"


def _read_manifest() -> list[dict]:
    try:
        data = json.loads(MANIFEST.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return []
    return list(data.get("fonts") or [])


def _norm(name: str) -> str:
    return str(name or "").strip().casefold()


def _system_families() -> set[str]:
    return {_norm(family) for family in QFontDatabase.families()}


@lru_cache(maxsize=1)
def list_font_options() -> tuple[FontOption, ...]:
    """返回可用字体选项（含来源标记）。首次调用会注册缺失的内置字体。"""
    system = _system_families()
    options: list[FontOption] = []
    for item in _read_manifest():
        family = str(item.get("family") or "").strip()
        if not family:
            continue
        file_name = str(item.get("file") or "").strip()
        path = FONTS_DIR / file_name if file_name else None
        source = "embedded"
        available = True
        if _norm(family) in system:
            source = "system"
        elif path is not None and path.is_file():
            font_id = QFontDatabase.addApplicationFont(str(path))
            registered = QFontDatabase.applicationFontFamilies(font_id) if font_id >= 0 else []
            if font_id < 0 or not any(_norm(name) == _norm(family) for name in registered):
                available = False
        else:
            available = False
        options.append(
            FontOption(
                key=str(item.get("key") or family),
                label=str(item.get("label") or family),
                family=family,
                group=str(item.get("group") or "中文"),
                source=source,
                available=available,
                path=path,
                is_default=bool(item.get("default")),
                kind=str(item.get("kind") or ""),
            )
        )

    known = {_norm(option.family) for option in options}
    system_pool = sorted(set(QFontDatabase.families()))
    extra = [name for name in _SYSTEM_CJK if _norm(name) in system]
    extra += [name for name in system_pool if _norm(name) not in known and name in _SYSTEM_LATIN]
    for name in extra:
        if _norm(name) in known:
            continue
        known.add(_norm(name))
        options.append(
            FontOption(
                key=name,
                label=name,
                family=name,
                group="系统",
                source="system",
                available=True,
            )
        )
    return tuple(options)


def resolve_family(value: str) -> FontOption | None:
    """按 key 或 family（含老配置里的英文 family）查选项。"""
    target = _norm(value)
    if not target:
        return None
    for option in list_font_options():
        if _norm(option.key) == target or _norm(option.family) == target:
            return option
    return None


def default_family(group: str = "中文") -> str:
    for option in list_font_options():
        if option.is_default and option.group == group and option.available:
            return option.family
    for option in list_font_options():
        if option.available and (group == "" or option.group == group):
            return option.family
    return ""


def ensure_registered() -> None:
    """启动早期调用一次，触发内置字体注册（幂等）。"""
    list_font_options()


__all__ = ["FontOption", "FONTS_DIR", "default_family", "ensure_registered", "list_font_options", "resolve_family"]
