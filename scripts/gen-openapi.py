#!/usr/bin/env python3
"""Generator for spec/openapi/kapi.json (P.1). Edit this, then run: python3 -I -S scripts/gen-openapi.py spec/openapi/kapi.json"""
import json
import sys

OUT = sys.argv[1]


def ref(n):
    return {"$ref": f"#/components/schemas/{n}"}


def obj(props, req=None, closed=True, **kw):
    s = {"type": "object", "properties": props}
    if req is None:
        req = [k for k, v in props.items() if not (isinstance(v, dict) and v.get("x-opt"))]
    clean = {}
    for k, v in props.items():
        if isinstance(v, dict) and "x-opt" in v:
            v = {a: b for a, b in v.items() if a != "x-opt"}
        clean[k] = v
    s["properties"] = clean
    if req:
        s["required"] = sorted(req)
    if closed:
        s["additionalProperties"] = False
    s.update(kw)
    return s


def opt(s):
    s = dict(s)
    s["x-opt"] = True
    return s


def arr(items, **kw):
    return {"type": "array", "items": items, **kw}


def nul(t):
    """nullable simple type or ref"""
    if isinstance(t, str):
        return {"type": [t, "null"]}
    return {"anyOf": [t, {"type": "null"}]}


STR = {"type": "string"}
INT = {"type": "integer"}
NUM = {"type": "number"}
BOOL = {"type": "boolean"}
TS = ref("Timestamp")
TSM = ref("TimestampMicros")

schemas = {}
schemas["Error"] = obj(
    {"detail": STR, "code": STR, "reason": opt({"type": "string", "pattern": "^[a-z0-9_]{1,64}$"})},
    description="Ortak hata gövdesi (P.2). `detail` sabit Türkçe metindir; `code` her hatada bulunan kararlı makine kodudur (katalog: spec/openapi/error-codes.json). `reason` yalnız `PUT /v1/sources/{name}` `400 FIELD_INVALID` yanıtında, ayarın neden reddedildiği biliniyorsa bulunur (kararlı snake_case kod; bu durumda `detail` de o nedenin sabit Türkçe metnidir, kullanıcı girdisi içermez).",
)
schemas["LbError"] = obj(
    {"code": INT, "error": STR},
    description="ListenBrainz uyumlu uçların (`/apis/listenbrainz/`) hata gövdesi: `code` HTTP durumunun kendisidir.",
)
schemas["SyncReject"] = obj(
    {"detail": STR, "code": STR, "expected_seq": opt(INT), "expected_revision": opt(INT)},
    description="HTTPS senkron alıcısının (`/v1/sync/packets|control|keys`, `GET /v1/sync/heads|control/{revision}|keys`) hata gövdesi. `detail` duruma göre sabit metin, `code` sabit büyük harfli koddur; imza doğrulanmadan önceki her ret `401 SYNC_AUTH` (V11). `expected_seq`/`expected_revision` yalnız GAP/WAIT_CONTROL'de bulunur.",
)
schemas["Timestamp"] = {
    "type": "string",
    "pattern": r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d{6})?Z$",
    "description": "Biçim: mikrosaniye yalnız sıfırdan farklıysa yazılır, `Z` ile biter.",
}
schemas["TimestampMicros"] = {
    "type": "string",
    "pattern": r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{6}Z$",
    "description": "Depolama biçimi: her zaman 6 hane mikrosaniye, `Z`.",
}
schemas["TimestampOffset"] = {
    "type": "string",
    "pattern": r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d{6})?\+00:00$",
    "description": "`datetime.isoformat()` biçimi (`+00:00`); yalnız `GET /v1/tokens`.",
}
schemas["EventType"] = {"type": "string", "enum": ["listen", "watch", "read", "game", "achievement", "rating", "work"]}
schemas["EventSource"] = {
    "type": "string",
    "enum": ["lastfm", "listenbrainz", "scrobble", "maloja", "koito", "trakt", "hardcover", "steam", "activitywatch", "superproductivity", "demo"],
}
schemas["Event"] = obj(
    {
        "id": STR,
        "kind": {"type": "string", "enum": ["span", "instant"]},
        "type": ref("EventType"),
        "source": ref("EventSource"),
        "device_id": STR,
        "dedup_key": STR,
        "title": STR,
        "subtitle": nul("string"),
        "started_at": TS,
        "duration_s": nul("integer"),
        "meta": {"type": "object", "additionalProperties": True},
        "device_name": opt(STR),
    },
    description="Zaman çizelgesi olayı. `device_name` yalnız görünüm `show_device_names` veriyorsa vardır.",
)
schemas["Listening"] = obj({"title": STR, "artist": STR, "album": nul("string"), "since": TS})
schemas["Watching"] = obj(
    {
        "title": STR,
        "episode": nul("string"),
        "since": TS,
        "type": {"type": ["string", "null"], "enum": ["movie", "episode", None]},
        "show": nul("string"),
        "season": nul("integer"),
        "episode_number": nul("integer"),
        "started_at": nul(TS),
        "expires_at": nul(TS),
    }
)
schemas["NowApp"] = obj({"name": STR, "since": TS})
schemas["NowGame"] = obj({"name": STR, "since": TS})
schemas["NowState"] = obj(
    {
        "listening": nul(ref("Listening")),
        "watching": nul(ref("Watching")),
        "app": nul(ref("NowApp")),
        "game": nul(ref("NowGame")),
        "updated_at": TS,
    },
    description="Görünümde olmayan veya gizleme kuralıyla eşleşen slotlar `null`.",
)
# `/v1/now` only: the same slots plus the optional `image_event` (a `/v1/image/events/{id}` id).
_IMG = opt({"type": "string", "description": "Görünümün izin verdiği, slotla eşleşen en yeni olayın kimliği (`/v1/image/events/{id}`); eşleşen yoksa alan yoktur."})
for _name, _base in (("Listening", "ListeningImage"), ("Watching", "WatchingImage"), ("NowGame", "NowGameImage")):
    schemas[_base] = obj({**schemas[_name]["properties"], "image_event": _IMG}, req=schemas[_name].get("required", []))
schemas["NowStateImages"] = obj(
    {
        "listening": nul(ref("ListeningImage")),
        "watching": nul(ref("WatchingImage")),
        "app": nul(ref("NowApp")),
        "game": nul(ref("NowGameImage")),
        "updated_at": TS,
    },
    description="`NowState` + `image_event` (yalnız `GET /v1/now`; `/public/now`, `/v1/panel/overview` ve SSE `NowState` kalır).",
)
schemas["TimelinePage"] = obj({"items": arr(ref("Event")), "next_cursor": nul("string")})
schemas["PublicEvent"] = obj(
    {
        "id": STR,
        "kind": {"type": "string", "enum": ["span", "instant"]},
        "type": ref("EventType"),
        "source": ref("EventSource"),
        "title": STR,
        "subtitle": nul("string"),
        "started_at": TS,
        "duration_s": nul("integer"),
        "meta": obj(
            {
                "artist": opt(STR),
                "album": opt(STR),
                "type": opt(STR),
                "show": opt(STR),
                "season": opt(INT),
                "episode": opt(INT),
                "episode_title": opt(STR),
                "year": opt(INT),
                "genres": opt(arr(STR)),
                "rating": opt(INT),
                "rating_scale": opt(INT),
                "status": opt(STR),
                "game": opt(STR),
                "appid": opt(INT),
                "estimated": opt(BOOL),
            },
            description="Yalnız görüntülemeye gereken, olay türüne göre beyaz listeden süzülmüş alanlar (kapi-views `public.rs`); hesap/kullanıcı adı, profil URL'si, sağlayıcı/iç kimlikler ve ham yük yoktur.",
        ),
        "device_name": opt(STR),
    },
    description="Public zaman çizelgesi olayı: `Event`'in beyaz liste projeksiyonu. `device_id` ve `dedup_key` public yanıtta hiç yoktur; `meta` olay türüne göre süzülür. `id` görsel ucu için kalır. `device_name` yalnız public görünüm `show_device_names` veriyorsa vardır.",
)
schemas["PublicTimelinePage"] = obj({"items": arr(ref("PublicEvent")), "next_cursor": nul("string")})
schemas["UsageTotal"] = obj({"kind": {"type": "string", "enum": ["app", "domain"]}, "name": STR, "seconds": INT, "device_name": opt(STR)})
schemas["UsageHourRow"] = obj(
    {"hour": TSM, "kind": {"type": "string", "enum": ["app", "domain"]}, "name": STR, "seconds": INT, "device_name": opt(STR)}
)
schemas["Overview"] = obj(
    {
        "status": ref("Status"),
        "now": ref("NowState"),
        "today": obj({"apps": arr(ref("UsageTotal")), "domains": arr(ref("UsageTotal"))}),
    }
)
schemas["WatcherStatus"] = obj({"ok": BOOL, "last_seen": nul(TS)})
schemas["SourceStatus"] = obj(
    {
        "name": STR,
        "enabled": BOOL,
        "state": {"type": "string", "enum": ["off", "ok", "degraded", "unreachable", "error"]},
        "reason": nul("string"),
        "watchers": {"type": "object", "additionalProperties": ref("WatcherStatus")},
        "last_sync": nul(TS),
        "handover": opt(
            nul(obj({"source": STR, "last_event_at": TS}, description="Diğer müzik kaynakları içinde son dinlemesi en yeni olan kaynak ve o dinlemenin zamanı; hiçbirinde dinleme yoksa `null`."))
        ),
    },
    req=["name", "enabled", "state"],
    description="Sunucu rolünde yerel toplayıcılar için yalnız `{name, enabled:false, state:'off', reason:'server_role'}` döner (watchers/last_sync/handover yok). `handover` yalnız toplayıcı kaynakların durumunda bulunur; müzik kaynaklarında (lastfm, listenbrainz, scrobble, maloja, koito) nesne ya da `null`, müzik dışı kaynaklarda her zaman `null`.",
)
schemas["Status"] = obj(
    {
        "kapi": obj({"locked": BOOL, "paused": BOOL, "paused_until": nul(TSM), "version": STR}),
        "sources": {"type": "object", "additionalProperties": ref("SourceStatus")},
    },
    description="Owner olmayan görünümde `sources` boş nesnedir.",
)
schemas["PauseBody"] = obj({"minutes": {"type": ["integer", "null"], "minimum": 1, "maximum": 1440}}, description="`minutes` zorunlu; `null` = ben açana kadar.")
schemas["PasswordBody"] = obj({"password": STR})
schemas["IdentityBody"] = obj({"nonce": {"type": "string", "minLength": 43, "maxLength": 43, "pattern": "^[A-Za-z0-9_-]+$"}})
schemas["IdentityProof"] = obj({"proof": STR})
schemas["Health"] = obj({"status": {"type": "string", "const": "ok"}})
schemas["TokenInfo"] = obj(
    {
        "id": STR,
        "name": STR,
        "scopes": arr({"type": "string", "enum": ["admin", "read", "control", "scrobble.write"]}),
        "view": STR,
        "created_at": ref("TimestampOffset"),
        "last_used_at": nul(ref("TimestampOffset")),
        "revoked_at": nul(ref("TimestampOffset")),
    }
)
schemas["TokenBody"] = obj(
    {"name": STR, "scopes": arr({"type": "string", "enum": ["admin", "read", "control", "scrobble.write"]}), "view": opt(STR)},
    req=["name", "scopes"],
    description="`scrobble.write` yalnız tek başına verilebilir. `view` varsayılan `owner`.",
)
schemas["TokenCreated"] = obj({"token": STR, "id": STR, "name": STR, "view": STR}, description="Düz token yalnız bu yanıtta vardır.")
schemas["Rule"] = obj({"field": STR, "value": STR})
schemas["RuleBody"] = obj({"field": {"type": "string", "enum": ["artist", "title", "show", "app", "domain", "game"]}, "value": STR})
schemas["ViewRuleBody"] = obj({"field": STR, "value": {"type": "string", "maxLength": 500}})
schemas["View"] = obj(
    {
        "id": STR,
        "name": STR,
        "event_types": arr(ref("EventType")),
        "now_slots": arr({"type": "string", "enum": ["listening", "watching", "app", "game"]}),
        "usage_kinds": arr({"type": "string", "enum": ["app", "domain"]}),
        "show_device_names": BOOL,
        "enabled": BOOL,
        "builtin": BOOL,
        "rules": arr(ref("Rule")),
    }
)
schemas["CreateViewBody"] = obj(
    {
        "name": STR,
        "event_types": opt(arr(ref("EventType"))),
        "now_slots": opt(arr({"type": "string", "enum": ["listening", "watching", "app", "game"]})),
        "usage_kinds": opt(arr({"type": "string", "enum": ["app", "domain"]})),
        "show_device_names": opt(BOOL),
    },
    req=["name"],
)
schemas["UpdateViewBody"] = obj(
    {
        "name": STR,
        "event_types": arr(ref("EventType")),
        "now_slots": arr({"type": "string", "enum": ["listening", "watching", "app", "game"]}),
        "usage_kinds": arr({"type": "string", "enum": ["app", "domain"]}),
        "enabled": opt(nul("boolean")),
        "show_device_names": opt(BOOL),
    },
    req=["name", "event_types", "now_slots", "usage_kinds"],
)
schemas["ViewRule"] = obj({"field": STR, "value": STR}, description="`value` normalize edilmiş (NFKC, casefold) halidir.")
schemas["Device"] = obj({"id": STR, "name": STR})
schemas["DeviceBody"] = obj({"name": STR})
TZNAME = {"type": "string", "minLength": 1, "maxLength": 64, "description": "Dönem sınırlarının hesaplandığı IANA saat dilimi (`?tz=` ya da kasa ayarı; varsayılan `UTC`). `start`/`end` UTC anlarıdır."}
schemas["Empty"] = obj({}, description="Boş JSON nesnesi.")

# --- settings (P.4)
schemas["Settings"] = obj({"timezone": TZNAME}, description="Kasa ayarları. `timezone` cihaza/kasaya yereldir, senkronlanmaz.")
schemas["SettingsBody"] = obj({"timezone": {"type": "string", "minLength": 1, "maxLength": 64, "description": "IANA adı (`Europe/Istanbul`, `UTC`…). Sunucunun saat dilimi veritabanında yoksa `400 TIMEZONE_INVALID`."}})

# --- media
schemas["MediaResultCounts"] = obj(
    {
        "ready": {"type": "integer", "minimum": 0, "description": "Hazır ve kapaklı/afişli (görsel var ya da görsel vekili alabilir)."},
        "ready_no_cover": {"type": "integer", "minimum": 0, "description": "Hazır ama kapaksız."},
        "not_found": {"type": "integer", "minimum": 0, "description": "Sağlayıcıda eşleşme yok (7 gün sonra yeniden denenir)."},
        "unavailable": {"type": "object", "additionalProperties": {"type": "integer", "minimum": 0}, "description": "Alınamayanlar, sabit neden koduna göre (`unsafe_url`, `upstream_error`...); 15 dk sonra yeniden denenir."},
    },
    description="Arka plan turlarının sonuç dağılımı.",
)
schemas["MediaAutoStatus"] = obj(
    {
        "last_round_at": {"type": ["number", "null"], "description": "Son arka plan turunun unix zamanı (sn); hiç çalışmadıysa `null`."},
        "last_round_processed": {"type": "integer", "minimum": 0, "description": "Son turda cache'e yazılan kayıt sayısı."},
        "total_processed": {"type": "integer", "minimum": 0, "description": "Bugüne kadar yazılan kayıt sayısı."},
        "last_error": {"type": ["string", "null"], "description": "Son turun sabit hata kodu (`rate_limited`, `upstream_error`, `commit_failed`...); temiz bittiyse `null`."},
        "last_results": ref("MediaResultCounts"),
        "total_results": ref("MediaResultCounts"),
        "last_rejected_host": {"type": ["string", "null"], "description": "Son `unsafe_url` sonucunda reddedilen yönlendirme hedefinin YALNIZ host adı (yol/sorgu yok); teşhis içindir."},
        "last_limited": {"oneOf": [obj({"host": STR, "status": nul("string"), "wait_seconds": {"type": "integer", "minimum": 0}, "at": {"type": "number"}}), {"type": "null"}], "description": "Son sağlayıcı hız sınırı: YALNIZ host adı, durum (`429`, `503`, `lastfm_29`), bekleme saniyesi ve zaman; içerik yok."},
    },
    description="Arka plan otomatik zenginleştirmenin durumu (kasa ayarı `media.auto`; dışa aktarılmaz, senkronlanmaz).",
)
schemas["MediaConfig"] = obj(
    {
        "tmdb_enabled": BOOL,
        "music_enabled": BOOL,
        "user_agent": STR,
        "default_user_agent": {"type": "string", "description": "`user_agent` boşken MusicBrainz'e giden varsayılan: `kapi/<sürüm> (https://github.com/BnSirius/kapi)`."},
        "tmdb_token_set": BOOL,
        "artist_image_supported": BOOL,
        "auto_enabled": {"type": "boolean", "description": "Arka plan otomatik zenginleştirme açık mı (varsayılan açık). Yalnız ilgili sağlayıcı açıkken (TMDB için token da kayıtlıyken) çalışır."},
        "auto": ref("MediaAutoStatus"),
    }
)
schemas["MediaConfigBody"] = obj(
    {
        "tmdb_enabled": opt(BOOL),
        "music_enabled": opt(BOOL),
        "user_agent": opt({"type": "string", "maxLength": 256}),
        "tmdb_token": opt({"type": ["string", "null"], "maxLength": 4096}),
        "auto_enabled": opt({"type": "boolean", "description": "Arka plan otomatik zenginleştirme. Eksikse mevcut seçim korunur (diğer alanlardan farkı)."}),
    },
    req=[],
    description="Eksik bool alan `false`, eksik `user_agent` boş metindir (kısmi güncelleme DEĞİL, tam yazım); tek istisna `auto_enabled`: eksikse mevcut değer korunur.",
)
schemas["MediaMetadata"] = obj(
    {
        "status": {"type": "string", "enum": ["ready", "not_found", "unavailable"]},
        "provider": {"type": "string", "enum": ["tmdb", "musicbrainz"]},
        "kind": opt({"type": "string", "description": "tmdb: `movie|show|season|episode`; musicbrainz: `music`."}),
        "genres": opt(arr(STR)),
        "duration_s": opt(nul("integer")),
        "duration_scope": opt({"type": "string", "description": "`movie|season|episode|typical_episode` (yalnız tmdb)."}),
        "attribution": opt({"type": "string", "description": "TMDB atıf metni (yalnız tmdb `ready`)."}),
        "poster_path": opt({"type": "string", "description": "`/<alnum>.jpg|png`; görsel vekilinin (`/v1/image/events/{id}`) kaynağı."}),
        "image_kind": opt({"type": "string", "enum": ["poster", "album_cover"]}),
        "image_scope": opt(STR),
        "image_provider": opt({"type": "string", "const": "coverartarchive"}),
        "cover_source": opt({"type": "string", "enum": ["coverartarchive", "lastfm"], "description": "Albüm kapağının kaynağı (yalnız musicbrainz `ready`, kapak bulunduysa). Görsel vekili buna göre referans türetir; yoksa `release_mbid` (Cover Art Archive) varsayılır."}),
        "lastfm_image": opt({"type": "string", "description": "`cover_source=lastfm` iken Last.fm albüm kapağı dosya adı: `<32 küçük hex>.(jpg|png|gif|webp)` (yer tutucu yıldız asla)."}),
        "release_mbid": opt(STR),
        "artist_image": opt({"type": "null"}),
        "artist_image_reason": opt(STR),
        "lastfm": opt({"type": "boolean", "description": "Yalnız kapaksız müzik kaydı: kayıt anında Last.fm anahtarı vardı mı. `false` iken anahtar eklenince kayıt bir kez yeniden açılır."}),
        "rejected_host": opt({"type": "string", "description": "Yalnız `unavailable` + `unsafe_url` (yalnız sahip görünümü): reddedilen yönlendirme hedefinin host adı; yol/sorgu yok."}),
        "limited_host": opt({"type": "string", "description": "Yalnız `unavailable` + `rate_limited`: hız sınırı veren hostun adı (yalnız host)."}),
        "limited_status": opt({"type": "string", "enum": ["429", "503", "lastfm_29"], "description": "Yalnız `rate_limited`: hız sınırının durumu."}),
        "retry_in": opt({"type": "integer", "minimum": 0, "description": "Yalnız `unavailable`: yeniden denenebilmesine kalan yaklaşık saniye (önbellekten gelen kayıtta önbellek süresine göre)."}),
        "cached": opt({"type": "boolean", "description": "Yalnız `unavailable`: sonuç önbellekten gösterildi, yeni istek gönderilmedi."}),
        "reason": opt({"type": "string", "description": "Yalnız `unavailable`: sabit neden kodu (`invalid_response`, `rate_limited`, `unsafe_url`...)."}),
        "image": opt(obj({"url": STR, "content_type": STR, "width": nul("integer"), "height": nul("integer")})),
    },
    req=["status", "provider"],
    description="Önbellek meta verisi: kapi-sources `media.rs` kaydıdır, sağlayıcı yanıtı AYNEN geçmez (yalnız bu alanlar). `image` yalnız önbellekte görsel varsa API tarafından eklenir. Test: `kapi-sources/tests/media.rs::produced_records_satisfy_the_documented_schemas`.",
)
schemas["MediaTestResult"] = obj({"ok": BOOL, "reason": opt(STR)})

# --- sources
def backfill_mode(*modes, desc):
    return opt({"type": "string", "enum": ["none", *modes], "default": "none", "description": desc})


