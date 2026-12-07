#!/usr/bin/env python3
"""Generate the HarnessGeek brand assets from one pixel definition.

Single source: the pixel grids, palette and wave shapes below. Outputs:
  app/src/main/res/drawable/ic_launcher_{background,foreground,monochrome}.xml
  design/brand/icon.svg          icon preview (rounded square)
  design/brand/poster.<language>.svg  posters, from design/brand/poster.template.svg

PNG export is a separate, optional step (see design/brand/README.md).
Standard library plus the optional `qrcode` package (poster QR code only).
"""
import sys
from pathlib import Path
from xml.sax.saxutils import escape

ROOT = Path(__file__).resolve().parent.parent
RES = ROOT / "app/src/main/res/drawable"
BRAND = ROOT / "design/brand"
REPO_URL = "https://github.com/zephyr7030/HarnessGeek"

# ---- pixel definition (cells; one cell = PX viewport units) -----------------
# 48x31 HD breaching orca with layered shading and '>' wink inside the eye patch.
# K: deep navy body, H: mid-navy body highlight, L: ridge specular,
# W: crisp white eye patch & belly, B: cobalt '>' CLI wink, .: transparent.
ORCA = [
    ".......................KL.......................",
    "......................KLK.......................",
    "......................KLK.......................",
    ".....................KLLK.......................",
    ".....................KHLK.......................",
    "....................KHHKK.......................",
    "....................KHHLLLLLLLKK................",
    "...................KHHHHHHHHHHLLKKKK............",
    ".................KKHHHHHKKKKKKHHHHWWKK..........",
    "................KHHHHKKKKKKKKKKKWWWWWWWKK.......",
    "...............KHHHKKKKKKKKKKKKWWBWWWWWWKK......",
    "..............KHHKKKKKKKKKKKKKKWWWBBWWWWKKK.....",
    ".............KHHKKKKKKKKKKKKKKKWWWWBBWWWKKKKK...",
    "............KHHKKKKKKKKKKKKKKKKWWWBBWWWWKKKKKK..",
    "............KHHKKKKKKKKKKKKKKKKWWBWWWWKKKKKKKK..",
    "...........KHHKKKKKKKKKKKKKKKKKKKKWWKKKKKKKWWK..",
    "..........KHHKKKKKKKKKKKKKKKKKKKKKKKKKKKWWWWWW..",
    "...KKLK...KHHKKKKKKKKKKKKKKKKKKKKKKKKWWWWWWW....",
    "....KLLK.KHHKKKKKKKKKKKKKKKKKKKKKKKWWWWWWWW.....",
    ".....KHHKKKKKKKKKKKKKKKKKKKKKKKKWWWWWWWW........",
    "......KHHKKKKKKKKKKKKKKKKKKKKKKWWWWW............",
    ".......KHHKKKKKKKKKKKKKKKKKKKK..................",
    ".......KKHKKKKKKKKKKKHHKKKKK....................",
    ".......KKKKKKKK......KHHKKKK....................",
    ".......KKKKKK........KHHKKK.....................",
    "......KKKKK.........KHHKKK......................",
    "......KKK...........KHHKKK......................",
    ".....KHK............KHHKK.......................",
    ".....KKK.............KK.........................",
    "....KKK.........................................",
    "....KKK.........................................",
]
PX = 1.40          # 48 * 1.40 = 67.20, 31 * 1.40 = 43.40 (cleanly inside launcher safe zone)

# Palette: glacier-ice background (tinted enough to separate the white belly) + midnight orca + cobalt wink.
BLUE = {"deep": "0B132B", "d3": "14257A", "d2": "1D38A8", "d1": "2D52DB", "tint": "A9C1FF", "pale": "EAF1FF"}
BG_TOP, BG_BOT = "DCE8FB", "B5CCF2"
BODY, HIGHLIGHT, RIDGE, WHITE, ACCENT = BLUE["deep"], "1C3163", "284587", "FFFFFF", "2563EB"

