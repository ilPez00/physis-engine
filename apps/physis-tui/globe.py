"""Braille globe: pure projection and raster, no terminal dependency.

The globe is a *navigator*, not a map claim: features come from
`physis.globe.project` and a subject without a coordinate is reported as
unmapped, never placed at (0, 0). Below the size where a globe is readable the
same features render as a table, keeping the selection.
"""

from __future__ import annotations

import math
from dataclasses import dataclass

BRAILLE_BASE = 0x2800
# (dot column, dot row) -> braille bit, in the Unicode dot order.
DOTS = {
    (0, 0): 0x01, (0, 1): 0x02, (0, 2): 0x04, (1, 0): 0x08,
    (1, 1): 0x10, (1, 2): 0x20, (0, 3): 0x40, (1, 3): 0x80,
}


def orthographic(lat: float, lon: float, yaw_deg: float = 0.0,
                 pitch_deg: float = 0.0) -> tuple[float, float, float]:
    """Project one point onto the visible hemisphere.

    Returns unit-sphere `(x, y, z)` after yaw/pitch; `z >= 0` is visible.
    `x` grows right, `y` grows up.
    """
    lat_r = math.radians(lat)
    lon_r = math.radians(lon)
    yaw_r = math.radians(yaw_deg)
    pitch_r = math.radians(pitch_deg)
    delta = lon_r - yaw_r
    cos_lat = math.cos(lat_r)
    x = cos_lat * math.sin(delta)
    y = math.cos(pitch_r) * math.sin(lat_r) - math.sin(pitch_r) * cos_lat * math.cos(delta)
    z = math.sin(pitch_r) * math.sin(lat_r) + math.cos(pitch_r) * cos_lat * math.cos(delta)
    return x, y, z


@dataclass(frozen=True)
class Feature:
    subject: str
    kind: str
    lat: float | None
    lon: float | None

    @property
    def placed(self) -> bool:
        return self.lat is not None and self.lon is not None


def features_from_project(payload: dict) -> tuple[list[Feature], int]:
    """Read `physis.globe.project` features. Returns (features, unmapped)."""
    out: list[Feature] = []
    unmapped = 0
    for row in payload.get("features") or []:
        if not isinstance(row, dict):
            continue
        lat = row.get("lat")
        lon = row.get("lon")
        lat = float(lat) if isinstance(lat, (int, float)) else None
        lon = float(lon) if isinstance(lon, (int, float)) else None
        if lat is not None and lon is not None:
            if not (math.isfinite(lat) and math.isfinite(lon)):
                lat = lon = None
            elif not (-90.0 <= lat <= 90.0 and -180.0 <= lon <= 180.0):
                lat = lon = None
        if lat is None or lon is None:
            unmapped += 1
        out.append(Feature(
            subject=str(row.get("subject", "")),
            kind=str(row.get("kind", "")),
            lat=lat,
            lon=lon,
        ))
    return out, unmapped


class BrailleCanvas:
    """A dot-addressed bitmap that renders as Braille cells."""

    def __init__(self, width: int, height: int) -> None:
        self.width = max(1, width)
        self.height = max(1, height)
        self._cells = [[0] * self.width for _ in range(self.height)]

    def dot(self, x: int, y: int) -> None:
        if not (0 <= x < self.width * 2 and 0 <= y < self.height * 4):
            return
        cell, sub = divmod(x, 2)
        row, dot_row = divmod(y, 4)
        self._cells[row][cell] |= DOTS[(sub, dot_row)]

    def cross(self, x: int, y: int, radius: int = 0) -> None:
        for dx, dy in ((0, 0), (radius, 0), (-radius, 0), (0, radius), (0, -radius)):
            if abs(dx) + abs(dy) <= radius + 1:
                self.dot(x + dx, y + dy)

    def lines(self) -> list[str]:
        out = []
        for row in self._cells:
            out.append("".join(chr(BRAILLE_BASE + bits) if bits else " " for bits in row))
        return out