def backfill_days(maximum):
    return opt(
        {
            "type": "integer",
            "minimum": 0,
            "maximum": maximum,
            "default": 0,
            "description": f"Yalnız `backfill_on_first_enable: days` iken anlamlı (1-{maximum}; eksik/0 `400`). Başka kipte gönderilirse `0`a sıfırlanır.",
        }
    )


_BF_ONCE = "Tek kullanımlık geçmiş çekme isteği; ilk etkinleştirmede (ya da kimlik değişince / etkinken yeniden istenince) uygulanıp `none`a döner. "
BF_MUSIC = {
    "backfill_on_first_enable": backfill_mode(
        "days", "all", "previous_source",
        desc=_BF_ONCE + "`days`: son N gün; `all`: kaynağın verebildiği en eski noktadan; `previous_source`: diğer müzik kaynaklarının son dinlemesinden sonrası (önceki dinleme yoksa `400`).",
    ),
    "backfill_days": backfill_days(36500),
}
REPLACE = {
    "replace_music_source": opt(
        {
            "type": "boolean",
            "enum": [True],
            "description": "İstek bayrağı, ayar olarak saklanmaz. `true` iken etkin başka bir müzik kaynağı aynı işlemde kapatılır (verisi silinmez); bayrak yoksa o durumda `400`. Yalnız müzik kaynaklarında; başka değer ya da müzik dışı kaynak `400`.",
        }
    )
}
SETTINGS = {
    "ActivityWatchSettings": obj(
        {
            "enabled": opt(BOOL),
            "base_url": opt(STR),
            "hostname": opt(nul("string")),
            "poll_seconds": opt({"type": "integer", "minimum": 2, "maximum": 60}),
            "hyprland_listener": opt(BOOL),
            "browser_apps": opt(arr(STR)),
            "backfill_on_first_enable": backfill_mode("days", "all", desc=_BF_ONCE + "`days`: son N gün; `all`: en eski ActivityWatch kovasının `created` saatinden (yoksa son 365 gün; `previous_source` yok)."),
            "backfill_days": backfill_days(90),
        },
        req=[],
    ),
    "LastFmSettings": obj(
        {
            "enabled": opt(BOOL),
            "username": opt({"type": "string", "maxLength": 15}),
            "api_key": opt({"type": "string", "writeOnly": True}),
            "poll_seconds": opt({"type": "integer", "minimum": 15, "maximum": 300}),
            **BF_MUSIC,
            **REPLACE,
        },
        req=[],
    ),
    "ListenBrainzSettings": obj(
        {
            "enabled": opt(BOOL),
            "username": opt({"type": "string", "maxLength": 64}),
            "user_agent": opt({"type": "string", "maxLength": 256}),
            "poll_seconds": opt({"type": "integer", "minimum": 15, "maximum": 300}),
            **BF_MUSIC,
            **REPLACE,
        },
        req=[],
    ),
    "SelfHostedSettings": obj(
        {
            "enabled": opt(BOOL),
            "base_url": opt({"type": "string", "maxLength": 256}),
            "api_key": opt({"type": ["string", "null"], "writeOnly": True, "maxLength": 512}),
            "poll_seconds": opt({"type": "integer", "minimum": 15, "maximum": 300}),
            **BF_MUSIC,
            **REPLACE,
        },
        req=[],
        description="Maloja ve Koito.",
    ),
    "TraktSettings": obj(
        {
            "enabled": opt(BOOL),
            "poll_seconds": opt({"type": "integer", "minimum": 30, "maximum": 600}),
            "backfill_on_first_enable": backfill_mode("days", "all", desc=_BF_ONCE + "`days`: son N gün; `all`: Trakt'ın verdiği en eski kayıttan (`previous_source` yok)."),
            "backfill_days": backfill_days(36500),
            "client_id": opt({"type": "string", "writeOnly": True, "maxLength": 512}),
            "client_secret": opt({"type": "string", "writeOnly": True, "maxLength": 512}),
        },
        req=[],
        description="`client_id`/`client_secret` yazma-yalnız (okumada `client_id_set`/`client_secret_set`); boş olamaz, en çok 512 karakter. Değişen kimlik bilgisi bağlı yetkilendirmeyi düşürür.",
    ),
    "SteamSettings": obj(
        {
            "enabled": opt(BOOL),
            "poll_seconds": opt({"type": "integer", "minimum": 60, "maximum": 3600}),
            "api_key": opt({"type": "string", "writeOnly": True}),
            "steamid64": opt({"type": "string", "writeOnly": True}),
        },
        req=[],
    ),
    "HardcoverSettings": obj(
        {
            "enabled": opt(BOOL),
            "poll_seconds": opt({"type": "integer", "minimum": 60, "maximum": 3600}),
            "token": opt({"type": "string", "writeOnly": True}),
        },
        req=[],
    ),
    "ScrobbleSettings": obj(
        {
            "enabled": opt(BOOL),
            "username": opt({"type": "string", "minLength": 1, "maxLength": 64}),
            "poll_seconds": opt({"type": "integer", "minimum": 15, "maximum": 3600}),
            **REPLACE,
        },
        req=[],
        description="Alma ucu ayarı. `poll_seconds` kabul edilir ama etkisizdir (belgelerde yok).",
    ),
    "SuperProductivitySettings": obj(
        {
            "enabled": opt(BOOL),
            "base_url": opt(STR),
            "poll_seconds": opt({"type": "integer", "minimum": 15, "maximum": 3600}),
            "timezone": opt({"type": "string", "minLength": 1, "maxLength": 128}),
            "day_start_hour": opt({"type": "integer", "minimum": 0, "maximum": 23}),
            "token": opt({"type": "string", "writeOnly": True}),
        },
        req=[],
    ),
}
schemas.update(SETTINGS)
schemas["SourceSettingsBody"] = {
    "type": "object",
    "additionalProperties": True,
    "description": "Kısmi ayar nesnesi (mevcut değerlerin üzerine yazılır). Alan kümesi kaynak adına bağlıdır: `x-kapi-settings-by-source`. Bilinmeyen alan veya sınır dışı değer `400`.",
    "x-kapi-settings-by-source": {
        "activitywatch": ref("ActivityWatchSettings"),
        "lastfm": ref("LastFmSettings"),
        "listenbrainz": ref("ListenBrainzSettings"),
        "maloja": ref("SelfHostedSettings"),
        "koito": ref("SelfHostedSettings"),
        "trakt": ref("TraktSettings"),
        "steam": ref("SteamSettings"),
        "hardcover": ref("HardcoverSettings"),
        "scrobble": ref("ScrobbleSettings"),
        "superproductivity": ref("SuperProductivitySettings"),
    },
}
schemas["Ownership"] = obj(
    {
        "owner": nul("string"),
        "generation": INT,
        "owner_label": STR,
        "local": BOOL,
        "collector": opt(obj({"device_id": STR, "name": STR, "is_self": BOOL})),
        "needs_reconnect": opt(BOOL),
    },
    description="`collector` yalnız senkron açıkken ve sahip belliyken; `needs_reconnect` yalnız C->B geçişinde (6.7) kimlik bilgisi girilmemişken (belgelerde yok).",
)
SRV = {"server_role_disabled": opt(BOOL), "synced": opt(BOOL)}
schemas["SourceListItem"] = obj(
    {"name": STR, "ownership": opt(ref("Ownership")), "enabled": BOOL, "status": ref("SourceStatus"), **SRV},
    description="Sunucu rolünde yerel toplayıcılar `server_role_disabled: true` + `synced` taşır.",
)
schemas["SourceDetail"] = obj(
    {
        "settings": {"type": "object", "additionalProperties": True, "description": "Sırlar süzülür; yalnız `*_set` bool alanları döner."},
        "status": ref("SourceStatus"),
        "ownership": opt(ref("Ownership")),
        **SRV,
    },
    req=["settings", "status"],
)
schemas["SourceDeleted"] = obj({"deleted": INT})
schemas["SourceTestBody"] = {
    "type": "object",
    "additionalProperties": True,
    "description": "Aday ayarlar (yalnız kaynağın `test_fields` alanları; başkası `400`). Gövde yoksa/boşsa kayıtlı ayarlar sınanır.",
}
_OKR = {"ok": BOOL, "reason": nul("string")}
schemas["SourceTestResult"] = {
    "description": "Her zaman 200. Alan kümesi kaynağa göre altı kapalı biçimden biridir (hangisi: `x-kapi-variants`): kaynak yalnız `{ok, reason}` (hardcover, superproductivity), `watchers` (activitywatch), geçmiş bilgisi (lastfm: + `now_playing`; listenbrainz/maloja/koito), steam, trakt. `reason` sabit kaynak kodudur (`lastfm_key_missing`, `steam_invalid_response`...). Test: `kapi-sources/tests/source_shapes.rs` (+ `behavior.rs`, `selfhosted.rs`).",
    "x-kapi-variants": {
        "ok-reason": ["hardcover", "superproductivity"],
        "watchers": ["activitywatch"],
        "history+now_playing": ["lastfm"],
        "history": ["listenbrainz", "maloja", "koito"],
        "library": ["steam"],
        "client": ["trakt"],
    },
    "oneOf": [
        obj(_OKR, req=["ok", "reason"]),
        obj({**_OKR, "watchers": {"type": "object", "additionalProperties": BOOL, "description": "`window`, `afk`, `web` -> bucket bulundu mu."}}, req=["ok", "reason", "watchers"]),
        obj({**_OKR, "has_history": BOOL, "latest_at": nul(TSM), "now_playing": BOOL}, req=["ok", "reason", "has_history", "latest_at", "now_playing"]),
        obj({**_OKR, "has_history": BOOL, "latest_at": nul(TSM)}, req=["ok", "reason", "has_history", "latest_at"]),
        obj({**_OKR, "library_visible": BOOL, "game_count": nul("integer"), "now_playing": BOOL}, req=["ok", "reason", "library_visible", "game_count", "now_playing"]),
        obj({**_OKR, "client_ok": BOOL, "connected": BOOL, "connected_ok": BOOL, "secret_checked": BOOL}, req=["ok", "reason", "client_ok", "connected", "connected_ok", "secret_checked"]),
    ],
}
schemas["TraktAuthState"] = obj({"state": {"type": "string", "enum": ["none", "pending", "connected", "expired"]}, "reason": nul("string")})
schemas["TraktDeviceCode"] = obj({"user_code": STR, "verification_url": STR, "expires_in": INT})
schemas["HandoffRecord"] = obj(
    {"version": INT, "source": STR, "issuer": STR, "target": STR, "generation": INT, "cursor": {"type": "object", "additionalProperties": True}},
    description="Devir kaydı (release yanıtı = claim gövdesi; claim gövdesinde tam bu altı anahtar).",
)
schemas["ReleaseBody"] = obj({"target": {"type": "string", "description": "`server` veya hedef cihaz kimliği (uuid)."}})

# --- summary / stats
RANK_ROW = obj({"name": STR, "count": INT, "seconds": {"type": ["number", "null"]}, "estimated_count": INT, "id": opt(STR), "image_event": opt(STR), "tmdb_id": opt({"type": "integer", "minimum": 1, "description": "Yalnız /v1/stats/* `movies` ve `shows` satırlarında, kimliği bilinen başlıklarda (Trakt olayının TMDB kimliği; dizide `show_tmdb_id`; grupta birden çok varsa en küçüğü); bilinmiyorsa alan yoktur. /v1/summary taşımaz."})})
schemas["RankingRow"] = RANK_ROW
TOTAL = obj({"count": INT, "duration_s": {"type": ["number", "null"]}, "duration_known_count": INT, "estimated_count": INT})
schemas["Total"] = TOTAL
schemas["MovieTotal"] = obj(
    {**TOTAL["properties"], "distinct_count": INT},
    description="`totals.watch.movies`: `Total` + `distinct_count` (farklı film sayısı; `rankings.movies` gruplamasıyla aynı kimlik; aynı film iki kez izlenmişse `count` 2, `distinct_count` 1).",
)
schemas["WatchTotal"] = obj(
    {**TOTAL["properties"], "shows_count": INT, "movies": ref("MovieTotal"), "episodes": ref("Total"), "other": ref("Total")},
    description="`totals.watch`: ana toplam + film/bölüm/diğer kırılımı. Değişmez: movies + episodes + other == toplam (her alan için; `distinct_count` hariç). `other` = `show`, türsüz veya bilinmeyen izlemeler. `shows_count` = dönemde en az bir izlemesi olan farklı dizi sayısı (`rankings.shows` ile aynı kimlik; limitten bağımsız).",
)
TOTALS = {"type": "object", "properties": {"watch": ref("WatchTotal")}, "additionalProperties": ref("Total")}
schemas["UsageSeconds"] = obj({"app": INT, "domain": INT})
RANKS = ["albums", "apps", "artists", "books", "domains", "games", "movies", "projects", "shows", "tasks", "tracks"]
schemas["SummaryPeriod"] = obj({"year": INT, "month": nul("integer"), "timezone": TZNAME, "start": TS, "end": TS})
schemas["SummarySeriesRow"] = obj(
    {
        "date": STR,
        "counts": {"type": "object", "additionalProperties": INT},
        "seconds": {"type": "object", "additionalProperties": {"type": ["number", "null"]}},
    }
)
schemas["SummaryResult"] = obj(
    {
        "period": ref("SummaryPeriod"),
        "totals": TOTALS,
        "usage": ref("UsageSeconds"),
        "rankings": obj({k: arr(ref("RankingRow")) for k in RANKS}),
        "series": arr(ref("SummarySeriesRow")),
        "comparison": obj({"period": ref("SummaryPeriod"), "totals": TOTALS, "usage": ref("UsageSeconds")}),
    },
    description="`GET /v1/summary` (4.1). Yıllık dönemde `period.month` null. Sonuç ≤ 256 KiB.",
)
schemas["JobPending"] = obj({"status": {"type": "string", "const": "pending"}, "job_id": STR}, description="Hesap bitmedi; aynı `job_id` ile `GET /v1/summary/jobs/{id}` çağır.")
schemas["StatsPeriod"] = obj(
    {
        "kind": {"type": "string", "enum": ["day", "week", "month", "year", "range"]},
        "key": nul("string"),
        "timezone": TZNAME,
        "start": TS,
        "end": TS,
        "bucket": {"type": ["string", "null"], "enum": ["hour", "day", "week", "month", None]},
    }
)
schemas["StatsSeriesRow"] = obj(
    {
        "key": STR,
        "date": STR,
        "start": TS,
        "end": TS,
        "counts": {"type": "object", "additionalProperties": INT},
        "seconds": {"type": "object", "additionalProperties": {"type": ["number", "null"]}},
    }
)
STATS_RANKS = ["tracks", "artists", "albums", "movies", "shows", "episodes", "books", "games", "achievements", "apps", "domains", "devices", "tasks", "projects"]
schemas["StatsComparison"] = obj(
    {"period": ref("StatsPeriod"), "totals": opt(TOTALS), "usage": opt(ref("UsageSeconds"))}
)
schemas["StatsSummary"] = obj(
    {
        "period": ref("StatsPeriod"),
        "totals": TOTALS,
        "usage": ref("UsageSeconds"),
        "rankings": {
            "type": "object",
            "properties": {k: arr(ref("RankingRow")) for k in STATS_RANKS},
            "additionalProperties": False,
            "description": "`devices` yalnız görünüm `show_device_names` veriyorsa vardır.",
        },
        "series": arr(ref("StatsSeriesRow")),
        "comparison": nul(ref("StatsComparison")),
    }
)
schemas["StatsDetail"] = obj(
    {
        "section": {"type": "string", "enum": ["music", "watch", "games", "books", "usage", "work"]},
        "period": ref("StatsPeriod"),
        "totals": opt(TOTALS),
        "usage": opt(ref("UsageSeconds")),
        "rankings": {"type": "object", "properties": {k: arr(ref("RankingRow")) for k in STATS_RANKS}, "additionalProperties": False},
        "series": arr(ref("StatsSeriesRow")),
        "comparison": nul(ref("StatsComparison")),
    },
    req=["section", "period", "rankings", "series", "comparison"],
    description="`usage` bölümünde `totals` yoktur; diğerlerinde `usage` yoktur.",
)
schemas["StatsSeries"] = obj({"period": ref("StatsPeriod"), "series": arr(ref("StatsSeriesRow"))})
schemas["StatsTop"] = obj(
    {
        "kind": {"type": "string", "enum": STATS_RANKS},
        "period": ref("StatsPeriod"),
        "limit": INT,
        "total": obj({"unit": {"type": "string", "enum": ["count", "seconds"]}, "value": {"type": ["number", "null"]}}),
        "items": arr(ref("RankingRow")),
    }
)

# --- wrapped (8.3)
schemas["WrappedMusic"] = obj(
    {
        "total": ref("Total"),
        "distinct_artists": INT,
        "new_artists": INT,
        "top_tracks": arr(ref("RankingRow")),
        "top_artists": arr(ref("RankingRow")),
        "top_albums": arr(ref("RankingRow")),
        "busiest_month": nul(obj({"month": STR, "count": INT})),
        "busiest_day": nul(obj({"date": STR, "count": INT})),
        "longest_streak": nul(obj({"days": INT, "start": STR, "end": STR})),
    },
    description="`music` bölümü. `new_artists`: yıl içinde dinlenen ve yıldan önceki (görünümün gördüğü) geçmişte hiç dinlenmemiş farklı sanatçı sayısı. `busiest_*`/`longest_streak`: yerel takvime göre, eşitlikte en erken; dinleme yoksa `null`. Seri yıl içinde sayılır.",
)
schemas["WrappedWatch"] = obj(
    {"total": ref("WatchTotal"), "top_shows": arr(ref("RankingRow")), "top_movies": arr(ref("RankingRow"))},
    description="`watch` bölümü; `total` `/v1/stats/summary` ile aynı `WatchTotal` (süre bilinmiyorsa `duration_s` null).",
)
schemas["WrappedBooks"] = obj(
    {"total": ref("Total"), "truncated": BOOL, "books": arr(ref("RankingRow"), maxItems=50)},
    description="`books` bölümü; liste en çok 50 kitap, `truncated` daha fazlası olduğunu söyler. Sıra: bitirme sayısı, sonra ad (kararlı).",
)
schemas["WrappedGames"] = obj(
    {"total": ref("Total"), "achievements": nul(ref("Total")), "top_games": arr(ref("RankingRow"))},
    description="`games` bölümü; `achievements` görünüm başarım türünü kapatmışsa (public dahil) `null`. `seconds` yalnız kaynak süre veriyorsa dolu, yoksa `null`.",
)
schemas["WrappedUsage"] = obj(
    {"app_seconds": INT, "top_apps": arr(ref("RankingRow"), maxItems=5)},
    description="`usage` bölümü (ActivityWatch uygulama süreleri; domain yok). Çok cihazlı toplam duvar saati süresi değildir.",
)
schemas["Wrapped"] = obj(
    {
        "year": INT,
        "period": ref("StatsPeriod"),
        "partial": BOOL,
        "through": nul(TS),
        "music": nul(ref("WrappedMusic")),
        "watch": nul(ref("WrappedWatch")),
        "books": nul(ref("WrappedBooks")),
        "games": nul(ref("WrappedGames")),
        "usage": nul(ref("WrappedUsage")),
    },
    description="`GET /v1/wrapped/{year}` (8.3). Görünümün kapattığı tür/bölüm `null`dır; veri yoksa bölüm sıfır sayılı ve boş listeli döner. `partial` yalnız içinde bulunulan yıl için true'dur, `through` verinin geldiği an (tam dakika, UTC). Süre uydurulmaz. Sonuç ≤ 256 KiB.",
)

