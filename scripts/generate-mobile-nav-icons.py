#!/usr/bin/env python3
"""Generate iOS Custom SF Symbols (.symbolset) and Android VectorDrawables
from the canonical 24x24 SVGs in ``assets/mobile-nav-icons/``.

- iOS outputs: ``ios/AidenOnTheGo/Resources/Assets.xcassets/AidenTab*.symbolset/``
  using Apple's Variable Template v.5.0 (Ultralight-S, Regular-M, Black-L)
  calibrated to SF Symbols' optical height (~1.48x cap height for Medium) so
  the custom tab icons match system symbols in iOS 26 Liquid Glass and the
  iPadOS sidebar. Base names (e.g. ``AidenTabInbox``) are outlined and paired
  with ``.fill`` / ``.slash`` variants so SwiftUI/UIKit resolve them per surface.
  Because CoreSVG ignores SVG ``stroke`` attributes in Custom SF Symbols, any
  stroked canonical path is expanded into a closed filled outline at each weight.
- Android outputs: ``android/app/src/main/res/drawable/ic_nav_*.xml``
  as monochrome 24dp VectorDrawables tinted by Compose ``Icon(tint = ...)``.

Usage:
    python3 scripts/generate-mobile-nav-icons.py          # write assets
    python3 scripts/generate-mobile-nav-icons.py --check  # fail on drift

Python 3.9+ standard library only.
"""

from __future__ import annotations

import argparse
import json
import math
import re
import sys
import xml.etree.ElementTree as ET
from dataclasses import dataclass
from pathlib import Path
from typing import Optional

REPO_ROOT = Path(__file__).resolve().parents[1]
SOURCE_DIR = REPO_ROOT / "assets" / "mobile-nav-icons"
IOS_ASSETS_DIR = REPO_ROOT / "ios" / "AidenOnTheGo" / "Resources" / "Assets.xcassets"
ANDROID_DRAWABLE_DIR = (
    REPO_ROOT / "android" / "app" / "src" / "main" / "res" / "drawable"
)


@dataclass(frozen=True)
class NavIconSpec:
    slug: str
    ios_symbol: str
    android_drawable: Optional[str]


ICON_SPECS: tuple[NavIconSpec, ...] = (
    NavIconSpec("inbox-outlined", "AidenTabInbox", "ic_nav_inbox_outlined"),
    NavIconSpec("inbox-filled", "AidenTabInbox.fill", "ic_nav_inbox_filled"),
    NavIconSpec("bots-outlined", "AidenTabBots", "ic_nav_bots_outlined"),
    NavIconSpec("bots-filled", "AidenTabBots.fill", "ic_nav_bots_filled"),
    NavIconSpec("bots-slash-outlined", "AidenTabBots.slash", None),
    NavIconSpec(
        "workspaces-outlined", "AidenTabWorkspaces", "ic_nav_workspaces_outlined"
    ),
    NavIconSpec(
        "workspaces-filled", "AidenTabWorkspaces.fill", "ic_nav_workspaces_filled"
    ),
)

# SF Symbols Variable Template v.5.0 vertical guide coordinates (3300x2200 canvas).
# Medium cap height is 70.459 (1156 - 1085.541), centered at y = 1120.7705.
# Scale factors map our 24x24 viewBox (optical glyph ~16.0-17.1 units) to match
# Apple's native tab-bar symbol height (tray.fill / folder.fill ~104-108 units at Medium).
SF_VARIANTS = (
    # (layer_id, center_x, center_y, scale, stroke_scale, half_margin_width)
    ("Ultralight-S", 560.0, 660.7705, 5.00, 0.62, 56.0),
    ("Regular-M", 1460.0, 1120.7705, 6.35, 1.00, 72.0),
    ("Black-L", 2940.0, 1580.7705, 8.15, 1.43, 92.0),
)

CURVE_STEPS = 20
CAP_STEPS = 8
JOIN_STEPS = 6

TOKEN_RE = re.compile(r"[A-Za-z]|[-+]?(?:\d+\.\d+|\d+|\.\d+)(?:[eE][-+]?\d+)?")


@dataclass(frozen=True)
class PathNode:
    d: str
    fill: str
    fill_rule: Optional[str]
    stroke: str
    stroke_width: Optional[float]
    stroke_linecap: Optional[str]
    stroke_linejoin: Optional[str]


