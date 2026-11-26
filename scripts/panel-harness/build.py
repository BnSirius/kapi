#!/usr/bin/env python3
"""Assemble the panel visual-check harness (synthetic data, fake /v1 API) into a target directory.

    python3 -I -S scripts/panel-harness/build.py OUT_DIR
    python3 -I -S -m http.server 18473 --bind 127.0.0.1 --directory OUT_DIR
    open http://127.0.0.1:18473/panel/?senaryo=owner#/senkron

The served pages never reach a real kapi: mock.js answers every /v1/* and /health request in the
browser. Scenarios: owner, uye, uye-ayriliyor, ayrildi, senkronsuz, hatalar, giris, kurulum (`?senaryo=`).
Extra queries: &gecikme=MS, &taban=uye (hatalar only), &export=429. See README.md.
"""
import os
import shutil
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(os.path.dirname(HERE))
TAG = '  <script src="/panel/mock/mock.js"></script>\n'


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    out = os.path.abspath(sys.argv[1])
    panel = os.path.join(out, "panel")
    if os.path.exists(panel):
        shutil.rmtree(panel)
    shutil.copytree(os.path.join(REPO, "panel"), panel, ignore=shutil.ignore_patterns("tests"))
    os.makedirs(os.path.join(panel, "mock"), exist_ok=True)
    shutil.copy(os.path.join(HERE, "mock.js"), os.path.join(panel, "mock", "mock.js"))
    index = os.path.join(panel, "index.html")
    with open(index, encoding="utf-8") as fh:
        html = fh.read()
    marker = '<script type="module"'
    if marker not in html:
        sys.exit("index.html: modül betiği bulunamadı")
    html = html.replace(marker, TAG.strip() + "\n  " + marker, 1)
    with open(index, "w", encoding="utf-8") as fh:
        fh.write(html)
    print("hazır:", out)


if __name__ == "__main__":
    main()