# --- wrapped extra documents (K19): separate endpoints, one per document
_WRAPPED_HEAD = {
    "year": INT,
    "period": ref("StatsPeriod"),
    "partial": BOOL,
    "through": nul(TS),
}
_WRAPPED_HEAD_DOC = "`partial` yalnız içinde bulunulan yıl için true'dur, `through` verinin geldiği an (tam dakika, UTC). Görünümün kapattığı tür/bölüm `null`dır."
schemas["WrappedMonthlyMusic"] = obj(
    {"months": arr(obj({"month": {"type": "string", "pattern": "^[0-9]{4}-[0-9]{2}$"}, "top_artists": arr(ref("RankingRow"), maxItems=5), "top_tracks": arr(ref("RankingRow"), maxItems=5)}), minItems=12, maxItems=12)},
)
schemas["WrappedMonthlyWatch"] = obj(
    {"months": arr(obj({"month": {"type": "string", "pattern": "^[0-9]{4}-[0-9]{2}$"}, "top_shows": arr(ref("RankingRow"), maxItems=5), "top_movies": arr(ref("RankingRow"), maxItems=5)}), minItems=12, maxItems=12)},
)
schemas["WrappedMonthlyGames"] = obj(
    {"months": arr(obj({"month": {"type": "string", "pattern": "^[0-9]{4}-[0-9]{2}$"}, "top_games": arr(ref("RankingRow"), maxItems=5)}), minItems=12, maxItems=12)},
    description="Oyun süresi ay sınırında yerel günlere göre bölünür; önceki aydan taşan süre için satırın `count` değeri 0 olabilir.",
)
schemas["WrappedMonthlyUsage"] = obj(
    {"months": arr(obj({"month": {"type": "string", "pattern": "^[0-9]{4}-[0-9]{2}$"}, "top_apps": arr(ref("RankingRow"), maxItems=5)}), minItems=12, maxItems=12)},
)
schemas["WrappedMonthly"] = obj(
    {**_WRAPPED_HEAD, "music": nul(ref("WrappedMonthlyMusic")), "watch": nul(ref("WrappedMonthlyWatch")), "games": nul(ref("WrappedMonthlyGames")), "usage": nul(ref("WrappedMonthlyUsage"))},
    description="`GET /v1/wrapped/{year}/monthly-top` (K19): yılın 12 yerel ayının her biri için ilk 5 (müzik: sanatçı, parça; izleme: dizi, film; oyun; uygulama). Henüz gelmemiş ya da verisiz ay boş listelerle yer alır. " + _WRAPPED_HEAD_DOC,
)
_PART_NAME = {"type": "string", "enum": ["night", "morning", "afternoon", "evening"]}
schemas["WrappedDayPartDef"] = obj({"part": _PART_NAME, "start_hour": INT, "end_hour": INT})
schemas["WrappedDayPartCounts"] = obj(
    {"total": INT, "parts": arr(obj({"part": _PART_NAME, "count": INT}), minItems=4, maxItems=4)},
    description="Olayın (dinleme, izleme, oyun oturumu) başladığı yerel saate göre sayılar.",
)
schemas["WrappedDayPartSeconds"] = obj(
    {"total": INT, "parts": arr(obj({"part": _PART_NAME, "seconds": INT}), minItems=4, maxItems=4)},
    description="ActivityWatch saatlik satırının başladığı yerel saate göre uygulama saniyeleri.",
)
schemas["WrappedDayParts"] = obj(
    {**_WRAPPED_HEAD, "day_parts": arr(ref("WrappedDayPartDef"), minItems=4, maxItems=4), "music": nul(ref("WrappedDayPartCounts")), "watch": nul(ref("WrappedDayPartCounts")), "games": nul(ref("WrappedDayPartCounts")), "usage": nul(ref("WrappedDayPartSeconds"))},
    description="`GET /v1/wrapped/{year}/day-parts` (K19): gecenin (00-06), sabahın (06-12), öğleden sonranın (12-18) ve akşamın (18-24) kullanıcının yerel saatindeki dağılımı. " + _WRAPPED_HEAD_DOC,
)
schemas["WrappedDays"] = obj(
    {"days": arr(obj({"date": STR, "count": INT}), maxItems=5)},
    description="En çok olay görülen en çok 5 yerel gün (eşitlikte en erken); olaysız gün listelenmez.",
)
schemas["WrappedDaysUsage"] = obj(
    {"days": arr(obj({"date": STR, "seconds": INT}), maxItems=5)},
    description="En çok uygulama saniyesi olan en çok 5 yerel gün.",
)
schemas["WrappedBusiestDays"] = obj(
    {**_WRAPPED_HEAD, "music": nul(ref("WrappedDays")), "watch": nul(ref("WrappedDays")), "games": nul(ref("WrappedDays")), "usage": nul(ref("WrappedDaysUsage"))},
    description="`GET /v1/wrapped/{year}/busiest-days` (K19): bölüm başına en yoğun 5 gün (`games`: o gün başlayan oturum sayısı). " + _WRAPPED_HEAD_DOC,
)
schemas["WrappedGenreSection"] = obj(
    {
        "events": INT,
        "events_with_genres": INT,
        "coverage": {"type": ["number", "null"]},
        "available": BOOL,
        "top_genres": arr(obj({"name": STR, "count": INT, "share": NUM}), maxItems=10),
    },
    description="`events`: yılda sayılan olay; `events_with_genres`: bunlardan türü bilinenler (olayın `meta.genres` listesi ya da arka plan medya işinin önbelleğe aldığı TMDB / MusicBrainz türleri). `coverage`: `events_with_genres / events` (0..1, üç ondalık; olay yoksa `null`). `available`: bölüm yeterince bilinen türe sahip (en az 5 olay ve en az %10 kapsam); değilse `top_genres` boştur. `share`: türün `events_with_genres` içindeki payı. Tür bu uçta sağlayıcıdan sorgulanmaz, uydurulmaz.",
)
schemas["WrappedGenres"] = obj(
    {**_WRAPPED_HEAD, "available": BOOL, "music": nul(ref("WrappedGenreSection")), "watch": nul(ref("WrappedGenreSection"))},
    description="`GET /v1/wrapped/{year}/genres` (K19): kayıtlı olayların türleri: olayın `meta.genres` listesi, yoksa arka plan medya işinin kasadaki medya önbelleğine yazdığı TMDB (film/dizi) ve MusicBrainz (albüm) türleri. Hiçbiri yoksa `available: false`. Üst düzey `available`: en az bir bölüm yeterli. " + _WRAPPED_HEAD_DOC,
)

# --- discover
schemas["ShowRef"] = obj(
    {
        "tmdb_id": INT,
        "name": STR,
        "poster_path": nul("string"),
        "image_event": nul("string"),
        "followed": BOOL,
    },
    description="`image_event`: başlığın görünüm süzgecinden geçen EN YENİ izleme olayının kimliği (`GET /v1/image/events/{id}`); görünür olay yoksa (takip listesindeki izlenmemiş dizi, film) `null` ve afiş `poster_path` doluysa `GET /v1/image/discover/{kind}/{tmdb_id}` ile gelir. Görünümün gizlediği olay asla dönmez. `followed`: başlık takip listesinde (açıkça takip edilmiş) mi; görünümün göremediği takip `false` görünür.",
)
schemas["NextEpisode"] = obj({"season": INT, "episode": INT, "air_date": nul("string")})
schemas["ContinueItem"] = obj(
    {
        "show": ref("ShowRef"),
        "last_watched": obj({"season": INT, "episode": INT, "watched_at": STR}),
        "next": nul(ref("NextEpisode")),
        "state": {"type": "string", "enum": ["ready", "upcoming", "unknown"]},
    }
)
schemas["ContinueResponse"] = obj({"items": arr(ref("ContinueItem")), "enriched": BOOL})
schemas["CalendarEpisode"] = obj(
    {"kind": {"type": "string", "enum": ["episode"]}, "show": ref("ShowRef"), "season": INT, "episode": INT, "air_date": STR, "episode_name": nul("string")},
    description="Yaklaşan bölüm: takip edilen ya da geçmişten türeyen (ve takibi bırakılmamış) dizi.",
)
schemas["CalendarMovie"] = obj(
    {"kind": {"type": "string", "enum": ["movie"]}, "movie": ref("ShowRef"), "air_date": STR},
    description="Takip edilen filmin TMDB birincil çıkış tarihi (7.2, K29). `movie.followed` hep true; `image_event` hep null (afiş `/v1/image/discover/movie/{tmdb_id}`).",
)
schemas["CalendarItem"] = {"oneOf": [ref("CalendarEpisode"), ref("CalendarMovie")], "description": "`kind` ayırır: `episode` | `movie`."}
schemas["CalendarResponse"] = obj({"from": STR, "to": STR, "items": arr(ref("CalendarItem")), "partial": BOOL})
schemas["TitleResult"] = obj(
    {
        "tmdb_id": INT,
        "kind": {"type": "string", "enum": ["movie", "show"]},
        "title": {"type": "string", "minLength": 1},
        "year": nul("integer"),
        "genres": arr(STR, maxItems=3),
        "overview": {"type": "string", "maxLength": 240, "description": "Boşluklar tekleştirilmiş, 240 karaktere kesilmiş (kesilirse `…`); TMDB'de yoksa boş metin."},
        "poster_path": {"type": ["string", "null"], "description": "`/<alnum>.jpg|png` ya da `null` (güvensiz yol elenir)."},
        "followed": {**BOOL, "description": "Başlık takip listesinde mi (7.2). Görünümün göremediği takip `false` görünür."},
    },
    description="TMDB sonucundan kapi-sources `discover.rs` normalize eder; yalnız ilk yedi alan geçer (sağlayıcı yanıtı AYNEN geçmez), `followed`ı API ekler. Test: `kapi-sources/tests/discover.rs`.",
)
schemas["FollowItem"] = obj(
    {
        "kind": {"type": "string", "enum": ["movie", "show"]},
        "tmdb_id": INT,
        "name": nul("string"),
        "poster_path": nul("string"),
        "image_event": nul("string"),
        "added_at": STR,
    },
    description="Takip listesi satırı. `name`: izleme geçmişi adı, yoksa TMDB adı, yoksa takip anında istemcinin yolladığı başlık, o da yoksa `null`.",
)
schemas["FollowList"] = obj(
    {"items": arr(ref("FollowItem")), "enriched": BOOL},
    description="Yeni takip eden önce. `enriched=false`: TMDB yapılandırılmamış ya da eksik kaldı (ad/afiş eksik olabilir).",
)
schemas["FollowState"] = obj({"kind": {"type": "string", "enum": ["movie", "show"]}, "tmdb_id": INT, "followed": BOOL})
schemas["FollowBody"] = obj({"title": opt({"type": "string", "maxLength": 200, "description": "Görüntüleme yedeği (TMDB bilinmezken); boşluklar tekleştirilir, 200 karaktere kesilir."})})
schemas["TitleList"] = obj(
    {"seed": nul(obj({"kind": {"type": "string", "enum": ["movie", "show"]}, "tmdb_id": INT, "title": nul("string")})), "results": arr(ref("TitleResult"))}
)

# --- productivity
schemas["ProductivityTask"] = obj(
    {
        "title": STR,
        "task_id": STR,
        "project_id": nul("string"),
        "project_title": nul("string"),
        "parent_title": nul("string"),
        "parent_id": nul("string"),
        "is_parent": BOOL,
        "is_done": BOOL,
        "is_current": BOOL,
        "due_day": nul("string"),
        "time_estimate_ms": nul("integer"),
    }
)
schemas["ProductivityDay"] = obj(
    {
        "title": STR,
        "task_id": STR,
        "project_id": nul("string"),
        "project_title": nul("string"),
        "parent_title": nul("string"),
        "day": STR,
        "spent_ms": INT,
        "timezone": STR,
        "day_start_hour": INT,
    }
)
schemas["ProductivityTaskPage"] = obj({"items": arr(ref("ProductivityTask")), "next_cursor": nul("string")})
schemas["ProductivityDayPage"] = obj({"items": arr(ref("ProductivityDay")), "next_cursor": nul("string")})

# --- sessions
schemas["PanelSession"] = obj({"authenticated": BOOL, "locked": BOOL, "grant": opt({"description": "K36: yalnız tek tık oturumunda bulunur ve `true`'dur (parola isteyen işlemler `403 PASSWORD_REQUIRED`); parola oturumunda alan yoktur.", "type": "boolean"})})
schemas["AppSession"] = obj({"authenticated": BOOL, "kind": {"type": ["string", "null"], "enum": ["owner", "view", "local", "setup", None]}, "locked": BOOL, "read_only": {**BOOL, "x-opt": True, "description": "Yalnız oturum açıkken bulunur; `owner` ve `setup` dışındaki oturumlar salt okunurdur (`local`: parolasız masaüstü oturumu, yönetim uçları `403 PASSWORD_REQUIRED`; `setup`: masaüstü ilk açılış sihirbazının oturumu, 7.4a)."}})
schemas["LocalLoginCode"] = obj({"code": STR, "expires_in": INT})
schemas["AppLoginBody"] = obj({"token": STR})

