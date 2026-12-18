#!/usr/bin/env python3
"""Public JSON dogrulayici (yol haritasi 6.8): kendi kapi sunucunda CALISTIR.

    python3 scripts/public-json-check.py https://kapi.ornek.org
    python3 scripts/public-json-check.py https://kapi.ornek.org --expect closed
    python3 scripts/public-json-check.py https://kapi.ornek.org --origin https://site.ornek.org \
        --expectations beklenti.json

Yalniz /public/* uclarina tokensiz GET (ve bir yanlis-yontem POST) atar. Token, cerez ya da
Authorization gondermez, yonlendirme izlemez. https zorunludur (yalniz 127.0.0.1/localhost/::1 icin
http). Cikis kodu: 0 sorun yok, 1 sorun var, 2 kullanim hatasi. Belge: docs/PUBLIC-JSON.md.

Beklenti dosyasi (JSON, hepsi istege bagli):
  {"forbidden_strings": ["gizli sanatci", "ev-pc"],   # yanitta hic gecmemeli (buyuk/kucuk harfsiz)
   "allowed_types": ["listen"],                        # timeline'da yalniz bu turler
   "allow_device_names": false, "allow_usage": false}
"""

from __future__ import annotations

import argparse
import json
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

LOCAL_HOSTS = {"127.0.0.1", "localhost", "::1"}
MAX_BODY = 1 << 20

# Kod tabanindan (kapi-views public.rs projeksiyonu, spec/openapi PublicEvent) turetilen
# yasak alan adlari: hicbir derinlikte bulunmamali.
DENY_KEYS = {
    "device_id", "dedup_key", "hostname", "host", "device", "machine", "machine_id",
    "trakt_id", "tmdb_id", "imdb_id", "mbid", "release_mbid", "recording_mbid", "hardcover_id",
    "poster_path", "backdrop_path", "username", "user", "user_id", "account", "profile_url",
    "url", "token", "secret", "password", "api_key", "key", "raw", "payload", "synced_at",
    "cursor_state", "view", "view_id", "owner",
}
EVENT_KEYS = {"id", "kind", "type", "source", "title", "subtitle", "started_at", "duration_s",
              "meta", "device_name"}
EVENT_REQUIRED = {"id", "kind", "type", "source", "title", "subtitle", "started_at", "duration_s", "meta"}
META_KEYS = {"artist", "album", "type", "show", "season", "episode", "episode_title", "year",
             "genres", "rating", "rating_scale", "status", "game", "appid", "estimated"}
NOW_SLOTS = {
    "listening": {"title", "artist", "album", "since"},
    "watching": {"type", "show", "season", "episode", "episode_number", "title", "since",
                 "started_at", "expires_at"},
    "app": {"name", "since"},
    "game": {"name", "since"},
}
NOW_KEYS = set(NOW_SLOTS) | {"updated_at"}
KINDS = {"span", "instant"}
SOURCES = {"lastfm", "listenbrainz", "scrobble", "maloja", "koito", "trakt", "hardcover", "steam",
           "activitywatch", "superproductivity", "demo"}
ALWAYS_HIDDEN_TYPES = {"achievement"}  # public gorunum bunu asla gostermez


class Resp:
    def __init__(self, status: int, headers: dict[str, str], body: bytes):
        self.status = status
        self.headers = {k.lower(): v for k, v in headers.items()}
        self.body = body

    def json(self):
        return json.loads(self.body.decode("utf-8"))


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):  # noqa: D401
        return None


def real_fetch(method: str, url: str, headers: dict[str, str], timeout: float = 10.0) -> Resp:
    """Tek istek; yonlendirme yok, ortam vekili yok, govde ust siniri var."""
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), _NoRedirect())
    req = urllib.request.Request(url, method=method, headers=headers)
    try:
        with opener.open(req, timeout=timeout) as r:
            return Resp(r.status, dict(r.headers.items()), r.read(MAX_BODY + 1))
    except urllib.error.HTTPError as e:
        return Resp(e.code, dict(e.headers.items()), e.read(MAX_BODY + 1))


