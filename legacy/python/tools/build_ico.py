"""把一组 PNG 打成 Windows .ico（无第三方依赖，PNG 压缩条目，Vista+ 支持）。

用法::

    python tools/build_ico.py --out app/ui/resources/app.ico ^
        docs/icon-candidates/build/b-16.png docs/icon-candidates/build/b-24.png ...

尺寸从 PNG 的 IHDR 头里读，不需要文件名带尺寸；按宽升序写入。
"""
from __future__ import annotations

import argparse
import struct
from pathlib import Path


def _png_size(data: bytes) -> tuple[int, int]:
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        raise ValueError("不是 PNG")
    w, h = struct.unpack(">II", data[16:24])
    return w, h


def build_ico(pngs: list[Path], out: Path) -> Path:
    entries, blobs, offset = [], [], 6 + 16 * len(pngs)
    for p in sorted(pngs, key=lambda x: _png_size(x.read_bytes())[0]):
        data = p.read_bytes()
        w, h = _png_size(data)
        if w > 256 or h > 256:
            raise ValueError(f"{p.name} 超过 256px，ico 里 256 用 0 表示，不能再大")
        entries.append(
            struct.pack(
                "<BBBBHHII",
                0 if w >= 256 else w,
                0 if h >= 256 else h,
                0,  # 调色板数
                0,  # reserved
                1,  # planes
                32,  # bpp
                len(data),
                offset,
            )
        )
        blobs.append(data)
        offset += len(data)

    out.parent.mkdir(parents=True, exist_ok=True)
    with out.open("wb") as fh:
        fh.write(struct.pack("<HHH", 0, 1, len(entries)))
        for e in entries:
            fh.write(e)
        for b in blobs:
            fh.write(b)
    return out


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("png", nargs="+", type=Path)
    ap.add_argument("--out", type=Path, default=Path("app/ui/resources/app.ico"))
    args = ap.parse_args()
    ico = build_ico(args.png, args.out)
    print(f"{ico}  {ico.stat().st_size} bytes  {len(args.png)} sizes")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