# --- sync (owner panel)
PAIR = lambda n: obj({n: STR})
schemas["SyncDevice"] = obj({"device_id": STR, "name": nul("string"), "role": STR, "status": STR, "is_self": BOOL, "fingerprint": STR, "left": opt(BOOL)})
# K6b (P.6): leaving the group
schemas["SyncLeaveHandoff"] = obj({"source": STR, "to_device_id": STR})
schemas["SyncLeaveState"] = obj(
    {
        "state": {"type": "string", "enum": ["draining", "announced"]},
        "seq": nul("integer"),
        "force": BOOL,
        "handoffs": arr(ref("SyncLeaveHandoff")),
        "released": arr(STR),
        "queue_records": INT,
        "baseline_pending": BOOL,
    },
    description="Bu cihazın ayrılması: `draining` kuyruğun boşalmasını bekler, `announced` `device.leave` kaydı kuyruğa girmiştir (yayımlanınca cihaz grubu unutur).",
)
schemas["SyncLeaveOptions"] = obj(
    {
        "blocker": nul("string"),
        "sources": arr(STR),
        "targets": arr(obj({"device_id": STR, "name": nul("string"), "role": STR})),
    },
    description="`blocker`: ayrılmayı şimdi engelleyen sabit `LEAVE_*`/`CONTROL_*` kodu; `sources`: bu cihazda toplanan ve her biri için karar gereken kaynaklar; `targets`: devir hedefi olabilecek etkin cihazlar.",
)
schemas["SyncLeaveRequest"] = obj(
    {
        "device_id": STR,
        "name": nul("string"),
        "left_seq": nul("integer"),
        "state": {"type": "string", "enum": ["announced", "handoff_pending"]},
        "pending_handoffs": arr(obj({"source": STR, "to_device_id": STR, "grantable": BOOL})),
        "sources": arr(STR),
    },
    description="Grup sahibinde: ayrılmak isteyen ya da kaynak devri onayı bekleyen üye. `announced`: `device.leave` kaydı uygulandı; `handoff_pending`: kayıt hâlâ devrin arkasında.",
)
schemas["SyncLeaveAuto"] = obj(
    {
        "events": arr(obj({
            "device_id": STR, "name": nul("string"), "at": INT,
            "granted": arr(obj({"source": STR, "to_device_id": STR})),
            "taken_over": arr(STR),
            "revoked": nul(obj({"revision": INT, "epoch": INT})),
        })),
        "error": nul(obj({"device_id": STR, "code": STR, "at": INT})),
    },
    description="Grup sahibinde: `kapi serve`'ün üyelerin ayrılmasını kendiliğinden tamamlaması (son 20 olay). `error` doluysa son tur başarısızdı ve sonraki turda yeniden denenir; `revoked` doluysa kalan cihazlara yeni dönemin kapsülü gerekir (`/v1/sync/capsule`).",
)
schemas["SyncPending"] = obj({"state": STR, "attempts": INT})
schemas["SyncJoinPending"] = obj(
    {
        "state": STR,
        "attempts": INT,
        "request": opt(STR),
        "owner_fingerprint": opt(STR),
        "sign_fingerprint": opt(STR),
        "kx_fingerprint": opt(STR),
    },
    description="`request` ve parmak izleri yalnız `state: requested` iken ve davet süresi dolmamışken vardır.",
)
schemas["SyncPushTarget"] = obj(
    {"url": STR, "server_device_id": STR, "server_status": nul("string"), "acked_through": INT},
    description="HTTPS hedefi (6.4): paketler klasör yerine bu sunucuya gider; `acked_through` sunucunun imzalı makbuzunun konumudur.",
)
schemas["SyncBackfill"] = obj(
    {"state": STR, "pending": INT, "sent": INT, "total": INT, "skipped": INT},
    description="K14: bu cihazın katılımdan ÖNCE topladığı bulut kayıtlarının gruba yayını. `state`: `running` | `done`; `total` başta sayılan aday olay, `pending` henüz okunmamış, `sent` kuyruğa alınan, `skipped` saklamama kuralı/pause ya da sözleşme dışı olduğu için atlanan. Grup sahibinde ve izin (history_grant) gelmemiş cihazda `null`.",
)
schemas["SyncRelay"] = obj(
    {"packets": INT, "bytes": INT, "disk_free_bytes": nul("integer"), "disk_total_bytes": nul("integer"), "near_full": BOOL},
    description="K47: VDS'nin (sunucu rolü) sakladığı diğer cihaz paketleri (`sync_relay`) ve veri dizininin bulunduğu diskin durumu. `packets` satır sayısı, `bytes` paket baytları toplamı. `disk_free_bytes|disk_total_bytes`: kasanın dosya sistemindeki kullanılabilir/toplam bayt (okunamazsa `null`). `near_full`: boş alan 2 GiB'ın ya da diskin %10'unun altındaysa `true`. Hiçbir veri silinmez; yalnız gösterge.",
)
schemas["SyncStatus"] = obj(
    {
        "enabled": BOOL,
        "folder": nul("string"),
        "push": nul(ref("SyncPushTarget")),
        "pairing": nul(ref("SyncPending")),
        "join": nul(ref("SyncJoinPending")),
        "worker_on": opt(BOOL),
        "fingerprint": opt(STR),
        "device_id": opt(STR),
        "owner": opt(BOOL),
        "control_revision": opt(INT),
        "key_epoch": opt(INT),
        "devices": opt(arr(ref("SyncDevice"))),
        "queue": opt(obj({"head": INT, "sealed_through": INT, "published_through": INT, "records": INT, "bytes": INT, "privacy_blocked": BOOL})),
        "worker": opt(obj({"scan_at": nul("integer"), "applied_total": nul("integer"), "error": nul("string")})),
        "waits": opt({"type": "object", "additionalProperties": INT}),
        "halted": opt(arr(obj({"author": STR, "code": STR}))),
        "fork_revision": opt(nul("integer")),
        "baseline": opt(arr(obj({"source": STR, "phase": STR}))),
        "backfill": opt(nul(ref("SyncBackfill"))),
        "activitywatch_missing": opt(INT),
        "left_group": BOOL,
        "relay": opt(ref("SyncRelay")),
        "leave": opt(nul(ref("SyncLeaveState"))),
        "leave_options": opt(nul(ref("SyncLeaveOptions"))),
        "leave_requests": opt(arr(ref("SyncLeaveRequest"))),
        "leave_auto": opt(nul(ref("SyncLeaveAuto"))),
    },
    req=["enabled", "folder", "push", "pairing", "join", "left_group"],
    description="`enabled: false` iken yalnız ilk beş alan vardır; açıkken diğerleri de gelir. `push` (belgelerde yok) HTTPS itme hedefidir.",
)
schemas["SyncEnableBody"] = obj({"folder": STR, "recovery_key": opt(nul("string"))}, req=["folder"], description="Grup yoksa `recovery_key` zorunludur (yoksa `SYNC_INPUT`); grup varsa yok sayılır.")
schemas["SyncEmptyBody"] = obj({})
schemas["SyncFolderBody"] = obj({"folder": STR})
schemas["SyncInvite"] = obj({"invite": STR, "owner_fingerprint": STR, "expires_at": INT})
schemas["SyncRequestBody"] = obj({"request": STR})
schemas["SyncRequestInfo"] = obj({"pair_id": STR, "device_id": STR, "device_name": nul("string"), "sign_fingerprint": STR, "kx_fingerprint": STR})
schemas["SyncApproveBody"] = obj({"pair_id": STR, "fingerprint": STR})
schemas["SyncOffer"] = obj({"offer": STR})
schemas["SyncConfirmBody"] = obj({"confirm": STR})
schemas["SyncFinalized"] = obj({"device_id": STR, "revision": INT, "complete": STR}, description="`complete`: katılan cihazın `join-finish`e vereceği eşleştirme metni (`kapi-pair1.complete.…`).")
schemas["SyncJoinBody"] = obj(
    {"folder": opt(nul("string")), "invite": STR, "fingerprint": STR, "name": opt(nul("string"))},
    req=["invite", "fingerprint"],
    description="7.6: `folder` isteğe bağlıdır; B'de (VDS'ye HTTPS ile itilen bilgisayar) klasör verilmez ve ayarlanmaz.",
)
schemas["SyncJoinStarted"] = obj(
    {"request": STR, "owner_fingerprint": STR, "sign_fingerprint": STR, "kx_fingerprint": STR, "folder": nul("string")}
)
schemas["VdsCopyStatus"] = obj(
    {
        "active": BOOL,
        "last_attempt_at": nul("integer"),
        "last_ok_at": nul("integer"),
        "error": nul("string"),
        "imported_total": INT,
        "through": INT,
    },
    description="K31 tam kopya durumu (içeriksiz; ağa çıkmaz). `active`: `read_mode=full` ve bir HTTPS hedefi var, yani çalışan işçi VDS'in mühürlü paketlerini indiriyor. `last_attempt_at|last_ok_at`: son deneme/son başarılı tur (unix saniye) ya da `null`. `error`: son turun sabit kodu (`COPY_SERVER_UNKNOWN|COPY_AUTH|COPY_BAD_REPLY|COPY_GAP|COPY_BAD_BUNDLE|COPY_REJECTED|COPY_STORE`) ya da `null`. `imported_total`: bugüne kadar içe alınan paket sayısı. `through`: VDS yazarının bu kasadaki konumu (uygulanan son sıra). `cache`e dönmek indirilmiş veriyi silmez; `DELETE /v1/vds/copy` siler ve konumu sıfırlar (`through` 0).",
)
schemas["VdsStatus"] = obj(
    {
        "mode": {"type": "string", "enum": ["local", "pairing", "vds"]},
        "origin": nul("string"),
        "server_device_id": nul("string"),
        "server_status": nul("string"),
        "acked_through": nul("integer"),
        "push_error": nul("string"),
        "joining": nul("string"),
        "read_mode": {"type": "string", "enum": ["cache", "full"]},
        "reads_from_vds": BOOL,
        "copy": ref("VdsCopyStatus"),
    },
    description="7.6: bu bilgisayarın bağlı olduğu VDS (içeriksiz; ağa çıkmaz). `mode`: `vds` HTTPS hedefi ayarlıysa (B), `pairing` hedefsiz açık bir katılım varken, aksi `local` (C ya da VDS'nin kendisi). `origin`: hedefin `https://ana[:port]` kökü (yol yok); hedef `https` değilse `null`; kabuk VDS penceresini yalnız bu değere kilitler. `server_device_id|server_status|acked_through`: `GET /v1/sync/status` `push` nesnesiyle aynı; `push_error` son itme hatasının sabit kodu (`PUSH_*`). `joining`: `requested|confirmed|null`. `read_mode` (K31): kayıtlı okuma seçimi `cache|full`, yoksa `cache`. `reads_from_vds`: yalnız `mode=vds` ve `read_mode=cache` iken `true` (uygulamanın okumaları VDS üzerinden gider, bkz. `GET /v1/sync/read`); `full` iken uygulama bu bilgisayara indirilen yerel kopyayı okur, o zaman `false`. `copy` (K31 tam kopya): her zaman bir nesne (bkz. `VdsCopyStatus`); `cache` kipinde ya da hedefsiz `active=false`.",
)
schemas["SyncBundleIndex"] = obj(
    {
        "group_id": STR,
        "author": STR,
        "through": INT,
        "items": {"type": "array", "items": obj({"first_seq": INT, "last_seq": INT, "hash": STR, "bytes": INT})},
    },
    description="K31: VDS'in (çağıranın değil, yanıtlayanın) yazdığı mühürlü paketlerin dizini; K37: `from/{author}` biçiminde VDS'in aktardığı bir üyenin paketleri (`author` o üyedir). `through`: yazarın bu dizindeki en büyük `last_seq`'i (paket yoksa 0).",
)
schemas["VdsReadMode"] = obj(
    {"read_mode": {"type": "string", "enum": ["cache", "full"]}},
    description="K31: B bilgisayarın okuma biçimi. `cache` (varsayılan): uygulama VDS'ye sorar, son sonucu kasada şifreli tutar, çevrimdışıyken eskimiş diye işaretleyerek gösterir. `full`: tüm veri bu bilgisayara iner ve yerelden okunur; `cache`'ten çıkınca tutulan yanıtlar silinir. Cihaz başına bir kasa ayarıdır (`vds.read_mode`); senkronize edilmez, dışa aktarılmaz.",
)
schemas["VdsReadModeBody"] = obj({"read_mode": {"type": "string", "enum": ["cache", "full"]}}, description="Yeni okuma biçimi.")
schemas["VdsCopyRemoved"] = obj(
    {"events_removed": INT, "usage_removed": INT, "snapshots_removed": INT, "authors_reset": INT},
    description="K37: indirilen kopyadan silinenlerin sayıları (içeriksiz). `authors_reset`: içe aktarma konumu (importer durumu) sıfırlanan yazar sayısı; tekrar çağrı hepsi `0` döner.",
)
schemas["SyncReadEnvelope"] = obj(
    {"v": {"type": "integer", "enum": [1]}, "status": INT, "body": {}},
    description="K31 önbellek kipi, VDS tarafı: izin listesindeki bir `GET`'in iç sonucu. Dış durum her zaman 200'dür (ulaşım hatası ile okumanın kendi cevabı karışmasın); `status` iç `GET`'in durumu, `body` iç JSON gövdesi (gövdesizse `null`). Yerel taraf yalnız `status` 200/202 ve 4xx (401/408/429 hariç) olanları cevap sayar.",
)
schemas["SyncOfferBody"] = obj({"offer": STR})
schemas["SyncConfirm"] = obj({"confirm": STR})
schemas["SyncCompleteBody"] = obj({"complete": STR})
schemas["SyncJoined"] = obj({"head_revision": INT, "key_epoch": INT, "reconciled_sources": {}}, req=["head_revision", "key_epoch", "reconciled_sources"], closed=True)
schemas["SyncDeviceBody"] = obj({"device_id": STR})
schemas["SyncPushTargetBody"] = obj(
    {"url": STR, "server_device_id": opt(nul("string"))},
    req=["url"],
    description="`url` yalnız `https://sunucu[:port][/önek]` (kullanıcı bilgisi, sorgu, parça ve metadata adresi yok; sunucu ayrıca geri döngü `http`'yi API'de reddeder). `server_device_id` verilmezse grupta tam bir etkin `role=server` üye aranır.",
)
schemas["SyncRevoked"] = obj(
    {
        "revoked_device_id": STR,
        "revision": INT,
        "new_epoch": INT,
        "capsules": arr(obj({"device_id": STR, "name": nul("string"), "capsule": STR})),
    }
)
schemas["SyncLeaveBody"] = obj(
    {"handoff": opt({"type": ["object", "null"], "additionalProperties": STR, "description": "`kaynak -> cihaz kimliği`"}), "release": opt(nul(arr(STR))), "force": opt(nul("boolean"))},
    description="Bu cihazda toplanan her devredilebilir kaynak için tam olarak bir karar (`handoff` ya da `release`); eksik/fazla/yinelenen kaynak `400 LEAVE_SOURCE_PLAN`. `force` kuyruğun diğer cihazlarca onaylanmasını beklemeden duyurur.",
)
schemas["SyncLeaveStarted"] = obj({"handed_off": arr(ref("SyncLeaveHandoff")), "released": arr(STR), "leave": ref("SyncLeaveState")})
schemas["SyncLeaveApproved"] = obj(
    {
        "device_id": STR,
        "granted": arr(ref("SyncLeaveHandoff")),
        "taken_over": arr(STR),
        "revoked": nul(ref("SyncRevoked")),
        "already_done": opt(BOOL),
    },
    description="`already_done`: owner'da çalışan `kapi serve` ayrılmayı zaten otomatik tamamlamıştı, yapılacak iş kalmadı. `revoked` yalnız üyenin `device.leave` kaydı owner'a ulaştıysa dolar; o zaman kaynakları `taken_over` ile owner'a düşer ve yeni anahtar dönemi kapsülleri döner.",
)
schemas["SyncCapsule"] = obj({"device_id": STR, "capsule": STR})
schemas["SyncCapsuleBody"] = obj({"capsule": STR})
schemas["SyncCapsuleInstalled"] = obj({"epoch": INT, "installed": {}}, req=["epoch", "installed"])
schemas["SyncGranted"] = obj({"granted": {}}, req=["granted"])
schemas["PasswordChangeBody"] = obj({"current": STR, "new": {"type": "string", "minLength": 12}})
schemas["RecoveryRotateBody"] = obj({"password": STR})
schemas["RecoveryKey"] = obj({"recovery_key": STR}, description="Yalnız bir kez döner.")
WIZARD_STEPS = ["welcome", "environment", "password", "recovery", "device_key", "sources", "checks", "finish"]
WIZARD_SKIPPABLE = ["device_key", "sources", "checks"]
schemas["SetupStatus"] = obj(
    {
        "setup_required": {"type": "boolean", "const": True},
        "code_active": BOOL,
        "mode": opt({"type": "string", "const": "app"}),
        "stage": opt({"type": "string", "enum": ["fresh", "resume", "wizard"]}),
    },
    description="Kurulum modunda döner. Sunucu rolünün kodlu kurulumunda (`kapi serve --setup`, kasa yok) yalnız `setup_required` ve `code_active` bulunur; `code_active: false`: deneme tavanı aşıldı, kod geçersiz, sunucuyu yeniden başlat. Masaüstü sihirbazında (`kapi serve --setup-app`, 7.4a) `code_active` hep `false`, `mode` `app` ve `stage`: `fresh` (kasa yok), `resume` (yarım kurulumun kasası kilitli, parola istenir) ya da `wizard` (kasa açık, sihirbaz sürüyor).",
)
schemas["SetupBody"] = obj(
    {"code": opt(STR), "password": STR, "device_name": opt(STR), "timezone": opt(STR)},
    description="`code`: yalnız sunucu rolünün kodlu kurulumunda ve orada zorunlu (günlükte bir kez yazılan kod; büyük/küçük harf ve `-` önemsiz); masaüstü sihirbazında yoktur (gönderilirse `400 FIELD_UNKNOWN`). `password`: en az 12 karakter (`kapi init` ile aynı kural). `device_name`: 1-128 karakter. `timezone`: IANA adı (`PUT /v1/settings` ile aynı denetim).",
)
schemas["SetupResumeBody"] = obj({"password": STR})
schemas["SetupResumeResult"] = obj(
    {"recovery_key": nul("string")},
    description="`recovery_key` doluysa önceki kurtarma anahtarı hiç onaylanmamıştı ve yenisiyle değiştirildi (eskisi geçersiz); yalnız bu yanıtta döner, çekirdek saklamaz. `null`: anahtar daha önce onaylanmıştı.",
)
schemas["SetupEnvironment"] = obj(
    {
        "keyring": obj({"available": BOOL}),
        "systemd_user": obj({"available": BOOL}),
        "activitywatch": obj({"installed_hint": BOOL}),
        "superproductivity": obj({"installed_hint": BOOL}),
    },
    description="Yalnız sabit boole değerler (ana makine adı, sürüm, yol, bucket adı yok). `installed_hint` yalnız PATH'teki çalıştırılabilir dosya adlarından ve XDG `applications` dizinlerindeki `.desktop` dosya adlarından çıkarılan bir ipucudur (içerik okunmaz, AW/SP veri dizinlerine bakılmaz); kesin cevap kaynağın `POST /v1/sources/{name}/test` sonucudur.",
)
schemas["DeviceKeyEnrolled"] = obj({"enrolled": {"type": "boolean", "const": True}}, description="Cihaz anahtarı anahtar zincirine kayıtlı (zaten kayıtlıysa da `200`).")
schemas["DeviceKeyStatus"] = obj({"enrolled": BOOL, "keyring_available": BOOL}, description="`enrolled`: bu cihazın yuvası kasada var. `keyring_available`: `secret-tool` benzeri bir anahtar zinciri aracı görünüyor (servisin çalıştığı garanti değil).")
schemas["UpdateHint"] = obj(
    {"command": nul(STR), "apply_supported": BOOL},
    description="`command`: kuruluma göre gösterilecek komut (paket yöneticisi asla çalıştırılmaz; tar.gz'de `kapi update apply`); `null`: komut yok (AppImage, bilinmeyen). `apply_supported`: `kapi update apply` bu kurulumda çalışır.",
)
schemas["UpdateStatus"] = obj(
    {
        "enabled": BOOL,
        "current": STR,
        "checked_at": nul(INT),
        "latest": nul(STR),
        "update_available": BOOL,
        "security": BOOL,
        "released": nul(STR),
        "notes_url": nul(STR),
        "package": {"type": "string", "enum": ["aur", "deb", "rpm", "appimage", "tarball", "docker", "unknown"]},
        "hint": ref("UpdateHint"),
        "error": nul({"type": "string", "enum": ["no_key", "fetch", "too_large", "signature", "manifest", "expired", "rollback"]}),
    },
    description="Önbellekteki güncelleme denetimi (7.5a, K28); bu uç ağa çıkmaz. `checked_at`: son denetimin unix saniyesi. `security`: yalnız yeni sürüm güvenlik düzeltmesi içeriyorsa `true`. `error`: son denetimin sabit kodu (imzası doğrulanmayan bildirim yok sayılır: `signature`; derlemede imza anahtarı yer tutucuysa `no_key`; geçerlilik süresi dolmuş bildirim: `expired`; daha önce görülenden eski bildirim: `rollback`). `security` ayrıca kurulu sürüm imzalı en düşük sürümün altındaysa `true` olur.",
)
schemas["UpdateBody"] = obj({"enabled": BOOL}, description="Otomatik güncelleme denetimini aç/kapat.")
schemas["WizardProgress"] = obj(
    {"step": {"type": "string", "enum": WIZARD_STEPS}, "recovery_ack": BOOL, "skipped": arr({"type": "string", "enum": WIZARD_SKIPPABLE})},
    description="Sihirbazın kaldığı yer (kasa ayarı `setup.wizard`); yalnız yarıda kalan kurulumu sürdürmek içindir. Varsayılan: `step: recovery`, `recovery_ack: false`, `skipped: []`.",
)
schemas["WizardProgressBody"] = obj(
    {
        "step": opt({"type": "string", "enum": WIZARD_STEPS}),
        "recovery_ack": opt({"type": "boolean", "const": True}),
        "skipped": opt(arr({"type": "string", "enum": WIZARD_SKIPPABLE})),
    },
    description="Yalnız verilen alanlar değişir. `recovery_ack` yalnız `true` olabilir (geri alınamaz); `skipped` yinelenenleri tekilleştirilir ve yerine yazılır.",
)
schemas["SetupFinishBody"] = obj({"ack_no_device_key": opt(BOOL)}, description="Cihaz anahtarı kayıtlı değilse `ack_no_device_key: true` (kullanıcı parolayla devam etmeyi bilerek seçti) gerekir.")
schemas["SetupFinished"] = obj({"finished": {"type": "boolean", "const": True}, "device_key": BOOL})
schemas["SyncPacketAck"] = obj(
    {"status": {"type": "string", "enum": ["applied", "duplicate"]}, "ack_seq": INT, "ack_id": STR, "receipt": STR}
)
schemas["SyncControlAck"] = obj({"status": {"type": "string", "enum": ["applied", "duplicate"]}, "revision": INT})
schemas["SyncHeads"] = obj(
    {
        "group_id": STR,
        "control_revision": INT,
        "control_sha256": STR,
        "key_epoch": INT,
        "peers": {"type": "object", "additionalProperties": INT},
        "receipt": nul("string"),
        "keys_wanted": arr(STR, description="Anahtar kapsülü bekleyen cihaz kimlikleri (sıralı, en çok 64, kayıtlar 10 dk yaşar)."),
    },
    req=["group_id", "control_revision", "control_sha256", "key_epoch", "peers", "receipt", "keys_wanted"],
    description="`receipt` yalnız çağıran cihazın bu alıcıda uygulanmış paketi varsa base64url imzalı makbuzdur, aksi `null`. Test: `kapi-sync-io/tests/push.rs`.",
)
schemas["SyncStored"] = obj({"status": {"type": "string", "const": "stored"}})

# --- listenbrainz
schemas["LbListen"] = {
    "type": "object",
    "properties": {
        "listened_at": {"type": "integer", "minimum": 1033430400, "description": "`single`/`import`'ta zorunlu, şimdi+24 sa üst sınır; `playing_now`'da bulunmamalı."},
        "track_metadata": {
            "type": "object",
            "properties": {
                "artist_name": {"type": "string", "minLength": 1, "maxLength": 500},
                "track_name": {"type": "string", "minLength": 1, "maxLength": 500},
                "release_name": {"type": ["string", "null"], "maxLength": 500},
                "additional_info": {"type": "object", "additionalProperties": True},
            },
            "required": ["artist_name", "track_name"],
            "additionalProperties": False,
        },
    },
    "required": ["track_metadata"],
    "additionalProperties": True,
    "description": "Tek dinleme ≤ 10 240 bayt. Dinleme düzeyindeki ek anahtarlar yok sayılır.",
}
schemas["LbSubmitBody"] = obj(
    {"listen_type": {"type": "string", "enum": ["single", "playing_now", "import"]}, "payload": arr(ref("LbListen"), minItems=1, maxItems=1000)},
    description="`single`/`playing_now`: tam 1 dinleme ve gövde ≤ 16 384 bayt; `import`: 1–1000 dinleme.",
)
schemas["LbSubmitOk"] = obj({"status": {"type": "string", "const": "ok"}})
schemas["LbValidateToken"] = obj({"code": INT, "message": STR, "valid": BOOL, "user_name": opt(STR)}, description="Geçerli token: `valid: true` + `user_name`; geçersiz/scope'suz: `valid: false`, 200.")
schemas["LbListensPage"] = obj(
    {"payload": obj({"count": INT, "listens": arr({}), "user_id": STR, "playing_now": opt(BOOL)})},
    description="Her zaman boş sayfa (yazma-yalnız token geçmişi okuyamaz).",
)

# ---------------------------------------------------------------- responses
HDR_RETRY = {"Retry-After": {"description": "Saniye (veya IMF-fixdate değil; tamsayı).", "schema": INT}}
RESP_DESC = {
    400: "Geçersiz istek (doğrulama, gövde/başlık, Host denetimi).",
    401: "Kimlik yok/geçersiz.",
    403: "Yetki/CSRF/Origin/görünüm reddi.",
    404: "Bulunamadı.",
    405: "Yöntem desteklenmiyor (yolun başka yöntemi var).",
    409: "Çakışma / durum uygun değil.",
    413: "İstek gövdesi sınırı aşıldı.",
    422: "Sorgu bütçesi aşıldı.",
    426: "Protokol sürümü eski (UPGRADE_REQUIRED).",
    429: "Hız sınırı.",
    500: "İç hata (sabit gövde).",
    502: "Dış sunucu hatası.",
    503: "Kasa kilitli (veya hizmet yok).",
    504: "Kaynak bağlantı testi zaman aşımı.",
}
responses = {}
for code, d in RESP_DESC.items():
    r = {"description": d, "content": {"application/json": {"schema": ref("Error")}}}
    if code == 401:
        r["headers"] = {"WWW-Authenticate": {"description": "`Bearer` (yalnız bearer/çerez doğrulamasından gelen 401'lerde).", "schema": STR}}
    if code == 429:
        r["headers"] = dict(HDR_RETRY)
    if code == 405:
        r["headers"] = {"Allow": {"schema": STR}}
    responses[f"Error{code}"] = r
    responses[f"LbError{code}"] = {"description": d, "content": {"application/json": {"schema": ref("LbError")}}}
    if code == 429:
        responses[f"LbError{code}"]["headers"] = dict(HDR_RETRY)
    responses[f"SyncReject{code}"] = {"description": d, "content": {"application/json": {"schema": ref("SyncReject")}}}
    if code in (413, 429, 503):
        pass
responses["SyncReject429"]["headers"] = dict(HDR_RETRY)


def err(codes, kind="std"):
    pre = {"std": "Error", "lb": "LbError", "sync": "SyncReject"}[kind]
    return {str(c): {"$ref": f"#/components/responses/{pre}{c}"} for c in sorted(set(codes))}


# ---------------------------------------------------------------- operations
paths = {}
AUTH_SCHEMES = {
    "bearer": "bearerToken",
    "local-control": "localControl",
    "owner-session": "ownerSession",
    "app-session": "appSession",
    "setup-session": "setupSession",
    "lb-token": "lbToken",
    "device-signature": "deviceSignature",
}


def auth(principals, scope=None, view=None, note=None):
    a = {"principals": principals}
    if scope:
        a["scope"] = scope
    if view:
        a["view"] = view
    if note:
        a["note"] = note
    return a


ANON = auth(["none"])
READ = auth(["bearer", "owner-session"], "read", "token")
READ_APP = auth(["bearer", "owner-session", "app-session"], "read", "token")
CONTROL = auth(["bearer", "local-control", "owner-session"], "control")
ADMIN = auth(["bearer", "owner-session"], "admin")
ADMIN_OWNER = auth(["bearer", "owner-session"], "admin", "owner", "Token'ın görünümü `owner` olmalı.")
PUBLIC = auth(["none"], None, "public", "Kimlik yok; her zaman yerleşik `public` görünümü (varsayılan kapalı → 404).")


def security_of(a):
    ps = a["principals"]
    if ps == ["none"]:
        return []
    out = []
    for p in ps:
        if p == "none":
            out.append({})
            continue
        s = AUTH_SCHEMES[p]
        out.append({s: [a["scope"]] if (a.get("scope") and p in ("bearer",)) else []})
    return out


def jr(schema, desc="Başarılı."):
    return {"description": desc, "content": {"application/json": {"schema": schema}}}


def nocontent(desc="Başarılı, gövde yok."):
    return {"description": desc}


def param(name, where, schema, required=False, desc=None):
    p = {"name": name, "in": where, "required": required or where == "path", "schema": schema}
    if desc:
        p["description"] = desc
    return p


def body(schema, limit=None, ctype="application/json", required=True, desc=None):
    b = {"required": required, "content": {ctype: {"schema": schema}}}
    if desc:
        b["description"] = desc
    return b


def op(method, path, op_id, summary, a, success, errors, params=None, rbody=None, limit=None, extra=None, errkind="std"):
    o = {"operationId": op_id, "summary": summary, "x-kapi-auth": a}
    o["security"] = security_of(a)
    if params:
        o["parameters"] = params
    if rbody:
        o["requestBody"] = rbody
    if limit is not None:
        o["x-kapi-body-limit"] = limit
    resp = dict(success)
    resp.update(err(errors, errkind))
    o["responses"] = dict(sorted(resp.items()))
    if extra:
        o.update(extra)
    paths.setdefault(path, {})[method.lower()] = o


def P(name, schema=STR, **kw):
    return param(name, "path", schema, **kw)


def Q(name, schema=STR, req=False, desc=None):
    return param(name, "query", schema, required=req, desc=desc)


AUTHED = [401, 403, 503]  # every locked-gated authenticated /v1 route
LIMIT = lambda lo, hi, d: {"type": "integer", "minimum": lo, "maximum": hi, "default": d}

# ---- lifecycle
op("GET", "/health", "getHealth", "Sağlık denetimi (kilitliyken de 200; yalnız `status: ok`).", ANON, {"200": jr(ref("Health"))}, [])
op("POST", "/v1/identity", "postIdentity", "Kimlik kanıtı (HMAC; tray için).", ANON, {"200": jr(ref("IdentityProof"))}, [400, 413, 503],
   rbody=body(ref("IdentityBody")), limit=256)
op("POST", "/v1/unlock", "unlock", "Kasayı aç / parolayı doğrula.", auth(["none"], note="Parola gövdede; Host ve Origin denetimli; ortak giriş sayacı."), {"204": nocontent("Parola doğru.")},
   [400, 401, 403, 409, 413, 429, 503], rbody=body(ref("PasswordBody")), limit=4096,
   extra={"x-kapi-notes": "409 VAULT_KEYFILE_OLD kasa eski bir kapi sürümüyle oluşturulmuş (anahtar dosyası `format_version` farklı; parola doğru olabilir); 503 VAULT_OPEN_FAILED kasa parola dışı bir nedenle açılamadı. İkisi de giriş sayacına yazılmaz; gövde `{\"detail\": ..., \"code\": ...}` (sabit metin)."})