def validate_base(base: str) -> str:
    u = urllib.parse.urlsplit(base)
    if u.scheme not in ("http", "https") or not u.hostname:
        raise ValueError("adres http(s)://alan-adi biciminde olmali")
    if u.username or u.password or u.query or u.fragment or u.path not in ("", "/"):
        raise ValueError("adres yalniz sema+alan adi (+port) icermeli; yol, sorgu, kimlik yok")
    if u.scheme == "http" and u.hostname not in LOCAL_HOSTS:
        raise ValueError("http yalniz 127.0.0.1/localhost/::1 icin; gercek sunucu icin https kullan")
    return f"{u.scheme}://{u.netloc}"


class Checker:
    def __init__(self, base, fetch, origin=None, expect="open", expectations=None, sleep=time.sleep):
        self.base = base
        self.fetch = fetch
        self.origin = origin
        self.expect = expect
        self.exp = expectations or {}
        self.sleep = sleep
        self.problems: list[str] = []
        self.notes: list[str] = []
        self.bodies: list[bytes] = []

    def bad(self, msg: str) -> None:
        self.problems.append(msg)

    def get(self, path: str, origin: str | None = None) -> Resp | None:
        headers = {"Accept": "application/json", "User-Agent": "kapi-public-json-check"}
        if origin:
            headers["Origin"] = origin
        try:
            r = self.fetch("GET", self.base + path, headers)
        except Exception as e:  # ag/TLS hatasi
            self.bad(f"{path}: istek basarisiz ({type(e).__name__})")
            return None
        if len(r.body) > MAX_BODY:
            self.bad(f"{path}: yanit {MAX_BODY} bayttan buyuk")
            r.body = r.body[:MAX_BODY]
        self.bodies.append(r.body)
        return r

    # ---- ortak basliklar
    def check_headers(self, path: str, r: Resp, json_body: bool = True) -> None:
        h = r.headers
        if json_body and not h.get("content-type", "").lower().startswith("application/json"):
            self.bad(f"{path}: Content-Type application/json degil ({h.get('content-type')!r})")
        if h.get("cache-control", "").lower() != "no-store":
            self.bad(f"{path}: Cache-Control no-store degil ({h.get('cache-control')!r})")
        if h.get("x-content-type-options", "").lower() != "nosniff":
            self.bad(f"{path}: X-Content-Type-Options: nosniff yok")
        if h.get("referrer-policy", "").lower() != "no-referrer":
            self.bad(f"{path}: Referrer-Policy: no-referrer yok")
        if h.get("access-control-allow-credentials"):
            self.bad(f"{path}: Access-Control-Allow-Credentials gonderilmemeli")
        if "access-control-allow-private-network" in h:
            self.bad(f"{path}: Access-Control-Allow-Private-Network gonderilmemeli")

    def check_cors(self, path: str) -> None:
        r = self.get(path, origin=self.origin)
        if r is None:
            return
        acao = r.headers.get("access-control-allow-origin")
        if acao != self.origin:
            self.bad(f"{path}: izinli origin icin Access-Control-Allow-Origin={acao!r}, beklenen {self.origin!r}")
        if "origin" not in r.headers.get("vary", "").lower():
            self.bad(f"{path}: Vary: Origin yok")
        self.check_headers(path + " (CORS)", r)
        r2 = self.get(path, origin="https://izinsiz.example.invalid")
        if r2 is not None:
            a2 = r2.headers.get("access-control-allow-origin")
            if a2:
                self.bad(f"{path}: izinsiz origin icin Access-Control-Allow-Origin={a2!r}")

    # ---- govde taramasi
    def scan_keys(self, path: str, node, where: str = "$") -> None:
        if isinstance(node, dict):
            for k, v in node.items():
                if k.lower() in DENY_KEYS:
                    self.bad(f"{path}: yasak alan {where}.{k}")
                if k == "device_name" and not self.exp.get("allow_device_names", False):
                    self.bad(f"{path}: device_name var ama beklentide izinli degil ({where})")
                self.scan_keys(path, v, f"{where}.{k}")
        elif isinstance(node, list):
            for i, v in enumerate(node):
                self.scan_keys(path, v, f"{where}[{i}]")

    def scan_strings(self) -> None:
        needles = [s.lower() for s in self.exp.get("forbidden_strings", []) if s]
        blob = b"\n".join(self.bodies).decode("utf-8", "replace").lower()
        for n in needles:
            if n in blob:
                self.bad(f"yasakli metin yanitta gecti: {n!r}")

    # ---- sema
    def check_now(self, body) -> None:
        p = "/public/now"
        if not isinstance(body, dict):
            return self.bad(f"{p}: nesne degil")
        for k in body:
            if k not in NOW_KEYS:
                self.bad(f"{p}: beklenmeyen alan {k}")
        for k in NOW_KEYS:
            if k not in body:
                self.bad(f"{p}: eksik alan {k}")
        for slot, keys in NOW_SLOTS.items():
            v = body.get(slot)
            if v is None:
                continue
            if not isinstance(v, dict):
                self.bad(f"{p}: {slot} nesne/null degil")
                continue
            for k in v:
                if k not in keys:
                    self.bad(f"{p}: {slot} icinde beklenmeyen alan {k}")
        if "image_event" in body:
            self.bad(f"{p}: image_event public'te olmamali")

    def check_event(self, i: int, ev) -> None:
        p = f"/public/timeline items[{i}]"
        if not isinstance(ev, dict):
            return self.bad(f"{p}: nesne degil")
        for k in ev:
            if k not in EVENT_KEYS:
                self.bad(f"{p}: beklenmeyen alan {k}")
        for k in EVENT_REQUIRED - set(ev):
            self.bad(f"{p}: eksik alan {k}")
        if ev.get("kind") not in KINDS:
            self.bad(f"{p}: kind gecersiz")
        if ev.get("source") not in SOURCES:
            self.bad(f"{p}: source bilinmiyor ({ev.get('source')!r})")
        t = ev.get("type")
        if t in ALWAYS_HIDDEN_TYPES:
            self.bad(f"{p}: {t} olayi public'te asla gorunmemeli")
        allowed = self.exp.get("allowed_types")
        if allowed is not None and t not in allowed:
            self.bad(f"{p}: tur {t!r} beklenen turlerde degil")
        for k in ("id", "title", "started_at"):
            if k in ev and not isinstance(ev[k], str):
                self.bad(f"{p}: {k} metin degil")
        meta = ev.get("meta")
        if isinstance(meta, dict):
            for k in meta:
                if k not in META_KEYS:
                    self.bad(f"{p}: meta icinde beklenmeyen alan {k}")
        elif "meta" in ev:
            self.bad(f"{p}: meta nesne degil")

    # ---- senaryolar
    def run_closed(self) -> None:
        bodies = set()
        for path in ("/public/now", "/public/timeline?type=listen&limit=5", "/public/usage"):
            r = self.get(path)
            if r is None:
                continue
            if r.status != 404:
                self.bad(f"{path}: kapali beklenirken durum {r.status} (404 olmali)")
            self.check_headers(path, r)
            bodies.add(r.body)
            self.sleep(1.1)
        if len(bodies) > 1:
            self.bad("kapali yanitlari uc'tan uca farkli govde veriyor (kilit/kapali ayrimi sizabilir)")
        self.method_check()

    def method_check(self) -> None:
        try:
            r = self.fetch("POST", self.base + "/public/now",
                           {"Accept": "application/json", "User-Agent": "kapi-public-json-check"})
        except Exception as e:
            return self.bad(f"POST /public/now: istek basarisiz ({type(e).__name__})")
        if r.status != 405 or r.headers.get("allow", "").upper() != "GET":
            self.bad(f"POST /public/now: 405 + Allow: GET beklenirdi ({r.status}, {r.headers.get('allow')!r})")

    def run_open(self) -> None:
        r = self.get("/public/now")
        if r is not None:
            self.check_headers("/public/now", r)
            if r.status != 200:
                self.bad(f"/public/now: 200 beklenirdi, {r.status} (public gorunum acik mi?)")
            else:
                self.parse("/public/now", r, self.check_now)
        self.sleep(1.1)
        path = "/public/timeline?type=listen&limit=5"
        r = self.get(path)
        if r is not None:
            self.check_headers("/public/timeline", r)
            if r.status != 200:
                self.bad(f"/public/timeline: 200 beklenirdi, {r.status}")
            else:
                def tl(body):
                    if not isinstance(body, dict) or set(body) != {"items", "next_cursor"}:
                        return self.bad("/public/timeline: yalniz items + next_cursor beklenir")
                    if not isinstance(body["items"], list):
                        return self.bad("/public/timeline: items dizi degil")
                    for i, ev in enumerate(body["items"]):
                        self.check_event(i, ev)
                self.parse("/public/timeline", r, tl)
        self.sleep(1.1)
        r = self.get("/public/usage")
        if r is not None:
            self.check_headers("/public/usage", r)
            if r.status != 200:
                self.bad(f"/public/usage: 200 beklenirdi, {r.status}")
            else:
                def us(body):
                    if not isinstance(body, list):
                        return self.bad("/public/usage: dizi degil")
                    if body and not self.exp.get("allow_usage", False):
                        self.bad("/public/usage: bos beklenirdi (usage_kinds varsayilan kapali); "
                                 "bilerek actiysan beklentide allow_usage=true yaz")
                self.parse("/public/usage", r, us)
        if self.origin:
            for p in ("/public/now", "/public/timeline?type=listen&limit=1"):
                self.sleep(1.1)
                self.check_cors(p)
        self.method_check()
        self.scan_strings()

    def parse(self, path: str, r: Resp, schema_check) -> None:
        try:
            body = r.json()
        except ValueError:
            return self.bad(f"{path}: gecerli JSON degil")
        self.scan_keys(path, body)
        schema_check(body)

    def run(self) -> int:
        (self.run_closed if self.expect == "closed" else self.run_open)()
        if self.expect == "closed":
            self.scan_strings()
        return 1 if self.problems else 0