def parse_canonical_svg(path: Path) -> list[PathNode]:
    root = ET.parse(path).getroot()
    view_box = root.attrib.get("viewBox")
    if view_box != "0 0 24 24":
        raise ValueError(f"{path.name}: expected viewBox='0 0 24 24', got {view_box!r}")

    nodes: list[PathNode] = []
    for child in root:
        tag = child.tag.split("}", 1)[-1]
        if tag != "path":
            raise ValueError(f"{path.name}: unsupported element <{tag}>; use <path> only")
        d = child.attrib.get("d", "").strip()
        if not d:
            raise ValueError(f"{path.name}: empty path data")
        fill = child.attrib.get("fill", "none")
        fill_rule = child.attrib.get("fill-rule")
        stroke = child.attrib.get("stroke", "none")
        sw_raw = child.attrib.get("stroke-width")
        stroke_width = float(sw_raw) if sw_raw is not None else None
        nodes.append(
            PathNode(
                d=d,
                fill=fill,
                fill_rule=fill_rule,
                stroke=stroke,
                stroke_width=stroke_width,
                stroke_linecap=child.attrib.get("stroke-linecap"),
                stroke_linejoin=child.attrib.get("stroke-linejoin"),
            )
        )
    if not nodes:
        raise ValueError(f"{path.name}: no <path> elements found")
    return nodes


def fmt_num(value: float) -> str:
    text = f"{value:.3f}".rstrip("0").rstrip(".")
    return "0" if text == "-0" else text


# --------------------------------------------------------------------------- #
# Pure-Python SVG stroke-to-outline expansion for Apple Custom SF Symbols
# --------------------------------------------------------------------------- #

Point = tuple[float, float]


def _cubic_point(p0: Point, p1: Point, p2: Point, p3: Point, t: float) -> Point:
    u = 1.0 - t
    return (
        u * u * u * p0[0] + 3 * u * u * t * p1[0] + 3 * u * t * t * p2[0] + t * t * t * p3[0],
        u * u * u * p0[1] + 3 * u * u * t * p1[1] + 3 * u * t * t * p2[1] + t * t * t * p3[1],
    )


def _parse_single_subpath(d: str) -> tuple[list[Point], bool]:
    tokens = TOKEN_RE.findall(d)
    idx = 0
    cmd = ""
    cur: Point = (0.0, 0.0)
    start: Point = (0.0, 0.0)
    pts: list[Point] = []
    closed = False

    def next_float() -> float:
        nonlocal idx
        v = float(tokens[idx])
        idx += 1
        return v

    def append_pt(p: Point) -> None:
        if not pts or math.hypot(p[0] - pts[-1][0], p[1] - pts[-1][1]) > 1e-6:
            pts.append(p)

    while idx < len(tokens):
        if tokens[idx].isalpha():
            cmd = tokens[idx]
            idx += 1
            if cmd in ("Z", "z"):
                closed = True
                continue
        if cmd == "M":
            x, y = next_float(), next_float()
            cur = (x, y)
            start = cur
            append_pt(cur)
            cmd = "L"
        elif cmd == "L":
            cur = (next_float(), next_float())
            append_pt(cur)
        elif cmd == "H":
            cur = (next_float(), cur[1])
            append_pt(cur)
        elif cmd == "V":
            cur = (cur[0], next_float())
            append_pt(cur)
        elif cmd == "C":
            p1 = (next_float(), next_float())
            p2 = (next_float(), next_float())
            p3 = (next_float(), next_float())
            p0 = cur
            for step in range(1, CURVE_STEPS + 1):
                append_pt(_cubic_point(p0, p1, p2, p3, step / CURVE_STEPS))
            cur = p3
        else:
            raise ValueError(f"Unsupported path command in stroke expander: {cmd!r}")

    if closed and len(pts) > 1 and math.hypot(pts[-1][0] - pts[0][0], pts[-1][1] - pts[0][1]) < 1e-5:
        pts.pop()
    return pts, closed


def _unit_normal(a: Point, b: Point) -> Point:
    dx, dy = b[0] - a[0], b[1] - a[1]
    length = math.hypot(dx, dy)
    if length < 1e-9:
        return (0.0, 0.0)
    return (-dy / length, dx / length)