op("POST", "/v1/lock", "lock", "Kasayı kilitle (oturumlar silinir, SSE `locked`).", CONTROL, {"204": nocontent()}, AUTHED)
op("GET", "/v1/status", "getStatus", "Kapi ve kaynak durumu.", auth(["bearer", "local-control", "owner-session"], "read|control", "token"),
   {"200": jr(ref("Status"))}, AUTHED)
op("GET", "/v1/stream", "streamEvents", "SSE canlı akış (hello, now, usage, event, status, productivity, locked).", auth(["bearer", "owner-session"], "read", "token"),
   {"200": {"description": "text/event-stream; kimlik başına 4 eşzamanlı akış.", "content": {"text/event-stream": {"schema": {"type": "string"}}},
            "x-kapi-sse-events": {
                "hello": obj({"now": ref("NowState"), "status": ref("Status")}),
                "now": ref("NowState"),
                "usage": arr(ref("UsageHourRow")),
                "event": ref("Event"),
                "status": ref("Status"),
                "productivity": ref("Empty"),
                "locked": {"type": "null", "description": "Terminal çerçeve; akış biter."},
            }}},
   [401, 403, 429, 503])
op("POST", "/v1/pause", "pause", "Toplamayı duraklat.", CONTROL, {"204": nocontent()}, AUTHED + [400, 413], rbody=body(ref("PauseBody")), limit=16384)
op("POST", "/v1/resume", "resume", "Duraklatmayı kaldır.", CONTROL, {"204": nocontent()}, AUTHED + [400, 413],
   rbody=body({"type": "object", "additionalProperties": True}, required=False, desc="Gövde yok ya da bir JSON nesnesi (içeriği yok sayılır); `Content-Length: 0` iken içerik türü aranmaz."),
   limit=16384)

# ---- sources
SRC = P("name", desc="Kaynak adı: activitywatch, lastfm, listenbrainz, maloja, koito, trakt, steam, hardcover, scrobble, superproductivity.")
SRVROLE = [409]
op("GET", "/v1/sources", "listSources", "Kaynak listesi.", ADMIN, {"200": jr(arr(ref("SourceListItem")))}, AUTHED)
op("GET", "/v1/sources/{name}", "getSource", "Kaynak ayarları ve durumu (sırlar süzülür).", ADMIN, {"200": jr(ref("SourceDetail"))}, AUTHED + [404], params=[SRC])
op("PUT", "/v1/sources/{name}", "putSource", "Kaynak ayarlarını yaz.", ADMIN, {"200": jr(ref("SourceDetail"))}, AUTHED + [400, 404, 409, 413], params=[SRC],
   rbody=body(ref("SourceSettingsBody")), limit=16384,
   extra={"description": "409: sunucu rolünde yerel toplayıcı (`SERVER_ROLE_LOCAL_SOURCE`). Müzik kaynaklarında gövdedeki `replace_music_source: true` istek bayrağı (ayar değil) etkin başka müzik kaynağını aynı işlemde kapatır; bayraksız ikinci müzik kaynağını açmak `400`. `400 FIELD_INVALID` gövdesi ayarın reddedilme nedenini biliyorsa `reason` (kararlı snake_case) ve o nedene özgü sabit Türkçe `detail` taşır: `listenbrainz_username_required|listenbrainz_username_invalid|invalid_user_agent|lastfm_username_required|lastfm_username_invalid|lastfm_api_key_invalid|selfhosted_url_required|selfhosted_url_invalid|selfhosted_api_key_invalid|steam_api_key_invalid|steam_id_invalid|hardcover_token_invalid|superproductivity_url_invalid|superproductivity_token_invalid|superproductivity_timezone_invalid|trakt_app_invalid|another_music_source_enabled`; başka reddedilmelerde `reason` yoktur ve `detail` genel metindir."})
op("DELETE", "/v1/sources/{name}/data", "deleteSourceData", "Kaynağın olay ve anlık görüntülerini sil (ayarlar kalır).", ADMIN, {"200": jr(ref("SourceDeleted"))}, AUTHED + [404, 409], params=[SRC])
op("POST", "/v1/sources/{name}/test", "testSource", "Bağlantı testi (kayıtlı ya da aday ayarlarla).", ADMIN, {"200": jr(ref("SourceTestResult"))},
   AUTHED + [400, 404, 409, 413, 429, 504], params=[SRC],
   rbody=body(ref("SourceTestBody"), required=False, desc="Gövde yok/boş olabilir (`Content-Length: 0`)."), limit=2048,
   extra={"description": "Kaynak adı başına 3 sn hız sınırı (429 + Retry-After: 3)."})
TR = "Trakt cihaz-kodu yetkisi (yalnız `trakt`)."
op("GET", "/v1/sources/trakt/auth", "getTraktAuth", "Trakt yetki durumu.", ADMIN, {"200": jr(ref("TraktAuthState"))}, AUTHED + [400, 404, 409], extra={"description": TR})
op("POST", "/v1/sources/trakt/auth", "startTraktAuth", "Trakt cihaz kodu başlat.", ADMIN, {"200": jr(ref("TraktDeviceCode"))}, AUTHED + [400, 404, 409],
   extra={"description": TR + " 400 gövdesi `{detail: trakt_*}`; duraklatılmışken 409 `{detail: 'Toplama duraklatıldı'}`."})
op("DELETE", "/v1/sources/trakt/auth", "disconnectTraktAuth", "Trakt belirtecini iptal et.", ADMIN, {"200": jr(ref("TraktAuthState"))}, AUTHED + [400, 404, 409], extra={"description": TR})
op("GET", "/v1/sources/{name}/handoff", "getSourceHandoff", "Saklı devir kaydı.", ADMIN_OWNER, {"200": jr(ref("HandoffRecord"))}, AUTHED + [404], params=[SRC])
op("POST", "/v1/sources/{name}/release", "releaseSource", "Kaynağı başka cihaza/sunucuya devret.", ADMIN_OWNER, {"200": jr(ref("HandoffRecord"))},
   AUTHED + [400, 404, 409, 413], params=[SRC], rbody=body(ref("ReleaseBody")), limit=1024)
op("POST", "/v1/sources/{name}/claim", "claimSource", "Devir kaydını kabul et.", ADMIN_OWNER, {"200": jr(ref("Ownership"))},
   AUTHED + [400, 404, 409, 413], params=[SRC], rbody=body(ref("HandoffRecord")), limit=2000000)

# ---- now / timeline / usage
op("GET", "/v1/now", "getNow", "Anlık durum (slotlarda isteğe bağlı image_event).", READ_APP, {"200": jr(ref("NowStateImages"))}, AUTHED)
op("GET", "/public/now", "getPublicNow", "Anlık durum (public görünüm).", PUBLIC, {"200": jr(ref("NowState"))}, [400, 404])
TL = [
    Q("start", TS, desc="Saat dilimli ISO-8601, dahil."),
    Q("end", TS, desc="Saat dilimli ISO-8601, hariç; `start < end`."),
    Q("type", STR, desc="Virgülle ayrılmış EventType listesi."),
    Q("limit", LIMIT(1, 500, 50)),
    Q("cursor", STR, desc="Opak imleç (`next_cursor`)."),
]
op("GET", "/v1/timeline", "getTimeline", "Zaman çizelgesi (başlangıç zamanı azalan, sayfalı).", READ, {"200": jr(ref("TimelinePage"))}, AUTHED + [400, 422], params=TL)
op("GET", "/public/timeline", "getPublicTimeline", "Zaman çizelgesi (public görünüm; olaylar beyaz liste projeksiyonudur).", PUBLIC, {"200": jr(ref("PublicTimelinePage"))}, [400, 404, 422, 429], params=TL)
TZ = Q("tz", {"type": "string", "minLength": 1, "maxLength": 64}, desc="IANA saat dilimi; bu istek için kasa ayarını geçersiz kılar. Bilinmeyen ad `400 TIMEZONE_INVALID`.")
US = [
    Q("start", TS, desc="Varsayılan: bugün 00:00 (kasa/`tz` saat dilimi)."),
    Q("end", TS, desc="Varsayılan: yarın 00:00 (kasa/`tz` saat dilimi); aralık ≤ 366 gün."),
    Q("kind", {"type": "string", "enum": ["app", "domain"]}),
    Q("group", {"type": "string", "enum": ["total", "hour"], "default": "total"}),
    Q("limit", LIMIT(1, 500, 50), desc="Yalnız `group=total`'da uygulanır."),
    Q("device_id", {"type": "string", "minLength": 1, "maxLength": 128}),
    TZ,
]
USAGE_OK = jr({"type": "array", "items": {"oneOf": [ref("UsageTotal"), ref("UsageHourRow")]}}, "`group=total` → UsageTotal, `group=hour` → UsageHourRow dizisi.")
op("GET", "/v1/usage", "getUsage", "Uygulama/alan adı kullanımı.", READ, {"200": USAGE_OK}, AUTHED + [400, 422, 500], params=US)
op("GET", "/public/usage", "getPublicUsage", "Kullanım (public görünüm).", PUBLIC, {"200": USAGE_OK}, [400, 404, 422, 429, 500], params=US)
op("GET", "/v1/panel/overview", "getOverview", "Panel genel bakışı (durum + şimdi + bugünün ilk 10'u).", READ, {"200": jr(ref("Overview"))}, AUTHED + [400, 500], params=[TZ])

# ---- panel
HTML = lambda d: {"200": {"description": d, "content": {"text/html": {"schema": {"type": "string"}}}}}
op("GET", "/panel", "getPanel", "Panel sayfası (gömülü HTML; kilitliyken de sunulur).", ANON, HTML("Panel HTML."), [400], extra={"x-kapi-host-checked": True})
op("GET", "/panel/", "getPanelSlash", "Panel sayfası (`/panel` ile aynı).", ANON, HTML("Panel HTML."), [400], extra={"x-kapi-host-checked": True})
op("GET", "/panel/assets/{path}", "getPanelAsset", "Panel statik dosyası (içerik türü uzantıya göre).", ANON,
   {"200": {"description": "Dosya baytları (js, css, svg, png, ico, woff2, html, json, txt).", "content": {"*/*": {"schema": {"type": "string", "format": "binary"}}}}},
   [400, 404], params=[P("path", desc="`assets/` altında göreli yol (eğik çizgi içerebilir).")], extra={"x-kapi-path-greedy": True, "x-kapi-host-checked": True})
SESSION_HDR = {"Set-Cookie": {"description": "Giriş: `kapi_session` (HttpOnly) + `kapi_csrf` (https'te `__Host-` önekli).", "schema": STR}}
op("POST", "/v1/panel/login", "panelLogin", "Panel girişi (kilitliyse kasayı açar).", auth(["none"], note="Parola gövdede; Host ve Origin denetimli; ortak giriş sayacı."),
   {"204": {"description": "Giriş başarılı.", "headers": SESSION_HDR}}, [400, 401, 403, 409, 413, 429, 503], rbody=body(ref("PasswordBody")), limit=4096,
   extra={"x-kapi-notes": "409 VAULT_KEYFILE_OLD kasa eski bir kapi sürümüyle oluşturulmuş (anahtar dosyası `format_version` farklı; parola doğru olabilir); 503 VAULT_OPEN_FAILED kasa parola dışı bir nedenle açılamadı. İkisi de giriş sayacına yazılmaz; gövde `{\"detail\": ..., \"code\": ...}` (sabit metin)."})
op("POST", "/v1/panel/logout", "panelLogout", "Panel çıkışı (çerezleri siler).", auth(["owner-session", "bearer", "none"], note="Çerez oturumu varsa CSRF; Authorization varsa admin; oturumsuz her zaman 204."),
   {"204": {"description": "Çerezler `Max-Age=0` ile silinir.", "headers": {"Set-Cookie": {"schema": STR}}}}, [400, 401, 403])
op("GET", "/v1/panel/session", "getPanelSession", "Panel oturum durumu.", ANON, {"200": jr(ref("PanelSession"))}, [400])

# ---- app
APPFILE = {"200": {"description": "Gömülü `app/dist` dosyası ya da SPA geri düşüşü (`index.html`).", "content": {"*/*": {"schema": {"type": "string", "format": "binary"}}}},
           "302": {"description": "Oturum yok, sayfa isteği: `Location: /app/giris`.", "headers": {"Location": {"schema": STR}}}}
APPAUTH = auth(["owner-session", "app-session"], None, None, "`/app/giris*` (giriş sayfası) anonim; diğerleri oturum ister (sayfa → 302, dosya → 401).")
op("GET", "/app", "getApp", "Web uygulaması (SPA).", APPAUTH, APPFILE, [400, 401, 404], extra={"x-kapi-host-checked": True})
op("GET", "/app/", "getAppSlash", "Web uygulaması (SPA).", APPAUTH, APPFILE, [400, 401, 404], extra={"x-kapi-host-checked": True})
op("GET", "/app/{path}", "getAppFile", "Web uygulaması dosyası / SPA yolu / giriş sayfası.", APPAUTH, APPFILE, [400, 401, 404],
   params=[P("path", desc="Gömülü dosya adı veya SPA yolu (eğik çizgi içerebilir).")], extra={"x-kapi-path-greedy": True, "x-kapi-host-checked": True})
op("POST", "/v1/app/login", "appLogin", "Token'ı görünüme bağlı `/app` oturumuna çevir.", auth(["none"], note="Token gövdede (read yetkili); Host ve Origin denetimli; panel giriş sınırlayıcısını paylaşır."),
   {"204": {"description": "`kapi_app` (HttpOnly) + `kapi_app_csrf` çerezleri.", "headers": {"Set-Cookie": {"schema": STR}}}}, [400, 401, 403, 413, 429, 503],
   rbody=body(ref("AppLoginBody")), limit=4096)
op("POST", "/v1/app/local-login", "appLocalLogin", "Masaüstü uygulaması için tek kullanımlık, 30 sn'lik giriş kodu üret (parolasız, salt okunur yerel oturum; 7.3).",
   auth(["local-control"], note="Yalnız `Authorization: Bearer kapi_local_...` (başka token/çerez kabul edilmez); TCP eşi ve Host loopback, sunucu rolünde yok; gövde yok ya da `{}`; kilitliyse 503."),
   {"200": jr(ref("LocalLoginCode"), "`code`: 43 karakter base64url; en çok 8 açık kod, bellekte, tek kullanımlık. `Cache-Control: no-store`.")}, [400, 401, 403, 413, 429, 503],
   rbody=body(obj({}), required=False), limit=256)
op("GET", "/app/local-login", "appLocalLoginRedeem", "Giriş kodunu salt okunur yerel `/app` oturumuna çevir (7.3).",
   auth(["none"], note="Kod sorguda (`?code=`); TCP eşi ve Host loopback, sunucu rolünde yok. İki adım: `?code=` tek başına (iyi biçimli kod) → 200 çerezsiz, `no-store` ara sayfa (`<meta refresh>` ile `&step=2`'ye; kod harcanmaz); `&step=2` → geçerli kod 303 `/app/` + `kapi_app` çerezleri; geçersiz/kullanılmış/süresi dolmuş/bozuk → 303 `/app/giris` (ayırt edilemez)."),
   {"200": {"description": "Adım 1: çerezsiz ara sayfa; tarayıcıyı `/app/local-login?code=…&step=2`'ye yönlendirir (çapraz site başlatılan gezintide `SameSite=Strict` çerezler atılabildiği için adım 2 aynı siteden başlar). `Cache-Control: no-store`.", "content": {"text/html": {"schema": STR}}},
    "303": {"description": "`Location: /app/` (oturum çerezleriyle) ya da `/app/giris` (çerezsiz). `Cache-Control: no-store`, `Referrer-Policy: no-referrer`.", "headers": {"Location": {"schema": STR}, "Set-Cookie": {"schema": STR}}}},
   [400, 403, 429], params=[Q("code", STR, desc="Tek kullanımlık giriş kodu (`POST /v1/app/local-login`)."), Q("step", STR, desc="`2`: kodu tüket ve oturum aç; yoksa ara sayfa.")], extra={"x-kapi-host-checked": True})
op("POST", "/v1/app/logout", "appLogout", "`/app` oturumunu kapat.", auth(["app-session", "none"], note="Oturum varsa CSRF zorunlu; yoksa her zaman 204."),
   {"204": {"description": "Çerezler silinir.", "headers": {"Set-Cookie": {"schema": STR}}}}, [400, 403])
op("GET", "/v1/app/session", "getAppSession", "`/app` oturum durumu.", ANON, {"200": jr(ref("AppSession"))}, [400])

# ---- tokens, rules
op("GET", "/v1/tokens", "listTokens", "Token listesi (iptal edilmişler dahil; gizli değer yok).", ADMIN, {"200": jr(arr(ref("TokenInfo")))}, AUTHED)
op("POST", "/v1/tokens", "createToken", "Token oluştur.", ADMIN, {"201": jr(ref("TokenCreated"), "Oluşturuldu.")}, AUTHED + [400, 413], rbody=body(ref("TokenBody")), limit=16384)
op("DELETE", "/v1/tokens/{id}", "revokeToken", "Token'ı iptal et (SSE akışlarını kapatır).", ADMIN, {"204": nocontent()}, AUTHED + [404], params=[P("id")])
op("GET", "/v1/rules", "listRules", "Saklamama kuralları.", ADMIN, {"200": jr(arr(ref("Rule")))}, AUTHED)
op("POST", "/v1/rules", "addRule", "Saklamama kuralı ekle.", ADMIN, {"201": jr(ref("Empty"), "Eklendi (zaten varsa da 201).")}, AUTHED + [400, 413], rbody=body(ref("RuleBody")), limit=16384)
op("DELETE", "/v1/rules", "deleteRule", "Saklamama kuralı sil (gövdeli DELETE).", ADMIN, {"204": nocontent()}, AUTHED + [400, 404, 413], rbody=body(ref("RuleBody")), limit=16384)

# ---- device
op("GET", "/v1/settings", "getSettings", "Kasa ayarları (şimdilik saat dilimi).", ADMIN_OWNER, {"200": jr(ref("Settings"))}, AUTHED + [404, 500])
op("PUT", "/v1/settings", "putSettings", "Kasa saat dilimini yaz (dönem sınırları yerel takvimle hesaplanır; senkronlanmaz).", ADMIN_OWNER, {"200": jr(ref("Settings"))}, AUTHED + [400, 404, 413], rbody=body(ref("SettingsBody")), limit=256)
# ---- export (P.5)
EXPORT_KINDS = ["setting", "device", "sync_device", "source", "view", "view_rule", "store_rule", "token", "pause", "media", "snapshot", "usage", "event"]
EXPORT_OK = {
    "description": "Akış olarak indirilen dışa aktarma (parçalı, `Content-Length` yok). `Content-Disposition: attachment; filename=\"kapi-export-<UTC tarih>[-<kind>].<ndjson|csv>\"`. Sırlar (API anahtarı, OAuth belirteci, parola, kurtarma anahtarı, senkron anahtarları, oturumlar, token özetleri, görsel baytları) hiçbir biçimde çıkmaz.",
    "headers": {"Content-Disposition": {"schema": STR, "description": "attachment; filename=..."}},
    "content": {
        "application/x-ndjson": {"schema": {"type": "string", "description": "İlk satır `{\"type\":\"meta\", ...}`, sonra her kayıt bir satır `{\"type\":\"<kind>\", ...}`, son satır `{\"type\":\"end\",\"records\":N}` (yoksa dışa aktarma yarıda kesilmiştir)."}},
        "text/csv": {"schema": {"type": "string", "description": "Başlık satırı + RFC 4180 satırları (CRLF); `=`, `+`, `-`, `@` ile başlayan metin hücreleri `'` ile kaçırılır."}},
    },
}
EXPORT_PARAMS = [
    Q("format", {"type": "string", "enum": ["ndjson", "csv"], "default": "ndjson"}, desc="`csv` için `kind` zorunludur. Bilinmeyen değer `400 EXPORT_FORMAT`."),
    Q("kind", {"type": "string", "enum": EXPORT_KINDS}, desc="Tek kayıt türü (NDJSON'da yoksa hepsi). Bilinmeyen değer, ya da `format=csv` iken eksik `kind`, `400 EXPORT_KIND`."),
    Q("start", TS, desc="Saat dilimli ISO-8601, dahil; yalnız `event`, `usage`, `pause` türlerine uygulanır. Geçersiz değer `400 EXPORT_RANGE`."),
    Q("end", TS, desc="Saat dilimli ISO-8601, hariç; `start < end` olmalı (`400 EXPORT_RANGE`)."),
]
op("GET", "/v1/export", "exportData", "Veriyi dışa aktar (NDJSON ya da tek tür CSV; owner görünümü; sırlar hariç).", ADMIN_OWNER, {"200": EXPORT_OK}, AUTHED + [400, 404, 409, 429], params=EXPORT_PARAMS,
   extra={"description": "Aynı anda tek dışa aktarma (ikincisi `409 EXPORT_BUSY`) ve dakika başına sınır (`429` + `Retry-After`). Görünüm filtresi uygulanmaz (owner verisi). Sayfa sayfa okunur; bir dışa aktarma tek anlık görüntü değildir. Ayrıntı: docs/DISA-AKTARMA.md."})