def main(argv=None, fetch=real_fetch, sleep=time.sleep, out=sys.stdout) -> int:
    ap = argparse.ArgumentParser(description="kapi public JSON dogrulayici")
    ap.add_argument("base", help="https://<alan-adi> (yol yok)")
    ap.add_argument("--expect", choices=("open", "closed"), default="open",
                    help="open: public acik (varsayilan); closed: varsayilan-kapali 404 davranisi")
    ap.add_argument("--origin", help="CORS allowlist'te olmasi beklenen site origin'i")
    ap.add_argument("--expectations", help="beklenti JSON dosyasi")
    ap.add_argument("--forbid", action="append", default=[], help="yanitta gecmemesi gereken metin")
    a = ap.parse_args(argv)
    try:
        base = validate_base(a.base)
        exp = {}
        if a.expectations:
            with open(a.expectations, encoding="utf-8") as f:
                exp = json.load(f)
            if not isinstance(exp, dict):
                raise ValueError("beklenti dosyasi JSON nesnesi olmali")
        exp.setdefault("forbidden_strings", [])
        exp["forbidden_strings"] = list(exp["forbidden_strings"]) + a.forbid
        if a.origin:
            validate_base(a.origin)
    except (ValueError, OSError) as e:
        print(f"kullanim hatasi: {e}", file=sys.stderr)
        return 2
    c = Checker(base, fetch, a.origin, a.expect, exp, sleep)
    code = c.run()
    for p in c.problems:
        print(f"SORUN: {p}", file=out)
    print("TAMAM: sorun bulunmadi" if code == 0 else f"{len(c.problems)} sorun bulundu", file=out)
    return code


if __name__ == "__main__":
    sys.exit(main())