def _line_intersection(p1: Point, d1: Point, p2: Point, d2: Point) -> Optional[Point]:
    denom = d1[0] * d2[1] - d1[1] * d2[0]
    if abs(denom) < 1e-8:
        return None
    t = ((p2[0] - p1[0]) * d2[1] - (p2[1] - p1[1]) * d2[0]) / denom
    return (p1[0] + t * d1[0], p1[1] + t * d1[1])


def _arc_points(center: Point, radius: float, start_angle: float, sweep: float, steps: int) -> list[Point]:
    return [
        (
            center[0] + radius * math.cos(start_angle + sweep * (i / steps)),
            center[1] + radius * math.sin(start_angle + sweep * (i / steps)),
        )
        for i in range(steps + 1)
    ]


def _offset_side(
    pts: list[Point], half_w: float, side: float, closed: bool
) -> list[Point]:
    """Build one offset polyline (side = +1 for left normal, -1 for right normal)
    with a fixed vertex count independent of half_w so Variable Templates interpolate."""
    n = len(pts)
    seg_count = n if closed else n - 1
    out: list[Point] = []

    def seg_endpoints(i: int) -> tuple[Point, Point]:
        return pts[i], pts[(i + 1) % n]

    for i in range(seg_count):
        a, b = seg_endpoints(i)
        nx, ny = _unit_normal(a, b)
        nx *= side
        ny *= side
        p_start = (a[0] + nx * half_w, a[1] + ny * half_w)
        p_end = (b[0] + nx * half_w, b[1] + ny * half_w)

        if i == 0 and not closed:
            out.append(p_start)
        elif i > 0 or closed:
            prev_i = (i - 1) % seg_count
            pa, pb = seg_endpoints(prev_i)
            pnx, pny = _unit_normal(pa, pb)
            pnx *= side
            pny *= side
            prev_end = (pb[0] + pnx * half_w, pb[1] + pny * half_w)

            # Angle from previous normal to current normal
            ang1 = math.atan2(pny, pnx)
            ang2 = math.atan2(ny, nx)
            diff = (ang2 - ang1 + math.pi) % (2.0 * math.pi) - math.pi

            # Sharp bend (> 12 deg): convex side gets round arc, concave side gets miter
            if abs(diff) > 0.21:
                # Cross product of previous tangent and current tangent
                t1 = (pb[0] - pa[0], pb[1] - pa[1])
                t2 = (b[0] - a[0], b[1] - a[1])
                turn = t1[0] * t2[1] - t1[1] * t2[0]
                is_outer = (turn * side) < 0.0
                if is_outer:
                    out.extend(_arc_points(a, half_w, ang1, diff, JOIN_STEPS))
                else:
                    inter = _line_intersection(prev_end, t1, p_start, t2)
                    if inter is not None and math.hypot(inter[0] - a[0], inter[1] - a[1]) <= half_w * 3.0:
                        out.append(inter)
                    else:
                        out.append(prev_end)
                        out.append(p_start)
            else:
                # Smooth bend: average bisector point
                mx = 0.5 * (prev_end[0] + p_start[0])
                my = 0.5 * (prev_end[1] + p_start[1])
                out.append((mx, my))

        if i == seg_count - 1 and not closed:
            out.append(p_end)

    return out


def _points_to_svg_loop(pts: list[Point]) -> str:
    head = f"M{fmt_num(pts[0][0])} {fmt_num(pts[0][1])}"
    body = "".join(f"L{fmt_num(x)} {fmt_num(y)}" for x, y in pts[1:])
    return f"{head}{body}Z"