op("GET", "/v1/device", "getDevice", "Bu cihazın kimliği ve adı.", ADMIN_OWNER, {"200": jr(ref("Device"))}, AUTHED)
op("PUT", "/v1/device", "putDevice", "Cihazı yeniden adlandır (SSE akışlarını kapatır).", ADMIN_OWNER, {"200": jr(ref("Device"))}, AUTHED + [400, 413], rbody=body(ref("DeviceBody")), limit=1024)
op("GET", "/v1/device/key", "getDeviceKey", "Bu cihazın anahtarı anahtar zincirinde kayıtlı mı (7.4d onarım).", ADMIN_OWNER, {"200": jr(ref("DeviceKeyStatus"))}, AUTHED + [404], extra={"x-kapi-notes": "404: bu çekirdekte masaüstü anahtar zinciri bağlayıcısı yok (sunucu rolü)."})
op("POST", "/v1/device/key", "postDeviceKey", "Kasa parolayla açıkken cihaz anahtarını anahtar zincirine kaydet (7.4d onarım; kapi sonraki açılışta kendiliğinden açılır).", ADMIN_OWNER, {"200": jr(ref("DeviceKeyEnrolled"))}, AUTHED + [400, 404, 409, 413, 504],
   rbody=body(obj({}), required=False, desc="Gövde yok ya da `{}`."), limit=256,
   extra={"x-kapi-notes": "404 bu çekirdekte masaüstü anahtar zinciri bağlayıcısı yok (sunucu rolü); 409 DEVICE_KEYRING_UNAVAILABLE anahtar zinciri yok/yazılamadı; 504 DEVICE_KEYRING_TIMEOUT 20 sn içinde yanıt yok. Parolasız yerel oturum (7.3) `403 PASSWORD_REQUIRED`; yönetim oturumu için önce `POST /v1/panel/login`."})

op("GET", "/v1/update", "getUpdate", "Güncelleme denetiminin durumu (7.5a, K28; önbellekten, ağa çıkmaz).", auth(["bearer", "local-control", "owner-session", "app-session"], "admin|control", "owner", "Token'ın görünümü `owner` olmalı. Tepsinin yerel `control` yetkisi ve parolasız yerel uygulama oturumu (7.5c) yalnız okuyabilir."), {"200": jr(ref("UpdateStatus"))}, AUTHED + [404], extra={"x-kapi-notes": "404: bu çekirdekte güncelleme hizmeti yok."})
op("PUT", "/v1/update", "putUpdate", "Otomatik güncelleme denetimini aç/kapat (varsayılan açık); yeni durumu döner.", ADMIN_OWNER, {"200": jr(ref("UpdateStatus"))}, AUTHED + [400, 404, 413], rbody=body(ref("UpdateBody")), limit=256,
   extra={"x-kapi-notes": "Denetim GitHub'a IP adresi ve `kapi/<sürüm>` kullanıcı aracısını gönderir; kasa verisi gitmez (docs/PAKETLEME.md)."})

op("POST", "/v1/update/check", "checkUpdate", "\"Şimdi denetle\" (7.5c): imzalı güncelleme denetimini hemen bir kez çalıştırır; `GET /v1/update` ile aynı gövdeyi döner.", auth(["bearer", "local-control", "owner-session", "app-session"], "admin|control", "owner", "Token'ın görünümü `owner` olmalı. Tepsinin yerel `control` yetkisi ve parolasız yerel uygulama oturumu (CSRF'li) da çağırabilir: veri değiştirmez, yalnız arka plan denetiminin yaptığı dış isteği tetikler."), {"200": jr(ref("UpdateStatus"))}, AUTHED + [404, 409, 429],
   extra={"x-kapi-notes": "Gövde yok. 200: denetim çalıştı; başarısızsa (ağ, imza, yer tutucu anahtar `no_key` ...) durum `error` kodunu taşır. 409 UPDATE_DISABLED: otomatik denetim kapalı. 429 + Retry-After: sunucu genelinde dakikada en fazla bir elle denetim. 404: bu çekirdekte güncelleme hizmeti yok. İstek en çok ~40 sn sürebilir; GitHub'a IP adresi ve `kapi/<sürüm>` kullanıcı aracısı gider (docs/PAKETLEME.md)."})

# ---- views
VID = P("id")
op("GET", "/v1/views", "listViews", "Görünümler.", ADMIN, {"200": jr(arr(ref("View")))}, AUTHED)
op("POST", "/v1/views", "createView", "Görünüm oluştur.", ADMIN, {"201": jr(ref("View"), "Oluşturuldu.")}, AUTHED + [400, 409, 413], rbody=body(ref("CreateViewBody")), limit=16384)
op("GET", "/v1/views/{id}", "getView", "Görünüm.", ADMIN, {"200": jr(ref("View"))}, AUTHED + [404], params=[VID])
op("PUT", "/v1/views/{id}", "updateView", "Görünümü güncelle (`owner` → 409).", ADMIN, {"200": jr(ref("View"))}, AUTHED + [400, 404, 409, 413], params=[VID], rbody=body(ref("UpdateViewBody")), limit=16384)
op("DELETE", "/v1/views/{id}", "deleteView", "Görünümü sil (yerleşik/aktif token'lı → 409).", ADMIN, {"204": nocontent()}, AUTHED + [404, 409], params=[VID])
op("POST", "/v1/views/{id}/rules", "addViewRule", "Görünüme gizleme kuralı ekle.", ADMIN, {"201": jr(ref("ViewRule"), "Eklendi.")}, AUTHED + [400, 404, 409, 413], params=[VID], rbody=body(ref("ViewRuleBody")), limit=16384)
op("DELETE", "/v1/views/{id}/rules", "removeViewRule", "Görünümden gizleme kuralı sil (gövdeli DELETE).", ADMIN, {"204": nocontent()}, AUTHED + [400, 404, 409, 413], params=[VID], rbody=body(ref("ViewRuleBody")), limit=16384)

# ---- media
EID = P("event_id", {"type": "string", "maxLength": 200})
MEDIA_NOTE = {"description": "Okuma uçları asla ağa çıkmaz; yalnız önbelleği okur. Kabul kovası: patlama 32, 8/sn, eşzamanlı 4 (429 + Retry-After: 1)."}
op("GET", "/v1/media/config", "getMediaConfig", "Medya zenginleştirme ayarı.", ADMIN_OWNER, {"200": jr(ref("MediaConfig"))}, AUTHED + [404])
op("PUT", "/v1/media/config", "putMediaConfig", "Medya ayarını yaz (tam yazım).", ADMIN_OWNER, {"200": jr(ref("MediaConfig"))}, AUTHED + [400, 404, 413], rbody=body(ref("MediaConfigBody")), limit=8192)
op("DELETE", "/v1/media/tmdb/token", "deleteTmdbToken", "TMDB belirtecini sil (TMDB'yi kapatır).", ADMIN_OWNER, {"204": nocontent()}, AUTHED + [404])
op("POST", "/v1/media/tmdb/test", "testTmdb", "TMDB bağlantı testi.", ADMIN_OWNER, {"200": jr(ref("MediaTestResult"))}, AUTHED + [400, 404, 409, 413, 429],
   rbody=body(ref("Empty")), limit=256, extra={"description": "Gövde `{}` (başka alan 400). Medya işi kovası: patlama 4, 1/sn, eşzamanlı 1."})
op("POST", "/v1/media/events/{event_id}/enrich", "enrichMediaEvent", "Olayı TMDB/MusicBrainz ile zenginleştir.", ADMIN_OWNER, {"200": jr(ref("MediaMetadata"))},
   AUTHED + [400, 404, 409, 413, 429], params=[EID], rbody=body(ref("Empty")), limit=256)
IMG = {"200": {"description": "Önbellekteki görsel baytları.", "content": {"image/jpeg": {"schema": {"type": "string", "format": "binary"}}},
               "headers": {"Content-Security-Policy": {"schema": STR}, "Content-Disposition": {"schema": STR}, "Cross-Origin-Resource-Policy": {"schema": STR}}}}
op("GET", "/public/media/events/{event_id}", "getPublicMediaMeta", "Olay medya meta verisi (public).", PUBLIC, {"200": jr(ref("MediaMetadata"))}, [400, 404, 429], params=[EID], extra=MEDIA_NOTE)
op("GET", "/v1/media/events/{event_id}", "getMediaMeta", "Olay medya meta verisi.", READ, {"200": jr(ref("MediaMetadata"))}, AUTHED + [404, 429], params=[EID], extra=MEDIA_NOTE)
op("GET", "/public/media/events/{event_id}/image", "getPublicMediaImage", "Olay görseli (public).", PUBLIC, IMG, [400, 404, 429], params=[EID], extra=MEDIA_NOTE)
op("GET", "/v1/media/events/{event_id}/image", "getMediaImage", "Olay görseli.", READ, IMG, AUTHED + [404, 429], params=[EID], extra=MEDIA_NOTE)
op("GET", "/v1/image/events/{event_id}", "getImageProxy", "Görsel vekili (kapi dış CDN'den çeker; istemci URL veremez).", READ_APP,
   {"200": {"description": "Görsel baytları (jpeg|png|webp|gif).", "content": {t: {"schema": {"type": "string", "format": "binary"}} for t in ("image/jpeg", "image/png", "image/webp", "image/gif")}}},
   AUTHED + [400, 404, 429, 502], params=[EID], extra={"description": "Sorgu parametresi kabul edilmez (400). Dış çekim kapısı 4 eşzamanlı (429 + Retry-After: 1)."})
op("GET", "/v1/image/discover/{kind}/{tmdb_id}", "getDiscoverImage", "Keşif afişi: yalnız aynı token'a aynı görünümde `recommendations`/`similar` ile gösterilmiş başlığın afişi (istemci dosya adı ya da URL veremez).", READ_APP,
   {"200": {"description": "Görsel baytları (jpeg|png|webp|gif); `GET /v1/image/events/{id}` ile aynı başlıklar.", "content": {t: {"schema": {"type": "string", "format": "binary"}} for t in ("image/jpeg", "image/png", "image/webp", "image/gif")}}},
   AUTHED + [400, 404, 429, 502],
   params=[P("kind", {"type": "string", "enum": ["movie", "show"]}), P("tmdb_id", {"type": "string", "pattern": "^[0-9]{1,10}$"})],
   extra={"description": "Sunucu RAM'inde son gösterilen en çok 512 `(token, kind, tmdb_id)` afiş referansı tutulur; eşlemede olmayan, görünümü değişen, geçersiz `kind`/`tmdb_id` her şey 404'tür (açık TMDB vekili değil). Sorgu parametresi kabul edilmez (400). Dış çekim kapısı 4 eşzamanlı (429 + Retry-After: 1)."})

# ---- summary / stats
DEV = Q("device_id", {"type": "string", "minLength": 1, "maxLength": 128})
JOBOK = {"200": jr(ref("SummaryResult"), "Sonuç."), "202": jr(ref("JobPending"), "Hesap bitmedi.")}
JOBERR = AUTHED + [400, 404, 409, 422, 429]
op("GET", "/v1/summary", "getSummary", "Aylık/yıllık özet (200 sonuç ya da 202 iş).", READ_APP, JOBOK, AUTHED + [400, 409, 422, 429],
   params=[Q("year", {"type": "integer", "minimum": 1970, "maximum": 9998}, req=True), Q("month", {"type": "integer", "minimum": 1, "maximum": 12}), Q("limit", LIMIT(1, 20, 10)), DEV, TZ])
op("GET", "/v1/summary/jobs/{id}", "getSummaryJob", "Özet/istatistik işini ilerlet.", READ_APP,
   {"200": jr({"oneOf": [ref("SummaryResult"), ref("StatsSummary"), ref("StatsDetail"), ref("StatsSeries"), ref("StatsTop"), ref("Wrapped"), ref("WrappedMonthly"), ref("WrappedDayParts"), ref("WrappedBusiestDays"), ref("WrappedGenres")]}, "Sonuç (işi başlatan uca bağlı)."), "202": jr(ref("JobPending"), "Hesap bitmedi.")},
   JOBERR, params=[P("id", desc="Uuid (`job_id`).")])
op("DELETE", "/v1/summary/jobs/{id}", "cancelSummaryJob", "İşi iptal et.", READ_APP, {"204": nocontent()}, AUTHED + [404, 429], params=[P("id")])
PERIOD = Q("period", {"type": "string", "description": "`2026` | `2026-11` | `2026-W47` | `2026-11-19` (kasa/`tz` saat diliminin yerel takvimi)."})
STATS_ERR = AUTHED + [400, 409, 422, 429]
op("GET", "/v1/stats/summary", "getStatsSummary", "Dönem özeti (gün/hafta/ay/yıl).", READ_APP, {"200": jr(ref("StatsSummary")), "202": jr(ref("JobPending"), "Hesap bitmedi.")}, STATS_ERR,
   params=[param("period", "query", PERIOD["schema"], True), Q("limit", LIMIT(1, 20, 10)), DEV, Q("compare", {"type": "string", "enum": ["true", "false", "1", "0"]}), TZ])
op("GET", "/v1/stats/detail/{section}", "getStatsDetail", "Tek alanın ayrıntısı.", READ_APP, {"200": jr(ref("StatsDetail")), "202": jr(ref("JobPending"), "Hesap bitmedi.")}, STATS_ERR + [404],
   params=[P("section", {"type": "string", "enum": ["music", "watch", "games", "books", "usage", "work"]}), param("period", "query", PERIOD["schema"], True), Q("limit", LIMIT(1, 100, 10)), DEV,
           Q("compare", {"type": "string", "enum": ["true", "false", "1", "0"]}), TZ])
op("GET", "/v1/stats/series", "getStatsSeries", "Serbest aralıkta kova serisi.", READ_APP, {"200": jr(ref("StatsSeries")), "202": jr(ref("JobPending"), "Hesap bitmedi.")}, STATS_ERR,
   params=[Q("period", PERIOD["schema"], desc="`period` ya da `start`+`end`."), Q("start", {"type": "string"}, desc="YYYY-MM-DD"), Q("end", {"type": "string"}, desc="YYYY-MM-DD, hariç"),
           Q("bucket", {"type": "string", "enum": ["hour", "day", "week", "month"]}), DEV, TZ])
op("GET", "/v1/stats/top", "getStatsTop", "Tek sıralama (serbest aralık ya da `period=all`).", READ_APP, {"200": jr(ref("StatsTop")), "202": jr(ref("JobPending"), "Hesap bitmedi.")}, STATS_ERR + [403],
   params=[Q("kind", {"type": "string", "enum": STATS_RANKS}, req=True), Q("period", {"type": "string", "description": "Ya da `all`."}), Q("start", STR), Q("end", STR), Q("limit", LIMIT(1, 100, 10)), DEV, TZ])
op("GET", "/v1/wrapped/{year}", "getWrapped", "Yıllık öne çıkanlar (8.3).", READ_APP, {"200": jr(ref("Wrapped")), "202": jr(ref("JobPending"), "Hesap bitmedi.")}, STATS_ERR,
   params=[P("year", {"type": "string", "pattern": "^[0-9]{4}$", "description": "1970 ile içinde bulunulan yerel yıl arası; gelecek yıl 400."}), TZ])
_WYEAR = P("year", {"type": "string", "pattern": "^[0-9]{4}$", "description": "1970 ile içinde bulunulan yerel yıl arası; gelecek yıl 400."})
for _path, _id, _summary, _schema in [
    ("monthly-top", "getWrappedMonthlyTop", "Yılın her ayı için ilk 5 (K19).", "WrappedMonthly"),
    ("day-parts", "getWrappedDayParts", "Günün bölümlerine göre dağılım (K19).", "WrappedDayParts"),
    ("busiest-days", "getWrappedBusiestDays", "En yoğun günler (K19).", "WrappedBusiestDays"),
    ("genres", "getWrappedGenres", "Kayıtlı olaylardaki türler (K19).", "WrappedGenres"),
]:
    op("GET", "/v1/wrapped/{year}/" + _path, _id, _summary, READ_APP, {"200": jr(ref(_schema)), "202": jr(ref("JobPending"), "Hesap bitmedi.")}, STATS_ERR, params=[_WYEAR, TZ])

# ---- discover
DISC = AUTHED + [400, 429]
op("GET", "/v1/discover/continue", "getDiscoverContinue", "Yarım kalan diziler ve sıradaki bölüm.", READ_APP, {"200": jr(ref("ContinueResponse"))}, DISC + [404], params=[Q("limit", LIMIT(1, 12, 10))])
op("GET", "/v1/discover/calendar", "getDiscoverCalendar", "Yaklaşan bölümler ve takip edilen filmlerin çıkış tarihleri (TMDB gerekir).", READ_APP, {"200": jr(ref("CalendarResponse"))}, DISC + [404, 409, 502], params=[Q("days", LIMIT(1, 90, 30))])
op("GET", "/v1/discover/recommendations", "getDiscoverRecommendations", "TMDB önerileri (TMDB gerekir).", READ_APP, {"200": jr(ref("TitleList"))}, DISC + [404, 409, 502],
   params=[Q("kind", {"type": "string", "enum": ["movie", "show"]}, desc="`tmdb_id` ile birlikte verilir."), Q("tmdb_id", {"type": "integer", "minimum": 1, "maximum": 2147483647}), Q("limit", LIMIT(1, 20, 10))])
op("GET", "/v1/discover/similar", "getDiscoverSimilar", "Benzer içerik (TMDB gerekir).", READ_APP, {"200": jr(ref("TitleList"))}, DISC + [404, 409, 502],
   params=[Q("kind", {"type": "string", "enum": ["movie", "show"]}, req=True), Q("tmdb_id", {"type": "integer", "minimum": 1, "maximum": 2147483647}, req=True), Q("limit", LIMIT(1, 20, 10))])

# 7.2 (K29) takip listesi: kasada şifreli, senkronlanmaz, dışa aktarılmaz
FOLLOW_PATH = [P("kind", {"type": "string", "enum": ["movie", "show"]}), P("tmdb_id", {"type": "string", "pattern": "^[0-9]{1,10}$"})]
ADMIN_OWNER_LOCAL = auth(["bearer", "owner-session", "app-session"], "admin", "owner", "Token'ın görünümü `owner` olmalı. `app-session` yalnızca parolasız yerel masaüstü oturumudur (`kind=local`, CSRF'li) ve yalnız bu iki uca yazabilir; görünüme bağlı `/app` oturumu 403.")
op("GET", "/v1/discover/follows", "getDiscoverFollows", "Takip listesi (görünümün görebildiği başlıklar).", READ_APP, {"200": jr(ref("FollowList"))}, DISC + [404],
   extra={"description": "Sahip görünümü tüm takipleri görür; başka görünüm yalnız kendi görünür izleme geçmişindeki başlıkları. TMDB yapılandırılmışsa ad ve afişler doldurulur (önbellekli, en çok 16 dizi + 8 film); yapılandırılmamışsa liste yine döner."})
op("PUT", "/v1/discover/follows/{kind}/{tmdb_id}", "putDiscoverFollow", "Diziyi ya da filmi takip et (idempotent; bırakılmış diziyi yeniden takibe alır).", ADMIN_OWNER_LOCAL, {"200": jr(ref("FollowState"))},
   AUTHED + [400, 404, 409, 413], params=FOLLOW_PATH, rbody=body(ref("FollowBody"), required=False), limit=1024,
   extra={"description": "TMDB'ye sorulmaz; kimlik doğrulanmaz (bilinmeyen kimlik takvimde satır üretmez). Liste dolu ve eski bırakma kaydı kalmamışsa 409 `CONFLICT` (en çok 500 kayıt). Geçersiz `kind`/`tmdb_id` 404; sorgu parametresi 400."})
op("DELETE", "/v1/discover/follows/{kind}/{tmdb_id}", "deleteDiscoverFollow", "Takibi bırak (idempotent). Dizi `bırakıldı` diye kaydedilir: izleme geçmişi diziyi takvime geri getirmez.", ADMIN_OWNER_LOCAL, {"200": jr(ref("FollowState"))},
   AUTHED + [400, 404, 409], params=FOLLOW_PATH,
   extra={"description": "Film kaydı silinir (geçmişten türeyen film satırı yoktur). Bırakılan diziyi yeniden takibe almak `PUT` ile olur."})

# ---- productivity
CUR = Q("cursor", STR)
op("GET", "/v1/productivity", "listProductivity", "Super Productivity görev anlık görüntüleri.", READ, {"200": jr(ref("ProductivityTaskPage"))}, AUTHED + [400, 422], params=[Q("limit", LIMIT(1, 100, 50)), CUR])
op("GET", "/v1/productivity/worklog", "listWorklog", "Super Productivity çalışma günleri.", READ, {"200": jr(ref("ProductivityDayPage"))}, AUTHED + [400, 422],
   params=[Q("start", STR, True, "YYYY-MM-DD"), Q("end", STR, True, "YYYY-MM-DD, hariç; 1 ≤ gün ≤ 366"), Q("limit", LIMIT(1, 100, 50)), CUR])

# ---- sync (owner)
SYNC = AUTHED + [400, 409, 413]
SYNCA = ADMIN_OWNER
EMPTY = body(ref("SyncEmptyBody"))
SYNCW = auth(["bearer", "owner-session", "setup-session"], "admin", "owner", "Token'ın görünümü `owner` olmalı. `setup-session`: masaüstü sihirbazı (7.6, \"bu bilgisayarı bağla\"); yalnız bu uçlar: durum, `join`, `join-confirm`, `join-finish`, `PUT push-target`.")
op("GET", "/v1/vds", "getVds", "Bu bilgisayarın bağlı olduğu VDS (7.6; yerel/B; ağa çıkmaz).", auth(["bearer", "local-control", "owner-session", "app-session", "setup-session"], "read|control", "owner", "Token'ın görünümü `owner` olmalı. Tepsi/kabuk yerel `control` yetkisiyle okur."), {"200": jr(ref("VdsStatus"))}, AUTHED)
VDS_READ_AUTH = auth(["bearer", "local-control", "owner-session", "app-session", "setup-session"], "read|control", "owner", "Token'ın görünümü `owner` olmalı. Tepsi/kabuk yerel `control` yetkisiyle okur.")
op("GET", "/v1/vds/read-mode", "getVdsReadMode", "B bilgisayarın okuma biçimi (K31): önbellek ya da tam kopya; ağa çıkmaz.", VDS_READ_AUTH, {"200": jr(ref("VdsReadMode"))}, AUTHED)
op("PUT", "/v1/vds/read-mode", "putVdsReadMode", "Okuma biçimini seç (K31); yeni değeri döner. `full`'a geçmek tutulan yanıtları siler.",
   auth(["bearer", "owner-session", "setup-session"], "admin", "owner", "Token'ın görünümü `owner` olmalı. `setup-session`: masaüstü sihirbazı. Parolasız yerel `/app` oturumu YAZAMAZ (veri konumunu ve indirmeyi değiştirir; parola ister)."),
   {"200": jr(ref("VdsReadMode"))}, AUTHED + [400, 413], rbody=body(ref("VdsReadModeBody")), limit=256)
