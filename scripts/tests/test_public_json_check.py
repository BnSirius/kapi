"""public-json-check.py: sahte fetch + yapay veri; gercek ag yok."""

import importlib.util
import json
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parents[1] / "public-json-check.py"
spec = importlib.util.spec_from_file_location("public_json_check", SCRIPT)
chk = importlib.util.module_from_spec(spec)
spec.loader.exec_module(chk)

GOOD_H = {"content-type": "application/json", "cache-control": "no-store",
          "x-content-type-options": "nosniff", "referrer-policy": "no-referrer"}
NOW = {"listening": {"title": "T", "artist": "A", "album": None, "since": "2026-11-24T10:00:00Z"},
       "watching": None, "app": None, "game": None, "updated_at": "2026-11-24T10:00:00Z"}
EV = {"id": "x1", "kind": "instant", "type": "listen", "source": "lastfm", "title": "T",
      "subtitle": "A", "started_at": "2026-11-24T09:58:00Z", "duration_s": None,
      "meta": {"artist": "A", "album": "B"}}
TL = {"items": [EV], "next_cursor": None}


def make_fetch(now=NOW, tl=TL, usage=(), status=200, extra=None, origin="https://site.example.invalid"):
    calls = []

    def fetch(method, url, headers):
        calls.append((method, url))
        path = url.split("invalid", 1)[-1] if "invalid" in url else url
        if method == "POST":
            return chk.Resp(405, {**GOOD_H, "allow": "GET"}, b'{"detail":"x"}')
        if status == 404:
            return chk.Resp(404, GOOD_H, b'{"detail":"bulunamadi","code":"NOT_FOUND"}')
        h = dict(GOOD_H)
        if headers.get("Origin") == origin:
            h.update({"access-control-allow-origin": origin, "vary": "Origin"})
        h.update(extra or {})
        body = tl if "/public/timeline" in url else list(usage) if "/public/usage" in url else now
        return chk.Resp(200, h, json.dumps(body).encode())

    fetch.calls = calls
    return fetch


def run(fetch, *args):
    class Out:
        text = ""

        def write(self, s):
            self.text += s

    o = Out()
    code = chk.main(["https://kapi.example.invalid", *args], fetch=fetch, sleep=lambda s: None, out=o)
    return code, o.text


def test_clean_open_passes():
    code, out = run(make_fetch(), "--origin", "https://site.example.invalid")
    assert code == 0, out


def test_closed_behaviour_passes_and_open_fails_on_404():
    assert run(make_fetch(status=404), "--expect", "closed")[0] == 0
    code, out = run(make_fetch(status=404))
    assert code == 1 and "200 beklenirdi" in out


def test_closed_but_open_is_flagged():
    code, out = run(make_fetch(), "--expect", "closed")
    assert code == 1 and "404 olmali" in out


@pytest.mark.parametrize("field", ["device_id", "dedup_key", "hostname"])
def test_denied_field_flagged(field):
    ev = {**EV, field: "zzz"}
    code, out = run(make_fetch(tl={"items": [ev], "next_cursor": None}))
    assert code == 1 and field in out


def test_private_meta_and_achievement_flagged():
    ev = {**EV, "type": "achievement", "meta": {"artist": "A", "mbid": "m", "extra": 1}}
    code, out = run(make_fetch(tl={"items": [ev], "next_cursor": None}))
    assert code == 1 and "mbid" in out and "extra" in out and "achievement" in out


def test_device_name_needs_expectation(tmp_path):
    tl = {"items": [{**EV, "device_name": "pc"}], "next_cursor": None}
    assert run(make_fetch(tl=tl))[0] == 1
    f = tmp_path / "e.json"
    f.write_text(json.dumps({"allow_device_names": True}))
    assert run(make_fetch(tl=tl), "--expectations", str(f))[0] == 0


def test_forbidden_string_and_allowed_types(tmp_path):
    f = tmp_path / "e.json"
    f.write_text(json.dumps({"forbidden_strings": ["gizli"], "allowed_types": ["watch"]}))
    tl = {"items": [{**EV, "title": "Gizli Sarki"}], "next_cursor": None}
    code, out = run(make_fetch(tl=tl), "--expectations", str(f))
    assert code == 1 and "yasakli metin" in out and "beklenen turlerde degil" in out


def test_headers_checked():
    code, out = run(make_fetch(extra={"cache-control": "public, max-age=60",
                                      "access-control-allow-credentials": "true"}))
    assert code == 1 and "no-store" in out and "Allow-Credentials" in out


def test_cors_wildcard_and_missing():
    code, out = run(make_fetch(extra={"access-control-allow-origin": "*"}), "--origin", "https://site.example.invalid")
    assert code == 1 and "Access-Control-Allow-Origin" in out


def test_usage_nonempty_flagged_without_expectation():
    code, out = run(make_fetch(usage=[{"name": "app", "seconds": 3}]))
    assert code == 1 and "usage" in out


def test_unexpected_now_fields():
    code, out = run(make_fetch(now={**NOW, "image_event": "e"}))
    assert code == 1 and "image_event" in out


@pytest.mark.parametrize("base", ["http://kapi.example.com", "ftp://x", "https://u:p@x.example.com",
                                  "https://x.example.com/v1", "kapi.example.com"])
def test_refuses_bad_base(base):
    fetch = make_fetch()
    assert chk.main([base], fetch=fetch, sleep=lambda s: None) == 2
    assert fetch.calls == []


def test_http_allowed_for_localhost_only():
    assert chk.validate_base("http://127.0.0.1:8765") == "http://127.0.0.1:8765"
    assert chk.validate_base("http://localhost:8765/") == "http://localhost:8765"
    with pytest.raises(ValueError):
        chk.validate_base("http://192.168.1.5")


def test_bad_json_and_fetch_error():
    def broken(method, url, headers):
        if method == "POST":
            raise OSError("x")
        return chk.Resp(200, GOOD_H, b"<html>")

    code, out = run(broken)
    assert code == 1 and "gecerli JSON" in out and "istek basarisiz" in out