def expand_stroke_to_filled_path(node: PathNode, stroke_scale: float) -> tuple[str, Optional[str]]:
    """Expand a stroked SVG path into a closed filled outline path string."""
    if node.stroke_width is None:
        raise ValueError("Stroked path missing stroke-width")
    half_w = 0.5 * node.stroke_width * stroke_scale
    pts, closed = _parse_single_subpath(node.d)
    if len(pts) < 2:
        raise ValueError(f"Degenerate stroked path: {node.d!r}")

    left = _offset_side(pts, half_w, side=1.0, closed=closed)
    right = _offset_side(pts, half_w, side=-1.0, closed=closed)

    if closed:
        # Outer loop + reversed inner loop with even-odd fill cuts out the center
        d = _points_to_svg_loop(left) + _points_to_svg_loop(list(reversed(right)))
        return d, "evenodd"

    round_cap = node.stroke_linecap == "round"
    outline: list[Point] = list(left)

    # End cap around pts[-1] from left normal to right normal
    if round_cap:
        nx, ny = _unit_normal(pts[-2], pts[-1])
        start_ang = math.atan2(ny, nx)
        # Sweep -pi (clockwise around end cap in SVG y-down coords)
        outline.extend(_arc_points(pts[-1], half_w, start_ang, -math.pi, CAP_STEPS)[1:-1])

    outline.extend(reversed(right))

    # Start cap around pts[0] from right normal to left normal
    if round_cap:
        nx, ny = _unit_normal(pts[0], pts[1])
        start_ang = math.atan2(-ny, -nx)
        outline.extend(_arc_points(pts[0], half_w, start_ang, -math.pi, CAP_STEPS)[1:-1])

    return _points_to_svg_loop(outline), None


def render_sf_path(node: PathNode, stroke_scale: float) -> str:
    if node.stroke != "none":
        expanded_d, fill_rule = expand_stroke_to_filled_path(node, stroke_scale)
        attrs = ['fill="#000000"']
        if fill_rule:
            attrs.append(f'fill-rule="{fill_rule}"')
        attrs.append(f'd="{expanded_d}"')
        return f'   <path {" ".join(attrs)}/>'

    attrs = [f'fill="{node.fill}"']
    if node.fill_rule:
        attrs.append(f'fill-rule="{node.fill_rule}"')
    attrs.append(f'd="{node.d}"')
    return f'   <path {" ".join(attrs)}/>'


def build_ios_symbol_svg(nodes: list[PathNode]) -> str:
    margin_guides: list[str] = []
    symbol_layers: list[str] = []

    for layer_id, cx, cy, scale, stroke_scale, half_margin in SF_VARIANTS:
        left_x = fmt_num(cx - half_margin)
        right_x = fmt_num(cx + half_margin)
        y1 = fmt_num(cy - 60.0)
        y2 = fmt_num(cy + 60.0)
        margin_guides.append(
            f'  <line id="left-margin-{layer_id}" x1="{left_x}" y1="{y1}" x2="{left_x}" y2="{y2}" fill="none" stroke="#00AEEF" stroke-width="0.5"/>'
        )
        margin_guides.append(
            f'  <line id="right-margin-{layer_id}" x1="{right_x}" y1="{y1}" x2="{right_x}" y2="{y2}" fill="none" stroke="#00AEEF" stroke-width="0.5"/>'
        )

        tx = fmt_num(cx - 12.0 * scale)
        ty = fmt_num(cy - 12.0 * scale)
        paths_xml = "\n".join(render_sf_path(n, stroke_scale) for n in nodes)
        symbol_layers.append(
            f'  <g id="{layer_id}" transform="translate({tx} {ty}) scale({fmt_num(scale)})">\n'
            f"{paths_xml}\n"
            f"  </g>"
        )

    guides_block = "\n".join(margin_guides)
    symbols_block = "\n".join(symbol_layers)
    return (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        "<!-- Generated by scripts/generate-mobile-nav-icons.py from assets/mobile-nav-icons/. Do not hand-edit. -->\n"
        '<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" version="1.1" viewBox="0 0 3300 2200">\n'
        ' <g id="Notes">\n'
        '  <rect id="artboard" width="3300" height="2200" fill="white" x="0" y="0"/>\n'
        '  <text id="template-version" transform="matrix(1 0 0 1 263.672 1933)" font-size="13">Template v.5.0</text>\n'
        " </g>\n"
        ' <g id="Guides">\n'
        '  <line id="Capline-S" x1="263" y1="625.541" x2="3036" y2="625.541" fill="none" stroke="#27AAE1" stroke-width="0.5"/>\n'
        '  <line id="Baseline-S" x1="263" y1="696" x2="3036" y2="696" fill="none" stroke="#27AAE1" stroke-width="0.5"/>\n'
        '  <line id="Capline-M" x1="263" y1="1085.541" x2="3036" y2="1085.541" fill="none" stroke="#27AAE1" stroke-width="0.5"/>\n'
        '  <line id="Baseline-M" x1="263" y1="1156" x2="3036" y2="1156" fill="none" stroke="#27AAE1" stroke-width="0.5"/>\n'
        '  <line id="Capline-L" x1="263" y1="1545.541" x2="3036" y2="1545.541" fill="none" stroke="#27AAE1" stroke-width="0.5"/>\n'
        '  <line id="Baseline-L" x1="263" y1="1616" x2="3036" y2="1616" fill="none" stroke="#27AAE1" stroke-width="0.5"/>\n'
        f"{guides_block}\n"
        " </g>\n"
        ' <g id="Symbols">\n'
        f"{symbols_block}\n"
        " </g>\n"
        "</svg>\n"
    )