op("DELETE", "/v1/vds/copy", "deleteVdsCopy", "Bu bilgisayardaki tam kopyayı sil (K37): başka yazarlardan içe alınan veri silinir, içe aktarma konumları sıfırlanır; sayıları döner.",
   auth(["bearer", "owner-session"], "admin", "owner", "Token'ın görünümü `owner` olmalı. Parolasız yerel `/app` oturumu ve kurulum oturumu ÇAĞIRAMAZ (`403 PASSWORD_REQUIRED`; veri silme). Yalnız `read_mode=cache` iken (`409 COPY_ACTIVE`) senkron klasörü yokken (`409 COPY_FOLDER`) ve VDS'in kendisinde değil (`409 COPY_SERVER`)."),
   {"200": jr(ref("VdsCopyRemoved"))}, AUTHED + [409])
op("GET", "/v1/sync/status", "getSyncStatus", "Senkron durumu (içeriksiz).", SYNCW, {"200": jr(ref("SyncStatus"))}, AUTHED)
op("POST", "/v1/sync/enable", "enableSync", "Senkronu aç / klasörü ayarla.", SYNCA, {"200": jr(ref("SyncStatus"))}, SYNC + [429], rbody=body(ref("SyncEnableBody")), limit=8192)
op("POST", "/v1/sync/resume", "resumeSync", "Çalıştırıcıyı sürdür.", SYNCA, {"200": jr(ref("SyncStatus"))}, SYNC, rbody=EMPTY, limit=256)
op("POST", "/v1/sync/disable", "disableSync", "Çalıştırıcıyı durdur.", SYNCA, {"200": jr(ref("SyncStatus"))}, SYNC, rbody=EMPTY, limit=256)
op("PUT", "/v1/sync/folder", "putSyncFolder", "Senkron klasörünü değiştir.", SYNCA, {"200": jr(ref("SyncStatus"))}, SYNC, rbody=body(ref("SyncFolderBody")), limit=8192)
op("POST", "/v1/sync/invite", "createSyncInvite", "Eşleştirme daveti üret.", SYNCA, {"200": jr(ref("SyncInvite"))}, SYNC, rbody=EMPTY, limit=256)
op("POST", "/v1/sync/request", "openSyncRequest", "Katılım isteğini aç (yetki vermez).", SYNCA, {"200": jr(ref("SyncRequestInfo"))}, SYNC, rbody=body(ref("SyncRequestBody")), limit=16384)
op("POST", "/v1/sync/approve", "approveSyncDevice", "Cihazı onayla (parmak izi karşılaştırılır).", SYNCA, {"200": jr(ref("SyncOffer"))}, SYNC, rbody=body(ref("SyncApproveBody")), limit=1024)
op("POST", "/v1/sync/reject", "rejectSyncPairing", "Açık daveti reddet.", SYNCA, {"204": nocontent()}, SYNC, rbody=EMPTY, limit=256)
op("POST", "/v1/sync/finalize", "finalizeSyncPairing", "Eşleştirmeyi tamamla (owner).", SYNCA, {"200": jr(ref("SyncFinalized"))}, SYNC, rbody=body(ref("SyncConfirmBody")), limit=380000)
op("POST", "/v1/sync/join", "joinSyncGroup", "Gruba katılmayı başlat (katılan cihaz).", SYNCW, {"200": jr(ref("SyncJoinStarted"))}, SYNC, rbody=body(ref("SyncJoinBody")), limit=380000)
op("POST", "/v1/sync/join-confirm", "confirmSyncJoin", "Owner teklifini onayla (katılan cihaz).", SYNCW, {"200": jr(ref("SyncConfirm"))}, SYNC, rbody=body(ref("SyncOfferBody")), limit=380000)
op("POST", "/v1/sync/join-finish", "finishSyncJoin", "Katılımı bitir (katılan cihaz).", SYNCW, {"200": jr(ref("SyncJoined"))}, SYNC, rbody=body(ref("SyncCompleteBody")), limit=380000)
op("POST", "/v1/sync/revoke", "revokeSyncDevice", "Cihazı iptal et (anahtar dönemi yenilenir).", SYNCA, {"200": jr(ref("SyncRevoked"))}, SYNC, rbody=body(ref("SyncDeviceBody")), limit=1024)
op("POST", "/v1/sync/leave", "leaveSyncGroup", "Bu cihaz gruptan ayrılır (K6b): kaynakları devreder/bırakır, kuyruk boşalınca duyuru kaydı gider.", SYNCA, {"200": jr(ref("SyncLeaveStarted"))}, SYNC, rbody=body(ref("SyncLeaveBody")), limit=4096)
op("POST", "/v1/sync/leave-approve", "approveSyncLeave", "Owner kurtarma yolu: üyenin kaynak devrini onaylar; ayrılma duyurusu geldiyse üyeyi çıkarır (anahtar dönemi yenilenir). `kapi serve` bunu kendiliğinden yapar.", SYNCA, {"200": jr(ref("SyncLeaveApproved"))}, SYNC, rbody=body(ref("SyncDeviceBody")), limit=1024)
op("PUT", "/v1/sync/push-target", "putSyncPushTarget", "HTTPS hedefini ayarla (`kapi sync push-target`); paketler klasör yerine sunucuya gider.", SYNCW, {"200": jr(ref("SyncPushTarget"))}, SYNC, rbody=body(ref("SyncPushTargetBody")), limit=1024)
op("DELETE", "/v1/sync/push-target", "deleteSyncPushTarget", "HTTPS hedefini kaldır (`kapi sync push-clear`); klasör taşıyıcısı sürer, kuyruk korunur.", SYNCA, {"204": nocontent()}, AUTHED + [409])
op("POST", "/v1/sync/capsule", "getSyncCapsule", "Cihaz için güncel anahtar kapsülü.", SYNCA, {"200": jr(ref("SyncCapsule"))}, SYNC, rbody=body(ref("SyncDeviceBody")), limit=1024)
op("POST", "/v1/sync/capsule-install", "installSyncCapsule", "Anahtar kapsülünü kur.", SYNCA, {"200": jr(ref("SyncCapsuleInstalled"))}, SYNC, rbody=body(ref("SyncCapsuleBody")), limit=16384)
op("POST", "/v1/sync/grant-activitywatch", "grantSyncActivityWatch", "Eksik ActivityWatch izinlerini ver (eski gruplar).", SYNCA, {"200": jr(ref("SyncGranted"))}, SYNC, rbody=EMPTY, limit=256)
op("POST", "/v1/account/password", "changePassword", "Kasa parolasını değiştir.", SYNCA, {"204": nocontent()}, AUTHED + [400, 413, 429], rbody=body(ref("PasswordChangeBody")), limit=4096)
SETUPA = auth(["none", "setup-session"], note="İki biçim, aynı yol. (1) Sunucu rolünün kodlu kurulumu (`kapi serve --setup`, kasa yok): kimlik yok, kurulum kodu gövdededir (günlükten tek kullanımlık). (2) Masaüstü sihirbazı (`kapi serve --setup-app`, 7.4a): kod yoktur; `POST` yalnız kurulum oturumuyla çalışır (oturumsuz `401`). Kurulum modu dışında her durumda 404.")
WIZ = {"x-kapi-host-checked": True, "x-kapi-setup-only": True}
SETUPS = auth(["setup-session"], note="Yalnız masaüstü sihirbazı çalışırken (`kapi serve --setup-app`) vardır; bittiğinde ve normal çekirdekte 404. Kurulum oturumu şart (oturumsuz 401); TCP eşi ve `Host` loopback, GET dışı yöntemlerde CSRF + `Origin`.")
op("GET", "/v1/setup", "getSetup", "Kurulum durumu (yalnız kurulum modunda; yoksa 404).", SETUPA, {"200": jr(ref("SetupStatus"))}, [400, 404],
   extra={"x-kapi-host-checked": True, "x-kapi-setup-only": True})
op("POST", "/v1/setup", "postSetup", "İlk kurulum: kasayı oluştur; kurtarma anahtarı yanıtta bir kez döner. Sunucu rolünde kasa kilitli kalır; masaüstü sihirbazında açık kalır (yalnız kurulum modunda; yoksa 404).", SETUPA,
   {"200": jr(ref("RecoveryKey"))}, [400, 401, 403, 404, 409, 413, 429, 500], rbody=body(ref("SetupBody")), limit=4096,
   extra={"x-kapi-host-checked": True, "x-kapi-setup-only": True,
          "x-kapi-notes": "Kodlu kurulum: 403 SETUP_CODE_WRONG / SETUP_CODE_VOID / SETUP_INSECURE_TRANSPORT; 429 beklemede (5 yanlıştan sonra 5 sn, ikiye katlanır, en çok 300 sn; toplam 20 yanlışta kod geçersiz); 400 ACCOUNT_PASSWORD_SHORT / TIMEZONE_INVALID / FIELD_INVALID (kod doğruysa deneme saymaz); 409 SETUP_FAILED kasa bu arada başka yoldan oluştu; ikinci çağrı 404. Masaüstü sihirbazı: kod alanı yok (FIELD_UNKNOWN), oturumsuz 401, eş/Host/CSRF/Origin ihlali 403/400, kasa varken (resume/wizard) 404, 500 SETUP_FAILED (geri alınır, yeniden denenebilir)."})
op("POST", "/v1/setup/resume", "resumeSetup", "Yarım kalan kurulumun kasasını parolayla aç (masaüstü sihirbazı, kasa kilitli).", SETUPS,
   {"200": jr(ref("SetupResumeResult"))}, [400, 401, 404, 409, 413, 429, 503], rbody=body(ref("SetupResumeBody")), limit=4096,
   extra={**WIZ, "x-kapi-notes": "401 yanlış parola (oturum sürer; giriş sınırlayıcısı: istemci başına 5 başarısızlık sonrası 429 + Retry-After); 409 SETUP_STAGE kasa kilitli değil ya da henüz yok; 409 VAULT_KEYFILE_OLD kasa eski bir kapi sürümüyle oluşturulmuş; 503 VAULT_OPEN_FAILED kasa parola dışı bir nedenle açılamadı (ikisi de sayaca yazılmaz)."})
op("GET", "/v1/setup/environment", "getSetupEnvironment", "Makinenin sunduğu şeyler: anahtar zinciri, systemd kullanıcı yöneticisi, AW/SP \"kurulu görünüyor\" ipuçları.", SETUPS,
   {"200": jr(ref("SetupEnvironment"))}, [400, 401, 403, 404], extra=WIZ)
op("POST", "/v1/setup/device-key", "postSetupDeviceKey", "Cihaz anahtarını çekirdekte anahtar zincirine kaydet (kasa açık; 20 sn zaman aşımı).", SETUPS,
   {"200": jr(ref("DeviceKeyEnrolled"))}, [400, 401, 403, 404, 409, 413, 504],
   rbody=body(obj({}), required=False, desc="Gövde yok ya da `{}`."), limit=256,
   extra={**WIZ, "x-kapi-notes": "409 SETUP_KEYRING_UNAVAILABLE anahtar zinciri yok/yazılamadı (kasa değişmez; kullanıcı parolayla devam edebilir); 409 SETUP_STAGE kasa açık değil; 504 SETUP_KEYRING_TIMEOUT 20 sn içinde yanıt yok. Zaten kayıtlıysa 200 (yeniden denenebilir)."})
op("GET", "/v1/setup/wizard", "getSetupWizard", "Sihirbazın kaldığı yer (kasa açıkken).", SETUPS,
   {"200": jr(ref("WizardProgress"))}, [400, 401, 403, 404, 409], extra=WIZ)
op("PUT", "/v1/setup/wizard", "putSetupWizard", "Sihirbazın ilerlemesini kaydet (sabit sözlük; `recovery_ack` yalnız açılır).", SETUPS,
   {"200": jr(ref("WizardProgress"))}, [400, 401, 403, 404, 409, 413], rbody=body(ref("WizardProgressBody")), limit=1024, extra=WIZ)
op("POST", "/v1/setup/finish", "postSetupFinish", "Kurulumu bitir: işaret dosyası silinir, kurulum uçları kalıcı olarak 404 olur, çekirdek yanıttan sonra temiz kapanır.", SETUPS,
   {"200": jr(ref("SetupFinished"))}, [400, 401, 403, 404, 409, 413],
   rbody=body(ref("SetupFinishBody"), required=False, desc="Gövde yok ya da bir JSON nesnesi."), limit=256,
   extra={**WIZ, "x-kapi-notes": "409 SETUP_NEEDS_DEVICE_KEY_ACK cihaz anahtarı kayıtlı değil ve `ack_no_device_key: true` verilmedi; 409 SETUP_STAGE kasa açık değil."})
op("POST", "/v1/app/setup-login", "appSetupLogin", "Masaüstü sihirbazı için tek kullanımlık, 30 sn'lik kurulum kodu üret (7.4a; yalnız sihirbaz çalışırken).",
   auth(["local-control"], note="Yalnız `Authorization: Bearer kapi_local_...`; TCP eşi ve Host loopback; gövde yok ya da `{}`; sihirbaz yoksa 404 (kimlikten önce). Kod `GET /app/local-login?code=…&step=2` ile kurulum oturumuna (`setup`) çevrilir ve `/app/kurulum`'a yönlendirir."),
   {"200": jr(ref("LocalLoginCode"), "`code`: 43 karakter base64url; en çok 8 açık kod (yerel giriş kodlarıyla ortak), bellekte, tek kullanımlık. `Cache-Control: no-store`.")}, [400, 401, 403, 404, 413, 429],
   rbody=body(obj({}), required=False), limit=256, extra=WIZ)
op("POST", "/v1/account/recovery-key", "rotateRecoveryKey", "Kurtarma anahtarını yenile (yeni anahtar yalnız bir kez döner).", SYNCA, {"200": jr(ref("RecoveryKey"))}, AUTHED + [400, 413, 429], rbody=body(ref("RecoveryRotateBody")), limit=4096)

# ---- sync (HTTPS receiver)
SIGA = auth(["none"], note="Kimlik gövdedeki imzadır (cihaz paket imzası / owner kontrol imzası); token yok. Alıcı kapalıysa 404 (`Error`).")
RECV = [400, 401, 403, 404, 409, 413, 426, 429, 503]
op("POST", "/v1/sync/packets", "receiveSyncPacket", "Senkron paketi al (imzalı gövde).", SIGA, {"200": jr(ref("SyncPacketAck"))}, RECV, errkind="sync",
   rbody=body({"type": "string", "format": "binary"}, ctype="application/vnd.kapi.sync-packet"), limit=4194304, extra={"x-kapi-anonymous-body-read": True})
op("POST", "/v1/sync/control", "receiveSyncControl", "Owner kontrol belgesini al.", SIGA, {"200": jr(ref("SyncControlAck"))}, RECV, errkind="sync",
   rbody=body({"type": "string", "format": "binary"}, ctype="application/vnd.kapi.sync-control"), limit=262144, extra={"x-kapi-anonymous-body-read": True})
DEVSIG = auth(["device-signature"], note="`X-Kapi-Auth: <device_id>.<ts>.<b64url imza>`; alıcı kapalıysa 404 (`Error`).")
op("GET", "/v1/sync/heads", "getSyncHeads", "Alıcının başları ve cihaz makbuzu.", DEVSIG, {"200": jr(ref("SyncHeads"))}, RECV, errkind="sync")
op("GET", "/v1/sync/read", "getSyncRead", "K31 önbellek kipi: eşlenmiş cihazın imzalı okuması. `p` bir izin listesi `GET` hedefidir (mutlak `/v1/...` yolu ve kanonik sorgusu); VDS onu sahip görünümünün `read` yetkisiyle iç `GET` olarak çalıştırır.",
   auth(["device-signature"], note="`X-Kapi-Auth: <device_id>.<ts>.<b64url imza>`; imza ayrı bir alanda (`kapi-read-v1`) `{group_id, device_id, method:GET, path:<p>, ts}` üzerindedir, 60 sn pencere. Alıcı kapalıysa 404 (`Error`). Yalnız izin listesi: `timeline`, `usage`, `stats/*`, `wrapped/*`, `discover/{continue,calendar,follows}`, `productivity[/worklog]`, `summary`, `summary/jobs/{id}`; yazma, admin, token, görünüm, kaynak, senkron/kontrol, canlı (`now`, `stream`), medya/görsel ve dışarı çağıran keşif uçları `403 READ_FORBIDDEN`. Cihaz başına tek istek ve ayrı hız/bayt bütçesi (429 `RATE_LIMITED`)."),
   {"200": jr(ref("SyncReadEnvelope"))}, RECV + [502, 504], errkind="sync",
   params=[Q("p", STR, req=True, desc="Hedef: mutlak `/v1/...` yolu + kanonik sorgu (en çok 1024 bayt; yüzde-kodlanmış). Bozuk hedef `400 READ_TARGET`.")],
   extra={"x-kapi-notes": "502 READ_TOO_LARGE (iç yanıt 2 MiB'tan büyük), 504 READ_TIMEOUT (iç GET 15 sn'de bitmedi)."})
op("GET", "/v1/sync/control/{revision}", "getSyncControl", "Belirli revizyonun kontrol belgesi.", DEVSIG,
   {"200": {"description": "Kontrol belgesi baytları.", "content": {"application/vnd.kapi.sync-control": {"schema": {"type": "string", "format": "binary"}}}}}, RECV, errkind="sync",
   params=[P("revision", {"type": "integer", "minimum": 1})])
op("GET", "/v1/sync/bundles/index/{after}", "getSyncBundleIndex", "K31 tam kopya: VDS'in kendi mühürlü paketlerinin dizini (`last_seq > after`, en çok 64 kayıt, ilk sıraya göre).", DEVSIG,
   {"200": jr(ref("SyncBundleIndex"))}, RECV, errkind="sync",
   params=[P("after", {"type": "integer", "minimum": 0}, desc="Bu sıradan sonra biten paketler; sayı değilse `400 BAD_CURSOR`.")])
op("GET", "/v1/sync/bundles/from/{author}/index/{after}", "getSyncRelayIndex", "K37 aktarma: VDS'in başka bir üyeden aldığı ve uyguladığı paketlerin dizini (`last_seq > after`, en çok 64 kayıt, ilk sıraya göre). Çağıranın kendi paketi, bilinmeyen ya da iptal edilmiş yazar `404 BUNDLE_UNKNOWN`.", DEVSIG,
   {"200": jr(ref("SyncBundleIndex"))}, RECV, errkind="sync",
   params=[P("author", STR, desc="Yazar cihaz kimliği (küçük harf onaltılı ve tire, en çok 36); bozuksa `400 BAD_CURSOR`."),
           P("after", {"type": "integer", "minimum": 0}, desc="Bu sıradan sonra biten paketler; sayı değilse `400 BAD_CURSOR`.")])
op("GET", "/v1/sync/bundles/from/{author}/{first_seq}", "getSyncRelayBundle", "K37 aktarma: VDS'in başka bir üyeden aldığı tek mühürlü paket (ham bayt, en çok 4 MiB; yazarın kendi imzası, VDS yeniden mühürlemez).", DEVSIG,
   {"200": {"description": "Paket baytları (kapi-sync paketi; içe alıcı doğrular).", "content": {"application/vnd.kapi.sync-packet": {"schema": {"type": "string", "format": "binary"}}}}}, RECV, errkind="sync",
   params=[P("author", STR, desc="Yazar cihaz kimliği."),
           P("first_seq", {"type": "integer", "minimum": 1}, desc="Paketin ilk sırası; yoksa `404 BUNDLE_UNKNOWN`, sayı değilse `400 BAD_CURSOR`.")])
op("GET", "/v1/sync/bundles/{first_seq}", "getSyncBundle", "K31 tam kopya: VDS'in tek mühürlü paketi (ham bayt, en çok 4 MiB).", DEVSIG,
   {"200": {"description": "Paket baytları (kapi-sync paketi; içe alıcı doğrular).", "content": {"application/vnd.kapi.sync-packet": {"schema": {"type": "string", "format": "binary"}}}}}, RECV, errkind="sync",
   params=[P("first_seq", {"type": "integer", "minimum": 1}, desc="Paketin ilk sırası; yoksa `404 BUNDLE_UNKNOWN`, sayı değilse `400 BAD_CURSOR`.")])
op("GET", "/v1/sync/keys", "getSyncKeys", "Cihaz için bekleyen anahtar kapsülü.", DEVSIG,
   {"200": {"description": "Kapsül baytları.", "content": {"application/vnd.kapi.sync-capsule": {"schema": {"type": "string", "format": "binary"}}}}}, RECV, errkind="sync")
op("POST", "/v1/sync/keys", "putSyncKeys", "Owner kapsülünü posta kutusuna yükle.", auth(["none"], note="Kapsül kendi imzasını taşır; alıcı kapalıysa 404 (`Error`)."),
   {"200": jr(ref("SyncStored"))}, RECV, errkind="sync",
   rbody=body({"type": "string", "format": "binary"}, ctype="application/vnd.kapi.sync-capsule"), limit=8192, extra={"x-kapi-anonymous-body-read": True})