def _place(x: float, y: float, width: int, height: int) -> tuple[int, int]:
    radius = max(1, min(width * 2, height * 4) // 2 - 1)
    cx, cy = width, height * 2
    return int(round(cx + x * radius)), int(round(cy - y * radius))


def _graticule(canvas: BrailleCanvas, width: int, height: int,
               yaw: float, pitch: float) -> None:
    for lat in range(-60, 61, 30):
        last = None
        for step in range(0, 361, 6):
            x, y, z = orthographic(lat, step, yaw, pitch)
            if z < 0:
                last = None
                continue
            dot = _place(x, y, width, height)
            if last is not None:
                for t in range(1, 4):
                    canvas.dot(
                        last[0] + (dot[0] - last[0]) * t // 4,
                        last[1] + (dot[1] - last[1]) * t // 4,
                    )
            last = dot
    for lon in range(0, 360, 30):
        last = None
        for step in range(-90, 91, 6):
            x, y, z = orthographic(step, lon, yaw, pitch)
            if z < 0:
                last = None
                continue
            dot = _place(x, y, width, height)
            if last is not None:
                canvas.dot(dot[0], dot[1])
            last = dot


def render_globe(features: list[Feature], unmapped: int, width: int = 80,
                 height: int = 24, yaw: float = 0.0, pitch: float = 0.0,
                 selected: str | None = None) -> str:
    """Render a globe, or a table when the terminal cannot show one.

    The threshold is deliberately explicit: below 48 columns or 18 rows the
    Braille sphere degenerates into noise, so the same features are listed.
    """
    if width < 48 or height < 18:
        return render_table(features, unmapped, width, height, selected)

    mapped = [f for f in features if f.placed]
    raster_h = max(6, height - 3)
    canvas = BrailleCanvas(width, raster_h)
    _graticule(canvas, width, raster_h, yaw, pitch)
    for feature in mapped:
        x, y, z = orthographic(feature.lat, feature.lon, yaw, pitch)
        if z < 0:
            continue
        canvas.cross(*_place(x, y, width, raster_h), radius=1 if feature.subject == selected else 0)

    header = (f"PHYSIS / GEOGRAPHY   yaw={yaw:.0f} pitch={pitch:.0f}   "
              f"mapped {len(mapped)}/{len(features)}")
    chosen = next((f for f in features if f.subject == selected), None)
    if chosen is None:
        footer = "selected: none"
    elif chosen.placed:
        footer = f"selected: {chosen.subject}  ({chosen.lat:+.1f}, {chosen.lon:+.1f})"
    else:
        footer = f"selected: {chosen.subject}  no coordinate (unmapped)"
    if unmapped:
        names = ", ".join(f.subject for f in features if not f.placed)[:120]
        footer += f"\nunmapped ({unmapped}): {names}"
    return "\n".join([header, *canvas.lines(), footer])


def render_table(features: list[Feature], unmapped: int, width: int = 80,
                 height: int = 24, selected: str | None = None) -> str:
    """The honest small-terminal projection: same features, same selection."""
    header = (f"geography table (terminal {width}x{height} too small for a globe)  "
              f"mapped {sum(1 for f in features if f.placed)}/{len(features)}")
    rows = [header]
    room = max(1, height - 2)
    ordered = sorted(features, key=lambda f: (not f.placed, f.subject))
    for feature in ordered[:room]:
        mark = "*" if feature.subject == selected else " "
        where = (f"{feature.lat:+.1f},{feature.lon:+.1f}" if feature.placed
                 else "no coordinate")
        rows.append(f"{mark} {feature.subject[:34]:<34} {feature.kind[:8]:<8} {where}")
    if not features:
        rows.append("  (no features returned)")
    if len(ordered) > room:
        rows.append(f"  … {len(ordered) - room} more")
    return "\n".join(rows[:height])
