#!/usr/bin/env python3
"""Assemble the web-app visual-check harness (synthetic data, fake /v1 API) into a target directory.

    /usr/bin/python3 -I -S scripts/app-build.py                          # app/dist'i derle
    python3 -I -S scripts/app-harness/build.py OUT_DIR
    python3 -I -S scripts/app-harness/serve.py OUT_DIR                   # 127.0.0.1:18474
    open http://127.0.0.1:18474/app/?senaryo=dolu

OUT_DIR/app    = app/dist kopyası + mock/{catalog,mock}.js (index.html'e uygulama modülünden önce eklenir)
OUT_DIR/v1/image/events/<id> = catalog.json'daki her olay için yapay SVG (poster 2:3, albüm 1:1, oyun 16:9)
OUT_DIR/v1/image/discover/<kind>/<tmdb_id> = catalog.json'daki her öneri için yapay SVG (poster 2:3)

Gerçek kapi'ye hiçbir istek gitmez: mock.js tarayıcıda bütün /v1/* isteklerini kendisi cevaplar.
Yalnız OUT_DIR/app ve OUT_DIR/v1 silinip yeniden yazılır. Bkz. README.md.
"""
import colorsys
import hashlib
import html
import json
import os
import shutil
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(os.path.dirname(HERE))
DIST = os.path.join(REPO, "app", "dist")
MOCK_MODULES = ("mock-stats.js", "mock-discover.js", "mock-setup.js", "mock-vds.js")
TAGS = (
    '<script src="/app/mock/catalog.js"></script>\n'
    + "".join(f'  <script src="/app/mock/{name}"></script>\n' for name in MOCK_MODULES)
    + '  <script src="/app/mock/mock.js"></script>\n  '
)
COLORS = {"music": "#f0506e", "watch": "#a98bfa", "games": "#25b9e8", "books": "#f5b13a"}


def rng(seed):
    """Deterministik [0,1) üreteci (sha256 tabanlı)."""
    state = {"n": 0}

    def nxt():
        state["n"] += 1
        digest = hashlib.sha256(f"{seed}|{state['n']}".encode()).digest()
        return int.from_bytes(digest[:6], "big") / float(1 << 48)

    return nxt


def hex_to_hsl(value):
    r, g, b = (int(value[i : i + 2], 16) / 255 for i in (1, 3, 5))
    h, l, s = colorsys.rgb_to_hls(r, g, b)
    return h, s, l


def hsl(h, s, l):
    r, g, b = colorsys.hls_to_rgb(h % 1.0, max(0, min(1, l)), max(0, min(1, s)))
    return "#%02x%02x%02x" % (round(r * 255), round(g * 255), round(b * 255))


def wrap(title, width):
    lines, cur = [], ""
    for word in title.split():
        if cur and len(cur) + 1 + len(word) > width:
            lines.append(cur)
            cur = word
        else:
            cur = f"{cur} {word}".strip()
    if cur:
        lines.append(cur)
    return lines[:4]


def art(item_id, title, subtitle, kind, w, h):
    """Soyut, kaynak renginde bir SVG: degrade, geometrik şekiller, uydurma başlık."""
    r = rng(item_id)
    base_h, base_s, base_l = hex_to_hsl(COLORS[kind])
    hue = base_h + (r() - 0.5) * 0.08
    c1 = hsl(hue, base_s * 0.9, base_l * 0.62)
    c2 = hsl(hue - 0.05 - r() * 0.05, base_s * 0.55, 0.07 + r() * 0.04)
    accent = hsl(hue - 0.03, base_s, base_l + 0.08)
    angle = int(110 + r() * 100)
    shapes = []
    unit = min(w, h)
    for _ in range(3 + int(r() * 3)):
        x, y = r() * w, r() * h
        size = unit * (0.18 + r() * 0.5)
        op = 0.10 + r() * 0.22
        pick = int(r() * 4)
        if pick == 0:
            shapes.append(f'<circle cx="{x:.0f}" cy="{y:.0f}" r="{size / 2:.0f}" fill="{accent}" fill-opacity="{op:.2f}"/>')
        elif pick == 1:
            shapes.append(f'<circle cx="{x:.0f}" cy="{y:.0f}" r="{size / 2:.0f}" fill="none" stroke="#fff" stroke-opacity="{op:.2f}" stroke-width="{4 + r() * 8:.0f}"/>')
        elif pick == 2:
            rot = int(r() * 90)
            shapes.append(f'<rect x="{x - size / 2:.0f}" y="{y - size / 2:.0f}" width="{size:.0f}" height="{size * 0.6:.0f}" rx="{size * 0.08:.0f}" fill="#fff" fill-opacity="{op * 0.6:.2f}" transform="rotate({rot} {x:.0f} {y:.0f})"/>')
        else:
            shapes.append(f'<path d="M{x:.0f} {y:.0f} a{size:.0f} {size:.0f} 0 0 1 {size:.0f} {size:.0f}" fill="none" stroke="{accent}" stroke-opacity="{op + 0.2:.2f}" stroke-width="{6 + r() * 10:.0f}" stroke-linecap="round"/>')
    for i in range(6):
        y = h * (0.12 + i * 0.03) if kind != "music" else unit * 0.1 + i * 10
        shapes.append(f'<rect x="{w * 0.08:.0f}" y="{y:.0f}" width="{w * (0.1 + r() * 0.25):.0f}" height="3" fill="#fff" fill-opacity="0.12"/>')
    fs = int(unit * (0.095 if kind != "games" else 0.11))
    lines = wrap(title, 11 if kind != "games" else 18)
    ty = h - unit * 0.1 - (len(lines) - 1) * fs * 1.12
    text = "".join(
        f'<text x="{w * 0.08:.0f}" y="{ty + i * fs * 1.12:.0f}" font-size="{fs}" font-weight="800" fill="#fff" letter-spacing="-1">{html.escape(line)}</text>'
        for i, line in enumerate(lines)
    )
    sub = f'<text x="{w * 0.08:.0f}" y="{ty + len(lines) * fs * 1.12 + 6:.0f}" font-size="{int(fs * 0.46)}" font-weight="600" fill="#fff" fill-opacity="0.7">{html.escape(subtitle)}</text>' if subtitle else ""
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}" font-family="Inter, Helvetica, Arial, sans-serif">'
        f'<defs><linearGradient id="g" gradientTransform="rotate({angle} .5 .5)"><stop offset="0" stop-color="{c1}"/><stop offset="1" stop-color="{c2}"/></linearGradient>'
        f'<linearGradient id="s" x1="0" y1="0" x2="0" y2="1"><stop offset=".45" stop-color="#000" stop-opacity="0"/><stop offset="1" stop-color="#000" stop-opacity=".62"/></linearGradient></defs>'
        f'<rect width="{w}" height="{h}" fill="url(#g)"/>{"".join(shapes)}<rect width="{w}" height="{h}" fill="url(#s)"/>{text}{sub}</svg>\n'
    )


