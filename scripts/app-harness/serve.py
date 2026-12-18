#!/usr/bin/env python3
"""Tiny static server for the app harness (stdlib only, 127.0.0.1 only, serves only OUT_DIR).

    python3 -I -S scripts/app-harness/serve.py OUT_DIR [--port 18474] [--no-csp]

* /v1/image/events/*, /v1/image/discover/*  -> image/svg+xml (build.py'nin yapay görselleri)
* /app/giris          -> sunucunun kendi giriş sayfasının yerine küçük bir yer tutucu
* /app/<uzantısız>    -> app/index.html (SPA geri düşüşü); uzantılı eksik dosya 404
* /panel/            -> yapay panel düzeneği (build.py panel-harness'i de kurar; varsayılan senaryo owner)
* /app/ yanıtlarına sunucudaki CSP/güvenlik başlıkları eklenir (satır içi betik/stil, data: görsel vb.
  ihlalleri tarayıcıda görünür olsun diye); --no-csp ile kapatılır.
Başka hiçbir yere istek atmaz; /v1/* API çağrılarını tarayıcıdaki mock.js cevaplar.
"""
import argparse
import mimetypes
import os
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import unquote, urlsplit

CSP = (
    "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; font-src 'self'; "
    "connect-src 'self'; manifest-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'"
)
TYPES = {
    ".html": "text/html; charset=utf-8", ".js": "text/javascript; charset=utf-8", ".css": "text/css; charset=utf-8",
    ".json": "application/json", ".svg": "image/svg+xml", ".woff2": "font/woff2", ".woff": "font/woff",
    ".png": "image/png", ".ico": "image/vnd.microsoft.icon", ".txt": "text/plain; charset=utf-8",
}
LOGIN_STUB = (
    '<!doctype html><html lang="tr"><meta charset="utf-8"><title>giriş (harness)</title>'
    '<body style="font-family:sans-serif;background:#07080b;color:#eef0f5;padding:3rem">'
    "<h1>Giriş sayfası (yer tutucu)</h1><p>Gerçek sunucuda burası token girişidir. "
    '<a style="color:#2dd4bf" href="/app/">Uygulamaya dön</a></p></body></html>'
).encode()


def make_handler(root, csp):
    class Handler(BaseHTTPRequestHandler):
        server_version = "kapi-app-harness"

        def log_message(self, fmt, *args):  # sessiz
            return

        def _send(self, status, body, ctype, head_only=False, app=False):
            self.send_response(status)
            self.send_header("Content-Type", ctype)
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", "no-store")
            self.send_header("X-Content-Type-Options", "nosniff")
            if app and csp:
                self.send_header("Content-Security-Policy", CSP)
            self.end_headers()
            if not head_only:
                self.wfile.write(body)

        def _file(self, rel, head_only, app):
            full = os.path.realpath(os.path.join(root, rel))
            if not (full == root or full.startswith(root + os.sep)) or not os.path.isfile(full):
                return False
            ext = os.path.splitext(full)[1].lower()
            ctype = TYPES.get(ext) or mimetypes.guess_type(full)[0] or "application/octet-stream"
            if rel.startswith(("v1/image/events/", "v1/image/discover/")):
                ctype = "image/svg+xml"
            with open(full, "rb") as fh:
                self._send(200, fh.read(), ctype, head_only, app)
            return True

        def _handle(self, head_only):
            path = unquote(urlsplit(self.path).path)
            if "\\" in path or "\0" in path or ".." in path.split("/"):
                return self._send(404, b"yok", "text/plain; charset=utf-8", head_only)
            if path in ("", "/"):
                self.send_response(302)
                self.send_header("Location", "/app/")
                self.end_headers()
                return
            if path == "/app/giris":
                return self._send(200, LOGIN_STUB, TYPES[".html"], head_only, True)
            rel = path.lstrip("/")
            if path.startswith(("/v1/image/events/", "/v1/image/discover/")):
                if self._file(rel, head_only, False):
                    return
                return self._send(404, b"yok", "text/plain; charset=utf-8", head_only)
            if path == "/app" or path.startswith("/app/"):
                if path in ("/app", "/app/"):
                    rel = "app/index.html"
                if self._file(rel, head_only, True):
                    return
                if "." not in path.rsplit("/", 1)[-1] and self._file("app/index.html", head_only, True):
                    return
            if path == "/panel" or path.startswith("/panel/"):
                # build.py'nin kopyaladığı yapay panel düzeneği (mock.js /v1 ve /health'i tarayıcıda cevaplar).
                if path in ("/panel", "/panel/"):
                    rel = "panel/index.html"
                if self._file(rel, head_only, False):
                    return
            return self._send(404, b"yok", "text/plain; charset=utf-8", head_only)

        def do_GET(self):
            self._handle(False)

        def do_HEAD(self):
            self._handle(True)

    return Handler


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("out_dir")
    ap.add_argument("--port", type=int, default=18474)
    ap.add_argument("--no-csp", action="store_true")
    args = ap.parse_args()
    root = os.path.realpath(args.out_dir)
    if not os.path.isdir(os.path.join(root, "app")):
        sys.exit("OUT_DIR/app yok; önce build.py çalıştır")
    server = ThreadingHTTPServer(("127.0.0.1", args.port), make_handler(root, not args.no_csp))
    print(f"http://127.0.0.1:{args.port}/app/?senaryo=dolu  (Ctrl+C ile dur)")
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()
