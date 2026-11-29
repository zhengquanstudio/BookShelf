"""汉字拼音首字母（无第三方依赖）。

采用 GB2312 区位码分段边界表：一级汉字（0xB0A1–0xD7FA）按拼音排序，
每个声母段起点即边界值。仅用于目录排序与 A–Z 索引，不承诺多音字精确性
（取常见读音；生僻/多音字按 GB2312 顺序，可接受）。
"""

from __future__ import annotations

import re

# (声母, 该段起始 GB2312 编码)。区间 [下界, 下一段下界) 内所有字归该声母。
_BOUNDARIES: tuple[tuple[str, int], ...] = (
    ("A", 0xB0A1), ("B", 0xB0C5), ("C", 0xB2C1), ("D", 0xB4EE),
    ("E", 0xB6EA), ("F", 0xB7A2), ("G", 0xB8C1), ("H", 0xB9FE),
    ("J", 0xBBF7), ("K", 0xBFA6), ("L", 0xC0AC), ("M", 0xC2E8),
    ("N", 0xC4C2), ("O", 0xC5B6), ("P", 0xC5BE), ("Q", 0xC6DA),
    ("R", 0xC8BB), ("S", 0xC8F6), ("T", 0xCBFA), ("W", 0xCDDA),
    ("X", 0xCEF4), ("Y", 0xD1B9), ("Z", 0xD4D9),
)
_HAN = re.compile(r"[\u3400-\u9fff]")
# 姓名前的朝代/国别括注不参与排序键，如「（清）曾国藩」按「曾国藩」排。
_LEAD_BRACKET = re.compile(r"^[（(\[【][^）)\]】]{1,8}[）)\]】]\s*")
_LATIN = re.compile(r"[A-Za-z]")


def initial(char: str) -> str | None:
    """单个汉字的拼音首字母；非汉字/超出 GB2312 一级表返回 None。"""
    if not char or not _HAN.match(char):
        return None
    try:
        raw = char.encode("gb2312")
    except (UnicodeEncodeError, LookupError):
        return None
    if len(raw) != 2:
        return None
    code = raw[0] << 8 | raw[1]
    letter = None
    for name, low in _BOUNDARIES:
        if code >= low:
            letter = name
        else:
            break
    return letter


def _bare_name(name: str) -> str:
    return _LEAD_BRACKET.sub("", str(name or "").strip())


def sort_key(name: str) -> tuple[str, str]:
    """目录排序键：(首字母, 原名)。无法判定的归入 '#'。"""
    bare = _bare_name(name)
    if not bare:
        return ("#", "")
    first = bare[0]
    letter = initial(first)
    if letter is None and _LATIN.match(first):
        letter = first.upper()
    if letter is None:
        letter = "#"
    return (letter, bare)


def initial_of(name: str) -> str:
    """名称的拼音首字母（A–Z 或 '#'），用于索引列。"""
    return sort_key(name)[0]