# ---- build the cell sets -----------------------------------------------------
H = len(ORCA)
W = len(ORCA[0])
body, highlight, ridge, patch, wink = set(), set(), set(), set(), set()
for r, row in enumerate(ORCA):
    for c, ch in enumerate(row):
        if ch == "K":
            body.add((c, r))
        elif ch == "H":
            highlight.add((c, r))
        elif ch == "L":
            ridge.add((c, r))
        elif ch == "W":
            patch.add((c, r))
        elif ch == "B":
            wink.add((c, r))
X0 = (108 - W * PX) / 2
Y0 = (108 - H * PX) / 2


def fmt(v):
    s = f"{v:.2f}".rstrip("0").rstrip(".")
    return s or "0"


def path(cells):
    """One `M x,y h w v PX h -w z` per horizontal run of cells."""
    rows = {}
    for (x, y) in cells:
        rows.setdefault(y, []).append(x)
    parts = []
    for y in sorted(rows):
        xs = sorted(rows[y])
        start = prev = xs[0]
        for x in xs[1:] + [None]:
            if x is not None and x == prev + 1:
                prev = x
                continue
            w = (prev - start + 1) * PX
            parts.append(f"M{fmt(X0 + start * PX)},{fmt(Y0 + y * PX)}h{fmt(w)}v{fmt(PX)}h-{fmt(w)}z")
            if x is not None:
                start = prev = x
    return "".join(parts)


FOREGROUND = [
    (body | highlight | ridge | patch | wink, BODY),
    (highlight, HIGHLIGHT),
    (ridge, RIDGE),
    (patch | wink, WHITE),
    (wink, ACCENT),
]


def svg_paths(layers):
    return "\n".join(f'<path fill="#{c}" d="{path(cells)}"/>' for cells, c in layers if cells)


# ---- Android drawables --------------------------------------------------------
NS = 'xmlns:android="http://schemas.android.com/apk/res/android"'


def vector(body_xml, extra_ns=""):
    return (
        '<?xml version="1.0" encoding="utf-8"?>\n'
        "<!-- Generated by tools/gen-brand.py; edit the script, not this file. -->\n"
        f'<vector {NS}{extra_ns}\n    android:width="108dp"\n    android:height="108dp"\n'
        '    android:viewportWidth="108"\n    android:viewportHeight="108">\n'
        f"{body_xml}</vector>\n"
    )


def background_xml():
    grad = (
        '    <path android:pathData="M0,0h108v108h-108z">\n'
        '        <aapt:attr name="android:fillColor">\n'
        '            <gradient android:type="linear" android:startX="12" android:startY="6"\n'
        '                android:endX="96" android:endY="102">\n'
        f'                <item android:offset="0" android:color="#FF{BG_TOP}" />\n'
        f'                <item android:offset="1" android:color="#FF{BG_BOT}" />\n'
        "            </gradient>\n        </aapt:attr>\n    </path>\n"
    )
    return vector(grad, '\n    xmlns:aapt="http://schemas.android.com/aapt"')


def write_android():
    fg = "".join(
        f'    <path android:fillColor="#FF{c}" android:pathData="{path(cells)}" />\n'
        for cells, c in FOREGROUND
        if cells
    )
    mono = f'    <path android:fillColor="#FF000000" android:pathData="{path(body | highlight | ridge | wink)}" />\n'
    (RES / "ic_launcher_foreground.xml").write_text(vector(fg), encoding="utf-8")
    (RES / "ic_launcher_monochrome.xml").write_text(vector(mono), encoding="utf-8")
    (RES / "ic_launcher_background.xml").write_text(background_xml(), encoding="utf-8")


