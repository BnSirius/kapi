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
import hashlib
import json
import math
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


def rng(seed):
    """Deterministik [0,1) üreteci (sha256 tabanlı)."""
    state = {"n": 0}

    def nxt():
        state["n"] += 1
        digest = hashlib.sha256(f"{seed}|{state['n']}".encode()).digest()
        return int.from_bytes(digest[:6], "big") / float(1 << 48)

    return nxt


def art(item_id, title, subtitle, kind, w, h):
    """Merkezden kare kırpıldığında da okunabilen, yazısız sentetik sahne."""
    r = rng(item_id)
    themes = {
        "music": ("sun", "wave", "vinyl"),
        "watch": ("beacon", "stage", "aurora"),
        "games": ("beacon", "compass"),
        "books": ("portal",),
    }
    choices = themes[kind]
    scene = choices[int(r() * len(choices))]
    if kind == "music" and item_id in ("m01", "m11", "m12"):
        scene = "sun"
    if kind == "watch" and "Fener" in title:
        scene = "beacon"
    if scene in ("sun", "wave", "vinyl", "stage"):
        palette = ("#ff7764", "#ff9674", "#eb566f")
    elif scene == "portal":
        palette = ("#ffe4ac", "#ffbb89", "#b9ebea")
    else:
        palette = ("#76ded5", "#acd4f8", "#94c7d7")
    glow = palette[int(r() * len(palette))]
    sky = {
        "sun": ("#173b48", "#d44c55"), "stage": ("#060811", "#503132"),
        "beacon": ("#18323f", "#acd2d6"), "aurora": ("#080e26", "#336278"),
        "portal": ("#07131b", "#284758"), "compass": ("#11213c", "#356c73"),
        "wave": ("#120e23", "#502339"), "vinyl": ("#110e24", "#943f50"),
    }
    top, horizon = sky[scene]
    layers = []

    def gradient(name, a, b):
        return (f'<linearGradient id="{name}" x2="0" y2="1">'
                f'<stop stop-color="{a}"/><stop offset="1" stop-color="{b}"/></linearGradient>')

    def path(d, fill, opacity=1):
        layers.append(f'<path d="{d}" fill="{fill}" opacity="{opacity}"/>')

    def light(x, y, radius, color="url(#halo)"):
        layers.append(f'<circle cx="{x}" cy="{y}" r="{radius}" fill="{color}"/>')

    def hills(y, amplitude, opacity):
        points = " ".join(f"{x},{int(y + amplitude * (r() - .5))}" for x in range(0, 601, 20))
        path(f"M{points} V600 H0Z", "#081521", opacity)

    path("M0 0H600V600H0Z", "url(#sky)")
    if scene in ("aurora", "compass", "wave", "vinyl"):
        for _ in range(80):
            light(int(r()*600), int(r()*350), round(.3 + r(), 1), "#cedbe9")
    if scene in ("sun", "beacon", "aurora"):
        x = int(260 + 80*r())
        if scene == "sun":
            light(x, 316, 204)
            light(x, 316, 73, "url(#sun)")
            path("M0 275L103 291 184 333 240 344H0ZM600 257L510 290 406 338 350 344H600Z", "#112132")
        elif scene == "aurora":
            layers.append('<g filter="url(#mist)">')
            for i in range(36):
                y = int(240 - 2*i + r()*35)
                path(f"M90 310 Q230 {y} 320 {y+24} T540 20 L540 140 Q410 320 318 {y+70} T90 310", glow, .045)
            layers.append("</g>")
            hills(320, 50, .48)
            for i in range(48):
                a = int(r()*600)
                size = int(15 + abs(300-a)*r()*.65)
                path(f"M{a-16} 347 l16 -{size} 16 {size}Z", "#071725")
        else:
            hills(283, 58, .21)
            hills(316, 42, .43)
            path("M0 348L174 329 230 303 275 299 335 277 394 310 477 324 600 348Z", "#11222a")
            path("M266 306L282 198H318L334 300Z", "url(#stone)")
            path("M267 199H333V207H267ZM272 175L300 150 328 175Z", "#07151f")
            path("M282 175H318V199H282Z", "#ffeabc")
            path("M300 185L600 89V214Z", "#fff3d4", .22)
            light(300, 185, 90, "url(#lamp)")
            light(300, 185, 9, "#fffef2")
        path("M0 342H600V600H0Z", "url(#sea)")
        for i in range(68):
            y = int(345 + 240*r())
            a = int(x + (r()-.5)*(y-260))
            path(f"M{a} {y}h{int(5+r()*52)}l-22 2Z", glow, round(.06 + r()*.39, 2))
    elif scene == "stage":
        path("M0 0H600V600H0Z", "#080913")
        spread = int(120 + r()*95)
        for i in range(12):
            path(f"M{280+i*3} 86L{300-spread+i*spread//6} 418H300Z", "#ffdfa8", .08)
        layers.append('<ellipse cx="300" cy="412" rx="184" ry="19" fill="#ffe3b8" filter="url(#mist)"/>')
        light(300, 85, 73, "url(#lamp)")
        for flip in ("", "translate(600) scale(-1 1)"):
            layers.append(f'<g transform="{flip}">')
            for i in range(5):
                path(f"M0 0H{202-27*i}Q128 226 76 304L140 480H0Z", "url(#velvet)")
            layers.append("</g>")
    elif scene == "portal":
        arch = "Q300 38 393 182" if r() > .5 else "H393"
        path(f"M207 386V182{arch}V386Z", "url(#sun)")
        door = int(270 + r()*90)
        path(f"M207 386V182L{door} 220V363Z", "#0b1d27")
        path(f"M207 386L{door} 363 393 386 600 600H0Z", "url(#floor)")
        light(door + 18, 278, 158, "url(#lamp)")
    elif scene == "compass":
        hills(280, 180, .42)
        hills(390, 90, .8)
        light(300, 280, 195)
        layers.append('<circle cx="300" cy="280" r="132" fill="none" stroke="#eddaac" stroke-width="3"/>')
        for angle in range(0, 360, 90):
            layers.append(f'<g transform="rotate({angle} 300 280)">')
            path("M300 113L339 245 300 280Z", "#ffefc8")
            path("M300 113L261 245 300 280Z", "#476270")
            layers.append("</g>")
    elif scene == "vinyl":
        light(300, 287, 224, "#0a0c18")
        for radius in range(72, 224, 6):
            layers.append(f'<circle cx="300" cy="287" r="{radius}" stroke="url(#sun)" stroke-opacity=".36" fill="none"/>')
        light(300, 287, 68, "url(#sun)")
        light(300, 287, 10, "#060c17")
    else:
        light(264, 290, 193)
        for x in range(0, 600, 4):
            height = int(3 + abs(math.sin(x/59))**4 * (22 + 135*r()))
            path(f"M{x} {290-height}h2v{height*2}h-2Z", "#ff998b" if x < 320 else "#a3cbfc")

    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 600 600" preserveAspectRatio="xMidYMid slice" width="{w}" height="{h}">'
        f'<defs>{gradient("sky", top, horizon)}{gradient("sea", "#305b65", "#070e1b")}'
        f'{gradient("sun", "#fff3c5", glow)}{gradient("stone", "#61747d", "#11202a")}'
        f'{gradient("floor", "#efdaa9", "#11232f")}{gradient("velvet", "#5a1924", "#0e090f")}'
        f'<radialGradient id="halo"><stop stop-color="{glow}"/><stop offset="1" stop-color="{glow}" stop-opacity="0"/></radialGradient>'
        '<radialGradient id="lamp"><stop stop-color="#fffce1"/><stop offset="1" stop-color="#ffcd91" stop-opacity="0"/></radialGradient>'
        '<radialGradient id="edge" r=".68"><stop offset=".46" stop-opacity="0"/><stop offset="1" stop-opacity=".68"/></radialGradient>'
        '<filter id="mist" x="-50%" y="-100%" width="200%" height="300%"><feGaussianBlur stdDeviation="12"/></filter></defs>'
        f'{"".join(layers)}<rect width="600" height="600" fill="url(#edge)"/></svg>\n'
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