def images(catalog):
    for m in catalog["music"]:
        yield m["id"], art(m["id"], m["album"], m["artist"], "music", 600, 600)
    for m in catalog["movies"]:
        yield m["id"], art(m["id"], m["title"], str(m["year"]), "watch", 600, 900)
    for s in catalog["shows"]:
        yield s["id"], art(s["id"], s["name"], "Dizi", "watch", 600, 900)
    for g in catalog["games"]:
        yield g["id"], art(g["id"], g["name"], "", "games", 960, 540)
    for b in catalog["books"]:
        yield b["id"], art(b["id"], b["title"], b["author"], "books", 600, 900)


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    out = os.path.abspath(sys.argv[1])
    index_src = os.path.join(DIST, "index.html")
    if not os.path.isfile(index_src):
        sys.exit("app/dist/index.html yok; önce: /usr/bin/python3 -I -S scripts/app-build.py")
    with open(index_src, encoding="utf-8") as fh:
        page = fh.read()
    marker = '<script type="module"'
    if marker not in page:
        sys.exit("index.html: modül betiği bulunamadı (app/dist yer tutucu olabilir; önce app-build.py)")
    with open(os.path.join(HERE, "catalog.json"), encoding="utf-8") as fh:
        catalog = json.load(fh)

    app_dir = os.path.join(out, "app")
    img_dir = os.path.join(out, "v1")
    for path in (app_dir, img_dir):
        if os.path.exists(path):
            shutil.rmtree(path)
    shutil.copytree(DIST, app_dir)
    os.makedirs(os.path.join(app_dir, "mock"))
    for name in (*MOCK_MODULES, "mock.js"):
        shutil.copy(os.path.join(HERE, name), os.path.join(app_dir, "mock", name))
    with open(os.path.join(app_dir, "mock", "catalog.js"), "w", encoding="utf-8") as fh:
        fh.write("window.__KAPI_MOCK_CATALOG = " + json.dumps(catalog, ensure_ascii=False) + ";\n")
    with open(os.path.join(app_dir, "index.html"), "w", encoding="utf-8") as fh:
        fh.write(page.replace(marker, TAGS + marker, 1))

    events = os.path.join(img_dir, "image", "events")
    os.makedirs(events)
    count = 0
    for item_id, svg in images(catalog):
        with open(os.path.join(events, item_id), "w", encoding="utf-8") as fh:
            fh.write(svg)
        count += 1

    for rec in catalog["recommendations"]:
        folder = os.path.join(img_dir, "image", "discover", rec["kind"])
        os.makedirs(folder, exist_ok=True)
        with open(os.path.join(folder, str(rec["tmdb_id"])), "w", encoding="utf-8") as fh:
            fh.write(art("rec%d" % rec["tmdb_id"], rec["title"], str(rec["year"]), "watch", 600, 900))
        count += 1

    # "Yönetim paneli" bağlantısı (/panel/) da aynı sunucuda yapay verili panel düzeneğine gitsin.
    panel_build = os.path.join(REPO, "scripts", "panel-harness", "build.py")
    subprocess.run([sys.executable, "-I", "-S", panel_build, out], check=True, stdout=subprocess.DEVNULL)
    print(f"hazır: {out} ({count} yapay görsel; /panel/ yapay panel düzeneği)")


if __name__ == "__main__":
    main()