# ---- listenbrainz
LBA = auth(["lb-token"], "scrobble.write", None, "`Authorization: Token <kapi token>` (Bearer şeması da kabul); token AÇIKÇA `scrobble.write` taşımalı; `admin` kapsamaz. Hata gövdesi LbError.")
LBE = [400, 401, 403, 404, 405, 413, 429, 503]
op("POST", "/apis/listenbrainz/1/submit-listens", "lbSubmitListens", "ListenBrainz uyumlu dinleme alma.", LBA, {"200": jr(ref("LbSubmitOk"))},
   [400, 401, 403, 413, 429, 503], errkind="lb", rbody=body(ref("LbSubmitBody")), limit=2097152,
   extra={"x-kapi-limits": {"single_playing_now_body": 16384, "single_listen": 10240, "import_listens": 1000}})
op("GET", "/apis/listenbrainz/1/validate-token", "lbValidateToken", "Token doğrulama.", auth(["lb-token"], None, None, "Başlık yoksa 400; geçersiz/scope'suz token 200 `valid:false`."),
   {"200": jr(ref("LbValidateToken"))}, [400, 403, 429, 503], errkind="lb")
op("GET", "/apis/listenbrainz/1/user/{user_name}/listens", "lbUserListens", "Kullanıcı dinlemeleri (her zaman boş sayfa).", LBA, {"200": jr(ref("LbListensPage"))}, [400, 401, 403, 404, 429, 503], errkind="lb",
   params=[P("user_name", desc="Ayarlı `username`'e eşit olmalı (yoksa 404).")])
op("GET", "/apis/listenbrainz/1/user/{user_name}/playing-now", "lbUserPlayingNow", "Şimdi çalıyor (her zaman boş).", LBA, {"200": jr(ref("LbListensPage"))}, [400, 401, 403, 404, 429, 503], errkind="lb",
   params=[P("user_name", desc="Ayarlı `username`'e eşit olmalı (yoksa 404).")])

# ---- K36 one-click VDS panel login (VDS side: device-signed enrolment/login; desktop core: keyring client)
def _k36():
    r = lambda n: {"$ref": f"#/components/responses/{n}"}
    errs = lambda *codes: {str(c): r(f"Error{c}") for c in codes}
    rbody_ = lambda schema, required=True: {"content": {"application/json": {"schema": schema}}, "required": required}
    empty_obj = {"additionalProperties": False, "properties": {}, "type": "object"}
    schemas["PanelGrantEnrollBody"] = {"additionalProperties": False, "description": "K36: VDS yönetim parolası (panel girişiyle aynı sayaç).", "properties": {"password": STR}, "required": ["password"], "type": "object"}
    schemas["PanelGrantEnrolled"] = {"additionalProperties": False, "description": "K36: yeni tek tık girişi. `secret` (43 karakter base64url) YALNIZ burada döner; VDS yalnız özetini tutar.", "properties": {"device_id": STR, "id": STR, "secret": STR}, "required": ["device_id", "id", "secret"], "type": "object"}
    schemas["PanelGrantLoginBody"] = {"additionalProperties": False, "properties": {"secret": STR}, "required": ["secret"], "type": "object"}
    schemas["PanelGrantInfo"] = {"additionalProperties": False, "description": "K36: bir cihazın tek tık girişi (sır ve özeti yok). `expires_at` = `last_used_at` + 90 gün; her başarılı kullanım yeniler.", "properties": {"created_at": STR, "device_id": STR, "device_name": STR, "expires_at": STR, "id": STR, "last_used_at": STR}, "required": ["created_at", "device_id", "device_name", "expires_at", "id", "last_used_at"], "type": "object"}
    schemas["VdsPanelLoginUrl"] = {"additionalProperties": False, "description": "K36: pencerenin açacağı tek kullanımlık adres `https://<origin>/panel/grant-login?code=…` (kod 30 sn geçerli; günlüğe girmez).", "properties": {"url": STR}, "required": ["url"], "type": "object"}
    schemas["VdsPanelGrantEnrolled"] = {"additionalProperties": False, "properties": {"enrolled": BOOL}, "required": ["enrolled"], "type": "object"}
    schemas["VdsStatus"]["properties"]["panel_grant"] = BOOL
    schemas["VdsStatus"]["required"] = sorted(schemas["VdsStatus"]["required"] + ["panel_grant"])
    schemas["VdsStatus"]["description"] += " `panel_grant` (K36): bu bilgisayarın bu VDS için anahtar zincirinde tek tık panel girişi tuttuğu (kasadaki işaret; sır yok, anahtar zincirine sorulmaz)."
    sig_note = "İmza `POST /v1/panel/grants` ile aynı alan ve biçim."
    paths["/v1/panel/grants"] = {
        "post": {"operationId": "enrollPanelGrant", "requestBody": rbody_(ref("PanelGrantEnrollBody")),
                 "responses": {"200": {"content": {"application/json": {"schema": ref("PanelGrantEnrolled")}}, "description": "Tek tık girişi oluşturuldu (önceki varsa yerini alır). `Cache-Control: no-store`."}, **errs(400, 401, 404, 413, 429, 503)},
                 "security": [{"deviceSignature": []}],
                 "summary": "K36 (VDS): eşlenmiş bilgisayar tek tık panel girişi kaydeder; sır yalnız bu yanıtta döner.",
                 "x-kapi-auth": {"note": "`X-Kapi-Auth: <device_id>.<ts>.<imza>`; imza `kapi-panel-grant-v1` alanında `{group_id, device_id, method:POST, path, ts, body_sha256}` üzerindedir (gövdeye bağlı, 60 sn; çekme/okuma imzaları buraya oynatılamaz). Cihaz bilinen, etkin, sunucu olmayan üye olmalı; imza öncesi her ret aynı `401 SYNC_AUTH`. Yönetim parolası gövdede, panel girişiyle ortak sayaçla denenir (yanlış 401, çok deneme 429). Alıcı kapalıysa 404.", "principals": ["device-signature"]},
                 "x-kapi-body-limit": 4096},
        "get": {"operationId": "listPanelGrants", "responses": {"200": {"content": {"application/json": {"schema": arr(ref("PanelGrantInfo"))}}, "description": "Başarılı."}, **errs(401, 403, 404, 503)},
                "security": [{"ownerSession": []}],
                "summary": "K36 (VDS): tek tık girişleri (cihaz, oluşturma, son kullanım, bitiş).",
                "x-kapi-auth": {"note": "YALNIZ parola oturumu (panel çerezi): token, tek tık oturumu ve parolasız oturum `403 PASSWORD_REQUIRED`. 90 gün kullanılmamış ve artık etkin üye olmayan cihazların girişleri listelemeden önce silinir.", "principals": ["owner-session"], "scope": "admin", "view": "owner"}},
    }
    paths["/v1/panel/grants/{id}"] = {"delete": {"operationId": "revokePanelGrant", "parameters": [{"in": "path", "name": "id", "required": True, "schema": STR}],
        "responses": {"204": {"description": "İptal edildi; o girişten açılmış panel oturumları da biter."}, **errs(401, 403, 404, 503)},
        "security": [{"ownerSession": []}], "summary": "K36 (VDS): bir tek tık girişini iptal et (yalnız parola oturumu).",
        "x-kapi-auth": {"note": "YALNIZ parola oturumu; CSRF'li.", "principals": ["owner-session"], "scope": "admin", "view": "owner"}}}
    paths["/v1/panel/grant-login"] = {"post": {"operationId": "panelGrantLogin", "requestBody": rbody_(ref("PanelGrantLoginBody")),
        "responses": {"200": {"content": {"application/json": {"schema": ref("LocalLoginCode")}}, "description": "`code`: 43 karakter base64url, 30 sn, tek kullanımlık (en çok 8 açık). Giriş bu çağrıyla 90 günlük süresini yeniler. `Cache-Control: no-store`."}, **errs(400, 401, 404, 413, 429, 503)},
        "security": [{"deviceSignature": []}], "summary": "K36 (VDS): imzalı cihaz + giriş sırrıyla tek kullanımlık panel giriş kodu al.",
        "x-kapi-auth": {"note": sig_note + " Sır geçersiz/iptal/90 gün boşta: `401 PANEL_GRANT_INVALID` (ayırt edilemez; ayrı hata sayacı, 429).", "principals": ["device-signature"]},
        "x-kapi-body-limit": 1024}}
    paths["/v1/panel/grant-release"] = {"post": {"operationId": "panelGrantRelease", "requestBody": rbody_(empty_obj, False),
        "responses": {"204": {"description": "Cihazın kendi girişi (varsa) silindi; ondan açılmış oturumlar biter. Tekrarı da 204."}, **errs(400, 401, 404, 413, 429, 503)},
        "security": [{"deviceSignature": []}], "summary": "K36 (VDS): cihaz kendi tek tık girişini bırakır.",
        "x-kapi-auth": {"note": sig_note + " Yalnız imzalayan cihazın kendi girişi.", "principals": ["device-signature"]},
        "x-kapi-body-limit": 256}}
    paths["/panel/grant-login"] = {"get": {"operationId": "panelGrantRedeem", "parameters": [Q("code", STR, desc="Tek kullanımlık giriş kodu (`POST /v1/panel/grant-login`)."), Q("step", STR, desc="`2`: kodu tüket ve oturum aç; yoksa ara sayfa.")],
        "responses": {"200": {"content": {"text/html": {"schema": STR}}, "description": "Adım 1: çerezsiz ara sayfa; `/panel/grant-login?code=…&step=2`'ye yönlendirir (çapraz site başlatılan gezintide `SameSite=Strict` çerezler atılabildiği için). `Cache-Control: no-store`."},
                      "303": {"description": "`Location: /panel/` (geçerli kodda tek tık oturum çerezleriyle). Geçersiz/kullanılmış/süresi dolmuş/bozuk kod aynı yönlendirme, çerezsiz. `Cache-Control: no-store`.", "headers": {"Location": {"schema": STR}, "Set-Cookie": {"schema": STR}}}, **errs(400, 404, 429)},
        "security": [], "summary": "K36 (VDS): giriş kodunu tek tık panel oturumuna çevir.",
        "x-kapi-auth": {"note": "İki adım (yerel girişteki gibi). Oturum parola oturumundan farklı: yalnız izin listesindeki uçlar çalışır, diğerleri `403 PASSWORD_REQUIRED`. Alıcı olmayan çekirdekte 404.", "principals": ["none"]},
        "x-kapi-host-checked": True}}
    ctl = [{"localControl": []}, {"bearerToken": ["control"]}, {"ownerSession": []}]
    ctl_auth = {"principals": ["local-control", "bearer", "owner-session"], "scope": "control", "view": "owner", "note": "Yerel `control` kimlik bilgisi (tepsi/kabuk) ya da owner admin oturumu; parolasız yerel `/app` oturumu ve kurulum oturumu ÇAĞIRAMAZ (`403 PASSWORD_REQUIRED`). VDS'in kendisinde ve masaüstü ana bilgisayarı (anahtar zinciri kabuğu) olmayan çekirdekte 404."}
    paths["/v1/vds/panel-grant"] = {
        "post": {"operationId": "postVdsPanelGrant", "requestBody": rbody_(ref("PanelGrantEnrollBody")),
                 "responses": {"200": {"content": {"application/json": {"schema": ref("VdsPanelGrantEnrolled")}}, "description": "Sır işletim sistemi anahtar zincirine yazıldı (`kapi:<kimlik>` / `vds-panel:<sunucu cihaz kimliği>`); dosyaya hiç yazılmaz."}, **errs(400, 401, 403, 404, 409, 413, 429, 503)},
                 "security": ctl, "summary": "K36 (masaüstü çekirdeği): VDS'e tek tık girişi kaydet ve sırrı anahtar zincirine koy.", "x-kapi-auth": ctl_auth,
                 "x-kapi-notes": "409 PANEL_GRANT_KEYRING_UNAVAILABLE (anahtar zinciri yok; VDS'ye hiç sorulmaz), PANEL_GRANT_NO_VDS, PANEL_GRANT_UNSUPPORTED; 401 yanlış parola; 503 VDS_UNAVAILABLE.",
                 "x-kapi-body-limit": 4096},
        "delete": {"operationId": "deleteVdsPanelGrant", "responses": {"204": {"description": "Anahtar zinciri öğesi ve işaret silindi; VDS'e en iyi çabayla `grant-release` gönderildi."}, **errs(401, 403, 404, 409, 503)},
                   "security": ctl, "summary": "K36 (masaüstü çekirdeği): bu bilgisayardaki tek tık girişini unut.", "x-kapi-auth": ctl_auth},
    }
    paths["/v1/vds/panel-login"] = {"post": {"operationId": "postVdsPanelLogin", "requestBody": rbody_(empty_obj, False),
        "responses": {"200": {"content": {"application/json": {"schema": ref("VdsPanelLoginUrl")}}, "description": "Pencerenin açacağı adres. `Cache-Control: no-store`."}, **errs(400, 401, 403, 404, 409, 413, 429, 503)},
        "security": ctl, "summary": "K36 (masaüstü çekirdeği): anahtar zincirindeki sırla VDS'ten giriş kodu al, tek tık adresini döndür.", "x-kapi-auth": ctl_auth,
        "x-kapi-notes": "Tepsi 200 dışındaki her cevapta düz `/panel/` adresini açar. 409 NO_PANEL_GRANT (kayıt yok), 409 PANEL_GRANT_INVALID (VDS reddetti: anahtar zinciri öğesi silinir), 409 PANEL_GRANT_KEYRING_UNAVAILABLE, 503 VDS_UNAVAILABLE (ulaşılamadı ya da imza reddi; öğe korunur).",
        "x-kapi-body-limit": 256}}


_k36()


def refs_in(v, out):
    if isinstance(v, dict):
        for k, x in v.items():
            if k == "$ref":
                out.add(x.rsplit("/", 1)[1])
            else:
                refs_in(x, out)
    elif isinstance(v, list):
        for x in v:
            refs_in(x, out)


UNVERIFIED = {n for n, s in schemas.items() if s.get("x-kapi-unverified")}
for item in paths.values():
    for o in item.values():
        used = set()
        refs_in(o, used)
        frontier = set(used)
        while frontier:
            nxt = set()
            for n in frontier:
                if n in schemas:
                    more = set()
                    refs_in(schemas[n], more)
                    nxt |= more - used
            used |= nxt
            frontier = nxt
        if used & UNVERIFIED:
            o["x-kapi-unverified"] = True

# ---------------------------------------------------------------- document
doc = {
    "openapi": "3.1.0",
    "info": {
        "title": "kapi API",
        "version": "0.1.0",
        "description": (
            "Elle bakımı yapılan makine-okunur sözleşme (P.1). Kaynak: `crates/kapi-api/src/app.rs` yönlendirici tablosu ve handler'lar. "
            "`crates/kapi-api/tests/contract.rs` yönlendiriciyle birebir eşitliği ve gövde sınırlarını denetler. `openapi.json` ilk sürümün dondurulmuş çıktısıdır. "
            "Genel kurallar: kilitliyken (OPEN yolları, /panel ve /app hariç) her yol 503 `{detail}` (`/public/*` 404); bilinmeyen yol 404; yolun başka yöntemi varsa 405 + `Allow`; "
            "hiçbir uç 415 dönmez (yanlış içerik türü 400 `BAD_CONTENT_TYPE`); `HEAD`/`OPTIONS` yoktur. Her yanıtta `Cache-Control: no-store`, `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`. "
            "Gövdeli uçlar `Content-Type: application/json` ister (sync alıcıları kendi vendor türünü), aksi 400; gövde sınırı `x-kapi-body-limit` (aşım 413, gövde okunmadan). "
            "Hata gövdesi `Error`; ListenBrainz uyumlu uçlar `LbError`, HTTPS senkron alıcısı `SyncReject` kullanır."
        ),
    },
    "x-kapi-common-errors": {
        "404": "Bilinmeyen yol.",
        "405": "Yol var ama yöntem yok; `Allow` başlığı döner.",
        "500": "İç hata, sabit gövde (`/public/*` altında 404).",
    },
    "x-kapi-input-rules": {
        "description": "Girdi kuralları (P.3); testi `crates/kapi-api/tests/input_limits.rs`. Ayrıntı: docs/API-SOZLESMESI.md.",
        "body": {
            "BAD_JSON": "400: gövde (UTF-8) JSON değil ya da boş.",
            "FIELD_TYPE": "400: gövde nesne değil ya da bir alanın JSON türü yanlış.",
            "FIELD_MISSING": "400: zorunlu alan yok.",
            "FIELD_UNKNOWN": "400: bilinmeyen alan (`additionalProperties: false`; kontrol sırası BAD_JSON, FIELD_TYPE, FIELD_UNKNOWN, FIELD_MISSING).",
            "FIELD_INVALID": "400: tür doğru, değer uç tarafından reddedildi (aralık, uzunluk, kaynak ayarı).",
            "BAD_CONTENT_TYPE": "400: gövdeli uçta içerik türü yok/yanlış (gövdesiz `resume` ve bağlantı sınaması hariç).",
            "PAYLOAD_TOO_LARGE": "413: gövde `x-kapi-body-limit`'i aşıyor (Content-Length ya da akış); gövde okunmaz.",
            "no-body-endpoints": "Gövde okumayan uçlar gövdeyi yok sayar; gövdesiz çağrıyla aynı yanıt.",
        },
        "query": {
            "QUERY_INVALID": "400: sayı/tarih/liste/imleç/sınır hatası, `start >= end`, aralık ya da sınır dışı `limit` (sessiz kırpma yok).",
            "unknown-parameter": "Bilinmeyen sorgu parametresi yok sayılır (önbellek kırıcı için); istisna: `unknown-parameter-rejected` yolları 400 `QUERY_INVALID` verir.",
            "unknown-parameter-rejected": ["/v1/stats/*", "/v1/wrapped/{year}", "/v1/wrapped/{year}/*", "/v1/discover/*", "/v1/image/events/{event_id}", "/v1/image/discover/{kind}/{tmdb_id}"],
            "duplicate-parameter": "Aynı parametre birden çok kez verilirse SON değer geçerlidir.",
            "TIMEZONE_INVALID": "400: bilinmeyen `tz` adı (QUERY_INVALID yerine kendi kodu).",
        },
        "path": "Boş/aşırı uzun/`..`/yüzde-kodlu `/`/UTF-8 olmayan yol parçası: eşleşmeyen yol 404, tanınmayan kimlik/ad 404; hiçbiri 5xx değil.",
        "exceptions": ["/apis/listenbrainz/*: ListenBrainz hata biçimi ve toleransı", "/v1/sync/packets|control|keys: kanonik protokol biçimi (gövde ikili)", "PUT /v1/sources/{name} ve POST /v1/sources/{name}/test: alan kümesi kaynağa bağlı, bilinmeyen/sınır dışı alan FIELD_INVALID"],
    },
    "x-kapi-datetime-formats": {
        "Timestamp": "Biçim (mikrosaniye yalnız ≠0 ise)",
        "TimestampMicros": "depolama biçimi (her zaman 6 hane)",
        "TimestampOffset": "yalnız GET /v1/tokens (+00:00)",
    },
    "components": {
        "schemas": schemas,
        "responses": responses,
        "securitySchemes": {
            "bearerToken": {"type": "http", "scheme": "bearer", "description": "`kapi_<43 karakter>` API token'ı; scope token'dadır (`admin|read|control|scrobble.write`)."},
            "localControl": {"type": "http", "scheme": "bearer", "description": "`kapi_local_<43 karakter>`: yalnız loopback yerel kontrol belirteci, yalnız `control` scope'u."},
            "ownerSession": {"type": "apiKey", "in": "cookie", "name": "kapi_session", "description": "Panel çerezi (https'te `__Host-kapi_session`); admin + owner görünümü. GET dışı yöntemlerde `X-Kapi-CSRF` başlığı = `kapi_csrf` çerezi gerekir, `Origin` varsa eşleşmeli."},
            "appSession": {"type": "apiKey", "in": "cookie", "name": "kapi_app", "description": "`/app` oturumu (https'te `__Host-kapi_app`); görünüme bağlı, yalnız okuma izinli uçlar."},
            "setupSession": {"type": "apiKey", "in": "cookie", "name": "kapi_app", "description": "Masaüstü sihirbazının tek kullanımlık *kurulum oturumu* (7.4a; `kapi serve --setup-app`): kabuk `POST /v1/app/setup-login` ile kod alır, pencere `GET /app/local-login?code=…&step=2` ile çereze çevirir (`kapi_app` HttpOnly + `kapi_app_csrf`). TCP eşi ve `Host` loopback, doğrudan atlama; GET dışı yöntemlerde `X-Kapi-CSRF` = `kapi_app_csrf` çerezi gerekir, `Origin` varsa eşleşmeli. Yalnız sihirbaz uçlarına ve dar bir yönetim kümesine (kaynak bağlama, TMDB, ayarlar, cihaz, kurtarma anahtarı yenileme) yetkilidir; diğer her uç `403 PASSWORD_REQUIRED`."},
            "lbToken": {"type": "apiKey", "in": "header", "name": "Authorization", "description": "`Token <kapi token>` (veya `Bearer`); `scrobble.write` kapsamı gerekir."},
            "deviceSignature": {"type": "apiKey", "in": "header", "name": "X-Kapi-Auth", "description": "`<device_id>.<ts>.<base64url Ed25519 imza>` (yol ve zamana bağlı)."},
        },
    },
    "paths": dict(sorted(paths.items())),
}
with open(OUT, "w", encoding="utf-8") as f:
    json.dump(doc, f, ensure_ascii=False, sort_keys=True, indent=2)
    f.write("\n")
n = sum(len(v) for v in paths.values())
print("operations", n, "paths", len(paths))