# ---- SVG icon and poster --------------------------------------------------------
def write_icon_svg():
    svg = (
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 108 108" width="1024" height="1024" '
        'shape-rendering="crispEdges">\n'
        '<defs><linearGradient id="l" x1="12" y1="6" x2="96" y2="102" gradientUnits="userSpaceOnUse">'
        f'<stop offset="0" stop-color="#{BG_TOP}"/><stop offset="1" stop-color="#{BG_BOT}"/></linearGradient>'
        '<clipPath id="m"><rect width="108" height="108" rx="26"/></clipPath></defs>\n'
        f'<g clip-path="url(#m)"><rect width="108" height="108" fill="url(#l)"/>\n'
        f"{svg_paths(FOREGROUND)}\n</g>\n</svg>\n"
    )
    (BRAND / "icon.svg").write_text(svg, encoding="utf-8")


def qr_group(text, x, y, size):
    try:
        import qrcode
    except ImportError:
        return ""
    qr = qrcode.QRCode(border=0, error_correction=qrcode.constants.ERROR_CORRECT_M)
    qr.add_data(text)
    m = qr.get_matrix()
    cell = size / len(m)
    d = "".join(
        f"M{fmt(x + c * cell)},{fmt(y + r * cell)}h{fmt(cell)}v{fmt(cell)}h-{fmt(cell)}z"
        for r, row in enumerate(m) for c, v in enumerate(row) if v
    )
    pad = 16
    return (
        f'<rect x="{x - pad}" y="{y - pad}" width="{size + 2 * pad}" height="{size + 2 * pad}" rx="14" fill="#{BLUE["pale"]}"/>'
        f'<path d="{d}" fill="#{BLUE["deep"]}" shape-rendering="crispEdges"/>'
    )


# Poster text per language; the shots of a language are in design/brand/shots/<language>/.
POSTER_TEXT = {
    "zh-CN": {
        "subtitle": "安卓上的 root AI 智能体，对精简追求近乎到偏执",
        "skills": "开放 Agent 与 Skill",
        "steps": "看屏诊断 · Root 命令",
        "spawn": "多会话后台并发",
        "root": "全系统文件、Shell、模块与自动化，root 直达",
        "idle_num": "闲时进程",
        "idle": "内存 3.4MB，14 小时只用 0.4 秒 CPU",
        "size": "装好的全部：Rust 后端、十二种工具、App",
        "bg_num": "后台",
        "bg": "Agent 跑在 root 后台，切走 App、锁屏照常",
    },
    "en": {
        "subtitle": "A root AI agent for Android, minimal to the point of obsession",
        "skills": "Open agents & skills",
        "steps": "Screen diagnosis · root commands",
        "spawn": "Parallel background sessions",
        "root": "Files, shell, modules and automation, as root",
        "idle_num": "process",
        "idle": "Idle: 3.4 MB memory, 0.4 s CPU in 14 hours",
        "size": "All installed: Rust backend, 12 tools, app",
        "bg_num": "background",
        "bg": "Works on after you switch apps or lock",
    },
}


def write_posters():
    tpl = (BRAND / "poster.template.svg").read_text(encoding="utf-8")
    tpl = tpl.replace("{{MARK}}", svg_paths(FOREGROUND)).replace("{{QR}}", qr_group(REPO_URL, 1574, 2182, 130))
    for k, v in BLUE.items():
        tpl = tpl.replace("{{" + k + "}}", "#" + v)
    for language, text in POSTER_TEXT.items():
        out = tpl.replace("{{shots}}", "shots/" + language)
        for k, v in text.items():
            out = out.replace("{{t:" + k + "}}", escape(v))
        if "{{" in out:
            sys.exit(f"poster.template.svg has an unfilled placeholder for {language}")
        (BRAND / f"poster.{language}.svg").write_text(out, encoding="utf-8")


if __name__ == "__main__":
    BRAND.mkdir(parents=True, exist_ok=True)
    write_android()
    write_icon_svg()
    write_posters()
    print(f"icon grid {W}x{H} cells, content {W * PX:.2f}x{H * PX:.2f} of 108")