def build_ios_contents_json(symbol_name: str) -> str:
    payload = {
        "info": {"author": "xcode", "version": 1},
        "symbols": [{"filename": f"{symbol_name}.svg", "idiom": "universal"}],
    }
    return json.dumps(payload, indent=2) + "\n"


def build_android_vector_xml(nodes: list[PathNode]) -> str:
    lines = [
        '<?xml version="1.0" encoding="utf-8"?>',
        "<!-- Generated by scripts/generate-mobile-nav-icons.py from assets/mobile-nav-icons/. Do not hand-edit. -->",
        '<vector xmlns:android="http://schemas.android.com/apk/res/android"',
        '    android:width="24dp"',
        '    android:height="24dp"',
        '    android:viewportWidth="24"',
        '    android:viewportHeight="24">',
    ]
    for node in nodes:
        attrs = [f'        android:pathData="{node.d}"']
        if node.fill != "none":
            attrs.append('        android:fillColor="#FF000000"')
            if node.fill_rule == "evenodd":
                attrs.append('        android:fillType="evenOdd"')
        if node.stroke != "none":
            attrs.append('        android:strokeColor="#FF000000"')
            if node.stroke_width is not None:
                attrs.append(f'        android:strokeWidth="{fmt_num(node.stroke_width)}"')
            if node.stroke_linecap:
                attrs.append(f'        android:strokeLineCap="{node.stroke_linecap}"')
            if node.stroke_linejoin:
                attrs.append(f'        android:strokeLineJoin="{node.stroke_linejoin}"')
        lines.append("    <path")
        lines.extend(attrs[:-1])
        lines.append(f"{attrs[-1]} />")
    lines.append("</vector>")
    return "\n".join(lines) + "\n"


def expected_outputs() -> dict[Path, str]:
    outputs: dict[Path, str] = {}
    for spec in ICON_SPECS:
        src = SOURCE_DIR / f"{spec.slug}.svg"
        if not src.is_file():
            raise FileNotFoundError(f"Missing canonical SVG: {src}")
        nodes = parse_canonical_svg(src)

        symbolset_dir = IOS_ASSETS_DIR / f"{spec.ios_symbol}.symbolset"
        outputs[symbolset_dir / "Contents.json"] = build_ios_contents_json(
            spec.ios_symbol
        )
        outputs[symbolset_dir / f"{spec.ios_symbol}.svg"] = build_ios_symbol_svg(nodes)

        if spec.android_drawable:
            outputs[ANDROID_DRAWABLE_DIR / f"{spec.android_drawable}.xml"] = (
                build_android_vector_xml(nodes)
            )
    return outputs


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--check",
        action="store_true",
        help="Verify generated iOS and Android icon assets are up to date.",
    )
    args = parser.parse_args()

    outputs = expected_outputs()

    if args.check:
        drifted: list[str] = []
        for target, expected in sorted(outputs.items()):
            rel = target.relative_to(REPO_ROOT)
            if not target.is_file():
                drifted.append(f"missing: {rel}")
            elif target.read_text(encoding="utf-8") != expected:
                drifted.append(f"out of date: {rel}")
        if drifted:
            print("Mobile nav icon drift detected:", file=sys.stderr)
            for item in drifted:
                print(f"  - {item}", file=sys.stderr)
            print(
                "Run `python3 scripts/generate-mobile-nav-icons.py` to regenerate.",
                file=sys.stderr,
            )
            return 1
        print(f"OK: {len(outputs)} mobile nav icon files up to date.")
        return 0

    for target, content in sorted(outputs.items()):
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(content, encoding="utf-8")
    print(
        f"Generated {len(ICON_SPECS)} iOS Custom SF Symbols and "
        f"{sum(1 for s in ICON_SPECS if s.android_drawable)} Android VectorDrawables."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
